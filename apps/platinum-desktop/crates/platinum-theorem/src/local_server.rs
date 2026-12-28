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
pub use crate::local_memory_routes::LocalMemoryState;
use crate::local_memory_routes::attach_memory_routes;
use crate::resources::{ResolvedResource, ResourceState, TypedResourceRef};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::{StreamExt, stream};
use platinum_core::settings::atomic_write;
use platinum_core::stream::UnknownRichPart;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot, watch};

/// The model ref a fresh local server offers, in the owner's `provider/model` form.
pub const LOCAL_DEFAULT_MODEL_REF: &str = "theorem/default";

/// Send keys the owner's `split_turn_request` admits: the route keys plus
/// `TURN_OPTION_KEYS` (`theorem_chat_turns.rs`). Anything else is a 422.
const OWNER_TURN_KEYS: &[&str] = &[
    "branchId",
    "text",
    "uploadIds",
    "parentMessageId",
    "spaceContext",
    "contextReferences",
    "acpBinding",
    "model",
    "role",
    "agent",
    "executionMode",
    "regime",
    "workspaceId",
    "capabilityScope",
    "leaseId",
    "startingGeneration",
    "plan",
    "planning",
    "webResearch",
    "toolSelection",
    "skills",
    "effort",
    "responseDetail",
    "maxOutputTokens",
    "runBudget",
    "responseStyle",
    "clientOperations",
    "clientSurface",
    "incognito",
    "memoryForkId",
    "generativeModelsDisabled",
];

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
    /// A service that has not been told of `theorem-desktop` yet.
    pub desktop_client_unknown: bool,
    /// How long a sign-in lasts, in seconds; a day when unset.
    pub access_lifetime_secs: Option<u64>,
    /// Answer renewals with this status and OAuth error.
    pub renewal_fault: Option<(u16, String)>,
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
    /// Fail `GET /api/chat/v1/models` with 503, as when the owner's model directory is down.
    pub models_unavailable: bool,
}

/// Authoritative owner record of an admitted decision (`P4-AT-01..04`).
///
/// `kind` is `option` when the request offered options (`value` is the chosen
/// `optionId`) and `decision` otherwise (`value` is `allow` or `reject`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmittedDecisionRecord {
    pub run_id: String,
    pub request_id: String,
    pub kind: String,
    pub value: String,
    pub idempotency_key: String,
    pub seq: u64,
}

/// The owner's model directory as this server projects it on `GET /api/chat/v1/models`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalModelCatalog {
    refs: Vec<String>,
    default_ref: Option<String>,
}

impl Default for LocalModelCatalog {
    fn default() -> Self {
        Self {
            refs: vec![LOCAL_DEFAULT_MODEL_REF.into()],
            default_ref: Some(LOCAL_DEFAULT_MODEL_REF.into()),
        }
    }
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

/// Recorded memory/incognito turn options for end-to-end wire inspection (`M08`, `M09`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmittedTurnOptionsRecord {
    pub thread_id: String,
    pub incognito: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_fork_id: Option<String>,
    pub generative_models_disabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct PersistedOwnerState {
    pub projects: BTreeMap<String, WireChatProject>,
    threads: BTreeMap<String, StoredThread>,
    runs: BTreeMap<String, StoredRun>,
    provider_invocations: u64,
    delete_count: u64,
    send_count: u64,
    idempotency_receipts: BTreeMap<String, (String, Value)>,
    /// Owner `contextReferences` admitted with turns, as received.
    #[serde(default)]
    admitted_context_references: Vec<Value>,
    #[serde(default)]
    admitted_approvals: Vec<AdmittedDecisionRecord>,
    #[serde(default)]
    model_catalog: LocalModelCatalog,
    #[serde(default)]
    pub memory: LocalMemoryState,
}

pub(crate) struct ServerInner {
    pub tenant_id: String,
    pub principal_id: String,
    bearer_token: String,
    csrf_token: String,
    storage_path: Option<PathBuf>,
    provider_mode: LocalProviderMode,
    pub faults: LocalServerFaults,
    pub state: PersistedOwnerState,
    /// Ephemeral turn-options inspection buffer (never flushed to disk).
    admitted_turn_options: Vec<AdmittedTurnOptionsRecord>,
    /// Unpersisted Incognito runs so subsequent normal flushes NEVER serialize Incognito transcripts.
    ephemeral_runs: BTreeMap<String, StoredRun>,
    /// Unpersisted Incognito idempotency receipts.
    ephemeral_idempotency_receipts: BTreeMap<String, (String, Value)>,
    send_unhold: Arc<Notify>,
    device_code_polls: BTreeMap<String, usize>,
    /// Renewal tokens not yet spent, with the client each belongs to.
    renewals: BTreeMap<String, String>,
    device_clients: BTreeMap<String, String>,
    /// Every sign-in request: path, client and scope.
    oauth_requests: Vec<(String, String, String)>,
    /// Bumped after every run event append; open SSE streams wait on it.
    events_changed: watch::Sender<u64>,
}

impl ServerInner {
    fn flush(&self) {
        if let Some(path) = &self.storage_path
            && let Ok(bytes) = serde_json::to_vec_pretty(&self.state)
        {
            let _ = atomic_write(path, &bytes);
        }
    }

    fn run(&self, run_id: &str) -> Option<&StoredRun> {
        self.ephemeral_runs
            .get(run_id)
            .or_else(|| self.state.runs.get(run_id))
    }

    fn run_mut(&mut self, run_id: &str) -> Option<&mut StoredRun> {
        if self.ephemeral_runs.contains_key(run_id) {
            self.ephemeral_runs.get_mut(run_id)
        } else {
            self.state.runs.get_mut(run_id)
        }
    }

    fn lookup_idempotency(&self, key: &str) -> Option<&(String, Value)> {
        self.ephemeral_idempotency_receipts
            .get(key)
            .or_else(|| self.state.idempotency_receipts.get(key))
    }

    /// Append one owner event to a run and wake open streams. Returns its sequence.
    fn append_event(
        &mut self,
        run_id: &str,
        kind: &str,
        source_event_type: &str,
        payload: Value,
        idempotency_key: Option<&str>,
    ) -> Option<u64> {
        let is_ephemeral = self.ephemeral_runs.contains_key(run_id);
        let run = self.run_mut(run_id)?;
        run.last_sequence += 1;
        let seq = run.last_sequence;
        run.events.push(owner_event(
            run_id,
            seq,
            kind,
            source_event_type,
            payload,
            idempotency_key,
        ));
        let thread_id = run.thread_id.clone();
        if !is_ephemeral
            && let Some(live) = self
                .state
                .threads
                .get_mut(&thread_id)
                .and_then(|st| st.live_run.as_mut())
                .filter(|live| live.run_id == run_id)
        {
            live.cursor = seq;
        }
        self.events_changed.send_modify(|version| *version += 1);
        Some(seq)
    }

