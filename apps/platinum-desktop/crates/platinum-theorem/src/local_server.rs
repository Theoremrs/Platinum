//! Real loopback HTTP/SSE Theorem server implementing the exact `theorem-chat/1`
//! (`/api/chat/v1/*`, `/v1/theorem/agent/stream/*`) and `/api/resources/v1`
//! contracts for local development, integration tests, and controlled acceptance
//! fixtures.
//!
//! Enforces `Authorization: Bearer`, `X-CSRF-Token`, `Idempotency-Key` deduplication
//! and conflict detection, `If-Match` revision CAS, `X-Theorem-Expected-Tenant` /
//! `X-Theorem-Expected-Principal` fences, combined message+run admission, and real
//! SSE `after_seq` / `Last-Event-ID` streaming.

use crate::auth::DeviceCodeChallenge;
use crate::chat_client::{
    THEOREM_CHAT_SCHEMA, WireBootstrapResponse, WireChatBranch, WireChatMessage, WireChatMutation,
    WireChatPage, WireChatProject, WireChatThread, WireLiveRun, WireMutationReceipt,
    WireProjectedEvent, WireRunSnapshot, WireStartRunResponse, WireStoredPart, WireThreadView,
    WireTurnResponse,
};
use crate::resources::{
    CanonicalObjectRecord, KeepIngestionReceipt, ResolvedResource, ResourceState, TypedResourceRef,
};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream;
use platinum_core::browser::KeepProvenanceRecord;
use platinum_core::file_context::AdmittedContextReceipt;
use platinum_core::identity::{FigureExpressionRecord, ObjectRevision};
use platinum_core::ids::{RequestId, ResourceRef};
use platinum_core::settings::atomic_write;
use platinum_core::stream::UnknownRichPart;
use platinum_core::xanadu::{MaintainedResponsibility, ResponsibilityInputBasis, XanaduFinding};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};

/// Deterministic provider response configuration for controlled testing/fixtures.
#[derive(Debug, Clone)]
pub enum LocalProviderMode {
    /// Echo or return a fixed deterministic reply string.
    FixedReply(String),
    /// Emit a specific sequence of ordered chunks (used by `PTD-AT-07` stream recovery).
    ChunkedReply(Vec<String>),
    /// Hold a run in active streaming state until explicitly released or cancelled (`PTD-AT-10`).
    HeldActiveRun { partial_text: String },
}

impl Default for LocalProviderMode {
    fn default() -> Self {
        Self::FixedReply("Theorem acknowledged your request.".to_string())
    }
}

/// Controlled OAuth device-flow mode for deterministic onboarding/auth tests (`P3-AT-07`, `P3-AT-08`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalDeviceAuthMode {
    /// Approve automatically after `pending_polls` authorization_pending responses.
    ApproveAfterPolls(usize),
    /// Return `expired_token` on token poll.
    Expire,
    /// Return `access_denied` on token poll.
    Deny,
}

impl Default for LocalDeviceAuthMode {
    fn default() -> Self {
        Self::ApproveAfterPolls(0)
    }
}

/// Active boundary faults injected at the server/transport seam (`PTD-AT-06/07/09`, `P4-AT-02/03/21/25/26`).
#[derive(Debug, Clone, Default)]
pub struct LocalServerFaults {
    /// Titles omitted from shell thread listings without deleting owner records (`PTD-AT-06`).
    pub partial_snapshot_omitted_titles: BTreeSet<String>,
    /// Reordered/duplicated chunk indices + early SSE disconnect (`PTD-AT-07`).
    pub stream_delivery_order: Option<Vec<usize>>,
    pub stream_drop_after: Option<usize>,
    /// Hold incoming turn sends until cleared (`PTD-AT-09`).
    pub hold_sends: bool,
    /// Revoke bearer authentication (`401 unauthorized`, `PTD-AT-09`).
    pub revoked: bool,
    /// Controlled OAuth device-code approval/expiry behavior (`P3-AT-07`, `P3-AT-08`).
    pub device_auth_mode: LocalDeviceAuthMode,
    /// Delay interactive approval/question command responses in ms (`P4-AT-02`, `P4-AT-03`).
    pub command_delay_ms: Option<u64>,
    /// Delay bootstrap/project/thread/command responses in ms (`P4-AT-21`).
    pub global_delay_ms: Option<u64>,
    /// Reject interactive approval/question commands with `(http_status, code, detail)` (`P4-AT-02`).
    pub reject_commands_with: Option<(u16, String, String)>,
    /// Admit a command idempotently on the owner, then drop/fail the HTTP response once (`P4-AT-03`).
    pub drop_command_response_after_admit: bool,
    /// Admit a turn send idempotently on the owner, then drop/fail the HTTP response once (`P4-AT-26`).
    pub drop_send_response_after_admit: bool,
    /// Deny `/api/resources/v1/keep` ingestion with HTTP 403 Forbidden (`PTL-AT-06`).
    pub deny_keep: bool,
}

