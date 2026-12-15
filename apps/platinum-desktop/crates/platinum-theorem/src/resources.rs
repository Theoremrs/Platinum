//! Typed `/api/resources/v1` (`theorem.resource-ref/1`), `/api/agents/v1`,
//! `/api/xanadu/v1`, and `/api/responsibilities/v1` client contracts
//! (`PTD-009`, `PTD-025`, `TR-PTL-14`, `TR-PTL-20`–`TR-PTL-22`).

use std::time::Duration;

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

/// Canonical Xanadu contract identifier from Theorem `origin/main` (PR #1295).
pub const XANADU_CONTRACT: &str = "theorem.xanadu/1";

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

/// Result of resolving a resource through the local contract server.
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

/// Revision value in `theorem.resource-ref/1` (`ResourceRevision`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TheoremResourceRevision {
    Number(u64),
    Text(String),
}

/// Owner-defined anchor inside a resource (`ResourceAnchor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TheoremResourceAnchor {
    pub kind: String,
    pub id: String,
}

/// Canonical `ResourceLocation` from Theorem `origin/main` (`theorem-surface-contracts/src/resource_api.rs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremResourceLocation {
    pub resource: TypedResourceRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<TheoremResourceRevision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<TheoremResourceAnchor>,
}

impl TheoremResourceLocation {
    /// Construct a live (unpinned) location referencing `resource`.
    #[must_use]
    pub fn live(resource: TypedResourceRef) -> Self {
        Self {
            resource,
            range: None,
            revision: None,
            anchor: None,
        }
    }
}

/// Provider entry returned by `GET /api/resources/v1/providers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremProviderDescriptor {
    pub provider: String,
    pub kinds: Vec<String>,
    #[serde(default)]
    pub operations: Vec<String>,
    #[serde(default)]
    pub revisions: Option<String>,
    #[serde(default)]
    pub change_notifications: bool,
    #[serde(default)]
    pub limitations: Vec<String>,
}

/// Catalog response from `GET /api/resources/v1/providers` (`theorem.resource-ref/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremProviderCatalog {
    pub contract: String,
    pub providers: Vec<TheoremProviderDescriptor>,
    #[serde(default)]
    pub connectors: Vec<Value>,
}

/// Single resolved entry from `POST /api/resources/v1/resolve` on Theorem `origin/main`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremResolveResult {
    pub index: u32,
    #[serde(default)]
    pub resolved: Option<Value>,
    pub state: ResourceState,
}

/// Batch response from `POST /api/resources/v1/resolve` (`theorem.resource-ref/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremResolveResponse {
    pub contract: String,
    pub results: Vec<TheoremResolveResult>,
}

/// Actor kind in `theorem.xanadu/1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TheoremXanaduActorKind {
    Human,
    Agent,
    System,
}

/// Author or asserting actor in `theorem.xanadu/1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduActor {
    pub principal_id: String,
    pub kind: TheoremXanaduActorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// Visibility scope in `theorem.xanadu/1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TheoremXanaduVisibility {
    Private {
        #[serde(rename = "ownerPrincipal")]
        owner_principal: String,
    },
    Scope {
        #[serde(rename = "scopeId")]
        scope_id: String,
    },
    Tenant,
}

/// Annotation body in `theorem.xanadu/1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TheoremXanaduBody {
    Textual {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
    },
    Reference {
        location: Box<TheoremResourceLocation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
        #[serde(
            rename = "relationNote",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        relation_note: Option<String>,
    },
}

/// Annotation target in `theorem.xanadu/1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduTarget {
    pub location: TheoremResourceLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_state: Option<Value>,
}

/// Request body for `POST /api/xanadu/v1/annotations` on Theorem `origin/main`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduCreate {
    pub author: TheoremXanaduActor,
    pub motivation: String,
    pub bodies: Vec<TheoremXanaduBody>,
    pub targets: Vec<TheoremXanaduTarget>,
    pub visibility: TheoremXanaduVisibility,
}

