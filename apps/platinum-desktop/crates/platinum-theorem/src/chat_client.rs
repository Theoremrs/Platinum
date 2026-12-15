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
use platinum_core::connections::TurnAdmission;
use platinum_core::file_context::AdmittedContextReceipt;
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, MessageId, ModelId, PartId, PrincipalId, ProjectId,
    RequestId, Revision, RunId, TenantId, ThreadId,
};
use platinum_core::stream::{
    DecisionOption, MessagePart, MessageRole, RequestDeliveryState, RunPhase, StreamChunkEvent,
    StreamEventKind, ThreadMessage, ThreadRecord, UnknownRichPart,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Contract schema identifier checked at the Theorem chat boundary.
pub const THEOREM_CHAT_SCHEMA: &str = "theorem-chat/1";

/// Wire schema of the native tool door's envelope (`NATIVE_INVOKE_SCHEMA` in Theorem's
/// `api::native_invoke`). Theorem names a new string when a field changes meaning, so an
/// envelope under any other schema is refused rather than read as this one.
pub const NATIVE_INVOKE_SCHEMA: &str = "theorem.native.invoke/v1";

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
    #[error(
        "theorem server answered under native envelope schema {found:?}; this client reads {NATIVE_INVOKE_SCHEMA}"
    )]
    UnsupportedNativeSchema { found: String },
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
    /// Split a live owner part (`payload.part` on `CHAT.MESSAGE.PART` and
    /// `CHAT.APPROVAL.DECIDED`) into the stored shape: the owner stores exactly the
    /// live part with `type` and `partId` lifted out, so both decode through one path.
    #[must_use]
    pub fn from_live_part(part: &Value) -> Option<Self> {
        let fields = part.as_object()?;
        let part_type = fields.get("type")?.as_str()?.to_string();
        let part_id = fields.get("partId")?.as_str()?.to_string();
        let payload = fields
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "type" | "partId"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Some(Self {
            part_id,
            part_type,
            payload: Value::Object(payload),
        })
    }

    /// Decode an owner `tool_approval` part.
    ///
    /// The owner has one decision primitive: a part that offers `options` (an ACP
    /// permission request) is answered by `optionId` and is a [`MessagePart::Question`];
    /// one without options is answered allow/reject and is a [`MessagePart::Approval`].
    /// Readback states are `requires_action`, `complete` with `approved`, and
    /// `incomplete` (expired) with a `reason`.
    fn into_decision_part(self) -> MessagePart {
        let field = |key: &str| self.payload.get(key).and_then(Value::as_str);
        let options: Vec<DecisionOption> = self
            .payload
            .get("options")
            .and_then(Value::as_array)
            .map(|offered| offered.iter().filter_map(decision_option).collect())
            .unwrap_or_default();
        let status = field("status").unwrap_or("requires_action");
        let selected_name = field("selectedOptionId").map(|id| {
            options
                .iter()
                .find(|option| option.option_id == id)
                .map_or(id, |option| option.name.as_str())
                .to_string()
        });
        let delivery = match status {
            "complete" => RequestDeliveryState::Acknowledged {
                outcome: selected_name.clone().unwrap_or_else(|| {
                    match self.payload.get("approved").and_then(Value::as_bool) {
                        Some(true) => "approved".into(),
                        Some(false) => "denied".into(),
                        None => "decided".into(),
                    }
                }),
                receipt_seq: None,
            },
            "incomplete" => RequestDeliveryState::Expired {
                reason: field("reason")
                    .unwrap_or("The request expired before it was answered.")
                    .to_string(),
            },
            _ => RequestDeliveryState::Pending,
        };
        let request_id = RequestId::new(
            field("approvalId")
                .or_else(|| field("toolCallId"))
                .unwrap_or(&self.part_id),
        );
        let run_id = field("runId").map(RunId::new);
        let summary = field("summary")
            .unwrap_or("Tool approval requested")
            .to_string();
        let status = status.to_string();
        let part_id = PartId::new(self.part_id);
        if options.is_empty() {
            return MessagePart::Approval {
                part_id,
                request_id,
                run_id,
                action_summary: summary,
                status,
                delivery,
            };
        }
        let answered = matches!(delivery, RequestDeliveryState::Acknowledged { .. })
            .then_some(selected_name)
            .flatten();
        MessagePart::Question {
            part_id,
            request_id,
            run_id,
            prompt: summary,
            options,
            answered,
            delivery,
        }
    }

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
            "tool_approval" => self.into_decision_part(),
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

