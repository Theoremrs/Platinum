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

/// Resumable onboarding step progression (`PTD-016`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingStep {
    ChooseEnvironment,
    ConfigureProvider,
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
}