/// Authoritative owner record of an admitted approval or question decision (`P4-AT-01..04`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmittedDecisionRecord {
    pub run_id: String,
    pub request_id: String,
    pub kind: String,
    pub value: String,
    pub idempotency_key: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredRun {
    run_id: String,
    thread_id: String,
    status: String,
    terminal: bool,
    events: Vec<WireProjectedEvent>,
    last_sequence: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredThread {
    thread: WireChatThread,
    branches: Vec<WireChatBranch>,
    messages: Vec<WireChatMessage>,
    live_run: Option<WireLiveRun>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedOwnerState {
    projects: BTreeMap<String, WireChatProject>,
    threads: BTreeMap<String, StoredThread>,
    runs: BTreeMap<String, StoredRun>,
    provider_invocations: u64,
    delete_count: u64,
    send_count: u64,
    idempotency_receipts: BTreeMap<String, (String, Value)>,
    #[serde(default)]
    admitted_permission_modes: Vec<(String, String)>,
    #[serde(default)]
    admitted_context_receipts: Vec<AdmittedContextReceipt>,
    #[serde(default)]
    admitted_approvals: Vec<AdmittedDecisionRecord>,
    #[serde(default)]
    admitted_questions: Vec<AdmittedDecisionRecord>,
    #[serde(default)]
    available_models: Vec<String>,
    #[serde(default)]
    available_accounts: Vec<String>,
    #[serde(default)]
    canonical_objects: BTreeMap<String, CanonicalObjectRecord>,
    #[serde(default)]
    figure_expressions: BTreeMap<String, FigureExpressionRecord>,
    #[serde(default)]
    xanadu_findings: Vec<XanaduFinding>,
    #[serde(default)]
    responsibilities: BTreeMap<String, MaintainedResponsibility>,
}

struct ServerInner {
    tenant_id: String,
    principal_id: String,
    bearer_token: String,
    csrf_token: String,
    storage_path: Option<PathBuf>,
    provider_mode: LocalProviderMode,
    faults: LocalServerFaults,
    state: PersistedOwnerState,
    send_unhold: Arc<Notify>,
    device_code_polls: BTreeMap<String, usize>,
}

impl ServerInner {
    fn flush(&self) {
        if let Some(path) = &self.storage_path
            && let Ok(bytes) = serde_json::to_vec_pretty(&self.state)
        {
            let _ = atomic_write(path, &bytes);
        }
    }
}

/// Independent owner snapshot returned directly from [`LocalTheoremServer`],
/// bypassing any client presentation reducer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerConversationReadback {
    pub user_messages: Vec<String>,
    pub assistant_messages: Vec<String>,
    pub provider_invocations: u64,
    pub send_count: u64,
    pub last_sequence: u64,
    pub active_run_id: Option<String>,
    pub active_run_is_active: bool,
    pub selected_account: Option<String>,
    pub thread_titles: Vec<String>,
    pub delete_count: u64,
    pub unknown_parts: Vec<UnknownRichPart>,
    #[serde(default)]
    pub admitted_permission_modes: Vec<(String, String)>,
    #[serde(default)]
    pub admitted_context_receipts: Vec<AdmittedContextReceipt>,
    #[serde(default)]
    pub admitted_approvals: Vec<AdmittedDecisionRecord>,
    #[serde(default)]
    pub admitted_questions: Vec<AdmittedDecisionRecord>,
}

/// Handle to a live loopback Theorem HTTP/SSE server.
pub struct LocalTheoremServer {
    addr: SocketAddr,
    inner: Arc<Mutex<ServerInner>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl LocalTheoremServer {
    /// Start a real loopback HTTP/SSE Theorem server on an ephemeral local port.
    pub async fn start(
        tenant_id: impl Into<String>,
        principal_id: impl Into<String>,
        bearer_token: impl Into<String>,
        storage_path: Option<PathBuf>,
        provider_mode: LocalProviderMode,
    ) -> anyhow::Result<Self> {
        let mut persisted = PersistedOwnerState::default();
        if let Some(path) = &storage_path
            && path.exists()
            && let Ok(bytes) = fs::read(path)
            && let Ok(loaded) = serde_json::from_slice::<PersistedOwnerState>(&bytes)
        {
            persisted = loaded;
        }
        if persisted.projects.is_empty() {
            let proj = WireChatProject {
                project_id: "proj-default".into(),
                title: "Platinum Workspace".into(),
                instructions: None,
                archived: false,
                revision: 1,
            };
            persisted.projects.insert(proj.project_id.clone(), proj);
        }
        if persisted.available_models.is_empty() {
            persisted.available_models = vec!["theorem-default".into()];
        }
        let principal_str: String = principal_id.into();
        if persisted.available_accounts.is_empty() {
            persisted.available_accounts = vec![principal_str.clone()];
        }

        let inner = Arc::new(Mutex::new(ServerInner {
            tenant_id: tenant_id.into(),
            principal_id: principal_str,
            bearer_token: bearer_token.into(),
            csrf_token: format!("chatcsrf_{}", uuid::Uuid::new_v4().simple()),
            storage_path,
            provider_mode,
            faults: LocalServerFaults::default(),
            state: persisted,
            send_unhold: Arc::new(Notify::new()),
            device_code_polls: BTreeMap::new(),
        }));

        let router = Router::new()
            .route("/oauth/device/code", post(handle_oauth_device_code))
            .route("/oauth/device/token", post(handle_oauth_device_token))
            .route("/api/chat/v1/bootstrap", get(handle_bootstrap))
            .route(
                "/api/chat/v1/projects",
                get(handle_list_projects).post(handle_create_project),
            )
            .route(
                "/api/chat/v1/projects/{project_id}/threads",
                get(handle_list_threads).post(handle_create_thread),
            )
            .route(
                "/api/chat/v1/threads/{thread_id}",
                get(handle_get_thread).delete(handle_delete_thread),
            )
            .route(
                "/api/chat/v1/threads/{thread_id}/messages",
                post(handle_post_message),
            )
            .route("/api/chat/v1/runs/{run_id}", get(handle_get_run))
            .route("/api/chat/v1/runs/{run_id}/events", get(handle_stream_run))
            .route("/api/chat/v1/runs/{run_id}/cancel", post(handle_cancel_run))
            .route(
                "/v1/theorem/agent/stream/{run_id}/commands",
                post(handle_run_command),
            )
            .route("/api/resources/v1/resolve", post(handle_resolve_resource))
            .route("/api/resources/v1/keep", post(handle_keep_resource))
            .route(
                "/api/resources/v1/objects/{object_id}",
                get(handle_get_object).patch(handle_update_object),
            )
            .route(
                "/api/agents/v1/{agent_id}/figure-expression",
                get(handle_get_figure_expression).put(handle_put_figure_expression),
            )
            .route(
                "/api/xanadu/v1/annotations",
                get(handle_list_xanadu_findings).post(handle_post_xanadu_finding),
            )
            .route(
                "/api/responsibilities/v1",
                get(handle_list_responsibilities).post(handle_create_responsibility),
            )
            .route(
                "/api/responsibilities/v1/{responsibility_id}/source-change",
                post(handle_responsibility_source_change),
            )
            .route(
                "/api/responsibilities/v1/{responsibility_id}/publish",
                post(handle_responsibility_publish),
            )
            .with_state(Arc::clone(&inner));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(Self {
            addr,
            inner,
            shutdown_tx: Some(shutdown_tx),
        })
    }

    /// Base HTTP URL (`http://127.0.0.1:<port>`).
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Update deterministic provider response behavior.
    pub fn set_provider_mode(&self, mode: LocalProviderMode) {
        self.inner
            .lock()
            .expect("server lock poisoned")
            .provider_mode = mode;
    }

    /// Mutate active fault hooks; releasing `hold_sends` wakes held senders immediately.
    pub fn update_faults(&self, f: impl FnOnce(&mut LocalServerFaults)) {
        let notify = {
            let mut guard = self.inner.lock().expect("server lock poisoned");
            let was_held = guard.faults.hold_sends;
            f(&mut guard.faults);
            if was_held && !guard.faults.hold_sends {
                Some(Arc::clone(&guard.send_unhold))
            } else {
                None
            }
        };
        if let Some(n) = notify {
            n.notify_waiters();
        }
    }

    /// Seed a thread with an explicit ID/title directly at the owner fixture boundary.
    pub fn seed_thread(&self, thread_id: &str, title: &str, selected_account: Option<&str>) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let branch_id = format!("br-{thread_id}");
        let thread = WireChatThread {
            thread_id: thread_id.to_string(),
            project_id: "proj-default".into(),
            title: title.to_string(),
            selected_branch_id: branch_id.clone(),
            revision: 1,
            lifecycle: "regular".into(),
            selected_account_id: selected_account.map(ToString::to_string),
            selected_model: Some("theorem-default".into()),
        };
        let branch = WireChatBranch {
            branch_id,
            thread_id: thread_id.to_string(),
            parent_branch_id: None,
        };
        guard.state.threads.insert(
            thread_id.to_string(),
            StoredThread {
                thread,
                branches: vec![branch],
                messages: Vec::new(),
                live_run: None,
            },
        );
        guard.flush();
    }

    /// Seed an active run on a thread (for panel lifetime testing, `PTD-AT-10`).
    pub fn seed_active_run(&self, thread_id: &str, run_id: &str) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        if let Some(st) = guard.state.threads.get_mut(thread_id) {
            st.live_run = Some(WireLiveRun {
                run_id: run_id.to_string(),
                cursor: 1,
                status: Some("running".into()),
            });
            guard.state.runs.insert(
                run_id.to_string(),
                StoredRun {
                    run_id: run_id.to_string(),
                    thread_id: thread_id.to_string(),
                    status: "running".into(),
                    terminal: false,
                    events: vec![WireProjectedEvent {
                        schema: THEOREM_CHAT_SCHEMA.into(),
                        run_id: run_id.to_string(),
                        seq: 1,
                        kind: "run".into(),
                        source_event_type: "RUN.CREATED".into(),
                        payload: json!({}),
                        state_hash_after: None,
                        idempotency_key: None,
                    }],
                    last_sequence: 1,
                },
            );
            guard.flush();
        }
    }

    /// Seed unknown rich parts + known text on a thread through the canonical `ChatStoredPart`
    /// storage contract (`PTD-AT-15`).
    pub fn seed_unknown_parts(&self, thread_id: &str, known_text: &str, parts: &[UnknownRichPart]) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        if let Some(st) = guard.state.threads.get_mut(thread_id) {
            let mut wire_parts = vec![WireStoredPart {
                part_id: "part-known-text".into(),
                part_type: "text".into(),
                payload: json!({ "text": known_text }),
            }];
            for (ix, unknown) in parts.iter().enumerate() {
                let mut map = unknown.extra.clone();
                map.insert("kind".into(), Value::String(unknown.kind.clone()));
                map.insert("schema_version".into(), Value::from(unknown.schema_version));
                if let Some(r) = &unknown.resource_ref {
                    map.insert("resource_ref".into(), Value::String(r.clone()));
                }
                map.insert("payload".into(), unknown.payload.clone());
                wire_parts.push(WireStoredPart {
                    part_id: format!("part-unknown-{ix}"),
                    part_type: unknown.kind.clone(),
                    payload: Value::Object(map),
                });
            }
            st.messages.push(WireChatMessage {
                message_id: format!("msg-rich-{}", uuid::Uuid::new_v4().simple()),
                thread_id: thread_id.to_string(),
                branch_id: st.thread.selected_branch_id.clone(),
                role: "assistant".into(),
                run_id: None,
                created_at_ms: 1,
                parts: wire_parts,
            });
            st.thread.revision += 1;
            guard.flush();
        }
    }

    /// Configure the authoritative model & account capability catalog projected on bootstrap (`P4-AT-20`).
    pub fn set_capabilities(&self, models: Vec<String>, accounts: Vec<String>) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard.state.available_models = models;
        guard.state.available_accounts = accounts;
        guard.flush();
    }

    /// Seed a pending interactive question on a thread+run at the owner boundary (`P4-AT-01..05`).
    pub fn seed_pending_question(
        &self,
        thread_id: &str,
        run_id: &str,
        request_id: &str,
        prompt: &str,
        options: Vec<String>,
    ) {
        self.seed_active_run(thread_id, run_id);
        let mut guard = self.inner.lock().expect("server lock poisoned");
        if let Some(st) = guard.state.threads.get_mut(thread_id) {
            st.messages.push(WireChatMessage {
                message_id: format!("msg-q-{}", uuid::Uuid::new_v4().simple()),
                thread_id: thread_id.to_string(),
                branch_id: st.thread.selected_branch_id.clone(),
                role: "assistant".into(),
                run_id: Some(run_id.to_string()),
                created_at_ms: 1,
                parts: vec![WireStoredPart {
                    part_id: format!("part-q-{request_id}"),
                    part_type: "question".into(),
                    payload: json!({
                        "requestId": request_id,
                        "runId": run_id,
                        "prompt": prompt,
                        "options": options,
                    }),
                }],
            });
            st.thread.revision += 1;
            guard.flush();
        }
    }

    /// Seed a pending interactive tool approval on a thread+run at the owner boundary (`P4-AT-01..05`).
    pub fn seed_pending_approval(
        &self,
        thread_id: &str,
        run_id: &str,
        approval_id: &str,
        summary: &str,
    ) {
        self.seed_active_run(thread_id, run_id);
        let mut guard = self.inner.lock().expect("server lock poisoned");
        if let Some(st) = guard.state.threads.get_mut(thread_id) {
            st.messages.push(WireChatMessage {
                message_id: format!("msg-a-{}", uuid::Uuid::new_v4().simple()),
                thread_id: thread_id.to_string(),
                branch_id: st.thread.selected_branch_id.clone(),
                role: "assistant".into(),
                run_id: Some(run_id.to_string()),
                created_at_ms: 1,
                parts: vec![WireStoredPart {
                    part_id: format!("part-a-{approval_id}"),
                    part_type: "tool_approval".into(),
                    payload: json!({
                        "approvalId": approval_id,
                        "runId": run_id,
                        "summary": summary,
                        "status": "requires_action",
                    }),
                }],
            });
            st.thread.revision += 1;
            guard.flush();
        }
    }

    /// Append additional ordered chunks (and optional completion) to a live held run so
    /// tests can verify active-run recovery across disconnect/relaunch (`P4-AT-25`).
    pub fn advance_held_run(&self, run_id: &str, chunks: &[&str], complete: bool) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let thread_id = guard.state.runs.get(run_id).map(|r| r.thread_id.clone());
        let Some(thread_id) = thread_id else {
            return;
        };
        let mut added_text = String::new();
        let last_seq = {
            let Some(run) = guard.state.runs.get_mut(run_id) else {
                return;
            };
            for chunk in chunks {
                added_text.push_str(chunk);
                run.last_sequence += 1;
                let seq = run.last_sequence;
                run.events.push(WireProjectedEvent {
                    schema: THEOREM_CHAT_SCHEMA.into(),
                    run_id: run_id.to_string(),
                    seq,
                    kind: "message".into(),
                    source_event_type: "CHAT.MESSAGE.PART".into(),
                    payload: json!({ "type": "text", "text": chunk }),
                    state_hash_after: None,
                    idempotency_key: None,
                });
            }
            if complete && !run.terminal {
                run.last_sequence += 1;
                let seq = run.last_sequence;
                run.events.push(WireProjectedEvent {
                    schema: THEOREM_CHAT_SCHEMA.into(),
                    run_id: run_id.to_string(),
                    seq,
                    kind: "run".into(),
                    source_event_type: "RUN.CLOSED".into(),
                    payload: json!({ "stopReason": "end_turn" }),
                    state_hash_after: None,
                    idempotency_key: None,
                });
                run.terminal = true;
                run.status = "closed".into();
            }
            run.last_sequence
        };
        if let Some(st) = guard.state.threads.get_mut(&thread_id) {
            if let Some(live) = &mut st.live_run {
                live.cursor = last_seq;
                if complete {
                    live.status = Some("closed".into());
                }
            }
            if complete && !added_text.is_empty() {
                let full_text: String = guard
                    .state
                    .runs
                    .get(run_id)
                    .map(|r| {
                        r.events
                            .iter()
                            .filter_map(|e| e.payload.get("text").and_then(Value::as_str))
                            .collect()
                    })
                    .unwrap_or(added_text);
                if let Some(st_mut) = guard.state.threads.get_mut(&thread_id) {
                    st_mut.messages.push(WireChatMessage {
                        message_id: format!("msg-a-{}", uuid::Uuid::new_v4().simple()),
                        thread_id: thread_id.clone(),
                        branch_id: st_mut.thread.selected_branch_id.clone(),
                        role: "assistant".into(),
                        run_id: Some(run_id.to_string()),
                        created_at_ms: 2,
                        parts: vec![WireStoredPart {
                            part_id: format!("part-{}", uuid::Uuid::new_v4().simple()),
                            part_type: "text".into(),
                            payload: json!({ "text": full_text }),
                        }],
                    });
                }
            }
        }
        guard.flush();
    }

    /// Independently read authoritative owner state directly from the server store.
    pub fn read_owner_state(&self, thread_id: Option<&str>) -> OwnerConversationReadback {
        let guard = self.inner.lock().expect("server lock poisoned");
        let thread_titles: Vec<String> = guard
            .state
            .threads
            .values()
            .filter(|t| t.thread.lifecycle != "deleted")
            .map(|t| t.thread.title.clone())
            .collect();

        let target_thread = thread_id
            .and_then(|id| guard.state.threads.get(id))
            .or_else(|| {
                guard
                    .state
                    .threads
                    .values()
                    .find(|t| t.thread.lifecycle != "deleted")
            });

        let mut user_messages = Vec::new();
        let mut assistant_messages = Vec::new();
        let mut unknown_parts = Vec::new();
        let mut selected_account = None;
        let mut active_run_id = None;
        let mut active_run_is_active = false;
        let mut last_sequence = 0;

        if let Some(st) = target_thread {
            selected_account = st.thread.selected_account_id.clone();
            for msg in &st.messages {
                let domain = msg.clone().into_domain();
                let text = domain.known_text();
                for up in domain.unknown_parts() {
                    unknown_parts.push(up.clone());
                }
                if !text.is_empty() {
                    match msg.role.as_str() {
                        "user" => user_messages.push(text),
                        "assistant" => assistant_messages.push(text),
                        _ => {}
                    }
                }
            }
            if let Some(live) = &st.live_run {
                active_run_id = Some(live.run_id.clone());
                if let Some(run) = guard.state.runs.get(&live.run_id) {
                    active_run_is_active = !run.terminal;
                    last_sequence = run.last_sequence;
                }
            }
        }

        OwnerConversationReadback {
            user_messages,
            assistant_messages,
            provider_invocations: guard.state.provider_invocations,
            send_count: guard.state.send_count,
            last_sequence,
            active_run_id,
            active_run_is_active,
            selected_account,
            thread_titles,
            delete_count: guard.state.delete_count,
            unknown_parts,
            admitted_permission_modes: guard.state.admitted_permission_modes.clone(),
            admitted_context_receipts: guard.state.admitted_context_receipts.clone(),
            admitted_approvals: guard.state.admitted_approvals.clone(),
            admitted_questions: guard.state.admitted_questions.clone(),
        }
    }

    /// Gracefully shut down the loopback server.
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for LocalTheoremServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn problem(status: StatusCode, code: &str, detail: &str) -> Response {
    let body = json!({
        "type": format!("/problems/{code}"),
        "title": code,
        "status": status.as_u16(),
        "code": code,
        "detail": detail,
    });
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("application/problem+json"),
    );
    resp
}

