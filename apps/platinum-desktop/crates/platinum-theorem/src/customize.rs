//! Typed native Theorem Customize client (`/api/customize/v1/*`) and durable
//! local coordinator for Platinum GPUI (`V2-01`, `V2-04`, `V2-06`, `V2-08`,
//! `BS-018`, `BS-020`).
//!
//! All requests target the native Theorem HTTP API (`/api/customize/v1/*`) and
//! NEVER route through `/mcp`. Local state persists atomically under
//! `profile_dir/customize_state.json` alongside verified portable bundles under
//! `profile_dir/customize_bundles/`.

use platinum_core::portable_eval::{
    PortableBundleSpec, PortableSettingField, merge_bundle_settings,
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

/// Logical variant + immutable revision pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantRevisionRef {
    pub variant: String,
    pub revision: String,
}

/// Observed activation status for a host target (`V2-01`, `V2-04`, `BS-020`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedTargetStatus {
    #[default]
    Pending,
    Applied,
    Fellback,
    Failed,
}

/// Explicit reason a native host resolved to fallback instead of the desired revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackReason {
    TargetUnavailable,
    ArtifactMissing,
    OfflineUnavailable,
    IncompatibleContract,
    EvaluationFailed,
    UserOriginal,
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawTargetArtifactRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_root: Option<Value>,
    pub revision_id: String,
    pub runtime: String,
}

