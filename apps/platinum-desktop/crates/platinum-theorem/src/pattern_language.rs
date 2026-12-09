//! Typed client for Theorem's `pattern_language` capability (SPEC-THEOREM-DESIGN-LAB-1.0
//! `PL-001`): the Design Lab calls the same registered operations an agent does, through
//! the native tool route (`POST /api/environment/v1/tools/pattern_language/call`), never
//! MCP and never a private copy of the service.
//!
//! The service answers every operation with `{operation, result, receipt}`; a refusal is
//! in-band `{error, message, remedy?}`. Both are decoded here so the Lab can show what
//! ran, what it wrote and why something was refused.

use platinum_core::design::dl;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::chat_client::{TheoremChatClient, TheoremChatError};

/// The registered dispatch name.
pub const PATTERN_LANGUAGE_TOOL: &str = "pattern_language";

/// The registered dispatch name that reads back a result the door stored instead of
/// returning (a `fetch_handle`).
pub const TOOL_RESULT_FETCH_TOOL: &str = "tool_result_fetch";

/// Bytes asked for per `tool_result_fetch` page. The server may return fewer; the client
/// follows `next_offset` until it is absent.
const SPILL_PAGE_BYTES: usize = 1024 * 1024;

/// The largest stored answer the client reads back. Pattern Language returns up to 4 MiB
/// inline, so this is room for the largest `infer` with every alternative, not a target.
pub const MAX_SPILLED_BYTES: usize = 64 * 1024 * 1024;

/// Why a Pattern Language call produced no result.
#[derive(Debug, thiserror::Error)]
pub enum PatternLanguageError {
    /// The server could not be reached, refused admission, or has no such route.
    #[error(transparent)]
    Transport(#[from] TheoremChatError),
    /// The service (or the invocation layer) refused the operation.
    #[error("Pattern Language refused {operation} ({code}): {message}")]
    Refused {
        operation: String,
        code: String,
        message: String,
        remedy: Option<String>,
    },
    /// The result was too large to return inline and was not read back: `uri` is an
    /// artifact URI (which this client has no route to read) or a `tool_result_fetch`
    /// handle whose answer is larger than [`MAX_SPILLED_BYTES`].
    #[error("the {operation} result ({bytes} bytes) was stored as {uri} instead of returned")]
    Spilled {
        operation: String,
        uri: String,
        bytes: usize,
    },
    /// The response did not have the service's shape.
    #[error("unexpected Pattern Language response: {0}")]
    Decode(String),
}

/// What one call did, as the service records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallReceipt {
    pub service: String,
    pub operation: String,
    pub tenant: String,
    pub actor: String,
    pub at_ms: i64,
    pub request_id: String,
    pub read_only: bool,
    pub writes: Vec<String>,
    pub edges: Vec<String>,
    pub active_changed: bool,
}

/// One operation's result with the receipt the service wrote for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome<T> {
    pub result: T,
    pub receipt: CallReceipt,
}

/// Device-pixel rectangle of the authorized selection within a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// An authorized capture to import as evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Capture<'a> {
    pub png: &'a [u8],
    /// Only these pixels are retained; `None` retains the whole capture.
    pub selection: Option<PixelRect>,
    /// The surface or view observed.
    pub view: String,
    /// Device pixels per logical pixel.
    pub scale: f64,
    pub scheme: dl::palette::Scheme,
    /// Role the observed surface is hypothesized to fill.
    pub role: Option<dl::Role>,
    /// The tool that produced the capture.
    pub extractor_version: String,
    /// A name for the evidence, such as the file it came from. Stored as data.
    pub title: Option<String>,
}

/// The evidence record the service stored for a capture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedEvidence {
    pub evidence_id: String,
    pub node_id: String,
    pub claim: String,
    pub content_hash: String,
    pub retained: String,
    /// Re-importing identical evidence returns the same id.
    pub already_present: bool,
}

/// One estimated design value and where it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignEstimate {
    pub name: String,
    pub value: String,
    pub origin: dl::infer::Origin,
    #[serde(default)]
    pub interval: Option<(f64, f64)>,
    pub evidence_id: String,
}

/// A program the evidence does not rule out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAlternative {
    pub label: String,
    pub program_id: String,
    pub evidence_id: String,
    pub recipe: dl::Recipe,
}

/// A design run over stored evidence: the program, its alternatives, what the evidence
/// could not identify and what would separate the alternatives. The run is persisted by
/// the service; nothing here changes an active selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignRun {
    pub subject_id: String,
    pub run_node_id: String,
    pub program_id: String,
    pub recipe: dl::Recipe,
    pub estimates: Vec<DesignEstimate>,
    pub alternatives: Vec<DesignAlternative>,
    pub unidentifiable: Vec<String>,
    pub next_evidence: Vec<String>,
    /// Share of estimates the evidence determined, divided by the number of retained
    /// alternatives plus one. A coverage measure, not a probability.
    pub determined_fraction: f64,
    #[serde(default)]
    pub failures: Vec<String>,
    #[serde(default)]
    pub limitations: Vec<String>,
}

/// The scope Platinum's workbench reads its shared design from.
pub const WORKBENCH_SCOPE: &str = "workbench";

