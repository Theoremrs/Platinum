//! Local source discovery, preview screening, per-source connection controls,
//! offline last-known coverage, and paired-device sync status
//! (`SPEC-THEOREM-MEMORY-AND-DISCOVERY-1.0` §1, §3.4, §10, `TR-MD-08`, `TR-MD-26`, `M14`).
//!
//! CRITICAL INVARIANT (§3.4 / M14):
//! Platinum NEVER runs a machine-wide scan automatically on startup or sign-up.
//! [`LocalSourceDiscoverer`] performs filesystem inspection ONLY when
//! [`LocalSourceDiscoverer::preview_explicit_roots`] is invoked for explicit
//! user-opted-in paths.

use crate::onboarding::{IntakeStartingChoice, ProcessingMode, SourcePermissionGrants};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Coding and history source families supported for explicit local discovery (§3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodingSourceKind {
    ClaudeCode,
    Codex,
    OpenCode,
    Carry,
    CursorDesktop,
    CursorCli,
    GeneralArchive,
}

impl CodingSourceKind {
    pub const fn adapter_id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Carry => "carry",
            Self::CursorDesktop => "cursor_desktop",
            Self::CursorCli => "cursor_cli",
            Self::GeneralArchive => "general_archive",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Carry => "Carry",
            Self::CursorDesktop => "Cursor desktop",
            Self::CursorCli => "Cursor CLI",
            Self::GeneralArchive => "General archive",
        }
    }

    pub const fn is_coding_source(self) -> bool {
        !matches!(self, Self::GeneralArchive)
    }
}

/// Lifecycle state of one connected source (`api-contract.md` §2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    #[default]
    Active,
    Paused,
    Disconnected,
    Stopped,
    Erasing,
    Error,
}

impl SourceStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Paused => "Paused",
            Self::Disconnected => "Disconnected",
            Self::Stopped => "Stopped",
            Self::Erasing => "Erasing",
            Self::Error => "Error",
        }
    }
}

/// Control commands applicable to a source connection (`api-contract.md` §2, §1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum SourceControlCommand {
    Pause,
    Resume,
    Retry,
    NarrowScope { narrowed_partitions: Vec<String> },
    Disconnect { retain_allowed_history: bool },
    StopUsing,
    RemoveImportedData,
}

/// Half-open covered date/time interval for a source (`api-contract.md` §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageInterval {
    pub start: String,
    pub end: String,
}

/// Known coverage gap with explicit reason (`api-contract.md` §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageGap {
    pub start: String,
    pub end: String,
    pub reason: String,
}

/// Per-stage intake counters kept strictly separate (`TR-MD-07`, `api-contract.md` §2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageCounts {
    #[serde(default)]
    pub read: u64,
    #[serde(default)]
    pub filed: u64,
    #[serde(default)]
    pub searchable: u64,
    #[serde(default)]
    pub hypotheses_pending: u64,
    #[serde(default)]
    pub applied: u64,
    #[serde(default)]
    pub duplicate: u64,
    #[serde(default)]
    pub excluded: u64,
    #[serde(default)]
    pub quarantined: u64,
    #[serde(default)]
    pub failed: u64,
}

/// Actionable error attached to a source connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionableSourceError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_ref: Option<String>,
}

/// Warning flagging personal/mixed content inside a coding transcript root (§1, M14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixedContentWarning {
    pub item_ref: String,
    pub reason: String,
    pub suggested_exclusion: bool,
}

/// Explicitly opted-in root proposed for local preview inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptedInSourceRoot {
    pub kind: CodingSourceKind,
    pub path: PathBuf,
}

/// Read-only preview result for one opted-in local source root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredSourceRoot {
    pub adapter: String,
    pub kind: CodingSourceKind,
    pub path: PathBuf,
    pub exists: bool,
    pub estimated_files: u64,
    pub storage_location: String,
    pub mixed_content_warnings: Vec<MixedContentWarning>,
    pub withholds_life_profile: bool,
}

