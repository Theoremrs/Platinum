//! Typed native Theorem Customize client (`/api/customize/v1/*`) and durable
//! local coordinator for Platinum GPUI (`V2-01`, `V2-04`, `V2-06`, `V2-08`,
//! `BS-018`, `BS-020`).
//!
//! All requests target the native Theorem HTTP API (`/api/customize/v1/*`) and
//! NEVER route through `/mcp`. Local state persists atomically under
//! `profile_dir/customize_state.json` alongside verified portable bundles under
//! `profile_dir/customize_bundles/`.

use platinum_core::portable_eval::{
    PortableBundleSpec, PortableSettingField, bundle_artifact_digest, merge_bundle_settings,
};
use platinum_core::profile_file::{QuarantinedFile, load_or_quarantine};
use platinum_core::settings::atomic_write;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Native GPUI build identifier stamped onto per-host activation receipts (`V2-01`, `BS-018`).
pub const PLATINUM_HOST_BUILD: &str = "platinum-desktop@gpui-1.0";

/// Shipped Review role ID (`theorem.code.review`).
pub const REVIEW_ROLE_ID: &str = "theorem.code.review";

/// Default placed Review instance ID.
pub const DEFAULT_REVIEW_INSTANCE_ID: &str = "review";

/// Default workspace ID used when no explicit workspace ID is provided.
pub const DEFAULT_WORKSPACE_ID: &str = "default";

/// Instance id of the Review placed in one project workspace, identical on the
/// web and desktop hosts: `review.` plus the first 16 hex digits of
/// `sha256(projectId + "\n" + workspaceId)`.
#[must_use]
pub fn review_instance_id(project_id: &str, workspace_id: &str) -> String {
    let digest = format!(
        "{:x}",
        Sha256::digest(format!("{project_id}\n{workspace_id}").as_bytes())
    );
    format!("{DEFAULT_REVIEW_INSTANCE_ID}.{}", &digest[..16])
}

/// Check that `record` is the artifact `digest` names and parse it.
fn verified_bundle(
    record: &Value,
    digest: &str,
) -> Result<CustomizeArtifactBundle, CustomizeError> {
    let actual = bundle_artifact_digest(record);
    if actual != digest {
        return Err(CustomizeError::DigestMismatch {
            expected: digest.to_string(),
            actual,
        });
    }
    let bundle: CustomizeArtifactBundle =
        serde_json::from_value(record.clone()).map_err(|e| CustomizeError::Json(e.to_string()))?;
    if bundle.artifact_digest != digest {
        return Err(CustomizeError::DigestMismatch {
            expected: digest.to_string(),
            actual: bundle.artifact_digest,
        });
    }
    Ok(bundle)
}

/// Why a bundle fetch failed, on the wire vocabulary.
fn fetch_failure_reason(error: &CustomizeError, revision: &str) -> FallbackReason {
    match error {
        CustomizeError::Api { status: 404, .. } => FallbackReason::ArtifactMissing {
            revision: revision.to_string(),
        },
        CustomizeError::Api {
            status: 401 | 403, ..
        } => FallbackReason::ScopeDenied {
            capability: "customize.bundles.read".to_string(),
        },
        CustomizeError::Transport(_) | CustomizeError::Api { status: 500.., .. } => {
            FallbackReason::ServiceUnavailable {
                service: "customize.bundles".to_string(),
            }
        }
        other => FallbackReason::RuntimeFailure {
            detail: other.to_string(),
        },
    }
}

/// Required Review role operations that every compatible `theorem.code.review` v1 bundle must declare (`V2-06`).
pub const REVIEW_REQUIRED_OPERATIONS: &[&str] = &[
    "showDiff",
    "refresh",
    "selectedFile",
    "editFile",
    "inspectHistorical",
    "attach",
];

/// Portable artifact bundle contract shared directly with `platinum_core::portable_eval`.
pub type CustomizeArtifactBundle = PortableBundleSpec;

/// One typed setting field declared by a `CustomizeArtifactBundle`.
pub type BundleSettingField = PortableSettingField;

/// Graph root cursor matching `theorem_surface_contracts::SyncCursor` (`{ root: [u8; 32], txnId: u64 }`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursor {
    pub root: [u8; 32],
    pub txn_id: u64,
}

impl SyncCursor {
    /// Genesis cursor before any durable graph root has been observed.
    pub const GENESIS: Self = Self {
        root: [0; 32],
        txn_id: 0,
    };
}

/// Arrangement slot reference inside [`ResolutionContext`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrangementSlotRef {
    pub arrangement: String,
    pub slot: String,
}

/// Resolution context sent on `customize.target.describe` matching `Theorem`'s `ResolutionContext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionContext {
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub arrangement: Option<ArrangementSlotRef>,
    pub follows_shared_project: bool,
    pub follows_shared_workspace: bool,
    pub binding_root: SyncCursor,
}

/// Target host profile sent to Theorem `/api/customize/v1/*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetProfile {
    pub runtime: String,
    pub renderer: String,
    pub capabilities: Vec<String>,
    pub services: Vec<String>,
}

/// Canonical Platinum native GPUI target profile (`V2-01`, `BS-018`).
#[must_use]
pub fn native_gpui_target_profile() -> TargetProfile {
    TargetProfile {
        runtime: "native".to_string(),
        renderer: "gpui".to_string(),
        capabilities: vec![
            "scm.read".to_string(),
            "editor.open".to_string(),
            "composer.attach".to_string(),
        ],
        services: vec![
            "scm".to_string(),
            "editor".to_string(),
            "composer".to_string(),
        ],
    }
}

/// Typed `arguments` payload for `POST /api/customize/v1/dispatch` (`customize.target.describe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDescribeRequest {
    pub role: String,
    pub instance: String,
    pub context: ResolutionContext,
    pub target: TargetProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<String>,
}

/// Exact installed implementation reference returned in `resolution.effective`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImplementationRef {
    pub module_id: String,
    pub version: String,
    pub artifact_digest: String,
}

/// Logical variant + immutable revision pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantRevisionRef {
    pub variant: String,
    pub revision: String,
}

/// Observed activation status on the Theorem wire contract (`applied | fellback | failed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedTargetStatus {
    Applied,
    Fellback,
    Failed,
}

/// Local coordinator lifecycle status (includes `Pending` before first observation; never sent on wire).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeInstanceStatus {
    #[default]
    Pending,
    Applied,
    Fellback,
    Failed,
}

impl From<ObservedTargetStatus> for NativeInstanceStatus {
    fn from(status: ObservedTargetStatus) -> Self {
        match status {
            ObservedTargetStatus::Applied => Self::Applied,
            ObservedTargetStatus::Fellback => Self::Fellback,
            ObservedTargetStatus::Failed => Self::Failed,
        }
    }
}

impl NativeInstanceStatus {
    /// Convert local status to a wire [`ObservedTargetStatus`] when no longer pending.
    #[must_use]
    pub const fn as_observed(self) -> Option<ObservedTargetStatus> {
        match self {
            Self::Pending => None,
            Self::Applied => Some(ObservedTargetStatus::Applied),
            Self::Fellback => Some(ObservedTargetStatus::Fellback),
            Self::Failed => Some(ObservedTargetStatus::Failed),
        }
    }
}

/// Wire fallback reason matching `theorem_surface_contracts::customize::FallbackReason`
/// and `Theorem-UI`'s `fallbackReasonSchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum FallbackReason {
    /// The candidate declares a role contract this instance cannot accept.
    RoleIncompatible { wanted: String, found: String },
    /// No installed artifact for the candidate revision.
    ArtifactMissing { revision: String },
    /// The revision has no artifact for this runtime.
    TargetUnavailable { runtime: String },
    /// A required service is not reachable here.
    ServiceUnavailable { service: String },
    /// The caller lacks a capability the candidate needs.
    ScopeDenied { capability: String },
    /// The candidate failed to load or run.
    RuntimeFailure { detail: String },
    /// The variant lineage was archived or deleted.
    VariantRetired { variant: String },
}

/// Resolution winning rule matching `theorem_surface_contracts::customize::WinningRule`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WinningRule {
    Override {
        scope: Value,
        revision: VariantRevisionRef,
    },
    BuiltinMask {
        scope: Value,
    },
    ShippedFallback,
    LastWorkingRevision {
        scope: Value,
        revision: VariantRevisionRef,
    },
    DegradedToShipped {
        desired: VariantRevisionRef,
    },
}

/// Parsed `resolution` object from `customize.target.describe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionResult {
    pub role: String,
    pub instance: String,
    #[serde(default)]
    pub desired: Option<VariantRevisionRef>,
    pub effective: ImplementationRef,
    #[serde(default)]
    pub effective_revision: Option<VariantRevisionRef>,
    pub winning_rule: WinningRule,
    #[serde(default)]
    pub fallbacks: Vec<FallbackReason>,
}

/// Request body for `POST /api/customize/v1/instances/ensure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsureInstanceRequest {
    pub instance: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_ref: Option<String>,
}

/// Request body for `POST /api/customize/v1/activations/observe` (`V2-01`, `V2-04`, `BS-018`, `BS-020`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserveActivationRequest {
    pub request_id: String,
    pub attempt_id: String,
    pub target_instance: String,
    pub runtime: String,
    pub renderer: String,
    pub epoch: u64,
    pub status: ObservedTargetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<FallbackReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub verified_operation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_artifact_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_build: Option<String>,
}

/// Request body for `POST /api/customize/v1/activations/reconcile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileActivationsRequest {
    pub target_instances: Vec<String>,
    pub runtime: String,
    pub observed_epochs: BTreeMap<String, u64>,
}

/// Request body for `POST /api/customize/v1/targets/withdraw` (`V2-04`, `BS-020`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawTargetArtifactRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_root: Option<SyncCursor>,
    pub revision_id: String,
    pub runtime: String,
}

/// Request body for `PUT /api/customize/v1/settings/:settings_ref`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutSettingsRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_root: Option<SyncCursor>,
    pub values: BTreeMap<String, Value>,
}

/// Per-host activation receipt proving independent native resolution & build identity (`V2-01`, `BS-018`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostActivationReceipt {
    pub attempt_id: String,
    pub target_instance: String,
    pub qualified_target: String,
    pub runtime: String,
    pub renderer: String,
    pub epoch: u64,
    pub status: ObservedTargetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<FallbackReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_artifact_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_build: Option<String>,
    pub verified_operation: bool,
    pub last_working_promoted: bool,
}

/// Last known-good native revision for one `(owner, instance)` lineage (`V2-06`, `V2-08`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeLastWorkingRecord {
    pub variant: String,
    pub revision: String,
    pub artifact_digest: String,
    pub verified_operation: String,
}

/// Errors produced by [`TheoremCustomizeClient`] and [`NativeCustomizeCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CustomizeError {
    #[error("HTTP transport failed: {0}")]
    Transport(String),
    #[error("Theorem customize API returned HTTP {status} ({code}): {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
    #[error(
        "stale activation epoch for `{instance}`: observed epoch {observed_epoch} (attempt `{attempt_id}`) fenced behind epoch {highest_epoch}"
    )]
    StaleActivationEpoch {
        instance: String,
        observed_epoch: u64,
        highest_epoch: u64,
        attempt_id: String,
    },
    #[error("incompatible bundle contract: {reason}")]
    IncompatibleContract { reason: String },
    #[error("unsupported or missing native artifact cannot be marked applied: {reason}")]
    UnsupportedTarget { reason: String },
    #[error("bundle digest mismatch: expected {expected}, computed {actual}")]
    DigestMismatch { expected: String, actual: String },
    #[error("customize state persistence failed: {0}")]
    Io(String),
    #[error("customize JSON error: {0}")]
    Json(String),
}

/// Typed native HTTP client for `/api/customize/v1/*` (never `/mcp`).
#[derive(Clone)]
pub struct TheoremCustomizeClient {
    base_url: String,
    bearer_token: String,
    expected_tenant: Option<String>,
    expected_principal: Option<String>,
    http: reqwest::Client,
    called_paths: Arc<Mutex<Vec<String>>>,
}

impl std::fmt::Debug for TheoremCustomizeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TheoremCustomizeClient")
            .field("base_url", &self.base_url)
            .field("bearer_token", &"<redacted>")
            .finish()
    }
}