/// A scope's active revision, as the service recorded it at activation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveSelection {
    pub scope: String,
    #[serde(default)]
    pub revision_id: Option<String>,
    #[serde(default)]
    pub program_id: Option<String>,
    pub receipt_id: String,
    pub selected_at_ms: i64,
    /// The principal whose approval was verified.
    pub approved_by: String,
}

/// A scope and its selection; `None` means nothing is selected there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopeState {
    pub scope: String,
    #[serde(default)]
    pub selection: Option<ActiveSelection>,
}

/// The program a published revision holds, read back from the service.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RevisionProgram {
    pub program_id: String,
    pub recipe: dl::Recipe,
}

/// A revision the service published. Publishing never activates it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishedRevision {
    pub revision_id: String,
    pub node_id: String,
    pub name: String,
    pub program_id: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub already_present: bool,
    pub active: bool,
    pub note: String,
}

/// What an activation selects: one revision, or the scope's explicit clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationTarget {
    Revision(String),
    Clear,
}

/// The user's approval of one proposed activation, as `activate` restates it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// The approval owner's receipt for the user's exact approval.
    pub approval_receipt_id: String,
    /// The single-use key the activation was proposed with.
    pub nonce: String,
    /// The expiry the activation was proposed with.
    pub expires_at_ms: i64,
}

/// A proposed activation waiting for the user's approval.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ProposedActivation {
    pub binding_id: String,
    /// What the user approves (an agency proposal id).
    pub approval_request_id: String,
    pub already_present: bool,
    /// The approval owner's call that approves the request.
    pub approve_with: Value,
    pub note: String,
}

/// The service's durable record of one activation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceActivationReceipt {
    pub receipt_id: String,
    pub scope: String,
    #[serde(default)]
    pub revision_id: Option<String>,
    #[serde(default)]
    pub program_id: Option<String>,
    #[serde(default)]
    pub previous_revision_id: Option<String>,
    pub approved_by: String,
    pub approval_receipt_id: String,
    pub binding_id: String,
    pub nonce: String,
    pub requested_by: String,
    pub at_ms: i64,
    /// The `propose_activation` call that undoes this one.
    pub rollback: Value,
}

/// What `activate` did. A retry of the same call returns the same receipt and writes
/// nothing (`already_applied`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Activation {
    pub receipt: ServiceActivationReceipt,
    pub receipt_node_id: String,
    pub selection_node_id: String,
    pub already_applied: bool,
    pub note: String,
}

/// An activation receipt read back, with the scope's selection now.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ReceiptReading {
    pub receipt: ServiceActivationReceipt,
    pub node_id: String,
    #[serde(default)]
    pub current: Option<ActiveSelection>,
    pub current_is_this_receipt: bool,
}

/// A part of a composition: a starter the service knows by id, or a pattern the Lab
/// holds, sent whole.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PatternRef {
    Starter { id: String },
    Inline { pattern: Box<dl::pattern::Pattern> },
}

/// A pattern the service composed and saved (`compose`): its exact version, the versions
/// it was built from, and its namespaced parameters. Saving it activates nothing.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ComposedPattern {
    pub pattern: dl::pattern::Pattern,
    pub content_id: String,
    pub node_id: String,
    pub head_node_id: String,
    /// Each part's id and content id, in application order.
    pub depends_on: Vec<(String, String)>,
    pub params: Vec<String>,
    pub applies_to: std::collections::BTreeSet<dl::Role>,
}

/// The program an operation reads: the Calm library program, a scope's active revision, a
/// published revision, an open preview, or a program the Lab holds, sent whole.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProgramTarget {
    Calm,
    Active { scope: String },
    Revision { revision_id: String },
    Preview { preview_id: String },
    Inline { recipe: Box<dl::Recipe> },
}

/// Which program the service read for a target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetRef {
    pub kind: String,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub revision_id: Option<String>,
    pub program_id: String,
}

/// What a validation claim is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Structural,
    Mathematical,
    Accessibility,
    Rendered,
    Interaction,
    Performance,
}

/// One claim's outcome. Pending and unsupported claims did not pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    Passed,
    Failed,
    Pending,
    Unsupported,
}

/// One check the service ran (or could not run) on a program.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub kind: ClaimKind,
    pub check: String,
    pub consumer: String,
    pub status: ClaimStatus,
    #[serde(default)]
    pub subject: Option<String>,
    pub detail: String,
    #[serde(default)]
    pub measured: Option<Value>,
}

/// Claims of one kind, by status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCounts {
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub unsupported: usize,
}

/// What `validate` found: every claim with its own status and the counts by kind. There is
/// no aggregate score.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ValidationReport {
    pub target: TargetRef,
    pub program_id: String,
    pub claims: Vec<Claim>,
    pub summary: std::collections::BTreeMap<ClaimKind, ClaimCounts>,
    pub note: String,
}

/// A node present in only one program, or with a different operator.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct NodeChange {
    pub node: String,
    #[serde(default)]
    pub a_op: Option<String>,
    #[serde(default)]
    pub b_op: Option<String>,
}

