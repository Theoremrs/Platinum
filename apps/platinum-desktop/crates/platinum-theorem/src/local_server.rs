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
    NATIVE_INVOKE_SCHEMA, THEOREM_CHAT_SCHEMA, WireBootstrapResponse, WireChatBranch,
    WireChatMessage, WireChatMutation, WireChatPage, WireChatProject, WireChatThread, WireLiveRun,
    WireMutationReceipt, WireProjectedEvent, WireRunSnapshot, WireStartRunResponse, WireStoredPart,
    WireThreadView, WireTurnResponse,
};
use crate::pattern_language::{ActiveSelection, PATTERN_LANGUAGE_TOOL, TOOL_RESULT_FETCH_TOOL};
use crate::resources::{
    CanonicalObjectRecord, KeepIngestionReceipt, ResolvedResource, ResourceState, TypedResourceRef,
};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use futures::{StreamExt, stream};
use platinum_core::browser::KeepProvenanceRecord;
use platinum_core::design::dl;
use platinum_core::identity::{FigureExpressionRecord, ObjectRevision};
use platinum_core::ids::{RequestId, ResourceRef};
use platinum_core::settings::atomic_write;
use platinum_core::stream::UnknownRichPart;
use platinum_core::xanadu::{MaintainedResponsibility, ResponsibilityInputBasis, XanaduFinding};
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
    /// Delay interactive approval/question command responses in ms (`P4-AT-02`, `P4-AT-03`).
    pub command_delay_ms: Option<u64>,
    /// Delay bootstrap/project/thread/command responses in ms (`P4-AT-21`), and native tool
    /// calls such as the Design Lab's Pattern Language calls.
    pub global_delay_ms: Option<u64>,
    /// Reject interactive approval/question commands with `(http_status, code, detail)` (`P4-AT-02`).
    pub reject_commands_with: Option<(u16, String, String)>,
    /// Admit a command idempotently on the owner, then drop/fail the HTTP response once (`P4-AT-03`).
    pub drop_command_response_after_admit: bool,
    /// Admit a turn send idempotently on the owner, then drop/fail the HTTP response once (`P4-AT-26`).
    pub drop_send_response_after_admit: bool,
    /// Fail `GET /api/chat/v1/models` with 503, as when the owner's model directory is down.
    pub models_unavailable: bool,
    /// Record each decision with a `CHAT.APPROVAL.DECIDED` event that carries no `part`, as
    /// an owner that does not project the decided part, so the client acknowledges the
    /// request from its own choice.
    pub decided_event_omits_part: bool,
    /// Deny `/api/resources/v1/keep` ingestion with HTTP 403 Forbidden (`PTL-AT-06`).
    pub deny_keep: bool,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedOwnerState {
    projects: BTreeMap<String, WireChatProject>,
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
    canonical_objects: BTreeMap<String, CanonicalObjectRecord>,
    #[serde(default)]
    figure_expressions: BTreeMap<String, FigureExpressionRecord>,
    #[serde(default)]
    xanadu_findings: Vec<XanaduFinding>,
    #[serde(default)]
    xanadu_annotations: BTreeMap<String, crate::resources::TheoremXanaduAnnotation>,
    #[serde(default)]
    xanadu_idempotency: BTreeMap<
        String,
        crate::resources::TheoremXanaduMutation<crate::resources::TheoremXanaduAnnotation>,
    >,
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
    /// Bumped after every run event append; open SSE streams wait on it.
    events_changed: watch::Sender<u64>,
    pattern_language: ScriptedPatternLanguage,
    /// The tenant's Theorem IDE host, as the product server's hosts file binds it:
    /// its URL and its own credential. `None` answers the environment workspace
    /// routes unavailable, as a store with no host binding does.
    environment_host: Option<(String, String)>,
}

/// What the local owner answers for Theorem's Pattern Language tool: the revisions it holds,
/// each scope's selection, previews and activation receipts, and what it was sent. `inspect`
/// of a scope, `generate` from a revision, `import_evidence`, `compose` of starter and inline
/// parts, `publish`, `propose_activation`, `preview`, `cancel_preview` and `read_receipt`
/// make the service's checks in its order with its refusal codes. `validate` and `compare`
/// are computed only by the real service: here they answer what a test supplied, or are
/// refused. `infer` and `activate` are refused.
#[derive(Debug, Default)]
struct ScriptedPatternLanguage {
    /// Revision id to its recipe and the program id the service reports for it.
    revisions: BTreeMap<String, (dl::Recipe, String)>,
    selections: BTreeMap<String, ActiveSelection>,
    imports: Vec<ReceivedCapture>,
    /// Every `compose` request, as it arrived, oldest first.
    composes: Vec<Value>,
    /// Every Pattern Language request the native door received, as it arrived, oldest first.
    requests: Vec<Value>,
    /// Activation bindings proposed, by binding id.
    proposals: BTreeMap<String, Value>,
    /// Previews staged, by preview id, with their status.
    previews: BTreeMap<String, Value>,
    /// Activation receipts, by receipt id.
    receipts: BTreeMap<String, Value>,
    /// Answers a test supplied for `validate` and `compare`: the result, or the refusal's
    /// code and message.
    supplied: BTreeMap<String, Result<Value, (&'static str, String)>>,
    /// Advanced by each preview, as the service's clock is, so two previews of one program
    /// have different ids.
    clock: i64,
    /// When set, answers over the budget are stored and returned as a truncation notice.
    spill: Option<PatternLanguageSpill>,
    /// Handle to the stored answer's compact JSON.
    stored: BTreeMap<String, String>,
    /// Every `tool_result_fetch` page asked for, as (handle, offset), oldest first.
    fetches: Vec<(String, usize)>,
    /// When set, the native door labels its envelopes with this schema instead of the one
    /// Theorem's api writes, so a test can see what the client does with an unknown contract.
    envelope_schema: Option<String>,
}

impl ScriptedPatternLanguage {
    fn envelope_schema(&self) -> String {
        self.envelope_schema
            .clone()
            .unwrap_or_else(|| NATIVE_INVOKE_SCHEMA.to_owned())
    }
}

/// How the local owner stores Pattern Language answers too large to return inline, as the
/// api's result budget does (closeout step 6): the answer's compact JSON is kept behind a
/// `tool-blob:` handle, and `tool_result_fetch` reads it in pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternLanguageSpill {
    /// Answers whose compact JSON is longer than this many bytes are stored.
    pub budget: usize,
    /// The most bytes one `tool_result_fetch` page returns, whatever the client asks for.
    pub page_bytes: usize,
    pub digest: SpillDigest,
}

/// The `spill_digest` the local owner stamps on a stored answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpillDigest {
    /// The stored bytes' BLAKE3 digest, as the api's blob store stamps it.
    Correct,
    /// A digest of other bytes.
    Wrong,
    /// None, as the api's in-process store (no backend) returns its notice.
    Absent,
}

/// A capture the local owner received through `import_evidence`, as it arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceivedCapture {
    /// The PNG bytes decoded from the request's base64.
    pub png: Vec<u8>,
    /// The request's `source.selection`, if it asked the service to crop.
    pub selection: Option<Value>,
    pub title: Option<String>,
    pub observation: Value,
}

