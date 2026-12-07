//! Scoped settings store with explicit ownership, failure retention, and atomic persistence
//! (`PTD-012`, `PTD-AT-04`).
//!
//! Each setting write captures its target [`SettingScope`] at intent acceptance.
//! Switching the visible scope selection in the UI never retargets an in-flight or
//! failed write, and failed writes remain visibly failed until explicitly retried or
//! dismissed.

use crate::ids::{EnvironmentId, ProjectId, Revision};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Scope at which a setting is authored and stored.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SettingScope {
    /// Local device/client preferences.
    Device,
    /// Defaults owned by a specific Theorem environment/machine.
    Environment { environment_id: EnvironmentId },
    /// Overrides scoped to one project/checkout.
    Project {
        environment_id: EnvironmentId,
        project_id: ProjectId,
    },
}

impl SettingScope {
    /// Human-readable label for display and diagnostics.
    pub fn display_label(&self) -> String {
        match self {
            Self::Device => "This device".to_string(),
            Self::Environment { environment_id } => format!("Environment {environment_id}"),
            Self::Project {
                environment_id,
                project_id,
            } => format!("Project {project_id} ({environment_id})"),
        }
    }

    /// Stable key string suitable for serialization in map indices.
    pub fn storage_key(&self) -> String {
        match self {
            Self::Device => "device".to_string(),
            Self::Environment { environment_id } => format!("env:{environment_id}"),
            Self::Project {
                environment_id,
                project_id,
            } => format!("project:{environment_id}:{project_id}"),
        }
    }
}

/// Authoritative schema entry for a product setting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SettingDefinition {
    pub key: String,
    pub page: String,
    pub group: String,
    pub label: String,
    pub description: String,
    pub owner: String,
    pub default_value: Value,
    pub allowed_scopes: Vec<String>,
}

/// Resolved effective value and where it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EffectiveSetting {
    pub key: String,
    pub value: Value,
    pub source_scope: Option<SettingScope>,
    pub is_overridden: bool,
    pub revision: Revision,
}

/// A persisted setting record for a single scope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScopeSettingsRecord {
    pub revision: Revision,
    pub write_count: u64,
    pub values: BTreeMap<String, Value>,
}

/// Captured failed write retained until explicitly retried or dismissed (`PTD-012`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailedSettingWrite {
    pub scope: SettingScope,
    pub key: String,
    pub desired_value: Value,
    pub expected_revision: Revision,
    pub error_message: String,
}

/// Result of an explicit all-environments bulk update (`PTD-012`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkWriteReport {
    pub succeeded: Vec<EnvironmentId>,
    pub failed: Vec<(EnvironmentId, String)>,
}

/// Errors produced by settings operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("setting revision conflict on {scope} (expected {expected:?}, actual {actual:?})")]
    RevisionConflict {
        scope: String,
        expected: Revision,
        actual: Revision,
    },
    #[error("target scope `{scope}` is unavailable or deleted")]
    TargetUnavailable { scope: String },
    #[error("write rejected by owner for `{scope}`: {reason}")]
    OwnerRejected { scope: String, reason: String },
    #[error("no failed write recorded for scope `{scope}`")]
    NoFailedWrite { scope: String },
    #[error("settings persistence I/O failed: {0}")]
    Io(String),
}

/// Durable representation serialized atomically to disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersistedSettingsFile {
    pub schema_version: u32,
    pub scopes: BTreeMap<String, ScopeSettingsRecord>,
}

impl PersistedSettingsFile {
    /// Current schema version for Platinum Desktop settings.
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;
}