/// Request body for `PUT /api/customize/v1/settings/:settings_ref`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutSettingsRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_root: Option<Value>,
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
    pub host_build: String,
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

    /// `GET /api/customize/v1/bundles/:artifact_digest`
    pub async fn get_bundle(
        &self,
        artifact_digest: &str,
    ) -> Result<CustomizeArtifactBundle, CustomizeError> {
        let path = format!("/api/customize/v1/bundles/{artifact_digest}");
        self.record_path(&path);
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .headers(self.build_headers())
            .send()
            .await
            .map_err(|e| CustomizeError::Transport(e.to_string()))?;
        let val = Self::parse_json_response(resp).await?;
        let bundle_val = val.get("bundle").cloned().unwrap_or(val);
        serde_json::from_value(bundle_val).map_err(|e| CustomizeError::Json(e.to_string()))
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

    /// Describe a placed surface instance for Platinum's `native`/`gpui` target profile.
    pub async fn describe_native_target(
        &self,
        instance: &str,
        project_id: Option<&str>,
    ) -> Result<Value, CustomizeError> {
        let mut args = json!({
            "instance": instance,
            "target": native_gpui_target_profile(),
        });
        if let Some(pid) = project_id
            && let Some(obj) = args.as_object_mut()
        {
            obj.insert("projectId".to_string(), json!(pid));
        }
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
    pub status: ObservedTargetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<FallbackReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_message: Option<String>,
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
    pub epoch: u64,
    pub receipt: Option<HostActivationReceipt>,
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
    instances: BTreeMap<String, NativeInstanceState>,
}

/// Durable local coordinator for native GPUI customization state, offline fallback,
/// epoch fencing, verified bundle caching, and safe in-place upgrades.
#[derive(Debug, Clone)]
pub struct NativeCustomizeCoordinator {
    state_path: PathBuf,
    bundles_dir: PathBuf,
    quarantined: Option<QuarantinedFile>,
    instances: BTreeMap<String, NativeInstanceState>,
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
            instances: persisted.instances,
        }
    }

    /// Damaged state file moved aside on open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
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
        let persisted = PersistedCustomizeState {
            schema_version: 1,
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

    /// Persist a verified bundle atomically to `profile_dir/customize_bundles/`.
    pub fn cache_bundle(
        &self,
        bundle: &CustomizeArtifactBundle,
    ) -> Result<PathBuf, CustomizeError> {
        let path = self.bundle_file_path(&bundle.artifact_digest);
        let bytes =
            serde_json::to_vec_pretty(bundle).map_err(|e| CustomizeError::Json(e.to_string()))?;
        atomic_write(&path, &bytes).map_err(|e| CustomizeError::Io(e.to_string()))?;
        Ok(path)
    }

    /// Load a previously cached bundle by artifact digest.
    pub fn load_cached_bundle(&self, artifact_digest: &str) -> Option<CustomizeArtifactBundle> {
        let path = self.bundle_file_path(artifact_digest);
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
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
    /// - Merges new optional settings defaults while preserving all existing user values & unknown keys!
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
        state.status = ObservedTargetStatus::Applied;
        state.fallback_reason = None;
        state.fallback_message = None;
        state.highest_epoch = epoch;
        state.latest_attempt_id = Some(attempt_id.to_string());
        state.use_original_override = false;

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
            host_build: PLATINUM_HOST_BUILD.to_string(),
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
        if state.status != ObservedTargetStatus::Applied {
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
            attempt_id: state
                .latest_attempt_id
                .clone()
                .unwrap_or_else(|| "verified-op".to_string()),
            target_instance: instance.to_string(),
            qualified_target: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch: state.highest_epoch,
            status: ObservedTargetStatus::Applied,
            fallback_reason: None,
            resolved_artifact_digest: Some(digest.clone()),
            host_build: PLATINUM_HOST_BUILD.to_string(),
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
        state.settings.insert(key.into(), value);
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
        state.status = obs.status;
        state.fallback_reason = obs.fallback_reason;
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
            fallback_reason: obs.fallback_reason,
            resolved_artifact_digest: obs.resolved_artifact_digest.clone(),
            host_build: obs
                .host_build
                .clone()
                .unwrap_or_else(|| PLATINUM_HOST_BUILD.to_string()),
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
        let last_working_candidate = self
            .instance_state(owner, instance)
            .and_then(|s| s.last_working_native.clone())
            .filter(|lw| desired.as_ref().is_none_or(|d| d.revision != lw.revision));

        let cached_lw_bundle = last_working_candidate.as_ref().and_then(|lw| {
            let b = self.load_cached_bundle(&lw.artifact_digest)?;
            Self::validate_review_bundle(&b).ok()?;
            Some((lw.clone(), b))
        });

        let state = self.ensure_state_mut(owner, instance);
        state.desired_revision = desired.clone().or_else(|| state.desired_revision.clone());
        state.pending_intent = desired.or_else(|| state.desired_revision.clone());
        state.status = ObservedTargetStatus::Fellback;
        state.fallback_reason = Some(reason);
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
            attempt_id: state
                .latest_attempt_id
                .clone()
                .unwrap_or_else(|| format!("fallback-{epoch}")),
            target_instance: instance.to_string(),
            qualified_target: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch,
            status: ObservedTargetStatus::Fellback,
            fallback_reason: Some(reason),
            resolved_artifact_digest: active_digest.clone(),
            host_build: PLATINUM_HOST_BUILD.to_string(),
            verified_operation: false,
            last_working_promoted: false,
        };
        state.receipts.push(receipt.clone());
        let pending_intent = state.pending_intent.clone();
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
                fallback_reason: Some(FallbackReason::UserOriginal),
                fallback_message: Some("Using original stock native Review.".to_string()),
                epoch: st.highest_epoch,
                receipt: st.receipts.last().cloned(),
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
                status: st.status,
                fallback_reason: st.fallback_reason,
                fallback_message: st.fallback_message.clone(),
                epoch: st.highest_epoch,
                receipt: st.receipts.last().cloned(),
            });
        }

        self.apply_unavailable_fallback(
            owner,
            instance,
            desired_remote,
            FallbackReason::OfflineUnavailable,
            "Platinum is offline and the requested native revision is not cached locally; using fallback while preserving pending intent.",
        )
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
        let described = match client.describe_native_target(instance, project_id).await {
            Ok(val) => val,
            Err(CustomizeError::Transport(_)) => {
                let desired = self
                    .instance_state(owner, instance)
                    .and_then(|s| s.desired_revision.clone());
                return self.resolve_offline(owner, instance, desired);
            }
            Err(err) => return Err(err),
        };

        let desired = parse_variant_revision(described.get("desired"));
        let effective = parse_variant_revision(described.get("effective"));
        let artifact_digest = described
            .get("artifactDigest")
            .or_else(|| described.get("resolvedArtifactDigest"))
            .or_else(|| {
                described
                    .get("effective")
                    .and_then(|e| e.get("artifactDigest"))
            })
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let fallback_reason_wire = described.get("fallbackReason").and_then(Value::as_str);
        let attempt_id = described
            .get("attemptId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("att-native-{}", uuid::Uuid::new_v4().simple()));
        let next_epoch = described
            .get("epoch")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| {
                self.instance_state(owner, instance)
                    .map_or(1, |s| s.highest_epoch.saturating_add(1))
            });
        let settings_ref = described
            .get("settingsRef")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        // If the server reports a fallback (e.g., web-only revision or withdrawn native artifact):
        if let Some(reason_str) = fallback_reason_wire {
            let reason = match reason_str {
                "artifact_missing" => FallbackReason::ArtifactMissing,
                "target_unavailable" => FallbackReason::TargetUnavailable,
                _ => FallbackReason::TargetUnavailable,
            };
            let outcome = self.apply_unavailable_fallback(
                owner,
                instance,
                desired,
                reason,
                format!("Native GPUI target unavailable ({reason_str}); web binding preserved."),
            )?;
            let obs = ObserveActivationRequest {
                request_id: format!("req-{}", uuid::Uuid::new_v4().simple()),
                attempt_id,
                target_instance: format!("{instance}@native"),
                runtime: "native".to_string(),
                renderer: "gpui".to_string(),
                epoch: next_epoch,
                status: ObservedTargetStatus::Fellback,
                fallback_reason: Some(reason),
                message: outcome.fallback_message.clone(),
                verified_operation: false,
                resolved_artifact_digest: outcome.active_artifact_digest.clone(),
                host_build: Some(PLATINUM_HOST_BUILD.to_string()),
            };
            let _ = client.observe_activation(&obs).await;
            return Ok(outcome);
        }

        // If no custom revision or artifact digest is selected, run stock native Review cleanly.
        let (Some(rev), Some(digest)) = (effective.or_else(|| desired.clone()), artifact_digest)
        else {
            return self.apply_unavailable_fallback(
                owner,
                instance,
                desired,
                FallbackReason::TargetUnavailable,
                "No native GPUI artifact declared for this revision; using stock Review.",
            );
        };

        // Fetch bundle (falling back to cache if already present).
        let bundle = match self.load_cached_bundle(&digest) {
            Some(b) => b,
            None => match client.get_bundle(&digest).await {
                Ok(b) => b,
                Err(_) => {
                    return self.apply_unavailable_fallback(
                        owner,
                        instance,
                        Some(rev),
                        FallbackReason::ArtifactMissing,
                        format!("Native artifact `{digest}` could not be fetched."),
                    );
                }
            },
        };

        if let Err(CustomizeError::IncompatibleContract { reason }) =
            Self::validate_review_bundle(&bundle)
        {
            return self.apply_unavailable_fallback(
                owner,
                instance,
                Some(rev),
                FallbackReason::IncompatibleContract,
                reason,
            );
        }

        // Sync remote settings without erasing local unknown keys.
        if let Some(ref sref) = settings_ref
            && let Ok(remote_settings) = client.get_settings(sref).await
        {
            let state = self.ensure_state_mut(owner, instance);
            for (k, v) in remote_settings {
                state.settings.insert(k, v);
            }
        }

        let receipt = self.apply_candidate_revision(
            owner,
            instance,
            rev.clone(),
            &bundle,
            &attempt_id,
            next_epoch,
        )?;

        let obs = ObserveActivationRequest {
            request_id: format!("req-{}", uuid::Uuid::new_v4().simple()),
            attempt_id,
            target_instance: format!("{instance}@native"),
            runtime: "native".to_string(),
            renderer: "gpui".to_string(),
            epoch: next_epoch,
            status: ObservedTargetStatus::Applied,
            fallback_reason: None,
            message: None,
            verified_operation: false,
            resolved_artifact_digest: Some(digest.clone()),
            host_build: Some(PLATINUM_HOST_BUILD.to_string()),
        };
        let _ = client.observe_activation(&obs).await;

        Ok(NativeResolutionOutcome {
            instance_id: instance.to_string(),
            is_custom_active: true,
            active_revision: Some(rev),
            active_artifact_digest: Some(digest),
            bundle: Some(bundle),
            pending_intent: None,
            status: ObservedTargetStatus::Applied,
            fallback_reason: None,
            fallback_message: None,
            epoch: next_epoch,
            receipt: Some(receipt),
        })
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

        let _ = client
            .reconcile_activations(&ReconcileActivationsRequest {
                target_instances: vec![instance.to_string()],
                runtime: "native".to_string(),
                observed_epochs,
            })
            .await?;

        let mut rejected_stale_attempts = Vec::new();
        let mut accepted_attempts = Vec::new();

        for ack in late_acks {
            match self.record_observation_with_fence(owner, ack) {
                Ok(_) => match client.observe_activation(ack).await {
                    Ok(_) => accepted_attempts.push(ack.attempt_id.clone()),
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
        let restored = state.prior_revision.take();
        let restored_digest = state.prior_artifact_digest.take();
        state.active_revision = restored.clone();
        state.active_artifact_digest = restored_digest;
        state.highest_epoch = state.highest_epoch.saturating_add(1);
        state.latest_attempt_id = Some(format!("undo-epoch-{}", state.highest_epoch));
        state.pending_intent = None;
        state.use_original_override = false;
        if restored.is_some() {
            state.status = ObservedTargetStatus::Applied;
            state.fallback_reason = None;
            state.fallback_message = None;
        } else {
            state.status = ObservedTargetStatus::Fellback;
            state.fallback_reason = Some(FallbackReason::UserOriginal);
            state.fallback_message = Some("Restored stock native Review.".to_string());
        }
        self.flush()?;
        Ok(restored)
    }

    /// Out-of-guest native recovery: mask lower choices with shipped stock Review (`V2-07`).
    pub fn use_original(&mut self, owner: &str, instance: &str) -> Result<(), CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        state.prior_revision = state.active_revision.take();
        state.prior_artifact_digest = state.active_artifact_digest.take();
        state.use_original_override = true;
        state.status = ObservedTargetStatus::Fellback;
        state.fallback_reason = Some(FallbackReason::UserOriginal);
        state.fallback_message = Some("Masked with original native Review.".to_string());
        self.flush()
    }

    /// Out-of-guest native recovery: clear local original mask so project/inherited choice resolves again (`V2-07`).
    pub fn inherit(&mut self, owner: &str, instance: &str) -> Result<(), CustomizeError> {
        let state = self.ensure_state_mut(owner, instance);
        state.use_original_override = false;
        if state.active_revision.is_none() && state.prior_revision.is_some() {
            state.active_revision = state.prior_revision.clone();
            state.active_artifact_digest = state.prior_artifact_digest.clone();
            state.status = ObservedTargetStatus::Applied;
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
        let desired = self.instance_state(owner, instance).and_then(|s| {
            s.active_revision
                .clone()
                .or_else(|| s.desired_revision.clone())
        });
        self.apply_unavailable_fallback(
            owner,
            instance,
            desired,
            FallbackReason::EvaluationFailed,
            error_message,
        )
    }
}

fn parse_variant_revision(val: Option<&Value>) -> Option<VariantRevisionRef> {
    let obj = val?.as_object()?;
    let variant = obj
        .get("variant")
        .or_else(|| obj.get("variantId"))
        .and_then(Value::as_str)?
        .to_string();
    let revision = obj
        .get("revision")
        .or_else(|| obj.get("revisionId"))
        .and_then(Value::as_str)?
        .to_string();
    Some(VariantRevisionRef { variant, revision })
}

#[cfg(test)]
mod tests {
    use super::*;
    use platinum_core::portable_eval::{PortableReviewFile, evaluate_review_grouping_bundle};
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[derive(Default)]
    struct MockCustomizeServerState {
        bundles: BTreeMap<String, CustomizeArtifactBundle>,
        settings: BTreeMap<String, BTreeMap<String, Value>>,
        web_binding_active: bool,
        native_artifact_available: bool,
        native_digest: Option<String>,
        desired_revision: Option<VariantRevisionRef>,
        highest_native_epoch: u64,
        observations: Vec<ObserveActivationRequest>,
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
            serde_json::from_slice(body_bytes).unwrap_or(Value::Null)
        };
        if method == "POST" && path == "/api/customize/v1/dispatch" {
            let op = body
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let guard = state.lock().expect("lock");
            if op == "customize.target.describe" {
                let runtime = body
                    .get("arguments")
                    .and_then(|a| a.get("target"))
                    .and_then(|t| t.get("runtime"))
                    .and_then(Value::as_str)
                    .unwrap_or("native");
                if runtime == "native" {
                    if guard.native_artifact_available {
                        return (
                            200,
                            "OK",
                            json!({
                                "desired": guard.desired_revision,
                                "effective": guard.desired_revision,
                                "artifactDigest": guard.native_digest,
                                "attemptId": format!("att-{}", guard.highest_native_epoch + 1),
                                "epoch": guard.highest_native_epoch + 1,
                                "settingsRef": "review-settings",
                            }),
                        );
                    }
                    return (
                        200,
                        "OK",
                        json!({
                            "desired": guard.desired_revision,
                            "effective": Value::Null,
                            "fallbackReason": "artifact_missing",
                            "attemptId": format!("att-fb-{}", guard.highest_native_epoch + 1),
                            "epoch": guard.highest_native_epoch + 1,
                        }),
                    );
                }
                return (
                    200,
                    "OK",
                    json!({
                        "desired": guard.desired_revision,
                        "effective": if guard.web_binding_active {
                            serde_json::to_value(&guard.desired_revision).unwrap_or(Value::Null)
                        } else {
                            Value::Null
                        },
                    }),
                );
            }
            return (200, "OK", json!({ "ok": true }));
        }

        if let Some(digest) = path.strip_prefix("/api/customize/v1/bundles/") {
            if method == "GET" {
                let guard = state.lock().expect("lock");
                if let Some(b) = guard.bundles.get(digest) {
                    return (200, "OK", json!({ "bundle": b }));
                }
                return (
                    404,
                    "Not Found",
                    json!({ "code": "artifact_missing", "message": "not found" }),
                );
            }
            if method == "PUT"
                && let Ok(bundle) = serde_json::from_value::<CustomizeArtifactBundle>(body)
            {
                state
                    .lock()
                    .expect("lock")
                    .bundles
                    .insert(digest.to_string(), bundle);
                return (200, "OK", json!({ "stored": true }));
            }
        }

        if method == "POST" && path == "/api/customize/v1/activations/observe" {
            let req: ObserveActivationRequest = serde_json::from_value(body).expect("observe req");
            let mut guard = state.lock().expect("lock");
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
            guard.observations.push(req);
            return (200, "OK", json!({ "recorded": true }));
        }

        if method == "POST" && path == "/api/customize/v1/activations/reconcile" {
            let req: ReconcileActivationsRequest =
                serde_json::from_value(body).expect("reconcile req");
            let mut guard = state.lock().expect("lock");
            if let Some(&ep) = req.observed_epochs.values().max()
                && ep > guard.highest_native_epoch
            {
                guard.highest_native_epoch = ep;
            }
            return (200, "OK", json!({ "reconciled": [] }));
        }

        if method == "POST" && path == "/api/customize/v1/targets/withdraw" {
            let req: WithdrawTargetArtifactRequest =
                serde_json::from_value(body).expect("withdraw req");
            let mut guard = state.lock().expect("lock");
            if req.runtime == "native" {
                guard.native_artifact_available = false;
            }
            return (
                200,
                "OK",
                json!({
                    "withdrawn": true,
                    "revisionId": req.revision_id,
                    "runtime": req.runtime,
                }),
            );
        }

        if let Some(sref) = path.strip_prefix("/api/customize/v1/settings/") {
            if method == "GET" {
                let guard = state.lock().expect("lock");
                let values = guard.settings.get(sref).cloned().unwrap_or_default();
                return (200, "OK", json!({ "settingsRef": sref, "values": values }));
            }
            if method == "PUT" {
                let req: PutSettingsRequest = serde_json::from_value(body).expect("put settings");
                state
                    .lock()
                    .expect("lock")
                    .settings
                    .insert(sref.to_string(), req.values);
                return (200, "OK", json!({ "saved": true }));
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

    fn review_bundle(
        digest: &str,
        version: &str,
        js: &str,
        ops: &[&str],
        schema: Vec<BundleSettingField>,
    ) -> CustomizeArtifactBundle {
        let mut files = BTreeMap::new();
        files.insert("index.js".to_string(), js.to_string());
        CustomizeArtifactBundle {
            artifact_digest: digest.to_string(),
            source_digest: format!("src-{digest}"),
            module_id: "user.review.dirgroup".to_string(),
            version: version.to_string(),
            role_id: REVIEW_ROLE_ID.to_string(),
            role_version: "1.0.0".to_string(),
            entry_point: "index.js".to_string(),
            export_function: Some("groupChanges".to_string()),
            files,
            settings_schema: schema,
            requested_capabilities: vec!["scm.read".to_string()],
            declared_operations: ops.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[tokio::test]
    async fn v2_01_and_bs_018_native_gpui_resolves_shared_choice_and_emits_distinct_receipt() {
        let dir = tempdir().expect("profile");
        let js = r#"
export function groupChanges(files, settings) {
  const rootLabel = settings.otherLabel || "Other";
  const map = new Map();
  for (const f of files) {
    const ix = f.path.indexOf("/");
    const key = ix === -1 ? "__root__" : f.path.slice(0, ix);
    const label = ix === -1 ? rootLabel : key;
    if (!map.has(key)) map.set(key, { key, label, files: [] });
    map.get(key).files.push(f);
  }
  return { groups: Array.from(map.values()) };
}
"#;
        let bundle = review_bundle(
            "sha256:native-v1",
            "1.0.0",
            js,
            REVIEW_REQUIRED_OPERATIONS,
            vec![BundleSettingField {
                name: "otherLabel".to_string(),
                label: "Root files label".to_string(),
                kind: "string".to_string(),
                default: Some(json!("Other")),
            }],
        );
        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            bundles: BTreeMap::from([("sha256:native-v1".to_string(), bundle)]),
            settings: BTreeMap::from([(
                "review-settings".to_string(),
                BTreeMap::from([("otherLabel".to_string(), json!("Shared Root"))]),
            )]),
            web_binding_active: true,
            native_artifact_available: true,
            native_digest: Some("sha256:native-v1".to_string()),
            desired_revision: Some(VariantRevisionRef {
                variant: "var-dirgroup".to_string(),
                revision: "rev-1".to_string(),
            }),
            highest_native_epoch: 0,
            observations: Vec::new(),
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
        let receipt = outcome.receipt.expect("native receipt");
        assert_eq!(receipt.runtime, "native");
        assert_eq!(receipt.renderer, "gpui");
        assert_eq!(receipt.host_build, PLATINUM_HOST_BUILD);
        assert_eq!(
            receipt.resolved_artifact_digest.as_deref(),
            Some("sha256:native-v1")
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
        let files = vec![
            PortableReviewFile::new("README.md"),
            PortableReviewFile::new("src/core.rs"),
            PortableReviewFile::new("src/extra/hidden.rs"),
        ];
        let grouped =
            evaluate_review_grouping_bundle(&active_bundle, &files, &settings_val).expect("eval");
        assert_eq!(
            grouped
                .groups
                .iter()
                .find(|g| g.key == "__root__")
                .expect("root")
                .label,
            "Shared Root"
        );
        assert_eq!(
            grouped
                .groups
                .iter()
                .find(|g| g.key == "src")
                .expect("src")
                .files
                .len(),
            2
        );

        handle.abort();
    }

    #[tokio::test]
    async fn v2_04_and_bs_020_withdrawal_offline_fallback_and_stale_epoch_fencing() {
        let dir = tempdir().expect("profile");
        let js_v1 = "export function groupChanges(files) { return { groups: [{ key: 'all', label: 'V1', files }] }; }";
        let js_v2 = "export function groupChanges(files) { return { groups: [{ key: 'all', label: 'V2', files }] }; }";
        let b1 = review_bundle(
            "sha256:native-v1",
            "1.0.0",
            js_v1,
            REVIEW_REQUIRED_OPERATIONS,
            vec![],
        );
        let b2 = review_bundle(
            "sha256:native-v2",
            "1.1.0",
            js_v2,
            REVIEW_REQUIRED_OPERATIONS,
            vec![],
        );

        let state = Arc::new(Mutex::new(MockCustomizeServerState {
            bundles: BTreeMap::from([
                ("sha256:native-v1".to_string(), b1),
                ("sha256:native-v2".to_string(), b2),
            ]),
            settings: BTreeMap::new(),
            web_binding_active: true,
            native_artifact_available: true,
            native_digest: Some("sha256:native-v1".to_string()),
            desired_revision: Some(VariantRevisionRef {
                variant: "var-1".to_string(),
                revision: "rev-1".to_string(),
            }),
            highest_native_epoch: 0,
            observations: Vec::new(),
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
        let ver = coord
            .record_verified_operation("alice", "review", "refresh")
            .expect("verify op");
        assert!(ver.last_working_promoted);

        // 2. Withdraw native artifact while web stays active.
        client
            .withdraw_target_artifact(&WithdrawTargetArtifactRequest {
                request_id: "req-withdraw-1".to_string(),
                expected_root: None,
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
        assert_eq!(fb.fallback_reason, Some(FallbackReason::ArtifactMissing));
        assert_eq!(
            fb.pending_intent.as_ref().map(|r| r.revision.as_str()),
            Some("rev-1")
        );
        assert!(
            state.lock().expect("lock").web_binding_active,
            "native fallback must never erase web choice"
        );

        // 3. Offline open for an uncached revision rev-2 reports OfflineUnavailable & preserves pending intent.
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
        assert_eq!(
            offline.fallback_reason,
            Some(FallbackReason::OfflineUnavailable)
        );
        assert_eq!(
            offline.pending_intent.as_ref().map(|r| r.revision.as_str()),
            Some("rev-2")
        );

        // 4. Reconnect with compatible native rev-2 at higher epoch, then deliver late stale ack from epoch 1.
        {
            let mut g = state.lock().expect("lock");
            g.native_artifact_available = true;
            g.native_digest = Some("sha256:native-v2".to_string());
            g.desired_revision = Some(VariantRevisionRef {
                variant: "var-1".to_string(),
                revision: "rev-2".to_string(),
            });
            g.highest_native_epoch = 4;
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
            fallback_reason: Some(FallbackReason::ArtifactMissing),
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

    #[test]
    fn v2_06_update_in_place_preserves_settings_rejects_incompatible_and_supports_undo() {
        let dir = tempdir().expect("profile");
        let mut coord = NativeCustomizeCoordinator::open(dir.path());
        let js = "export function groupChanges(files) { return { groups: [{ key: 'g', label: 'G', files }] }; }";

        let rev1_bundle = review_bundle(
            "sha256:rev1",
            "1.0.0",
            js,
            REVIEW_REQUIRED_OPERATIONS,
            vec![BundleSettingField {
                name: "otherLabel".to_string(),
                label: "Root label".to_string(),
                kind: "string".to_string(),
                default: Some(json!("Other")),
            }],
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
            "sha256:rev2",
            "1.1.0",
            js,
            REVIEW_REQUIRED_OPERATIONS,
            vec![
                BundleSettingField {
                    name: "otherLabel".to_string(),
                    label: "Root label".to_string(),
                    kind: "string".to_string(),
                    default: Some(json!("Other")),
                },
                BundleSettingField {
                    name: "showCounts".to_string(),
                    label: "Show file counts".to_string(),
                    kind: "boolean".to_string(),
                    default: Some(json!(true)),
                },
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
        let rev3_bad = review_bundle("sha256:rev3-bad", "1.2.0", js, bad_ops, vec![]);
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
}