impl ScriptedPatternLanguage {
    /// The service's result for `request` with the records it wrote, or its error code and
    /// message.
    fn answer(
        &mut self,
        operation: &str,
        request: &Value,
        tenant: &str,
        principal: &str,
    ) -> Result<(Value, Vec<String>), (&'static str, String)> {
        match operation {
            "import_evidence" => {
                use base64::Engine as _;
                let source = request.get("source").cloned().unwrap_or(Value::Null);
                let png = source
                    .get("data_base64")
                    .and_then(Value::as_str)
                    .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
                    .ok_or((
                        "invalid_arguments",
                        "import_evidence needs base64 PNG data".to_string(),
                    ))?;
                let content_hash = dl::canonical::content_id_of_bytes(&png);
                self.imports.push(ReceivedCapture {
                    png,
                    selection: source.get("selection").cloned(),
                    title: request
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    observation: request.get("observation").cloned().unwrap_or(Value::Null),
                });
                let evidence_id = format!("evidence-{}", self.imports.len());
                let node_id = format!("pattern-language:local:evidence:{evidence_id}");
                Ok((
                    json!({
                        "evidence_id": evidence_id,
                        "node_id": node_id,
                        "claim": "sampled_appearance",
                        "content_hash": content_hash,
                        "retained": "whole capture pixels (no metadata chunks)",
                        "already_present": false,
                    }),
                    vec![node_id],
                ))
            }
            "inspect" => {
                let scope = request
                    .get("scope")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_arguments", "inspect needs a scope".to_string()))?;
                Ok((
                    json!({
                        "scope": {"scope": scope, "selection": self.selections.get(scope)},
                    }),
                    Vec::new(),
                ))
            }
            "generate" => {
                let base = request.get("base").cloned().unwrap_or(Value::Null);
                let revision_id = base.get("revision_id").and_then(Value::as_str).ok_or((
                    "invalid_arguments",
                    "generate needs a revision base".to_string(),
                ))?;
                let (recipe, program_id) = self
                    .revisions
                    .get(revision_id)
                    .ok_or(("missing_reference", format!("no revision {revision_id}")))?;
                Ok((
                    json!({"base": base, "recipe": recipe, "program_id": program_id}),
                    Vec::new(),
                ))
            }
            "compose" => {
                self.composes.push(request.clone());
                compose(request)
            }
            "publish" => self.publish(request),
            "propose_activation" => self.propose_activation(request, tenant, principal),
            "preview" => self.preview(request, principal),
            "cancel_preview" => self.cancel_preview(request, principal),
            "read_receipt" => self.read_receipt(request),
            "validate" | "compare" => match self.supplied.get(operation) {
                Some(Ok(result)) => Ok((result.clone(), Vec::new())),
                Some(Err((code, message))) => Err((code, message.clone())),
                None => Err((
                    "unsupported_operation",
                    format!(
                        "the local owner does not compute {operation}; only the real service does, and no answer was supplied"
                    ),
                )),
            },
            other => Err((
                "unsupported_operation",
                format!(
                    "the local owner scripts inspect, revision generate, evidence import, compose, publish, propose_activation, preview, cancel_preview and read_receipt, not {other}"
                ),
            )),
        }
    }

    /// The program `target` names and the service's reference to it, as the service loads
    /// it: an inline program is validated, a revision and an open preview are read back,
    /// and a scope's active revision must exist.
    fn load(&self, target: Option<&Value>) -> Result<(dl::Recipe, Value), (&'static str, String)> {
        let target = target.ok_or((
            "invalid_arguments",
            "the operation needs a target".to_string(),
        ))?;
        let text = |field: &str| target.get(field).and_then(Value::as_str).unwrap_or("");
        match target.get("kind").and_then(Value::as_str) {
            Some("inline") => {
                let recipe: dl::Recipe =
                    serde_json::from_value(target.get("recipe").cloned().unwrap_or(Value::Null))
                        .map_err(|err| ("invalid_arguments", format!("inline program: {err}")))?;
                let invalid =
                    |err: dl::DesignError| ("invalid_program", format!("inline program: {err}"));
                recipe.validate(&dl::Limits::default()).map_err(invalid)?;
                let program_id = recipe.program_id().map_err(invalid)?;
                Ok((recipe, json!({"kind": "inline", "program_id": program_id})))
            }
            Some("revision") => self.load_revision(text("revision_id")),
            Some("active") => {
                let scope = text("scope");
                let revision_id = self
                    .selections
                    .get(scope)
                    .and_then(|s| s.revision_id.clone())
                    .ok_or((
                        "not_active",
                        format!("no revision is active for scope {scope:?}"),
                    ))?;
                let (recipe, mut source) = self.load_revision(&revision_id)?;
                source["kind"] = json!(format!("active:{scope}"));
                Ok((recipe, source))
            }
            Some("preview") => {
                let preview_id = text("preview_id");
                let record = self.previews.get(preview_id).ok_or((
                    "missing_reference",
                    format!("no preview record {preview_id:?} exists in this scope"),
                ))?;
                if record["status"] != "open" {
                    return Err((
                        "preview_closed",
                        format!("preview {preview_id} was cancelled"),
                    ));
                }
                let recipe = serde_json::from_value(record["recipe"].clone())
                    .map_err(|err| ("store_error", format!("preview {preview_id}: {err}")))?;
                Ok((
                    recipe,
                    json!({"kind": "preview", "program_id": record["program_id"]}),
                ))
            }
            other => Err((
                "unsupported_operation",
                format!(
                    "the local owner loads inline, revision, active and preview targets, not {other:?}"
                ),
            )),
        }
    }

    fn load_revision(
        &self,
        revision_id: &str,
    ) -> Result<(dl::Recipe, Value), (&'static str, String)> {
        let (recipe, program_id) = self.revisions.get(revision_id).ok_or((
            "missing_reference",
            format!("no revision record {revision_id:?} exists in this scope"),
        ))?;
        Ok((
            recipe.clone(),
            json!({
                "kind": "revision",
                "node_id": format!("pattern-language:local:revision:{revision_id}"),
                "revision_id": revision_id,
                "program_id": program_id,
            }),
        ))
    }

    /// The scope's active revision, checked against the base the call expected.
    fn check_base(
        &self,
        scope: &str,
        request: &Value,
    ) -> Result<Option<String>, (&'static str, String)> {
        let current = self
            .selections
            .get(scope)
            .and_then(|s| s.revision_id.clone());
        let expected = request.get("expected_base").and_then(Value::as_str);
        if expected != current.as_deref() {
            return Err((
                "stale_base",
                format!(
                    "scope {scope:?} is at {} but the call expected {}",
                    current.as_deref().unwrap_or("no active revision"),
                    expected.unwrap_or("no active revision"),
                ),
            ));
        }
        Ok(current)
    }

    /// `publish` as the service makes it: the revision is the design language's own, its id
    /// covers name, parent and program, and it is never active.
    fn publish(&mut self, request: &Value) -> Result<(Value, Vec<String>), (&'static str, String)> {
        let name = request.get("name").and_then(Value::as_str).unwrap_or("");
        if name.trim().is_empty() || name.len() > 128 {
            return Err((
                "invalid_arguments",
                "a revision name must be 1 to 128 characters".to_string(),
            ));
        }
        let (recipe, _) = self.load(request.get("target"))?;
        let parent = match request.get("parent").and_then(Value::as_str) {
            Some(parent) => Some(self.load_revision(parent).map(|_| parent.to_string())?),
            None => None,
        };
        let revision =
            dl::bundle::Revision::new(name, recipe, parent.clone(), &dl::Limits::default())
                .map_err(|err| ("invalid_program", format!("publish: {err}")))?;
        let node_id = format!("pattern-language:local:revision:{}", revision.id);
        let already_present = self.revisions.contains_key(&revision.id);
        if !already_present {
            self.revisions.insert(
                revision.id.clone(),
                (revision.recipe.clone(), revision.program_id.clone()),
            );
        }
        Ok((
            json!({
                "revision_id": revision.id,
                "node_id": node_id,
                "name": revision.name,
                "program_id": revision.program_id,
                "parent": parent,
                "already_present": already_present,
                "active": false,
                "note": "a published revision is not active; activation is a separate, approved operation",
            }),
            if already_present {
                Vec::new()
            } else {
                vec![node_id]
            },
        ))
    }

