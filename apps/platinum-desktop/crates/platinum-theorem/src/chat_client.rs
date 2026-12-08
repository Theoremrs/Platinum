//! Production Theorem HTTP/SSE client implementing `theorem-chat/1` (`/api/chat/v1/*`
//! and `/v1/theorem/agent/stream/*`) from Theorem `origin/main`
//! (`1d73303309706b675049e7a0e33cd1b21a38c50c`).
//!
//! Uses combined message+run admission (`POST /api/chat/v1/threads/:id/messages`
//! without `parts`), `X-CSRF-Token`, `Idempotency-Key`, `If-Match`, expected
//! tenant/principal fences, and `after_seq` / `Last-Event-ID` SSE streaming.
//! Never uses MCP as a private data plane or the retired `theoremweb-agent-runtime`
//! (`PTD-007`, `PTD-AT-02`).

use futures::StreamExt as _;
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, IntentScope, MessageId, ModelId, PartId, PrincipalId,
    ProjectId, RequestId, Revision, RunId, SequenceCursor, TenantId, ThreadId,
};
use platinum_core::stream::{
    MessagePart, MessageRole, RequestDeliveryState, RunPhase, StreamChunkEvent, StreamEventKind,
    ThreadMessage, ThreadRecord, UnknownRichPart,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Contract schema identifier checked at the Theorem chat boundary.
pub const THEOREM_CHAT_SCHEMA: &str = "theorem-chat/1";

/// Classification reported in transport audits (`PTD-AT-02`).
pub const TRANSPORT_CLASSIFICATION: &str = "current-typed-theorem";

/// Configuration for connecting to a Theorem server (`PTD-007`, `PTD-014`).
#[derive(Clone)]
pub struct TheoremChatConfig {
    pub environment_id: EnvironmentId,
    pub base_url: String,
    bearer_token: String,
    pub expected_tenant: Option<TenantId>,
    pub expected_principal: Option<PrincipalId>,
}

impl fmt::Debug for TheoremChatConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TheoremChatConfig")
            .field("environment_id", &self.environment_id)
            .field("base_url", &self.base_url)
            .field("bearer_token", &"<redacted>")
            .field("expected_tenant", &self.expected_tenant)
            .field("expected_principal", &self.expected_principal)
            .finish()
    }
}

impl TheoremChatConfig {
    /// Construct a new config, trimming any trailing slash on `base_url`.
    pub fn new(
        environment_id: EnvironmentId,
        base_url: impl Into<String>,
        bearer_token: impl Into<String>,
    ) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            environment_id,
            base_url,
            bearer_token: bearer_token.into(),
            expected_tenant: None,
            expected_principal: None,
        }
    }

    /// Pin expected tenant and principal headers (`X-Theorem-Expected-Tenant` / `-Principal`).
    #[must_use]
    pub fn with_expected_identity(mut self, tenant: TenantId, principal: PrincipalId) -> Self {
        self.expected_tenant = Some(tenant);
        self.expected_principal = Some(principal);
        self
    }

    /// Borrow the bearer token strictly for wire header construction.
    pub(crate) fn bearer_token(&self) -> &str {
        &self.bearer_token
    }
}

/// Audit log of actual HTTP request paths made by [`TheoremChatClient`] (`PTD-AT-02`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransportAuditSnapshot {
    pub classification: String,
    pub source_paths: Vec<String>,
    pub mcp_chat_calls: u64,
    pub retired_runtime_calls: u64,
}

/// Structured RFC 7807 problem envelope returned by Theorem chat routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremProblem {
    #[serde(default)]
    pub title: String,
    pub status: u16,
    pub code: String,
    #[serde(default)]
    pub correlation_id: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub receipt_id: Option<String>,
    #[serde(default)]
    pub current_revision: Option<u64>,
    #[serde(default)]
    pub field: Option<String>,
}