    /// Persist a run's parts as its assistant message and close it, as the owner does:
    /// `CHAT.MESSAGE.PERSISTED`, then `RUN.CLOSED`.
    fn close_run(&mut self, run_id: &str, idempotency_key: Option<&str>) {
        let Some(run) = self.state.runs.get(run_id).filter(|run| !run.terminal) else {
            return;
        };
        let thread_id = run.thread_id.clone();
        let parts = persisted_run_parts(&run.events, run_id);
        let message_id = format!("msg-a-{}", uuid::Uuid::new_v4().simple());
        if !parts.is_empty()
            && let Some(st) = self.state.threads.get_mut(&thread_id)
        {
            st.messages.push(WireChatMessage {
                message_id: message_id.clone(),
                thread_id: thread_id.clone(),
                branch_id: st.thread.selected_branch_id.clone(),
                role: "assistant".into(),
                run_id: Some(run_id.to_string()),
                created_at_ms: 2,
                parts,
            });
            st.thread.revision += 1;
        }
        let persisted = json!({ "messageId": message_id, "role": "assistant" });
        self.append_event(
            run_id,
            "message",
            "CHAT.MESSAGE.PERSISTED",
            persisted,
            idempotency_key,
        );
        let closed = json!({ "stopReason": "end_turn" });
        self.append_event(run_id, "run", "RUN.CLOSED", closed, idempotency_key);
        if let Some(run) = self.state.runs.get_mut(run_id) {
            run.terminal = true;
            run.status = "closed".into();
        }
    }
}

fn owner_event(
    run_id: &str,
    seq: u64,
    kind: &str,
    source_event_type: &str,
    payload: Value,
    idempotency_key: Option<&str>,
) -> WireProjectedEvent {
    WireProjectedEvent {
        schema: THEOREM_CHAT_SCHEMA.into(),
        run_id: run_id.to_string(),
        seq,
        kind: kind.into(),
        source_event_type: source_event_type.into(),
        payload,
        state_hash_after: None,
        idempotency_key: idempotency_key.map(ToString::to_string),
    }
}

/// The owner's live text event: cumulative `part.text` plus a `text-delta` stream part.
fn text_delta_payload(part_id: &str, cumulative: &str, delta: &str) -> Value {
    json!({
        "part": {"type": "text", "partId": part_id, "text": cumulative, "status": "running"},
        "streamPart": {"type": "text-delta", "id": part_id, "delta": delta},
    })
}

fn run_text_part_id(run_id: &str) -> String {
    format!("text-{run_id}")
}

/// Text streamed so far on a run: the concatenated `text-delta` deltas.
fn run_text(events: &[WireProjectedEvent]) -> String {
    events
        .iter()
        .filter(|event| event.payload.pointer("/streamPart/type") == Some(&json!("text-delta")))
        .filter_map(|event| event.payload.pointer("/streamPart/delta"))
        .filter_map(Value::as_str)
        .collect()
}

/// A pending owner decision request: an ACP permission part with `options`, or a plain
/// tool approval without them (`theorem_agent_stream.rs`).
fn pending_decision_part(
    approval_id: &str,
    tool_name: &str,
    options: &[(&str, &str, &str)],
) -> Value {
    let mut part = json!({
        "type": "tool_approval",
        "partId": approval_id,
        "approvalId": approval_id,
        "toolCallId": format!("call-{approval_id}"),
        "toolName": tool_name,
        "summary": format!("Allow {tool_name} to continue?"),
        "risk": "provider_declared",
        "status": "requires_action",
    });
    if !options.is_empty() {
        part["summary"] = json!(format!("Choose an option for {tool_name}"));
        part["risk"] = json!("external_agent_declared");
        part["options"] = options
            .iter()
            .map(|(id, name, kind)| json!({"optionId": id, "name": name, "kind": kind}))
            .collect();
    }
    part
}

/// The run's parts as the owner persists them: text first, then every other live part
/// by `partId`, with each `CHAT.APPROVAL.DECIDED` part folded over its request by
/// object extend (`fold_decided_part`).
fn persisted_run_parts(events: &[WireProjectedEvent], run_id: &str) -> Vec<WireStoredPart> {
    let mut parts: Vec<WireStoredPart> = Vec::new();
    let text = run_text(events);
    if !text.is_empty() {
        parts.push(WireStoredPart {
            part_id: run_text_part_id(run_id),
            part_type: "text".into(),
            payload: json!({ "text": text }),
        });
    }
    for event in events {
        let Some(part) = event
            .payload
            .get("part")
            .filter(|part| part.get("type") != Some(&json!("text")))
            .and_then(WireStoredPart::from_live_part)
        else {
            continue;
        };
        match parts.iter_mut().find(|known| known.part_id == part.part_id) {
            Some(known) => match (&mut known.payload, part.payload) {
                (Value::Object(asked), Value::Object(decided)) => asked.extend(decided),
                (asked, decided) => *asked = decided,
            },
            None => parts.push(part),
        }
    }
    parts
}

/// The current state of a decision request on a run, folded from its events.
fn decision_on_run(
    events: &[WireProjectedEvent],
    run_id: &str,
    request: &str,
) -> Option<WireStoredPart> {
    persisted_run_parts(events, run_id)
        .into_iter()
        .find(|part| {
            part.part_type == "tool_approval"
                && (part.part_id == request
                    || part.payload.get("approvalId").and_then(Value::as_str) == Some(request)
                    || part.payload.get("toolCallId").and_then(Value::as_str) == Some(request))
        })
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
    /// The model the owner recorded for the thread, as `provider/model`.
    #[serde(default)]
    pub selected_model: Option<String>,
    #[serde(default)]
    pub admitted_context_references: Vec<Value>,
    #[serde(default)]
    pub admitted_approvals: Vec<AdmittedDecisionRecord>,
    #[serde(default)]
    pub admitted_turn_options: Vec<AdmittedTurnOptionsRecord>,
}

/// Handle to a live loopback Theorem HTTP/SSE server.
pub struct LocalTheoremServer {
    addr: SocketAddr,
    inner: Arc<Mutex<ServerInner>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl LocalTheoremServer {
    /// Every sign-in request so far: path, client and scope or grant.
    pub fn oauth_requests(&self) -> Vec<(String, String, String)> {
        let inner = self.inner.lock().expect("server lock poisoned");
        inner.oauth_requests.clone()
    }

    /// End the present access token, as time would.
    pub fn expire_access_token(&self) {
        let mut inner = self.inner.lock().expect("server lock poisoned");
        inner.bearer_token = format!("expired-{}", uuid::Uuid::new_v4().simple());
    }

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
        let principal_str: String = principal_id.into();

        let inner = Arc::new(Mutex::new(ServerInner {
            tenant_id: tenant_id.into(),
            principal_id: principal_str,
            bearer_token: bearer_token.into(),
            csrf_token: format!("chatcsrf_{}", uuid::Uuid::new_v4().simple()),
            storage_path,
            provider_mode,
            faults: LocalServerFaults::default(),
            state: persisted,
            admitted_turn_options: Vec::new(),
            ephemeral_runs: BTreeMap::new(),
            ephemeral_idempotency_receipts: BTreeMap::new(),
            send_unhold: Arc::new(Notify::new()),
            device_code_polls: BTreeMap::new(),
            renewals: BTreeMap::new(),
            device_clients: BTreeMap::new(),
            oauth_requests: Vec::new(),
            events_changed: watch::Sender::new(0),
        }));

        let person_only = Arc::clone(&inner);
        let router = Router::new()
            .route("/oauth/device/code", post(handle_oauth_device_code))
            .route("/oauth/device/token", post(handle_oauth_device_token))
            .route("/oauth/token", post(handle_oauth_token))
            .route(
                "/.well-known/oauth-protected-resource",
                get(handle_protected_resource),
            )
            .route("/api/chat/v1/bootstrap", get(handle_bootstrap))
            .route("/api/chat/v1/models", get(handle_models))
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
            .route("/api/resources/v1/resolve", post(handle_resolve_resource));
        let router = attach_memory_routes(router, Arc::clone(&inner))
            .layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let inner = Arc::clone(&person_only);
                    async move {
                        let memory_change = request.method() != axum::http::Method::GET
                            && only_the_person(request.uri().path());
                        let (refuse, staging_gone) = {
                            let guard = inner.lock().expect("server lock poisoned");
                            (
                                guard.state.memory.needs_person,
                                guard.state.memory.staging_gone,
                            )
                        };
                        if staging_gone && request.uri().path().ends_with("/archive/restore") {
                            return problem(
                                StatusCode::NOT_FOUND,
                                "archive_staging_not_found",
                                "That preview is gone.",
                            );
                        }
                        if refuse && memory_change {
                            return problem(
                                StatusCode::FORBIDDEN,
                                "needs_person",
                                "Only you can do this, from your own app.",
                            );
                        }
                        next.run(request).await
                    }
                },
            ))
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

    /// Read or change the memory owner's state, for tests.
    pub fn memory<T>(&self, f: impl FnOnce(&mut LocalMemoryState) -> T) -> T {
        f(&mut self
            .inner
            .lock()
            .expect("server lock poisoned")
            .state
            .memory)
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
            selected_model: Some(LOCAL_DEFAULT_MODEL_REF.into()),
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
        let Some(st) = guard.state.threads.get_mut(thread_id) else {
            return;
        };
        st.live_run = Some(WireLiveRun {
            run_id: run_id.to_string(),
            cursor: 0,
        });
        guard.state.runs.insert(
            run_id.to_string(),
            StoredRun {
                run_id: run_id.to_string(),
                thread_id: thread_id.to_string(),
                status: "running".into(),
                terminal: false,
                events: Vec::new(),
                last_sequence: 0,
            },
        );
        guard.append_event(run_id, "run", "RUN.CREATED", json!({}), None);
        guard.flush();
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

    /// Configure the owner model directory served on `GET /api/chat/v1/models` (`P4-AT-20`).
    /// The owner has no account catalog; its only account is the bootstrap principal.
    pub fn set_model_catalog(&self, refs: Vec<String>, default_ref: Option<String>) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard.state.model_catalog = LocalModelCatalog { refs, default_ref };
        guard.flush();
    }

    /// Seed an active run on a thread that is waiting on an owner decision request
    /// (`P4-AT-01..05`). `options` are `(optionId, name, kind)`; with options the request is
    /// an ACP permission answered by `optionId`, without them a plain allow/reject approval.
    /// Like the owner, the request lives only in the run's events until the run persists.
    pub fn seed_pending_decision(
        &self,
        thread_id: &str,
        run_id: &str,
        approval_id: &str,
        tool_name: &str,
        options: &[(&str, &str, &str)],
    ) {
        self.seed_active_run(thread_id, run_id);
        self.emit_pending_decision(run_id, approval_id, tool_name, options);
    }

    /// Seed an active run waiting on a plain allow/reject tool approval (`P4-AT-01..05`).
    pub fn seed_pending_approval(
        &self,
        thread_id: &str,
        run_id: &str,
        approval_id: &str,
        tool_name: &str,
    ) {
        self.seed_pending_decision(thread_id, run_id, approval_id, tool_name, &[]);
    }

    /// Emit a decision request on a live run, as the owner's `CHAT.MESSAGE.PART`.
    pub fn emit_pending_decision(
        &self,
        run_id: &str,
        approval_id: &str,
        tool_name: &str,
        options: &[(&str, &str, &str)],
    ) {
        let part = pending_decision_part(approval_id, tool_name, options);
        let payload = json!({
            "part": part,
            "streamPart": {
                "type": "tool-approval-request",
                "approvalId": approval_id,
                "toolCallId": format!("call-{approval_id}"),
            },
        });
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard.append_event(run_id, "tool-call", "CHAT.MESSAGE.PART", payload, None);
        guard.flush();
    }

    /// Let a pending request's wait run out: the owner's `expired_part`
    /// (`status: incomplete`, `approved: null`, a `reason`).
    pub fn expire_pending_decision(&self, run_id: &str, approval_id: &str) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let Some(asked) = guard
            .state
            .runs
            .get(run_id)
            .and_then(|run| decision_on_run(&run.events, run_id, approval_id))
        else {
            return;
        };
        let mut part = asked.payload;
        part["type"] = json!("tool_approval");
        part["partId"] = json!(asked.part_id);
        part["status"] = json!("incomplete");
        part["approved"] = Value::Null;
        part["reason"] = json!("No answer within 10 minutes; the request expired.");
        guard.append_event(
            run_id,
            "tool-call",
            "CHAT.MESSAGE.PART",
            json!({ "part": part }),
            None,
        );
        guard.flush();
    }

    /// Append a sequenced owner event that renders nothing (for example `CHAT.GRAPH.RECEIPTED`).
    pub fn append_sequenced_event(&self, run_id: &str, source_event_type: &str, payload: Value) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard.append_event(run_id, "run", source_event_type, payload, None);
        guard.flush();
    }

    /// Append additional ordered chunks (and optional completion) to a live held run so
    /// tests can verify active-run recovery across disconnect/relaunch (`P4-AT-25`).
    /// Completion persists the run's parts as the owner does, then closes it.
    pub fn advance_held_run(&self, run_id: &str, chunks: &[&str], complete: bool) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let Some(mut text) = guard
            .state
            .runs
            .get(run_id)
            .map(|run| run_text(&run.events))
        else {
            return;
        };
        let part_id = run_text_part_id(run_id);
        for chunk in chunks {
            text.push_str(chunk);
            let payload = text_delta_payload(&part_id, &text, chunk);
            guard.append_event(run_id, "message", "CHAT.MESSAGE.PART", payload, None);
        }
        if complete {
            guard.close_run(run_id, None);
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
            selected_model: target_thread.and_then(|st| st.thread.selected_model.clone()),
            admitted_context_references: guard.state.admitted_context_references.clone(),
            admitted_approvals: guard.state.admitted_approvals.clone(),
            admitted_turn_options: guard.admitted_turn_options.clone(),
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

pub(crate) fn problem(status: StatusCode, code: &str, detail: &str) -> Response {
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

pub(crate) fn check_auth(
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
    };
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    if let Ok(hv) = HeaderValue::from_str(&guard.csrf_token) {
        resp.headers_mut().insert("x-csrf-token", hv);
    }
    resp.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    resp
}

/// `GET /api/chat/v1/models`, projected like the owner's `chat_model_catalog::project`.
async fn handle_models(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    maybe_sleep_delay(&state, false).await;
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if guard.faults.models_unavailable {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "chat_model_directory_unavailable",
            "The model directory could not be read.",
        );
    }
    let catalog = &guard.state.model_catalog;
    let models: Vec<Value> = catalog
        .refs
        .iter()
        .map(|model_ref| {
            let id = model_ref
                .split_once('/')
                .map_or(model_ref.as_str(), |(_, id)| id);
            json!({
                "ref": model_ref,
                "id": id,
                "name": id,
                "source": "catalog",
                "context_length": 200_000,
                "architecture": {"input_modalities": ["text"]},
                "supported_parameters": ["tools"],
                "top_provider": {"max_completion_tokens": null},
            })
        })
        .collect();
    let mut body = json!({
        "models": models,
        "openrouter": {"status": "not_configured", "error": null},
    });
    match &catalog.default_ref {
        Some(default_ref) => body["defaultRef"] = json!(default_ref),
        None => {
            body["defaultError"] = json!({
                "code": "chat_model_unconfigured",
                "message": "No default chat model is configured.",
            });
        }
    }
    Json(body).into_response()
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
        // The owner links only an active run; a finished run is in the messages.
        live_run: st.live_run.clone().filter(|live| {
            guard
                .state
                .runs
                .get(&live.run_id)
                .is_some_and(|run| !run.terminal)
        }),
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

    let turn = match OwnerTurn::parse(&body) {
        Ok(turn) => turn,
        Err((code, detail)) => return problem(StatusCode::UNPROCESSABLE_ENTITY, code, &detail),
    };

    let request_sig = serde_json::to_string(&body).unwrap_or_default();
    if let Some((prev_sig, cached_resp)) = guard.lookup_idempotency(&idem) {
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

    // The owner appends to the named branch; one the thread lacks is refused.
    let branch_known = guard.state.threads[&thread_id]
        .branches
        .iter()
        .any(|branch| branch.branch_id == turn.branch_id);
    if !branch_known {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Branch not found on this thread.",
        );
    }

    if turn.incognito {
        guard.state.memory.live_incognito.insert(thread_id.clone());
    }
    if !turn.incognito && guard.state.memory.live_incognito.contains(&thread_id) {
        return problem(
            StatusCode::CONFLICT,
            "incognito_session_active",
            "A private session is still open on this thread",
        );
    }
    if turn.incognito && turn.memory_fork_id.is_some() {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "incognito_fork_conflict",
            "Incognito and a memory fork do not combine",
        );
    }
    if turn.generative_models_disabled || guard.state.memory.settings.generative_models_disabled {
        return problem(
            StatusCode::CONFLICT,
            "generative_models_disabled",
            "Generative models are switched off",
        );
    }

    let OwnerTurn {
        branch_id,
        text,
        model,
        context_references,
        incognito,
        memory_fork_id,
        generative_models_disabled,
    } = turn;
    let user_msg_id = format!("msg-u-{}", uuid::Uuid::new_v4().simple());
    let run_id = format!("run-{}", uuid::Uuid::new_v4().simple());
    let user_message = WireChatMessage {
        message_id: user_msg_id,
        thread_id: thread_id.clone(),
        branch_id,
        role: "user".into(),
        run_id: Some(run_id.clone()),
        created_at_ms: 1,
        parts: vec![WireStoredPart {
            part_id: format!("part-{}", uuid::Uuid::new_v4().simple()),
            part_type: "text".into(),
            payload: json!({ "text": text }),
        }],
    };

    guard.admitted_turn_options.push(AdmittedTurnOptionsRecord {
        thread_id: thread_id.clone(),
        incognito,
        memory_fork_id: memory_fork_id.clone(),
        generative_models_disabled,
    });
    guard.state.provider_invocations += 1;
    guard.state.send_count += 1;
    if !incognito {
        guard
            .state
            .admitted_context_references
            .extend(context_references);
    }
    let st = guard
        .state
        .threads
        .get_mut(&thread_id)
        .expect("verified thread exists");
    if let Some(model) = model {
        st.thread.selected_model = Some(model);
    }
    if !incognito {
        st.messages.push(user_message.clone());
        st.thread.revision += 1;
    }
    let new_rev = st.thread.revision;
    if !incognito {
        st.live_run = Some(WireLiveRun {
            run_id: run_id.clone(),
            cursor: 0,
        });
    }
    let stored_run = StoredRun {
        run_id: run_id.clone(),
        thread_id: thread_id.clone(),
        status: "running".into(),
        terminal: false,
        events: Vec::new(),
        last_sequence: 0,
    };
    if incognito {
        guard.ephemeral_runs.insert(run_id.clone(), stored_run);
    } else {
        guard.state.runs.insert(run_id.clone(), stored_run);
    }

    emit_turn_events(
        &mut guard,
        &run_id,
        &idem,
        incognito,
        memory_fork_id.as_deref(),
        generative_models_disabled,
    );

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
    if incognito {
        guard
            .ephemeral_idempotency_receipts
            .insert(idem, (request_sig, val));
    } else {
        guard
            .state
            .idempotency_receipts
            .insert(idem, (request_sig, val));
    }
    let drop_response = if guard.faults.drop_send_response_after_admit {
        guard.faults.drop_send_response_after_admit = false;
        true
    } else {
        false
    };
    if !incognito {
        guard.flush();
    }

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