/// Lifecycle status of a `theorem.xanadu/1` record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TheoremXanaduLifecycle {
    Active,
    Retracted {
        #[serde(rename = "retractedAtMs")]
        retracted_at_ms: i64,
        #[serde(rename = "retractedBy")]
        retracted_by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Durable annotation record returned by Theorem `origin/main` `/api/xanadu/v1/annotations`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduAnnotation {
    pub schema: String,
    pub annotation_id: String,
    pub tenant_id: String,
    pub author: TheoremXanaduActor,
    pub motivation: Value,
    pub bodies: Vec<TheoremXanaduBody>,
    pub targets: Vec<TheoremXanaduTarget>,
    pub visibility: TheoremXanaduVisibility,
    pub lifecycle: TheoremXanaduLifecycle,
    pub revision: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Receipt proving an idempotent Xanadu mutation committed or replayed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduReceipt {
    pub receipt_id: String,
    pub operation: String,
    pub target_id: String,
    pub revision: u64,
    pub reused: bool,
    pub committed_at_ms: i64,
}

/// Receipt-backed envelope returned by mutating `/api/xanadu/v1/*` routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduMutation<T> {
    pub record: T,
    pub receipt: TheoremXanaduReceipt,
}

/// Paginated list returned by `POST /api/xanadu/v1/annotations/{inbound,outbound}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduAnnotationPage {
    pub items: Vec<TheoremXanaduAnnotation>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// Provenance origin claim for `POST /api/xanadu/v1/lineage/assert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TheoremXanaduOriginClaim {
    Internal,
    InferredExternal {
        #[serde(
            rename = "evidenceNote",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        evidence_note: Option<String>,
    },
    VerifiedExternal {
        #[serde(rename = "sourceUri", default, skip_serializing_if = "Option::is_none")]
        source_uri: Option<String>,
    },
}

/// Single lineage assertion request item for `POST /api/xanadu/v1/lineage/assert`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TheoremXanaduLineageCreate {
    pub from: TheoremResourceLocation,
    pub to: TheoremResourceLocation,
    pub relation: String,
    pub asserting_actor: TheoremXanaduActor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    pub origin_claim: TheoremXanaduOriginClaim,
    pub visibility: TheoremXanaduVisibility,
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
    csrf_token: Option<String>,
}