/// Errors produced by the production Theorem chat client.
#[derive(Debug, thiserror::Error)]
pub enum TheoremChatError {
    #[error("unauthorized or revoked environment credentials ({code}): {detail}")]
    Unauthorized { code: String, detail: String },
    #[error("revision conflict (current revision {current_revision:?}): {detail}")]
    RevisionConflict {
        current_revision: Option<u64>,
        detail: String,
    },
    #[error("idempotency conflict: {detail}")]
    IdempotencyConflict { detail: String },
    #[error("message committed (receipt {receipt_id:?}) before run start failed: {detail}")]
    RunStartPending {
        receipt_id: Option<String>,
        current_revision: Option<u64>,
        detail: String,
    },
    #[error("theorem server returned HTTP {status} ({code}): {detail}")]
    Problem {
        status: u16,
        code: String,
        detail: String,
    },
    #[error("HTTP transport failed: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("invalid response JSON: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("client must call bootstrap before mutating (missing CSRF token)")]
    MissingCsrfToken,
    #[error("expected thread ID in captured IntentScope")]
    MissingThreadScope,
}

/// Canonical stored part wire format (`ChatStoredPart` in Theorem `origin/main`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireStoredPart {
    pub part_id: String,
    #[serde(rename = "type")]
    pub part_type: String,
    pub payload: Value,
}

