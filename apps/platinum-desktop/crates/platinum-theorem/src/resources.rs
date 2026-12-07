//! Typed `/api/resources/v1` (`theorem.resource-ref/1`), `/api/agents/v1`,
//! `/api/xanadu/v1`, and `/api/responsibilities/v1` client contracts
//! (`PTD-009`, `PTD-025`, `TR-PTL-14`, `TR-PTL-20`–`TR-PTL-22`).

use platinum_core::browser::KeepProvenanceRecord;
use platinum_core::identity::{AgentId, FigureExpressionRecord, ObjectRevision, ResponsibilityId};
use platinum_core::ids::{RequestId, ResourceRef, ThreadId};
use platinum_core::xanadu::{
    MaintainedResponsibility, ResponsibilityInputBasis, ResponsibilityPublicationReceipt,
    XanaduFinding,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Canonical resource reference contract identifier from Theorem `origin/main`.
pub const RESOURCE_REFERENCE_CONTRACT: &str = "theorem.resource-ref/1";

/// Public wire state for resolved resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceState {
    Available,
    Deleted,
    NotFound,
    Unsupported,
    Unavailable,
}

/// Typed `ResourceRef` matching `theorem-surface-contracts/src/resource_api.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TypedResourceRef {
    File {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        path: String,
    },
    Artifact {
        #[serde(rename = "artifactId")]
        artifact_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    Message {
        #[serde(rename = "threadId")]
        thread_id: String,
        #[serde(rename = "messageId")]
        message_id: String,
    },
    Run {
        #[serde(rename = "runId")]
        run_id: String,
    },
    GraphObject {
        #[serde(rename = "objectId")]
        object_id: String,
        #[serde(
            rename = "objectType",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        object_type: Option<String>,
    },
    Record {
        #[serde(rename = "objectType")]
        object_type: String,
        #[serde(rename = "objectId")]
        object_id: String,
    },
    WorkItem {
        #[serde(rename = "itemId")]
        item_id: String,
    },
    WorkProject {
        #[serde(rename = "projectId")]
        project_id: String,
    },
    Conversation {
        #[serde(rename = "threadId")]
        thread_id: String,
    },
    Extension {
        namespace: String,
        #[serde(rename = "resourceType")]
        resource_type: String,
        id: String,
    },
}

/// Result of resolving a resource through `/api/resources/v1/resolve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedResource {
    pub identity_key: String,
    pub state: ResourceState,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub preview: Option<Value>,
}

/// Canonical durable Theorem object stored and versioned by the owner (`TR-PTL-14`, `TR-PTL-20`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalObjectRecord {
    pub object_id: String,
    pub resource_ref: ResourceRef,
    pub typed_ref: TypedResourceRef,
    pub title: String,
    pub body: String,
    pub revision: ObjectRevision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<KeepProvenanceRecord>,
    #[serde(default)]
    pub parameters: Value,
    pub updated_at_ms: u64,
}

/// Authoritative owner receipt returned by `POST /api/resources/v1/keep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeepIngestionReceipt {
    pub receipt_id: RequestId,
    pub object: CanonicalObjectRecord,
}

/// Typed errors surfaced by canonical Theorem owner HTTP endpoints.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TheoremOwnerError {
    #[error("owner rejected credentials (401 Unauthorized)")]
    Unauthorized,
    #[error("owner denied operation (403 Forbidden): {0}")]
    Forbidden(String),
    #[error("owner resource not found (404): {0}")]
    NotFound(String),
    #[error("owner revision/generation conflict (409): {0}")]
    Conflict(String),
    #[error("owner HTTP error ({status}): {detail}")]
    Http { status: u16, detail: String },
    #[error("owner disconnected or unreachable: {0}")]
    Disconnected(String),
}

/// HTTP client for `/api/resources/v1`, `/api/agents/v1`, `/api/xanadu/v1`,
/// and `/api/responsibilities/v1` canonical Theorem owners.
#[derive(Clone)]
pub struct TheoremResourcesClient {
    http: reqwest::Client,
    base_url: String,
    bearer_token: String,
}

