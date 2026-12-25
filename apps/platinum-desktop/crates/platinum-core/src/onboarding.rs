//! Resumable onboarding and local service/helper lifecycle ownership
//! (`PTD-016`, `PTD-AT-13`, `PTD-P06`).

use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Ownership contract for the Theorem service/helper process connected to this desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperOwnership {
    /// Connected to a pre-existing user-managed Theorem service. Closing Platinum
    /// detaches cleanly and MUST NOT kill the service.
    AttachedExisting,
    /// Launched by Platinum for this session. Closing Platinum terminates it cleanly
    /// unless `leave_background` was explicitly chosen.
    StartedByPlatinum,
}

impl HelperOwnership {
    /// Parse wire ownership identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "attached-existing" => Some(Self::AttachedExisting),
            "started-by-platinum" => Some(Self::StartedByPlatinum),
            _ => None,
        }
    }

    /// Whether quitting Platinum should terminate the helper process.
    #[must_use]
    pub const fn stops_on_client_quit(self, leave_background: bool) -> bool {
        matches!(self, Self::StartedByPlatinum) && !leave_background
    }
}

/// Starting source intake choice presented in onboarding and Sources (§1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeStartingChoice {
    CodingHistory,
    FullHistory,
    StartFresh,
}

impl IntakeStartingChoice {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::CodingHistory => "coding_history",
            Self::FullHistory => "full_history",
            Self::StartFresh => "start_fresh",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::CodingHistory => "Bring my coding history",
            Self::FullHistory => "Bring my full history",
            Self::StartFresh => "Start fresh",
        }
    }

    pub const fn withholds_general_life_profile(self) -> bool {
        matches!(self, Self::CodingHistory | Self::StartFresh)
    }
}

/// Processing location policy for source intake (§2, M14).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessingMode {
    #[default]
    LocalOnly,
    PairedDevice,
    HostedOptIn,
}

impl ProcessingMode {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::LocalOnly => "local_only",
            Self::PairedDevice => "paired_device",
            Self::HostedOptIn => "hosted_opt_in",
        }
    }

    pub const fn allows_remote_processing(self) -> bool {
        matches!(self, Self::HostedOptIn)
    }
}

/// Explicit per-source permission flags; every capability starts disabled (`false`)
/// and requires explicit user opt-in (§1, §2, M14).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePermissionGrants {
    #[serde(default)]
    pub allow_raw_storage: bool,
    #[serde(default)]
    pub allow_server_storage: bool,
    #[serde(default)]
    pub allow_cross_device_sync: bool,
    #[serde(default)]
    pub allow_remote_model: bool,
    #[serde(default)]
    pub allow_training: bool,
}

impl SourcePermissionGrants {
    /// Validate that no remote-only grant is requested on a local-only processing path.
    pub fn validate_for_mode(&self, mode: ProcessingMode) -> Result<(), OnboardingError> {
        if !mode.allows_remote_processing()
            && (self.allow_remote_model || self.allow_server_storage)
        {
            return Err(OnboardingError::RemoteFallbackForbidden);
        }
        Ok(())
    }
}

/// Per-source configuration recorded during onboarding (`keep_up_to_date` defaults `false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingSourceSelection {
    pub adapter: String,
    #[serde(default)]
    pub keep_up_to_date: bool,
    #[serde(default)]
    pub processing_mode: ProcessingMode,
    #[serde(default)]
    pub grants: SourcePermissionGrants,
}

/// Resumable onboarding step progression (`PTD-016`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingStep {
    ChooseEnvironment,
    ConfigureProvider,
    ChooseSources,
    SelectProject,
    Completed,
}

/// Durable onboarding state persisted atomically so crashes or restarts resume
/// without duplicating setup completion, accounts, machines, or helper launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OnboardingRecord {
    pub schema_version: u32,
    pub current_step: OnboardingStep,
    pub chosen_backend: Option<String>,
    pub server_url: Option<String>,
    pub server_ownership: HelperOwnership,
    pub leave_background: bool,
    pub completed: bool,
    pub setup_completion_count: u64,
    pub registered_environments: Vec<String>,
    pub registered_projects: Vec<String>,
    #[serde(default)]
    pub starting_choice: Option<IntakeStartingChoice>,
    #[serde(default)]
    pub default_processing_mode: ProcessingMode,
    #[serde(default)]
    pub default_permissions: SourcePermissionGrants,
    #[serde(default)]
    pub source_selections: Vec<OnboardingSourceSelection>,
}