fn emit_context_manifest_event(
    guard: &mut ServerInner,
    run_id: &str,
    idem: &str,
    incognito: bool,
    memory_fork_id: Option<&str>,
    generative_models_disabled: bool,
) {
    let omitted: Vec<&str> = incognito
        .then_some("incognito_session")
        .into_iter()
        .collect();
    let pending: Vec<&str> = generative_models_disabled
        .then_some("generative_models_disabled")
        .into_iter()
        .collect();
    let manifest_part = json!({
        "type": "context_manifest",
        "partId": format!("cm-{run_id}"),
        "schema": "theorem.life_context_manifest.v1",
        "admittedRecordRefs": [],
        "omittedReasons": omitted,
        "memoryForkId": memory_fork_id,
        "incognito": incognito,
        "policyEpoch": guard.state.memory.policy_epoch,
        "pendingAnalyses": pending,
    });
    guard.append_event(
        run_id,
        "message",
        "CHAT.MESSAGE.PART",
        json!({ "part": manifest_part }),
        Some(idem),
    );
}

fn emit_turn_events(
    guard: &mut ServerInner,
    run_id: &str,
    idem: &str,
    incognito: bool,
    memory_fork_id: Option<&str>,
    generative_models_disabled: bool,
) {
    let (chunks, completes) = match guard.provider_mode.clone() {
        LocalProviderMode::FixedReply(reply) => (vec![reply], true),
        LocalProviderMode::ChunkedReply(chunks) => (chunks, true),
        LocalProviderMode::HeldActiveRun { partial_text } => (vec![partial_text], false),
    };
    guard.append_event(run_id, "run", "RUN.CREATED", json!({}), Some(idem));
    if incognito || memory_fork_id.is_some() {
        emit_context_manifest_event(
            guard,
            run_id,
            idem,
            incognito,
            memory_fork_id,
            generative_models_disabled,
        );
    }
    let part_id = run_text_part_id(run_id);
    let mut streamed = String::new();
    for chunk in &chunks {
        streamed.push_str(chunk);
        let payload = text_delta_payload(&part_id, &streamed, chunk);
        guard.append_event(run_id, "message", "CHAT.MESSAGE.PART", payload, Some(idem));
    }
    finish_turn_events(guard, run_id, idem, incognito, completes);
}