/// Local preview generated before connecting any source (§1, §3.4, M14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDiscoveryPreview {
    pub preset: IntakeStartingChoice,
    pub processing_mode: ProcessingMode,
    pub storage_location: String,
    pub remote_processing_disclosed: bool,
    pub withholds_general_life_profile: bool,
    pub roots: Vec<DiscoveredSourceRoot>,
    pub mixed_content_warnings: Vec<MixedContentWarning>,
}

/// Explicit-only local source discoverer. Never scans automatically on sign-up (§3.4, M14).
#[derive(Debug, Clone, Default)]
pub struct LocalSourceDiscoverer {
    explicit_preview_count: u64,
}

impl LocalSourceDiscoverer {
    /// Create a discoverer. Performs zero filesystem access on construction.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            explicit_preview_count: 0,
        }
    }

    /// Number of explicit user-triggered preview runs executed so far.
    #[must_use]
    pub const fn explicit_preview_count(&self) -> u64 {
        self.explicit_preview_count
    }

    /// Inspect ONLY the explicitly provided opted-in source roots in read-only mode.
    ///
    /// For `IntakeStartingChoice::CodingHistory`, skips non-coding roots, flags mixed
    /// personal material for exclusion, and withholds general life profile creation.
    pub fn preview_explicit_roots(
        &mut self,
        preset: IntakeStartingChoice,
        processing_mode: ProcessingMode,
        storage_location: impl Into<String>,
        opted_in_roots: &[OptedInSourceRoot],
    ) -> LocalDiscoveryPreview {
        self.explicit_preview_count = self.explicit_preview_count.saturating_add(1);
        let storage_location = storage_location.into();
        let withholds_life_profile = preset.withholds_general_life_profile();
        let mut roots = Vec::new();
        let mut all_warnings = Vec::new();

        if preset != IntakeStartingChoice::StartFresh {
            for root in opted_in_roots {
                if preset == IntakeStartingChoice::CodingHistory && !root.kind.is_coding_source() {
                    continue;
                }
                let discovered = inspect_root_read_only(
                    root,
                    &storage_location,
                    withholds_life_profile,
                );
                all_warnings.extend(discovered.mixed_content_warnings.iter().cloned());
                roots.push(discovered);
            }
        }

        LocalDiscoveryPreview {
            preset,
            processing_mode,
            storage_location,
            remote_processing_disclosed: processing_mode.allows_remote_processing(),
            withholds_general_life_profile: withholds_life_profile,
            roots,
            mixed_content_warnings: all_warnings,
        }
    }
}

fn inspect_root_read_only(
    root: &OptedInSourceRoot,
    storage_location: &str,
    screen_mixed_personal: bool,
) -> DiscoveredSourceRoot {
    let exists = root.path.exists();
    let mut estimated_files = 0_u64;
    let mut mixed_content_warnings = Vec::new();

    if exists {
        collect_root_preview(
            &root.path,
            0,
            &mut estimated_files,
            screen_mixed_personal,
            &mut mixed_content_warnings,
        );
    }

    DiscoveredSourceRoot {
        adapter: root.kind.adapter_id().to_string(),
        kind: root.kind,
        path: root.path.clone(),
        exists,
        estimated_files,
        storage_location: storage_location.to_string(),
        mixed_content_warnings,
        withholds_life_profile: screen_mixed_personal,
    }
}

const MAX_PREVIEW_DEPTH: usize = 3;
const MAX_PREVIEW_FILES: u64 = 500;

fn collect_root_preview(
    path: &Path,
    depth: usize,
    estimated_files: &mut u64,
    screen_mixed_personal: bool,
    warnings: &mut Vec<MixedContentWarning>,
) {
    if depth > MAX_PREVIEW_DEPTH || *estimated_files >= MAX_PREVIEW_FILES {
        return;
    }
    if path.is_file() {
        *estimated_files = estimated_files.saturating_add(1);
        if screen_mixed_personal
            && let Some(warn) = screen_file_for_mixed_content(path)
        {
            warnings.push(warn);
        }
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        if *estimated_files >= MAX_PREVIEW_FILES {
            break;
        }
        collect_root_preview(
            &entry.path(),
            depth + 1,
            estimated_files,
            screen_mixed_personal,
            warnings,
        );
    }
}