fn check_auth(
    headers: &HeaderMap,
    inner: &ServerInner,
    require_csrf: bool,
) -> Result<(), Response> {
    if inner.faults.revoked {
        return Err(problem(
            StatusCode::UNAUTHORIZED,
            "session_revoked",
            "Environment authorization has been revoked.",
        ));
    }
    if !inner.bearer_token.is_empty() {
        let expected = format!("Bearer {}", inner.bearer_token);
        let actual = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if actual != expected {
            return Err(problem(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Invalid bearer credential.",
            ));
        }
    }
    let exp_tenant = headers
        .get("x-theorem-expected-tenant")
        .and_then(|v| v.to_str().ok());
    let exp_principal = headers
        .get("x-theorem-expected-principal")
        .and_then(|v| v.to_str().ok());
    if (exp_tenant.is_some() || exp_principal.is_some())
        && (exp_tenant != Some(inner.tenant_id.as_str())
            || exp_principal != Some(inner.principal_id.as_str()))
    {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "product_identity_changed",
            "Expected tenant or principal mismatch.",
        ));
    }
    if require_csrf {
        let csrf = headers
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if csrf != inner.csrf_token {
            return Err(problem(
                StatusCode::FORBIDDEN,
                "csrf_token_refused",
                "Missing or invalid X-CSRF-Token.",
            ));
        }
    }
    Ok(())
}