/// A parameter that differs, with the roles it affects.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ParamChange {
    pub node: String,
    pub param: String,
    #[serde(default)]
    pub a: Option<dl::graph::ParamValue>,
    #[serde(default)]
    pub b: Option<dl::graph::ParamValue>,
    pub affects: std::collections::BTreeSet<dl::Role>,
}

/// A resolved role field that differs.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RoleChange {
    pub role: dl::Role,
    pub field: String,
    pub a: Value,
    pub b: Value,
}

/// A palette color that differs.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ColorChange {
    pub palette: String,
    pub scheme: dl::palette::Scheme,
    pub role: dl::palette::ColorRole,
    pub a: String,
    pub b: String,
}

/// The two programs rendered by the same renderer and measured against each other.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct VisualDifference {
    pub renderer: String,
    pub a_content_id: String,
    pub b_content_id: String,
    pub pixels: dl::raster::Diff,
    /// Absent when either side's render shows no surface the feature measure can find;
    /// `limitations` then names the side and the reason.
    #[serde(default)]
    pub features: Option<dl::infer::FeatureComparison>,
    #[serde(default)]
    pub limitations: Vec<String>,
}

/// What `compare` explained about two programs. Nothing in it ranks one side above the
/// other.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Comparison {
    pub a: TargetRef,
    pub b: TargetRef,
    pub same_program: bool,
    pub nodes: Vec<NodeChange>,
    pub params: Vec<ParamChange>,
    pub pins_only_in_a: Vec<dl::recipe::PinRecord>,
    pub pins_only_in_b: Vec<dl::recipe::PinRecord>,
    pub roles: Vec<RoleChange>,
    pub colors: Vec<ColorChange>,
    pub visual: VisualDifference,
    pub note: String,
}

/// Whether a preview is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewStatus {
    Open,
    Cancelled,
}

/// A preview the service staged (`preview`) or closed (`cancel_preview`). A preview selects
/// nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StagedPreview {
    pub preview_id: String,
    pub node_id: String,
    pub scope: String,
    /// The whole workbench, which is never implied; otherwise the specimen only.
    pub workbench: bool,
    pub presentation: String,
    /// The scope's active revision the preview was made against.
    #[serde(default)]
    pub base_revision_id: Option<String>,
    pub program_id: String,
    pub status: PreviewStatus,
    pub note: String,
}

/// `inspect` for a scope; only the scope's state is decoded.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ScopeInspection {
    #[serde(default)]
    scope: Option<ScopeState>,
}

/// The Pattern Language operations the Design Lab uses, over one Theorem environment.
#[derive(Clone)]
pub struct PatternLanguageClient {
    client: TheoremChatClient,
}

impl PatternLanguageClient {
    pub fn new(client: TheoremChatClient) -> Self {
        Self { client }
    }

    /// Run one operation. `request` is the service's wire form: an object whose
    /// `operation` field names the operation and whose other fields are its arguments.
    pub async fn call<T: DeserializeOwned>(
        &self,
        request: &Value,
    ) -> Result<Outcome<T>, PatternLanguageError> {
        let requested = request
            .get("operation")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let envelope = self
            .client
            .call_native_tool(PATTERN_LANGUAGE_TOOL, request)
            .await?;
        // Over the tool's inline budget the door stores the answer and returns a handle;
        // read it back so a large answer is still the service's answer.
        if envelope.ok
            && let Some(notice) = envelope.result.as_ref().and_then(spill_notice)
        {
            let body = self.read_spilled(&requested, notice).await?;
            return decode_body(&requested, body);
        }
        decode_outcome(&requested, envelope)
    }

    /// Read a stored answer back through `tool_result_fetch`, page by page, and check it is
    /// the answer the notice described: the same length and, when the server stamped one,
    /// the same BLAKE3 digest.
    async fn read_spilled(
        &self,
        operation: &str,
        notice: SpillNotice,
    ) -> Result<Value, PatternLanguageError> {
        if notice.bytes > MAX_SPILLED_BYTES {
            return Err(PatternLanguageError::Spilled {
                operation: operation.to_string(),
                uri: notice.handle,
                bytes: notice.bytes,
            });
        }
        let corrupt = |why: String| {
            PatternLanguageError::Decode(format!(
                "the stored {operation} result {} {why}",
                notice.handle
            ))
        };
        let mut text = String::with_capacity(notice.bytes);
        loop {
            let offset = text.len();
            let envelope = self
                .client
                .call_native_tool(
                    TOOL_RESULT_FETCH_TOOL,
                    &json!({
                        "fetch_handle": notice.handle,
                        "offset": offset,
                        "max_bytes": SPILL_PAGE_BYTES,
                    }),
                )
                .await?;
            let page = decode_page(envelope)?;
            if page.fetch_handle != notice.handle || page.offset != offset {
                return Err(corrupt(format!(
                    "came back as {} at offset {} when offset {offset} was asked for",
                    page.fetch_handle, page.offset
                )));
            }
            if page.total_bytes != notice.bytes {
                return Err(corrupt(format!(
                    "holds {} bytes, but the notice said {}",
                    page.total_bytes, notice.bytes
                )));
            }
            text.push_str(&page.text);
            match page.next_offset {
                None => break,
                // A page smaller than the character at `offset` comes back empty; asking
                // again would ask for the same page forever.
                Some(next) if page.text.is_empty() => {
                    return Err(corrupt(format!(
                        "returned no bytes at offset {offset} (next offset {next})"
                    )));
                }
                Some(next) if next == text.len() && next < notice.bytes => {}
                Some(next) => {
                    return Err(corrupt(format!(
                        "named offset {next} after {} bytes were read",
                        text.len()
                    )));
                }
            }
        }
        if text.len() != notice.bytes {
            return Err(corrupt(format!(
                "read back {} of {} bytes",
                text.len(),
                notice.bytes
            )));
        }
        if let Some(digest) = &notice.digest {
            let actual = blake3::hash(text.as_bytes()).to_hex();
            if actual.as_str() != digest {
                return Err(corrupt(format!(
                    "has digest {actual}, but the notice said {digest}"
                )));
            }
        }
        serde_json::from_str(&text).map_err(|e| corrupt(format!("is not JSON: {e}")))
    }

