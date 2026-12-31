//! Native HTTP client for Theorem Memory and Self-Discovery 1.0 (`/api/memory/v1/*`).
//!
//! Matches `docs/plans/theorem-memory-and-discovery-1.0/api-contract.md` verbatim.
//! All mutating calls send owner authentication, `operationId`, and `Idempotency-Key`,
//! and fail closed on 401/403 revocation or 409 `operation_id_conflict`.

use crate::chat_client::{TheoremChatConfig, TheoremProblem};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::Duration;

/// Errors produced by [`TheoremMemoryClient`].
#[derive(Debug, thiserror::Error)]
pub enum MemoryClientError {
    #[error("unauthorized or revoked credentials ({code}): {detail}")]
    Unauthorized {
        /// 401 when the credential was not accepted, 403 when it may not.
        status: u16,
        code: String,
        detail: String,
    },
    #[error("operation_id conflict: {detail}")]
    OperationIdConflict { detail: String },
    #[error("memory API problem HTTP {status} ({code}): {detail}")]
    Problem {
        status: u16,
        code: String,
        detail: String,
    },
    #[error("HTTP transport failed: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("invalid JSON response: {0}")]
    Decode(#[from] serde_json::Error),
}

// ---- §2 Sources Contract ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePreviewRequest {
    pub adapter: String,
    pub preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partitions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    pub processing_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_remote_model: Option<bool>,
    /// Folders the person chose; empty means the adapter's usual location.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
    /// Finished chat uploads, for an export file the person chose.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upload_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCapabilities {
    #[serde(default)]
    pub live_sync: bool,
    #[serde(default)]
    pub file_import_only: bool,
    #[serde(default)]
    pub incremental_cursor: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateCoverage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireMixedContentWarning {
    pub item_ref: String,
    pub reason: String,
    pub suggested_exclusion: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePreviewSample {
    pub native_id: String,
    pub summary: String,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePreviewResponse {
    pub preview_id: String,
    pub expires_at: String,
    pub adapter: String,
    pub preset: String,
    pub capabilities: SourceCapabilities,
    #[serde(default)]
    pub approx_counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub date_coverage: DateCoverage,
    #[serde(default)]
    pub overlaps: Vec<String>,
    #[serde(default)]
    pub mixed_content_warnings: Vec<WireMixedContentWarning>,
    #[serde(default)]
    pub sensitive_warnings: Vec<String>,
    pub storage_location: String,
    pub processing_location: String,
    pub remote_processing_disclosed: bool,
    #[serde(default)]
    pub samples: Vec<SourcePreviewSample>,
    #[serde(default)]
    pub destinations: Vec<String>,
    /// How far the reading has got; absent from an owner that reads it all first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<PreviewReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mixed_content_check: Option<MixedContentCheck>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewReading {
    pub done: bool,
    #[serde(default)]
    pub stopped: bool,
    pub files_read: u64,
    pub files_total: u64,
    #[serde(default)]
    pub bytes_read: u64,
    #[serde(default)]
    pub bytes_total: u64,
}

/// What the owner could say about material that may not be coding work.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixedContentCheck {
    pub looked: bool,
    pub judged: u64,
    pub not_judged: u64,
    #[serde(default)]
    pub by_local_model: bool,
    /// Why no item could be judged, as a sentence to show as sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub could_not_check: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewCancelResponse {
    pub cancelled: bool,
    pub preview_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectGrants {
    #[serde(default)]
    pub partitions: Vec<String>,
    #[serde(default)]
    pub purposes: Vec<String>,
    #[serde(default)]
    pub allow_raw_storage: bool,
    #[serde(default)]
    pub allow_server_storage: bool,
    #[serde(default)]
    pub allow_cross_device_sync: bool,
    #[serde(default)]
    pub allow_remote_model: bool,
    #[serde(default)]
    pub allow_training: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectRequest {
    pub preview_id: String,
    pub operation_id: String,
    pub grants: SourceConnectGrants,
    pub keep_up_to_date: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_items: Option<Vec<String>>,
    pub retention: String,
    /// The person accepted that not everything had been checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_unchecked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireCoverageInterval {
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireCoverageGap {
    pub start: String,
    pub end: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSourceCounts {
    #[serde(default)]
    pub read: u64,
    #[serde(default)]
    pub filed: u64,
    #[serde(default)]
    pub searchable: u64,
    #[serde(default)]
    pub hypotheses_pending: u64,
    #[serde(default)]
    pub applied: u64,
    #[serde(default)]
    pub duplicate: u64,
    #[serde(default)]
    pub excluded: u64,
    #[serde(default)]
    pub held: u64,
    #[serde(default)]
    pub quarantined: u64,
    #[serde(default)]
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireActionableError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_ref: Option<String>,
}

fn default_on_null<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectionView {
    pub id: String,
    pub adapter: String,
    pub preset: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub account_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_ref: Option<String>,
    pub status: String,
    pub keep_up_to_date: bool,
    pub grant_revision: u64,
    pub policy_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<String>,
    #[serde(default)]
    pub covered_intervals: Vec<WireCoverageInterval>,
    #[serde(default)]
    pub gaps: Vec<WireCoverageGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<String>,
    pub processing_location: String,
    #[serde(default)]
    pub counts: WireSourceCounts,
    #[serde(default)]
    pub actionable_errors: Vec<WireActionableError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectResponse {
    pub connection: SourceConnectionView,
    pub initial_run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceListResponse {
    pub sources: Vec<SourceConnectionView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncBudget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_records: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSyncRequest {
    pub operation_id: String,
    pub expected_grant_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<SyncBudget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSyncResponse {
    pub run_id: String,
    pub status: String,
    pub counts: WireSourceCounts,
    pub receipt_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEventItem {
    pub seq: u64,
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_ref: Option<String>,
    /// What `explain` takes to say what became of this item, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain_id: Option<String>,
    pub disposition: String,
    /// What a person knows the item by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEventsResponse {
    pub run_id: String,
    pub next_cursor: u64,
    pub completed: bool,
    pub events: Vec<RunEventItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlRequest {
    pub operation_id: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain_allowed_history: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrowed_partitions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaErasureStatus {
    pub local_cleared: bool,
    pub derivatives_cleared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_backups: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlResponse {
    pub connection: SourceConnectionView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surviving_independent_records: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erasure_scheduled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_status: Option<ReplicaErasureStatus>,
}

// ---- §3 Beliefs, Two-Time History, Review & Discovery ----

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefDatesView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_proposed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_ever_accepted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    pub last_changed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_formed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconstructed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefCalibrationView {
    pub probability: f64,
    pub predicts: String,
    pub sample_coverage: u64,
    pub calibrated_at: String,
    pub model_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefStrengthView {
    pub level: String,
    pub independent_sources: u64,
    pub counterexamples: u64,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrmFieldRefView {
    pub record_id: String,
    pub object_type: String,
    pub field: String,
    pub revision: u64,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JustificationPremiseView {
    pub evidence_id: String,
    pub origin_family: String,
    pub source_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    pub speaker: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JustificationView {
    pub id: String,
    pub rule_id: String,
    pub status: String,
    pub premises: Vec<JustificationPremiseView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContradictionView {
    pub evidence_id: String,
    pub kind: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefUseView {
    pub use_id: String,
    pub target_kind: String,
    pub target_id: String,
    pub used_at: String,
    pub revision_used: u64,
    pub stale: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefAssessmentView {
    pub issue_key: String,
    pub assessment_id: String,
    pub claim_id: String,
    /// The belief revision `decide.expectedRevision` is compared with.
    #[serde(default)]
    pub revision: u64,
    pub holder: String,
    pub subject_id: String,
    pub predicate: String,
    /// The predicate in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicate_label: Option<String>,
    pub value: Value,
    pub display_value: String,
    pub scope: String,
    pub branch: String,
    pub epistemic_badge: String,
    pub dates: BeliefDatesView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<BeliefCalibrationView>,
    pub strength: BeliefStrengthView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crm_field_ref: Option<CrmFieldRefView>,
    #[serde(default)]
    pub justifications: Vec<JustificationView>,
    #[serde(default)]
    pub contradictions: Vec<ContradictionView>,
    #[serde(default)]
    pub uses: Vec<BeliefUseView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefActivityEntry {
    pub receipt_id: String,
    pub issue_key: String,
    pub holder: String,
    pub subject_id: String,
    pub predicate: String,
    pub category: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    pub recorded_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_ref: Option<String>,
    #[serde(default)]
    pub stale_draft_ids: Vec<String>,
    #[serde(default)]
    pub affected_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefsQueryMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_at: Option<String>,
    pub branch: String,
    pub policy_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefsResponse {
    pub beliefs: Vec<BeliefAssessmentView>,
    pub activity: Vec<BeliefActivityEntry>,
    pub query_meta: BeliefsQueryMeta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefHistoryResponse {
    pub issue_key: String,
    pub episodes: Vec<BeliefAssessmentView>,
    pub receipts: Vec<BeliefActivityEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefDecideRequest {
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_personalization: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverts_receipt_id: Option<String>,
}

/// What `decide` answers. An app that is not taken for the person's gets
/// `Waiting` for anything that would take something away: nothing happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum BeliefDecideResponse {
    Waiting {
        waiting: WaitingAnswer,
        reason: String,
        /// Plain words, shown as sent.
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assessment: Option<Box<BeliefAssessmentView>>,
        #[serde(default)]
        stale_draft_ids: Vec<String>,
    },
    Done {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assessment: Option<Box<BeliefAssessmentView>>,
        receipt: Box<BeliefActivityEntry>,
        #[serde(default)]
        stale_draft_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingAnswer {
    pub action: String,
    pub asked_at: String,
}

/// Something asked of a belief that only the person can agree to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
    /// The fields of `decide` that agreeing sends.
    pub answer: serde_json::Map<String, Value>,
    /// The name the asker gave itself; no proof of who it was.
    pub asked_by: String,
    pub asked_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewQueueItem {
    pub issue_key: String,
    pub prompt: String,
    pub evidence_summary: String,
    pub consequence_score: f64,
    pub affected_decisions_count: u64,
    pub why_now: String,
    /// `fact` or `habit`: what is being asked about.
    #[serde(default)]
    pub answer_kind: String,
    pub options: Vec<String>,
    pub current_assessment: BeliefAssessmentView,
    /// Set when the item is something waiting to be agreed to, not a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ReviewRequest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewsResponse {
    pub items: Vec<ReviewQueueItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryQueryRequest {
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_exploration: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryCitation {
    pub evidence_id: String,
    pub quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependentIssueOutcome {
    pub issue_key: String,
    pub predicate: String,
    pub outcome_without_scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryQueryResponse {
    pub answer: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_interval: Option<WireCoverageInterval>,
    #[serde(default)]
    pub missing_contexts: Vec<String>,
    #[serde(default)]
    pub citations: Vec<DiscoveryCitation>,
    #[serde(default)]
    pub counterexamples: Vec<String>,
    #[serde(default)]
    pub rival_explanations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_experiment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependent_issues: Option<Vec<DependentIssueOutcome>>,
}

// ---- §4 Memory Forks ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateForkRequest {
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_person_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_source_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_era: Option<WireCoverageInterval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_issue_keys: Option<Vec<String>>,
    pub mode: String,
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AmbiguousMatch {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkScopePreview {
    #[serde(default)]
    pub resolved_aliases: Vec<String>,
    #[serde(default)]
    pub linked_accounts: Vec<String>,
    #[serde(default)]
    pub coauthored_items: u64,
    #[serde(default)]
    pub indirect_dependents: u64,
    #[serde(default)]
    pub ambiguous_matches: Vec<AmbiguousMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateForkResponse {
    pub fork_id: String,
    pub base_graph_version: u64,
    pub policy_epoch: u64,
    pub strict_isolation_verified: bool,
    pub isolation_mode: String,
    #[serde(default)]
    pub untraceable_reasons: Vec<String>,
    pub scope_preview: ForkScopePreview,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkCompareResponse {
    pub fork_id: String,
    pub isolation_mode: String,
    #[serde(default)]
    pub lost_all_support: Vec<BeliefAssessmentView>,
    #[serde(default)]
    pub retained_independent_support: Vec<BeliefAssessmentView>,
    #[serde(default)]
    pub changed_scope_or_strength: Vec<BeliefAssessmentView>,
    #[serde(default)]
    pub newly_appeared: Vec<BeliefAssessmentView>,
    #[serde(default)]
    pub unresolved: Vec<BeliefAssessmentView>,
    pub stable_count: u64,
    pub disclaimer: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkReviewedEdit {
    pub issue_key: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkApplyRequest {
    pub operation_id: String,
    pub expected_parent_version: u64,
    pub reviewed_edits: Vec<ForkReviewedEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkApplyResponse {
    pub applied_count: u64,
    #[serde(default)]
    pub conflicts: Vec<String>,
    pub new_graph_version: u64,
    /// What a record says now, for each edit refused because it changed.
    #[serde(default)]
    pub current_values: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkDiscardResponse {
    pub discarded: bool,
    pub fork_id: String,
}

// ---- §5 Portable Memory Archive ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveExportRequest {
    pub operation_id: String,
    pub include_raw_payloads: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveManifest {
    pub format_version: String,
    pub exported_at: String,
    pub owner_id: String,
    pub include_raw_payloads: bool,
    pub encrypted: bool,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub offline_unreconstructable_refs: Vec<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveExportResponse {
    pub archive_base64: String,
    pub manifest: ArchiveManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivePreviewRequest {
    pub archive_base64: String,
    pub target_owner_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveCollision {
    pub id: String,
    pub resolution: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivePreviewResponse {
    pub staging_id: String,
    pub valid_integrity: bool,
    #[serde(default)]
    pub principal_remap: BTreeMap<String, String>,
    #[serde(default)]
    pub collisions: Vec<ArchiveCollision>,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub accounts: Vec<ArchiveAccount>,
    /// False while the owner cannot check who made the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_verified: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveAccount {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    /// The restorer's own account; another's answers apply only once claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_answers: Option<EarlierAnswers>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierAnswers {
    #[serde(default)]
    pub will_apply: Vec<AnswerCount>,
    #[serde(default)]
    pub history_only: u64,
    #[serde(default)]
    pub grants_ignored: u64,
}

/// How many earlier answers of one `decide` action there are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerCount {
    pub kind: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveRestoreRequest {
    pub operation_id: String,
    pub staging_id: String,
    pub confirm_principal_remap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveRestoreResponse {
    pub restored_revisions: u64,
    pub skipped_newer_local: u64,
    pub preserved_deletions: u64,
    pub grants_restored: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers_applied: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers_history_only: Option<u64>,
}

// ---- §6 Adapters, settings, Incognito and removal progress ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterInfo {
    pub id: String,
    pub label: String,
    /// `coding` or `general`.
    pub kind: String,
    /// `live` or `file_only`.
    pub transport: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptersResponse {
    pub local_processor_available: bool,
    pub adapters: Vec<AdapterInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAnalysis {
    pub id: String,
    pub label: String,
    pub waiting_since: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySettings {
    pub generative_models_disabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_analyses: Vec<PendingAnalysis>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncognitoClosedResponse {
    pub purged: bool,
    #[serde(default)]
    pub post_exit_catchup_queued: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErasureView {
    /// `running`, `done` or `failed`.
    pub state: String,
    #[serde(default)]
    pub attempts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivatives_cleared: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_backups: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceDetailResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erasure: Option<ErasureView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkPreviewResponse {
    pub isolation_mode: String,
    #[serde(default)]
    pub untraceable_reasons: Vec<String>,
    pub scope_preview: ForkScopePreview,
}

/// Single-use browser authorization. Never include the code in diagnostics.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePairingCode {
    pub code: String,
    pub expires_in_seconds: u64,
}

impl std::fmt::Debug for SourcePairingCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourcePairingCode")
            .field("expires_in_seconds", &self.expires_in_seconds)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SourcePairing {
    pub id: String,
    pub origin: String,
}

#[derive(Deserialize)]
struct SourcePairings {
    pairings: Vec<SourcePairing>,
}

/// Typed native HTTP client for `/api/memory/v1/*`.
#[derive(Clone)]
pub struct TheoremMemoryClient {
    http: reqwest::Client,
    config: TheoremChatConfig,
}

impl TheoremMemoryClient {
    pub fn new(config: TheoremChatConfig) -> Result<Self, MemoryClientError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(180))
            .build()?;
        Ok(Self { http, config })
    }

    fn auth_headers(&self, operation_id: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if !self.config.bearer_token().is_empty()
            && let Ok(hv) = HeaderValue::from_str(&format!("Bearer {}", self.config.bearer_token()))
        {
            headers.insert(AUTHORIZATION, hv);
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
        if let Some(op_id) = operation_id
            && let Ok(hv) = HeaderValue::from_str(op_id)
        {
            headers.insert("Idempotency-Key", hv);
        }
        headers
    }

    async fn decode_response<T: for<'de> Deserialize<'de>>(
        resp: reqwest::Response,
    ) -> Result<T, MemoryClientError> {
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if status.is_success() {
            return Ok(serde_json::from_slice(&bytes)?);
        }
        Err(map_error_status(status.as_u16(), &bytes))
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, MemoryClientError> {
        let resp = self
            .http
            .get(format!("{}{path}", self.config.base_url))
            .headers(self.auth_headers(None))
            .query(query)
            .send()
            .await?;
        Self::decode_response(resp).await
    }

    async fn post_json<B: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        operation_id: Option<&str>,
        body: &B,
    ) -> Result<T, MemoryClientError> {
        let resp = self
            .http
            .post(format!("{}{path}", self.config.base_url))
            .headers(self.auth_headers(operation_id))
            .header(CONTENT_TYPE, "application/json")
            .json(body)
            .send()
            .await?;
        Self::decode_response(resp).await
    }

    pub fn pairing_address(&self) -> &str {
        &self.config.base_url
    }

    fn pairing_request(
        &self,
        method: reqwest::Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, MemoryClientError> {
        // This explicit handoff may reach the configured local owner only.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(client
            .request(method, format!("{}{path}", self.config.base_url))
            .headers(self.auth_headers(None)))
    }

    pub async fn issue_source_pairing(
        &self,
        origin: &str,
    ) -> Result<SourcePairingCode, MemoryClientError> {
        const PATH: &str = "/api/memory/v1/sources/pairings";
        let response = self
            .pairing_request(reqwest::Method::POST, PATH)?
            .json(&serde_json::json!({ "origin": origin }))
            .send()
            .await?;
        Self::decode_response(response).await
    }

    pub async fn list_source_pairings(&self) -> Result<Vec<SourcePairing>, MemoryClientError> {
        const PATH: &str = "/api/memory/v1/sources/pairings";
        let response = self
            .pairing_request(reqwest::Method::GET, PATH)?
            .send()
            .await?;
        Ok(Self::decode_response::<SourcePairings>(response)
            .await?
            .pairings)
    }

    pub async fn revoke_source_pairing(&self, id: &str) -> Result<(), MemoryClientError> {
        if id.len() != 36
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        {
            return Err(MemoryClientError::Problem {
                status: 400,
                code: "invalid_pairing_id".into(),
                detail: "Invalid local Sources pairing identifier.".into(),
            });
        }
        let path = format!("/api/memory/v1/sources/pairings/{id}");
        let response = self
            .pairing_request(reqwest::Method::DELETE, &path)?
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            return Ok(());
        }
        Self::decode_response(response).await
    }

    pub async fn list_sources(
        &self,
        person_id: Option<&str>,
        project_id: Option<&str>,
        account_ref: Option<&str>,
    ) -> Result<SourceListResponse, MemoryClientError> {
        let mut query = Vec::new();
        push_opt_param(&mut query, "personId", person_id);
        push_opt_param(&mut query, "projectId", project_id);
        push_opt_param(&mut query, "accountRef", account_ref);
        self.get_json("/api/memory/v1/sources", &query).await
    }

    pub async fn observe_run_events(
        &self,
        run_id: &str,
        after: u64,
    ) -> Result<RunEventsResponse, MemoryClientError> {
        self.get_json(
            &format!("/api/memory/v1/runs/{}/events", segment(run_id)),
            &[("after", after.to_string())],
        )
        .await
    }

    pub async fn query_beliefs(
        &self,
        q: &BeliefsQuery,
    ) -> Result<BeliefsResponse, MemoryClientError> {
        let query = build_beliefs_query(q);
        self.get_json("/api/memory/v1/beliefs", &query).await
    }

    pub async fn list_reviews(
        &self,
        context_task: Option<&str>,
        project_id: Option<&str>,
        limit: Option<u32>,
        connection_id: Option<&str>,
    ) -> Result<ReviewsResponse, MemoryClientError> {
        let mut query = Vec::new();
        push_opt_param(&mut query, "contextTask", context_task);
        push_opt_param(&mut query, "connectionId", connection_id);
        push_opt_param(&mut query, "projectId", project_id);
        if let Some(lim) = limit {
            query.push(("limit", lim.to_string()));
        }
        self.get_json("/api/memory/v1/reviews", &query).await
    }

    pub async fn delete_fork(
        &self,
        fork_id: &str,
    ) -> Result<ForkDiscardResponse, MemoryClientError> {
        self.delete_json(&format!("/api/memory/v1/forks/{}", segment(fork_id)))
            .await
    }

    /// A fork the owner still holds, as it was when made.
    pub async fn fork(&self, fork_id: &str) -> Result<CreateForkResponse, MemoryClientError> {
        let path = format!("/api/memory/v1/forks/{}", segment(fork_id));
        self.get_json(&path, &[]).await
    }

    /// A preview as far as it has been read.
    pub async fn preview_status(
        &self,
        preview_id: &str,
    ) -> Result<SourcePreviewResponse, MemoryClientError> {
        let path = format!("/api/memory/v1/sources/preview/{}", segment(preview_id));
        self.get_json(&path, &[]).await
    }

    /// Stop the owner reading, and have it forget what was found.
    pub async fn cancel_preview(
        &self,
        preview_id: &str,
    ) -> Result<PreviewCancelResponse, MemoryClientError> {
        let path = format!("/api/memory/v1/sources/preview/{}", segment(preview_id));
        self.delete_json(&path).await
    }

    /// Destroy the owner's Incognito session for a thread. Repeating it is safe.
    pub async fn delete_incognito(
        &self,
        thread_id: &str,
    ) -> Result<IncognitoClosedResponse, MemoryClientError> {
        self.delete_json(&format!("/api/memory/v1/incognito/{}", segment(thread_id)))
            .await
    }

    pub async fn list_adapters(&self) -> Result<AdaptersResponse, MemoryClientError> {
        self.get_json("/api/memory/v1/sources/adapters", &[]).await
    }

    pub async fn settings(&self) -> Result<MemorySettings, MemoryClientError> {
        self.get_json("/api/memory/v1/settings", &[]).await
    }

    pub async fn save_settings(
        &self,
        generative_models_disabled: bool,
    ) -> Result<MemorySettings, MemoryClientError> {
        let resp = self
            .http
            .put(format!("{}/api/memory/v1/settings", self.config.base_url))
            .headers(self.auth_headers(None))
            .json(&serde_json::json!({ "generativeModelsDisabled": generative_models_disabled }))
            .send()
            .await?;
        Self::decode_response(resp).await
    }

    /// Upload one chat export into a project and return its upload id.
    pub async fn upload_export(
        &self,
        project_id: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, MemoryClientError> {
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let key = uuid::Uuid::new_v4().to_string();
        let resp = self
            .http
            .post(format!(
                "{}/api/chat/v1/projects/{}/uploads",
                self.config.base_url,
                segment(project_id)
            ))
            .headers(self.auth_headers(Some(&key)))
            .header(CONTENT_TYPE, "application/json")
            .header("x-file-name-b64", URL_SAFE_NO_PAD.encode(file_name))
            .header("x-file-size", bytes.len())
            .header("x-content-sha256", digest)
            .body(bytes)
            .send()
            .await?;
        let uploaded: Value = Self::decode_response(resp).await?;
        uploaded["record"]["uploadId"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| MemoryClientError::Problem {
                status: 200,
                code: "upload_failed".into(),
                detail: "The upload was not accepted.".into(),
            })
    }

    /// Send a journalled operation exactly as it was first recorded.
    pub async fn send_operation<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        operation_id: &str,
        body: &Value,
    ) -> Result<T, MemoryClientError> {
        self.post_json(path, Some(operation_id), body).await
    }

    async fn delete_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<T, MemoryClientError> {
        let resp = self
            .http
            .delete(format!("{}{path}", self.config.base_url))
            .headers(self.auth_headers(None))
            .send()
            .await?;
        Self::decode_response(resp).await
    }
}

/// The port `base_url` names.
pub fn port_of(base_url: &str) -> Option<u16> {
    reqwest::Url::parse(base_url).ok()?.port_or_known_default()
}

/// Whether `base_url` names this computer, so nothing sent to it leaves it.
pub fn is_this_computer(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The port `base_url` names on this computer; none when it is somewhere else.
pub fn port_on_this_computer(base_url: &str) -> Option<u16> {
    let url = reqwest::Url::parse(base_url).ok()?;
    url.port_or_known_default()
        .filter(|_| is_this_computer(base_url))
}

/// One URL path segment: an id may hold `/`, `?`, `#` or `|`.
pub fn segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~:@".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

macro_rules! memory_route_methods {
    (
        $(
            post_plain $plain_fn:ident ($plain_req:ty) -> $plain_res:ty => $plain_path:literal;
        )*
        $(
            post_idempotent $idem_fn:ident ($idem_req:ty) -> $idem_res:ty => $idem_path:literal;
        )*
        $(
            post_scoped $scoped_fn:ident ($scoped_id:ident, $scoped_req:ty) -> $scoped_res:ty => $scoped_fmt:literal;
        )*
        $(
            get_scoped $get_fn:ident ($get_id:ident) -> $get_res:ty => $get_fmt:literal;
        )*
    ) => {
        impl TheoremMemoryClient {
            $(
                pub async fn $plain_fn(&self, req: &$plain_req) -> Result<$plain_res, MemoryClientError> {
                    self.post_json($plain_path, None, req).await
                }
            )*
            $(
                pub async fn $idem_fn(&self, req: &$idem_req) -> Result<$idem_res, MemoryClientError> {
                    self.post_json($idem_path, Some(&req.operation_id), req).await
                }
            )*
            $(
                pub async fn $scoped_fn(
                    &self,
                    $scoped_id: &str,
                    req: &$scoped_req,
                ) -> Result<$scoped_res, MemoryClientError> {
                    let path = format!($scoped_fmt, segment($scoped_id));
                    self.post_json(&path, Some(&req.operation_id), req).await
                }
            )*
            $(
                pub async fn $get_fn(&self, $get_id: &str) -> Result<$get_res, MemoryClientError> {
                    let path = format!($get_fmt, segment($get_id));
                    self.get_json(&path, &[]).await
                }
            )*
        }
    };
}

memory_route_methods! {
    post_plain preview_source(SourcePreviewRequest) -> SourcePreviewResponse => "/api/memory/v1/sources/preview";
    post_plain discovery_query(DiscoveryQueryRequest) -> DiscoveryQueryResponse => "/api/memory/v1/discovery/query";
    post_plain preview_archive(ArchivePreviewRequest) -> ArchivePreviewResponse => "/api/memory/v1/archive/preview";
    post_plain preview_fork(Value) -> ForkPreviewResponse => "/api/memory/v1/forks/preview";

    post_idempotent connect_source(SourceConnectRequest) -> SourceConnectResponse => "/api/memory/v1/sources/connect";
    post_idempotent create_fork(CreateForkRequest) -> CreateForkResponse => "/api/memory/v1/forks";
    post_idempotent export_archive(ArchiveExportRequest) -> ArchiveExportResponse => "/api/memory/v1/archive/export";
    post_idempotent restore_archive(ArchiveRestoreRequest) -> ArchiveRestoreResponse => "/api/memory/v1/archive/restore";

    post_scoped sync_source(source_id, SourceSyncRequest) -> SourceSyncResponse => "/api/memory/v1/sources/{}/sync";
    post_scoped control_source(source_id, SourceControlRequest) -> SourceControlResponse => "/api/memory/v1/sources/{}/control";
    post_scoped decide_belief(issue_key, BeliefDecideRequest) -> BeliefDecideResponse => "/api/memory/v1/beliefs/{}/decide";
    post_scoped apply_fork(fork_id, ForkApplyRequest) -> ForkApplyResponse => "/api/memory/v1/forks/{}/apply";

    get_scoped source_detail(source_id) -> SourceDetailResponse => "/api/memory/v1/sources/connections/{}";
    get_scoped explain(target_id) -> BeliefAssessmentView => "/api/memory/v1/explain/{}";
    get_scoped belief_history(issue_key) -> BeliefHistoryResponse => "/api/memory/v1/beliefs/{}/history";
    get_scoped compare_fork(fork_id) -> ForkCompareResponse => "/api/memory/v1/forks/{}/compare";
}

fn push_opt_param(params: &mut Vec<(&'static str, String)>, key: &'static str, val: Option<&str>) {
    if let Some(v) = val {
        params.push((key, v.to_string()));
    }
}

fn build_beliefs_query(q: &BeliefsQuery) -> Vec<(&'static str, String)> {
    let mut query = Vec::new();
    let pairs = [
        ("holder", q.holder.as_deref()),
        ("subject", q.subject.as_deref()),
        ("predicate", q.predicate.as_deref()),
        ("scope", q.scope.as_deref()),
        ("validOn", q.valid_on.as_deref()),
        ("knownAt", q.known_at.as_deref()),
        ("branch", q.branch.as_deref()),
        ("purpose", q.purpose.as_deref()),
        ("status", q.status.as_deref()),
        ("recordId", q.record_id.as_deref()),
        ("field", q.field.as_deref()),
        ("activityFilter", q.activity_filter.as_deref()),
        ("groupBy", q.group_by.as_deref()),
    ];
    for (key, value) in pairs {
        push_opt_param(&mut query, key, value);
    }
    query
}

/// The owner's code for something only the person may do.
pub const NEEDS_PERSON: &str = "needs_person";

fn map_error_status(status: u16, bytes: &[u8]) -> MemoryClientError {
    if let Ok(problem) = serde_json::from_slice::<TheoremProblem>(bytes) {
        let detail = problem.detail.unwrap_or(problem.title);
        // Not a lost sign-in: it is something only the person may do.
        if status == 401 || (status == 403 && problem.code != NEEDS_PERSON) {
            return MemoryClientError::Unauthorized {
                status,
                code: problem.code,
                detail,
            };
        }
        if status == 409 && problem.code == "operation_id_conflict" {
            return MemoryClientError::OperationIdConflict { detail };
        }
        return MemoryClientError::Problem {
            status,
            code: problem.code,
            detail,
        };
    }
    let detail = String::from_utf8_lossy(bytes).into_owned();
    if status == 401 || status == 403 {
        return MemoryClientError::Unauthorized {
            status,
            code: "unauthorized".into(),
            detail,
        };
    }
    MemoryClientError::Problem {
        status,
        code: "http_error".into(),
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_is_this_computer_and_ids_stay_one_segment() {
        for here in [
            "http://127.0.0.1:4100",
            "http://localhost:1",
            "http://[::1]:9",
        ] {
            assert!(is_this_computer(here), "{here}");
        }
        for elsewhere in [
            "https://theorem.example",
            "http://192.168.1.4:4100",
            "nonsense",
        ] {
            assert!(!is_this_computer(elsewhere), "{elsewhere}");
        }
        assert_eq!(segment("t|o|a/b?c#d"), "t%7Co%7Ca%2Fb%3Fc%23d");
    }

    #[test]
    fn source_connect_response_accepts_omitted_or_null_account_ref() {
        let omitted = serde_json::json!({
            "connection": {
                "id": "conn-1",
                "adapter": "claude-code",
                "preset": "coding_history",
                "deviceRef": null,
                "status": "active",
                "keepUpToDate": true,
                "grantRevision": 1,
                "policyEpoch": 1,
                "lastSuccessAt": null,
                "coveredIntervals": [],
                "undatedItems": 0,
                "gaps": [],
                "nextCheckAt": null,
                "processingLocation": "local",
                "counts": {
                    "read": 0,
                    "filed": 0,
                    "searchable": 0,
                    "hypothesesPending": 0,
                    "applied": 0,
                    "duplicate": 0,
                    "excluded": 0,
                    "held": 0,
                    "quarantined": 0,
                    "failed": 0
                },
                "actionableErrors": [],
                "lastRunId": "run-1"
            },
            "initialRunId": "run-1"
        });
        let decoded: SourceConnectResponse =
            serde_json::from_value(omitted).expect("omitted accountRef decodes");
        assert_eq!(decoded.connection.account_ref, "");
        assert_eq!(decoded.initial_run_id, "run-1");

        let with_null = serde_json::json!({
            "sources": [{
                "id": "conn-2",
                "adapter": "claude-code",
                "preset": "coding_history",
                "accountRef": null,
                "status": "active",
                "keepUpToDate": true,
                "grantRevision": 1,
                "policyEpoch": 1,
                "processingLocation": "local"
            }]
        });
        let listed: SourceListResponse =
            serde_json::from_value(with_null).expect("null accountRef decodes");
        assert_eq!(listed.sources[0].account_ref, "");

        let named = serde_json::json!({
            "sources": [{
                "id": "conn-3",
                "adapter": "codex",
                "preset": "coding_history",
                "accountRef": "avery@example.invalid",
                "status": "active",
                "keepUpToDate": true,
                "grantRevision": 1,
                "policyEpoch": 1,
                "processingLocation": "local"
            }]
        });
        let listed_named: SourceListResponse =
            serde_json::from_value(named).expect("named accountRef decodes");
        assert_eq!(listed_named.sources[0].account_ref, "avery@example.invalid");
    }
}