async fn maybe_sleep_delay(state: &Arc<Mutex<ServerInner>>, include_command_delay: bool) {
    let delay_ms = {
        let guard = state.lock().expect("server lock poisoned");
        let cmd = if include_command_delay {
            guard.faults.command_delay_ms
        } else {
            None
        };
        cmd.or(guard.faults.global_delay_ms)
    };
    if let Some(ms) = delay_ms
        && ms > 0
    {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

async fn handle_bootstrap(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    maybe_sleep_delay(&state, false).await;
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let body = WireBootstrapResponse {
        schema: THEOREM_CHAT_SCHEMA.into(),
        tenant_id: guard.tenant_id.clone(),
        principal_id: guard.principal_id.clone(),
        csrf_token: guard.csrf_token.clone(),
        projects: WireChatPage {
            items: guard.state.projects.values().cloned().collect(),
            next_cursor: None,
        },
        upload_limits: json!({ "maxBytes": 10_485_760_u64 }),
        available_models: guard.state.available_models.clone(),
        available_accounts: guard.state.available_accounts.clone(),
    };
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    if let Ok(hv) = HeaderValue::from_str(&guard.csrf_token) {
        resp.headers_mut().insert("x-csrf-token", hv);
    }
    resp.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    resp
}

async fn handle_list_projects(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(WireChatPage {
        items: guard.state.projects.values().cloned().collect(),
        next_cursor: None,
    })
    .into_response()
}

#[derive(Deserialize)]
struct CreateProjectBody {
    title: String,
    #[serde(default)]
    instructions: Option<String>,
}

async fn handle_create_project(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(body): Json<CreateProjectBody>,
) -> Response {
    maybe_sleep_delay(&state, false).await;
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    let Some(idem) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Idempotency-Key header is required.",
        );
    };
    let proj = WireChatProject {
        project_id: format!("proj-{}", uuid::Uuid::new_v4().simple()),
        title: body.title,
        instructions: body.instructions,
        archived: false,
        revision: 1,
    };
    guard
        .state
        .projects
        .insert(proj.project_id.clone(), proj.clone());
    guard.flush();
    (
        StatusCode::CREATED,
        Json(WireChatMutation {
            record: proj,
            receipt: WireMutationReceipt {
                receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
                idempotency_key: idem.to_string(),
                reused: false,
            },
        }),
    )
        .into_response()
}

#[derive(Deserialize, Default)]
struct ThreadListQuery {
    #[serde(default)]
    search: Option<String>,
}

async fn handle_list_threads(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(project_id): Path<String>,
    Query(query): Query<ThreadListQuery>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let items: Vec<WireChatThread> = guard
        .state
        .threads
        .values()
        .filter(|st| st.thread.project_id == project_id && st.thread.lifecycle != "deleted")
        .filter(|st| {
            if let Some(q) = &query.search {
                let needle = q.trim().to_ascii_lowercase();
                needle.is_empty() || st.thread.title.to_ascii_lowercase().contains(&needle)
            } else {
                // Only omit from shell snapshot when not explicitly searching (`PTD-AT-06`).
                !guard
                    .faults
                    .partial_snapshot_omitted_titles
                    .contains(&st.thread.title)
            }
        })
        .map(|st| st.thread.clone())
        .collect();
    Json(WireChatPage {
        items,
        next_cursor: None,
    })
    .into_response()
}

#[derive(Deserialize, Default)]
struct CreateThreadBody {
    #[serde(default)]
    title: Option<String>,
}

async fn handle_create_thread(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<CreateThreadBody>,
) -> Response {
    maybe_sleep_delay(&state, false).await;
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    let Some(idem) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Idempotency-Key required.",
        );
    };
    let thread_id = format!("thr-{}", uuid::Uuid::new_v4().simple());
    let branch_id = format!("br-{}", uuid::Uuid::new_v4().simple());
    let thread = WireChatThread {
        thread_id: thread_id.clone(),
        project_id,
        title: body.title.unwrap_or_else(|| "New thread".into()),
        selected_branch_id: branch_id.clone(),
        revision: 1,
        lifecycle: "regular".into(),
        selected_account_id: None,
        selected_model: Some("theorem-default".into()),
    };
    let branch = WireChatBranch {
        branch_id,
        thread_id: thread_id.clone(),
        parent_branch_id: None,
    };
    guard.state.threads.insert(
        thread_id,
        StoredThread {
            thread: thread.clone(),
            branches: vec![branch],
            messages: Vec::new(),
            live_run: None,
        },
    );
    guard.flush();
    (
        StatusCode::CREATED,
        Json(WireChatMutation {
            record: thread,
            receipt: WireMutationReceipt {
                receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
                idempotency_key: idem.to_string(),
                reused: false,
            },
        }),
    )
        .into_response()
}

async fn handle_get_thread(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let Some(st) = guard
        .state
        .threads
        .get(&thread_id)
        .filter(|st| st.thread.lifecycle != "deleted")
    else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Thread not found.",
        );
    };
    let project = guard
        .state
        .projects
        .get(&st.thread.project_id)
        .cloned()
        .unwrap_or(WireChatProject {
            project_id: st.thread.project_id.clone(),
            title: "Workspace".into(),
            instructions: None,
            archived: false,
            revision: 1,
        });
    let selected_branch = st.branches[0].clone();
    Json(WireThreadView {
        thread: st.thread.clone(),
        project,
        branches: st.branches.clone(),
        selected_branch,
        messages: st.messages.clone(),
        live_run: st.live_run.clone(),
        figure_expression: None,
    })
    .into_response()
}

async fn handle_delete_thread(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    let Some(idem) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Idempotency-Key required.",
        );
    };
    let Some(st) = guard.state.threads.get_mut(&thread_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Thread not found.",
        );
    };
    if st.thread.lifecycle != "deleted" {
        st.thread.lifecycle = "deleted".into();
        st.thread.revision += 1;
        let record = st.thread.clone();
        guard.state.delete_count += 1;
        guard.flush();
        return Json(WireChatMutation {
            record,
            receipt: WireMutationReceipt {
                receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
                idempotency_key: idem.to_string(),
                reused: false,
            },
        })
        .into_response();
    }
    let record = st.thread.clone();
    Json(WireChatMutation {
        record,
        receipt: WireMutationReceipt {
            receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
            idempotency_key: idem.to_string(),
            reused: true,
        },
    })
    .into_response()
}