    /// `propose_activation` as the service binds it, with the agency request it returns.
    /// Nothing is selected.
    fn propose_activation(
        &mut self,
        request: &Value,
        tenant: &str,
        principal: &str,
    ) -> Result<(Value, Vec<String>), (&'static str, String)> {
        let text = |field: &str| request.get(field).and_then(Value::as_str);
        let scope = text("scope").unwrap_or("");
        let nonce = text("nonce").unwrap_or("");
        segment("scope", scope)?;
        segment("nonce", nonce)?;
        let revision_id = text("revision_id");
        let clear = request
            .get("clear")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let target_node_id = match (revision_id, clear) {
            (Some(id), false) => format!("pattern-language:local:revision:{id}"),
            (None, true) => format!("pattern-language:local:active:{scope}"),
            _ => {
                return Err((
                    "invalid_arguments",
                    "name exactly one of revision_id or clear: true".to_string(),
                ));
            }
        };
        let expires_at_ms = request
            .get("expires_at_ms")
            .and_then(Value::as_i64)
            .ok_or((
                "invalid_arguments",
                "propose_activation needs expires_at_ms".to_string(),
            ))?;
        let now = wall_clock_ms();
        if expires_at_ms <= now {
            return Err((
                "approval_expired",
                format!("the activation expired at {expires_at_ms} and it is now {now}"),
            ));
        }
        if self.receipts.values().any(|r| r["nonce"] == nonce) {
            return Err((
                "approval_replayed",
                format!("nonce {nonce:?} was already used by an activation"),
            ));
        }
        if let Some(id) = revision_id {
            self.load_revision(id)?;
        }
        self.check_base(scope, request)?;
        let binding = json!({
            "operation": "activate",
            "tenant": tenant,
            "principal": principal,
            "scope": scope,
            "selection_node_id": format!("pattern-language:local:active:{scope}"),
            "revision_id": revision_id,
            "target_node_id": target_node_id,
            "expected_base": text("expected_base"),
            "expires_at_ms": expires_at_ms,
            "nonce": nonce,
        });
        let binding_id = dl::canonical::content_id(&binding)
            .map_err(|err| ("invalid_arguments", format!("binding id: {err}")))?;
        let approval_request_id = format!("agency-proposal:{binding_id}");
        let already_present = self
            .proposals
            .insert(binding_id.clone(), binding.clone())
            .is_some();
        let writes = if already_present {
            Vec::new()
        } else {
            vec![
                format!("pattern-language:local:request:{binding_id}"),
                approval_request_id.clone(),
            ]
        };
        Ok((
            json!({
                "binding": binding,
                "binding_id": binding_id,
                "approval_request_id": approval_request_id,
                "already_present": already_present,
                "approve_with": {
                    "tool": "agency_approve",
                    "arguments": {"proposal_id": approval_request_id, "expires_at_ms": expires_at_ms},
                    "requires": "user_signature_ref: a user-signed session token carrying agency:approve for this tenant",
                },
                "note": "nothing is selected until the user approves this exact request and activate is called with its approval receipt, nonce and expiry",
            }),
            writes,
        ))
    }

    /// `preview` as the service stages it: against the scope's current base, the specimen
    /// unless the whole workbench is asked for, selecting nothing.
    fn preview(
        &mut self,
        request: &Value,
        principal: &str,
    ) -> Result<(Value, Vec<String>), (&'static str, String)> {
        let scope = request.get("scope").and_then(Value::as_str).unwrap_or("");
        segment("scope", scope)?;
        let (recipe, source) = self.load(request.get("target"))?;
        let base = self.check_base(scope, request)?;
        let workbench = request
            .get("workbench")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.clock += 1;
        let program_id = source["program_id"].clone();
        let preview_id = dl::canonical::content_id(&json!({
            "scope": scope, "workbench": workbench, "base": base,
            "program_id": program_id, "actor": principal, "at_ms": self.clock,
        }))
        .map_err(|err| ("invalid_arguments", err.to_string()))?;
        let node_id = format!("pattern-language:local:preview:{preview_id}");
        self.previews.insert(
            preview_id.clone(),
            json!({
                "preview_id": preview_id, "node_id": node_id, "scope": scope,
                "workbench": workbench, "base_revision_id": base, "program_id": program_id,
                "recipe": recipe, "source": source, "status": "open",
            }),
        );
        Ok((
            json!({
                "preview_id": preview_id,
                "node_id": node_id,
                "scope": scope,
                "workbench": workbench,
                "presentation": if workbench {
                    "the whole workbench, explicitly selected"
                } else {
                    "the specimen only"
                },
                "base_revision_id": base,
                "program_id": program_id,
                "status": "open",
                "note": "a preview changes no selection and persists no canonical data; cancel_preview closes it",
            }),
            vec![node_id],
        ))
    }

    /// `cancel_preview`: closes an open preview; closing a closed one writes nothing.
    fn cancel_preview(
        &mut self,
        request: &Value,
        principal: &str,
    ) -> Result<(Value, Vec<String>), (&'static str, String)> {
        let preview_id = request
            .get("preview_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let record = self.previews.get_mut(preview_id).ok_or((
            "missing_reference",
            format!("no preview record {preview_id:?} exists in this scope"),
        ))?;
        let open = record["status"] == "open";
        if open {
            record["status"] = json!("cancelled");
            record["closed_by"] = json!(principal);
        }
        let node_id = record["node_id"].clone();
        Ok((
            json!({
                "preview_id": preview_id,
                "node_id": node_id,
                "scope": record["scope"],
                "workbench": record["workbench"],
                "presentation": "closed",
                "base_revision_id": record["base_revision_id"],
                "program_id": record["program_id"],
                "status": record["status"],
                "note": "the preview is closed; the scope's selection was not touched",
            }),
            if open {
                vec![node_id.as_str().unwrap_or_default().to_string()]
            } else {
                Vec::new()
            },
        ))
    }

    /// `read_receipt`: the receipt and the scope's selection now.
    fn read_receipt(
        &self,
        request: &Value,
    ) -> Result<(Value, Vec<String>), (&'static str, String)> {
        let receipt_id = request
            .get("receipt_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let receipt = self.receipts.get(receipt_id).ok_or((
            "missing_reference",
            format!("no activation record {receipt_id:?} exists in this scope"),
        ))?;
        let scope = receipt["scope"].as_str().unwrap_or_default();
        let current = self.selections.get(scope);
        Ok((
            json!({
                "receipt": receipt,
                "node_id": format!("pattern-language:local:activation:{receipt_id}"),
                "current": current,
                "current_is_this_receipt": current.is_some_and(|c| c.receipt_id == receipt_id),
            }),
            Vec::new(),
        ))
    }
}

/// A scope or nonce as the service accepts it: 1 to 128 of letters, digits, '.', '_', '/'
/// or '-'.
fn segment(what: &str, value: &str) -> Result<(), (&'static str, String)> {
    let ok = !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if ok {
        Ok(())
    } else {
        Err((
            "invalid_arguments",
            format!(
                "{what} {value:?} must be 1 to 128 characters of letters, digits, '.', '_', '/' or '-'"
            ),
        ))
    }
}

fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// `compose` as the service answers it: the same checks in the same order, the parts
/// composed by the design language the service uses, and the node and head it writes.
fn compose(request: &Value) -> Result<(Value, Vec<String>), (&'static str, String)> {
    let text = |field: &str| request.get(field).and_then(Value::as_str).unwrap_or("");
    let id = text("id");
    let segment_ok = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if !segment_ok {
        return Err((
            "invalid_arguments",
            format!(
                "pattern id {id:?} must be 1 to 128 characters of letters, digits, '.', '_', '/' or '-'"
            ),
        ));
    }
    let parts = request
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if parts.len() < 2 {
        return Err((
            "invalid_arguments",
            "compose needs at least two parts".to_string(),
        ));
    }
    let (name, context) = (text("name"), text("context"));
    if name.trim().is_empty() || context.trim().is_empty() {
        return Err((
            "invalid_arguments",
            "compose needs a name and a context".to_string(),
        ));
    }
    let parts = parts
        .iter()
        .map(|part| match part.get("kind").and_then(Value::as_str) {
            Some("starter") => {
                let id = part.get("id").and_then(Value::as_str).unwrap_or("");
                dl::pattern::starter(id)
                    .ok_or(("missing_reference", format!("no starter pattern {id:?}")))
            }
            Some("inline") => {
                serde_json::from_value(part.get("pattern").cloned().unwrap_or(Value::Null))
                    .map_err(|err| ("invalid_arguments", format!("inline pattern: {err}")))
            }
            other => Err((
                "unsupported_operation",
                format!("the local owner composes starter and inline parts, not {other:?}"),
            )),
        })
        .collect::<Result<Vec<dl::pattern::Pattern>, _>>()?;
    let refs: Vec<&dl::pattern::Pattern> = parts.iter().collect();
    let invalid = |err: dl::DesignError| ("invalid_program", format!("compose: {err}"));
    let pattern = dl::pattern::Pattern::compose(id, name, context, &refs, &dl::Limits::default())
        .map_err(invalid)?;
    let content_id = pattern.content_id().map_err(invalid)?;
    let node_id = format!("pattern-language:local:pattern:{id}@{content_id}");
    let head_node_id = format!("pattern-language:local:pattern_head:{id}");
    Ok((
        json!({
            "content_id": content_id,
            "node_id": node_id,
            "head_node_id": head_node_id,
            "depends_on": pattern.depends_on,
            "params": pattern.params.keys().collect::<Vec<_>>(),
            "applies_to": pattern.applies_to,
            "pattern": pattern,
        }),
        vec![node_id, head_node_id],
    ))
}