/// One owner ACP option `{optionId, kind, name}`; an option without an id cannot be answered.
fn decision_option(offered: &Value) -> Option<DecisionOption> {
    let option_id = offered.get("optionId")?.as_str()?.to_string();
    let name = offered
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&option_id)
        .to_string();
    Some(DecisionOption {
        option_id,
        name,
        kind: offered
            .get("kind")
            .and_then(Value::as_str)
            .map(ToString::to_string),
    })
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
}

/// Owner model catalog from `GET /api/chat/v1/models` (`chat_model_catalog.rs`).
///
/// Rows are snake_case; the top-level `defaultRef` / `defaultError` are camelCase.
/// The owner names each model by `ref` (`provider/model`) and has no account catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireModelCatalog {
    pub models: Vec<WireCatalogModel>,
    #[serde(default)]
    pub default_ref: Option<String>,
    #[serde(default)]
    pub default_error: Option<WireCatalogNotice>,
}

impl WireModelCatalog {
    /// Model ids in owner order, each the owner's `ref`.
    #[must_use]
    pub fn model_ids(&self) -> Vec<ModelId> {
        self.models
            .iter()
            .map(|model| ModelId::new(model.model_ref.clone()))
            .collect()
    }
}

/// One catalog row; fields Platinum does not read are ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireCatalogModel {
    #[serde(rename = "ref")]
    pub model_ref: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub effort_levels: Vec<String>,
}

/// Why the owner has no default model (`chat_model_unconfigured`,
/// `chat_model_directory_unavailable`, `chat_model_unknown`, `chat_model_credential_missing`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCatalogNotice {
    pub code: String,
    #[serde(default)]
    pub message: String,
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