async fn handle_post_message(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    // Support held send fault (`PTD-AT-09`) cleanly without holding the mutex across `.await`.
    loop {
        let maybe_notify = {
            let guard = state.lock().expect("server lock poisoned");
            if guard.faults.hold_sends {
                Some(Arc::clone(&guard.send_unhold))
            } else {
                None
            }
        };
        if let Some(notify) = maybe_notify {
            notify.notified().await;
        } else {
            break;
        }
    }

    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    let Some(idem) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Idempotency-Key required.",
        );
    };

    let request_sig = serde_json::to_string(&body).unwrap_or_default();
    if let Some((prev_sig, cached_resp)) = guard.state.idempotency_receipts.get(&idem) {
        if prev_sig == &request_sig {
            return (StatusCode::CREATED, Json(cached_resp.clone())).into_response();
        }
        return problem(
            StatusCode::CONFLICT,
            "chat_idempotency_conflict",
            "Idempotency-Key reused with different payload.",
        );
    }

    let Some(expected_rev) = headers
        .get("if-match")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.trim()
                .trim_start_matches("W/")
                .trim_matches('"')
                .parse::<u64>()
                .ok()
        })
    else {
        return problem(
            StatusCode::PRECONDITION_REQUIRED,
            "thread_revision_required",
            "If-Match revision header required.",
        );
    };

    let Some(existing_rev) = guard
        .state
        .threads
        .get(&thread_id)
        .filter(|st| st.thread.lifecycle != "deleted")
        .map(|st| st.thread.revision)
    else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Thread not found.",
        );
    };
    if expected_rev != existing_rev {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "type": "/problems/chat_revision_conflict",
                "title": "Revision conflict",
                "status": 409,
                "code": "chat_revision_conflict",
                "currentRevision": existing_rev,
                "detail": "Thread revision changed before send."
            })),
        )
            .into_response();
    }

    let branch_id = body
        .get("branchId")
        .and_then(Value::as_str)
        .unwrap_or("br-default")
        .to_string();
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let account_from_surface = body
        .get("clientSurface")
        .and_then(|v| v.get("accountId"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let permission_mode_from_surface = body
        .get("clientSurface")
        .and_then(|v| v.get("permissionMode"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let context_receipts_from_surface: Vec<AdmittedContextReceipt> = body
        .get("clientSurface")
        .and_then(|v| v.get("admittedContextReceipts"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let model_opt = body
        .get("model")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let user_msg_id = format!("msg-u-{}", uuid::Uuid::new_v4().simple());
    let run_id = format!("run-{}", uuid::Uuid::new_v4().simple());
    let user_message = WireChatMessage {
        message_id: user_msg_id,
        thread_id: thread_id.clone(),
        branch_id: branch_id.clone(),
        role: "user".into(),
        run_id: Some(run_id.clone()),
        created_at_ms: 1,
        parts: vec![WireStoredPart {
            part_id: format!("part-{}", uuid::Uuid::new_v4().simple()),
            part_type: "text".into(),
            payload: json!({ "text": text }),
        }],
    };

    let provider_mode = guard.provider_mode.clone();
    let (events, assistant_text, terminal, run_status) = match provider_mode {
        LocalProviderMode::FixedReply(reply) => {
            let evs = vec![
                WireProjectedEvent {
                    schema: THEOREM_CHAT_SCHEMA.into(),
                    run_id: run_id.clone(),
                    seq: 1,
                    kind: "message".into(),
                    source_event_type: "CHAT.MESSAGE.PART".into(),
                    payload: json!({ "type": "text", "text": reply }),
                    state_hash_after: None,
                    idempotency_key: Some(idem.clone()),
                },
                WireProjectedEvent {
                    schema: THEOREM_CHAT_SCHEMA.into(),
                    run_id: run_id.clone(),
                    seq: 2,
                    kind: "run".into(),
                    source_event_type: "RUN.CLOSED".into(),
                    payload: json!({ "stopReason": "end_turn" }),
                    state_hash_after: None,
                    idempotency_key: Some(idem.clone()),
                },
            ];
            (evs, Some(reply), true, "closed".to_string())
        }
        LocalProviderMode::ChunkedReply(chunks) => {
            let mut evs = Vec::with_capacity(chunks.len() + 1);
            let mut full = String::new();
            for (idx, chunk) in chunks.iter().enumerate() {
                full.push_str(chunk);
                evs.push(WireProjectedEvent {
                    schema: THEOREM_CHAT_SCHEMA.into(),
                    run_id: run_id.clone(),
                    seq: (idx + 1) as u64,
                    kind: "message".into(),
                    source_event_type: "CHAT.MESSAGE.PART".into(),
                    payload: json!({ "type": "text", "text": chunk }),
                    state_hash_after: None,
                    idempotency_key: Some(idem.clone()),
                });
            }
            evs.push(WireProjectedEvent {
                schema: THEOREM_CHAT_SCHEMA.into(),
                run_id: run_id.clone(),
                seq: (chunks.len() + 1) as u64,
                kind: "run".into(),
                source_event_type: "RUN.CLOSED".into(),
                payload: json!({ "stopReason": "end_turn" }),
                state_hash_after: None,
                idempotency_key: Some(idem.clone()),
            });
            (evs, Some(full), true, "closed".to_string())
        }
        LocalProviderMode::HeldActiveRun { partial_text } => {
            let evs = vec![WireProjectedEvent {
                schema: THEOREM_CHAT_SCHEMA.into(),
                run_id: run_id.clone(),
                seq: 1,
                kind: "message".into(),
                source_event_type: "CHAT.MESSAGE.PART".into(),
                payload: json!({ "type": "text", "text": partial_text }),
                state_hash_after: None,
                idempotency_key: Some(idem.clone()),
            }];
            (evs, None, false, "running".to_string())
        }
    };

    let last_seq = events.last().map_or(0, |e| e.seq);
    guard.state.provider_invocations += 1;
    guard.state.send_count += 1;
    if let Some(mode) = permission_mode_from_surface {
        guard
            .state
            .admitted_permission_modes
            .push((run_id.clone(), mode));
    }
    guard
        .state
        .admitted_context_receipts
        .extend(context_receipts_from_surface);
    guard.state.runs.insert(
        run_id.clone(),
        StoredRun {
            run_id: run_id.clone(),
            thread_id: thread_id.clone(),
            status: run_status.clone(),
            terminal,
            events,
            last_sequence: last_seq,
        },
    );

    let st = guard
        .state
        .threads
        .get_mut(&thread_id)
        .expect("verified thread exists");
    if let Some(acc) = account_from_surface {
        st.thread.selected_account_id = Some(acc);
    }
    if let Some(m) = model_opt {
        st.thread.selected_model = Some(m);
    }
    st.messages.push(user_message.clone());
    if let Some(reply) = assistant_text {
        st.messages.push(WireChatMessage {
            message_id: format!("msg-a-{}", uuid::Uuid::new_v4().simple()),
            thread_id: thread_id.clone(),
            branch_id,
            role: "assistant".into(),
            run_id: Some(run_id.clone()),
            created_at_ms: 2,
            parts: vec![WireStoredPart {
                part_id: format!("part-{}", uuid::Uuid::new_v4().simple()),
                part_type: "text".into(),
                payload: json!({ "text": reply }),
            }],
        });
    }
    st.thread.revision += 1;
    let new_rev = st.thread.revision;
    st.live_run = Some(WireLiveRun {
        run_id: run_id.clone(),
        cursor: last_seq,
        status: Some(run_status),
    });

    let response = WireTurnResponse {
        record: user_message,
        receipt: WireMutationReceipt {
            receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
            idempotency_key: idem.clone(),
            reused: false,
        },
        run: WireStartRunResponse {
            schema: THEOREM_CHAT_SCHEMA.into(),
            run_id: run_id.clone(),
            cursor: 0,
            stream_url: format!("/v1/theorem/agent/stream?run_id={run_id}"),
            command_url: format!("/v1/theorem/agent/stream/{run_id}/commands"),
            request_id: format!("chatreq_{}", uuid::Uuid::new_v4().simple()),
            reused: false,
        },
        thread_revision: new_rev,
    };
    let val = serde_json::to_value(&response).unwrap_or(Value::Null);
    guard
        .state
        .idempotency_receipts
        .insert(idem, (request_sig, val));
    let drop_response = if guard.faults.drop_send_response_after_admit {
        guard.faults.drop_send_response_after_admit = false;
        true
    } else {
        false
    };
    guard.flush();

    if drop_response {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "response_dropped_after_admit",
            "Transport dropped response after owner admitted the turn; retry with the same Idempotency-Key.",
        );
    }

    let mut resp = (StatusCode::CREATED, Json(response)).into_response();
    if let Ok(etag) = HeaderValue::from_str(&format!("\"{new_rev}\"")) {
        resp.headers_mut().insert("etag", etag);
    }
    resp
}

#[derive(Deserialize, Default)]
struct RunEventsQuery {
    #[serde(default)]
    after_seq: Option<u64>,
    #[serde(default, rename = "afterSeq")]
    after_seq_camel: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn handle_get_run(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(run_id): Path<String>,
    Query(query): Query<RunEventsQuery>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let Some(run) = guard.state.runs.get(&run_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Run not found.",
        );
    };
    let after = query.after_seq.or(query.after_seq_camel).unwrap_or(0);
    let limit = query.limit.unwrap_or(200).clamp(1, 200);
    let events: Vec<WireProjectedEvent> = run
        .events
        .iter()
        .filter(|e| e.seq > after)
        .take(limit)
        .cloned()
        .collect();
    let next_after = events.last().map_or(after, |e| e.seq);
    let has_more = run.events.iter().any(|e| e.seq > next_after);
    Json(WireRunSnapshot {
        schema: "theorem.chat.run-snapshot/v1".into(),
        run_id: run.run_id.clone(),
        thread_id: run.thread_id.clone(),
        status: run.status.clone(),
        terminal: run.terminal,
        events,
        next_after_seq: next_after,
        has_more,
    })
    .into_response()
}

async fn handle_stream_run(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(run_id): Path<String>,
    Query(query): Query<RunEventsQuery>,
    headers: HeaderMap,
) -> Response {
    let delivery = {
        let guard = state.lock().expect("server lock poisoned");
        if let Err(resp) = check_auth(&headers, &guard, false) {
            return resp;
        }
        let Some(run) = guard.state.runs.get(&run_id) else {
            return problem(
                StatusCode::NOT_FOUND,
                "chat_resource_not_found",
                "Run not found.",
            );
        };
        let header_cursor = headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let after = header_cursor
            .or(query.after_seq)
            .or(query.after_seq_camel)
            .unwrap_or(0);

        if let Some(order) = &guard.faults.stream_delivery_order {
            let mut faulty = Vec::new();
            for &idx in order {
                if let Some(ev) = run.events.get(idx) {
                    faulty.push(ev.clone());
                }
            }
            if let Some(drop_after) = guard.faults.stream_drop_after {
                faulty.truncate(drop_after);
            }
            faulty
        } else {
            run.events
                .iter()
                .filter(|e| e.seq > after)
                .cloned()
                .collect()
        }
    };

    let event_stream = stream::iter(delivery.into_iter().map(|ev| {
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
        Ok::<Event, Infallible>(
            Event::default()
                .event("run.event")
                .id(ev.seq.to_string())
                .data(data),
        )
    }));
    Sse::new(event_stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn handle_cancel_run(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    let Some(run) = guard.state.runs.get_mut(&run_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Run not found.",
        );
    };
    if !run.terminal {
        run.status = "cancelled".into();
        run.terminal = true;
        run.last_sequence += 1;
        let seq = run.last_sequence;
        let cancel_ev = WireProjectedEvent {
            schema: THEOREM_CHAT_SCHEMA.into(),
            run_id: run_id.clone(),
            seq,
            kind: "run".into(),
            source_event_type: "RUN.CANCELLED".into(),
            payload: json!({ "stop": "cooperative" }),
            state_hash_after: None,
            idempotency_key: None,
        };
        run.events.push(cancel_ev.clone());
        let tid = run.thread_id.clone();
        if let Some(st) = guard.state.threads.get_mut(&tid)
            && let Some(live) = &mut st.live_run
        {
            live.status = Some("cancelled".into());
            live.cursor = seq;
        }
        guard.flush();
        return Json(json!({
            "schema": THEOREM_CHAT_SCHEMA,
            "cancellation": {
                "scope": "run_and_delegated_children",
                "affectedRunIds": [run_id],
                "stop": "cooperative"
            },
            "event": cancel_ev
        }))
        .into_response();
    }
    Json(json!({
        "schema": THEOREM_CHAT_SCHEMA,
        "cancellation": {
            "scope": "run_and_delegated_children",
            "affectedRunIds": [run_id],
            "stop": "already_terminal"
        }
    }))
    .into_response()
}

async fn handle_run_command(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    maybe_sleep_delay(&state, true).await;
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    if let Some((status, ref code, ref detail)) = guard.faults.reject_commands_with {
        let code_str = code.clone();
        let detail_str = detail.clone();
        let status_code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return problem(status_code, &code_str, &detail_str);
    }
    let Some(idem) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Idempotency-Key header is required.",
        );
    };

    let request_sig = format!(
        "cmd:{run_id}:{}",
        serde_json::to_string(&body).unwrap_or_default()
    );
    if let Some((prev_sig, cached_resp)) = guard.state.idempotency_receipts.get(&idem) {
        if prev_sig == &request_sig {
            return (StatusCode::OK, Json(cached_resp.clone())).into_response();
        }
        return problem(
            StatusCode::CONFLICT,
            "chat_idempotency_conflict",
            "Idempotency-Key reused with different command payload.",
        );
    }

    let Some(thread_id) = guard.state.runs.get(&run_id).map(|r| r.thread_id.clone()) else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Run not found.",
        );
    };

    let command_kind = body
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("approval");
    let source_event_type = if command_kind == "question" {
        "CHAT.QUESTION.ANSWERED"
    } else {
        "CHAT.APPROVAL.DECIDED"
    };

    let (seq, ev) = {
        let run = guard
            .state
            .runs
            .get_mut(&run_id)
            .expect("verified run exists");
        run.last_sequence += 1;
        let seq = run.last_sequence;
        let ev = WireProjectedEvent {
            schema: THEOREM_CHAT_SCHEMA.into(),
            run_id: run_id.clone(),
            seq,
            kind: "run".into(),
            source_event_type: source_event_type.into(),
            payload: body.clone(),
            state_hash_after: None,
            idempotency_key: Some(idem.clone()),
        };
        run.events.push(ev.clone());
        (seq, ev)
    };

    if command_kind == "question" {
        let req_id = body
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("question")
            .to_string();
        let answer = body
            .get("answer")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        guard.state.admitted_questions.push(AdmittedDecisionRecord {
            run_id: run_id.clone(),
            request_id: req_id.clone(),
            kind: "question".into(),
            value: answer.clone(),
            idempotency_key: idem.clone(),
            seq,
        });
        if let Some(st) = guard.state.threads.get_mut(&thread_id) {
            for msg in &mut st.messages {
                for part in &mut msg.parts {
                    if matches!(part.part_type.as_str(), "question" | "user_question")
                        && part.payload.get("requestId").and_then(Value::as_str)
                            == Some(req_id.as_str())
                        && let Some(obj) = part.payload.as_object_mut()
                    {
                        obj.insert("answered".into(), Value::String(answer.clone()));
                        obj.insert("receiptSeq".into(), Value::from(seq));
                    }
                }
            }
            st.thread.revision += 1;
        }
    } else {
        let req_id = body
            .get("approvalId")
            .and_then(Value::as_str)
            .unwrap_or("approval")
            .to_string();
        let decision = body
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("deny")
            .to_string();
        let resolved_status = if decision == "allow" {
            "approved"
        } else {
            "denied"
        };
        guard.state.admitted_approvals.push(AdmittedDecisionRecord {
            run_id: run_id.clone(),
            request_id: req_id.clone(),
            kind: "approval".into(),
            value: decision,
            idempotency_key: idem.clone(),
            seq,
        });
        if let Some(st) = guard.state.threads.get_mut(&thread_id) {
            for msg in &mut st.messages {
                for part in &mut msg.parts {
                    if part.part_type == "tool_approval"
                        && part.payload.get("approvalId").and_then(Value::as_str)
                            == Some(req_id.as_str())
                        && let Some(obj) = part.payload.as_object_mut()
                    {
                        obj.insert("status".into(), Value::String(resolved_status.into()));
                        obj.insert("receiptSeq".into(), Value::from(seq));
                    }
                }
            }
            st.thread.revision += 1;
        }
    }

    let val = serde_json::to_value(&ev).unwrap_or(Value::Null);
    guard
        .state
        .idempotency_receipts
        .insert(idem, (request_sig, val));
    let drop_response = if guard.faults.drop_command_response_after_admit {
        guard.faults.drop_command_response_after_admit = false;
        true
    } else {
        false
    };
    guard.flush();

    if drop_response {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "response_dropped_after_admit",
            "Transport dropped response after owner admitted the decision; retry with the same Idempotency-Key.",
        );
    }

    Json(ev).into_response()
}

