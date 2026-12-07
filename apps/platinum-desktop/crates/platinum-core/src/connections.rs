//! Non-secret durable workspace connection descriptors, active selection identity,
//! uncertain-send admission records, and active-run stream cursors (`P4-04`, `F09`,
//! `P4-AT-18`, `P4-AT-19`, `P4-AT-25`, `P4-AT-26`).
//!
//! Secret bearer tokens NEVER appear in this file; they live strictly in the OS
//! Keychain / `CredentialStore` keyed by `(environment_id, account_id)`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::drafts::{ExecutionPermissionMode, ReasoningEffort};
use crate::file_context::AdmittedContextReceipt;
use crate::ids::{AccountId, EnvironmentId, ModelId, ProjectId, RunId, ScopedThreadKey};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;

pub const WORKSPACE_CONNECTIONS_SCHEMA_VERSION: u32 = 1;

fn scoped_thread_storage_key(key: &ScopedThreadKey) -> String {
    format!(
        "{}::{}",
        key.environment_id.as_str(),
        key.thread_id.as_str()
    )
}

/// Non-secret saved Theorem environment descriptor persisted across normal app launches (`F09`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedEnvironmentDescriptor {
    pub environment_id: EnvironmentId,
    pub label: String,
    pub base_url: String,
    pub selected_account: AccountId,
    pub selected_model: ModelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
}

/// The immutable record of one turn as Platinum admitted it (`P4-AT-26`).
///
/// It is written before the request leaves and kept until the owner's answer is known.
/// A retry or relaunch replays exactly these values under the same `idempotency_key`, so
/// the owner deduplicates the turn and never runs the provider twice, and nothing chosen
/// after admission (another model, mode or attachment) can leak into the replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnAdmission {
    pub thread_key: ScopedThreadKey,
    pub idempotency_key: String,
    /// The thread branch the turn extends (the owner requires one it knows).
    pub branch_id: String,
    pub prompt_text: String,
    pub expected_revision: u64,
    /// Local only: the owner takes no account; it acts as the bootstrap principal.
    pub account_id: AccountId,
    pub model_id: ModelId,
    pub effort: ReasoningEffort,
    /// Local only: recorded at admission; the owner neither receives nor enforces it.
    pub permission_mode: ExecutionPermissionMode,
    /// File context exactly as admitted, including the text sent as each excerpt.
    pub context_receipts: Vec<AdmittedContextReceipt>,
    pub upload_ids: Vec<String>,
}

/// Why a turn was not admitted. Either way it is not sent and nothing new is on file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionRefused {
    /// The thread already has an admitted turn whose outcome is not yet known. It names
    /// that turn by its idempotency key; the record itself stays on file, untouched.
    Unresolved { idempotency_key: String },
    /// The record could not be saved. Sent without one, a relaunch could not replay the
    /// turn under the same key, so its owner might run it twice.
    NotSaved { reason: String },
}

impl AdmissionRefused {
    /// What the user is told when a turn is refused as [`Self::Unresolved`].
    pub const UNRESOLVED_MESSAGE: &'static str =
        "The last message's outcome is not known yet. Retry or resolve it before sending another.";
}

impl std::fmt::Display for AdmissionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unresolved { .. } => f.write_str(Self::UNRESOLVED_MESSAGE),
            Self::NotSaved { reason } => write!(
                f,
                "This message was not sent: Platinum could not save its record ({reason}). \
                 Make sure the profile folder is writable and the disk has space, then send again."
            ),
        }
    }
}

impl std::error::Error for AdmissionRefused {}

/// Durable record of a run still in flight on a thread, so a relaunch reattaches to it
/// (`P4-AT-25`). It holds no cursor: the run's text and parts so far exist only in its
/// owner events, so a relaunch with no projection in memory replays the run from its
/// first event, which rebuilds the same projection without duplicating anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRunAttachment {
    pub thread_key: ScopedThreadKey,
    pub run_id: RunId,
}