    /// Import an authorized capture as evidence (`import_evidence`). Only the selection's
    /// pixels are retained by the service.
    pub async fn import_capture(
        &self,
        capture: &Capture<'_>,
    ) -> Result<Outcome<ImportedEvidence>, PatternLanguageError> {
        self.call(&import_request(capture)).await
    }

    /// Infer a design program for `subject` from stored evidence (`infer`).
    pub async fn infer(
        &self,
        evidence: &[String],
        subject: &str,
        role: Option<dl::Role>,
    ) -> Result<Outcome<DesignRun>, PatternLanguageError> {
        let mut request = json!({
            "operation": "infer",
            "evidence": evidence,
            "subject": subject,
        });
        if let Some(role) = role {
            request["role"] = serde_json::to_value(role)
                .map_err(|e| PatternLanguageError::Decode(e.to_string()))?;
        }
        self.call(&request).await
    }

    /// The scope's selection (`inspect` with only a scope).
    pub async fn scope_state(
        &self,
        scope: &str,
    ) -> Result<Outcome<ScopeState>, PatternLanguageError> {
        let outcome: Outcome<ScopeInspection> = self.call(&scope_request(scope)).await?;
        let state = outcome.result.scope.ok_or_else(|| {
            PatternLanguageError::Decode(format!("inspect answered without the {scope} scope"))
        })?;
        Ok(Outcome {
            result: state,
            receipt: outcome.receipt,
        })
    }

    /// The program a published revision holds (`generate` on the revision with nothing
    /// applied, which reads it unchanged).
    pub async fn revision_program(
        &self,
        revision_id: &str,
    ) -> Result<Outcome<RevisionProgram>, PatternLanguageError> {
        self.call(&revision_request(revision_id)).await
    }

    /// Publish `recipe` as an immutable named revision (`publish`). It stays inactive.
    pub async fn publish(
        &self,
        name: &str,
        recipe: &dl::Recipe,
        parent: Option<&str>,
    ) -> Result<Outcome<PublishedRevision>, PatternLanguageError> {
        self.call(&publish_request(name, recipe, parent)).await
    }

    /// Ask the user to approve one exact activation (`propose_activation`).
    pub async fn propose_activation(
        &self,
        scope: &str,
        target: &ActivationTarget,
        expected_base: Option<&str>,
        nonce: &str,
        expires_at_ms: i64,
    ) -> Result<Outcome<ProposedActivation>, PatternLanguageError> {
        self.call(&propose_activation_request(
            scope,
            target,
            expected_base,
            nonce,
            expires_at_ms,
        ))
        .await
    }

    /// Make the approved activation (`activate`): the same scope, target and base as the
    /// proposal, with the user's approval.
    pub async fn activate(
        &self,
        scope: &str,
        target: &ActivationTarget,
        expected_base: Option<&str>,
        approval: &Approval,
    ) -> Result<Outcome<Activation>, PatternLanguageError> {
        self.call(&activate_request(scope, target, expected_base, approval))
            .await
    }

    /// Read an activation receipt and the scope's selection now (`read_receipt`).
    pub async fn read_receipt(
        &self,
        receipt_id: &str,
    ) -> Result<Outcome<ReceiptReading>, PatternLanguageError> {
        self.call(&json!({"operation": "read_receipt", "receipt_id": receipt_id}))
            .await
    }

    /// Compose `parts`, in order, into a new named pattern and save it (`compose`).
    pub async fn compose(
        &self,
        id: &str,
        name: &str,
        context: &str,
        parts: &[PatternRef],
    ) -> Result<Outcome<ComposedPattern>, PatternLanguageError> {
        self.call(&compose_request(id, name, context, parts)).await
    }

    /// Check `target` by claim kind (`validate`). Reads only.
    pub async fn validate(
        &self,
        target: &ProgramTarget,
    ) -> Result<Outcome<ValidationReport>, PatternLanguageError> {
        self.call(&validate_request(target)).await
    }

    /// Explain how `b` differs from `a` (`compare`). Reads only.
    pub async fn compare(
        &self,
        a: &ProgramTarget,
        b: &ProgramTarget,
    ) -> Result<Outcome<Comparison>, PatternLanguageError> {
        self.call(&compare_request(a, b)).await
    }