#[derive(Deserialize)]
struct ResolveResourceBody {
    resource: TypedResourceRef,
}

async fn handle_resolve_resource(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(body): Json<ResolveResourceBody>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if let TypedResourceRef::GraphObject { object_id, .. } = &body.resource {
        if let Some(obj) = guard.state.canonical_objects.get(object_id) {
            let mut preview = Map::new();
            preview.insert(
                "resolvedBy".into(),
                Value::String("theorem-resources".into()),
            );
            preview.insert("body".into(), Value::String(obj.body.clone()));
            preview.insert("revision".into(), Value::from(obj.revision.value()));
            if let Some(prov) = &obj.provenance {
                preview.insert("sourceUrl".into(), Value::String(prov.url.clone()));
            }
            return Json(ResolvedResource {
                identity_key: format!("graph-object:{object_id}"),
                state: ResourceState::Available,
                title: Some(obj.title.clone()),
                preview: Some(Value::Object(preview)),
            })
            .into_response();
        }
        return Json(ResolvedResource {
            identity_key: format!("graph-object:{object_id}"),
            state: ResourceState::NotFound,
            title: None,
            preview: None,
        })
        .into_response();
    }
    let key = match &body.resource {
        TypedResourceRef::File { workspace_id, path } => format!("file:{workspace_id}:{path}"),
        TypedResourceRef::Artifact { artifact_id, .. } => format!("artifact:{artifact_id}"),
        TypedResourceRef::Message {
            thread_id,
            message_id,
        } => format!("message:{thread_id}:{message_id}"),
        TypedResourceRef::Run { run_id } => format!("run:{run_id}"),
        TypedResourceRef::GraphObject { object_id, .. } => format!("graph-object:{object_id}"),
        TypedResourceRef::Record {
            object_type,
            object_id,
        } => format!("record:{object_type}:{object_id}"),
        TypedResourceRef::WorkItem { item_id } => format!("work-item:{item_id}"),
        TypedResourceRef::WorkProject { project_id } => format!("work-project:{project_id}"),
        TypedResourceRef::Conversation { thread_id } => format!("conversation:{thread_id}"),
        TypedResourceRef::Extension {
            namespace,
            resource_type,
            id,
        } => format!("extension:{namespace}:{resource_type}:{id}"),
    };
    let mut preview = Map::new();
    preview.insert(
        "resolvedBy".into(),
        Value::String("theorem-resources".into()),
    );
    Json(ResolvedResource {
        identity_key: key,
        state: ResourceState::Available,
        title: Some("Resolved Theorem Resource".into()),
        preview: Some(Value::Object(preview)),
    })
    .into_response()
}