impl WireChatThread {
    /// Project a thread summary into a domain [`ThreadRecord`] with no messages yet.
    pub fn into_domain(self, environment_id: EnvironmentId) -> ThreadRecord {
        let mut record = ThreadRecord::new(
            environment_id,
            ProjectId::new(self.project_id),
            ThreadId::new(self.thread_id),
            self.title,
        );
        record.revision = Revision(self.revision);
        record.archived = self.lifecycle == "archived";
        record.selected_account_id = self.selected_account_id.map(AccountId::new);
        record.selected_model_id = self.selected_model.map(ModelId::new);
        record.selected_branch_id =
            Some(self.selected_branch_id).filter(|branch| !branch.trim().is_empty());
        record
    }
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

/// Live run descriptor in `ThreadView` (`ChatThreadSnapshot.liveRun`). The owner sends it
/// only while the run is active and carries no status: its presence is the status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireLiveRun {
    pub run_id: String,
    /// The owner's latest sequence on the run, not a position this client has applied.
    pub cursor: u64,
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
        let mut record = self.thread.into_domain(environment_id);
        record.messages = self
            .messages
            .into_iter()
            .map(WireChatMessage::into_domain)
            .collect();
        // The thread view holds persisted messages only; the live run's text and parts so
        // far exist only in its events, so nothing of it is applied yet (cursor stays 0)
        // and attaching replays the run from its start.
        if let Some(live) = self.live_run {
            record.active_run_id = Some(RunId::new(live.run_id));
            record.run_phase = RunPhase::ProviderActive;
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
    ///
    /// Every sequenced owner event yields a chunk, so the projector's cursor stays
    /// contiguous; an event with nothing to render is [`StreamEventKind::Sequenced`].
    #[must_use]
    pub fn into_stream_chunk(self) -> StreamChunkEvent {
        let kind = match self.source_event_type.as_str() {
            "CHAT.MESSAGE.PART" => live_part_kind(&self.payload, self.idempotency_key),
            "CHAT.APPROVAL.DECIDED" => decided_part_kind(&self.payload, self.seq),
            "CHAT.MESSAGE.INBOUND" => {
                let message_id = self
                    .payload
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let text = self
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if message_id.is_empty() {
                    StreamEventKind::Sequenced
                } else {
                    StreamEventKind::SteeringAccepted {
                        message_id,
                        text,
                        idempotency_key: self.idempotency_key,
                    }
                }
            }
            "CHAT.MESSAGE.DELIVERED" => {
                let message_id = self
                    .payload
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if message_id.is_empty() {
                    StreamEventKind::Sequenced
                } else {
                    StreamEventKind::SteeringApplied { message_id }
                }
            }
            "CHAT.STEERING.EFFECT" => {
                let message_id = self
                    .payload
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let correlation_ref = self
                    .payload
                    .get("correlationRef")
                    .and_then(Value::as_str)
                    .unwrap_or("effect")
                    .to_string();
                let effect_summary = self
                    .payload
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("Steering effect recorded")
                    .to_string();
                if message_id.is_empty() {
                    StreamEventKind::Sequenced
                } else {
                    StreamEventKind::SteeringEffectVerified {
                        message_id,
                        correlation_ref,
                        effect_summary,
                    }
                }
            }
            "RUN.CREATED" => StreamEventKind::PhaseChanged {
                phase: RunPhase::Accepted,
            },
            "RUN.CLOSED" => StreamEventKind::Completed,
            "RUN.FAILED" => StreamEventKind::Failed {
                message: self
                    .payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("run failed")
                    .to_string(),
            },
            "RUN.CANCELLED" => StreamEventKind::Cancelled,
            _ => StreamEventKind::Sequenced,
        };
        StreamChunkEvent {
            sequence: self.seq,
            run_id: RunId::new(self.run_id),
            kind,
        }
    }
}

/// Project a live `CHAT.MESSAGE.PART` payload `{part, streamPart}`.
///
/// Text arrives as a cumulative `part.text` plus a `text-delta` stream part; only the
/// delta is appended. `text-start` / `text-end` carry nothing to render. Every other
/// part type replaces its rendered part by `partId`, exactly as it will be stored.
fn live_part_kind(payload: &Value, idempotency_key: Option<String>) -> StreamEventKind {
    let Some(part) = payload.get("part") else {
        return StreamEventKind::Sequenced;
    };
    if part.get("type").and_then(Value::as_str) == Some("user_input") {
        let input_id = part
            .get("inputId")
            .or_else(|| part.get("partId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if input_id.is_empty() {
            return StreamEventKind::Sequenced;
        }
        return match part.get("status").and_then(Value::as_str) {
            Some("queued") => StreamEventKind::SteeringAccepted {
                message_id: input_id,
                text: part
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                idempotency_key,
            },
            Some("delivered") => StreamEventKind::SteeringApplied {
                message_id: input_id,
            },
            Some("not_delivered") => StreamEventKind::SteeringUndelivered {
                message_id: input_id,
                reason: part
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            },
            _ => StreamEventKind::Sequenced,
        };
    }
    if part.get("type").and_then(Value::as_str) != Some("text") {
        return part_upsert(part).unwrap_or(StreamEventKind::Sequenced);
    }
    let stream_part = payload.get("streamPart");
    let delta = stream_part
        .filter(|stream| stream.get("type").and_then(Value::as_str) == Some("text-delta"))
        .and_then(|stream| stream.get("delta"))
        .and_then(Value::as_str);
    match delta {
        Some(text) => StreamEventKind::AssistantDelta {
            text: text.to_string(),
        },
        None => StreamEventKind::Sequenced,
    }
}

/// Project a `CHAT.APPROVAL.DECIDED` payload `{part, ...}`: the decided part replaces the
/// request, and the event that records a decision is that decision's receipt.
fn decided_part_kind(payload: &Value, seq: u64) -> StreamEventKind {
    match payload.get("part").and_then(part_upsert) {
        Some(StreamEventKind::PartUpserted { part_id, mut part }) => {
            part.record_receipt(seq);
            StreamEventKind::PartUpserted { part_id, part }
        }
        _ => StreamEventKind::Sequenced,
    }
}

fn part_upsert(part: &Value) -> Option<StreamEventKind> {
    let wire = WireStoredPart::from_live_part(part)?;
    Some(StreamEventKind::PartUpserted {
        part_id: PartId::new(wire.part_id.clone()),
        part: Box::new(wire.into_domain_part()),
    })
}

/// How the user answers an owner decision request through the `approval` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionChoice {
    Allow,
    Reject,
    /// One of the `optionId`s the request offered; required when it offered options.
    Option(String),
}

/// Body for `POST /v1/theorem/agent/stream/:run_id/commands` answering a decision.
///
/// The owner's `RunCommandRequest` refuses unknown fields, and requires `optionId`
/// exactly when the request offered options (`approval_option_id_required`).
#[must_use]
pub fn approval_command_body(approval_id: &str, choice: &DecisionChoice) -> Value {
    let mut body = serde_json::json!({ "command": "approval", "approvalId": approval_id });
    match choice {
        DecisionChoice::Allow => body["decision"] = Value::String("allow".into()),
        DecisionChoice::Reject => body["decision"] = Value::String("reject".into()),
        DecisionChoice::Option(option_id) => body["optionId"] = Value::String(option_id.clone()),
    }
    body
}

/// What the owner recorded for a decision command.
#[derive(Debug, Clone, PartialEq)]
pub enum DecisionReceipt {
    /// A new decision: the projected `CHAT.APPROVAL.DECIDED` event at `seq`, carrying the
    /// completed part.
    Recorded {
        seq: u64,
        part: Option<Box<MessagePart>>,
    },
    /// The same decision was already recorded (a retry of an admitted command).
    AlreadyDecided {
        approved: bool,
        selected_option_id: Option<String>,
    },
}

impl DecisionReceipt {
    /// Parse the owner's success body for the `approval` command.
    pub fn from_owner_response(body: Value) -> Result<Self, serde_json::Error> {
        if body.get("status").and_then(Value::as_str) == Some("already_decided") {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Repeated {
                approved: bool,
                #[serde(default)]
                selected_option_id: Option<String>,
            }
            let repeated: Repeated = serde_json::from_value(body)?;
            return Ok(Self::AlreadyDecided {
                approved: repeated.approved,
                selected_option_id: repeated.selected_option_id,
            });
        }
        let event: WireProjectedEvent = serde_json::from_value(body)?;
        let part = event
            .payload
            .get("part")
            .and_then(WireStoredPart::from_live_part)
            .map(|wire| Box::new(wire.into_domain_part()));
        Ok(Self::Recorded {
            seq: event.seq,
            part,
        })
    }
}

/// Owner receipt returned for a mid-run steering `message` or `input` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMessageReceipt {
    pub run_id: String,
    pub message_id: String,
    pub seq: u64,
    pub text: String,
    /// The owner event's `idempotencyKey` (e.g. `"chat-command:<client_key>"` in Theorem).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

impl RunMessageReceipt {
    /// Parse the owner's projected `CHAT.MESSAGE.INBOUND` or `user_input` `CHAT.MESSAGE.PART` response body.
    pub fn from_owner_response(body: Value) -> Result<Self, serde_json::Error> {
        let event: WireProjectedEvent = serde_json::from_value(body)?;
        let part = event.payload.get("part");
        let message_id = event
            .payload
            .get("messageId")
            .and_then(Value::as_str)
            .or_else(|| {
                part.and_then(|p| p.get("inputId").or_else(|| p.get("partId")))
                    .and_then(Value::as_str)
            })
            .unwrap_or_default()
            .to_string();
        let text = event
            .payload
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| part.and_then(|p| p.get("text")).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        Ok(Self {
            run_id: event.run_id,
            message_id,
            seq: event.seq,
            text,
            idempotency_key: event.idempotency_key,
        })
    }
}

/// Split a catalog `ref` into the owner's `ChatResolvedModel` `{provider, model}`.
///
/// The provider is everything before the first `/`; the model keeps any later slashes
/// (`openrouter/thinkingmachines/inkling`). A ref without both halves is not a model the
/// owner can resolve, so it is left off the request and the owner's default applies.
fn resolved_model(model: &ModelId) -> Option<Value> {
    let (provider, name) = model.as_str().split_once('/')?;
    (!provider.is_empty() && !name.is_empty())
        .then(|| serde_json::json!({ "provider": provider, "model": name }))
}

/// A located passage for one admitted client file (`contextReferences`, owner
/// `conversation_work/inputs.rs`). The owner cannot read the file, so the admitted text
/// travels as the excerpt; a selected range is sent as 0-based lines, end exclusive.
fn file_reference(receipt: &AdmittedContextReceipt) -> Value {
    let mut location = serde_json::json!({
        "resource": {
            "kind": "file",
            "workspaceId": receipt.root_id.as_str(),
            "path": receipt.relative_path,
        }
    });
    let mut label = receipt.relative_path.clone();
    if let Some(range) = receipt.line_range {
        location["range"] = serde_json::json!({
            "start": { "line": range.start_line.saturating_sub(1), "character": 0 },
            "end": { "line": range.end_line.max(range.start_line), "character": 0 },
            "unit": "utf8",
        });
        label = format!("{label}:{}-{}", range.start_line, range.end_line);
    }
    serde_json::json!({
        "location": location,
        "excerpt": receipt.admitted_text,
        "label": label,
    })
}

/// The owner send body for an admitted turn (`split_turn_request`): the route keys plus
/// the `model`, `effort` and `contextReferences` options, and nothing else, because the
/// owner refuses unknown keys. Account and permission mode stay in the admission record.
/// A model ref the owner cannot resolve is left out so the owner applies its default.
#[must_use]
pub fn turn_request_body(admission: &TurnAdmission) -> Value {
    let mut body = Map::new();
    body.insert(
        "branchId".into(),
        Value::String(admission.branch_id.clone()),
    );
    body.insert("text".into(), Value::String(admission.prompt_text.clone()));
    if !admission.upload_ids.is_empty() {
        body.insert(
            "uploadIds".into(),
            Value::Array(
                admission
                    .upload_ids
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
    }
    if let Some(model) = resolved_model(&admission.model_id) {
        body.insert("model".into(), model);
    }
    body.insert(
        "effort".into(),
        Value::String(admission.effort.wire_name().into()),
    );
    if !admission.context_receipts.is_empty() {
        body.insert(
            "contextReferences".into(),
            Value::Array(
                admission
                    .context_receipts
                    .iter()
                    .map(file_reference)
                    .collect(),
            ),
        );
    }
    Value::Object(body)
}

/// What a connection reads from the owner at connect time
/// ([`TheoremChatClient::environment_snapshot`]).
#[derive(Debug)]
pub struct EnvironmentSnapshot {
    pub bootstrap: WireBootstrapResponse,
    /// The model directory, or why it could not be read.
    pub catalog: Result<WireModelCatalog, TheoremChatError>,
    pub threads: Vec<ThreadRecord>,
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

/// One native capability invocation, as `POST /api/environment/v1/tools/:name/call`
/// returns it (`NativeInvokeEnvelope` in Theorem's `api::native_invoke`). The status
/// comes from the envelope's own outcome: a refusal is a non-2xx response that still
/// carries this body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireNativeInvocation {
    pub schema: String,
    /// The canonical descriptor id, when the tool has one.
    #[serde(default)]
    pub capability_id: Option<String>,
    /// The owner dispatch name that ran.
    pub operation: String,
    /// True when the owner produced a non-error result.
    pub ok: bool,
    /// The owner's structured result (for a refusal, its in-band error body).
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub content_text: Option<String>,
    /// Owner metadata and receipts, verbatim.
    #[serde(rename = "_meta", default)]
    pub receipt: Option<Value>,
    #[serde(default)]
    pub refusal: Option<WireInvokeRefusal>,
    /// Set instead of `result` when the result was too large to return inline.
    #[serde(default)]
    pub artifact: Option<WireInvokeArtifact>,
    pub duration_ms: u64,
}

/// Why a native invocation did not succeed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireInvokeRefusal {
    /// The owner's own error code (`unauthorized_scope`, `invalid_arguments`, ...).
    pub code: String,
    pub message: String,
    /// Outcome class: `usage`, `authorization`, `not_found`, `conflict`, `domain`, `backend`.
    pub class: String,
    #[serde(default)]
    pub data: Option<Value>,
}

/// A native result too large to return inline, materialized by content hash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireInvokeArtifact {
    pub uri: String,
    pub bytes: usize,
    pub sha256: String,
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

    /// Where this connection's terminals are (D10, PUW-045): the product server's
    /// `/api/environment/v1/workspaces` routes, which it forwards to the tenant's
    /// configured Theorem IDE host, presented with this client's own admission
    /// (bearer, expected tenant and principal, CSRF). Bootstraps first when no
    /// CSRF token is held. The server, not this client, chooses the host.
    pub async fn environment_terminal_endpoint(
        &self,
        workspace: &str,
    ) -> Result<crate::environment_terminal::EnvironmentEndpoint, TheoremChatError> {
        if self
            .csrf_token
            .lock()
            .expect("csrf lock poisoned")
            .is_none()
        {
            self.bootstrap().await?;
        }
        let headers = self
            .common_headers(None, None, true)?
            .iter()
            // Each request names its own id; the endpoint keeps only the admission.
            .filter(|(name, _)| name.as_str() != "x-request-id")
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect();
        Ok(crate::environment_terminal::EnvironmentEndpoint {
            base_url: self.config.base_url.clone(),
            workspace: workspace.to_owned(),
            headers,
            open_workspace: true,
        })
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

    /// A `GET` of `path` with the common headers, recorded in the audit under `route` (the
    /// path's template, such as `/api/chat/v1/threads/:thread_id`).
    fn get_request(
        &self,
        path: &str,
        route: &str,
    ) -> Result<reqwest::RequestBuilder, TheoremChatError> {
        self.record_path(route);
        let headers = self.common_headers(None, None, false)?;
        Ok(self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(headers))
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
        let resp = self.get_request(path, path)?.send().await?;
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
        let mut req = self.get_request(&path, "/api/chat/v1/projects/:project_id/threads")?;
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
        let resp = self
            .get_request(&path, "/api/chat/v1/threads/:thread_id")?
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
    /// without `"parts"`, `PTD-006`, `PTD-007`), carrying the admission's own
    /// `Idempotency-Key` and expected revision so a replay is the same request.
    pub async fn send_turn(
        &self,
        admission: &TurnAdmission,
    ) -> Result<WireTurnResponse, TheoremChatError> {
        let thread_id = &admission.thread_key.thread_id;
        let path = format!("/api/chat/v1/threads/{thread_id}/messages");
        self.record_path("/api/chat/v1/threads/:thread_id/messages");
        let headers = self.common_headers(
            Some(&IdempotencyKey::new(admission.idempotency_key.clone())),
            Some(Revision(admission.expected_revision)),
            true,
        )?;
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&turn_request_body(admission))
            .send()
            .await?;
        Self::decode_or_problem(resp).await
    }

    /// Everything a connection reads from the owner: bootstrap, the model directory and
    /// each project's threads. A directory outage is carried as the catalog's error, not a
    /// failed connection; a thread whose detail cannot be read falls back to its summary.
    pub async fn environment_snapshot(
        &self,
        environment_id: &EnvironmentId,
    ) -> Result<EnvironmentSnapshot, TheoremChatError> {
        let bootstrap = self.bootstrap().await?;
        let catalog = self.list_models().await;
        let mut threads = Vec::new();
        for project in &bootstrap.projects.items {
            let project_id = ProjectId::new(project.project_id.clone());
            let Ok(page) = self.list_threads(&project_id, None).await else {
                continue;
            };
            for summary in page.items {
                let thread_id = ThreadId::new(summary.thread_id.clone());
                threads.push(match self.get_thread(&thread_id).await {
                    Ok(detail) => detail.into_domain_thread(environment_id.clone()),
                    Err(_) => summary.into_domain(environment_id.clone()),
                });
            }
        }
        Ok(EnvironmentSnapshot {
            bootstrap,
            catalog,
            threads,
        })
    }

    /// Read the owner's model catalog via `GET /api/chat/v1/models`.
    pub async fn list_models(&self) -> Result<WireModelCatalog, TheoremChatError> {
        let path = "/api/chat/v1/models";
        let resp = self.get_request(path, path)?.send().await?;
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
        let resp = self
            .get_request(&path, "/api/chat/v1/runs/:run_id")?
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
        let mut req = self.get_request(&path, "/api/chat/v1/runs/:run_id/events")?;
        if after_seq > 0
            && let Ok(hv) = HeaderValue::from_str(&after_seq.to_string())
        {
            req = req.header("Last-Event-ID", hv);
        }
        let resp = req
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

    /// Answer an owner decision request (approval or option question) via
    /// `POST /v1/theorem/agent/stream/:run_id/commands` with the `approval` command.
    pub async fn decide_approval(
        &self,
        run_id: &RunId,
        approval_id: &str,
        choice: &DecisionChoice,
        idempotency_key: &IdempotencyKey,
    ) -> Result<DecisionReceipt, TheoremChatError> {
        let path = format!("/v1/theorem/agent/stream/{run_id}/commands");
        self.record_path("/v1/theorem/agent/stream/:run_id/commands");
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&approval_command_body(approval_id, choice))
            .send()
            .await?;
        let body: Value = Self::decode_or_problem(resp).await?;
        Ok(DecisionReceipt::from_owner_response(body)?)
    }

    /// Invoke one registered native capability via
    /// `POST /api/environment/v1/tools/:name/call` (product mutation admission: CSRF and
    /// an idempotency key, plus the token's `graph:read`). Bootstraps first when no CSRF
    /// token is held. An owner refusal is returned as an envelope with `ok == false`, not
    /// as an error; transport, admission and route problems are errors.
    pub async fn call_native_tool(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Result<WireNativeInvocation, TheoremChatError> {
        if self
            .csrf_token
            .lock()
            .expect("csrf lock poisoned")
            .is_none()
        {
            self.bootstrap().await?;
        }
        let path = format!("/api/environment/v1/tools/{name}/call");
        self.record_path("/api/environment/v1/tools/:name/call");
        let key = IdempotencyKey::new(uuid::Uuid::new_v4().to_string());
        let headers = self.common_headers(Some(&key), None, true)?;
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(arguments)
            .send()
            .await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        // The envelope is the body for success and for owner refusals alike; anything
        // else (admission, scope, unknown route) is the server's problem shape.
        if let Ok(envelope) = serde_json::from_slice::<WireNativeInvocation>(&bytes)
            && (status.is_success() || envelope.refusal.is_some())
        {
            if envelope.schema != NATIVE_INVOKE_SCHEMA {
                return Err(TheoremChatError::UnsupportedNativeSchema {
                    found: envelope.schema,
                });
            }
            return Ok(envelope);
        }
        let problem = serde_json::from_slice::<TheoremProblem>(&bytes);
        let (code, detail) = match problem {
            Ok(problem) => (problem.code, problem.detail.unwrap_or(problem.title)),
            Err(_) => (
                "http_error".to_string(),
                String::from_utf8_lossy(&bytes).into_owned(),
            ),
        };
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(TheoremChatError::Unauthorized { code, detail });
        }
        Err(TheoremChatError::Problem {
            status: status.as_u16(),
            code,
            detail,
        })
    }

    /// Steer a named active run at its next checkpoint via Theorem's real
    /// `POST /v1/theorem/agent/stream/:run_id/commands` `{"command": "message", "text": ...}` route.
    pub async fn send_run_message(
        &self,
        run_id: &RunId,
        text: &str,
        idempotency_key: &IdempotencyKey,
    ) -> Result<RunMessageReceipt, TheoremChatError> {
        let path = format!("/v1/theorem/agent/stream/{run_id}/commands");
        self.record_path("/v1/theorem/agent/stream/:run_id/commands");
        let headers = self.common_headers(Some(idempotency_key), None, true)?;
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .json(&serde_json::json!({
                "command": "message",
                "text": text,
            }))
            .send()
            .await?;
        let body: Value = Self::decode_or_problem(resp).await?;
        Ok(RunMessageReceipt::from_owner_response(body)?)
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
    Some(projected.into_stream_chunk())
}