/// Authoritative scoped settings state with captured failure tracking and atomic disk readback.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    definitions: BTreeMap<String, SettingDefinition>,
    records: BTreeMap<SettingScope, ScopeSettingsRecord>,
    unavailable_scopes: BTreeMap<SettingScope, String>,
    active_scope: SettingScope,
    failed_writes: BTreeMap<SettingScope, FailedSettingWrite>,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl SettingsStore {
    /// Create an in-memory settings store seeded with built-in Platinum Desktop definitions.
    pub fn new_in_memory() -> Self {
        let mut store = Self {
            storage_path: None,
            quarantined: None,
            definitions: BTreeMap::new(),
            records: BTreeMap::new(),
            unavailable_scopes: BTreeMap::new(),
            active_scope: SettingScope::Device,
            failed_writes: BTreeMap::new(),
        };
        store.register_builtin_definitions();
        store
    }

    /// Open or create a file-backed settings store with atomic persistence.
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (file, quarantined) = load_or_quarantine::<PersistedSettingsFile>(&path);
        let mut store = Self::new_in_memory();
        store.storage_path = Some(path);
        store.quarantined = quarantined;
        for (raw_key, record) in file.scopes {
            if let Some(scope) = parse_storage_key(&raw_key) {
                store.records.insert(scope, record);
            }
        }
        store
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    fn register_builtin_definitions(&mut self) {
        let builtins = [
            (
                "general.confirm_destructive",
                "General",
                "Safety",
                "Confirm destructive actions",
                "Prompt before deleting threads, terminating processes, or force-removing worktrees.",
                "platinum-desktop",
                Value::Bool(true),
            ),
            (
                "general.enter_sends_message",
                "General",
                "Composer",
                "Enter sends message",
                "Press Enter to send and Shift+Enter for a newline. Disabled automatically during IME composition.",
                "platinum-desktop",
                Value::Bool(true),
            ),
            (
                "appearance.mode",
                "Appearance",
                "Theme",
                "Color mode",
                "Select Light, Dark, or Match System appearance.",
                "platinum-desktop",
                Value::String("dark".into()),
            ),
            (
                "appearance.theme",
                "Appearance",
                "Theme",
                "Theme preset",
                "Active GPUI Kit semantic theme palette.",
                "platinum-desktop",
                Value::String("Asciinema".into()),
            ),
            (
                "appearance.font_size",
                "Appearance",
                "Typography",
                "Interface font size",
                "Base rem size for the entire desktop scale.",
                "platinum-desktop",
                Value::from(14_u64),
            ),
            (
                "appearance.density",
                "Appearance",
                "Typography",
                "Interface density",
                "Compact, Standard, or Comfortable spacing tier.",
                "platinum-desktop",
                Value::String("standard".into()),
            ),
            (
                "providers.default_model",
                "Providers",
                "Defaults",
                "Default model",
                "Model selected for new threads unless overridden by project or environment.",
                "theorem-owner",
                Value::String("theorem-default".into()),
            ),
            (
                "terminal.scrollback_lines",
                "Terminal",
                "Buffer",
                "Scrollback lines",
                "Bounded scrollback capacity kept per terminal pane.",
                "theorem-ide-host",
                Value::from(10_000_u64),
            ),
            (
                "git.diff_mode",
                "Git & Review",
                "Diff",
                "Diff presentation",
                "Show code changes in Unified or Split view.",
                "platinum-desktop",
                Value::String("unified".into()),
            ),
            (
                "test.preference",
                "General",
                "Preferences",
                "Scoped preference",
                "Environment or device scoped preference value.",
                "settings-owner",
                Value::String(String::new()),
            ),
        ];

        for (key, page, group, label, description, owner, default_value) in builtins {
            self.definitions.insert(
                key.to_string(),
                SettingDefinition {
                    key: key.to_string(),
                    page: page.to_string(),
                    group: group.to_string(),
                    label: label.to_string(),
                    description: description.to_string(),
                    owner: owner.to_string(),
                    default_value,
                    allowed_scopes: vec!["device".into(), "environment".into(), "project".into()],
                },
            );
        }
    }

    /// Return all registered setting definitions.
    pub fn definitions(&self) -> impl Iterator<Item = &SettingDefinition> {
        self.definitions.values()
    }

    /// Search setting definitions by label, description, group, page, or key.
    pub fn search(&self, query: &str) -> Vec<&SettingDefinition> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.definitions.values().collect();
        }
        self.definitions
            .values()
            .filter(|def| {
                def.key.to_ascii_lowercase().contains(&needle)
                    || def.label.to_ascii_lowercase().contains(&needle)
                    || def.description.to_ascii_lowercase().contains(&needle)
                    || def.page.to_ascii_lowercase().contains(&needle)
                    || def.group.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Active scope selected in the Settings UI.
    pub fn active_scope(&self) -> &SettingScope {
        &self.active_scope
    }

    /// Switch the visible active scope selection in the Settings UI.
    ///
    /// Does NOT alter or discard captured failed writes belonging to other scopes.
    pub fn select_scope(&mut self, scope: SettingScope) {
        self.active_scope = scope;
    }

    /// Mark a scope as deleted/disconnected so subsequent writes targeting it refuse explicitly.
    pub fn mark_scope_unavailable(&mut self, scope: SettingScope, reason: impl Into<String>) {
        self.unavailable_scopes.insert(scope, reason.into());
    }

    /// Restore availability of a previously disconnected scope.
    pub fn mark_scope_available(&mut self, scope: &SettingScope) {
        self.unavailable_scopes.remove(scope);
    }

    /// Seed an initial owner value without incrementing `write_count` (for fixture/bootstrap hydration).
    pub fn seed_value(
        &mut self,
        scope: SettingScope,
        key: impl Into<String>,
        value: Value,
    ) -> Result<(), SettingsError> {
        let record = self.records.entry(scope).or_default();
        record.values.insert(key.into(), value);
        self.flush()
    }

    /// Read the authoritative record for one scope.
    pub fn scope_record(&self, scope: &SettingScope) -> ScopeSettingsRecord {
        self.records.get(scope).cloned().unwrap_or_default()
    }

    /// Read a raw setting value directly in `scope`, if set.
    pub fn get_exact(&self, scope: &SettingScope, key: &str) -> Option<&Value> {
        self.records.get(scope).and_then(|rec| rec.values.get(key))
    }

    /// Resolve effective setting value following Project -> Environment -> Device -> Default inheritance.
    pub fn resolve_effective(&self, scope: &SettingScope, key: &str) -> EffectiveSetting {
        let chain: Vec<SettingScope> = match scope {
            SettingScope::Device => vec![SettingScope::Device],
            SettingScope::Environment { environment_id } => vec![
                SettingScope::Environment {
                    environment_id: environment_id.clone(),
                },
                SettingScope::Device,
            ],
            SettingScope::Project {
                environment_id,
                project_id,
            } => vec![
                SettingScope::Project {
                    environment_id: environment_id.clone(),
                    project_id: project_id.clone(),
                },
                SettingScope::Environment {
                    environment_id: environment_id.clone(),
                },
                SettingScope::Device,
            ],
        };

        for candidate in chain {
            if let Some(rec) = self.records.get(&candidate)
                && let Some(val) = rec.values.get(key)
            {
                return EffectiveSetting {
                    key: key.to_string(),
                    value: val.clone(),
                    source_scope: Some(candidate),
                    is_overridden: true,
                    revision: rec.revision,
                };
            }
        }

        let default_val = self
            .definitions
            .get(key)
            .map_or(Value::Null, |def| def.default_value.clone());
        EffectiveSetting {
            key: key.to_string(),
            value: default_val,
            source_scope: None,
            is_overridden: false,
            revision: Revision(0),
        }
    }

    /// Apply a scoped setting write against its captured `target_scope` and optional expected revision.
    ///
    /// On failure, the owner record stays unchanged and the failure is recorded under
    /// `target_scope` so an explicit retry targets the original scope even if `active_scope`
    /// changed in the meantime.
    pub fn write_scoped(
        &mut self,
        target_scope: SettingScope,
        key: impl Into<String>,
        value: Value,
        expected_revision: Option<Revision>,
        injected_error: Option<&str>,
    ) -> Result<Revision, SettingsError> {
        let key = key.into();
        let current_revision = self
            .records
            .get(&target_scope)
            .map_or(Revision(0), |rec| rec.revision);

        if let Some(reason) = self.unavailable_scopes.get(&target_scope) {
            let err = SettingsError::TargetUnavailable {
                scope: format!("{} ({reason})", target_scope.display_label()),
            };
            self.record_failure(target_scope, key, value, current_revision, &err);
            return Err(err);
        }

        if let Some(expected) = expected_revision
            && expected != current_revision
        {
            let err = SettingsError::RevisionConflict {
                scope: target_scope.display_label(),
                expected,
                actual: current_revision,
            };
            self.record_failure(target_scope, key, value, expected, &err);
            return Err(err);
        }

        if let Some(reason) = injected_error {
            let err = SettingsError::OwnerRejected {
                scope: target_scope.display_label(),
                reason: reason.to_string(),
            };
            self.record_failure(target_scope, key, value, current_revision, &err);
            return Err(err);
        }

        let record = self.records.entry(target_scope.clone()).or_default();
        record.values.insert(key, value);
        record.revision = record.revision.next();
        record.write_count = record.write_count.saturating_add(1);
        let new_revision = record.revision;
        self.failed_writes.remove(&target_scope);
        self.flush()?;
        Ok(new_revision)
    }

    /// Retry a previously failed write for `target_scope` without using `active_scope`.
    pub fn retry_failed_write(
        &mut self,
        target_scope: &SettingScope,
        injected_error: Option<&str>,
    ) -> Result<Revision, SettingsError> {
        let failed = self
            .failed_writes
            .get(target_scope)
            .cloned()
            .ok_or_else(|| SettingsError::NoFailedWrite {
                scope: target_scope.display_label(),
            })?;
        self.write_scoped(
            failed.scope,
            failed.key,
            failed.desired_value,
            Some(failed.expected_revision),
            injected_error,
        )
    }

    /// Reset a key in `target_scope` back to its inherited or default value.
    pub fn reset_key(
        &mut self,
        target_scope: &SettingScope,
        key: &str,
    ) -> Result<Revision, SettingsError> {
        if let Some(reason) = self.unavailable_scopes.get(target_scope) {
            return Err(SettingsError::TargetUnavailable {
                scope: format!("{} ({reason})", target_scope.display_label()),
            });
        }
        let record = self.records.entry(target_scope.clone()).or_default();
        record.values.remove(key);
        record.revision = record.revision.next();
        record.write_count = record.write_count.saturating_add(1);
        let rev = record.revision;
        self.failed_writes.remove(target_scope);
        self.flush()?;
        Ok(rev)
    }

    /// Explicit named-target bulk write across environments returning partial outcomes (`PTD-012`).
    pub fn write_all_environments(
        &mut self,
        targets: &[EnvironmentId],
        key: &str,
        value: Value,
    ) -> BulkWriteReport {
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();
        for env_id in targets {
            let scope = SettingScope::Environment {
                environment_id: env_id.clone(),
            };
            match self.write_scoped(scope, key.to_string(), value.clone(), None, None) {
                Ok(_) => succeeded.push(env_id.clone()),
                Err(err) => failed.push((env_id.clone(), err.to_string())),
            }
        }
        BulkWriteReport { succeeded, failed }
    }

    /// Inspect all currently failed writes keyed by their original captured scope.
    pub fn failed_writes(&self) -> &BTreeMap<SettingScope, FailedSettingWrite> {
        &self.failed_writes
    }

    /// Return the failed write for a specific scope, if any.
    pub fn failed_write_for(&self, scope: &SettingScope) -> Option<&FailedSettingWrite> {
        self.failed_writes.get(scope)
    }

    /// Return the first failed environment scope label if one exists.
    pub fn first_failed_environment(&self) -> Option<&EnvironmentId> {
        self.failed_writes.keys().find_map(|scope| match scope {
            SettingScope::Environment { environment_id } => Some(environment_id),
            SettingScope::Project { environment_id, .. } => Some(environment_id),
            SettingScope::Device => None,
        })
    }

    fn record_failure(
        &mut self,
        scope: SettingScope,
        key: String,
        desired_value: Value,
        expected_revision: Revision,
        err: &SettingsError,
    ) {
        self.failed_writes.insert(
            scope.clone(),
            FailedSettingWrite {
                scope,
                key,
                desired_value,
                expected_revision,
                error_message: err.to_string(),
            },
        );
    }

    fn flush(&self) -> Result<(), SettingsError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| SettingsError::Io(err.to_string()))?;
        }
        let persisted = PersistedSettingsFile {
            schema_version: PersistedSettingsFile::CURRENT_SCHEMA_VERSION,
            scopes: self
                .records
                .iter()
                .map(|(scope, rec)| (scope.storage_key(), rec.clone()))
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted)
            .map_err(|err| SettingsError::Io(err.to_string()))?;
        atomic_write(path, &bytes).map_err(|err| SettingsError::Io(err.to_string()))
    }
}