async fn handle_keep_resource(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(provenance): Json<KeepProvenanceRecord>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if guard.faults.deny_keep {
        return problem(
            StatusCode::FORBIDDEN,
            "keep_denied",
            "Canonical Theorem owner denied Keep ingestion for this scope.",
        );
    }
    if provenance.selected_text.trim().is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "empty_keep_content",
            "Keep capture requires non-empty selected text or page content.",
        );
    }
    let object_id = format!("keep-{}", uuid::Uuid::new_v4().simple());
    let resource_ref = ResourceRef::new(format!("object:{object_id}"));
    let typed_ref = TypedResourceRef::GraphObject {
        object_id: object_id.clone(),
        object_type: Some("captured_evidence".into()),
    };
    let object = CanonicalObjectRecord {
        object_id: object_id.clone(),
        resource_ref,
        typed_ref,
        title: if provenance.title.trim().is_empty() {
            provenance.url.clone()
        } else {
            provenance.title.clone()
        },
        body: provenance.selected_text.clone(),
        revision: ObjectRevision(1),
        provenance: Some(provenance.clone()),
        parameters: Value::Object(Map::new()),
        updated_at_ms: provenance.captured_at_ms,
    };
    guard
        .state
        .canonical_objects
        .insert(object_id, object.clone());
    guard.flush();
    Json(KeepIngestionReceipt {
        receipt_id: RequestId::new(format!("keep-rcpt-{}", uuid::Uuid::new_v4().simple())),
        object,
    })
    .into_response()
}

async fn handle_get_object(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(object_id): Path<String>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    match guard.state.canonical_objects.get(&object_id) {
        Some(obj) => Json(obj.clone()).into_response(),
        None => problem(
            StatusCode::NOT_FOUND,
            "object_not_found",
            &format!("Canonical object `{object_id}` does not exist."),
        ),
    }
}

#[derive(Deserialize)]
struct UpdateObjectBody {
    expected_revision: ObjectRevision,
    body: String,
    #[serde(default)]
    parameters: Value,
}

async fn handle_update_object(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(object_id): Path<String>,
    Json(patch): Json<UpdateObjectBody>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let Some(obj) = guard.state.canonical_objects.get_mut(&object_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "object_not_found",
            &format!("Canonical object `{object_id}` does not exist."),
        );
    };
    if obj.revision != patch.expected_revision {
        return problem(
            StatusCode::CONFLICT,
            "revision_conflict",
            &format!(
                "Expected revision {}, but canonical owner is at revision {}.",
                patch.expected_revision.value(),
                obj.revision.value()
            ),
        );
    }
    obj.body = patch.body;
    if !patch.parameters.is_null() {
        obj.parameters = patch.parameters;
    }
    obj.revision = obj.revision.next();
    obj.updated_at_ms = obj.updated_at_ms.saturating_add(1);
    let updated = obj.clone();
    guard.flush();
    Json(updated).into_response()
}

async fn handle_put_figure_expression(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(agent_id): Path<String>,
    Json(expr): Json<FigureExpressionRecord>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let key = format!("{}:{agent_id}", guard.tenant_id);
    guard.state.figure_expressions.insert(key, expr.clone());
    guard.flush();
    Json(expr).into_response()
}

async fn handle_get_figure_expression(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(agent_id): Path<String>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let key = format!("{}:{agent_id}", guard.tenant_id);
    match guard.state.figure_expressions.get(&key) {
        Some(expr) => Json(expr.clone()).into_response(),
        None => problem(
            StatusCode::NOT_FOUND,
            "expression_not_found",
            &format!("No persisted figure expression for `{agent_id}`."),
        ),
    }
}

#[derive(Deserialize)]
struct ListFindingsQuery {
    thread_id: Option<String>,
}

async fn handle_post_xanadu_finding(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(finding): Json<XanaduFinding>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    guard.state.xanadu_findings.push(finding.clone());
    guard.flush();
    Json(finding).into_response()
}

async fn handle_list_xanadu_findings(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Query(query): Query<ListFindingsQuery>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let results: Vec<XanaduFinding> = guard
        .state
        .xanadu_findings
        .iter()
        .filter(|f| {
            query
                .thread_id
                .as_deref()
                .is_none_or(|tid| f.thread_id.as_str() == tid)
        })
        .cloned()
        .collect();
    Json(results).into_response()
}

async fn handle_create_responsibility(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(resp): Json<MaintainedResponsibility>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(err) = check_auth(&headers, &guard, false) {
        return err;
    }
    guard
        .state
        .responsibilities
        .insert(resp.responsibility_id.as_str().to_string(), resp.clone());
    guard.flush();
    Json(resp).into_response()
}

async fn handle_list_responsibilities(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(err) = check_auth(&headers, &guard, false) {
        return err;
    }
    let list: Vec<MaintainedResponsibility> =
        guard.state.responsibilities.values().cloned().collect();
    Json(list).into_response()
}

#[derive(Deserialize)]
struct SourceChangeBody {
    source_ref: ResourceRef,
    new_revision: ObjectRevision,
}

async fn handle_responsibility_source_change(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(responsibility_id): Path<String>,
    Json(body): Json<SourceChangeBody>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(err) = check_auth(&headers, &guard, false) {
        return err;
    }
    let Some(resp) = guard.state.responsibilities.get_mut(&responsibility_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "responsibility_not_found",
            &format!("Responsibility `{responsibility_id}` not found."),
        );
    };
    resp.on_source_changed(body.source_ref, body.new_revision);
    let snapshot = resp.clone();
    guard.flush();
    Json(snapshot).into_response()
}

#[derive(Deserialize)]
struct ResponsibilityPublishBody {
    receipt_id: RequestId,
    input_basis: ResponsibilityInputBasis,
    summary: String,
}