impl WireStoredPart {
    /// Convert a wire `ChatStoredPart` into a lossless [`MessagePart`].
    pub fn into_domain_part(self) -> MessagePart {
        match self.part_type.as_str() {
            "text" => MessagePart::Text {
                part_id: PartId::new(self.part_id),
                text: self
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            "reasoning" => MessagePart::Reasoning {
                part_id: PartId::new(self.part_id),
                summary: self
                    .payload
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("Reasoning")
                    .to_string(),
                text: self
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            "tool_call" | "tool_result" => MessagePart::ToolActivity {
                part_id: PartId::new(self.part_id),
                tool_name: self
                    .payload
                    .get("name")
                    .or_else(|| self.payload.get("toolName"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string(),
                status: self
                    .payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("complete")
                    .to_string(),
                detail: self
                    .payload
                    .get("detail")
                    .or_else(|| self.payload.get("summary"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            "question" | "user_question" => {
                let answered = self
                    .payload
                    .get("answered")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let delivery = if let Some(ref ans) = answered {
                    RequestDeliveryState::Acknowledged {
                        outcome: ans.clone(),
                        receipt_seq: self.payload.get("receiptSeq").and_then(Value::as_u64),
                    }
                } else {
                    RequestDeliveryState::Pending
                };
                MessagePart::Question {
                    part_id: PartId::new(self.part_id),
                    request_id: RequestId::new(
                        self.payload
                            .get("requestId")
                            .and_then(Value::as_str)
                            .unwrap_or("question"),
                    ),
                    run_id: self
                        .payload
                        .get("runId")
                        .and_then(Value::as_str)
                        .map(RunId::new),
                    prompt: self
                        .payload
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("Input requested")
                        .to_string(),
                    options: self
                        .payload
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    answered,
                    delivery,
                }
            }
            "tool_approval" => {
                let status = self
                    .payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("requires_action")
                    .to_string();
                let delivery = if matches!(status.as_str(), "approved" | "denied" | "allowed") {
                    RequestDeliveryState::Acknowledged {
                        outcome: status.clone(),
                        receipt_seq: self.payload.get("receiptSeq").and_then(Value::as_u64),
                    }
                } else {
                    RequestDeliveryState::Pending
                };
                MessagePart::Approval {
                    part_id: PartId::new(self.part_id),
                    request_id: RequestId::new(
                        self.payload
                            .get("approvalId")
                            .and_then(Value::as_str)
                            .unwrap_or("approval"),
                    ),
                    run_id: self
                        .payload
                        .get("runId")
                        .and_then(Value::as_str)
                        .map(RunId::new),
                    action_summary: self
                        .payload
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("Tool approval requested")
                        .to_string(),
                    status,
                    delivery,
                }
            }
            "error" => MessagePart::ErrorNotice {
                part_id: PartId::new(self.part_id),
                code: self
                    .payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("error")
                    .to_string(),
                message: self
                    .payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown error")
                    .to_string(),
                recoverable: self
                    .payload
                    .get("recoverable")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            },
            _ => {
                // Unknown rich part: preserve schema_version, resource_ref, payload, and extra fields verbatim.
                if let Some(obj) = self.payload.as_object()
                    && obj.contains_key("schema_version")
                    && obj.contains_key("payload")
                {
                    let mut extra = Map::new();
                    for (k, v) in obj {
                        if !matches!(
                            k.as_str(),
                            "kind" | "schema_version" | "resource_ref" | "payload"
                        ) {
                            extra.insert(k.clone(), v.clone());
                        }
                    }
                    MessagePart::Unknown(UnknownRichPart {
                        kind: obj
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or(&self.part_type)
                            .to_string(),
                        schema_version: obj
                            .get("schema_version")
                            .and_then(Value::as_u64)
                            .unwrap_or(1),
                        resource_ref: obj
                            .get("resource_ref")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        payload: obj.get("payload").cloned().unwrap_or(Value::Null),
                        extra,
                    })
                } else {
                    MessagePart::Unknown(UnknownRichPart {
                        kind: self.part_type,
                        schema_version: 1,
                        resource_ref: self
                            .payload
                            .get("resource_ref")
                            .or_else(|| self.payload.get("resourceRef"))
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        payload: self.payload,
                        extra: Map::new(),
                    })
                }
            }
        }
    }

    /// Encode a domain [`MessagePart`] into wire `ChatStoredPart` without discarding unknown data.
    pub fn from_domain_part(part: &MessagePart) -> Self {
        match part {
            MessagePart::Text { part_id, text } => Self {
                part_id: part_id.to_string(),
                part_type: "text".into(),
                payload: serde_json::json!({ "text": text }),
            },
            MessagePart::Reasoning {
                part_id,
                summary,
                text,
            } => Self {
                part_id: part_id.to_string(),
                part_type: "reasoning".into(),
                payload: serde_json::json!({ "summary": summary, "text": text }),
            },
            MessagePart::Unknown(unknown) => {
                let mut map = unknown.extra.clone();
                map.insert("kind".into(), Value::String(unknown.kind.clone()));
                map.insert("schema_version".into(), Value::from(unknown.schema_version));
                if let Some(r) = &unknown.resource_ref {
                    map.insert("resource_ref".into(), Value::String(r.clone()));
                }
                map.insert("payload".into(), unknown.payload.clone());
                Self {
                    part_id: format!("part-{}", uuid::Uuid::new_v4()),
                    part_type: unknown.kind.clone(),
                    payload: Value::Object(map),
                }
            }
            other => Self {
                part_id: format!("part-{}", uuid::Uuid::new_v4()),
                part_type: "structured".into(),
                payload: serde_json::to_value(other).unwrap_or(Value::Null),
            },
        }
    }
}

/// Wire project record from `/api/chat/v1/projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChatProject {
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub revision: u64,
}

/// Wire page envelope (`ChatPage<T>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChatPage<T> {
    pub items: Vec<T>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// Wire bootstrap response from `GET /api/chat/v1/bootstrap`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireBootstrapResponse {
    pub schema: String,
    pub tenant_id: String,
    pub principal_id: String,
    pub csrf_token: String,
    pub projects: WireChatPage<WireChatProject>,
    #[serde(default)]
    pub upload_limits: Value,
    /// Authoritative model catalog projected by the owning Theorem environment (`P4-04`, `F10`).
    #[serde(default)]
    pub available_models: Vec<String>,
    /// Authoritative account catalog projected by the owning Theorem environment (`P4-04`, `F10`).
    #[serde(default)]
    pub available_accounts: Vec<String>,
}

/// Wire thread summary (`ChatThread`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChatThread {
    pub thread_id: String,
    pub project_id: String,
    pub title: String,
    pub selected_branch_id: String,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub lifecycle: String,
    #[serde(default)]
    pub selected_account_id: Option<String>,
    #[serde(default)]
    pub selected_model: Option<String>,
}

/// Wire branch summary (`ChatBranch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChatBranch {
    pub branch_id: String,
    pub thread_id: String,
    #[serde(default)]
    pub parent_branch_id: Option<String>,
}

/// Wire message (`ChatMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChatMessage {
    pub message_id: String,
    pub thread_id: String,
    pub branch_id: String,
    pub role: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub created_at_ms: i64,
    pub parts: Vec<WireStoredPart>,
}

impl WireChatMessage {
    /// Convert to domain [`ThreadMessage`].
    pub fn into_domain(self) -> ThreadMessage {
        let role = match self.role.as_str() {
            "user" => MessageRole::User,
            "system" => MessageRole::System,
            _ => MessageRole::Assistant,
        };
        ThreadMessage::new(
            MessageId::new(self.message_id),
            role,
            self.run_id.map(RunId::new),
            None,
            self.created_at_ms,
            self.parts
                .into_iter()
                .map(WireStoredPart::into_domain_part)
                .collect(),
        )
    }
}

/// Live run descriptor in `ThreadView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireLiveRun {
    pub run_id: String,
    pub cursor: u64,
    #[serde(default)]
    pub status: Option<String>,
}

/// Wire `ThreadView` from `GET /api/chat/v1/threads/:thread_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireThreadView {
    pub thread: WireChatThread,
    pub project: WireChatProject,
    pub branches: Vec<WireChatBranch>,
    pub selected_branch: WireChatBranch,
    pub messages: Vec<WireChatMessage>,
    #[serde(default)]
    pub live_run: Option<WireLiveRun>,
    /// Last accepted agent figure expression (`theorem_chat.rs` `figure_expression_for`, ADDENDUM-2 F3).
    #[serde(default)]
    pub figure_expression: Option<Value>,
}