/// Complete persisted non-secret workspace connection and recovery state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWorkspaceState {
    pub schema_version: u32,
    #[serde(default)]
    pub environments: BTreeMap<EnvironmentId, SavedEnvironmentDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_environment: Option<EnvironmentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_thread: Option<ScopedThreadKey>,
    #[serde(default)]
    pub pending_sends: BTreeMap<String, TurnAdmission>,
    #[serde(default)]
    pub active_runs: BTreeMap<String, ActiveRunAttachment>,
}

impl Default for SavedWorkspaceState {
    fn default() -> Self {
        Self {
            schema_version: WORKSPACE_CONNECTIONS_SCHEMA_VERSION,
            environments: BTreeMap::new(),
            active_environment: None,
            active_project: None,
            active_thread: None,
            pending_sends: BTreeMap::new(),
            active_runs: BTreeMap::new(),
        }
    }
}

/// Durable store backed by `<profile_dir>/connections.json`.
#[derive(Debug, Clone)]
pub struct WorkspaceConnectionsStore {
    storage_path: Option<PathBuf>,
    state: SavedWorkspaceState,
    quarantined: Option<QuarantinedFile>,
}

impl Default for WorkspaceConnectionsStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl WorkspaceConnectionsStore {
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            state: SavedWorkspaceState::default(),
            quarantined: None,
        }
    }

    /// Open the store at `path`. A damaged file is kept aside and the store starts empty
    /// (see [`load_or_quarantine`]).
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (state, quarantined) = load_or_quarantine(&path);
        Self {
            storage_path: Some(path),
            state,
            quarantined,
        }
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    pub fn state(&self) -> &SavedWorkspaceState {
        &self.state
    }

    pub fn upsert_environment(&mut self, desc: SavedEnvironmentDescriptor) -> io::Result<()> {
        self.state
            .environments
            .insert(desc.environment_id.clone(), desc);
        self.flush()
    }

    pub fn remove_environment(&mut self, env_id: &EnvironmentId) -> io::Result<()> {
        self.state.environments.remove(env_id);
        if self.state.active_environment.as_ref() == Some(env_id) {
            self.state.active_environment = None;
        }
        self.flush()
    }

    pub fn set_active_selection(
        &mut self,
        env_id: Option<EnvironmentId>,
        project_id: Option<ProjectId>,
        thread_key: Option<ScopedThreadKey>,
    ) -> io::Result<()> {
        self.state.active_environment = env_id;
        self.state.active_project = project_id;
        self.state.active_thread = thread_key;
        self.flush()
    }

    /// Record a turn before it is sent. A thread holds one unresolved admission at a time:
    /// while one is on file a new turn is refused and the existing record is untouched.
    /// A record that cannot be saved is withdrawn, and the turn refused.
    pub fn record_pending_send(
        &mut self,
        admission: TurnAdmission,
    ) -> Result<(), AdmissionRefused> {
        let key = scoped_thread_storage_key(&admission.thread_key);
        if let Some(unresolved) = self.state.pending_sends.get(&key) {
            return Err(AdmissionRefused::Unresolved {
                idempotency_key: unresolved.idempotency_key.clone(),
            });
        }
        self.state.pending_sends.insert(key.clone(), admission);
        self.flush().map_err(|err| {
            self.state.pending_sends.remove(&key);
            AdmissionRefused::NotSaved {
                reason: err.to_string(),
            }
        })
    }

    pub fn clear_pending_send(&mut self, thread_key: &ScopedThreadKey) -> io::Result<()> {
        match self
            .state
            .pending_sends
            .remove(&scoped_thread_storage_key(thread_key))
        {
            Some(_) => self.flush(),
            None => Ok(()),
        }
    }

    /// The owner admitted the thread's pending turn as `attachment`'s run: drop the turn's
    /// record and attach the run in one save, so no moment on disk holds neither.
    ///
    /// When the save fails the run is still attached for this session, since the owner
    /// is running it; the error tells the caller it will not reattach after a relaunch.
    pub fn admit_active_run(&mut self, attachment: ActiveRunAttachment) -> io::Result<()> {
        let key = scoped_thread_storage_key(&attachment.thread_key);
        self.state.pending_sends.remove(&key);
        self.state.active_runs.insert(key, attachment);
        self.flush()
    }

    pub fn pending_send(&self, thread_key: &ScopedThreadKey) -> Option<&TurnAdmission> {
        self.state
            .pending_sends
            .get(&scoped_thread_storage_key(thread_key))
    }

    pub fn record_active_run(&mut self, attachment: ActiveRunAttachment) -> io::Result<()> {
        self.state.active_runs.insert(
            scoped_thread_storage_key(&attachment.thread_key),
            attachment,
        );
        self.flush()
    }

    pub fn active_run(&self, thread_key: &ScopedThreadKey) -> Option<&ActiveRunAttachment> {
        self.state
            .active_runs
            .get(&scoped_thread_storage_key(thread_key))
    }

    pub fn clear_active_run(&mut self, thread_key: &ScopedThreadKey) -> io::Result<()> {
        match self
            .state
            .active_runs
            .remove(&scoped_thread_storage_key(thread_key))
        {
            Some(_) => self.flush(),
            None => Ok(()),
        }
    }

    /// Save the whole state. An in-memory store has nothing to save.
    pub fn flush(&self) -> io::Result<()> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.state).map_err(io::Error::other)?;
        atomic_write(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_context::{FileContextMode, FileRootDomain, RootId};
    use crate::ids::ThreadId;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn saved_workspace_persists_non_secret_descriptors_pending_sends_and_cursors() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let env_id = EnvironmentId::new("local");
        let thread_key = ScopedThreadKey::new(env_id.clone(), ThreadId::new("thr-1"));

        let mut store = WorkspaceConnectionsStore::open(&path);
        store
            .upsert_environment(SavedEnvironmentDescriptor {
                environment_id: env_id.clone(),
                label: "Local Mac".into(),
                base_url: "http://127.0.0.1:4100".into(),
                selected_account: AccountId::new("travis"),
                selected_model: ModelId::new("claude-sonnet-4"),
                tenant: Some("tenant-1".into()),
                principal_id: Some("travis".into()),
            })
            .expect("saved");
        store
            .set_active_selection(
                Some(env_id),
                Some(ProjectId::new("proj-1")),
                Some(thread_key.clone()),
            )
            .expect("saved");
        store
            .record_pending_send(admission(&thread_key, "idem-uncertain-1"))
            .expect("first admission");
        store
            .record_active_run(ActiveRunAttachment {
                thread_key: thread_key.clone(),
                run_id: RunId::new("run-live-1"),
            })
            .expect("saved");

        let raw = fs::read_to_string(&path).expect("read json");
        assert!(
            !raw.contains("token") && !raw.contains("bearer") && !raw.contains("secret"),
            "connections.json must never serialize secret credentials"
        );

        let reopened = WorkspaceConnectionsStore::open(&path);
        assert_eq!(reopened.state().environments.len(), 1);
        assert_eq!(reopened.state().active_thread.as_ref(), Some(&thread_key));
        assert_eq!(
            reopened
                .pending_send(&thread_key)
                .map(|p| p.idempotency_key.as_str()),
            Some("idem-uncertain-1")
        );
        assert_eq!(
            reopened.active_run(&thread_key).map(|r| r.run_id.as_str()),
            Some("run-live-1")
        );
    }

    fn admission(thread_key: &ScopedThreadKey, idempotency_key: &str) -> TurnAdmission {
        TurnAdmission {
            thread_key: thread_key.clone(),
            idempotency_key: idempotency_key.into(),
            branch_id: "br-1".into(),
            prompt_text: "resume safely".into(),
            expected_revision: 3,
            account_id: AccountId::new("travis"),
            model_id: ModelId::new("openrouter/anthropic/claude-sonnet-4"),
            effort: ReasoningEffort::High,
            permission_mode: ExecutionPermissionMode::AutoAcceptEdits,
            context_receipts: vec![AdmittedContextReceipt {
                attachment_id: "att-1".into(),
                environment_id: thread_key.environment_id.clone(),
                root_id: RootId::new("root-1"),
                domain: FileRootDomain::ProjectCheckout,
                relative_path: "src/lib.rs".into(),
                mode: FileContextMode::PinnedSnapshot,
                resolved_sha256: "abc".into(),
                resolved_bytes_len: 12,
                resolved_revision: Some(4),
                line_range: None,
                resolved_newer_than_attached: false,
                excerpt_preview: "pub fn".into(),
                admitted_text: "pub fn a() {}".into(),
            }],
            upload_ids: vec!["up-1".into()],
        }
    }

    #[test]
    fn an_admission_replays_every_value_it_was_admitted_with_after_a_relaunch() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let admitted = admission(&thread_key, "idem-1");

        let mut store = WorkspaceConnectionsStore::open(&path);
        store.record_pending_send(admitted.clone()).expect("admit");

        let reopened = WorkspaceConnectionsStore::open(&path);
        assert_eq!(reopened.pending_send(&thread_key), Some(&admitted));
    }

    #[test]
    fn a_thread_admits_a_new_turn_only_once_its_last_admission_is_resolved() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let other = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-2"));
        let first = admission(&thread_key, "idem-1");

        let mut store = WorkspaceConnectionsStore::open(&path);
        store.record_pending_send(first.clone()).expect("first");
        let refused = store
            .record_pending_send(admission(&thread_key, "idem-2"))
            .expect_err("an unresolved admission blocks the next");
        assert_eq!(
            refused,
            AdmissionRefused::Unresolved {
                idempotency_key: "idem-1".into()
            }
        );
        assert_eq!(
            store.pending_send(&thread_key),
            Some(&first),
            "the first is untouched"
        );
        store
            .record_pending_send(admission(&other, "idem-3"))
            .expect("another thread is independent");

        store.clear_pending_send(&thread_key).expect("saved");
        store
            .record_pending_send(admission(&thread_key, "idem-2"))
            .expect("admits once resolved");
    }

    /// A store whose file cannot be written: its folder is an ordinary file.
    fn unwritable_store(dir: &Path) -> WorkspaceConnectionsStore {
        let not_a_folder = dir.join("profile");
        fs::write(&not_a_folder, b"not a folder").expect("blocker");
        WorkspaceConnectionsStore::open(not_a_folder.join("connections.json"))
    }

    #[test]
    fn a_turn_whose_record_cannot_be_saved_is_refused_and_leaves_no_record() {
        let dir = tempdir().expect("tempdir");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let mut store = unwritable_store(dir.path());

        let refused = store.record_pending_send(admission(&thread_key, "idem-1"));

        assert!(
            refused.is_err(),
            "a turn whose record is not on disk could not be replayed after a relaunch"
        );
        assert_eq!(
            store.pending_send(&thread_key),
            None,
            "a refused turn leaves nothing that would block the next attempt"
        );
    }

    #[test]
    fn an_admitted_turn_becomes_the_threads_active_run_in_one_saved_step() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let mut store = WorkspaceConnectionsStore::open(&path);
        store
            .record_pending_send(admission(&thread_key, "idem-1"))
            .expect("admit");

        store
            .admit_active_run(ActiveRunAttachment {
                thread_key: thread_key.clone(),
                run_id: RunId::new("run-1"),
            })
            .expect("saved");

        let reopened = WorkspaceConnectionsStore::open(&path);
        assert_eq!(reopened.pending_send(&thread_key), None);
        assert_eq!(
            reopened
                .active_run(&thread_key)
                .map(|run| run.run_id.as_str()),
            Some("run-1")
        );
    }

    #[test]
    fn an_admitted_run_that_cannot_be_saved_is_still_followed_and_reported() {
        let dir = tempdir().expect("tempdir");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let mut store = unwritable_store(dir.path());

        let unsaved = store.admit_active_run(ActiveRunAttachment {
            thread_key: thread_key.clone(),
            run_id: RunId::new("run-1"),
        });

        assert!(
            unsaved.is_err(),
            "the caller learns the run will not reattach after a relaunch"
        );
        assert_eq!(
            store.active_run(&thread_key).map(|run| run.run_id.as_str()),
            Some("run-1"),
            "the owner admitted the run, so this session still follows it"
        );
    }
}