fn screen_file_for_mixed_content(path: &Path) -> Option<MixedContentWarning> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let personal_markers = ["personal", "journal", "diary", "medical", "therapy", "bank"];
    if personal_markers.iter().any(|marker| name.contains(marker)) {
        return Some(MixedContentWarning {
            item_ref: path.display().to_string(),
            reason: "Possible personal material inside coding root; review or exclude before import."
                .into(),
            suggested_exclusion: true,
        });
    }
    None
}

/// Client-side projection of a connected source with offline last-known coverage (§1, §10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectionSummary {
    pub id: String,
    pub adapter: String,
    pub preset: String,
    pub account_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_ref: Option<String>,
    pub status: SourceStatus,
    #[serde(default)]
    pub keep_up_to_date: bool,
    #[serde(default)]
    pub grant_revision: u64,
    #[serde(default)]
    pub policy_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<String>,
    #[serde(default)]
    pub covered_intervals: Vec<CoverageInterval>,
    #[serde(default)]
    pub gaps: Vec<CoverageGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<String>,
    pub processing_location: String,
    #[serde(default)]
    pub counts: StageCounts,
    #[serde(default)]
    pub actionable_errors: Vec<ActionableSourceError>,
    #[serde(default)]
    pub permissions: SourcePermissionGrants,
    #[serde(default)]
    pub offline_cached: bool,
    #[serde(default)]
    pub surviving_independent_records: Vec<String>,
}

/// Pairing and background helper status for a local processor device (`M14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PairedProcessorStatus {
    Connected,
    Pairing,
    Disconnected {
        last_seen_at: Option<String>,
        last_known_coverage: Vec<CoverageInterval>,
    },
    Unavailable { reason: String },
}

/// State of a paired local processor device surfaced in `DevicesView` (`M14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceState {
    pub device_id: String,
    pub label: String,
    pub status: PairedProcessorStatus,
    pub background_sync_enabled: bool,
    pub processing_mode: ProcessingMode,
    pub pending_local_changes: u64,
}

impl PairedDeviceState {
    /// Recovery controls offered when a paired device disconnects (no silent remote upload!).
    #[must_use]
    pub fn recovery_options(&self) -> Vec<&'static str> {
        match &self.status {
            PairedProcessorStatus::Connected => vec!["Pause background sync", "Disconnect device"],
            PairedProcessorStatus::Pairing => vec!["Cancel pairing"],
            PairedProcessorStatus::Disconnected { .. } | PairedProcessorStatus::Unavailable { .. } => {
                vec![
                    "Reconnect paired device",
                    "Wait offline (keep last-known coverage)",
                    "Switch to explicit hosted opt-in",
                ]
            }
        }
    }
}

/// Pure controller-owned projection of sources, offline coverage, and paired local devices.
#[derive(Debug, Clone, Default)]
pub struct SourcesState {
    sources: BTreeMap<String, SourceConnectionSummary>,
    paired_devices: BTreeMap<String, PairedDeviceState>,
    pub last_preview: Option<LocalDiscoveryPreview>,
}

