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
    /// The external agent runtime session this turn runs in (Codex or Claude), sealed with
    /// the turn so a replay posts the same `regime`, `acpBinding` and `workspaceId`.
    /// `None` is an ordinary Theorem turn, whose request body is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpTurnBinding>,
}

/// The agent runtime session an admitted turn is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpTurnBinding {
    pub agent_id: String,
    pub session_id: String,
    pub workspace_id: String,
}

/// One owner agent session a thread has started or adopted for a runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSessionBinding {
    pub session_id: String,
    pub workspace_id: String,
}

/// A thread's agent runtime choice and the sessions it holds, kept per runtime.
///
/// `agent_id` is `None` for Theorem, the default; a thread that never chose has no entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadAgentState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sessions: BTreeMap<String, AcpSessionBinding>,
    /// The folder the thread's agent sessions run in, shared by every runtime of the thread.
    /// `None` runs in the owner's own workspace. Fixed once any session is bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
}

impl ThreadAgentState {
    /// Choose the folder. Refused once any runtime holds a session, because a session runs
    /// in the folder it was started with and cannot be moved.
    pub fn set_folder(&mut self, folder: Option<PathBuf>) -> Result<(), ThreadFolderError> {
        if !self.sessions.is_empty() {
            return Err(ThreadFolderError::Locked);
        }
        self.folder = folder;
        Ok(())
    }
}

/// Why a thread's agent folder was not changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadFolderError {
    /// A session already runs in the thread's folder, so it can no longer change.
    Locked,
    /// The choice could not be saved.
    NotSaved { reason: String },
}

impl std::fmt::Display for ThreadFolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked => f.write_str(
                "This thread's agent session already runs in its folder, so the folder can no \
                 longer change.",
            ),
            Self::NotSaved { reason } => write!(
                f,
                "The folder choice could not be saved ({reason}); it will be forgotten after a relaunch."
            ),
        }
    }
}