impl WireThreadView {
    /// Project into a domain [`ThreadRecord`] scoped to `environment_id`.
    pub fn into_domain_thread(self, environment_id: EnvironmentId) -> ThreadRecord {
        let mut record = ThreadRecord::new(
            environment_id,
            ProjectId::new(self.thread.project_id),
            ThreadId::new(self.thread.thread_id),
            self.thread.title,
        );
        record.revision = Revision(self.thread.revision);
        record.archived = self.thread.lifecycle == "archived";
        record.selected_account_id = self.thread.selected_account_id.map(AccountId::new);
        record.selected_model_id = self.thread.selected_model.map(ModelId::new);
        record.messages = self
            .messages
            .into_iter()
            .map(WireChatMessage::into_domain)
            .collect();
        if let Some(live) = self.live_run {
            record.active_run_id = Some(RunId::new(live.run_id));
            record.applied_cursor = SequenceCursor(live.cursor);
            record.run_phase = match live.status.as_deref() {
                Some("closed" | "completed") => RunPhase::Completed,
                Some("failed") => RunPhase::Failed,
                Some("cancelled") => RunPhase::Cancelled,
                Some(_) => RunPhase::ProviderActive,
                None => RunPhase::ProviderActive,
            };
        }
        record
    }
}

/// Mutation receipt returned by Theorem mutations (`ChatMutationReceipt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireMutationReceipt {
    pub receipt_id: String,
    #[serde(default, alias = "idempotencyKeyHash")]
    pub idempotency_key: String,
    #[serde(default)]
    pub reused: bool,
}

/// Mutation response envelope (`ChatMutation<T>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChatMutation<T> {
    pub record: T,
    pub receipt: WireMutationReceipt,
}

/// Run start response returned inside `TurnResponse` (`StartRunResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireStartRunResponse {
    pub schema: String,
    pub run_id: String,
    pub cursor: u64,
    pub stream_url: String,
    pub command_url: String,
    pub request_id: String,
    #[serde(default)]
    pub reused: bool,
}

/// Combined message + run send response (`TurnResponse`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireTurnResponse {
    pub record: WireChatMessage,
    pub receipt: WireMutationReceipt,
    pub run: WireStartRunResponse,
    pub thread_revision: u64,
}

/// Wire SSE event payload (`ProjectedEvent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireProjectedEvent {
    pub schema: String,
    pub run_id: String,
    pub seq: u64,
    pub kind: String,
    pub source_event_type: String,
    pub payload: Value,
    #[serde(default)]
    pub state_hash_after: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