    /// Stage `target` as a preview of `scope` against its current revision (`preview`).
    /// It selects nothing; `workbench` asks for the whole workbench instead of the specimen.
    pub async fn preview(
        &self,
        scope: &str,
        target: &ProgramTarget,
        expected_base: Option<&str>,
        workbench: bool,
    ) -> Result<Outcome<StagedPreview>, PatternLanguageError> {
        self.call(&preview_request(scope, target, expected_base, workbench))
            .await
    }

    /// Close a preview (`cancel_preview`). The scope's selection is not touched.
    pub async fn cancel_preview(
        &self,
        preview_id: &str,
    ) -> Result<Outcome<StagedPreview>, PatternLanguageError> {
        self.call(&cancel_preview_request(preview_id)).await
    }
}

/// The `validate` request.
pub fn validate_request(target: &ProgramTarget) -> Value {
    json!({"operation": "validate", "target": target})
}

/// The `compare` request.
pub fn compare_request(a: &ProgramTarget, b: &ProgramTarget) -> Value {
    json!({"operation": "compare", "a": a, "b": b})
}

/// The `preview` request. `workbench` is sent only when asked for, as the service never
/// implies it.
pub fn preview_request(
    scope: &str,
    target: &ProgramTarget,
    expected_base: Option<&str>,
    workbench: bool,
) -> Value {
    let mut request = json!({"operation": "preview", "scope": scope, "target": target});
    if let Some(base) = expected_base {
        request["expected_base"] = json!(base);
    }
    if workbench {
        request["workbench"] = json!(true);
    }
    request
}

/// The `cancel_preview` request.
pub fn cancel_preview_request(preview_id: &str) -> Value {
    json!({"operation": "cancel_preview", "preview_id": preview_id})
}

/// The `inspect` request for a scope's selection.
pub fn scope_request(scope: &str) -> Value {
    json!({"operation": "inspect", "scope": scope})
}

/// The `generate` request that reads a revision's program unchanged.
pub fn revision_request(revision_id: &str) -> Value {
    json!({
        "operation": "generate",
        "base": {"kind": "revision", "revision_id": revision_id},
    })
}

/// The `publish` request for a program the Lab holds.
pub fn publish_request(name: &str, recipe: &dl::Recipe, parent: Option<&str>) -> Value {
    let mut request = json!({
        "operation": "publish",
        "name": name,
        "target": {"kind": "inline", "recipe": recipe},
    });
    if let Some(parent) = parent {
        request["parent"] = json!(parent);
    }
    request
}

/// The fields an activation and its proposal share: scope, target and base.
fn activation_fields(
    operation: &str,
    scope: &str,
    target: &ActivationTarget,
    expected_base: Option<&str>,
) -> Value {
    let mut request = json!({"operation": operation, "scope": scope});
    match target {
        ActivationTarget::Revision(id) => request["revision_id"] = json!(id),
        ActivationTarget::Clear => request["clear"] = json!(true),
    }
    if let Some(base) = expected_base {
        request["expected_base"] = json!(base);
    }
    request
}

/// The `propose_activation` request.
pub fn propose_activation_request(
    scope: &str,
    target: &ActivationTarget,
    expected_base: Option<&str>,
    nonce: &str,
    expires_at_ms: i64,
) -> Value {
    let mut request = activation_fields("propose_activation", scope, target, expected_base);
    request["nonce"] = json!(nonce);
    request["expires_at_ms"] = json!(expires_at_ms);
    request
}

/// The `activate` request.
pub fn activate_request(
    scope: &str,
    target: &ActivationTarget,
    expected_base: Option<&str>,
    approval: &Approval,
) -> Value {
    let mut request = activation_fields("activate", scope, target, expected_base);
    request["approval"] = json!(approval);
    request
}

/// The `compose` request.
pub fn compose_request(id: &str, name: &str, context: &str, parts: &[PatternRef]) -> Value {
    json!({
        "operation": "compose",
        "id": id,
        "name": name,
        "context": context,
        "parts": parts,
    })
}

/// The `import_evidence` request for a capture.
pub fn import_request(capture: &Capture<'_>) -> Value {
    use base64::Engine as _;
    let mut source = json!({
        "kind": "png",
        "data_base64": base64::engine::general_purpose::STANDARD.encode(capture.png),
    });
    if let Some(selection) = capture.selection {
        source["selection"] = json!(selection);
    }
    let mut observation = json!({
        "view": capture.view,
        "scale": capture.scale,
        "scheme": capture.scheme,
        "extractor_version": capture.extractor_version,
    });
    if let Some(role) = capture.role {
        observation["role"] = json!(role);
    }
    let mut request = json!({
        "operation": "import_evidence",
        "source": source,
        "observation": observation,
    });
    if let Some(title) = &capture.title {
        request["title"] = json!(title);
    }
    request
}

/// Where the door put an answer too large to return inline.
#[derive(Debug, Clone, PartialEq)]
struct SpillNotice {
    handle: String,
    /// The stored answer's length (`original_bytes`).
    bytes: usize,
    /// The stored answer's BLAKE3 digest, hex (`spill_digest`), when the server stamped one.
    digest: Option<String>,
}