impl SourcesState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert_source(&mut self, source: SourceConnectionSummary) {
        self.sources.insert(source.id.clone(), source);
    }

    pub fn source(&self, id: &str) -> Option<&SourceConnectionSummary> {
        self.sources.get(id)
    }

    pub fn all_sources(&self) -> impl Iterator<Item = &SourceConnectionSummary> {
        self.sources.values()
    }

    pub fn upsert_paired_device(&mut self, device: PairedDeviceState) {
        self.paired_devices.insert(device.device_id.clone(), device);
    }

    pub fn paired_device(&self, device_id: &str) -> Option<&PairedDeviceState> {
        self.paired_devices.get(device_id)
    }

    pub fn paired_devices(&self) -> impl Iterator<Item = &PairedDeviceState> {
        self.paired_devices.values()
    }

    /// Apply a source lifecycle control command locally (mirroring the owner contract).
    pub fn apply_control(
        &mut self,
        source_id: &str,
        command: &SourceControlCommand,
        surviving_independent_records: Vec<String>,
    ) -> Option<&SourceConnectionSummary> {
        let source = self.sources.get_mut(source_id)?;
        match command {
            SourceControlCommand::Pause => {
                source.status = SourceStatus::Paused;
            }
            SourceControlCommand::Resume | SourceControlCommand::Retry => {
                source.status = SourceStatus::Active;
                source.actionable_errors.clear();
            }
            SourceControlCommand::NarrowScope { .. } => {
                source.grant_revision = source.grant_revision.saturating_add(1);
            }
            SourceControlCommand::Disconnect {
                retain_allowed_history,
            } => {
                source.status = SourceStatus::Disconnected;
                source.keep_up_to_date = false;
                if !retain_allowed_history {
                    source.surviving_independent_records = surviving_independent_records;
                }
            }
            SourceControlCommand::StopUsing => {
                source.status = SourceStatus::Stopped;
                source.keep_up_to_date = false;
                source.policy_epoch = source.policy_epoch.saturating_add(1);
            }
            SourceControlCommand::RemoveImportedData => {
                source.status = SourceStatus::Erasing;
                source.keep_up_to_date = false;
                source.policy_epoch = source.policy_epoch.saturating_add(1);
                source.surviving_independent_records = surviving_independent_records;
            }
        }
        self.sources.get(source_id)
    }

    /// Mark a paired device disconnected, preserving last-known coverage on its sources
    /// without silently uploading or switching to hosted processing (`M14`).
    pub fn mark_paired_device_disconnected(
        &mut self,
        device_id: &str,
        last_seen_at: Option<String>,
    ) -> bool {
        let coverage: Vec<CoverageInterval> = self
            .sources
            .values()
            .filter(|s| s.device_ref.as_deref() == Some(device_id))
            .flat_map(|s| s.covered_intervals.iter().cloned())
            .collect();
        for source in self.sources.values_mut() {
            if source.device_ref.as_deref() == Some(device_id) {
                source.offline_cached = true;
            }
        }
        let Some(device) = self.paired_devices.get_mut(device_id) else {
            return false;
        };
        device.status = PairedProcessorStatus::Disconnected {
            last_seen_at,
            last_known_coverage: coverage,
        };
        device.background_sync_enabled = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn discoverer_never_scans_automatically_and_screens_mixed_coding_roots() {
        let dir = tempdir().expect("tempdir");
        let claude_dir = dir.path().join("claude-code");
        let cursor_dir = dir.path().join("cursor-desktop");
        let unrelated_dir = dir.path().join("unrelated-documents");
        fs::create_dir_all(&claude_dir).expect("claude dir");
        fs::create_dir_all(&cursor_dir).expect("cursor dir");
        fs::create_dir_all(&unrelated_dir).expect("unrelated dir");

        fs::write(claude_dir.join("session-001.jsonl"), "{}").expect("session");
        fs::write(claude_dir.join("personal-diary-note.md"), "private").expect("mixed");
        fs::write(cursor_dir.join("state.vscdb"), "sqlite").expect("cursor db");
        fs::write(unrelated_dir.join("personal-tax.pdf"), "untouched").expect("unrelated");

        let mut discoverer = LocalSourceDiscoverer::new();
        assert_eq!(
            discoverer.explicit_preview_count(),
            0,
            "no scan may occur before explicit user preview"
        );

        let preview = discoverer.preview_explicit_roots(
            IntakeStartingChoice::CodingHistory,
            ProcessingMode::LocalOnly,
            "Local owner store (~/.theorem)",
            &[
                OptedInSourceRoot {
                    kind: CodingSourceKind::ClaudeCode,
                    path: claude_dir,
                },
                OptedInSourceRoot {
                    kind: CodingSourceKind::CursorDesktop,
                    path: cursor_dir,
                },
                OptedInSourceRoot {
                    kind: CodingSourceKind::GeneralArchive,
                    path: unrelated_dir,
                },
            ],
        );

        assert_eq!(discoverer.explicit_preview_count(), 1);
        assert!(preview.withholds_general_life_profile);
        assert!(!preview.remote_processing_disclosed);
        assert_eq!(preview.roots.len(), 2, "general archive excluded in coding-only");
        assert_eq!(preview.mixed_content_warnings.len(), 1);
        assert!(preview.mixed_content_warnings[0].suggested_exclusion);
        assert!(
            preview.mixed_content_warnings[0]
                .item_ref
                .contains("personal-diary-note.md")
        );
    }

    #[test]
    fn source_controls_and_paired_device_disconnect_preserve_offline_coverage() {
        let mut state = SourcesState::new();
        state.upsert_paired_device(PairedDeviceState {
            device_id: "mac-studio".into(),
            label: "Mac Studio".into(),
            status: PairedProcessorStatus::Connected,
            background_sync_enabled: true,
            processing_mode: ProcessingMode::PairedDevice,
            pending_local_changes: 0,
        });
        state.upsert_source(SourceConnectionSummary {
            id: "src-1".into(),
            adapter: "cursor_desktop".into(),
            preset: "coding_history".into(),
            account_ref: "local".into(),
            device_ref: Some("mac-studio".into()),
            status: SourceStatus::Active,
            keep_up_to_date: true,
            grant_revision: 1,
            policy_epoch: 1,
            last_success_at: Some("2026-11-26T10:00:00Z".into()),
            covered_intervals: vec![CoverageInterval {
                start: "2026-11-20".into(),
                end: "2026-11-26".into(),
            }],
            gaps: vec![CoverageGap {
                start: "2026-11-26".into(),
                end: "2026-11-27".into(),
                reason: "device offline".into(),
            }],
            next_check_at: None,
            processing_location: "paired_device".into(),
            counts: StageCounts {
                read: 12,
                filed: 12,
                searchable: 10,
                hypotheses_pending: 2,
                ..StageCounts::default()
            },
            actionable_errors: Vec::new(),
            permissions: SourcePermissionGrants::default(),
            offline_cached: false,
            surviving_independent_records: Vec::new(),
        });

        state.apply_control("src-1", &SourceControlCommand::Pause, Vec::new());
        assert_eq!(state.source("src-1").expect("src").status, SourceStatus::Paused);

        state.apply_control("src-1", &SourceControlCommand::Resume, Vec::new());
        assert_eq!(state.source("src-1").expect("src").status, SourceStatus::Active);

        assert!(state.mark_paired_device_disconnected(
            "mac-studio",
            Some("2026-11-26T11:00:00Z".into()),
        ));
        let dev = state.paired_device("mac-studio").expect("device");
        assert!(matches!(
            dev.status,
            PairedProcessorStatus::Disconnected { ref last_known_coverage, .. }
            if last_known_coverage.len() == 1
        ));
        assert_eq!(dev.processing_mode, ProcessingMode::PairedDevice);
        assert!(dev.recovery_options().contains(&"Reconnect paired device"));
        assert!(state.source("src-1").expect("src").offline_cached);

        state.apply_control(
            "src-1",
            &SourceControlCommand::RemoveImportedData,
            vec!["commitment:C@2".into()],
        );
        let removed = state.source("src-1").expect("src");
        assert_eq!(removed.status, SourceStatus::Erasing);
        assert!(!removed.keep_up_to_date);
        assert_eq!(removed.surviving_independent_records, vec!["commitment:C@2"]);
    }
}