impl WireProjectedEvent {
    /// Translate a Theorem `ProjectedEvent` into a domain [`StreamChunkEvent`].
    pub fn into_stream_chunk(self) -> Option<StreamChunkEvent> {
        let run_id = RunId::new(self.run_id);
        let kind = match self.source_event_type.as_str() {
            "CHAT.MESSAGE.PART" => {
                let part_type = self
                    .payload
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("text");
                match part_type {
                    "text" => StreamEventKind::AssistantDelta {
                        text: self
                            .payload
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    },
                    "reasoning" => StreamEventKind::ReasoningDelta {
                        text: self
                            .payload
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    },
                    "tool_call" | "tool_result" => StreamEventKind::ToolStatus {
                        tool_name: self
                            .payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_string(),
                        status: self
                            .payload
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("running")
                            .to_string(),
                        detail: self
                            .payload
                            .get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    },
                    _ => StreamEventKind::PhaseChanged {
                        phase: RunPhase::ProviderActive,
                    },
                }
            }
            "RUN.CREATED" => StreamEventKind::PhaseChanged {
                phase: RunPhase::Accepted,
            },
            "RUN.CLOSED" | "CHAT.MESSAGE.PERSISTED" => StreamEventKind::Completed,
            "RUN.FAILED" => StreamEventKind::Failed {
                message: self
                    .payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("run failed")
                    .to_string(),
            },
            "RUN.CANCELLED" => StreamEventKind::Cancelled,
            _ => return None,
        };
        Some(StreamChunkEvent {
            sequence: self.seq,
            run_id,
            kind,
        })
    }
}

/// Pull-based run snapshot from `GET /api/chat/v1/runs/:run_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireRunSnapshot {
    pub schema: String,
    pub run_id: String,
    pub thread_id: String,
    pub status: String,
    pub terminal: bool,
    pub events: Vec<WireProjectedEvent>,
    pub next_after_seq: u64,
    pub has_more: bool,
}

/// Production HTTP/SSE client for Theorem's `theorem-chat/1` contract.
#[derive(Clone)]
pub struct TheoremChatClient {
    http: reqwest::Client,
    config: TheoremChatConfig,
    csrf_token: Arc<Mutex<Option<String>>>,
    audit: Arc<Mutex<TransportAuditSnapshot>>,
}

impl TheoremChatClient {
    /// Create a new production Theorem chat client.
    pub fn new(config: TheoremChatConfig) -> Result<Self, TheoremChatError> {
        Self::with_timeout(config, None)
    }

    /// Create a new Theorem chat client with an optional per-request timeout (`P4-AT-02`).
    pub fn with_timeout(
        config: TheoremChatConfig,
        request_timeout: Option<std::time::Duration>,
    ) -> Result<Self, TheoremChatError> {
        let mut builder = reqwest::Client::builder();
        if let Some(timeout) = request_timeout {
            builder = builder.timeout(timeout);
        }
        let http = builder.build().map_err(TheoremChatError::Transport)?;
        Ok(Self {
            http,
            config,
            csrf_token: Arc::new(Mutex::new(None)),
            audit: Arc::new(Mutex::new(TransportAuditSnapshot {
                classification: TRANSPORT_CLASSIFICATION.to_string(),
                source_paths: Vec::new(),
                mcp_chat_calls: 0,
                retired_runtime_calls: 0,
            })),
        })
    }

    /// Borrow the client configuration (credentials redacted in Debug).
    pub fn config(&self) -> &TheoremChatConfig {
        &self.config
    }

    /// Snapshot the transport audit log for verification (`PTD-AT-02`).
    pub fn audit_snapshot(&self) -> TransportAuditSnapshot {
        self.audit.lock().expect("audit lock poisoned").clone()
    }

    fn record_path(&self, path: &str) {
        let mut guard = self.audit.lock().expect("audit lock poisoned");
        if !guard.source_paths.iter().any(|p| p == path) {
            guard.source_paths.push(path.to_string());
        }
    }

    fn common_headers(
        &self,
        idempotency_key: Option<&IdempotencyKey>,
        if_match: Option<Revision>,
        require_csrf: bool,
    ) -> Result<HeaderMap, TheoremChatError> {
        let mut headers = HeaderMap::new();
        if !self.config.bearer_token().is_empty() {
            let val = format!("Bearer {}", self.config.bearer_token());
            if let Ok(hv) = HeaderValue::from_str(&val) {
                headers.insert(AUTHORIZATION, hv);
            }
        }
        if let (Some(tenant), Some(principal)) = (
            &self.config.expected_tenant,
            &self.config.expected_principal,
        ) {
            if let Ok(t) = HeaderValue::from_str(tenant.as_str()) {
                headers.insert("X-Theorem-Expected-Tenant", t);
            }
            if let Ok(p) = HeaderValue::from_str(principal.as_str()) {
                headers.insert("X-Theorem-Expected-Principal", p);
            }
        }
        if require_csrf {
            let csrf = self
                .csrf_token
                .lock()
                .expect("csrf lock poisoned")
                .clone()
                .ok_or(TheoremChatError::MissingCsrfToken)?;
            if let Ok(hv) = HeaderValue::from_str(&csrf) {
                headers.insert("X-CSRF-Token", hv);
            }
        }
        if let Some(key) = idempotency_key
            && let Ok(hv) = HeaderValue::from_str(key.as_str())
        {
            headers.insert("Idempotency-Key", hv);
        }
        if let Some(rev) = if_match
            && let Ok(hv) = HeaderValue::from_str(&format!("\"{}\"", rev.0))
        {
            headers.insert("If-Match", hv);
        }
        headers.insert(
            "X-Request-Id",
            HeaderValue::from_str(&format!("chatreq_{}", uuid::Uuid::new_v4()))
                .expect("valid request id header"),
        );
        Ok(headers)
    }