/// The truncation notice the api's result budget returns in place of an answer, if
/// `body` is one.
fn spill_notice(body: &Value) -> Option<SpillNotice> {
    if body.get("truncated").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let handle = body.get("fetch_handle").and_then(Value::as_str)?;
    let bytes = body
        .get("original_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(SpillNotice {
        handle: handle.to_string(),
        bytes: usize::try_from(bytes).unwrap_or(usize::MAX),
        digest: body
            .get("spill_digest")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// One page of a stored answer, as `tool_result_fetch` returns it.
#[derive(Debug, Deserialize)]
struct FetchedPage {
    fetch_handle: String,
    offset: usize,
    #[serde(default)]
    next_offset: Option<usize>,
    total_bytes: usize,
    text: String,
}

fn decode_page(
    envelope: crate::chat_client::WireNativeInvocation,
) -> Result<FetchedPage, PatternLanguageError> {
    if !envelope.ok {
        let (code, message) = envelope
            .refusal
            .map(|r| (r.code, r.message))
            .unwrap_or_else(|| ("refused".into(), "no reason given".into()));
        return Err(PatternLanguageError::Refused {
            operation: TOOL_RESULT_FETCH_TOOL.to_string(),
            code,
            message,
            remedy: None,
        });
    }
    serde_json::from_value(envelope.result.unwrap_or(Value::Null))
        .map_err(|e| PatternLanguageError::Decode(format!("{TOOL_RESULT_FETCH_TOOL} page: {e}")))
}

/// Decode the invocation envelope into the service's `{operation, result, receipt}`.
/// An answer stored behind a `fetch_handle` is [`PatternLanguageError::Spilled`] here;
/// [`PatternLanguageClient::call`] reads it back instead.
pub fn decode_outcome<T: DeserializeOwned>(
    requested: &str,
    envelope: crate::chat_client::WireNativeInvocation,
) -> Result<Outcome<T>, PatternLanguageError> {
    if let Some(artifact) = envelope.artifact {
        return Err(PatternLanguageError::Spilled {
            operation: requested.to_string(),
            uri: artifact.uri,
            bytes: artifact.bytes,
        });
    }
    if !envelope.ok {
        // The service's in-band body names the error; the invocation layer's refusal is
        // the fallback (for example a scope refusal before the service ran).
        let body = envelope.result.unwrap_or(Value::Null);
        let field = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_string);
        let (code, message) = match (field("error"), field("message")) {
            (Some(code), Some(message)) => (code, message),
            _ => envelope
                .refusal
                .map(|r| (r.code, r.message))
                .unwrap_or_else(|| ("refused".into(), "no reason given".into())),
        };
        return Err(PatternLanguageError::Refused {
            operation: requested.to_string(),
            code,
            message,
            remedy: field("remedy"),
        });
    }
    let body = envelope
        .result
        .ok_or_else(|| PatternLanguageError::Decode("no result".into()))?;
    // Over the tool's inline budget, the door returns a truncation notice with a
    // `tool_result_fetch` handle in place of the service's answer.
    if let Some(notice) = spill_notice(&body) {
        return Err(PatternLanguageError::Spilled {
            operation: requested.to_string(),
            uri: notice.handle,
            bytes: notice.bytes,
        });
    }
    decode_body(requested, body)
}

/// Decode the service's own `{operation, result, receipt}` body.
fn decode_body<T: DeserializeOwned>(
    requested: &str,
    body: Value,
) -> Result<Outcome<T>, PatternLanguageError> {
    let operation = body.get("operation").and_then(Value::as_str);
    if operation != Some(requested) {
        return Err(PatternLanguageError::Decode(format!(
            "asked for {requested}, the service answered {operation:?}"
        )));
    }
    let result = serde_json::from_value(body.get("result").cloned().unwrap_or(Value::Null))
        .map_err(|e| PatternLanguageError::Decode(format!("{requested} result: {e}")))?;
    let receipt = serde_json::from_value(body.get("receipt").cloned().unwrap_or(Value::Null))
        .map_err(|e| PatternLanguageError::Decode(format!("{requested} receipt: {e}")))?;
    Ok(Outcome { result, receipt })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_client::{NATIVE_INVOKE_SCHEMA, WireInvokeRefusal, WireNativeInvocation};

    fn envelope(ok: bool, result: Value) -> WireNativeInvocation {
        WireNativeInvocation {
            schema: NATIVE_INVOKE_SCHEMA.into(),
            capability_id: Some("harness.design.pattern_language".into()),
            operation: PATTERN_LANGUAGE_TOOL.into(),
            ok,
            result: Some(result),
            content_text: None,
            receipt: None,
            refusal: (!ok).then(|| WireInvokeRefusal {
                code: "domain_error".into(),
                message: "refused".into(),
                class: "domain".into(),
                data: None,
            }),
            artifact: None,
            duration_ms: 3,
        }
    }

    fn receipt(operation: &str) -> Value {
        json!({
            "service": "theorem.pattern-language/1", "operation": operation,
            "tenant": "t", "actor": "a", "at_ms": 1, "request_id": "r",
            "permission": "evidence", "read_only": false,
            "writes": ["pattern-language:t:evidence:e1"], "edges": [], "active_changed": false,
        })
    }

    #[test]
    fn the_import_request_is_the_service_wire_form() {
        let capture = Capture {
            png: &[1, 2, 3],
            selection: Some(PixelRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }),
            view: "composer".into(),
            scale: 2.0,
            scheme: dl::palette::Scheme::Dark,
            role: Some(dl::Role::Composer),
            extractor_version: "platinum-design-lab/1".into(),
            title: Some("composer.png".into()),
        };
        let request = import_request(&capture);
        assert_eq!(
            request,
            json!({
                "operation": "import_evidence",
                "source": {
                    "kind": "png", "data_base64": "AQID",
                    "selection": {"x": 1, "y": 2, "width": 3, "height": 4},
                },
                "observation": {
                    "view": "composer", "scale": 2.0, "scheme": "dark",
                    "extractor_version": "platinum-design-lab/1", "role": "composer",
                },
                "title": "composer.png",
            })
        );
    }

    #[test]
    fn a_result_decodes_with_its_receipt() {
        let body = json!({
            "operation": "import_evidence",
            "result": {
                "evidence_id": "e1", "node_id": "pattern-language:t:evidence:e1",
                "claim": "observed", "content_hash": "sha256:00", "retained": "selection",
                "already_present": false, "observation": {}, "inert_text": [],
            },
            "receipt": receipt("import_evidence"),
        });
        let outcome: Outcome<ImportedEvidence> =
            decode_outcome("import_evidence", envelope(true, body)).unwrap();
        assert_eq!(outcome.result.evidence_id, "e1");
        assert_eq!(outcome.receipt.writes, ["pattern-language:t:evidence:e1"]);
        assert!(!outcome.receipt.active_changed);
    }

    #[test]
    fn an_in_band_refusal_names_the_service_error_and_remedy() {
        let body = json!({
            "error": "unauthorized_scope",
            "message": "import_evidence needs the evidence permission",
            "remedy": "grant graph:write",
        });
        let err = decode_outcome::<ImportedEvidence>("import_evidence", envelope(false, body))
            .unwrap_err();
        match err {
            PatternLanguageError::Refused { code, remedy, .. } => {
                assert_eq!(code, "unauthorized_scope");
                assert_eq!(remedy.as_deref(), Some("grant graph:write"));
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn an_answer_for_another_operation_is_not_accepted() {
        let body = json!({"operation": "inspect", "result": {}, "receipt": receipt("inspect")});
        let err = decode_outcome::<Value>("infer", envelope(true, body)).unwrap_err();
        assert!(matches!(err, PatternLanguageError::Decode(_)), "{err:?}");
    }

    /// Each lifecycle request names exactly the service's fields (`deny_unknown_fields` on
    /// every argument struct refuses anything else).
    #[test]
    fn the_lifecycle_requests_are_the_service_wire_forms() {
        assert_eq!(
            scope_request(WORKBENCH_SCOPE),
            json!({"operation": "inspect", "scope": "workbench"})
        );
        assert_eq!(
            revision_request("rev1"),
            json!({"operation": "generate", "base": {"kind": "revision", "revision_id": "rev1"}})
        );
        let recipe = dl::Recipe::calm();
        assert_eq!(
            publish_request("Calm", &recipe, Some("rev0")),
            json!({
                "operation": "publish", "name": "Calm",
                "target": {"kind": "inline", "recipe": serde_json::to_value(&recipe).unwrap()},
                "parent": "rev0",
            })
        );
        let target = ActivationTarget::Revision("rev1".into());
        assert_eq!(
            propose_activation_request("workbench", &target, Some("rev0"), "n1", 9),
            json!({
                "operation": "propose_activation", "scope": "workbench", "revision_id": "rev1",
                "expected_base": "rev0", "nonce": "n1", "expires_at_ms": 9,
            })
        );
        assert_eq!(
            propose_activation_request("workbench", &ActivationTarget::Clear, None, "n2", 9),
            json!({
                "operation": "propose_activation", "scope": "workbench", "clear": true,
                "nonce": "n2", "expires_at_ms": 9,
            })
        );
        let approval = Approval {
            approval_receipt_id: "agency-approval:a".into(),
            nonce: "n1".into(),
            expires_at_ms: 9,
        };
        assert_eq!(
            activate_request("workbench", &target, Some("rev0"), &approval),
            json!({
                "operation": "activate", "scope": "workbench", "revision_id": "rev1",
                "expected_base": "rev0",
                "approval": {"approval_receipt_id": "agency-approval:a", "nonce": "n1", "expires_at_ms": 9},
            })
        );
        let raised = dl::pattern::starter("raised-functional-surface").unwrap();
        assert_eq!(
            compose_request(
                "lab-pair",
                "Lab pair",
                "Rows and the composer.",
                &[
                    PatternRef::Starter {
                        id: "related-corners".into()
                    },
                    PatternRef::Inline {
                        pattern: Box::new(raised.clone())
                    },
                ],
            ),
            json!({
                "operation": "compose", "id": "lab-pair", "name": "Lab pair",
                "context": "Rows and the composer.",
                "parts": [
                    {"kind": "starter", "id": "related-corners"},
                    {"kind": "inline", "pattern": serde_json::to_value(&raised).unwrap()},
                ],
            })
        );
    }

    fn service_receipt() -> Value {
        json!({
            "receipt_id": "r1", "scope": "workbench", "revision_id": "rev1", "program_id": "p1",
            "previous_revision_id": "rev0", "approved_by": "user:travis",
            "approval_receipt_id": "agency-approval:a", "binding_id": "b1", "nonce": "n1",
            "requested_by": "platinum", "at_ms": 7,
            "rollback": {"operation": "propose_activation", "scope": "workbench", "revision_id": "rev0"},
        })
    }

    #[test]
    fn an_activation_and_its_receipt_reading_decode() {
        let body = json!({
            "operation": "activate",
            "result": {
                "receipt": service_receipt(),
                "receipt_node_id": "pattern-language:t:activation:r1",
                "selection_node_id": "pattern-language:t:selection:workbench",
                "already_applied": false,
                "note": "the scope now selects rev1",
            },
            "receipt": receipt("activate"),
        });
        let outcome: Outcome<Activation> =
            decode_outcome("activate", envelope(true, body)).unwrap();
        assert_eq!(outcome.result.receipt.approved_by, "user:travis");
        assert_eq!(
            outcome.result.receipt.previous_revision_id.as_deref(),
            Some("rev0")
        );
        assert!(!outcome.result.already_applied);

        let body = json!({
            "operation": "read_receipt",
            "result": {
                "receipt": service_receipt(),
                "node_id": "pattern-language:t:activation:r1",
                "current": {
                    "scope": "workbench", "revision_id": "rev2", "program_id": "p2",
                    "receipt_id": "r2", "selected_at_ms": 8, "approved_by": "user:travis",
                },
                "current_is_this_receipt": false,
            },
            "receipt": receipt("read_receipt"),
        });
        let outcome: Outcome<ReceiptReading> =
            decode_outcome("read_receipt", envelope(true, body)).unwrap();
        assert_eq!(
            outcome.result.current.unwrap().revision_id.as_deref(),
            Some("rev2")
        );
        assert!(!outcome.result.current_is_this_receipt);
    }

    #[test]
    fn a_scope_decodes_with_or_without_a_selection() {
        let inspected = |scope: Value| {
            let body = json!({
                "operation": "inspect",
                "result": {"scope": scope, "program": {"name": "ignored"}},
                "receipt": receipt("inspect"),
            });
            decode_outcome::<ScopeInspection>("inspect", envelope(true, body))
                .unwrap()
                .result
                .scope
                .unwrap()
        };
        assert_eq!(
            inspected(json!({"scope": "workbench"})).selection,
            None,
            "nothing selected"
        );
        let selected = inspected(json!({
            "scope": "workbench",
            "selection": {
                "scope": "workbench", "revision_id": "rev1", "program_id": "p1",
                "receipt_id": "r1", "selected_at_ms": 7, "approved_by": "user:travis",
            },
        }))
        .selection
        .unwrap();
        assert_eq!(
            (
                selected.revision_id.as_deref(),
                selected.program_id.as_deref()
            ),
            (Some("rev1"), Some("p1"))
        );
    }

    /// `generate` answers with much more than the program; only the program is read.
    #[test]
    fn a_revision_program_is_read_from_a_generate_answer() {
        let recipe = dl::Recipe::calm();
        let body = json!({
            "operation": "generate",
            "result": {
                "base": {"kind": "revision", "revision_id": "rev1"},
                "stages": [], "lineage": [], "diagnostics": [],
                "recipe": recipe, "program_id": "p1", "design_ir_bytes": 10,
                "bundle_id": "b", "web": {}, "terminal": {}, "preview": {},
            },
            "receipt": receipt("generate"),
        });
        let program: RevisionProgram = decode_outcome("generate", envelope(true, body))
            .unwrap()
            .result;
        assert_eq!(program.program_id, "p1");
        assert_eq!(program.recipe, recipe);
    }

    /// The structured content the api's result budget emits for a spilled result.
    #[test]
    fn a_result_over_the_inline_budget_names_its_fetch_handle() {
        let body = json!({
            "budgeted": true, "truncated": true, "spilled": true,
            "tool_name": "pattern_language", "family": "pattern_language",
            "original_bytes": 5_000_000, "returned_bytes": 4096,
            "fetch_handle": "tool-result:abc", "spill_digest": "00",
            "next_cursor": {"handle": "tool-result:abc", "offset": 0},
            "message": "Tool result stored outside the graph; use tool_result_fetch to retrieve its bytes.",
        });
        match decode_outcome::<Value>("infer", envelope(true, body)).unwrap_err() {
            PatternLanguageError::Spilled {
                operation,
                uri,
                bytes,
            } => {
                assert_eq!(
                    (operation.as_str(), uri.as_str(), bytes),
                    ("infer", "tool-result:abc", 5_000_000)
                );
            }
            other => panic!("expected a spill, got {other:?}"),
        }
    }
}
