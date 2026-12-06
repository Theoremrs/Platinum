//! Non-secret durable workspace connection descriptors, active selection identity,
//! uncertain-send admission records, and active-run stream cursors (`P4-04`, `F09`,
//! `P4-AT-18`, `P4-AT-19`, `P4-AT-25`, `P4-AT-26`).
//!
//! Secret bearer tokens NEVER appear in this file; they live strictly in the OS
//! Keychain / `CredentialStore` keyed by `(environment_id, account_id)`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ids::{AccountId, EnvironmentId, ModelId, ProjectId, RunId, ScopedThreadKey};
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

/// Durable record of a turn send whose HTTP response was interrupted or uncertain (`P4-AT-26`).
///
/// Reusing the exact `idempotency_key` on retry or relaunch guarantees the owning Theorem
/// server deduplicates cleanly and never invokes the provider a second time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSendAdmission {
    pub thread_key: ScopedThreadKey,
    pub idempotency_key: String,
    pub prompt_text: String,
    pub expected_revision: u64,
    pub account_id: AccountId,
    pub model_id: ModelId,
}

/// Durable record of an in-flight Theorem run stream so disconnect/relaunch resumes
/// strictly from `applied_cursor` without duplicating chunks (`P4-AT-25`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRunAttachment {
    pub thread_key: ScopedThreadKey,
    pub run_id: RunId,
    pub applied_cursor: u64,
    #[serde(default)]
    pub partial_assistant_text: String,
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
    pub pending_sends: BTreeMap<String, PendingSendAdmission>,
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
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let state = if path.exists() {
            fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<SavedWorkspaceState>(&bytes).ok())
                .unwrap_or_default()
        } else {
            SavedWorkspaceState::default()
        };
        Self {
            storage_path: Some(path),
            state,
        }
    }

    pub fn state(&self) -> &SavedWorkspaceState {
        &self.state
    }

    pub fn upsert_environment(&mut self, desc: SavedEnvironmentDescriptor) {
        self.state
            .environments
            .insert(desc.environment_id.clone(), desc);
        self.flush();
    }

    pub fn remove_environment(&mut self, env_id: &EnvironmentId) {
        self.state.environments.remove(env_id);
        if self.state.active_environment.as_ref() == Some(env_id) {
            self.state.active_environment = None;
        }
        self.flush();
    }

    pub fn set_active_selection(
        &mut self,
        env_id: Option<EnvironmentId>,
        project_id: Option<ProjectId>,
        thread_key: Option<ScopedThreadKey>,
    ) {
        self.state.active_environment = env_id;
        self.state.active_project = project_id;
        self.state.active_thread = thread_key;
        self.flush();
    }

    pub fn record_pending_send(&mut self, pending: PendingSendAdmission) {
        self.state
            .pending_sends
            .insert(scoped_thread_storage_key(&pending.thread_key), pending);
        self.flush();
    }

    pub fn clear_pending_send(&mut self, thread_key: &ScopedThreadKey) {
        if self
            .state
            .pending_sends
            .remove(&scoped_thread_storage_key(thread_key))
            .is_some()
        {
            self.flush();
        }
    }

    pub fn pending_send(&self, thread_key: &ScopedThreadKey) -> Option<&PendingSendAdmission> {
        self.state
            .pending_sends
            .get(&scoped_thread_storage_key(thread_key))
    }

    pub fn record_active_run(&mut self, attachment: ActiveRunAttachment) {
        self.state.active_runs.insert(
            scoped_thread_storage_key(&attachment.thread_key),
            attachment,
        );
        self.flush();
    }

    pub fn active_run(&self, thread_key: &ScopedThreadKey) -> Option<&ActiveRunAttachment> {
        self.state
            .active_runs
            .get(&scoped_thread_storage_key(thread_key))
    }

    pub fn update_active_run_cursor(
        &mut self,
        thread_key: &ScopedThreadKey,
        run_id: &RunId,
        applied_cursor: u64,
        partial_assistant_text: &str,
    ) {
        if let Some(att) = self
            .state
            .active_runs
            .get_mut(&scoped_thread_storage_key(thread_key))
            && &att.run_id == run_id
            && (applied_cursor > att.applied_cursor
                || partial_assistant_text.len() > att.partial_assistant_text.len())
        {
            att.applied_cursor = applied_cursor;
            att.partial_assistant_text = partial_assistant_text.to_string();
            self.flush();
        }
    }

    pub fn clear_active_run(&mut self, thread_key: &ScopedThreadKey) {
        if self
            .state
            .active_runs
            .remove(&scoped_thread_storage_key(thread_key))
            .is_some()
        {
            self.flush();
        }
    }

    pub fn flush(&self) {
        if let Some(path) = &self.storage_path
            && let Ok(bytes) = serde_json::to_vec_pretty(&self.state)
        {
            let _ = atomic_write(path, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ThreadId;
    use tempfile::tempdir;

    #[test]
    fn saved_workspace_persists_non_secret_descriptors_pending_sends_and_cursors() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("connections.json");
        let env_id = EnvironmentId::new("local");
        let thread_key = ScopedThreadKey::new(env_id.clone(), ThreadId::new("thr-1"));

        let mut store = WorkspaceConnectionsStore::open(&path);
        store.upsert_environment(SavedEnvironmentDescriptor {
            environment_id: env_id.clone(),
            label: "Local Mac".into(),
            base_url: "http://127.0.0.1:4100".into(),
            selected_account: AccountId::new("travis"),
            selected_model: ModelId::new("claude-sonnet-4"),
            tenant: Some("tenant-1".into()),
            principal_id: Some("travis".into()),
        });
        store.set_active_selection(
            Some(env_id),
            Some(ProjectId::new("proj-1")),
            Some(thread_key.clone()),
        );
        store.record_pending_send(PendingSendAdmission {
            thread_key: thread_key.clone(),
            idempotency_key: "idem-uncertain-1".into(),
            prompt_text: "resume safely".into(),
            expected_revision: 3,
            account_id: AccountId::new("travis"),
            model_id: ModelId::new("claude-sonnet-4"),
        });
        store.record_active_run(ActiveRunAttachment {
            thread_key: thread_key.clone(),
            run_id: RunId::new("run-live-1"),
            applied_cursor: 2,
            partial_assistant_text: "hello ".into(),
        });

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
            reopened.active_run(&thread_key).map(|r| r.applied_cursor),
            Some(2)
        );
    }
}