    async fn decode_or_problem<T: for<'de> Deserialize<'de>>(
        resp: reqwest::Response,
    ) -> Result<T, TheoremChatError> {
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if status.is_success() {
            return Ok(serde_json::from_slice(&bytes)?);
        }
        if let Ok(problem) = serde_json::from_slice::<TheoremProblem>(&bytes) {
            let detail = problem.detail.unwrap_or(problem.title);
            if status.as_u16() == 401 || status.as_u16() == 403 {
                return Err(TheoremChatError::Unauthorized {
                    code: problem.code,
                    detail,
                });
            }
            if problem.code == "chat_revision_conflict" {
                return Err(TheoremChatError::RevisionConflict {
                    current_revision: problem.current_revision,
                    detail,
                });
            }
            if problem.code == "chat_idempotency_conflict" {
                return Err(TheoremChatError::IdempotencyConflict { detail });
            }
            if problem.code == "chat_run_start_pending" {
                return Err(TheoremChatError::RunStartPending {
                    receipt_id: problem.receipt_id,
                    current_revision: problem.current_revision,
                    detail,
                });
            }
            return Err(TheoremChatError::Problem {
                status: status.as_u16(),
                code: problem.code,
                detail,
            });
        }
        let fallback = String::from_utf8_lossy(&bytes).into_owned();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(TheoremChatError::Unauthorized {
                code: "unauthorized".into(),
                detail: fallback,
            });
        }
        Err(TheoremChatError::Problem {
            status: status.as_u16(),
            code: "http_error".into(),
            detail: fallback,
        })
    }

    /// Call `GET /api/chat/v1/bootstrap` to establish tenant/principal and CSRF token.
    pub async fn bootstrap(&self) -> Result<WireBootstrapResponse, TheoremChatError> {
        let path = "/api/chat/v1/bootstrap";
        self.record_path(path);
        let headers = self.common_headers(None, None, false)?;
        let resp = self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .send()
            .await?;
        let data: WireBootstrapResponse = Self::decode_or_problem(resp).await?;
        *self.csrf_token.lock().expect("csrf lock poisoned") = Some(data.csrf_token.clone());
        Ok(data)
    }

    /// Create a project via `POST /api/chat/v1/projects`.
    pub async fn create_project(
        &self,
        title: &str,
        idempotency_key: &IdempotencyKey,
    ) -> Result<WireChatMutation<WireChatProject>, TheoremChatError> {
        let path = "/api/chat/v1/projects";
        self.record_path(path);
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&serde_json::json!({ "title": title }))
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// List threads in a project via `GET /api/chat/v1/projects/:project_id/threads`.
    pub async fn list_threads(
        &self,
        project_id: &ProjectId,
        search: Option<&str>,
    ) -> Result<WireChatPage<WireChatThread>, TheoremChatError> {
        let path = format!("/api/chat/v1/projects/{project_id}/threads");
        self.record_path("/api/chat/v1/projects/:project_id/threads");
        let headers = self.common_headers(None, None, false)?;
        let mut req = self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(headers);
        if let Some(q) = search {
            req = req.query(&[("search", q)]);
        }
        let resp = req.send().await?;
        Self::decode_or_problem(resp).await
    }

    /// Create a thread in a project via `POST /api/chat/v1/projects/:project_id/threads`.
    pub async fn create_thread(
        &self,
        project_id: &ProjectId,
        title: &str,
        idempotency_key: &IdempotencyKey,
    ) -> Result<WireChatMutation<WireChatThread>, TheoremChatError> {
        let path = format!("/api/chat/v1/projects/{project_id}/threads");
        self.record_path("/api/chat/v1/projects/:project_id/threads");
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&serde_json::json!({ "title": title }))
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Read full thread view via `GET /api/chat/v1/threads/:thread_id`.
    pub async fn get_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<WireThreadView, TheoremChatError> {
        let path = format!("/api/chat/v1/threads/{thread_id}");
        self.record_path("/api/chat/v1/threads/:thread_id");
        let headers = self.common_headers(None, None, false)?;
        let resp = self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Explicitly delete a thread via `DELETE /api/chat/v1/threads/:thread_id`.
    pub async fn delete_thread(
        &self,
        thread_id: &ThreadId,
        expected_revision: Revision,
        idempotency_key: &IdempotencyKey,
    ) -> Result<WireChatMutation<WireChatThread>, TheoremChatError> {
        let path = format!("/api/chat/v1/threads/{thread_id}");
        self.record_path("/api/chat/v1/threads/:thread_id");
        let headers = self.common_headers(Some(idempotency_key), Some(expected_revision), true)?;
        let resp = self
            .http
            .delete(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Combined message + run send admission (`POST /api/chat/v1/threads/:thread_id/messages`
    /// without `"parts"`), preserving captured `IntentScope` (`PTD-006`, `PTD-007`).
    pub async fn send_turn(
        &self,
        scope: &IntentScope,
        branch_id: &str,
        text: &str,
        upload_ids: &[String],
    ) -> Result<WireTurnResponse, TheoremChatError> {
        self.send_turn_with_options(scope, branch_id, text, upload_ids, None, &[])
            .await
    }

    /// Combined message + run send admission carrying explicit execution permission mode
    /// and admitted file context receipts (`P3-05 #10`, `P3-08 #6`, `P3-AT-12`, `P3-AT-18`).
    pub async fn send_turn_with_options(
        &self,
        scope: &IntentScope,
        branch_id: &str,
        text: &str,
        upload_ids: &[String],
        permission_mode: Option<platinum_core::drafts::ExecutionPermissionMode>,
        context_receipts: &[platinum_core::file_context::AdmittedContextReceipt],
    ) -> Result<WireTurnResponse, TheoremChatError> {
        let thread_id = scope
            .thread_id
            .as_ref()
            .ok_or(TheoremChatError::MissingThreadScope)?;
        let path = format!("/api/chat/v1/threads/{thread_id}/messages");
        self.record_path("/api/chat/v1/threads/:thread_id/messages");
        let headers =
            self.common_headers(Some(&scope.idempotency_key), scope.expected_revision, true)?;
        let mut body = Map::new();
        body.insert("branchId".into(), Value::String(branch_id.to_string()));
        body.insert("text".into(), Value::String(text.to_string()));
        if !upload_ids.is_empty() {
            body.insert(
                "uploadIds".into(),
                Value::Array(upload_ids.iter().cloned().map(Value::String).collect()),
            );
        }
        if let Some(model) = &scope.model_id {
            body.insert("model".into(), Value::String(model.to_string()));
        }
        let mut surface = Map::new();
        surface.insert("kind".into(), Value::String("platinum-desktop".into()));
        if let Some(account) = &scope.account_id {
            surface.insert("accountId".into(), Value::String(account.as_str().into()));
        }
        if let Some(driver) = &scope.provider_driver {
            surface.insert(
                "providerDriver".into(),
                Value::String(driver.as_str().into()),
            );
        }
        if let Some(mode) = permission_mode {
            surface.insert(
                "permissionMode".into(),
                serde_json::to_value(mode).unwrap_or(Value::String("supervised".into())),
            );
        }
        if !context_receipts.is_empty() {
            surface.insert(
                "admittedContextReceipts".into(),
                serde_json::to_value(context_receipts).unwrap_or(Value::Array(Vec::new())),
            );
        }
        body.insert("clientSurface".into(), Value::Object(surface));
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&Value::Object(body))
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Pull-based run snapshot via `GET /api/chat/v1/runs/:run_id?after_seq=<u64>`.
    pub async fn get_run_snapshot(
        &self,
        run_id: &RunId,
        after_seq: u64,
        limit: usize,
    ) -> Result<WireRunSnapshot, TheoremChatError> {
        let path = format!("/api/chat/v1/runs/{run_id}");
        self.record_path("/api/chat/v1/runs/:run_id");
        let headers = self.common_headers(None, None, false)?;
        let resp = self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .query(&[
                ("after_seq", after_seq.to_string()),
                ("limit", limit.clamp(1, 200).to_string()),
            ])
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Stream live run events over SSE (`GET /api/chat/v1/runs/:run_id/events?after_seq=<u64>`).
    pub async fn stream_run_events(
        &self,
        run_id: &RunId,
        after_seq: u64,
    ) -> Result<mpsc::Receiver<StreamChunkEvent>, TheoremChatError> {
        let path = format!("/api/chat/v1/runs/{run_id}/events");
        self.record_path("/api/chat/v1/runs/:run_id/events");
        let mut headers = self.common_headers(None, None, false)?;
        if after_seq > 0
            && let Ok(hv) = HeaderValue::from_str(&after_seq.to_string())
        {
            headers.insert("Last-Event-ID", hv);
        }
        let resp = self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .query(&[("after_seq", after_seq.to_string())])
            .send()
            .await?;
        if !resp.status().is_success() {
            let _: Value = Self::decode_or_problem(resp).await?;
            unreachable!("non-success always returns Err");
        }

        let (tx, rx) = mpsc::channel(256);
        let mut stream = resp.bytes_stream();
        tokio::spawn(async move {
            let mut buffer = String::new();
            while let Some(item) = stream.next().await {
                let Ok(bytes) = item else {
                    break;
                };
                buffer.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(idx) = buffer.find("\n\n") {
                    let frame = buffer[..idx].to_string();
                    buffer.drain(..idx + 2);
                    if let Some(chunk) = parse_sse_frame(&frame)
                        && tx.send(chunk).await.is_err()
                    {
                        return;
                    }
                }
            }
            if !buffer.trim().is_empty()
                && let Some(chunk) = parse_sse_frame(&buffer)
            {
                let _ = tx.send(chunk).await;
            }
        });
        Ok(rx)
    }

    /// Cooperative cancellation via `POST /api/chat/v1/runs/:run_id/cancel`.
    pub async fn cancel_run(
        &self,
        run_id: &RunId,
        reason: Option<&str>,
        idempotency_key: &IdempotencyKey,
    ) -> Result<Value, TheoremChatError> {
        let path = format!("/api/chat/v1/runs/{run_id}/cancel");
        self.record_path("/api/chat/v1/runs/:run_id/cancel");
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let mut body = Map::new();
        if let Some(r) = reason {
            body.insert("reason".into(), Value::String(r.to_string()));
        }
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&Value::Object(body))
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Answer a live tool approval via `POST /v1/theorem/agent/stream/:run_id/commands`.
    pub async fn decide_approval(
        &self,
        run_id: &RunId,
        approval_id: &str,
        decision: &str,
        option_id: Option<&str>,
        idempotency_key: &IdempotencyKey,
    ) -> Result<Value, TheoremChatError> {
        let path = format!("/v1/theorem/agent/stream/{run_id}/commands");
        self.record_path("/v1/theorem/agent/stream/:run_id/commands");
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let mut body = serde_json::json!({
            "command": "approval",
            "approvalId": approval_id,
            "decision": decision,
        });
        if let Some(opt) = option_id {
            body["optionId"] = Value::String(opt.to_string());
        }
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Answer an interactive question request via `POST /v1/theorem/agent/stream/:run_id/commands` (`P4-01`, `F07`).
    pub async fn answer_question(
        &self,
        run_id: &RunId,
        request_id: &str,
        answer: &str,
        idempotency_key: &IdempotencyKey,
    ) -> Result<WireProjectedEvent, TheoremChatError> {
        let path = format!("/v1/theorem/agent/stream/{run_id}/commands");
        self.record_path("/v1/theorem/agent/stream/:run_id/commands");
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let body = serde_json::json!({
            "command": "question",
            "requestId": request_id,
            "answer": answer,
        });
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }
}

fn parse_sse_frame(frame: &str) -> Option<StreamChunkEvent> {
    let mut data_lines = Vec::new();
    for line in frame.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(rest) = trimmed.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    let joined = data_lines.join("\n");
    let projected: WireProjectedEvent = serde_json::from_str(&joined).ok()?;
    projected.into_stream_chunk()
}