impl std::error::Error for ThreadFolderError {}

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
    /// Per-thread agent runtime choice and its owner sessions, keyed like `pending_sends`.
    #[serde(default)]
    pub thread_agents: BTreeMap<String, ThreadAgentState>,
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
            thread_agents: BTreeMap::new(),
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

    /// The runtime the thread talks to: an external agent id, or `None` for Theorem.
    pub fn thread_agent(&self, thread_key: &ScopedThreadKey) -> Option<&str> {
        self.state
            .thread_agents
            .get(&scoped_thread_storage_key(thread_key))
            .and_then(|state| state.agent_id.as_deref())
    }

    /// Choose the thread's runtime (`None` is Theorem). Sessions already started stay on
    /// file, so choosing the runtime again resumes its session.
    pub fn set_thread_agent(
        &mut self,
        thread_key: &ScopedThreadKey,
        agent_id: Option<String>,
    ) -> io::Result<()> {
        self.state
            .thread_agents
            .entry(scoped_thread_storage_key(thread_key))
            .or_default()
            .agent_id = agent_id;
        self.flush()
    }

    /// The folder the thread's agent sessions run in; `None` is the owner's own workspace.
    pub fn thread_folder(&self, thread_key: &ScopedThreadKey) -> Option<&Path> {
        self.state
            .thread_agents
            .get(&scoped_thread_storage_key(thread_key))
            .and_then(|state| state.folder.as_deref())
    }

    /// Whether the thread holds an agent session for any runtime, which fixes its folder.
    pub fn thread_has_session(&self, thread_key: &ScopedThreadKey) -> bool {
        self.state
            .thread_agents
            .get(&scoped_thread_storage_key(thread_key))
            .is_some_and(|state| !state.sessions.is_empty())
    }

    /// Choose the thread's folder (`None` is the owner's workspace). Allowed only while the
    /// thread holds no session for any runtime; afterwards it is refused and unchanged.
    pub fn set_thread_folder(
        &mut self,
        thread_key: &ScopedThreadKey,
        folder: Option<PathBuf>,
    ) -> Result<(), ThreadFolderError> {
        self.state
            .thread_agents
            .entry(scoped_thread_storage_key(thread_key))
            .or_default()
            .set_folder(folder)?;
        self.flush().map_err(|err| ThreadFolderError::NotSaved {
            reason: err.to_string(),
        })
    }

    /// The session the thread holds for `agent_id`.
    pub fn acp_session(
        &self,
        thread_key: &ScopedThreadKey,
        agent_id: &str,
    ) -> Option<&AcpSessionBinding> {
        self.state
            .thread_agents
            .get(&scoped_thread_storage_key(thread_key))
            .and_then(|state| state.sessions.get(agent_id))
    }

    /// Remember the session the thread runs `agent_id` in, so later turns reuse it.
    pub fn record_acp_session(
        &mut self,
        thread_key: &ScopedThreadKey,
        agent_id: &str,
        session: AcpSessionBinding,
    ) -> io::Result<()> {
        self.state
            .thread_agents
            .entry(scoped_thread_storage_key(thread_key))
            .or_default()
            .sessions
            .insert(agent_id.to_string(), session);
        self.flush()
    }

    /// Drop the session the thread holds for `agent_id`, as when the owner closed it.
    pub fn forget_acp_session(
        &mut self,
        thread_key: &ScopedThreadKey,
        agent_id: &str,
    ) -> io::Result<()> {
        let Some(state) = self
            .state
            .thread_agents
            .get_mut(&scoped_thread_storage_key(thread_key))
        else {
            return Ok(());
        };
        match state.sessions.remove(agent_id) {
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
            acp: None,
        }
    }

    #[test]
    fn a_thread_keeps_its_agent_choice_and_sessions_across_a_relaunch() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let other = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-2"));

        let mut store = WorkspaceConnectionsStore::open(&path);
        assert_eq!(store.thread_agent(&thread_key), None, "Theorem by default");
        store
            .set_thread_agent(&thread_key, Some("codex".into()))
            .expect("saved");
        store
            .record_acp_session(
                &thread_key,
                "codex",
                AcpSessionBinding {
                    session_id: "acp-1".into(),
                    workspace_id: "ws-1".into(),
                },
            )
            .expect("saved");
        // Going back to Theorem keeps the Codex session for when the thread returns to it.
        store.set_thread_agent(&thread_key, None).expect("saved");

        let mut reopened = WorkspaceConnectionsStore::open(&path);
        assert_eq!(reopened.thread_agent(&thread_key), None);
        assert_eq!(reopened.thread_agent(&other), None);
        assert_eq!(
            reopened.acp_session(&thread_key, "codex"),
            Some(&AcpSessionBinding {
                session_id: "acp-1".into(),
                workspace_id: "ws-1".into()
            })
        );
        assert_eq!(reopened.acp_session(&thread_key, "claude"), None);
        assert_eq!(reopened.acp_session(&other, "codex"), None);
        reopened
            .set_thread_agent(&thread_key, Some("codex".into()))
            .expect("saved");
        assert_eq!(
            WorkspaceConnectionsStore::open(&path).thread_agent(&thread_key),
            Some("codex")
        );
    }

    #[test]
    fn a_saved_state_from_before_agent_runtimes_still_opens_with_theorem() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        fs::write(
            &path,
            r#"{"schema_version":1,"environments":{},"pending_sends":{},"active_runs":{}}"#,
        )
        .expect("write");
        let store = WorkspaceConnectionsStore::open(&path);
        assert!(store.quarantined().is_none());
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        assert_eq!(store.thread_agent(&thread_key), None);
    }

    #[test]
    fn a_thread_folder_can_be_set_only_until_the_thread_holds_a_session() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let mut store = WorkspaceConnectionsStore::open(&path);
        assert_eq!(store.thread_folder(&thread_key), None);

        store
            .set_thread_folder(&thread_key, Some(PathBuf::from("/work/a")))
            .expect("free while no session");
        store
            .set_thread_folder(&thread_key, Some(PathBuf::from("/work/b")))
            .expect("changeable while no session");
        assert_eq!(store.thread_folder(&thread_key), Some(Path::new("/work/b")));

        // Any runtime's session fixes the folder for the whole thread.
        store
            .record_acp_session(
                &thread_key,
                "claude",
                AcpSessionBinding {
                    session_id: "acp-1".into(),
                    workspace_id: "ws-1".into(),
                },
            )
            .expect("saved");
        assert_eq!(
            store.set_thread_folder(&thread_key, Some(PathBuf::from("/work/c"))),
            Err(ThreadFolderError::Locked)
        );
        assert_eq!(
            store.set_thread_folder(&thread_key, None),
            Err(ThreadFolderError::Locked)
        );
        assert_eq!(
            store.thread_folder(&thread_key),
            Some(Path::new("/work/b")),
            "a refused change leaves the folder as it was"
        );

        // The fixed folder survives a relaunch; closing the session frees it again.
        let mut reopened = WorkspaceConnectionsStore::open(&path);
        assert_eq!(
            reopened.thread_folder(&thread_key),
            Some(Path::new("/work/b"))
        );
        reopened
            .forget_acp_session(&thread_key, "claude")
            .expect("saved");
        reopened
            .set_thread_folder(&thread_key, None)
            .expect("free again once no session is bound");
        assert_eq!(reopened.thread_folder(&thread_key), None);
    }

    #[test]
    fn a_saved_state_from_before_thread_folders_still_opens_with_no_folder() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        fs::write(
            &path,
            r#"{"schema_version":1,"thread_agents":{"local::thr-1":{"agent_id":"codex","sessions":{"codex":{"session_id":"acp-1","workspace_id":"ws-1"}}}}}"#,
        )
        .expect("write");
        let store = WorkspaceConnectionsStore::open(&path);
        assert!(store.quarantined().is_none());
        let state = store
            .state()
            .thread_agents
            .get("local::thr-1")
            .expect("thread agent state loaded");
        assert_eq!(state.folder, None);
        assert_eq!(state.agent_id.as_deref(), Some("codex"));
        assert!(state.sessions.contains_key("codex"));
        // An unset folder is not written back.
        store.flush().expect("flush");
        assert!(!fs::read_to_string(&path).expect("read").contains("folder"));
    }

    #[test]
    fn an_admission_replays_every_value_it_was_admitted_with_after_a_relaunch() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let thread_key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-1"));
        let mut admitted = admission(&thread_key, "idem-1");
        admitted.acp = Some(AcpTurnBinding {
            agent_id: "codex".into(),
            session_id: "acp-1".into(),
            workspace_id: "ws-1".into(),
        });

        let mut store = WorkspaceConnectionsStore::open(&path);
        store.record_pending_send(admitted.clone()).expect("admit");

        let reopened = WorkspaceConnectionsStore::open(&path);
        assert_eq!(
            reopened.pending_send(&thread_key),
            Some(&admitted),
            "the agent session binding is sealed with the turn"
        );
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
