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
    /// The result was too large to return inline. `uri` is the artifact URI or the
    /// `tool_result_fetch` handle that holds it.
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
        decode_outcome(&requested, envelope)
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

/// Decode the invocation envelope into the service's `{operation, result, receipt}`.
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
    if body.get("truncated").and_then(Value::as_bool) == Some(true)
        && let Some(handle) = body.get("fetch_handle").and_then(Value::as_str)
    {
        let bytes = body
            .get("original_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Err(PatternLanguageError::Spilled {
            operation: requested.to_string(),
            uri: handle.to_string(),
            bytes: usize::try_from(bytes).unwrap_or(usize::MAX),
        });
    }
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
    use crate::chat_client::{WireInvokeRefusal, WireNativeInvocation};

    fn envelope(ok: bool, result: Value) -> WireNativeInvocation {
        WireNativeInvocation {
            schema: "theorem.native-invoke/1".into(),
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