/// Write bytes atomically by writing to a sibling temp file and renaming into place.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);
    fs::write(&tmp_path, bytes)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn parse_storage_key(raw: &str) -> Option<SettingScope> {
    if raw == "device" {
        return Some(SettingScope::Device);
    }
    if let Some(env_id) = raw.strip_prefix("env:") {
        return EnvironmentId::try_new(env_id)
            .ok()
            .map(|environment_id| SettingScope::Environment { environment_id });
    }
    if let Some(rest) = raw.strip_prefix("project:") {
        let (env_id, proj_id) = rest.split_once(':')?;
        return Some(SettingScope::Project {
            environment_id: EnvironmentId::try_new(env_id).ok()?,
            project_id: ProjectId::try_new(proj_id).ok()?,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn failed_write_retains_captured_target_across_scope_switch_and_retries_once() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let mut store = SettingsStore::open(&path);

        let scope_a = SettingScope::Environment {
            environment_id: EnvironmentId::new("A"),
        };
        let scope_b = SettingScope::Environment {
            environment_id: EnvironmentId::new("B"),
        };
        store
            .seed_value(
                scope_a.clone(),
                "test.preference",
                Value::String("old-A".into()),
            )
            .expect("seed A");
        store
            .seed_value(
                scope_b.clone(),
                "test.preference",
                Value::String("old-B".into()),
            )
            .expect("seed B");

        store.select_scope(scope_a.clone());
        let err = store
            .write_scoped(
                scope_a.clone(),
                "test.preference",
                Value::String("new-A".into()),
                None,
                Some("simulated transport failure"),
            )
            .expect_err("injected write failure");
        assert!(matches!(err, SettingsError::OwnerRejected { .. }));

        // Switch active selection to B; failure must remain bound to A.
        store.select_scope(scope_b.clone());
        assert_eq!(
            store.first_failed_environment().map(EnvironmentId::as_str),
            Some("A")
        );
        assert_eq!(
            store.get_exact(&scope_a, "test.preference"),
            Some(&Value::String("old-A".into()))
        );

        // Retry A explicitly: commits A once, leaves B untouched.
        store
            .retry_failed_write(&scope_a, None)
            .expect("retry A succeeds");
        assert!(store.failed_writes().is_empty());

        // Independent readback from disk confirms durable state and exact counts.
        let reopened = SettingsStore::open(&path);
        let rec_a = reopened.scope_record(&scope_a);
        let rec_b = reopened.scope_record(&scope_b);
        assert_eq!(
            rec_a.values.get("test.preference"),
            Some(&Value::String("new-A".into()))
        );
        assert_eq!(rec_a.write_count, 1);
        assert_eq!(
            rec_b.values.get("test.preference"),
            Some(&Value::String("old-B".into()))
        );
        assert_eq!(rec_b.write_count, 0);
    }

    #[test]
    fn bulk_environment_write_reports_partial_outcomes() {
        let mut store = SettingsStore::new_in_memory();
        let env_a = EnvironmentId::new("env-a");
        let env_b = EnvironmentId::new("env-b");
        store.mark_scope_unavailable(
            SettingScope::Environment {
                environment_id: env_b.clone(),
            },
            "disconnected",
        );

        let report = store.write_all_environments(
            &[env_a.clone(), env_b.clone()],
            "test.preference",
            Value::String("shared".into()),
        );
        assert_eq!(report.succeeded, vec![env_a]);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, env_b);
    }
}