impl TheoremResourcesClient {
    /// Create a resource & canonical owner client bound to a Theorem server.
    pub fn new(base_url: impl Into<String>, bearer_token: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            bearer_token: bearer_token.into(),
        }
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.bearer_token.is_empty() {
            req
        } else {
            req.bearer_auth(&self.bearer_token)
        }
    }

    async fn parse_owner_response<T: serde::de::DeserializeOwned>(
        resp: reqwest::Response,
    ) -> Result<T, TheoremOwnerError> {
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        if status.is_success() {
            return serde_json::from_str(&text).map_err(|e| TheoremOwnerError::Http {
                status: status.as_u16(),
                detail: format!("invalid JSON: {e}: {text}"),
            });
        }
        match status.as_u16() {
            401 => Err(TheoremOwnerError::Unauthorized),
            403 => Err(TheoremOwnerError::Forbidden(text)),
            404 => Err(TheoremOwnerError::NotFound(text)),
            409 => Err(TheoremOwnerError::Conflict(text)),
            code => Err(TheoremOwnerError::Http {
                status: code,
                detail: text,
            }),
        }
    }

    /// Resolve a `TypedResourceRef` via `POST /api/resources/v1/resolve`.
    pub async fn resolve(
        &self,
        resource: &TypedResourceRef,
    ) -> Result<ResolvedResource, reqwest::Error> {
        let req = self.apply_auth(
            self.http
                .post(format!("{}/api/resources/v1/resolve", self.base_url))
                .json(&json!({ "resource": resource })),
        );
        let resp = req.send().await?.error_for_status()?;
        resp.json().await
    }

    /// Ingest a real browser Keep capture with provenance via `POST /api/resources/v1/keep` (`TR-PTL-14`).
    pub async fn keep_browser_provenance(
        &self,
        provenance: &KeepProvenanceRecord,
    ) -> Result<KeepIngestionReceipt, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!("{}/api/resources/v1/keep", self.base_url))
                    .json(provenance),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Read a canonical durable object directly from `/api/resources/v1/objects/{object_id}` (`TR-PTL-20`).
    pub async fn get_object(
        &self,
        object_id: &str,
    ) -> Result<CanonicalObjectRecord, TheoremOwnerError> {
        let resp = self
            .apply_auth(self.http.get(format!(
                "{}/api/resources/v1/objects/{}",
                self.base_url, object_id
            )))
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Update a canonical durable object with optimistic revision CAS (`TR-PTL-20`).
    pub async fn update_object(
        &self,
        object_id: &str,
        expected_revision: ObjectRevision,
        body: &str,
        parameters: Value,
    ) -> Result<CanonicalObjectRecord, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .patch(format!(
                        "{}/api/resources/v1/objects/{}",
                        self.base_url, object_id
                    ))
                    .json(&json!({
                        "expected_revision": expected_revision,
                        "body": body,
                        "parameters": parameters,
                    })),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Persist accepted figure expression keyed by `(tenant_id, agent_id)`,
    /// independent of `ModelId` (`TR-PTL-04`, matching `figure_identity.rs`).
    pub async fn put_figure_expression(
        &self,
        expr: &FigureExpressionRecord,
    ) -> Result<FigureExpressionRecord, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .put(format!(
                        "{}/api/agents/v1/{}/figure-expression",
                        self.base_url,
                        expr.agent_id.as_str()
                    ))
                    .json(expr),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Load persisted figure expression for `agent_id`.
    pub async fn get_figure_expression(
        &self,
        agent_id: &AgentId,
    ) -> Result<Option<FigureExpressionRecord>, TheoremOwnerError> {
        let resp = self
            .apply_auth(self.http.get(format!(
                "{}/api/agents/v1/{}/figure-expression",
                self.base_url,
                agent_id.as_str()
            )))
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        Self::parse_owner_response(resp).await.map(Some)
    }

    /// Post an attributable concurrent Xanadu finding via `POST /api/xanadu/v1/annotations` (`TR-PTL-21`).
    pub async fn post_xanadu_finding(
        &self,
        finding: &XanaduFinding,
    ) -> Result<XanaduFinding, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!("{}/api/xanadu/v1/annotations", self.base_url))
                    .json(finding),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// List Xanadu findings attached to `thread_id`.
    pub async fn list_xanadu_findings(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Vec<XanaduFinding>, TheoremOwnerError> {
        let resp = self
            .apply_auth(self.http.get(format!(
                "{}/api/xanadu/v1/annotations?thread_id={}",
                self.base_url,
                thread_id.as_str()
            )))
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Register a canonical durable maintained responsibility (`TR-PTL-22`, `AOM-006`).
    pub async fn create_responsibility(
        &self,
        responsibility: &MaintainedResponsibility,
    ) -> Result<MaintainedResponsibility, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!("{}/api/responsibilities/v1", self.base_url))
                    .json(responsibility),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// List canonical durable maintained responsibilities.
    pub async fn list_responsibilities(
        &self,
    ) -> Result<Vec<MaintainedResponsibility>, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .get(format!("{}/api/responsibilities/v1", self.base_url)),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Notify the canonical owner that a watched source advanced to `new_revision`
    /// (works even when all UI views are closed!).
    pub async fn notify_responsibility_source_changed(
        &self,
        responsibility_id: &ResponsibilityId,
        source_ref: &ResourceRef,
        new_revision: ObjectRevision,
    ) -> Result<MaintainedResponsibility, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!(
                        "{}/api/responsibilities/v1/{}/source-change",
                        self.base_url,
                        responsibility_id.as_str()
                    ))
                    .json(&json!({
                        "source_ref": source_ref,
                        "new_revision": new_revision,
                    })),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Publish an owner-fenced responsibility update (`AOM-018`); rejects stale
    /// input basis or responsibility generation with HTTP 409 Conflict.
    pub async fn publish_responsibility_update(
        &self,
        responsibility_id: &ResponsibilityId,
        receipt_id: &RequestId,
        basis: &ResponsibilityInputBasis,
        summary: &str,
    ) -> Result<ResponsibilityPublicationReceipt, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!(
                        "{}/api/responsibilities/v1/{}/publish",
                        self.base_url,
                        responsibility_id.as_str()
                    ))
                    .json(&json!({
                        "receipt_id": receipt_id,
                        "input_basis": basis,
                        "summary": summary,
                    })),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }
}