fn finish_turn_events(
    guard: &mut ServerInner,
    run_id: &str,
    idem: &str,
    incognito: bool,
    completes: bool,
) {
    if !completes {
        return;
    }
    if incognito {
        let closed = json!({ "stopReason": "end_turn" });
        guard.append_event(run_id, "run", "RUN.CLOSED", closed, Some(idem));
        if let Some(run) = guard.run_mut(run_id) {
            run.terminal = true;
            run.status = "closed".into();
        }
    } else {
        guard.close_run(run_id, Some(idem));
    }
}

/// A send turn the owner would admit (`split_turn_request` plus the options it reads here).
struct OwnerTurn {
    branch_id: String,
    text: String,
    /// `provider/model` from the owner's `ChatResolvedModel`.
    model: Option<String>,
    context_references: Vec<Value>,
    incognito: bool,
    memory_fork_id: Option<String>,
    generative_models_disabled: bool,
}

fn validate_turn_keys(fields: &Map<String, Value>) -> Result<(), (&'static str, String)> {
    let invalid = |detail: String| ("invalid_chat_request", detail);
    if let Some(key) = fields
        .keys()
        .find(|key| !OWNER_TURN_KEYS.contains(&key.as_str()))
    {
        return Err(invalid(format!("unknown field `{key}`")));
    }
    if let Some(surface) = fields.get("clientSurface") {
        let known = |key: &String| matches!(key.as_str(), "revision" | "capabilities");
        if surface
            .as_object()
            .is_none_or(|surface| !surface.keys().all(known))
        {
            return Err(invalid(
                "clientSurface takes only revision and capabilities".into(),
            ));
        }
    }
    Ok(())
}