impl Default for OnboardingRecord {
    fn default() -> Self {
        Self {
            schema_version: 1,
            current_step: OnboardingStep::ChooseEnvironment,
            chosen_backend: None,
            server_url: None,
            server_ownership: HelperOwnership::AttachedExisting,
            leave_background: false,
            completed: false,
            setup_completion_count: 0,
            registered_environments: Vec::new(),
            registered_projects: Vec::new(),
            starting_choice: None,
            default_processing_mode: ProcessingMode::LocalOnly,
            default_permissions: SourcePermissionGrants::default(),
            source_selections: Vec::new(),
        }
    }
}

/// Errors produced by onboarding persistence.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OnboardingError {
    #[error("onboarding I/O failed: {0}")]
    Io(String),
    #[error("onboarding JSON failed: {0}")]
    Json(String),
    #[error("remote model or server storage cannot be enabled on a local-only processing path")]
    RemoteFallbackForbidden,
}

/// Durable controller for onboarding steps and idempotent completion.
#[derive(Debug, Clone)]
pub struct OnboardingStore {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    record: OnboardingRecord,
}

impl Default for OnboardingStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl OnboardingStore {
    /// Create an in-memory onboarding store.
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            quarantined: None,
            record: OnboardingRecord::default(),
        }
    }

    /// Open or initialize a disk-backed onboarding store.
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (record, quarantined) = load_or_quarantine(&path);
        Self {
            storage_path: Some(path),
            quarantined,
            record,
        }
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Read current durable onboarding record.
    pub fn record(&self) -> &OnboardingRecord {
        &self.record
    }

    /// Configure helper ownership profile.
    pub fn configure_helper(
        &mut self,
        ownership: HelperOwnership,
        leave_background: bool,
    ) -> Result<(), OnboardingError> {
        self.record.server_ownership = ownership;
        self.record.leave_background = leave_background;
        self.flush()
    }

    /// Step 1: Select Theorem environment idempotently.
    pub fn choose_theorem(
        &mut self,
        environment_id: impl Into<String>,
        server_url: impl Into<String>,
    ) -> Result<(), OnboardingError> {
        let env_id = environment_id.into();
        self.record.chosen_backend = Some("theorem".to_string());
        self.record.server_url = Some(server_url.into());
        if !self.record.registered_environments.contains(&env_id) {
            self.record.registered_environments.push(env_id);
        }
        if !self.record.completed {
            self.record.current_step = OnboardingStep::ConfigureProvider;
        }
        self.flush()
    }

    /// Step 2: Advance after provider check/readiness.
    pub fn mark_provider_ready(&mut self) -> Result<(), OnboardingError> {
        if !self.record.completed {
            self.record.current_step = OnboardingStep::SelectProject;
        }
        self.flush()
    }

    /// Record the §1 starting choice (`CodingHistory`, `FullHistory`, or `StartFresh`).
    pub fn choose_starting_intake(
        &mut self,
        choice: IntakeStartingChoice,
    ) -> Result<(), OnboardingError> {
        self.record.starting_choice = Some(choice);
        if !self.record.completed {
            self.record.current_step = OnboardingStep::ChooseSources;
        }
        self.flush()
    }

    /// Update default processing mode and explicit permission flags without silent remote fallback.
    pub fn set_default_source_policy(
        &mut self,
        mode: ProcessingMode,
        grants: SourcePermissionGrants,
    ) -> Result<(), OnboardingError> {
        grants.validate_for_mode(mode)?;
        self.record.default_processing_mode = mode;
        self.record.default_permissions = grants;
        self.flush()
    }

    /// Upsert one source selection idempotently, enforcing local-only boundary rules.
    pub fn configure_source_selection(
        &mut self,
        adapter: impl Into<String>,
        keep_up_to_date: bool,
        processing_mode: ProcessingMode,
        grants: SourcePermissionGrants,
    ) -> Result<(), OnboardingError> {
        grants.validate_for_mode(processing_mode)?;
        let adapter = adapter.into();
        let entry = OnboardingSourceSelection {
            adapter: adapter.clone(),
            keep_up_to_date,
            processing_mode,
            grants,
        };
        if let Some(existing) = self
            .record
            .source_selections
            .iter_mut()
            .find(|item| item.adapter == adapter)
        {
            *existing = entry;
        } else {
            self.record.source_selections.push(entry);
        }
        self.flush()
    }

    /// Step 3: Register an initial project idempotently.
    pub fn register_project(
        &mut self,
        project_id: impl Into<String>,
    ) -> Result<(), OnboardingError> {
        let project_id = project_id.into();
        if !self.record.registered_projects.contains(&project_id) {
            self.record.registered_projects.push(project_id);
        }
        self.flush()
    }

    /// Mark onboarding completed idempotently (`PTD-016`, `PTD-AT-13`).
    ///
    /// Calling `complete()` again on subsequent launches or restarts NEVER increments
    /// `setup_completion_count` a second time.
    pub fn complete(&mut self) -> Result<(), OnboardingError> {
        if !self.record.completed {
            self.record.completed = true;
            self.record.current_step = OnboardingStep::Completed;
            self.record.setup_completion_count =
                self.record.setup_completion_count.saturating_add(1);
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&self) -> Result<(), OnboardingError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.record)
            .map_err(|err| OnboardingError::Json(err.to_string()))?;
        atomic_write(path, &bytes).map_err(|err| OnboardingError::Io(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn onboarding_completion_is_idempotent_across_restart() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("onboarding.json");

        let mut store = OnboardingStore::open(&path);
        store
            .configure_helper(HelperOwnership::StartedByPlatinum, false)
            .expect("config");
        store
            .choose_theorem("local-mac", "http://127.0.0.1:4100")
            .expect("choose");
        store.complete().expect("complete first time");
        assert!(store.record().completed);
        assert_eq!(store.record().setup_completion_count, 1);

        // Simulate restart and repeated call: count must stay 1.
        let mut reopened = OnboardingStore::open(&path);
        reopened.complete().expect("complete second time");
        assert!(reopened.record().completed);
        assert_eq!(reopened.record().setup_completion_count, 1);
        assert!(
            reopened
                .record()
                .server_ownership
                .stops_on_client_quit(false)
        );
        assert!(
            !HelperOwnership::AttachedExisting.stops_on_client_quit(false),
            "attached existing service must survive quit"
        );
    }

    #[test]
    fn legacy_onboarding_json_deserializes_with_safe_source_defaults() {
        let legacy_json = r#"{
            "schema_version": 1,
            "current_step": "select_project",
            "chosen_backend": "theorem",
            "server_url": "http://127.0.0.1:4100",
            "server_ownership": "attached-existing",
            "leave_background": true,
            "completed": false,
            "setup_completion_count": 0,
            "registered_environments": ["local"],
            "registered_projects": []
        }"#;
        let rec: OnboardingRecord =
            serde_json::from_str(legacy_json).expect("legacy onboarding json must still parse");
        assert_eq!(rec.starting_choice, None);
        assert_eq!(rec.default_processing_mode, ProcessingMode::LocalOnly);
        assert!(!rec.default_permissions.allow_raw_storage);
        assert!(!rec.default_permissions.allow_server_storage);
        assert!(!rec.default_permissions.allow_cross_device_sync);
        assert!(!rec.default_permissions.allow_remote_model);
        assert!(!rec.default_permissions.allow_training);
        assert!(rec.source_selections.is_empty());
    }

    #[test]
    fn onboarding_starting_choice_and_local_only_refuse_silent_remote_fallback() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("onboarding.json");
        let mut store = OnboardingStore::open(&path);

        store
            .choose_starting_intake(IntakeStartingChoice::CodingHistory)
            .expect("choose coding history");
        assert_eq!(
            store.record().starting_choice,
            Some(IntakeStartingChoice::CodingHistory)
        );
        assert_eq!(store.record().current_step, OnboardingStep::ChooseSources);

        let mut perms = SourcePermissionGrants::default();
        assert!(!perms.allow_remote_model);
        perms.allow_remote_model = true;
        let err = store
            .configure_source_selection(
                "claude_code",
                false,
                ProcessingMode::LocalOnly,
                perms.clone(),
            )
            .expect_err("local-only path must refuse silent remote model permission");
        assert!(matches!(err, OnboardingError::RemoteFallbackForbidden));

        store
            .configure_source_selection(
                "claude_code",
                false,
                ProcessingMode::LocalOnly,
                SourcePermissionGrants::default(),
            )
            .expect("local-only selection with default permissions succeeds");
        let reopened = OnboardingStore::open(&path);
        assert_eq!(reopened.record().source_selections.len(), 1);
        assert!(!reopened.record().source_selections[0].keep_up_to_date);
        assert!(!reopened.record().source_selections[0].grants.allow_raw_storage);
    }
}