impl ServerInner {
    fn flush(&self) {
        if let Some(path) = &self.storage_path
            && let Ok(bytes) = serde_json::to_vec_pretty(&self.state)
        {
            let _ = atomic_write(path, &bytes);
        }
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
        let run = self.state.runs.get_mut(run_id)?;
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
        if let Some(live) = self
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
            send_unhold: Arc::new(Notify::new()),
            device_code_polls: BTreeMap::new(),
            events_changed: watch::Sender::new(0),
            pattern_language: ScriptedPatternLanguage::default(),
            environment_host: None,
        }));

        let router = Router::new()
            .route("/oauth/device/code", post(handle_oauth_device_code))
            .route("/oauth/device/token", post(handle_oauth_device_token))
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
            .route(
                "/api/resources/v1/providers",
                get(handle_list_resource_providers),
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
                "/api/xanadu/v1/annotations/inbound",
                post(handle_inbound_xanadu_annotations),
            )
            .route(
                "/api/xanadu/v1/annotations/{annotation_id}",
                get(handle_get_xanadu_annotation),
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
            .route(
                "/api/environment/v1/tools/{name}/call",
                post(handle_native_tool_call),
            )
            .route(
                "/api/environment/v1/workspaces",
                any(handle_environment_forward),
            )
            .route(
                "/api/environment/v1/workspaces/{*rest}",
                any(handle_environment_forward),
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

    /// Bind the tenant's Theorem IDE host, as the product server's hosts file does:
    /// the environment workspace routes are then admitted here and forwarded there
    /// with the host's own credential.
    pub fn bind_environment_host(&self, url: impl Into<String>, token: impl Into<String>) {
        self.inner
            .lock()
            .expect("server lock poisoned")
            .environment_host = Some((url.into().trim_end_matches('/').to_owned(), token.into()));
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

    /// Script Pattern Language's workbench answer (closeout step 3): `revision_id` holds
    /// `recipe` under `program_id`, and `scope` selects it under `receipt_id`, approved by
    /// `approved_by`. A `program_id` other than the recipe's own is the mismatch a client
    /// must refuse.
    pub fn seed_shared_design(
        &self,
        scope: &str,
        revision_id: &str,
        recipe: &dl::Recipe,
        program_id: &str,
        receipt_id: &str,
        approved_by: &str,
    ) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let principal = guard.principal_id.clone();
        let script = &mut guard.pattern_language;
        script.revisions.insert(
            revision_id.to_string(),
            (recipe.clone(), program_id.to_string()),
        );
        script.selections.insert(
            scope.to_string(),
            ActiveSelection {
                scope: scope.to_string(),
                revision_id: Some(revision_id.to_string()),
                program_id: Some(program_id.to_string()),
                receipt_id: receipt_id.to_string(),
                selected_at_ms: 1,
                approved_by: approved_by.to_string(),
            },
        );
        // The activation that made the selection, replacing nothing, so its rollback clears.
        script.receipts.insert(
            receipt_id.to_string(),
            json!({
                "receipt_id": receipt_id,
                "scope": scope,
                "revision_id": revision_id,
                "program_id": program_id,
                "approved_by": approved_by,
                "approval_receipt_id": format!("agency-approval:{receipt_id}"),
                "binding_id": format!("binding:{receipt_id}"),
                "nonce": format!("seeded-{receipt_id}"),
                "requested_by": principal,
                "at_ms": 1,
                "rollback": {
                    "operation": "propose_activation",
                    "scope": scope,
                    "clear": true,
                    "expected_base": revision_id,
                },
            }),
        );
    }

    /// Answer `validate` or `compare` with `result`. The local owner does not compute them;
    /// a test supplies the service's answer to see what the client does with it.
    pub fn supply_pattern_language_answer(&self, operation: &str, result: Value) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard
            .pattern_language
            .supplied
            .insert(operation.to_string(), Ok(result));
    }

    /// Refuse `validate` or `compare` with the service's `code` and `message`.
    pub fn supply_pattern_language_refusal(
        &self,
        operation: &str,
        code: &'static str,
        message: &str,
    ) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard
            .pattern_language
            .supplied
            .insert(operation.to_string(), Err((code, message.to_string())));
    }

    /// Every Pattern Language request for `operation` the native door received, as it
    /// arrived, oldest first.
    pub fn pattern_language_requests(&self, operation: &str) -> Vec<Value> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard
            .pattern_language
            .requests
            .iter()
            .filter(|r| r.get("operation").and_then(Value::as_str) == Some(operation))
            .cloned()
            .collect()
    }

    /// The recipe and program id a published revision holds, if the owner has it.
    pub fn pattern_language_revision(&self, revision_id: &str) -> Option<(dl::Recipe, String)> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.revisions.get(revision_id).cloned()
    }

    /// The ids of the previews still open, in id order.
    pub fn open_pattern_language_previews(&self) -> Vec<String> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard
            .pattern_language
            .previews
            .iter()
            .filter(|(_, record)| record["status"] == "open")
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The scope's selection, as the owner holds it.
    pub fn pattern_language_selection(&self, scope: &str) -> Option<ActiveSelection> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.selections.get(scope).cloned()
    }

    /// Store Pattern Language answers larger than `spill.budget` behind a fetch handle
    /// instead of returning them (closeout step 6).
    pub fn spill_pattern_language(&self, spill: PatternLanguageSpill) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.spill = Some(spill);
    }

    /// Label the native door's envelopes with `schema` instead of the api's own, as a server
    /// speaking a later contract would.
    pub fn answer_with_native_schema(&self, schema: &str) {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.envelope_schema = Some(schema.to_owned());
    }

    /// Every `tool_result_fetch` page the owner served, as (handle, offset), oldest first.
    pub fn tool_result_fetches(&self) -> Vec<(String, usize)> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.fetches.clone()
    }

    /// The captures Pattern Language's `import_evidence` received, oldest first (closeout
    /// step 6): what actually left the client.
    pub fn pattern_language_imports(&self) -> Vec<ReceivedCapture> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.imports.clone()
    }

    /// Every `compose` request Pattern Language received, as it arrived, oldest first.
    pub fn pattern_language_composes(&self) -> Vec<Value> {
        let guard = self.inner.lock().expect("server lock poisoned");
        guard.pattern_language.composes.clone()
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

    /// Apply any undelivered `CHAT.MESSAGE.INBOUND` steering instructions on a live held run
    /// at its next checkpoint (`CHAT.MESSAGE.DELIVERED`), then optionally stream resulting
    /// output chunks and close the run (`GWB-MM-T03`, matching Theorem's `take_inbound`).
    ///
    /// Returns `(message_id, text)` pairs that were delivered in this checkpoint.
    pub fn apply_inbound_to_held_run(
        &self,
        run_id: &str,
        result_chunks: &[&str],
        complete: bool,
    ) -> Vec<(String, String)> {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let pending: Vec<(String, String)> = {
            let Some(run) = guard.state.runs.get(run_id) else {
                return Vec::new();
            };
            if run.terminal {
                return Vec::new();
            }
            let delivered: BTreeSet<String> = run
                .events
                .iter()
                .filter(|e| e.source_event_type == "CHAT.MESSAGE.DELIVERED")
                .filter_map(|e| {
                    e.payload
                        .get("messageId")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .collect();
            run.events
                .iter()
                .filter(|e| e.source_event_type == "CHAT.MESSAGE.INBOUND")
                .filter_map(|e| {
                    let id = e.payload.get("messageId")?.as_str()?.to_string();
                    if delivered.contains(&id) {
                        return None;
                    }
                    let text = e.payload.get("text")?.as_str()?.to_string();
                    Some((id, text))
                })
                .collect()
        };

        for (id, _) in &pending {
            guard.append_event(
                run_id,
                "message",
                "CHAT.MESSAGE.DELIVERED",
                json!({ "messageId": id }),
                Some(&format!("inbound-delivered:{id}")),
            );
        }

        if !result_chunks.is_empty()
            && let Some(mut text) = guard
                .state
                .runs
                .get(run_id)
                .map(|run| run_text(&run.events))
        {
            let part_id = run_text_part_id(run_id);
            for chunk in result_chunks {
                text.push_str(chunk);
                let payload = text_delta_payload(&part_id, &text, chunk);
                guard.append_event(run_id, "message", "CHAT.MESSAGE.PART", payload, None);
            }
        }
        if complete {
            guard.close_run(run_id, None);
        }
        guard.flush();
        pending
    }

    /// Record an explicitly correlated owner effect/artifact attributed to `message_id` on `run_id`.
    pub fn emit_correlated_steering_effect(
        &self,
        run_id: &str,
        message_id: &str,
        correlation_ref: &str,
        summary: &str,
    ) -> Option<u64> {
        let mut guard = self.inner.lock().expect("server lock poisoned");
        let seq = guard.append_event(
            run_id,
            "effect",
            "CHAT.STEERING.EFFECT",
            json!({
                "messageId": message_id,
                "correlationRef": correlation_ref,
                "summary": summary,
            }),
            None,
        );
        guard.flush();
        seq
    }

    /// Independent owner readback of accepted `CHAT.MESSAGE.INBOUND` records on `run_id`.
    pub fn inbound_messages(&self, run_id: &str) -> Vec<(String, String, u64)> {
        let guard = self.inner.lock().expect("server lock poisoned");
        let Some(run) = guard.state.runs.get(run_id) else {
            return Vec::new();
        };
        run.events
            .iter()
            .filter(|e| e.source_event_type == "CHAT.MESSAGE.INBOUND")
            .filter_map(|e| {
                Some((
                    e.payload.get("messageId")?.as_str()?.to_string(),
                    e.payload.get("text")?.as_str()?.to_string(),
                    e.seq,
                ))
            })
            .collect()
    }

    /// Independent owner readback of applied `CHAT.MESSAGE.DELIVERED` records on `run_id`.
    pub fn delivered_messages(&self, run_id: &str) -> Vec<(String, u64)> {
        let guard = self.inner.lock().expect("server lock poisoned");
        let Some(run) = guard.state.runs.get(run_id) else {
            return Vec::new();
        };
        run.events
            .iter()
            .filter(|e| e.source_event_type == "CHAT.MESSAGE.DELIVERED")
            .filter_map(|e| Some((e.payload.get("messageId")?.as_str()?.to_string(), e.seq)))
            .collect()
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

/// `/api/environment/v1/workspaces[/...]`: product admission (bearer, expected
/// identity, and CSRF plus an idempotency key on a mutation), then forwarded to the
/// bound host with its credential, tenant and actor, as rustyred-thg-server's
/// `theorem_environment::forward_admitted` does at Theorem 2397ef6b. The live
/// stream is passed through as it arrives.
async fn handle_environment_forward(
    State(state): State<Arc<Mutex<ServerInner>>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let mutation = method != axum::http::Method::GET;
    let (host, tenant, actor) = {
        let guard = state.lock().expect("server lock poisoned");
        if let Err(refused) = check_auth(&headers, &guard, mutation) {
            return refused;
        }
        let Some(host) = guard.environment_host.clone() else {
            return problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "environment_unavailable",
                "No execution host is bound to this tenant.",
            );
        };
        (host, guard.tenant_id.clone(), guard.principal_id.clone())
    };
    if mutation && headers.get("idempotency-key").is_none() {
        return problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "A mutation needs an Idempotency-Key.",
        );
    }
    let path = uri.path();
    let rest = path
        .strip_prefix("/api/environment/v1/workspaces/")
        .unwrap_or("");
    let mut segments = rest.split('/').skip(1);
    let supervisor = matches!(
        (segments.next(), segments.next(), segments.next()),
        (Some("checkout" | "debug-adapter"), None, None)
            | (Some("workers"), Some(_), Some("crash"))
    ) || rest.ends_with("/operations/terminal.settle_run");
    if supervisor {
        return problem(
            StatusCode::FORBIDDEN,
            "environment_supervisor_only",
            "This environment operation belongs to the host supervisor",
        );
    }
    let live = method == axum::http::Method::GET && path.ends_with("/live");
    let target = format!(
        "{}{}",
        host.0,
        uri.path_and_query().map_or(path, |p| p.as_str())
    );
    let mut builder =
        reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10));
    if !live {
        builder = builder.timeout(std::time::Duration::from_secs(120));
    }
    let Ok(client) = builder.build() else {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "environment_unavailable",
            "No client.",
        );
    };
    let mut upstream = client
        .request(method, target)
        .bearer_auth(&host.1)
        .header("x-theorem-tenant", tenant)
        .header("x-theorem-actor", actor)
        .header("content-type", "application/json");
    if let Some(cursor) = headers.get("last-event-id") {
        upstream = upstream.header("last-event-id", cursor.clone());
    }
    let Ok(upstream) = upstream.body(body).send().await else {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "environment_unavailable",
            "The execution host did not answer.",
        );
    };
    let status = upstream.status();
    if live && status.is_success() {
        let mut response = Response::new(axum::body::Body::from_stream(upstream.bytes_stream()));
        response.headers_mut().insert(
            "content-type",
            HeaderValue::from_static("text/event-stream"),
        );
        return response;
    }
    let bytes = upstream.bytes().await.unwrap_or_default();
    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    response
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

    let turn = match OwnerTurn::parse(&body) {
        Ok(turn) => turn,
        Err((code, detail)) => return problem(StatusCode::UNPROCESSABLE_ENTITY, code, &detail),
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

    let OwnerTurn {
        branch_id,
        text,
        model,
        context_references,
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

    guard.state.provider_invocations += 1;
    guard.state.send_count += 1;
    guard
        .state
        .admitted_context_references
        .extend(context_references);
    let st = guard
        .state
        .threads
        .get_mut(&thread_id)
        .expect("verified thread exists");
    if let Some(model) = model {
        st.thread.selected_model = Some(model);
    }
    st.messages.push(user_message.clone());
    st.thread.revision += 1;
    let new_rev = st.thread.revision;
    st.live_run = Some(WireLiveRun {
        run_id: run_id.clone(),
        cursor: 0,
    });
    guard.state.runs.insert(
        run_id.clone(),
        StoredRun {
            run_id: run_id.clone(),
            thread_id: thread_id.clone(),
            status: "running".into(),
            terminal: false,
            events: Vec::new(),
            last_sequence: 0,
        },
    );

    let (chunks, completes) = match guard.provider_mode.clone() {
        LocalProviderMode::FixedReply(reply) => (vec![reply], true),
        LocalProviderMode::ChunkedReply(chunks) => (chunks, true),
        LocalProviderMode::HeldActiveRun { partial_text } => (vec![partial_text], false),
    };
    guard.append_event(&run_id, "run", "RUN.CREATED", json!({}), Some(&idem));
    let part_id = run_text_part_id(&run_id);
    let mut streamed = String::new();
    for chunk in &chunks {
        streamed.push_str(chunk);
        let payload = text_delta_payload(&part_id, &streamed, chunk);
        guard.append_event(
            &run_id,
            "message",
            "CHAT.MESSAGE.PART",
            payload,
            Some(&idem),
        );
    }
    if completes {
        guard.close_run(&run_id, Some(&idem));
    }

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

/// A send turn the owner would admit (`split_turn_request` plus the options it reads here).
struct OwnerTurn {
    branch_id: String,
    text: String,
    /// `provider/model` from the owner's `ChatResolvedModel`.
    model: Option<String>,
    context_references: Vec<Value>,
}

impl OwnerTurn {
    fn parse(body: &Value) -> Result<Self, (&'static str, String)> {
        let invalid = |detail: String| ("invalid_chat_request", detail);
        let fields = body
            .as_object()
            .ok_or_else(|| invalid("the turn must be a JSON object".into()))?;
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
        let model = match fields.get("model") {
            None => None,
            Some(model) => {
                let part = |key: &str| model.get(key).and_then(Value::as_str);
                let (Some(provider), Some(name)) = (part("provider"), part("model")) else {
                    return Err(invalid("model must be {provider, model}".into()));
                };
                Some(format!("{provider}/{name}"))
            }
        };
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
    let (after, faulty, changes) = {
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
                    let run = guard.state.runs.get(&run_id)?;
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
        let cancel = json!({ "stop": "cooperative" });
        let seq = guard
            .append_event(&run_id, "run", "RUN.CANCELLED", cancel, None)
            .expect("verified run exists");
        let cancel_ev = guard.state.runs[&run_id]
            .events
            .iter()
            .find(|event| event.seq == seq)
            .cloned()
            .expect("the cancel event was just appended");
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
    text: Option<String>,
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
///
/// The answer is validated before the request's state is consulted, so a malformed
/// answer to a settled request is refused as malformed.
fn decide_owner_approval(
    asked: &WireStoredPart,
    command: OwnerRunCommand,
) -> Result<ApprovalOutcome, CommandRefusal> {
    let request = &asked.payload;
    let approval_id = payload_text(request, "approvalId").unwrap_or_else(|| asked.part_id.clone());
    let decision = requested_decision(request, command)?;
    if let Some(body) = already_settled(request, &approval_id, &decision)? {
        return Ok(ApprovalOutcome::AlreadyDecided(body));
    }
    Ok(decided_outcome(request, approval_id, decision))
}

fn payload_text(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The decision a command asks for: one of the request's offered options, whose kind
/// decides it, or, when the request offered none, an allow or deny word.
fn requested_decision(
    request: &Value,
    command: OwnerRunCommand,
) -> Result<OwnerDecision, CommandRefusal> {
    let offered = request
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let (approved, selected_option_id) = if offered.is_empty() {
        (approval_word(command.decision.as_deref())?, None)
    } else {
        let (option_id, kind) = offered_option(offered, command.option_id)?;
        (
            matches!(kind, Some("allow_once" | "allow_always")),
            Some(option_id),
        )
    };
    Ok(OwnerDecision {
        approved,
        reason: command.reason,
        selected_option_id,
    })
}

/// The offered option a command names, trimmed, with its `kind`.
fn offered_option(
    offered: &[Value],
    option_id: Option<String>,
) -> Result<(String, Option<&str>), CommandRefusal> {
    let option_id = option_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or(CommandRefusal::Invalid("approval_option_id_required"))?;
    let option = offered
        .iter()
        .find(|option| option.get("optionId").and_then(Value::as_str) == Some(option_id.as_str()))
        .ok_or(CommandRefusal::Invalid("approval_option_id_not_offered"))?;
    Ok((option_id, option.get("kind").and_then(Value::as_str)))
}

/// The owner's allow and deny words, for a request that offered no options.
fn approval_word(decision: Option<&str>) -> Result<bool, CommandRefusal> {
    match decision.map(str::trim) {
        Some("allow" | "approved" | "approve") => Ok(true),
        Some("reject" | "rejected" | "deny") => Ok(false),
        _ => Err(CommandRefusal::Invalid("approval_decision_invalid")),
    }
}

/// A request its owner already settled: an expired one refuses every answer, and a
/// decided one accepts only the decision on record, reason included, and reports it
/// instead of recording it again. `None` means the request is still open.
fn already_settled(
    request: &Value,
    approval_id: &str,
    decision: &OwnerDecision,
) -> Result<Option<Value>, CommandRefusal> {
    match request.get("status").and_then(Value::as_str) {
        Some("incomplete") => Err(CommandRefusal::Conflict("approval_expired")),
        Some("complete") => {
            let recorded = OwnerDecision {
                approved: request
                    .get("approved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                reason: payload_text(request, "reason"),
                selected_option_id: payload_text(request, "selectedOptionId"),
            };
            if &recorded != decision {
                return Err(CommandRefusal::Conflict("approval_already_decided"));
            }
            Ok(Some(json!({
                "approvalId": approval_id,
                "status": "already_decided",
                "approved": recorded.approved,
                "selectedOptionId": recorded.selected_option_id,
            })))
        }
        _ => Ok(None),
    }
}

/// A first decision on an open request: the `CHAT.APPROVAL.DECIDED` payload, with the
/// decided part the owner folds over the request, and what the decision records.
fn decided_outcome(
    request: &Value,
    approval_id: String,
    decision: OwnerDecision,
) -> ApprovalOutcome {
    let tool_call_id = payload_text(request, "toolCallId").unwrap_or_default();
    let tool_name = payload_text(request, "toolName").unwrap_or_default();
    let OwnerDecision {
        approved,
        reason,
        selected_option_id,
    } = decision;
    let word = if approved { "allow" } else { "reject" };
    let (record_kind, value) = match &selected_option_id {
        Some(option_id) => ("option", option_id.clone()),
        None => ("decision", word.to_string()),
    };
    let payload = json!({
        "approvalId": approval_id,
        "toolCallId": tool_call_id,
        "decision": word,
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
    ApprovalOutcome::Decided {
        payload,
        record_kind,
        value,
    }
}

/// Commands the owner implements that this server does not model.
const UNMODELLED_OWNER_COMMANDS: &[&str] =
    &["cancel", "workspace-receipt", "client-operation-receipt"];

const RUN_MESSAGE_BYTE_LIMIT: usize = 64 * 1024;

async fn handle_run_command(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    maybe_sleep_delay(&state, true).await;
    let mut guard = state.lock().expect("server lock poisoned");
    let (idem, command) = match admit_command_request(&headers, &guard, &body) {
        Ok(admitted) => admitted,
        Err(refusal) => return refusal,
    };
    let request_sig = format!(
        "cmd:{run_id}:{}",
        serde_json::to_string(&body).unwrap_or_default()
    );
    if let Some(replayed) = replayed_command(&guard.state.idempotency_receipts, &idem, &request_sig)
    {
        return replayed;
    }
    let response = match answer_on_run(&mut guard, &run_id, &idem, command) {
        Ok(response) => response,
        Err(refusal) => return refusal,
    };
    guard
        .state
        .idempotency_receipts
        .insert(idem, (request_sig, response.clone()));
    let drop_response = std::mem::take(&mut guard.faults.drop_command_response_after_admit);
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

/// What the owner checks before it reads a command: authentication, an injected
/// refusal, the `Idempotency-Key` and the command body.
fn admit_command_request(
    headers: &HeaderMap,
    inner: &ServerInner,
    body: &Value,
) -> Result<(String, OwnerRunCommand), Response> {
    check_auth(headers, inner, true)?;
    if let Some((status, code, detail)) = &inner.faults.reject_commands_with {
        let status = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return Err(problem(status, code, detail));
    }
    let Some(idem) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
    else {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Idempotency-Key header is required.",
        ));
    };
    let command = serde_json::from_value(body.clone()).map_err(|error| {
        problem(
            StatusCode::BAD_REQUEST,
            "invalid_chat_command",
            &error.to_string(),
        )
    })?;
    Ok((idem, command))
}

/// A key already used for a command: the same command on the same run replays its
/// recorded answer, and anything else conflicts. `None` means the key is new.
fn replayed_command(
    receipts: &BTreeMap<String, (String, Value)>,
    idem: &str,
    request_sig: &str,
) -> Option<Response> {
    let (prev_sig, cached_resp) = receipts.get(idem)?;
    if prev_sig == request_sig {
        return Some((StatusCode::OK, Json(cached_resp.clone())).into_response());
    }
    Some(problem(
        StatusCode::CONFLICT,
        "chat_idempotency_conflict",
        "Idempotency-Key reused with different command payload.",
    ))
}

/// The owner's approval arms on one run: find the request the command answers, by its
/// approval id or else its tool call id, decide it, and record a first decision.
fn answer_on_run(
    inner: &mut ServerInner,
    run_id: &str,
    idem: &str,
    command: OwnerRunCommand,
) -> Result<Value, Response> {
    let Some(run) = inner.state.runs.get(run_id) else {
        return Err(CommandRefusal::NotFound.into_response());
    };
    admit_command_name(&command.command)?;
    if matches!(command.command.as_str(), "message" | "input") {
        let terminal = run.terminal;
        return record_inbound_message(inner, run_id, idem, command.text.as_deref(), terminal);
    }
    let asked = [&command.approval_id, &command.tool_call_id]
        .into_iter()
        .flatten()
        .map(|id| id.trim())
        .find(|id| !id.is_empty())
        .and_then(|id| decision_on_run(&run.events, run_id, id))
        .ok_or_else(|| CommandRefusal::NotFound.into_response())?;
    match decide_owner_approval(&asked, command).map_err(CommandRefusal::into_response)? {
        ApprovalOutcome::AlreadyDecided(body) => Ok(body),
        ApprovalOutcome::Decided {
            payload,
            record_kind,
            value,
        } => Ok(record_decision(
            inner,
            run_id,
            idem,
            payload,
            record_kind,
            value,
        )),
    }
}

/// The owner's `message`/`input` arm: accept a steering instruction for a live run as
/// `CHAT.MESSAGE.INBOUND`, delivered at the run's next checkpoint (`GWB-MM-T03`).
///
/// Matches Theorem's `chat_id("inbound", idempotency_key)` message id and its
/// `"chat-command:{idem}"` event token (`theorem_agent_stream.rs:5596-5599`).
fn record_inbound_message(
    inner: &mut ServerInner,
    run_id: &str,
    idem: &str,
    text: Option<&str>,
    run_ended: bool,
) -> Result<Value, Response> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Err(CommandRefusal::Invalid("chat_message_text_required").into_response());
    };
    if text.len() > RUN_MESSAGE_BYTE_LIMIT {
        return Err(CommandRefusal::Invalid("chat_message_too_large").into_response());
    }
    if run_ended {
        return Err(CommandRefusal::Conflict("chat_run_ended").into_response());
    }
    let digest = {
        use sha2::{Digest as _, Sha256};
        let hash = Sha256::digest(format!("{run_id}:{idem}").as_bytes());
        let mut hex = String::with_capacity(24);
        for b in &hash[..12] {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    };
    let message_id = format!("inbound_{digest}");
    let command_token = format!("chat-command:{idem}");
    let seq = inner
        .append_event(
            run_id,
            "message",
            "CHAT.MESSAGE.INBOUND",
            json!({
                "messageId": message_id,
                "text": text,
            }),
            Some(&command_token),
        )
        .expect("verified run exists");
    let event = inner.state.runs[run_id]
        .events
        .iter()
        .find(|event| event.seq == seq)
        .cloned()
        .expect("inbound event was just appended");
    Ok(serde_json::to_value(&event).unwrap_or(Value::Null))
}

/// Only the message and approval arms are modelled: the owner's other commands are not
/// implemented here, and any other name is unknown.
fn admit_command_name(name: &str) -> Result<(), Response> {
    match name {
        "message" | "input" | "approval" | "permission-response" => Ok(()),
        known if UNMODELLED_OWNER_COMMANDS.contains(&known) => Err(problem(
            StatusCode::NOT_IMPLEMENTED,
            "local_command_unmodelled",
            "The owner implements this command; the local server does not model it.",
        )),
        _ => Err(CommandRefusal::Invalid("chat_command_unknown").into_response()),
    }
}

/// Append a first decision as the run's `CHAT.APPROVAL.DECIDED` event, keep the owner's
/// record of it, and answer with that event.
fn record_decision(
    inner: &mut ServerInner,
    run_id: &str,
    idem: &str,
    mut payload: Value,
    record_kind: &'static str,
    value: String,
) -> Value {
    let request_id = payload["approvalId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if inner.faults.decided_event_omits_part
        && let Some(fields) = payload.as_object_mut()
    {
        fields.remove("part");
    }
    let seq = inner
        .append_event(
            run_id,
            "tool-call",
            "CHAT.APPROVAL.DECIDED",
            payload,
            Some(&format!("chat-command:{idem}")),
        )
        .expect("verified run exists");
    inner.state.admitted_approvals.push(AdmittedDecisionRecord {
        run_id: run_id.to_string(),
        request_id,
        kind: record_kind.into(),
        value,
        idempotency_key: idem.to_string(),
        seq,
    });
    let event = inner.state.runs[run_id]
        .events
        .iter()
        .find(|event| event.seq == seq)
        .cloned()
        .expect("the decision event was just appended");
    serde_json::to_value(&event).unwrap_or(Value::Null)
}

#[derive(Deserialize)]
struct ResolveResourceBody {
    resource: TypedResourceRef,
}

/// `POST /api/environment/v1/tools/{name}/call`: the native tool door, for the scripted
/// Pattern Language answers only. Domain refusals come back in-band, as the door returns them.
async fn handle_native_tool_call(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    maybe_sleep_delay(&state, false).await;
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, true) {
        return resp;
    }
    if name == TOOL_RESULT_FETCH_TOOL {
        return tool_result_fetch(&mut guard.pattern_language, &request);
    }
    if name != PATTERN_LANGUAGE_TOOL {
        return problem(
            StatusCode::NOT_FOUND,
            "unknown_tool",
            &format!("The local owner has no native tool {name}."),
        );
    }
    let operation = request
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let inner = &mut *guard;
    inner.pattern_language.requests.push(request.clone());
    let (ok, result, refusal) = match inner.pattern_language.answer(
        operation,
        &request,
        &inner.tenant_id,
        &inner.principal_id,
    ) {
        Ok((result, writes)) => {
            let receipt = json!({
                "service": "theorem.pattern-language/1",
                "operation": operation,
                "tenant": guard.tenant_id,
                "actor": guard.principal_id,
                "at_ms": 1,
                "request_id": uuid::Uuid::new_v4().to_string(),
                "read_only": writes.is_empty(),
                "writes": writes,
                "edges": [],
                "active_changed": false,
            });
            let body = json!({"operation": operation, "result": result, "receipt": receipt});
            (true, guard.pattern_language.budget(body), Value::Null)
        }
        Err((code, message)) => (
            false,
            json!({"error": code, "message": message}),
            json!({"code": "domain_error", "message": message, "class": "domain"}),
        ),
    };
    Json(json!({
        "schema": guard.pattern_language.envelope_schema(),
        "capability_id": "harness.design.pattern_language",
        "operation": PATTERN_LANGUAGE_TOOL,
        "ok": ok,
        "result": result,
        "refusal": refusal,
        "duration_ms": 0,
    }))
    .into_response()
}

impl ScriptedPatternLanguage {
    /// `body`, or the truncation notice the api's result budget returns in its place.
    fn budget(&mut self, body: Value) -> Value {
        let text = body.to_string();
        let Some(spill) = self.spill.filter(|spill| text.len() > spill.budget) else {
            return body;
        };
        let handle = format!("tool-blob:{}", self.stored.len() + 1);
        let digest = match spill.digest {
            SpillDigest::Correct => json!(blake3::hash(text.as_bytes()).to_hex().as_str()),
            SpillDigest::Wrong => json!(blake3::hash(b"some other answer").to_hex().as_str()),
            SpillDigest::Absent => Value::Null,
        };
        let mut notice = json!({
            "budgeted": true, "truncated": true, "spilled": true,
            "tool_name": PATTERN_LANGUAGE_TOOL, "family": "pattern_language",
            "original_bytes": text.len(), "returned_bytes": spill.budget,
            "fetch_handle": handle, "spill_digest": digest,
            "next_cursor": {"handle": handle, "offset": 0},
            "message": "Tool result stored outside the graph; use tool_result_fetch to retrieve its bytes.",
        });
        if digest.is_null() {
            notice
                .as_object_mut()
                .expect("object")
                .remove("spill_digest");
        }
        self.stored.insert(handle, text);
        notice
    }
}

/// `tool_result_fetch` over the stored answers: one page from `offset`, at most `max_bytes`
/// (and at most the script's page size), cut on a character boundary as the api cuts it.
fn tool_result_fetch(script: &mut ScriptedPatternLanguage, request: &Value) -> Response {
    let handle = request
        .get("fetch_handle")
        .or_else(|| request.get("handle"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let offset = request.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let max_bytes = request
        .get("max_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(16 * 1024) as usize;
    script.fetches.push((handle.clone(), offset));
    let schema = script.envelope_schema();
    let envelope = |ok: bool, result: Value, refusal: Value| {
        Json(json!({
            "schema": schema,
            "capability_id": Value::Null,
            "operation": TOOL_RESULT_FETCH_TOOL,
            "ok": ok,
            "result": result,
            "refusal": refusal,
            "duration_ms": 0,
        }))
        .into_response()
    };
    let Some(body) = script.stored.get(&handle) else {
        return envelope(
            false,
            Value::Null,
            json!({"code": "jsonrpc_-32602", "message": "tool result unavailable", "class": "usage"}),
        );
    };
    let page = script
        .spill
        .map_or(max_bytes, |spill| spill.page_bytes.min(max_bytes));
    let floor = |mut index: usize| {
        index = index.min(body.len());
        while index > 0 && !body.is_char_boundary(index) {
            index -= 1;
        }
        index
    };
    let start = floor(offset);
    let end = floor(start.saturating_add(page));
    envelope(
        true,
        json!({
            "fetch_handle": handle, "offset": start,
            "next_offset": (end < body.len()).then_some(end),
            "total_bytes": body.len(), "text": &body[start..end], "spilled": true,
        }),
        Value::Null,
    )
}

async fn handle_list_resource_providers(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(crate::resources::TheoremProviderCatalog {
        contract: crate::resources::RESOURCE_REFERENCE_CONTRACT.into(),
        providers: vec![crate::resources::TheoremProviderDescriptor {
            provider: "theorem-core".into(),
            kinds: vec![
                "graph-object".into(),
                "conversation".into(),
                "message".into(),
                "file".into(),
                "artifact".into(),
            ],
            operations: vec!["resolve".into(), "keep".into()],
            revisions: Some("monotonic".into()),
            change_notifications: true,
            limitations: vec![],
        }],
        connectors: vec![],
    })
    .into_response()
}

fn resolve_single_typed_resource(
    guard: &ServerInner,
    resource: &TypedResourceRef,
) -> ResolvedResource {
    if let TypedResourceRef::GraphObject { object_id, .. } = resource {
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
            return ResolvedResource {
                identity_key: format!("graph-object:{object_id}"),
                state: ResourceState::Available,
                title: Some(obj.title.clone()),
                preview: Some(Value::Object(preview)),
            };
        }
        return ResolvedResource {
            identity_key: format!("graph-object:{object_id}"),
            state: ResourceState::NotFound,
            title: None,
            preview: None,
        };
    }
    let key = match resource {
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
    ResolvedResource {
        identity_key: key,
        state: ResourceState::Available,
        title: Some("Resolved Theorem Resource".into()),
        preview: Some(Value::Object(preview)),
    }
}

async fn handle_resolve_resource(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if let Some(refs_val) = payload.get("references") {
        let locations: Vec<crate::resources::TheoremResourceLocation> =
            match serde_json::from_value(refs_val.clone()) {
                Ok(v) => v,
                Err(err) => {
                    return problem(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_references",
                        &err.to_string(),
                    );
                }
            };
        let results = locations
            .iter()
            .enumerate()
            .map(|(ix, loc)| {
                let single = resolve_single_typed_resource(&guard, &loc.resource);
                crate::resources::TheoremResolveResult {
                    index: ix as u32,
                    resolved: serde_json::to_value(&single).ok(),
                    state: single.state,
                }
            })
            .collect();
        return Json(crate::resources::TheoremResolveResponse {
            contract: crate::resources::RESOURCE_REFERENCE_CONTRACT.into(),
            results,
        })
        .into_response();
    }

    let body: ResolveResourceBody = match serde_json::from_value(payload) {
        Ok(b) => b,
        Err(err) => {
            return problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_resolve_body",
                &err.to_string(),
            );
        }
    };
    Json(resolve_single_typed_resource(&guard, &body.resource)).into_response()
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
    if expr.tenant_id.as_str() != guard.tenant_id {
        return problem(
            StatusCode::FORBIDDEN,
            "tenant_mismatch",
            &format!(
                "Figure expression tenant `{}` does not match authenticated tenant `{}`.",
                expr.tenant_id, guard.tenant_id
            ),
        );
    }
    if expr.agent_id.as_str() != agent_id {
        return problem(
            StatusCode::BAD_REQUEST,
            "agent_mismatch",
            &format!(
                "Figure expression agent `{}` does not match route agent `{agent_id}`.",
                expr.agent_id
            ),
        );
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
    Json(payload): Json<Value>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if payload.get("bodies").is_some() && payload.get("targets").is_some() {
        let create: crate::resources::TheoremXanaduCreate = match serde_json::from_value(payload) {
            Ok(c) => c,
            Err(err) => {
                return problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_xanadu_create",
                    &err.to_string(),
                );
            }
        };
        let idem_key = headers
            .get("Idempotency-Key")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        if let Some(ref k) = idem_key
            && let Some(mut existing) = guard.state.xanadu_idempotency.get(k).cloned()
        {
            existing.receipt.reused = true;
            return Json(existing).into_response();
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(1_000);
        let ann_id = format!("xan-ann-{}", uuid::Uuid::new_v4().simple());
        let record = crate::resources::TheoremXanaduAnnotation {
            schema: crate::resources::XANADU_CONTRACT.into(),
            annotation_id: ann_id.clone(),
            tenant_id: guard.tenant_id.clone(),
            author: create.author,
            motivation: Value::String(create.motivation),
            bodies: create.bodies,
            targets: create.targets,
            visibility: create.visibility,
            lifecycle: crate::resources::TheoremXanaduLifecycle::Active,
            revision: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let mutation = crate::resources::TheoremXanaduMutation {
            record: record.clone(),
            receipt: crate::resources::TheoremXanaduReceipt {
                receipt_id: format!("xan-rcpt-{}", uuid::Uuid::new_v4().simple()),
                operation: "create_annotation".into(),
                target_id: ann_id.clone(),
                revision: 1,
                reused: false,
                committed_at_ms: now_ms,
            },
        };
        guard.state.xanadu_annotations.insert(ann_id, record);
        if let Some(k) = idem_key {
            guard.state.xanadu_idempotency.insert(k, mutation.clone());
        }
        guard.flush();
        return Json(mutation).into_response();
    }

    let finding: XanaduFinding = match serde_json::from_value(payload) {
        Ok(f) => f,
        Err(err) => {
            return problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_xanadu_finding",
                &err.to_string(),
            );
        }
    };
    guard.state.xanadu_findings.push(finding.clone());
    guard.flush();
    Json(finding).into_response()
}

async fn handle_get_xanadu_annotation(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Path(annotation_id): Path<String>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    match guard.state.xanadu_annotations.get(&annotation_id) {
        Some(ann) => Json(ann.clone()).into_response(),
        None => problem(
            StatusCode::NOT_FOUND,
            "annotation_not_found",
            &format!("Xanadu annotation `{annotation_id}` not found."),
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InboundXanaduQuery {
    location: crate::resources::TheoremResourceLocation,
    #[serde(default)]
    include_retracted: bool,
}

async fn handle_inbound_xanadu_annotations(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(query): Json<InboundXanaduQuery>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let items: Vec<crate::resources::TheoremXanaduAnnotation> = guard
        .state
        .xanadu_annotations
        .values()
        .filter(|ann| {
            let active_ok = query.include_retracted
                || matches!(
                    ann.lifecycle,
                    crate::resources::TheoremXanaduLifecycle::Active
                );
            active_ok
                && ann
                    .targets
                    .iter()
                    .any(|t| t.location.resource == query.location.resource)
        })
        .cloned()
        .collect();
    Json(crate::resources::TheoremXanaduAnnotationPage {
        items,
        next_cursor: None,
    })
    .into_response()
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
        // Each route is recorded once, by its template, never with a concrete id.
        assert_eq!(
            audit.source_paths,
            vec![
                "/api/chat/v1/bootstrap",
                "/api/chat/v1/projects/:project_id/threads",
                "/api/chat/v1/threads/:thread_id/messages",
                "/api/chat/v1/runs/:run_id/events",
            ]
        );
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