impl TheoremCustomizeClient {
    /// Construct a typed native Customize client targeting `base_url`.
    pub fn new(base_url: impl Into<String>, bearer_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            bearer_token: bearer_token.into(),
            expected_tenant: None,
            expected_principal: None,
            http: reqwest::Client::new(),
            called_paths: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Pin expected tenant and principal headers on all requests.
    #[must_use]
    pub fn with_expected_identity(
        mut self,
        tenant: impl Into<String>,
        principal: impl Into<String>,
    ) -> Self {
        self.expected_tenant = Some(tenant.into());
        self.expected_principal = Some(principal.into());
        self
    }

    /// Return all HTTP paths invoked by this client for transport audits (confirming zero `/mcp` calls).
    pub fn called_paths(&self) -> Vec<String> {
        self.called_paths
            .lock()
            .expect("called_paths lock poisoned")
            .clone()
    }

    fn record_path(&self, path: &str) {
        self.called_paths
            .lock()
            .expect("called_paths lock poisoned")
            .push(path.to_string());
    }

    fn build_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !self.bearer_token.is_empty()
            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", self.bearer_token))
        {
            headers.insert(AUTHORIZATION, val);
        }
        if let Some(ref tenant) = self.expected_tenant
            && let Ok(val) = HeaderValue::from_str(tenant)
        {
            headers.insert("x-theorem-expected-tenant", val);
        }
        if let Some(ref principal) = self.expected_principal
            && let Ok(val) = HeaderValue::from_str(principal)
        {
            headers.insert("x-theorem-expected-principal", val);
        }
        headers
    }