impl TheoremResourcesClient {
    /// Create a resource & canonical owner client bound to a Theorem server
    /// with bounded connect (5s) and request (15s) deadlines (`CON-001`).
    pub fn new(base_url: impl Into<String>, bearer_token: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            bearer_token: bearer_token.into(),
            csrf_token: None,
        }
    }

    /// Override connect and per-request HTTP deadlines (`CON-001`).
    #[must_use]
    pub fn with_timeouts(mut self, connect_timeout: Duration, request_timeout: Duration) -> Self {
        if let Ok(http) = reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .timeout(request_timeout)
            .build()
        {
            self.http = http;
        }
        self
    }

    /// Attach a bootstrap `X-CSRF-Token` required by native Theorem `origin/main` mutations.
    #[must_use]
    pub fn with_csrf_token(mut self, csrf_token: impl Into<String>) -> Self {
        self.csrf_token = Some(csrf_token.into());
        self
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let req = if self.bearer_token.is_empty() {
            req
        } else {
            req.bearer_auth(&self.bearer_token)
        };
        if let Some(ref csrf) = self.csrf_token {
            req.header("X-CSRF-Token", csrf)
        } else {
            req
        }
    }

    fn apply_mutation_headers(
        &self,
        req: reqwest::RequestBuilder,
        idempotency_key: &str,
        expected_revision: Option<u64>,
    ) -> reqwest::RequestBuilder {
        let mut req = self
            .apply_auth(req)
            .header("Idempotency-Key", idempotency_key);
        if let Some(rev) = expected_revision {
            req = req.header("If-Match", format!("\"{rev}\""));
        }
        req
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

    /// Resolve a `TypedResourceRef` via `POST /api/resources/v1/resolve` (local contract helper).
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

    /// List registered resource providers via `GET /api/resources/v1/providers`
    /// (`theorem.resource-ref/1`, Theorem `origin/main` PR #1203).
    pub async fn list_providers(&self) -> Result<TheoremProviderCatalog, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .get(format!("{}/api/resources/v1/providers", self.base_url)),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Batch-resolve canonical `TheoremResourceLocation` references via
    /// `POST /api/resources/v1/resolve` (`theorem.resource-ref/1`, Theorem `origin/main` PR #1203).
    pub async fn resolve_locations(
        &self,
        references: &[TheoremResourceLocation],
    ) -> Result<TheoremResolveResponse, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!("{}/api/resources/v1/resolve", self.base_url))
                    .json(&json!({ "references": references })),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Fetch the W3C Web Annotation / PROV-O interchange profile via
    /// `GET /api/xanadu/v1/interchange/profile` (`theorem.xanadu/1`, Theorem `origin/main` PR #1295).
    pub async fn xanadu_interchange_profile(&self) -> Result<Value, TheoremOwnerError> {
        let resp = self
            .apply_auth(self.http.get(format!(
                "{}/api/xanadu/v1/interchange/profile",
                self.base_url
            )))
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Create an idempotent durable Xanadu annotation via `POST /api/xanadu/v1/annotations`
    /// (`theorem.xanadu/1`, Theorem `origin/main` PR #1295).
    pub async fn create_xanadu_annotation(
        &self,
        idempotency_key: &str,
        create: &TheoremXanaduCreate,
    ) -> Result<TheoremXanaduMutation<TheoremXanaduAnnotation>, TheoremOwnerError> {
        let resp = self
            .apply_mutation_headers(
                self.http
                    .post(format!("{}/api/xanadu/v1/annotations", self.base_url))
                    .json(create),
                idempotency_key,
                None,
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Read a durable Xanadu annotation via `GET /api/xanadu/v1/annotations/{annotation_id}`.
    pub async fn get_xanadu_annotation(
        &self,
        annotation_id: &str,
    ) -> Result<TheoremXanaduAnnotation, TheoremOwnerError> {
        let resp = self
            .apply_auth(self.http.get(format!(
                "{}/api/xanadu/v1/annotations/{}",
                self.base_url, annotation_id
            )))
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Export a durable Xanadu annotation as W3C Web Annotation JSON-LD via
    /// `GET /api/xanadu/v1/annotations/{annotation_id}/export/w3c`.
    pub async fn export_xanadu_annotation_w3c(
        &self,
        annotation_id: &str,
    ) -> Result<Value, TheoremOwnerError> {
        let resp = self
            .apply_auth(self.http.get(format!(
                "{}/api/xanadu/v1/annotations/{}/export/w3c",
                self.base_url, annotation_id
            )))
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// List inbound Xanadu annotations targeting `location` via
    /// `POST /api/xanadu/v1/annotations/inbound`.
    pub async fn list_inbound_xanadu_annotations(
        &self,
        location: &TheoremResourceLocation,
        include_retracted: bool,
    ) -> Result<TheoremXanaduAnnotationPage, TheoremOwnerError> {
        let resp = self
            .apply_auth(
                self.http
                    .post(format!(
                        "{}/api/xanadu/v1/annotations/inbound",
                        self.base_url
                    ))
                    .json(&json!({
                        "location": location,
                        "includeRetracted": include_retracted,
                    })),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Retract a Xanadu annotation with optimistic revision CAS (`If-Match`) via
    /// `POST /api/xanadu/v1/annotations/{annotation_id}/retract`.
    pub async fn retract_xanadu_annotation(
        &self,
        annotation_id: &str,
        expected_revision: u64,
        idempotency_key: &str,
        reason: Option<&str>,
    ) -> Result<TheoremXanaduMutation<TheoremXanaduAnnotation>, TheoremOwnerError> {
        let resp = self
            .apply_mutation_headers(
                self.http
                    .post(format!(
                        "{}/api/xanadu/v1/annotations/{}/retract",
                        self.base_url, annotation_id
                    ))
                    .json(&json!({ "reason": reason })),
                idempotency_key,
                Some(expected_revision),
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
    }

    /// Assert one or more typed Xanadu lineage edges via
    /// `POST /api/xanadu/v1/lineage/assert` (`theorem.xanadu/1`).
    pub async fn assert_xanadu_lineage(
        &self,
        idempotency_key: &str,
        assertions: &[TheoremXanaduLineageCreate],
    ) -> Result<Value, TheoremOwnerError> {
        let resp = self
            .apply_mutation_headers(
                self.http
                    .post(format!("{}/api/xanadu/v1/lineage/assert", self.base_url))
                    .json(&json!({ "assertions": assertions })),
                idempotency_key,
                None,
            )
            .send()
            .await
            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?;
        Self::parse_owner_response(resp).await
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