async fn handle_responsibility_publish(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(responsibility_id): Path<String>,
    Json(body): Json<ResponsibilityPublishBody>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(err) = check_auth(&headers, &guard, false) {
        return err;
    }
    let Some(resp) = guard.state.responsibilities.get_mut(&responsibility_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "responsibility_not_found",
            &format!("Responsibility `{responsibility_id}` not found."),
        );
    };
    match resp.try_publish(body.receipt_id, body.input_basis, body.summary, 1_000) {
        Ok(receipt) => {
            guard.flush();
            Json(receipt).into_response()
        }
        Err(err) => problem(
            StatusCode::CONFLICT,
            "stale_responsibility_basis",
            &err.to_string(),
        ),
    }
}

async fn handle_oauth_device_code(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Json(_body): Json<Value>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    let device_code = format!("dev-{}", uuid::Uuid::new_v4().simple());
    guard.device_code_polls.insert(device_code.clone(), 0);
    Json(DeviceCodeChallenge {
        device_code,
        user_code: "PLAT-2026".to_string(),
        verification_uri: "https://theorem.local/device".to_string(),
        verification_uri_complete: Some(
            "https://theorem.local/device?user_code=PLAT-2026".to_string(),
        ),
        expires_in: 60,
        interval: 0,
    })
    .into_response()
}

#[derive(Deserialize)]
struct DeviceTokenBody {
    device_code: String,
}

async fn handle_oauth_device_token(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Json(body): Json<DeviceTokenBody>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    let Some(polls) = guard.device_code_polls.get_mut(&body.device_code) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "expired_token" })),
        )
            .into_response();
    };
    let count = *polls;
    *polls += 1;

    match guard.faults.device_auth_mode {
        LocalDeviceAuthMode::Expire => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "expired_token" })),
        )
            .into_response(),
        LocalDeviceAuthMode::Deny => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "access_denied" })),
        )
            .into_response(),
        LocalDeviceAuthMode::ApproveAfterPolls(required) if count < required => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "authorization_pending" })),
        )
            .into_response(),
        LocalDeviceAuthMode::ApproveAfterPolls(_) => Json(json!({
            "access_token": guard.bearer_token,
            "tenant": guard.tenant_id,
            "principal_id": guard.principal_id,
        }))
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_client::{TheoremChatClient, TheoremChatConfig};
    use platinum_core::ids::{
        AccountId, EnvironmentId, IdempotencyKey, IntentScope, ModelId, ProjectId,
        ProviderDriverId, Revision, SequenceCursor, ThreadId,
    };
    use platinum_core::stream::{RunPhase, StreamProjector};

    #[tokio::test]
    async fn real_http_sse_send_stream_recovery_and_audit() {
        let chunks = vec!["[0]".into(), "[1]".into(), "[2]".into(), "[3]".into()];
        let server = LocalTheoremServer::start(
            "tenant-1",
            "principal-1",
            "secret-token",
            None,
            LocalProviderMode::ChunkedReply(chunks.clone()),
        )
        .await
        .expect("start server");

        let client = TheoremChatClient::new(TheoremChatConfig::new(
            EnvironmentId::new("local"),
            server.base_url(),
            "secret-token",
        ))
        .expect("client");

        let boot = client.bootstrap().await.expect("bootstrap");
        assert_eq!(boot.schema, THEOREM_CHAT_SCHEMA);

        let created = client
            .create_thread(
                &ProjectId::new("proj-default"),
                "Probe",
                &IdempotencyKey::new("k-create"),
            )
            .await
            .expect("create thread");

        let scope = IntentScope::capture(EnvironmentId::new("local"))
            .with_provider(
                AccountId::new("personal"),
                ProviderDriverId::new("theorem"),
                ModelId::new("theorem-default"),
            )
            .with_thread(
                ThreadId::new(created.record.thread_id.clone()),
                Revision(created.record.revision),
            );

        // Inject reordered + duplicated + early-dropped delivery on first stream pass.
        server.update_faults(|f| {
            f.stream_delivery_order = Some(vec![2, 0, 0, 3, 1]);
            f.stream_drop_after = Some(3);
        });

        let turn = client
            .send_turn(
                &scope,
                &created.record.selected_branch_id,
                "one request",
                &[],
            )
            .await
            .expect("send turn");

        let run_id = platinum_core::ids::RunId::new(turn.run.run_id.clone());
        let mut projector = StreamProjector::for_run(run_id.clone(), 1);
        let mut rx = client
            .stream_run_events(&run_id, 0)
            .await
            .expect("stream faulty pass");
        while let Some(ev) = rx.recv().await {
            projector.ingest(1, ev);
        }
        // Only sequence 1 could apply contiguously before disconnect (seq 3 buffered).
        assert_eq!(projector.applied_cursor(), SequenceCursor(1));
        assert_eq!(projector.assistant_text(), "[0]");

        // Clear fault and reconnect from applied_cursor WITHOUT re-sending mutation.
        server.update_faults(|f| {
            f.stream_delivery_order = None;
            f.stream_drop_after = None;
        });
        let mut rx2 = client
            .stream_run_events(&run_id, projector.resume_after_seq())
            .await
            .expect("stream recovery pass");
        while let Some(ev) = rx2.recv().await {
            projector.ingest(1, ev);
        }

        assert_eq!(projector.assistant_text(), "[0][1][2][3]");
        assert_eq!(projector.phase(), RunPhase::Completed);

        let owner = server.read_owner_state(Some(&created.record.thread_id));
        assert_eq!(owner.provider_invocations, 1);
        assert_eq!(owner.user_messages, vec!["one request"]);
        assert_eq!(projector.applied_cursor().value(), owner.last_sequence);

        let audit = client.audit_snapshot();
        assert_eq!(audit.classification, "current-typed-theorem");
        assert_eq!(audit.mcp_chat_calls, 0);
        assert_eq!(audit.retired_runtime_calls, 0);
        assert!(!audit.source_paths.is_empty());
    }

    #[tokio::test]
    async fn real_http_device_auth_flow_handles_pending_cancel_expiry_and_success() {
        use crate::auth::{
            AuthCancellationToken, AuthError, MemoryCredentialStore, TheoremAuthClient,
        };

        let server = LocalTheoremServer::start(
            "tenant-auth",
            "travis-acct",
            "tok-live-secret",
            None,
            LocalProviderMode::default(),
        )
        .await
        .expect("start auth server");

        let creds = Arc::new(MemoryCredentialStore::new());
        let auth = TheoremAuthClient::new(creds);
        let env_id = EnvironmentId::new("local");

        // 1. Expired flow produces explicit Expired error.
        server.update_faults(|f| f.device_auth_mode = LocalDeviceAuthMode::Expire);
        let challenge_exp = auth
            .start_device_flow(&server.base_url())
            .await
            .expect("code");
        let err = auth
            .poll_device_token(
                env_id.clone(),
                &server.base_url(),
                "att-exp".into(),
                &challenge_exp,
                &AuthCancellationToken::new(),
            )
            .await
            .expect_err("expired flow must error");
        assert_eq!(err, AuthError::Expired);

        // 2. Cancelled flow aborts cleanly without storing credentials.
        server.update_faults(|f| f.device_auth_mode = LocalDeviceAuthMode::ApproveAfterPolls(50));
        let challenge_cancel = auth
            .start_device_flow(&server.base_url())
            .await
            .expect("code");
        let cancel = AuthCancellationToken::new();
        cancel.cancel();
        let err_c = auth
            .poll_device_token(
                env_id.clone(),
                &server.base_url(),
                "att-cancel".into(),
                &challenge_cancel,
                &cancel,
            )
            .await
            .expect_err("cancelled flow must abort");
        assert_eq!(err_c, AuthError::Cancelled);

        // 3. Valid pending -> approved flow persists scoped token and enables real bootstrap.
        server.update_faults(|f| f.device_auth_mode = LocalDeviceAuthMode::ApproveAfterPolls(2));
        let challenge_ok = auth
            .start_device_flow(&server.base_url())
            .await
            .expect("code");
        let session = auth
            .poll_device_token(
                env_id.clone(),
                &server.base_url(),
                "att-ok".into(),
                &challenge_ok,
                &AuthCancellationToken::new(),
            )
            .await
            .expect("valid auth succeeds");
        assert_eq!(session.tenant, "tenant-auth");
        assert_eq!(session.account_id.as_str(), "travis-acct");
        assert_eq!(
            auth.load_session_token(&env_id, &session.account_id)
                .expect("load"),
            Some("tok-live-secret".to_string())
        );
    }
}