    async fn parse_json_response(resp: reqwest::Response) -> Result<Value, CustomizeError> {
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        let parsed: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).map_err(|e| CustomizeError::Json(e.to_string()))?
        };
        if !(200..300).contains(&status) {
            let code = parsed
                .get("code")
                .or_else(|| parsed.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("customize_error")
                .to_string();
            let message = parsed
                .get("message")
                .or_else(|| parsed.get("detail"))
                .and_then(Value::as_str)
                .unwrap_or(&text)
                .to_string();
            return Err(CustomizeError::Api {
                status,
                code,
                message,
            });
        }
        Ok(parsed)
    }

    /// `POST /api/customize/v1/dispatch`
    pub async fn dispatch(
        &self,
        operation: &str,
        arguments: Value,
    ) -> Result<Value, CustomizeError> {
        let path = "/api/customize/v1/dispatch";
        self.record_path(path);
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(&json!({
                "operation": operation,
                "arguments": arguments,
            }))
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// `POST /api/customize/v1/instances/ensure`
    pub async fn ensure_instance(
        &self,
        req: &EnsureInstanceRequest,
    ) -> Result<Value, CustomizeError> {
        let path = "/api/customize/v1/instances/ensure";
        self.record_path(path);
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(req)
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// `GET /api/customize/v1/bundles/:artifact_digest`, verified against the
    /// digest before it is returned.
    pub async fn get_bundle(
        &self,
        artifact_digest: &str,
    ) -> Result<CustomizeArtifactBundle, CustomizeError> {
        let record = self.get_bundle_record(artifact_digest).await?;
        verified_bundle(&record, artifact_digest)
    }

    /// The bundle record exactly as served; callers verify it before use.
    async fn get_bundle_record(&self, artifact_digest: &str) -> Result<Value, CustomizeError> {
        let path = format!("/api/customize/v1/bundles/{artifact_digest}");
        self.record_path(&path);
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        let mut val = Self::parse_json_response(resp).await?;
        Ok(match val.get_mut("bundle") {
            Some(bundle) => bundle.take(),
            None => val,
        })
    }

    /// `PUT /api/customize/v1/bundles/:artifact_digest`
    pub async fn put_bundle(
        &self,
        artifact_digest: &str,
        bundle: &CustomizeArtifactBundle,
    ) -> Result<Value, CustomizeError> {
        let path = format!("/api/customize/v1/bundles/{artifact_digest}");
        self.record_path(&path);
        let resp = self
            .http
            .put(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(bundle)
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// `POST /api/customize/v1/activations/observe`
    pub async fn observe_activation(
        &self,
        req: &ObserveActivationRequest,
    ) -> Result<Value, CustomizeError> {
        let path = "/api/customize/v1/activations/observe";
        self.record_path(path);
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(req)
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// `POST /api/customize/v1/activations/reconcile`
    pub async fn reconcile_activations(
        &self,
        req: &ReconcileActivationsRequest,
    ) -> Result<Value, CustomizeError> {
        let path = "/api/customize/v1/activations/reconcile";
        self.record_path(path);
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(req)
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// `POST /api/customize/v1/targets/withdraw`
    pub async fn withdraw_target_artifact(
        &self,
        req: &WithdrawTargetArtifactRequest,
    ) -> Result<Value, CustomizeError> {
        let path = "/api/customize/v1/targets/withdraw";
        self.record_path(path);
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(req)
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// `GET /api/customize/v1/settings/:settings_ref`
    pub async fn get_settings(
        &self,
        settings_ref: &str,
    ) -> Result<BTreeMap<String, Value>, CustomizeError> {
        let path = format!("/api/customize/v1/settings/{settings_ref}");
        self.record_path(&path);
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        let val = Self::parse_json_response(resp).await?;
        let values = val.get("values").cloned().unwrap_or_else(|| json!({}));
        serde_json::from_value(values).map_err(|e| CustomizeError::Json(e.to_string()))
    }

    /// `PUT /api/customize/v1/settings/:settings_ref`
    pub async fn put_settings(
        &self,
        settings_ref: &str,
        req: &PutSettingsRequest,
    ) -> Result<Value, CustomizeError> {
        let path = format!("/api/customize/v1/settings/{settings_ref}");
        self.record_path(&path);
        let resp = self
            .http
            .put(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .json(req)
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        Self::parse_json_response(resp).await
    }

    /// Describe a placed surface instance for Platinum's `native`/`gpui` target profile
    /// using the exact `Theorem` `TargetDescribeRequest` schema.
    pub async fn describe_native_target(
        &self,
        role: &str,
        instance: &str,
        workspace_id: &str,
        project_id: Option<&str>,
        binding_root: SyncCursor,
    ) -> Result<Value, CustomizeError> {
        let req = TargetDescribeRequest {
            role: role.to_string(),
            instance: instance.to_string(),
            context: ResolutionContext {
                workspace_id: workspace_id.to_string(),
                project_id: project_id.map(ToString::to_string),
                arrangement: None,
                follows_shared_project: false,
                follows_shared_workspace: false,
                binding_root,
            },
            target: native_gpui_target_profile(),
            attempt: None,
        };
        let args = serde_json::to_value(req).map_err(|e| CustomizeError::Json(e.to_string()))?;
        self.dispatch("customize.target.describe", args).await
    }
}

/// Per-(owner, instance) native customization state persisted in `customize_state.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeInstanceState {
    pub owner_id: String,
    pub instance_id: String,
    pub role_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired_revision: Option<VariantRevisionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_revision: Option<VariantRevisionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_artifact_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_revision: Option<VariantRevisionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_artifact_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_working_native: Option<NativeLastWorkingRecord>,
    #[serde(default)]
    pub status: NativeInstanceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<FallbackReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observation_error: Option<String>,
    #[serde(default)]
    pub highest_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_intent: Option<VariantRevisionRef>,
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    #[serde(default)]
    pub receipts: Vec<HostActivationReceipt>,
    #[serde(default)]
    pub use_original_override: bool,
    /// Revision the user undid; a resolve must not bring it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_revision: Option<VariantRevisionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_ref: Option<String>,
    /// Settings edited here that Theorem has not accepted yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unsent_settings: BTreeMap<String, Value>,
}

/// Resolution result returned to Platinum desktop UI / tests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeResolutionOutcome {
    pub instance_id: String,
    pub is_custom_active: bool,
    pub active_revision: Option<VariantRevisionRef>,
    pub active_artifact_digest: Option<String>,
    pub bundle: Option<CustomizeArtifactBundle>,
    pub pending_intent: Option<VariantRevisionRef>,
    pub status: ObservedTargetStatus,
    pub fallback_reason: Option<FallbackReason>,
    pub fallback_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observation_error: Option<String>,
    pub epoch: u64,
    pub receipt: Option<HostActivationReceipt>,
}

/// The attempt and epoch one resolve reports under.
struct HostAttempt {
    id: Option<String>,
    epoch: u64,
}

/// Summary of reconnect reconciliation and rejected stale acknowledgments (`V2-04`, `BS-020`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReconnectReport {
    pub reconciled_epoch: u64,
    pub active_revision: Option<VariantRevisionRef>,
    pub rejected_stale_attempts: Vec<String>,
    pub accepted_attempts: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedCustomizeState {
    schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_root: Option<SyncCursor>,
    instances: BTreeMap<String, NativeInstanceState>,
}

/// Durable local coordinator for native GPUI customization state, offline fallback,
/// epoch fencing, verified bundle caching, and safe in-place upgrades.
#[derive(Debug, Clone)]
pub struct NativeCustomizeCoordinator {
    state_path: PathBuf,
    bundles_dir: PathBuf,
    quarantined: Option<QuarantinedFile>,
    last_root: Option<SyncCursor>,
    last_observation_error: Option<String>,
    instances: BTreeMap<String, NativeInstanceState>,
    /// A snapshot worked on off the UI thread never writes the state file.
    detached: bool,
}

impl NativeCustomizeCoordinator {
    /// Open or initialize the durable coordinator rooted at `profile_dir`.
    pub fn open(profile_dir: impl AsRef<Path>) -> Self {
        let profile_dir = profile_dir.as_ref();
        let state_path = profile_dir.join("customize_state.json");
        let bundles_dir = profile_dir.join("customize_bundles");
        let _ = fs::create_dir_all(&bundles_dir);
        let (persisted, quarantined) = load_or_quarantine::<PersistedCustomizeState>(&state_path);
        Self {
            state_path,
            bundles_dir,
            quarantined,
            last_root: persisted.last_root,
            last_observation_error: None,
            instances: persisted.instances,
            detached: false,
        }
    }

    /// Copy for network work off the UI thread. Its state reaches disk only
    /// through [`Self::adopt`]; verified bundles are cached as usual.
    #[must_use]
    pub fn detached_snapshot(&self) -> Self {
        Self {
            detached: true,
            ..self.clone()
        }
    }

    /// Take one instance's state from a finished snapshot. Returns `false`,
    /// changing nothing, when this coordinator's copy moved since `base` was
    /// read, so a slow resolve cannot overwrite a newer local action.
    pub fn adopt(
        &mut self,
        snapshot: &Self,
        owner: &str,
        instance: &str,
        base: Option<&NativeInstanceState>,
    ) -> Result<bool, CustomizeError> {
        if self.instance_state(owner, instance) != base {
            return Ok(false);
        }
        if let Some(state) = snapshot.instance_state(owner, instance) {
            self.instances
                .insert(Self::key(owner, instance), state.clone());
        }
        self.last_root = snapshot.last_root.or(self.last_root);
        self.last_observation_error = snapshot.last_observation_error.clone();
        self.flush()?;
        Ok(true)
    }

    /// Damaged state file moved aside on open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Most recent `SyncCursor` root observed from Theorem Customize responses.
    pub fn last_root(&self) -> Option<SyncCursor> {
        self.last_root
    }

    /// Most recent error returned by `POST /api/customize/v1/activations/observe`, if any.
    pub fn last_observation_error(&self) -> Option<&str> {
        self.last_observation_error.as_deref()
    }

    fn record_server_root(&mut self, value: &Value) {
        if let Some(root_val) = value.get("root")
            && let Ok(cursor) = serde_json::from_value::<SyncCursor>(root_val.clone())
        {
            self.last_root = Some(cursor);
        }
    }

    fn key(owner: &str, instance: &str) -> String {
        format!("{owner}::{instance}")
    }

    /// Read one persisted native instance state.
    pub fn instance_state(&self, owner: &str, instance: &str) -> Option<&NativeInstanceState> {
        self.instances.get(&Self::key(owner, instance))
    }

    fn ensure_state_mut(&mut self, owner: &str, instance: &str) -> &mut NativeInstanceState {
        let k = Self::key(owner, instance);
        self.instances
            .entry(k)
            .or_insert_with(|| NativeInstanceState {
                owner_id: owner.to_string(),
                instance_id: instance.to_string(),
                role_id: REVIEW_ROLE_ID.to_string(),
                ..Default::default()
            })
    }

    fn flush(&self) -> Result<(), CustomizeError> {
        if self.detached {
            return Ok(());
        }
        let persisted = PersistedCustomizeState {
            schema_version: 2,
            last_root: self.last_root,
            instances: self.instances.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted)
            .map_err(|e| CustomizeError::Json(e.to_string()))?;
        atomic_write(&self.state_path, &bytes).map_err(|e| CustomizeError::Io(e.to_string()))
    }

    fn bundle_file_path(&self, artifact_digest: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(artifact_digest.as_bytes());
        let hex = format!("{:x}", hasher.finalize());
        self.bundles_dir.join(format!("{}.json", &hex[..24]))
    }

    /// Persist a bundle atomically to `profile_dir/customize_bundles/` after
    /// verifying its digest.
    pub fn cache_bundle(
        &self,
        bundle: &CustomizeArtifactBundle,
    ) -> Result<PathBuf, CustomizeError> {
        // A fetched record may carry fields this host does not model; keep it.
        if self.load_cached_bundle(&bundle.artifact_digest).as_ref() == Some(bundle) {
            return Ok(self.bundle_file_path(&bundle.artifact_digest));
        }
        let record =
            serde_json::to_value(bundle).map_err(|e| CustomizeError::Json(e.to_string()))?;
        verified_bundle(&record, &bundle.artifact_digest)?;
        self.cache_record(&bundle.artifact_digest, &record)
    }

    fn cache_record(
        &self,
        artifact_digest: &str,
        record: &Value,
    ) -> Result<PathBuf, CustomizeError> {
        let path = self.bundle_file_path(artifact_digest);
        let bytes =
            serde_json::to_vec_pretty(record).map_err(|e| CustomizeError::Json(e.to_string()))?;
        atomic_write(&path, &bytes).map_err(|e| CustomizeError::Io(e.to_string()))?;
        Ok(path)
    }

    /// Load a cached bundle, only if it still matches its digest.
    pub fn load_cached_bundle(&self, artifact_digest: &str) -> Option<CustomizeArtifactBundle> {
        let path = self.bundle_file_path(artifact_digest);
        let bytes = fs::read(path).ok()?;
        let record = serde_json::from_slice(&bytes).ok()?;
        verified_bundle(&record, artifact_digest).ok()
    }

    async fn fetch_bundle(
        &self,
        client: &TheoremCustomizeClient,
        artifact_digest: &str,
    ) -> Result<CustomizeArtifactBundle, CustomizeError> {
        if let Some(bundle) = self.load_cached_bundle(artifact_digest) {
            return Ok(bundle);
        }
        let record = client.get_bundle_record(artifact_digest).await?;
        let bundle = verified_bundle(&record, artifact_digest)?;
        self.cache_record(artifact_digest, &record)?;
        Ok(bundle)
    }

    /// Validate that a candidate Review bundle satisfies `theorem.code.review` v1.x
    /// and declares every required operation (`V2-06`).
    pub fn validate_review_bundle(bundle: &CustomizeArtifactBundle) -> Result<(), CustomizeError> {
        if bundle.role_id != REVIEW_ROLE_ID {
            return Err(CustomizeError::IncompatibleContract {
                reason: format!("expected role `{REVIEW_ROLE_ID}`, got `{}`", bundle.role_id),
            });
        }
        let major = bundle
            .role_version
            .split('.')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if major != 1 {
            return Err(CustomizeError::IncompatibleContract {
                reason: format!(
                    "unsupported role major version `{}` (requires 1.x)",
                    bundle.role_version
                ),
            });
        }
        let source = bundle
            .files
            .get(&bundle.entry_point)
            .map(String::as_str)
            .unwrap_or("");
        if source.trim().is_empty() {
            return Err(CustomizeError::IncompatibleContract {
                reason: format!(
                    "bundle entry point `{}` is missing or empty",
                    bundle.entry_point
                ),
            });
        }
        if bundle
            .compiled
            .get(&bundle.entry_point)
            .is_none_or(|code| code.trim().is_empty())
        {
            return Err(CustomizeError::IncompatibleContract {
                reason: format!(
                    "bundle has no compiled output for entry `{}`",
                    bundle.entry_point
                ),
            });
        }
        for required_op in REVIEW_REQUIRED_OPERATIONS {
            if !bundle
                .declared_operations
                .iter()
                .any(|op| op == required_op)
            {
                return Err(CustomizeError::IncompatibleContract {
                    reason: format!("bundle is missing required Review operation `{required_op}`"),
                });
            }
        }
        Ok(())
    }

    /// Apply a candidate revision in-place on `native`/`gpui` (`V2-06`, `V2-08`):
    /// - Refuses incompatible revisions (missing required operations / wrong major) without changing active state.
    /// - Enforces monotonic epoch fencing.
    /// - Merges new optional settings defaults while preserving all existing user values & unknown keys.
    /// - Records `prior_revision` for exact `undo()`.
    pub fn apply_candidate_revision(
        &mut self,
        owner: &str,
        instance: &str,
        revision: VariantRevisionRef,
        bundle: &CustomizeArtifactBundle,
        attempt_id: &str,
        epoch: u64,
    ) -> Result<HostActivationReceipt, CustomizeError> {
        Self::validate_review_bundle(bundle)?;
        self.cache_bundle(bundle)?;

        let state = self.ensure_state_mut(owner, instance);
        if epoch < state.highest_epoch
            || (epoch == state.highest_epoch
                && state.latest_attempt_id.as_deref().is_some()
                && state.latest_attempt_id.as_deref() != Some(attempt_id))
        {
            return Err(CustomizeError::StaleActivationEpoch {
                instance: instance.to_string(),
                observed_epoch: epoch,
                highest_epoch: state.highest_epoch,
                attempt_id: attempt_id.to_string(),
            });
        }

        // Preserve existing user settings (including unknown keys) and only fill new optional defaults.
        let existing_val = Value::Object(
            state
                .settings
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        state.settings = merge_bundle_settings(&bundle.settings_schema, &existing_val);

        if state.active_revision.as_ref() != Some(&revision) {
            state.prior_revision = state.active_revision.clone();
            state.prior_artifact_digest = state.active_artifact_digest.clone();
        }
        state.desired_revision = Some(revision.clone());
        state.active_revision = Some(revision);
        state.active_artifact_digest = Some(bundle.artifact_digest.clone());
        state.pending_intent = None;
        state.status = NativeInstanceStatus::Applied;
        state.fallback_reason = None;
        state.fallback_message = None;
        state.highest_epoch = epoch;
        state.latest_attempt_id = (!attempt_id.is_empty()).then(|| attempt_id.to_string());
        state.use_original_override = false;
        state.declined_revision = None;

        let receipt = HostActivationReceipt {
            attempt_id: attempt_id.to_string(),
            target_instance: instance.to_string(),
            qualified_target: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch,
            status: ObservedTargetStatus::Applied,
            fallback_reason: None,
            resolved_artifact_digest: Some(bundle.artifact_digest.clone()),
            host_build: Some(PLATINUM_HOST_BUILD.to_string()),
            verified_operation: false,
            last_working_promoted: false,
        };
        state.receipts.push(receipt.clone());
        self.flush()?;
        Ok(receipt)
    }

    /// Record a verified Review operation (`refresh`, `showDiff`, `editFile`, `attach`)
    /// on the active native revision, promoting `last_working_native` ONLY when `Applied` (`V2-06`, `V2-08`).
    pub fn record_verified_operation(
        &mut self,
        owner: &str,
        instance: &str,
        operation: &str,
    ) -> Result<HostActivationReceipt, CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        if state.status != NativeInstanceStatus::Applied {
            return Err(CustomizeError::UnsupportedTarget {
                reason: "cannot promote last_working when native target is not Applied".to_string(),
            });
        }
        let Some(ref active_rev) = state.active_revision else {
            return Err(CustomizeError::UnsupportedTarget {
                reason: "no active custom revision to promote".to_string(),
            });
        };
        let Some(ref digest) = state.active_artifact_digest else {
            return Err(CustomizeError::UnsupportedTarget {
                reason: "no active artifact digest to promote".to_string(),
            });
        };
        state.last_working_native = Some(NativeLastWorkingRecord {
            variant: active_rev.variant.clone(),
            revision: active_rev.revision.clone(),
            artifact_digest: digest.clone(),
            verified_operation: operation.to_string(),
        });
        let receipt = HostActivationReceipt {
            attempt_id: state.latest_attempt_id.clone().unwrap_or_default(),
            target_instance: instance.to_string(),
            qualified_target: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch: state.highest_epoch,
            status: ObservedTargetStatus::Applied,
            fallback_reason: None,
            resolved_artifact_digest: Some(digest.clone()),
            host_build: Some(PLATINUM_HOST_BUILD.to_string()),
            verified_operation: true,
            last_working_promoted: true,
        };
        state.receipts.push(receipt.clone());
        self.flush()?;
        Ok(receipt)
    }

    /// Update one setting value locally without discarding any other keys (`V2-06`, `V2-08`).
    pub fn set_setting_value(
        &mut self,
        owner: &str,
        instance: &str,
        key: impl Into<String>,
        value: Value,
    ) -> Result<(), CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        let key = key.into();
        state.unsent_settings.insert(key.clone(), value.clone());
        state.settings.insert(key, value);
        self.flush()
    }

    /// Take Theorem's settings for keys not edited here, then PUT this
    /// instance's settings if any edit is still unsent.
    pub async fn sync_settings(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
    ) -> Result<(), CustomizeError> {
        let Some(settings_ref) = self
            .instance_state(owner, instance)
            .and_then(|s| s.settings_ref.clone())
        else {
            return Ok(());
        };
        let remote = client.get_settings(&settings_ref).await?;
        let state = self.ensure_state_mut(owner, instance);
        for (key, value) in remote {
            if !state.unsent_settings.contains_key(&key) {
                state.settings.insert(key, value);
            }
        }
        if !state.unsent_settings.is_empty() {
            let request = PutSettingsRequest {
                request_id: format!("req-{}", uuid::Uuid::new_v4().simple()),
                expected_root: None,
                values: state.settings.clone(),
            };
            let response = client.put_settings(&settings_ref, &request).await?;
            self.record_server_root(&response);
            self.ensure_state_mut(owner, instance)
                .unsent_settings
                .clear();
        }
        self.flush()
    }

    /// Record an activation observation locally with strict monotonic epoch fencing (`V2-04`, `BS-020`).
    ///
    /// Rejects stale epochs (`epoch < highest_epoch`) or superseded attempts at the same epoch,
    /// and refuses marking an unsupported/missing target as `Applied`.
    pub fn record_observation_with_fence(
        &mut self,
        owner: &str,
        obs: &ObserveActivationRequest,
    ) -> Result<HostActivationReceipt, CustomizeError> {
        let base_instance = obs
            .target_instance
            .split('@')
            .next()
            .unwrap_or(&obs.target_instance);
        let state = self.ensure_state_mut(owner, base_instance);

        if obs.epoch < state.highest_epoch
            || (obs.epoch == state.highest_epoch
                && state.latest_attempt_id.as_deref().is_some()
                && state.latest_attempt_id.as_deref() != Some(obs.attempt_id.as_str()))
        {
            return Err(CustomizeError::StaleActivationEpoch {
                instance: base_instance.to_string(),
                observed_epoch: obs.epoch,
                highest_epoch: state.highest_epoch,
                attempt_id: obs.attempt_id.clone(),
            });
        }

        if obs.status == ObservedTargetStatus::Applied && obs.resolved_artifact_digest.is_none() {
            return Err(CustomizeError::UnsupportedTarget {
                reason: "Applied observation requires a resolved native artifact digest"
                    .to_string(),
            });
        }

        state.highest_epoch = obs.epoch;
        state.latest_attempt_id = Some(obs.attempt_id.clone());
        state.status = obs.status.into();
        state.fallback_reason = obs.fallback_reason.clone();
        state.fallback_message = obs.message.clone();

        let mut promoted = false;
        if obs.status == ObservedTargetStatus::Applied
            && obs.verified_operation
            && let (Some(rev), Some(digest)) = (
                state.active_revision.clone(),
                obs.resolved_artifact_digest.clone(),
            )
        {
            state.last_working_native = Some(NativeLastWorkingRecord {
                variant: rev.variant,
                revision: rev.revision,
                artifact_digest: digest,
                verified_operation: "verified".to_string(),
            });
            promoted = true;
        }

        let receipt = HostActivationReceipt {
            attempt_id: obs.attempt_id.clone(),
            target_instance: base_instance.to_string(),
            qualified_target: format!("{base_instance}@{}", obs.runtime),
            runtime: obs.runtime.clone(),
            renderer: obs.renderer.clone(),
            epoch: obs.epoch,
            status: obs.status,
            fallback_reason: obs.fallback_reason.clone(),
            resolved_artifact_digest: obs.resolved_artifact_digest.clone(),
            host_build: Some(
                obs.host_build
                    .clone()
                    .unwrap_or_else(|| PLATINUM_HOST_BUILD.to_string()),
            ),
            verified_operation: obs.verified_operation,
            last_working_promoted: promoted,
        };
        state.receipts.push(receipt.clone());
        self.flush()?;
        Ok(receipt)
    }

    /// Resolve a Review instance when the native artifact is unavailable or withdrawn (`V2-04`, `BS-020`).
    ///
    /// Keeps `pending_intent = Some(desired_revision)`, resolves honestly to compatible
    /// `last_working_native` (if distinct and cached) or shipped stock fallback, NEVER claims
    /// `Applied` for the unavailable revision, and NEVER mutates server web bindings.
    pub fn apply_unavailable_fallback(
        &mut self,
        owner: &str,
        instance: &str,
        desired: Option<VariantRevisionRef>,
        reason: FallbackReason,
        message: impl Into<String>,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let msg = message.into();
        let last_working_candidate = self.instance_state(owner, instance).and_then(|s| {
            s.last_working_native.clone().filter(|lw| {
                desired.as_ref().is_none_or(|d| d.revision != lw.revision)
                    && s.declined_revision
                        .as_ref()
                        .is_none_or(|d| d.revision != lw.revision)
            })
        });

        let cached_lw_bundle = last_working_candidate.as_ref().and_then(|lw| {
            let b = self.load_cached_bundle(&lw.artifact_digest)?;
            Self::validate_review_bundle(&b).ok()?;
            Some((lw.clone(), b))
        });

        let state = self.ensure_state_mut(owner, instance);
        state.desired_revision = desired.clone().or_else(|| state.desired_revision.clone());
        state.pending_intent = desired.or_else(|| state.desired_revision.clone());
        state.status = NativeInstanceStatus::Fellback;
        state.fallback_reason = Some(reason.clone());
        state.fallback_message = Some(msg.clone());

        let (active_rev, active_digest, bundle) = if let Some((lw, b)) = cached_lw_bundle {
            let rev = VariantRevisionRef {
                variant: lw.variant,
                revision: lw.revision,
            };
            state.active_revision = Some(rev.clone());
            state.active_artifact_digest = Some(lw.artifact_digest.clone());
            (Some(rev), Some(lw.artifact_digest), Some(b))
        } else {
            state.active_revision = None;
            state.active_artifact_digest = None;
            (None, None, None)
        };

        let epoch = state.highest_epoch;
        let receipt = HostActivationReceipt {
            attempt_id: state.latest_attempt_id.clone().unwrap_or_default(),
            target_instance: instance.to_string(),
            qualified_target: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch,
            status: ObservedTargetStatus::Fellback,
            fallback_reason: Some(reason.clone()),
            resolved_artifact_digest: active_digest.clone(),
            host_build: Some(PLATINUM_HOST_BUILD.to_string()),
            verified_operation: false,
            last_working_promoted: false,
        };
        state.receipts.push(receipt.clone());
        let pending_intent = state.pending_intent.clone();
        let last_observation_error = state.last_observation_error.clone();
        self.flush()?;

        Ok(NativeResolutionOutcome {
            instance_id: instance.to_string(),
            is_custom_active: bundle.is_some(),
            active_revision: active_rev,
            active_artifact_digest: active_digest,
            bundle,
            pending_intent,
            status: ObservedTargetStatus::Fellback,
            fallback_reason: Some(reason),
            fallback_message: Some(msg),
            last_observation_error,
            epoch,
            receipt: Some(receipt),
        })
    }

    /// Resolve offline using locally cached verified bundles without fabricating `Applied` (`V2-04`, `BS-020`).
    pub fn resolve_offline(
        &mut self,
        owner: &str,
        instance: &str,
        desired_remote: Option<VariantRevisionRef>,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let existing = self.instance_state(owner, instance).cloned();
        if let Some(ref st) = existing
            && st.use_original_override
        {
            return Ok(NativeResolutionOutcome {
                instance_id: instance.to_string(),
                is_custom_active: false,
                active_revision: None,
                active_artifact_digest: None,
                bundle: None,
                pending_intent: st.desired_revision.clone(),
                status: ObservedTargetStatus::Fellback,
                fallback_reason: Some(FallbackReason::RuntimeFailure {
                    detail: "user_original_mask: using original stock native Review".to_string(),
                }),
                fallback_message: Some("Using original stock native Review.".to_string()),
                last_observation_error: st.last_observation_error.clone(),
                epoch: st.highest_epoch,
                receipt: st.receipts.last().cloned(),
            });
        }

        // Nothing chosen and nothing active (including after Undo to stock).
        if desired_remote.is_none()
            && existing
                .as_ref()
                .is_none_or(|st| st.active_artifact_digest.is_none())
        {
            return Ok(NativeResolutionOutcome {
                instance_id: instance.to_string(),
                is_custom_active: false,
                active_revision: None,
                active_artifact_digest: None,
                bundle: None,
                pending_intent: None,
                status: ObservedTargetStatus::Applied,
                fallback_reason: None,
                fallback_message: None,
                last_observation_error: existing
                    .as_ref()
                    .and_then(|st| st.last_observation_error.clone()),
                epoch: existing.as_ref().map_or(0, |st| st.highest_epoch),
                receipt: None,
            });
        }

        // If we have a cached valid bundle matching desired (or active when desired is None), use it.
        if let Some(ref st) = existing
            && let Some(ref digest) = st.active_artifact_digest
            && desired_remote
                .as_ref()
                .is_none_or(|d| st.active_revision.as_ref() == Some(d))
            && let Some(bundle) = self.load_cached_bundle(digest)
            && Self::validate_review_bundle(&bundle).is_ok()
        {
            return Ok(NativeResolutionOutcome {
                instance_id: instance.to_string(),
                is_custom_active: true,
                active_revision: st.active_revision.clone(),
                active_artifact_digest: Some(digest.clone()),
                bundle: Some(bundle),
                pending_intent: st.pending_intent.clone(),
                status: st
                    .status
                    .as_observed()
                    .unwrap_or(ObservedTargetStatus::Applied),
                fallback_reason: st.fallback_reason.clone(),
                fallback_message: st.fallback_message.clone(),
                last_observation_error: st.last_observation_error.clone(),
                epoch: st.highest_epoch,
                receipt: st.receipts.last().cloned(),
            });
        }

        self.apply_unavailable_fallback(
            owner,
            instance,
            desired_remote,
            FallbackReason::RuntimeFailure {
                detail: "offline_unavailable: requested native revision is not cached locally"
                    .to_string(),
            },
            "Platinum is offline and the requested native revision is not cached locally; using fallback while preserving pending intent.",
        )
    }

    async fn submit_observation(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
        obs: &ObserveActivationRequest,
    ) -> Option<String> {
        match client.observe_activation(obs).await {
            Ok(resp) => {
                self.record_server_root(&resp);
                self.last_observation_error = None;
                let state = self.ensure_state_mut(owner, instance);
                state.last_observation_error = None;
                let _ = self.flush();
                None
            }
            Err(err) => {
                let err_msg = err.to_string();
                self.last_observation_error = Some(err_msg.clone());
                let state = self.ensure_state_mut(owner, instance);
                state.last_observation_error = Some(err_msg.clone());
                let _ = self.flush();
                Some(err_msg)
            }
        }
    }

    /// Report one activation outcome for Theorem's pending attempt. Without a
    /// pending attempt there is nothing to report.
    async fn report(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
        attempt: &HostAttempt,
        outcome: &NativeResolutionOutcome,
    ) -> Option<String> {
        let attempt_id = attempt.id.clone()?;
        let obs = ObserveActivationRequest {
            request_id: format!("req-{}", uuid::Uuid::new_v4().simple()),
            attempt_id,
            target_instance: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch: attempt.epoch,
            status: outcome.status,
            fallback_reason: outcome.fallback_reason.clone(),
            message: outcome.fallback_message.clone(),
            verified_operation: false,
            resolved_artifact_digest: outcome.active_artifact_digest.clone(),
            host_build: Some(PLATINUM_HOST_BUILD.to_string()),
        };
        self.submit_observation(client, owner, instance, &obs).await
    }

    /// Fall back locally and report it for the pending attempt.
    #[allow(clippy::too_many_arguments)]
    async fn fall_back(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
        attempt: &HostAttempt,
        desired: Option<VariantRevisionRef>,
        reason: FallbackReason,
        message: String,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let mut outcome =
            self.apply_unavailable_fallback(owner, instance, desired, reason, message)?;
        outcome.last_observation_error = self
            .report(client, owner, instance, attempt, &outcome)
            .await;
        Ok(outcome)
    }

    /// Resolve online against `/api/customize/v1/*`, caching verified native bundles,
    /// recording per-host activation receipts (`runtime: "native"`, `renderer: "gpui"`),
    /// and falling back honestly on missing/withdrawn native artifacts (`V2-01`, `V2-04`, `BS-018`, `BS-020`).
    pub async fn resolve_online(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
        project_id: Option<&str>,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let role = self
            .instance_state(owner, instance)
            .map(|s| s.role_id.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| REVIEW_ROLE_ID.to_string());
        self.resolve_online_with_context(
            client,
            owner,
            &role,
            instance,
            DEFAULT_WORKSPACE_ID,
            project_id,
        )
        .await
    }

    /// Resolve online with explicit role, workspace ID, and project ID.
    pub async fn resolve_online_with_context(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        role: &str,
        instance: &str,
        workspace_id: &str,
        project_id: Option<&str>,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let binding_root = self.last_root.unwrap_or(SyncCursor::GENESIS);
        let described = match client
            .describe_native_target(role, instance, workspace_id, project_id, binding_root)
            .await
        {
            Ok(val) => val,
            Err(CustomizeError::Transport(_)) => {
                let desired = self
                    .instance_state(owner, instance)
                    .and_then(|s| s.desired_revision.clone());
                return self.resolve_offline(owner, instance, desired);
            }
            Err(err) => return Err(err),
        };

        self.record_server_root(&described);

        let resolution_val = described.get("resolution").cloned().ok_or_else(|| {
            CustomizeError::Json(
                "customize.target.describe response missing `resolution` object".to_string(),
            )
        })?;
        let resolution: ResolutionResult = serde_json::from_value(resolution_val)
            .map_err(|e| CustomizeError::Json(format!("invalid `resolution` payload: {e}")))?;

        let settings_ref = described
            .get("assignment")
            .and_then(|a| a.get("settingsRef"))
            .and_then(Value::as_str)
            .map(ToString::to_string);

        // The host continues from Theorem's fence and reports only the attempt
        // Theorem says is pending.
        let fence_epoch = described
            .get("hostFence")
            .and_then(|f| f.get("epoch"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let attempt = HostAttempt {
            id: described
                .get("currentAttemptId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            epoch: self
                .instance_state(owner, instance)
                .map_or(0, |s| s.highest_epoch)
                .max(fence_epoch)
                .saturating_add(1),
        };

        if let Some(settings_ref) = settings_ref {
            self.ensure_state_mut(owner, instance).settings_ref = Some(settings_ref);
            if let Err(err) = self.sync_settings(client, owner, instance).await {
                self.last_observation_error = Some(format!("settings not synced: {err}"));
            }
        }

        let desired = resolution.desired.clone();
        let effective_rev = resolution.effective_revision.clone();

        // 0. A local "Use original" or "Undo" outlives the resolve.
        let masked = self.instance_state(owner, instance).is_some_and(|s| {
            s.use_original_override
                || (s.declined_revision.is_some()
                    && s.declined_revision.as_ref() == effective_rev.as_ref().or(desired.as_ref()))
        });
        if masked {
            let mut outcome = self.resolve_offline(owner, instance, None)?;
            outcome.last_observation_error = self
                .report(client, owner, instance, &attempt, &outcome)
                .await;
            return Ok(outcome);
        }

        // 1. Degraded to shipped (or desired revision could not resolve to an effective revision):
        let is_degraded = matches!(
            resolution.winning_rule,
            WinningRule::DegradedToShipped { .. }
        ) || (desired.is_some() && effective_rev.is_none());
        if is_degraded {
            let reason = resolution.fallbacks.first().cloned().unwrap_or_else(|| {
                FallbackReason::TargetUnavailable {
                    runtime: "native".to_string(),
                }
            });
            let message =
                format!("Native GPUI target unavailable ({reason:?}); web binding preserved.");
            return self
                .fall_back(client, owner, instance, &attempt, desired, reason, message)
                .await;
        }

        // 2. Clean shipped fallback or explicit builtin mask (no custom revision requested):
        if matches!(
            resolution.winning_rule,
            WinningRule::ShippedFallback | WinningRule::BuiltinMask { .. }
        ) && effective_rev.is_none()
        {
            let state = self.ensure_state_mut(owner, instance);
            state.desired_revision = None;
            state.active_revision = None;
            state.active_artifact_digest = None;
            state.pending_intent = None;
            state.status = NativeInstanceStatus::Applied;
            state.fallback_reason = None;
            state.fallback_message = None;
            let epoch = state.highest_epoch;
            let last_observation_error = state.last_observation_error.clone();
            self.flush()?;
            let mut outcome = NativeResolutionOutcome {
                instance_id: instance.to_string(),
                is_custom_active: false,
                active_revision: None,
                active_artifact_digest: Some(resolution.effective.artifact_digest),
                bundle: None,
                pending_intent: None,
                status: ObservedTargetStatus::Applied,
                fallback_reason: None,
                fallback_message: None,
                last_observation_error,
                epoch,
                receipt: None,
            };
            if attempt.id.is_some() {
                outcome.last_observation_error = self
                    .report(client, owner, instance, &attempt, &outcome)
                    .await;
            }
            return Ok(outcome);
        }

        // 3. Active custom override or last_working_revision:
        let rev = effective_rev.or_else(|| desired.clone()).ok_or_else(|| {
            CustomizeError::Json(
                "customize.target.describe override missing `effectiveRevision` and `desired`"
                    .to_string(),
            )
        })?;
        let digest = resolution.effective.artifact_digest;
        if digest.trim().is_empty() {
            let reason = FallbackReason::ArtifactMissing {
                revision: rev.revision.clone(),
            };
            let message =
                "No native GPUI artifact digest declared for this revision; using fallback."
                    .to_string();
            return self
                .fall_back(
                    client,
                    owner,
                    instance,
                    &attempt,
                    Some(rev),
                    reason,
                    message,
                )
                .await;
        }

        let bundle = match self.fetch_bundle(client, &digest).await {
            Ok(bundle) => bundle,
            Err(err) => {
                let reason = fetch_failure_reason(&err, &rev.revision);
                let message = format!("Native artifact `{digest}` could not be loaded: {err}");
                return self
                    .fall_back(
                        client,
                        owner,
                        instance,
                        &attempt,
                        Some(rev),
                        reason,
                        message,
                    )
                    .await;
            }
        };

        if let Err(CustomizeError::IncompatibleContract { reason: message }) =
            Self::validate_review_bundle(&bundle)
        {
            let reason = FallbackReason::RoleIncompatible {
                wanted: "1.0.0".to_string(),
                found: bundle.role_version.clone(),
            };
            return self
                .fall_back(
                    client,
                    owner,
                    instance,
                    &attempt,
                    Some(rev),
                    reason,
                    message,
                )
                .await;
        }

        let receipt = self.apply_candidate_revision(
            owner,
            instance,
            rev.clone(),
            &bundle,
            attempt.id.as_deref().unwrap_or_default(),
            attempt.epoch,
        )?;

        let mut outcome = NativeResolutionOutcome {
            instance_id: instance.to_string(),
            is_custom_active: true,
            active_revision: Some(rev),
            active_artifact_digest: Some(digest),
            bundle: Some(bundle),
            pending_intent: None,
            status: ObservedTargetStatus::Applied,
            fallback_reason: None,
            fallback_message: None,
            last_observation_error: None,
            epoch: attempt.epoch,
            receipt: Some(receipt),
        };
        outcome.last_observation_error = self
            .report(client, owner, instance, &attempt, &outcome)
            .await;
        Ok(outcome)
    }

    /// Everything a signed-in host does for one Review: register the instance,
    /// reconcile after being away, then resolve the chosen variant.
    pub async fn sync_review_instance(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
        workspace_id: &str,
        project_id: &str,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let ensured = client
            .ensure_instance(&EnsureInstanceRequest {
                instance: instance.to_string(),
                role: REVIEW_ROLE_ID.to_string(),
                settings_ref: Some(format!("settings:{instance}")),
            })
            .await;
        match ensured {
            Ok(response) => {
                self.record_server_root(&response);
                if self.instance_state(owner, instance).is_some() {
                    self.reconcile_on_reconnect(client, owner, instance, &[])
                        .await?;
                }
            }
            // Offline: the resolve below restores from the cache.
            Err(CustomizeError::Transport(_)) => {}
            Err(err) => return Err(err),
        }
        self.resolve_online_with_context(
            client,
            owner,
            REVIEW_ROLE_ID,
            instance,
            workspace_id,
            Some(project_id),
        )
        .await
    }

    /// Reconcile native activations on reconnect and fence any late/stale acknowledgments (`V2-04`, `BS-020`).
    pub async fn reconcile_on_reconnect(
        &mut self,
        client: &TheoremCustomizeClient,
        owner: &str,
        instance: &str,
        late_acks: &[ObserveActivationRequest],
    ) -> Result<ReconcileReconnectReport, CustomizeError> {
        let current_epoch = self
            .instance_state(owner, instance)
            .map_or(0, |s| s.highest_epoch);
        let mut observed_epochs = BTreeMap::new();
        observed_epochs.insert(instance.to_string(), current_epoch);

        let reconcile_resp = client
            .reconcile_activations(&ReconcileActivationsRequest {
                target_instances: vec![instance.to_string()],
                runtime: "native".to_string(),
                observed_epochs,
            })
            .await?;
        self.record_server_root(&reconcile_resp);

        let mut rejected_stale_attempts = Vec::new();
        let mut accepted_attempts = Vec::new();

        for ack in late_acks {
            match self.record_observation_with_fence(owner, ack) {
                Ok(_) => match client.observe_activation(ack).await {
                    Ok(resp) => {
                        self.record_server_root(&resp);
                        accepted_attempts.push(ack.attempt_id.clone());
                    }
                    Err(CustomizeError::Api { status: 409, .. }) => {
                        rejected_stale_attempts.push(ack.attempt_id.clone());
                    }
                    Err(err) => return Err(err),
                },
                Err(CustomizeError::StaleActivationEpoch { .. }) => {
                    rejected_stale_attempts.push(ack.attempt_id.clone());
                }
                Err(err) => return Err(err),
            }
        }

        let state = self.instance_state(owner, instance);
        Ok(ReconcileReconnectReport {
            reconciled_epoch: state.map_or(current_epoch, |s| s.highest_epoch),
            active_revision: state.and_then(|s| s.active_revision.clone()),
            rejected_stale_attempts,
            accepted_attempts,
        })
    }

    /// Undo the active native customization back to the exact prior revision (`V2-06`, `V2-07`).
    pub fn undo(
        &mut self,
        owner: &str,
        instance: &str,
    ) -> Result<Option<VariantRevisionRef>, CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        // The first undo names the revision Theorem still offers.
        if state.declined_revision.is_none() {
            state.declined_revision = state.active_revision.clone();
        }
        let restored = state.prior_revision.take();
        let restored_digest = state.prior_artifact_digest.take();
        state.active_revision = restored.clone();
        state.active_artifact_digest = restored_digest;
        state.highest_epoch = state.highest_epoch.saturating_add(1);
        state.latest_attempt_id = None;
        state.desired_revision = restored.clone();
        state.pending_intent = None;
        state.use_original_override = false;
        if restored.is_some() {
            state.status = NativeInstanceStatus::Applied;
            state.fallback_reason = None;
            state.fallback_message = None;
        } else {
            state.status = NativeInstanceStatus::Fellback;
            state.fallback_reason = Some(FallbackReason::RuntimeFailure {
                detail: "user_original: restored stock native Review".to_string(),
            });
            state.fallback_message = Some("Restored stock native Review.".to_string());
        }
        self.flush()?;
        Ok(restored)
    }

    /// Out-of-guest native recovery: mask lower choices with shipped stock Review (`V2-07`).
    pub fn use_original(&mut self, owner: &str, instance: &str) -> Result<(), CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        // A second "Use original" must not forget what the first one masked.
        if state.active_revision.is_some() {
            state.prior_revision = state.active_revision.take();
            state.prior_artifact_digest = state.active_artifact_digest.take();
        }
        state.use_original_override = true;
        state.status = NativeInstanceStatus::Fellback;
        state.fallback_reason = Some(FallbackReason::RuntimeFailure {
            detail: "user_original: masked with original native Review".to_string(),
        });
        state.fallback_message = Some("Masked with original native Review.".to_string());
        self.flush()
    }

    /// Out-of-guest native recovery: clear local original mask so project/inherited choice resolves again (`V2-07`).
    pub fn inherit(&mut self, owner: &str, instance: &str) -> Result<(), CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        state.use_original_override = false;
        state.declined_revision = None;
        if state.active_revision.is_none() && state.prior_revision.is_some() {
            state.active_revision = state.prior_revision.take();
            state.active_artifact_digest = state.prior_artifact_digest.take();
            state.status = NativeInstanceStatus::Applied;
            state.fallback_reason = None;
            state.fallback_message = None;
        }
        self.flush()
    }

    /// Out-of-guest recovery when a bundle throws during evaluation (`V2-07`, `BS-020`).
    pub fn recover_from_evaluation_error(
        &mut self,
        owner: &str,
        instance: &str,
        error_message: impl Into<String>,
    ) -> Result<NativeResolutionOutcome, CustomizeError> {
        let err_msg = error_message.into();
        let desired = self.instance_state(owner, instance).and_then(|s| {
            s.active_revision
                .clone()
                .or_else(|| s.desired_revision.clone())
        });
        self.apply_unavailable_fallback(
            owner,
            instance,
            desired,
            FallbackReason::RuntimeFailure {
                detail: err_msg.clone(),
            },
            err_msg,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platinum_core::portable_eval::{
        ProjectionFile, ProjectionStatus, ReviewProjection, evaluate_review_grouping_bundle,
    };
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const SHIPPED_REVIEW_DIGEST: &str = "sha256:theorem.code.review.shipped.v1";

    #[derive(Default)]
    struct MockCustomizeServerState {
        bundles: BTreeMap<String, CustomizeArtifactBundle>,
        settings: BTreeMap<String, BTreeMap<String, Value>>,
        web_binding_active: bool,
        native_artifact_available: bool,
        native_digest: Option<String>,
        desired_revision: Option<VariantRevisionRef>,
        highest_native_epoch: u64,
        current_root: SyncCursor,
        host_receipts: Vec<HostActivationReceipt>,
        observations: Vec<ObserveActivationRequest>,
        force_observe_error: Option<(u16, String, String)>,
        current_attempt_id: Option<String>,
    }

    async fn read_http_request(
        stream: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_text.lines();
        let first = lines.next()?;
        let mut parts = first.split_whitespace();
        let method = parts.next()?.to_string();
        let path = parts.next()?.to_string();
        let mut content_len = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-length")
            {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_len {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(content_len);
        Some((method, path, body))
    }

    async fn write_json_response(
        stream: &mut tokio::net::TcpStream,
        status: u16,
        reason: &str,
        body: &Value,
    ) {
        let payload = serde_json::to_vec(body).unwrap_or_default();
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(&payload).await;
        let _ = stream.shutdown().await;
    }

    fn handle_mock_request(
        state: &Arc<Mutex<MockCustomizeServerState>>,
        method: &str,
        path: &str,
        body_bytes: &[u8],
    ) -> (u16, &'static str, Value) {
        let body: Value = if body_bytes.is_empty() {
            Value::Null
        } else {
            match serde_json::from_slice(body_bytes) {
                Ok(v) => v,
                Err(err) => {
                    return (
                        422,
                        "Unprocessable Entity",
                        json!({
                            "error": "customize_arguments_invalid",
                            "code": "customize_arguments_invalid",
                            "message": format!("invalid JSON body: {err}"),
                        }),
                    );
                }
            }
        };

        if method == "POST" && path == "/api/customize/v1/dispatch" {
            let op = body
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = body.get("arguments").cloned().unwrap_or(Value::Null);
            if op == "customize.target.describe" {
                let req: TargetDescribeRequest = match serde_json::from_value(args) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return (
                            422,
                            "Unprocessable Entity",
                            json!({
                                "error": "customize_arguments_invalid",
                                "code": "customize_arguments_invalid",
                                "message": format!("customize.target.describe arguments do not match its declared schema: {err}"),
                            }),
                        );
                    }
                };
                if req.role.trim().is_empty()
                    || req.instance.trim().is_empty()
                    || req.context.workspace_id.trim().is_empty()
                {
                    return (
                        422,
                        "Unprocessable Entity",
                        json!({
                            "error": "customize_arguments_invalid",
                            "code": "customize_arguments_invalid",
                            "message": "role, instance, and context.workspaceId must be non-empty",
                        }),
                    );
                }
                let guard = state.lock().expect("lock");
                let shipped_impl = ImplementationRef {
                    module_id: REVIEW_ROLE_ID.to_string(),
                    version: "1.0.0".to_string(),
                    artifact_digest: SHIPPED_REVIEW_DIGEST.to_string(),
                };
                let (effective, effective_revision, winning_rule, fallbacks) =
                    if req.target.runtime == "native" {
                        if guard.native_artifact_available
                            && let (Some(desired), Some(digest)) =
                                (guard.desired_revision.clone(), guard.native_digest.clone())
                        {
                            let bundle_meta = guard.bundles.get(&digest);
                            let eff = ImplementationRef {
                                module_id: bundle_meta
                                    .map(|b| b.module_id.clone())
                                    .unwrap_or_else(|| "user.review.dirgroup".to_string()),
                                version: bundle_meta
                                    .map(|b| b.version.clone())
                                    .unwrap_or_else(|| "1.0.0".to_string()),
                                artifact_digest: digest,
                            };
                            (
                                eff,
                                Some(desired.clone()),
                                WinningRule::Override {
                                    scope: json!({
                                        "kind": "user_default",
                                        "owner": "alice",
                                    }),
                                    revision: desired,
                                },
                                Vec::new(),
                            )
                        } else if let Some(desired) = guard.desired_revision.clone() {
                            let fb = FallbackReason::ArtifactMissing {
                                revision: desired.revision.clone(),
                            };
                            (
                                shipped_impl.clone(),
                                None,
                                WinningRule::DegradedToShipped { desired },
                                vec![fb],
                            )
                        } else {
                            (
                                shipped_impl.clone(),
                                None,
                                WinningRule::ShippedFallback,
                                Vec::new(),
                            )
                        }
                    } else if guard.web_binding_active
                        && let Some(desired) = guard.desired_revision.clone()
                    {
                        (
                            ImplementationRef {
                                module_id: "user.review.dirgroup".to_string(),
                                version: "1.0.0".to_string(),
                                artifact_digest: guard
                                    .native_digest
                                    .clone()
                                    .unwrap_or_else(|| SHIPPED_REVIEW_DIGEST.to_string()),
                            },
                            Some(desired.clone()),
                            WinningRule::Override {
                                scope: json!({
                                    "kind": "user_default",
                                    "owner": "alice",
                                }),
                                revision: desired,
                            },
                            Vec::new(),
                        )
                    } else {
                        (
                            shipped_impl.clone(),
                            None,
                            WinningRule::ShippedFallback,
                            Vec::new(),
                        )
                    };

                return (
                    200,
                    "OK",
                    json!({
                        "operation": "customize.target.describe",
                        "root": guard.current_root,
                        "contract": {
                            "roleId": req.role,
                            "version": "1.0.0",
                            "label": "Code Review",
                            "fallback": shipped_impl,
                        },
                        "resolution": {
                            "role": req.role,
                            "instance": req.instance,
                            "desired": guard.desired_revision,
                            "effective": effective,
                            "effectiveRevision": effective_revision,
                            "roleVersion": "1.0.0",
                            "bindingRoot": guard.current_root,
                            "target": req.target,
                            "winningRule": winning_rule,
                            "fallbacks": fallbacks,
                        },
                        "assignment": {
                            "owner": "alice",
                            "instance": req.instance,
                            "role": req.role,
                            "contractVersion": "1.0.0",
                            "original": shipped_impl,
                            "settingsRef": "review-settings",
                            "bindings": [],
                        },
                        "hostReceipts": guard.host_receipts,
                        "hostFence": {
                            "runtime": "native",
                            "epoch": guard.highest_native_epoch,
                            "latestAttemptId": guard.current_attempt_id,
                        },
                        "currentAttemptId": guard.current_attempt_id,
                    }),
                );
            }
            return (200, "OK", json!({ "ok": true }));
        }

        if let Some(digest) = path.strip_prefix("/api/customize/v1/bundles/") {
            if method == "GET" {
                let guard = state.lock().expect("lock");
                if let Some(b) = guard.bundles.get(digest) {
                    return (200, "OK", serde_json::to_value(b).expect("bundle json"));
                }
                return (
                    404,
                    "Not Found",
                    json!({ "code": "artifact_missing", "message": "not found" }),
                );
            }
            if method == "PUT" {
                let bundle: CustomizeArtifactBundle = match serde_json::from_value(body) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return (
                            422,
                            "Unprocessable Entity",
                            json!({
                                "error": "customize_arguments_invalid",
                                "code": "customize_arguments_invalid",
                                "message": format!("invalid CustomizeArtifactBundle: {err}"),
                            }),
                        );
                    }
                };
                state
                    .lock()
                    .expect("lock")
                    .bundles
                    .insert(digest.to_string(), bundle);
                return (200, "OK", json!({ "stored": true }));
            }
        }

        if method == "POST" && path == "/api/customize/v1/activations/observe" {
            let req: ObserveActivationRequest = match serde_json::from_value(body) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return (
                        422,
                        "Unprocessable Entity",
                        json!({
                            "error": "customize_arguments_invalid",
                            "code": "customize_arguments_invalid",
                            "message": format!("invalid ObserveActivationRequest: {err}"),
                        }),
                    );
                }
            };
            let mut guard = state.lock().expect("lock");
            if let Some((status, code, msg)) = guard.force_observe_error.clone() {
                let reason = match status {
                    403 => "Forbidden",
                    409 => "Conflict",
                    _ => "Unprocessable Entity",
                };
                return (
                    status,
                    reason,
                    json!({
                        "error": code,
                        "code": code,
                        "message": msg,
                    }),
                );
            }
            if req.epoch < guard.highest_native_epoch {
                return (
                    409,
                    "Conflict",
                    json!({
                        "error": "stale_activation_epoch",
                        "code": "stale_root",
                        "message": "stale activation epoch rejected",
                    }),
                );
            }
            guard.highest_native_epoch = req.epoch;
            guard.current_root.txn_id += 1;
            let receipt = HostActivationReceipt {
                attempt_id: req.attempt_id.clone(),
                target_instance: req
                    .target_instance
                    .split('@')
                    .next()
                    .unwrap_or(&req.target_instance)
                    .to_string(),
                qualified_target: req.target_instance.clone(),
                runtime: req.runtime.clone(),
                renderer: req.renderer.clone(),
                epoch: req.epoch,
                status: req.status,
                fallback_reason: req.fallback_reason.clone(),
                resolved_artifact_digest: req.resolved_artifact_digest.clone(),
                host_build: req.host_build.clone(),
                verified_operation: req.verified_operation,
                last_working_promoted: false,
            };
            guard.host_receipts.push(receipt.clone());
            guard.observations.push(req);
            return (
                200,
                "OK",
                json!({
                    "recorded": true,
                    "hostReceipt": receipt,
                    "hostReceipts": guard.host_receipts,
                    "lastWorkingPromoted": false,
                    "replayed": false,
                    "root": guard.current_root,
                }),
            );
        }

        if method == "POST" && path == "/api/customize/v1/activations/reconcile" {
            let req: ReconcileActivationsRequest = match serde_json::from_value(body) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return (
                        422,
                        "Unprocessable Entity",
                        json!({
                            "error": "customize_arguments_invalid",
                            "code": "customize_arguments_invalid",
                            "message": format!("invalid ReconcileActivationsRequest: {err}"),
                        }),
                    );
                }
            };
            let mut guard = state.lock().expect("lock");
            if let Some(&ep) = req.observed_epochs.values().max()
                && ep > guard.highest_native_epoch
            {
                guard.highest_native_epoch = ep;
            }
            return (
                200,
                "OK",
                json!({
                    "reconciled": [],
                    "root": guard.current_root,
                }),
            );
        }

        if method == "POST" && path == "/api/customize/v1/targets/withdraw" {
            let req: WithdrawTargetArtifactRequest = match serde_json::from_value(body) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return (
                        422,
                        "Unprocessable Entity",
                        json!({
                            "error": "customize_arguments_invalid",
                            "code": "customize_arguments_invalid",
                            "message": format!("invalid WithdrawTargetArtifactRequest: {err}"),
                        }),
                    );
                }
            };
            let mut guard = state.lock().expect("lock");
            if req.runtime == "native" {
                guard.native_artifact_available = false;
            }
            guard.current_root.txn_id += 1;
            return (
                200,
                "OK",
                json!({
                    "withdrawn": true,
                    "revisionId": req.revision_id,
                    "runtime": req.runtime,
                    "root": guard.current_root,
                }),
            );
        }

        if let Some(sref) = path.strip_prefix("/api/customize/v1/settings/") {
            if method == "GET" {
                let guard = state.lock().expect("lock");
                let values = guard.settings.get(sref).cloned().unwrap_or_default();
                return (
                    200,
                    "OK",
                    json!({
                        "settingsRef": sref,
                        "values": values,
                        "root": guard.current_root,
                    }),
                );
            }
            if method == "PUT" {
                let req: PutSettingsRequest = match serde_json::from_value(body) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return (
                            422,
                            "Unprocessable Entity",
                            json!({
                                "error": "customize_arguments_invalid",
                                "code": "customize_arguments_invalid",
                                "message": format!("invalid PutSettingsRequest: {err}"),
                            }),
                        );
                    }
                };
                let mut guard = state.lock().expect("lock");
                guard.settings.insert(sref.to_string(), req.values);
                guard.current_root.txn_id += 1;
                return (
                    200,
                    "OK",
                    json!({ "saved": true, "root": guard.current_root }),
                );
            }
        }

        (
            404,
            "Not Found",
            json!({ "code": "not_found", "message": path }),
        )
    }

    async fn start_mock_customize_server(
        state: Arc<Mutex<MockCustomizeServerState>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    if let Some((method, path, body)) = read_http_request(&mut stream).await {
                        let (status, reason, resp) =
                            handle_mock_request(&st, &method, &path, &body);
                        write_json_response(&mut stream, status, reason, &resp).await;
                    }
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    /// A bundle whose digest matches its record. `compiled` is CommonJS.
    fn review_bundle(
        tag: &str,
        version: &str,
        compiled: &str,
        ops: &[&str],
        schema: Vec<BundleSettingField>,
    ) -> CustomizeArtifactBundle {
        let code = BTreeMap::from([("index.js".to_string(), compiled.to_string())]);
        let mut bundle = CustomizeArtifactBundle {
            artifact_digest: String::new(),
            source_digest: format!("src-{tag}"),
            module_id: "user.review.dirgroup".to_string(),
            version: version.to_string(),
            role_id: REVIEW_ROLE_ID.to_string(),
            role_version: "1.0.0".to_string(),
            entry_point: "index.js".to_string(),
            export_function: Some("groupChanges".to_string()),
            files: code.clone(),
            compiled: code,
            settings_schema: schema,
            requested_capabilities: vec!["scm.read".to_string()],
            declared_operations: ops.iter().map(|s| (*s).to_string()).collect(),
        };
        bundle.artifact_digest =
            bundle_artifact_digest(&serde_json::to_value(&bundle).expect("record"));
        bundle
    }

    fn field(name: &str, kind: &str, default: Value) -> BundleSettingField {
        serde_json::from_value(
            json!({ "name": name, "label": name, "kind": kind, "default": default }),
        )
        .expect("field")
    }

    fn projection(paths: &[&str]) -> ReviewProjection {
        ReviewProjection {
            project_id: "p".to_string(),
            workspace_id: "p".to_string(),
            repo_id: "p".to_string(),
            worktree_id: "w".to_string(),
            head_oid: "head".to_string(),
            source_kind: "working".to_string(),
            attribution: Value::Null,
            files: paths
                .iter()
                .map(|path| ProjectionFile {
                    path: (*path).to_string(),
                    status: ProjectionStatus::Modified,
                    additions: 0,
                    deletions: 0,
                    hunks: Vec::new(),
                })
                .collect(),
        }
    }

    #[tokio::test]
    async fn v2_01_and_bs_018_native_gpui_resolves_shared_choice_and_emits_distinct_receipt() {
        let dir = tempdir().expect("profile");
        let js = r#"
exports.groupChanges = function (projection, settings) {
  const map = new Map();
  for (const f of projection.files) {
    const ix = f.path.indexOf("/");
    const id = ix === -1 ? "__root__" : f.path.slice(0, ix);
    const label = ix === -1 ? settings.otherLabel : id;
    if (!map.has(id)) map.set(id, { id, label, files: [] });
    map.get(id).files.push(f.path);
  }
  return { groups: Array.from(map.values()) };
};
"#;
        let bundle = review_bundle(
            "sha256:native-v1",
            "1.0.0",
            js,
            REVIEW_REQUIRED_OPERATIONS,
            vec![field("otherLabel", "text", json!("Other"))],
        );
        let digest = bundle.artifact_digest.clone();
        let initial_root = SyncCursor {
            root: [7u8; 32],
            txn_id: 3,
        };
        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            bundles: BTreeMap::from([(digest.clone(), bundle)]),
            settings: BTreeMap::from([(
                "review-settings".to_string(),
                BTreeMap::from([("otherLabel".to_string(), json!("Shared Root"))]),
            )]),
            web_binding_active: true,
            native_artifact_available: true,
            native_digest: Some(digest.clone()),
            desired_revision: Some(VariantRevisionRef {
                variant: "var-dirgroup".to_string(),
                revision: "rev-1".to_string(),
            }),
            highest_native_epoch: 0,
            current_root: initial_root,
            host_receipts: vec![HostActivationReceipt {
                attempt_id: "att-shared-1".to_string(),
                target_instance: "review".to_string(),
                qualified_target: "review@browser".to_string(),
                runtime: "browser".to_string(),
                renderer: "web".to_string(),
                epoch: 1,
                status: ObservedTargetStatus::Applied,
                fallback_reason: None,
                resolved_artifact_digest: Some(digest.clone()),
                host_build: None,
                verified_operation: true,
                last_working_promoted: true,
            }],
            observations: Vec::new(),
            force_observe_error: None,
            current_attempt_id: Some("att-shared-1".to_string()),
        }));
        let (base_url, handle) = start_mock_customize_server(Arc::clone(&state)).await;

        let client = TheoremCustomizeClient::new(base_url, "tok-alice");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        let outcome = coord
            .resolve_online(&client, "alice", "review", Some("proj-a"))
            .await
            .expect("resolve online");

        assert!(outcome.is_custom_active);
        assert_eq!(outcome.status, ObservedTargetStatus::Applied);
        assert!(outcome.last_observation_error.is_none());
        assert_eq!(
            coord.last_root(),
            Some(SyncCursor {
                root: [7u8; 32],
                txn_id: 4,
            }),
            "coordinator must cache updated SyncCursor root from Theorem responses"
        );
        let receipt = outcome.receipt.expect("native receipt");
        assert_eq!(receipt.attempt_id, "att-shared-1");
        assert_eq!(receipt.runtime, "native");
        assert_eq!(receipt.renderer, "gpui");
        assert_eq!(receipt.host_build.as_deref(), Some(PLATINUM_HOST_BUILD));
        assert_eq!(
            receipt.resolved_artifact_digest.as_deref(),
            Some(digest.as_str())
        );

        // Zero /mcp calls
        assert!(
            client.called_paths().iter().all(|p| !p.contains("/mcp")),
            "native customize client must never touch /mcp"
        );

        // Execute fetched portable bundle directly on native Platinum
        let active_bundle = outcome.bundle.expect("bundle");
        let st = coord.instance_state("alice", "review").expect("state");
        let settings_val = Value::Object(
            st.settings
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        let changes = projection(&["README.md", "src/core.rs", "src/extra/hidden.rs"]);
        let grouped =
            evaluate_review_grouping_bundle(&active_bundle, &changes, &settings_val).expect("eval");
        let group = |key: &str| grouped.groups.iter().find(|g| g.key == key).expect(key);
        assert_eq!(group("__root__").label, "Shared Root");
        assert_eq!(group("src").paths.len(), 2);

        handle.abort();
    }

    #[tokio::test]
    async fn v2_04_and_bs_020_withdrawal_offline_fallback_and_stale_epoch_fencing() {
        let dir = tempdir().expect("profile");
        let js_v1 =
            "exports.groupChanges = (p) => ({ groups: [{ label: 'V1', files: p.files }] });";
        let js_v2 =
            "exports.groupChanges = (p) => ({ groups: [{ label: 'V2', files: p.files }] });";
        let b1 = review_bundle("v1", "1.0.0", js_v1, REVIEW_REQUIRED_OPERATIONS, vec![]);
        let b2 = review_bundle("v2", "1.1.0", js_v2, REVIEW_REQUIRED_OPERATIONS, vec![]);
        let (digest_v1, digest_v2) = (b1.artifact_digest.clone(), b2.artifact_digest.clone());

        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            bundles: BTreeMap::from([(digest_v1.clone(), b1), (digest_v2.clone(), b2)]),
            settings: BTreeMap::new(),
            web_binding_active: true,
            native_artifact_available: true,
            native_digest: Some(digest_v1.clone()),
            desired_revision: Some(VariantRevisionRef {
                variant: "var-1".to_string(),
                revision: "rev-1".to_string(),
            }),
            highest_native_epoch: 0,
            current_root: SyncCursor::GENESIS,
            host_receipts: Vec::new(),
            observations: Vec::new(),
            force_observe_error: None,
            current_attempt_id: Some("att-pending".to_string()),
        }));
        let (base_url, handle) = start_mock_customize_server(Arc::clone(&state)).await;
        let client = TheoremCustomizeClient::new(base_url, "tok-alice");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());

        // 1. Activate rev-1 and verify operation so it becomes last_working_native.
        let r1 = coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("resolve v1");
        assert_eq!(r1.status, ObservedTargetStatus::Applied);
        assert!(r1.last_observation_error.is_none());
        let ver = coord
            .record_verified_operation("alice", "review", "refresh")
            .expect("verify op");
        assert!(ver.last_working_promoted);

        // 2. Withdraw native artifact with typed SyncCursor while web stays active.
        client
            .withdraw_target_artifact(&WithdrawTargetArtifactRequest {
                request_id: "req-withdraw-1".to_string(),
                expected_root: coord.last_root(),
                revision_id: "rev-1".to_string(),
                runtime: "native".to_string(),
            })
            .await
            .expect("withdraw");

        let fb = coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("fallback");
        assert_eq!(fb.status, ObservedTargetStatus::Fellback);
        assert_eq!(
            fb.fallback_reason,
            Some(FallbackReason::ArtifactMissing {
                revision: "rev-1".to_string(),
            })
        );
        assert!(fb.last_observation_error.is_none());
        assert_eq!(
            fb.pending_intent.as_ref().map(|r| r.revision.as_str()),
            Some("rev-1")
        );
        assert!(
            state.lock().expect("lock").web_binding_active,
            "native fallback must never erase web choice"
        );

        // 3. Offline open for an uncached revision rev-2 reports RuntimeFailure & preserves pending intent.
        let offline = coord
            .resolve_offline(
                "alice",
                "review",
                Some(VariantRevisionRef {
                    variant: "var-1".to_string(),
                    revision: "rev-2".to_string(),
                }),
            )
            .expect("offline resolve");
        assert_eq!(offline.status, ObservedTargetStatus::Fellback);
        assert!(matches!(
            offline.fallback_reason,
            Some(FallbackReason::RuntimeFailure { .. })
        ));
        assert_eq!(
            offline.pending_intent.as_ref().map(|r| r.revision.as_str()),
            Some("rev-2")
        );

        // 4. Reconnect with compatible native rev-2 at higher epoch, then deliver late stale ack from epoch 1.
        {
            let mut g = state.lock().expect("lock");
            g.native_artifact_available = true;
            g.native_digest = Some(digest_v2.clone());
            g.desired_revision = Some(VariantRevisionRef {
                variant: "var-1".to_string(),
                revision: "rev-2".to_string(),
            });
            g.highest_native_epoch = 4;
            g.host_receipts.push(HostActivationReceipt {
                attempt_id: "att-v2-prev".to_string(),
                target_instance: "review".to_string(),
                qualified_target: "review@native".to_string(),
                runtime: "native".to_string(),
                renderer: "gpui".to_string(),
                epoch: 4,
                status: ObservedTargetStatus::Applied,
                fallback_reason: None,
                resolved_artifact_digest: Some(digest_v2.clone()),
                host_build: Some(PLATINUM_HOST_BUILD.to_string()),
                verified_operation: false,
                last_working_promoted: false,
            });
        }
        let r2 = coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("resolve v2");
        assert_eq!(r2.status, ObservedTargetStatus::Applied);
        assert_eq!(r2.epoch, 5);

        let late_ack = ObserveActivationRequest {
            request_id: "req-late".to_string(),
            attempt_id: "att-old-1".to_string(),
            target_instance: "review@native".to_string(),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch: 1,
            status: ObservedTargetStatus::Fellback,
            fallback_reason: Some(FallbackReason::ArtifactMissing {
                revision: "rev-1".to_string(),
            }),
            message: Some("late stale ack".to_string()),
            verified_operation: false,
            resolved_artifact_digest: None,
            host_build: Some(PLATINUM_HOST_BUILD.to_string()),
        };
        let recon = coord
            .reconcile_on_reconnect(&client, "alice", "review", &[late_ack])
            .await
            .expect("reconcile");
        assert_eq!(recon.rejected_stale_attempts, vec!["att-old-1".to_string()]);
        assert_eq!(
            recon.active_revision.as_ref().map(|r| r.revision.as_str()),
            Some("rev-2"),
            "late acknowledgment must never roll back newer compatible revision"
        );

        handle.abort();
    }

    #[tokio::test]
    async fn wire_contract_parity_enforces_describe_schema_tagged_fallback_reason_and_surfaces_observe_errors()
     {
        // Verify exact wire JSON shapes for every FallbackReason variant & ObservedTargetStatus.
        assert_eq!(
            serde_json::to_value(FallbackReason::TargetUnavailable {
                runtime: "native".to_string()
            })
            .expect("json"),
            json!({ "kind": "target_unavailable", "runtime": "native" })
        );
        assert_eq!(
            serde_json::to_value(FallbackReason::ArtifactMissing {
                revision: "rev-1".to_string()
            })
            .expect("json"),
            json!({ "kind": "artifact_missing", "revision": "rev-1" })
        );
        assert_eq!(
            serde_json::to_value(FallbackReason::RoleIncompatible {
                wanted: "1.0.0".to_string(),
                found: "2.0.0".to_string()
            })
            .expect("json"),
            json!({ "kind": "role_incompatible", "wanted": "1.0.0", "found": "2.0.0" })
        );
        assert_eq!(
            serde_json::to_value(FallbackReason::ScopeDenied {
                capability: "scm.read".to_string()
            })
            .expect("json"),
            json!({ "kind": "scope_denied", "capability": "scm.read" })
        );
        assert_eq!(
            serde_json::to_value(FallbackReason::VariantRetired {
                variant: "var-old".to_string()
            })
            .expect("json"),
            json!({ "kind": "variant_retired", "variant": "var-old" })
        );
        assert_eq!(
            serde_json::to_value(FallbackReason::RuntimeFailure {
                detail: "boom".to_string()
            })
            .expect("json"),
            json!({ "kind": "runtime_failure", "detail": "boom" })
        );
        assert!(
            serde_json::from_value::<ObservedTargetStatus>(json!("pending")).is_err(),
            "wire ObservedTargetStatus must reject `pending`"
        );

        let dir = tempdir().expect("profile");
        let js = "export function groupChanges(files) { return { groups: [{ key: 'all', label: 'All', files }] }; }";
        let bundle = review_bundle("err", "1.0.0", js, REVIEW_REQUIRED_OPERATIONS, vec![]);
        let digest = bundle.artifact_digest.clone();
        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            bundles: BTreeMap::from([(digest.clone(), bundle)]),
            settings: BTreeMap::new(),
            web_binding_active: true,
            native_artifact_available: true,
            native_digest: Some(digest.clone()),
            desired_revision: Some(VariantRevisionRef {
                variant: "var-err".to_string(),
                revision: "rev-1".to_string(),
            }),
            highest_native_epoch: 0,
            current_root: SyncCursor::GENESIS,
            host_receipts: Vec::new(),
            observations: Vec::new(),
            force_observe_error: Some((
                409,
                "stale_activation_epoch".to_string(),
                "observed epoch is behind server fence".to_string(),
            )),
            current_attempt_id: Some("att-1".to_string()),
        }));
        let (base_url, handle) = start_mock_customize_server(Arc::clone(&state)).await;
        let client = TheoremCustomizeClient::new(&base_url, "tok-alice");

        // 1. Missing `role` / `context` on customize.target.describe MUST be rejected with HTTP 422.
        let bad_describe = client
            .dispatch(
                "customize.target.describe",
                json!({
                    "instance": "review",
                    "target": native_gpui_target_profile(),
                }),
            )
            .await
            .expect_err("omitting role & context must return HTTP 422");
        assert!(matches!(
            bad_describe,
            CustomizeError::Api { status: 422, .. }
        ));

        // 2. Raw bare-string fallbackReason or status="pending" on /activations/observe MUST fail 422.
        let raw_http = reqwest::Client::new();
        let bare_fb_resp = raw_http
            .post(format!("{base_url}/api/customize/v1/activations/observe"))
            .json(&json!({
                "requestId": "req-bad-fb",
                "attemptId": "att-1",
                "targetInstance": "review@native",
                "runtime": "native",
                "renderer": "gpui",
                "epoch": 1,
                "status": "fellback",
                "fallbackReason": "artifact_missing",
                "verifiedOperation": false,
            }))
            .send()
            .await
            .expect("http send");
        assert_eq!(bare_fb_resp.status().as_u16(), 422);

        let pending_status_resp = raw_http
            .post(format!("{base_url}/api/customize/v1/activations/observe"))
            .json(&json!({
                "requestId": "req-bad-status",
                "attemptId": "att-1",
                "targetInstance": "review@native",
                "runtime": "native",
                "renderer": "gpui",
                "epoch": 1,
                "status": "pending",
                "verifiedOperation": false,
            }))
            .send()
            .await
            .expect("http send");
        assert_eq!(pending_status_resp.status().as_u16(), 422);

        // 3. HTTP 409 error from observe_activation MUST be recorded on coordinator & outcome (never dropped).
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        let outcome = coord
            .resolve_online(&client, "alice", "review", Some("proj-a"))
            .await
            .expect("resolve online completes locally while surfacing observe error");
        assert!(
            outcome
                .last_observation_error
                .as_deref()
                .is_some_and(|e| e.contains("409") && e.contains("stale_activation_epoch")),
            "expected surfaced 409 error, got {:?}",
            outcome.last_observation_error
        );
        assert_eq!(
            coord.last_observation_error(),
            outcome.last_observation_error.as_deref()
        );

        handle.abort();
    }

    #[test]
    fn v2_06_update_in_place_preserves_settings_rejects_incompatible_and_supports_undo() {
        let dir = tempdir().expect("profile");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        let js = "exports.groupChanges = (p) => ({ groups: [{ label: 'G', files: p.files }] });";

        let rev1_bundle = review_bundle(
            "rev1",
            "1.0.0",
            js,
            REVIEW_REQUIRED_OPERATIONS,
            vec![field("otherLabel", "text", json!("Other"))],
        );
        coord
            .apply_candidate_revision(
                "alice",
                "review",
                VariantRevisionRef {
                    variant: "var-a".to_string(),
                    revision: "rev-1".to_string(),
                },
                &rev1_bundle,
                "att-1",
                1,
            )
            .expect("apply rev 1");
        coord
            .set_setting_value("alice", "review", "otherLabel", json!("Personal Root"))
            .expect("set personal");
        coord
            .set_setting_value("alice", "review", "unknownUserPref", json!(42))
            .expect("set unknown");

        // Compatible opt-in rev-2 adds optional setting `showCounts` -> preserves personal & unknown settings!
        let rev2_bundle = review_bundle(
            "rev2",
            "1.1.0",
            js,
            REVIEW_REQUIRED_OPERATIONS,
            vec![
                field("otherLabel", "text", json!("Other")),
                field("showCounts", "boolean", json!(true)),
            ],
        );
        coord
            .apply_candidate_revision(
                "alice",
                "review",
                VariantRevisionRef {
                    variant: "var-a".to_string(),
                    revision: "rev-2".to_string(),
                },
                &rev2_bundle,
                "att-2",
                2,
            )
            .expect("apply rev 2");
        let st = coord.instance_state("alice", "review").expect("state");
        assert_eq!(st.settings.get("otherLabel"), Some(&json!("Personal Root")));
        assert_eq!(st.settings.get("unknownUserPref"), Some(&json!(42)));
        assert_eq!(st.settings.get("showCounts"), Some(&json!(true)));

        // Incompatible rev-3 drops required `attach` operation -> refused & stays inactive!
        let bad_ops = &[
            "showDiff",
            "refresh",
            "selectedFile",
            "editFile",
            "inspectHistorical",
        ];
        let rev3_bad = review_bundle("rev3-bad", "1.2.0", js, bad_ops, vec![]);
        let err = coord
            .apply_candidate_revision(
                "alice",
                "review",
                VariantRevisionRef {
                    variant: "var-a".to_string(),
                    revision: "rev-3-bad".to_string(),
                },
                &rev3_bad,
                "att-3",
                3,
            )
            .expect_err("missing required op must fail");
        assert!(matches!(err, CustomizeError::IncompatibleContract { .. }));
        assert_eq!(
            coord
                .instance_state("alice", "review")
                .and_then(|s| s.active_revision.as_ref())
                .map(|r| r.revision.as_str()),
            Some("rev-2")
        );

        // Undo restores exact prior revision `rev-1` while keeping settings intact.
        let undone = coord.undo("alice", "review").expect("undo");
        assert_eq!(undone.as_ref().map(|r| r.revision.as_str()), Some("rev-1"));
        let st_after = coord
            .instance_state("alice", "review")
            .expect("state after undo");
        assert_eq!(
            st_after.settings.get("otherLabel"),
            Some(&json!("Personal Root"))
        );
        assert_eq!(st_after.settings.get("unknownUserPref"), Some(&json!(42)));
    }

    fn chosen(digest: &str, bundle: CustomizeArtifactBundle) -> MockCustomizeServerState {
        MockCustomizeServerState {
            bundles: BTreeMap::from([(digest.to_string(), bundle)]),
            native_artifact_available: true,
            native_digest: Some(digest.to_string()),
            desired_revision: Some(VariantRevisionRef {
                variant: "var".to_string(),
                revision: "rev-1".to_string(),
            }),
            ..Default::default()
        }
    }

    const ONE_GROUP: &str =
        "exports.groupChanges = (p) => ({ groups: [{ label: 'G', files: p.files }] });";

    #[test]
    fn review_instance_id_is_the_shared_web_and_desktop_rule() {
        // printf 'proj\nwork' | sha256sum
        let expected = format!("{:x}", Sha256::digest(b"proj\nwork"));
        assert_eq!(
            review_instance_id("proj", "work"),
            format!("review.{}", &expected[..16])
        );
        assert_ne!(
            review_instance_id("proj", "work"),
            review_instance_id("pro", "jwork")
        );
    }

    #[tokio::test]
    async fn a_bundle_that_does_not_match_its_digest_is_refused_and_not_cached() {
        let dir = tempdir().expect("profile");
        let good = review_bundle(
            "good",
            "1.0.0",
            ONE_GROUP,
            REVIEW_REQUIRED_OPERATIONS,
            vec![],
        );
        let digest = good.artifact_digest.clone();
        let mut tampered = good;
        tampered.compiled.insert(
            "index.js".to_string(),
            "exports.groupChanges = () => ({ groups: [] });".to_string(),
        );
        let state = Arc::new(Mutex::new(chosen(&digest, tampered)));
        let (base_url, handle) = start_mock_customize_server(state).await;
        let client = TheoremCustomizeClient::new(base_url, "tok");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        let outcome = coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("resolve");
        assert!(!outcome.is_custom_active);
        assert!(
            matches!(
                &outcome.fallback_reason,
                Some(FallbackReason::RuntimeFailure { detail }) if detail.contains("digest mismatch")
            ),
            "{:?}",
            outcome.fallback_reason
        );
        assert!(coord.load_cached_bundle(&digest).is_none());
        handle.abort();
    }

    #[tokio::test]
    async fn without_a_pending_attempt_the_choice_applies_and_nothing_is_reported() {
        let dir = tempdir().expect("profile");
        let bundle = review_bundle("a", "1.0.0", ONE_GROUP, REVIEW_REQUIRED_OPERATIONS, vec![]);
        let digest = bundle.artifact_digest.clone();
        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            highest_native_epoch: 7,
            ..chosen(&digest, bundle)
        }));
        let (base_url, handle) = start_mock_customize_server(Arc::clone(&state)).await;
        let client = TheoremCustomizeClient::new(base_url, "tok");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        let outcome = coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("resolve");
        assert!(outcome.is_custom_active);
        assert_eq!(outcome.epoch, 8, "continues from the host fence");
        assert!(state.lock().expect("lock").observations.is_empty());
        handle.abort();
    }

    #[tokio::test]
    async fn use_original_and_undo_survive_the_next_resolve() {
        let dir = tempdir().expect("profile");
        let bundle = review_bundle("a", "1.0.0", ONE_GROUP, REVIEW_REQUIRED_OPERATIONS, vec![]);
        let digest = bundle.artifact_digest.clone();
        let state = Arc::new(Mutex::new(chosen(&digest, bundle)));
        let (base_url, handle) = start_mock_customize_server(state).await;
        let client = TheoremCustomizeClient::new(base_url, "tok");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        macro_rules! resolve {
            () => {
                coord
                    .resolve_online(&client, "alice", "review", None)
                    .await
                    .expect("resolve")
            };
        }
        assert!(resolve!().is_custom_active);

        coord.use_original("alice", "review").expect("use original");
        assert!(!resolve!().is_custom_active);
        coord.inherit("alice", "review").expect("inherit");
        assert!(resolve!().is_custom_active);

        coord.undo("alice", "review").expect("undo");
        assert!(!resolve!().is_custom_active);
        let reopened = NativeCustomizeCoordinator::open(dir.path())
            .resolve_offline("alice", "review", None)
            .expect("offline");
        assert!(!reopened.is_custom_active);
        handle.abort();
    }

    #[tokio::test]
    async fn an_edited_setting_is_put_and_not_overwritten_by_the_remote_value() {
        let dir = tempdir().expect("profile");
        let bundle = review_bundle(
            "a",
            "1.0.0",
            ONE_GROUP,
            REVIEW_REQUIRED_OPERATIONS,
            vec![field("depth", "number", json!(1))],
        );
        let digest = bundle.artifact_digest.clone();
        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            settings: BTreeMap::from([(
                "review-settings".to_string(),
                BTreeMap::from([("depth".to_string(), json!(2))]),
            )]),
            ..chosen(&digest, bundle)
        }));
        let (base_url, handle) = start_mock_customize_server(Arc::clone(&state)).await;
        let client = TheoremCustomizeClient::new(base_url, "tok");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("resolve");
        coord
            .set_setting_value("alice", "review", "depth", json!(5))
            .expect("edit");
        coord
            .resolve_online(&client, "alice", "review", None)
            .await
            .expect("resolve again");
        let local = coord.instance_state("alice", "review").expect("state");
        assert_eq!(local.settings["depth"], json!(5));
        assert!(local.unsent_settings.is_empty());
        assert_eq!(
            state.lock().expect("lock").settings["review-settings"]["depth"],
            json!(5)
        );
        handle.abort();
    }

    #[test]
    fn a_snapshot_is_adopted_only_if_the_live_state_did_not_move() {
        let dir = tempdir().expect("profile");
        let mut live = NativeCustomizeCoordinator::open(dir.path());
        live.set_setting_value("alice", "review", "a", json!(1))
            .expect("seed");
        let base = live.instance_state("alice", "review").cloned();
        let mut snapshot = live.detached_snapshot();
        snapshot
            .set_setting_value("alice", "review", "a", json!(2))
            .expect("remote");
        assert_eq!(
            NativeCustomizeCoordinator::open(dir.path())
                .instance_state("alice", "review")
                .expect("on disk")
                .settings["a"],
            json!(1),
            "a snapshot never writes"
        );
        live.set_setting_value("alice", "review", "a", json!(3))
            .expect("local edit while resolving");
        assert!(
            !live
                .adopt(&snapshot, "alice", "review", base.as_ref())
                .expect("adopt")
        );
        assert_eq!(
            live.instance_state("alice", "review")
                .expect("state")
                .settings["a"],
            json!(3)
        );
    }
}