fn parse_turn_model(fields: &Map<String, Value>) -> Result<Option<String>, (&'static str, String)> {
    let Some(model) = fields.get("model") else {
        return Ok(None);
    };
    let part = |key: &str| model.get(key).and_then(Value::as_str);
    let (Some(provider), Some(name)) = (part("provider"), part("model")) else {
        return Err((
            "invalid_chat_request",
            "model must be {provider, model}".into(),
        ));
    };
    Ok(Some(format!("{provider}/{name}")))
}

impl OwnerTurn {
    fn parse(body: &Value) -> Result<Self, (&'static str, String)> {
        let invalid = |detail: String| ("invalid_chat_request", detail);
        let fields = body
            .as_object()
            .ok_or_else(|| invalid("the turn must be a JSON object".into()))?;
        validate_turn_keys(fields)?;
        let model = parse_turn_model(fields)?;
        let context_references = fields
            .get("contextReferences")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for reference in &context_references {
            validate_file_reference(reference)?;
        }
        let branch_id = fields
            .get("branchId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
            .ok_or_else(|| invalid("branchId is required".into()))?
            .to_string();
        Ok(Self {
            branch_id,
            text: fields
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            model,
            context_references,
            incognito: fields
                .get("incognito")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            memory_fork_id: fields
                .get("memoryForkId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            generative_models_disabled: fields
                .get("generativeModelsDisabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

/// The owner's admission of a client file reference (`conversation_work/inputs.rs`):
/// it cannot read the file, so the excerpt is required, with a workspace and a path.
fn validate_file_reference(reference: &Value) -> Result<(), (&'static str, String)> {
    let resource = reference.pointer("/location/resource");
    if resource.and_then(|resource| resource.get("kind")) != Some(&json!("file")) {
        return Err((
            "context_resource_unsupported",
            "the local server admits only file references".into(),
        ));
    }
    let present = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    if !present(reference.get("excerpt")) {
        return Err((
            "context_resource_unsupported",
            "a file reference needs its text as the excerpt".into(),
        ));
    }
    let field = |key: &str| resource.and_then(|resource| resource.get(key));
    if !present(field("workspaceId")) || !present(field("path")) {
        return Err((
            "context_reference_invalid",
            "a file reference needs a workspaceId and a path".into(),
        ));
    }
    Ok(())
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
    let Some(run) = guard.run(&run_id) else {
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
    let (after, faulty, changes) = {
        let guard = state.lock().expect("server lock poisoned");
        if let Err(resp) = check_auth(&headers, &guard, false) {
            return resp;
        }
        let Some(run) = guard.run(&run_id) else {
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
        // A delivery-order fault replays a fixed snapshot and then disconnects (`PTD-AT-07`).
        let faulty = guard.faults.stream_delivery_order.as_ref().map(|order| {
            let mut faulty: Vec<_> = order
                .iter()
                .filter_map(|&idx| run.events.get(idx).cloned())
                .collect();
            if let Some(drop_after) = guard.faults.stream_drop_after {
                faulty.truncate(drop_after);
            }
            faulty
        });
        // Subscribe before the first read so no append between the two is missed.
        (after, faulty, guard.events_changed.subscribe())
    };

    let events: futures::stream::BoxStream<'static, WireProjectedEvent> = match faulty {
        Some(faulty) => stream::iter(faulty).boxed(),
        None => live_run_events(state, run_id, after, changes).boxed(),
    };
    let event_stream = events.map(|ev| {
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
        Ok::<Event, Infallible>(
            Event::default()
                .event("run.event")
                .id(ev.seq.to_string())
                .data(data),
        )
    });
    Sse::new(event_stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// The owner's live tail: every event after `after`, then each new one as it is
/// appended, ending once the run is terminal and drained.
fn live_run_events(
    state: Arc<Mutex<ServerInner>>,
    run_id: String,
    after: u64,
    changes: watch::Receiver<u64>,
) -> impl futures::Stream<Item = WireProjectedEvent> {
    let pending = VecDeque::new();
    stream::unfold(
        (state, run_id, after, changes, pending),
        |(state, run_id, mut cursor, mut changes, mut pending)| async move {
            loop {
                if let Some(event) = pending.pop_front() {
                    return Some((event, (state, run_id, cursor, changes, pending)));
                }
                let terminal = {
                    let guard = state.lock().expect("server lock poisoned");
                    let run = guard.run(&run_id)?;
                    pending.extend(run.events.iter().filter(|e| e.seq > cursor).cloned());
                    run.terminal
                };
                if let Some(last) = pending.back() {
                    cursor = last.seq;
                    continue;
                }
                if terminal || changes.changed().await.is_err() {
                    return None;
                }
            }
        },
    )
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
    let is_ephemeral = guard.ephemeral_runs.contains_key(&run_id);
    let Some(run) = guard.run_mut(&run_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "chat_resource_not_found",
            "Run not found.",
        );
    };
    if !run.terminal {
        run.status = "cancelled".into();
        run.terminal = true;
        let cancel = json!({ "stop": "cooperative" });
        let seq = guard
            .append_event(&run_id, "run", "RUN.CANCELLED", cancel, None)
            .expect("verified run exists");
        let cancel_ev = guard
            .run(&run_id)
            .expect("verified run exists")
            .events
            .iter()
            .find(|event| event.seq == seq)
            .cloned()
            .expect("the cancel event was just appended");
        if !is_ephemeral {
            guard.flush();
        }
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

/// The owner's `RunCommandRequest` (`theorem_agent_stream.rs`): unknown fields are refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerRunCommand {
    command: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default, alias = "approvalId")]
    approval_id: Option<String>,
    #[serde(default, alias = "callId", alias = "toolCallId")]
    tool_call_id: Option<String>,
    #[serde(default)]
    decision: Option<String>,
    #[serde(default, alias = "optionId")]
    option_id: Option<String>,
    // Read by the owner's other arms; declared so the same bodies parse here.
    #[serde(default, rename = "request_ref", alias = "requestRef")]
    _request_ref: Option<String>,
    #[serde(default, rename = "receipt")]
    _receipt: Option<Value>,
    #[serde(default, rename = "text")]
    _text: Option<String>,
}

/// A decision as the owner records it; equality includes the reason (`ApprovalDecision`).
#[derive(Debug, Clone, PartialEq)]
struct OwnerDecision {
    approved: bool,
    reason: Option<String>,
    selected_option_id: Option<String>,
}

/// Why a command cannot be admitted, mapped to the owner's status codes.
enum CommandRefusal {
    NotFound,
    Invalid(&'static str),
    Conflict(&'static str),
}

impl CommandRefusal {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => problem(
                StatusCode::NOT_FOUND,
                "chat_resource_not_found",
                "Run or request not found.",
            ),
            Self::Invalid(code) => problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                code,
                "Chat command is invalid",
            ),
            Self::Conflict(code) => problem(
                StatusCode::CONFLICT,
                code,
                "Chat command conflicts with durable run state",
            ),
        }
    }
}

/// What an admitted approval command does: record a first decision, or report the
/// identical one already on file.
enum ApprovalOutcome {
    Decided {
        payload: Value,
        record_kind: &'static str,
        value: String,
    },
    AlreadyDecided(Value),
}

/// The owner's `approval` / `permission-response` arm over a request's folded state.
fn decide_owner_approval(
    asked: &WireStoredPart,
    command: OwnerRunCommand,
) -> Result<ApprovalOutcome, CommandRefusal> {
    let request = &asked.payload;
    let text = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_string);
    let approval_id = text("approvalId").unwrap_or_else(|| asked.part_id.clone());
    let offered: Vec<&Value> = request
        .get("options")
        .and_then(Value::as_array)
        .map(|options| options.iter().collect())
        .unwrap_or_default();
    let trimmed = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let selected_option_id = if offered.is_empty() {
        None
    } else {
        let option_id = trimmed(command.option_id)
            .ok_or(CommandRefusal::Invalid("approval_option_id_required"))?;
        if !offered.iter().any(|option| {
            option.get("optionId").and_then(Value::as_str) == Some(option_id.as_str())
        }) {
            return Err(CommandRefusal::Invalid("approval_option_id_not_offered"));
        }
        Some(option_id)
    };
    let approved = match &selected_option_id {
        Some(option_id) => offered
            .iter()
            .find(|option| option.get("optionId").and_then(Value::as_str) == Some(option_id))
            .and_then(|option| option.get("kind").and_then(Value::as_str))
            .is_some_and(|kind| matches!(kind, "allow_once" | "allow_always")),
        None => match command.decision.as_deref().map(str::trim) {
            Some("allow" | "approved" | "approve") => true,
            Some("reject" | "rejected" | "deny") => false,
            _ => return Err(CommandRefusal::Invalid("approval_decision_invalid")),
        },
    };
    let decision = OwnerDecision {
        approved,
        reason: command.reason,
        selected_option_id,
    };
    match request.get("status").and_then(Value::as_str) {
        Some("incomplete") => return Err(CommandRefusal::Conflict("approval_expired")),
        Some("complete") => {
            let recorded = OwnerDecision {
                approved: request
                    .get("approved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                reason: text("reason"),
                selected_option_id: text("selectedOptionId"),
            };
            if recorded != decision {
                return Err(CommandRefusal::Conflict("approval_already_decided"));
            }
            return Ok(ApprovalOutcome::AlreadyDecided(json!({
                "approvalId": approval_id,
                "status": "already_decided",
                "approved": recorded.approved,
                "selectedOptionId": recorded.selected_option_id,
            })));
        }
        _ => {}
    }
    let tool_call_id = text("toolCallId").unwrap_or_default();
    let tool_name = text("toolName").unwrap_or_default();
    let OwnerDecision {
        approved,
        reason,
        selected_option_id,
    } = decision;
    let (record_kind, value) = match &selected_option_id {
        Some(option_id) => ("option", option_id.clone()),
        None => (
            "decision",
            if approved { "allow" } else { "reject" }.to_string(),
        ),
    };
    let payload = json!({
        "approvalId": approval_id,
        "toolCallId": tool_call_id,
        "decision": if approved { "allow" } else { "reject" },
        "part": {
            "type": "tool_approval",
            "partId": approval_id,
            "approvalId": approval_id,
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "summary": format!("Allow {tool_name} to continue?"),
            "risk": "provider_declared",
            "status": "complete",
            "approved": approved,
            "selectedOptionId": selected_option_id,
            "reason": reason,
        },
        "streamPart": {
            "type": "tool-approval-response",
            "approvalId": approval_id,
            "approved": approved,
            "selectedOptionId": selected_option_id,
            "reason": reason,
        },
    });
    Ok(ApprovalOutcome::Decided {
        payload,
        record_kind,
        value,
    })
}

/// Commands the owner implements that this server does not model.
const UNMODELLED_OWNER_COMMANDS: &[&str] = &[
    "message",
    "cancel",
    "workspace-receipt",
    "client-operation-receipt",
];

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
    let command: OwnerRunCommand = match serde_json::from_value(body.clone()) {
        Ok(command) => command,
        Err(error) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_chat_command",
                &error.to_string(),
            );
        }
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

    let Some(run) = guard.state.runs.get(&run_id) else {
        return CommandRefusal::NotFound.into_response();
    };
    match command.command.as_str() {
        "approval" | "permission-response" => {}
        known if UNMODELLED_OWNER_COMMANDS.contains(&known) => {
            return problem(
                StatusCode::NOT_IMPLEMENTED,
                "local_command_unmodelled",
                "The owner implements this command; the local server does not model it.",
            );
        }
        _ => return CommandRefusal::Invalid("chat_command_unknown").into_response(),
    }
    let request = [&command.approval_id, &command.tool_call_id]
        .into_iter()
        .flatten()
        .map(|id| id.trim())
        .find(|id| !id.is_empty())
        .and_then(|id| decision_on_run(&run.events, &run_id, id));
    let Some(asked) = request else {
        return CommandRefusal::NotFound.into_response();
    };
    let response = match decide_owner_approval(&asked, command) {
        Err(refusal) => return refusal.into_response(),
        Ok(ApprovalOutcome::AlreadyDecided(body)) => body,
        Ok(ApprovalOutcome::Decided {
            payload,
            record_kind,
            value,
        }) => {
            let request_id = payload["approvalId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let seq = guard
                .append_event(
                    &run_id,
                    "tool-call",
                    "CHAT.APPROVAL.DECIDED",
                    payload,
                    Some(&idem),
                )
                .expect("verified run exists");
            guard.state.admitted_approvals.push(AdmittedDecisionRecord {
                run_id: run_id.clone(),
                request_id,
                kind: record_kind.into(),
                value,
                idempotency_key: idem.clone(),
                seq,
            });
            let event = guard.state.runs[&run_id]
                .events
                .iter()
                .find(|event| event.seq == seq)
                .cloned()
                .expect("the decision event was just appended");
            serde_json::to_value(&event).unwrap_or(Value::Null)
        }
    };

    guard
        .state
        .idempotency_receipts
        .insert(idem, (request_sig, response.clone()));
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

    Json(response).into_response()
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

/// The routes an owner keeps for the person's own client.
fn only_the_person(path: &str) -> bool {
    [
        "/api/memory/v1/sources",
        "/api/memory/v1/settings",
        "/api/memory/v1/forks/",
        "/api/memory/v1/archive",
        "/api/memory/v1/incognito/",
    ]
    .iter()
    .any(|kept| path.starts_with(kept))
        && !path.ends_with("/preview")
}

async fn handle_oauth_device_code(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Json(body): Json<Value>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    let word = |key: &str| body[key].as_str().unwrap_or_default().to_string();
    let (client, scope) = (word("client_id"), word("scope"));
    guard
        .oauth_requests
        .push(("device/code".into(), client.clone(), scope));
    if guard.faults.desktop_client_unknown && client == "theorem-desktop" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_request",
                "error_description": "requested scope is not supported",
            })),
        )
            .into_response();
    }
    let device_code = format!("dev-{}", uuid::Uuid::new_v4().simple());
    guard.device_code_polls.insert(device_code.clone(), 0);
    guard.device_clients.insert(device_code.clone(), client);
    Json(DeviceCodeChallenge {
        device_code,
        user_code: "PLAT-2026".to_string(),
        verification_uri: "https://theorem.local/device".to_string(),
        verification_uri_complete: Some(
            "https://theorem.local/device?user_code=PLAT-2026".to_string(),
        ),
        expires_in: 60,
        interval: 0,
        client_id: String::new(),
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
        LocalDeviceAuthMode::ApproveAfterPolls(_) => {
            let client = guard.device_clients.get(&body.device_code).cloned();
            let access = guard.bearer_token.clone();
            Json(token_response(
                &mut guard,
                access,
                client.unwrap_or_default(),
            ))
            .into_response()
        }
    }
}

/// An access token with a renewal token that works once.
fn token_response(inner: &mut ServerInner, access: String, client: String) -> Value {
    let refresh = format!("refresh-{}", uuid::Uuid::new_v4().simple());
    inner.renewals.insert(refresh.clone(), client);
    json!({
        "access_token": access,
        "refresh_token": refresh,
        "expires_in": inner.faults.access_lifetime_secs.unwrap_or(86_400),
        "tenant": inner.tenant_id,
        "principal_id": inner.principal_id,
    })
}

async fn handle_protected_resource(headers: HeaderMap) -> Response {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    Json(json!({ "resource": format!("http://{host}/mcp") })).into_response()
}

#[derive(Deserialize)]
struct RefreshForm {
    grant_type: String,
    client_id: String,
    refresh_token: String,
    resource: String,
}

async fn handle_oauth_token(
    State(state): State<Arc<Mutex<ServerInner>>>,
    axum::Form(form): axum::Form<RefreshForm>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    guard.oauth_requests.push((
        "token".into(),
        form.client_id.clone(),
        form.grant_type.clone(),
    ));
    let refuse = |status: u16, error: &str| {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        (status, Json(json!({ "error": error }))).into_response()
    };
    if let Some((status, error)) = guard.faults.renewal_fault.clone() {
        return refuse(status, &error);
    }
    if !form.resource.ends_with("/mcp") {
        return refuse(400, "invalid_target");
    }
    if guard.renewals.get(&form.refresh_token) != Some(&form.client_id) {
        return refuse(400, "invalid_grant");
    }
    guard.renewals.remove(&form.refresh_token);
    // The token it replaces stops working.
    guard.bearer_token = format!("access-{}", uuid::Uuid::new_v4().simple());
    let access = guard.bearer_token.clone();
    Json(token_response(&mut guard, access, form.client_id)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_client::{TheoremChatClient, TheoremChatConfig};
    use platinum_core::connections::TurnAdmission;
    use platinum_core::drafts::{ExecutionPermissionMode, ReasoningEffort};
    use platinum_core::ids::{
        AccountId, EnvironmentId, IdempotencyKey, ModelId, ProjectId, ScopedThreadKey,
        SequenceCursor, ThreadId,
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

        let admission = TurnAdmission {
            thread_key: ScopedThreadKey::new(
                EnvironmentId::new("local"),
                ThreadId::new(created.record.thread_id.clone()),
            ),
            idempotency_key: "k-send-1".into(),
            branch_id: created.record.selected_branch_id.clone(),
            prompt_text: "one request".into(),
            expected_revision: created.record.revision,
            account_id: AccountId::new("personal"),
            model_id: ModelId::new(LOCAL_DEFAULT_MODEL_REF),
            effort: ReasoningEffort::Medium,
            permission_mode: ExecutionPermissionMode::Supervised,
            context_receipts: Vec::new(),
            upload_ids: Vec::new(),
            incognito: false,
            memory_fork_id: None,
            generative_models_disabled: false,
        };

        // Inject reordered + duplicated + early-dropped delivery on first stream pass.
        // Events: RUN.CREATED, four text deltas, CHAT.MESSAGE.PERSISTED, RUN.CLOSED.
        server.update_faults(|f| {
            f.stream_delivery_order = Some(vec![3, 0, 1, 1, 4, 2]);
            f.stream_drop_after = Some(4);
        });

        let turn = client.send_turn(&admission).await.expect("send turn");

        let run_id = platinum_core::ids::RunId::new(turn.run.run_id.clone());
        let mut projector = StreamProjector::for_run(run_id.clone(), 1);
        let mut rx = client
            .stream_run_events(&run_id, 0)
            .await
            .expect("stream faulty pass");
        while let Some(ev) = rx.recv().await {
            projector.ingest(1, ev);
        }
        // Only sequences 1-2 could apply contiguously before disconnect (seq 4 buffered).
        assert_eq!(projector.applied_cursor(), SequenceCursor(2));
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

#[cfg(test)]
mod renewal_tests {
    use super::*;
    use crate::auth::{AuthError, MemoryCredentialStore, Renewal, TheoremAuthClient};
    use platinum_core::ids::EnvironmentId;

    async fn signed_in_with_store() -> (
        LocalTheoremServer,
        TheoremAuthClient,
        EnvironmentId,
        String,
        Arc<MemoryCredentialStore>,
    ) {
        let server = LocalTheoremServer::start(
            "t",
            "p",
            "first-access",
            None,
            LocalProviderMode::FixedReply("ok".into()),
        )
        .await
        .expect("server");
        let store = Arc::new(MemoryCredentialStore::new());
        let auth = TheoremAuthClient::new(store.clone());
        let env = EnvironmentId::new("hosted");
        let base = server.base_url();
        let challenge = auth.start_device_flow(&base).await.expect("code");
        let session = auth
            .poll_device_token(
                env.clone(),
                &base,
                "attempt".into(),
                &challenge,
                &Default::default(),
            )
            .await
            .expect("signed in");
        (server, auth, env, session.access_token, store)
    }

    async fn signed_in() -> (LocalTheoremServer, TheoremAuthClient, EnvironmentId, String) {
        let (server, auth, env, access, _) = signed_in_with_store().await;
        (server, auth, env, access)
    }

    fn renewals(server: &LocalTheoremServer) -> usize {
        let asked = server.oauth_requests();
        asked.iter().filter(|(path, ..)| path == "token").count()
    }

    #[tokio::test]
    async fn two_callers_with_one_stale_token_spend_the_renewal_token_once() {
        let (server, auth, env, stale) = signed_in().await;
        let base = server.base_url();

        let (first, second) = tokio::join!(
            auth.renew(&base, &env, &stale),
            auth.renew(&base, &env, &stale)
        );

        let first = first.expect("renewed");
        assert_eq!(second.expect("renewed"), first);
        assert_ne!(first, stale);
        assert_eq!(renewals(&server), 1);
        // The new pair is what was saved, so the next renewal works too.
        auth.renew(&base, &env, &first)
            .await
            .expect("renewed again");
    }

    #[tokio::test]
    async fn only_a_refusal_marks_the_sign_in_as_over() {
        let (server, auth, env, stale) = signed_in().await;
        let base = server.base_url();
        let kept = |auth: &TheoremAuthClient| -> Renewal {
            auth.renewal(&env).expect("read").expect("kept")
        };

        for fault in [(500, "server_error"), (503, "invalid_grant")] {
            server.update_faults(|f| f.renewal_fault = Some((fault.0, fault.1.into())));
            let err = auth.renew(&base, &env, &stale).await.expect_err("failed");
            assert!(matches!(err, AuthError::Unreachable { .. }), "{err}");
            assert!(!kept(&auth).refused);
        }

        server.update_faults(|f| f.renewal_fault = Some((401, "invalid_client".into())));
        let err = auth.renew(&base, &env, &stale).await.expect_err("refused");
        assert!(matches!(err, AuthError::RenewalRefused), "{err}");
        assert!(kept(&auth).refused);
        let asked = renewals(&server);
        auth.renew(&base, &env, &stale).await.expect_err("refused");
        assert_eq!(renewals(&server), asked, "not asked again");
        assert!(!format!("{:?}", kept(&auth)).contains(&stale));
    }

    /// The Keychain as a second copy of the app left it: this one read the
    /// sign-in just before the other renewed it.
    struct ReadBeforeTheOtherCopy {
        now: Arc<MemoryCredentialStore>,
        earlier: Mutex<Option<String>>,
    }

    impl crate::auth::CredentialStore for ReadBeforeTheOtherCopy {
        fn save_token(&self, key: &str, token: &str) -> Result<(), AuthError> {
            self.now.save_token(key, token)
        }
        fn load_token(&self, key: &str) -> Result<Option<String>, AuthError> {
            if key.ends_with("::renewal")
                && let Some(earlier) = self.earlier.lock().expect("lock").take()
            {
                return Ok(Some(earlier));
            }
            self.now.load_token(key)
        }
        fn delete_token(&self, key: &str) -> Result<(), AuthError> {
            self.now.delete_token(key)
        }
    }

    #[tokio::test]
    async fn a_refusal_after_another_copy_renewed_keeps_its_sign_in() {
        use crate::auth::CredentialStore as _;
        let (server, auth, env, stale, store) = signed_in_with_store().await;
        let base = server.base_url();
        let earlier = store.load_token("hosted::renewal").expect("read");
        let theirs = auth
            .renew(&base, &env, &stale)
            .await
            .expect("the other copy");

        let second = TheoremAuthClient::new(Arc::new(ReadBeforeTheOtherCopy {
            now: store,
            earlier: Mutex::new(earlier),
        }));
        let ours = second.renew(&base, &env, &stale).await.expect("theirs");

        assert_eq!(ours, theirs);
        assert!(!auth.renewal(&env).expect("read").expect("kept").refused);
    }

    #[tokio::test]
    async fn a_renewal_token_goes_only_to_the_server_that_issued_it() {
        let (_server, auth, env, stale) = signed_in().await;
        let (other, ..) = signed_in().await;
        let before = renewals(&other);

        let err = auth
            .renew(&other.base_url(), &env, &stale)
            .await
            .expect_err("not sent");

        assert!(matches!(err, AuthError::RenewalRefused), "{err}");
        assert_eq!(renewals(&other), before);
        assert!(!auth.renewal(&env).expect("read").expect("kept").refused);
    }
}
