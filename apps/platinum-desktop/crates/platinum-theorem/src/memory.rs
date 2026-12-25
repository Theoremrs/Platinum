//! Native HTTP client for Theorem Memory and Self-Discovery 1.0 (`/api/memory/v1/*`).
//!
//! Matches `docs/plans/theorem-memory-and-discovery-1.0/api-contract.md` verbatim.
//! All mutating calls send owner authentication, `operationId`, and `Idempotency-Key`,
//! and fail closed on 401/403 revocation or 409 `operation_id_conflict`.

use crate::chat_client::{TheoremChatConfig, TheoremProblem};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Errors produced by [`TheoremMemoryClient`].
#[derive(Debug, thiserror::Error)]
pub enum MemoryClientError {
    #[error("unauthorized or revoked credentials ({code}): {detail}")]
    Unauthorized { code: String, detail: String },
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectionView {
    pub id: String,
    pub adapter: String,
    pub preset: String,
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
    pub disposition: String,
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
    pub pending_backups: u64,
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
    pub holder: String,
    pub subject_id: String,
    pub predicate: String,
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeliefDecideResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment: Option<BeliefAssessmentView>,
    pub receipt: BeliefActivityEntry,
    #[serde(default)]
    pub stale_draft_ids: Vec<String>,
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
    pub options: Vec<String>,
    pub current_assessment: BeliefAssessmentView,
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
}

/// Typed native HTTP client for `/api/memory/v1/*`.
#[derive(Clone)]
pub struct TheoremMemoryClient {
    http: reqwest::Client,
    config: TheoremChatConfig,
}

impl TheoremMemoryClient {
    pub fn new(config: TheoremChatConfig) -> Result<Self, MemoryClientError> {
        let http = reqwest::Client::builder().build()?;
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

    pub async fn preview_source(
        &self,
        req: &SourcePreviewRequest,
    ) -> Result<SourcePreviewResponse, MemoryClientError> {
        self.post_json("/api/memory/v1/sources/preview", None, req)
            .await
    }

    pub async fn connect_source(
        &self,
        req: &SourceConnectRequest,
    ) -> Result<SourceConnectResponse, MemoryClientError> {
        self.post_json(
            "/api/memory/v1/sources/connect",
            Some(&req.operation_id),
            req,
        )
        .await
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

    pub async fn sync_source(
        &self,
        source_id: &str,
        req: &SourceSyncRequest,
    ) -> Result<SourceSyncResponse, MemoryClientError> {
        self.post_json(
            &format!("/api/memory/v1/sources/{source_id}/sync"),
            Some(&req.operation_id),
            req,
        )
        .await
    }

    pub async fn observe_run_events(
        &self,
        run_id: &str,
        after: u64,
    ) -> Result<RunEventsResponse, MemoryClientError> {
        self.get_json(
            &format!("/api/memory/v1/runs/{run_id}/events"),
            &[("after", after.to_string())],
        )
        .await
    }

    pub async fn control_source(
        &self,
        source_id: &str,
        req: &SourceControlRequest,
    ) -> Result<SourceControlResponse, MemoryClientError> {
        self.post_json(
            &format!("/api/memory/v1/sources/{source_id}/control"),
            Some(&req.operation_id),
            req,
        )
        .await
    }

    pub async fn explain(&self, target_id: &str) -> Result<BeliefAssessmentView, MemoryClientError> {
        self.get_json(&format!("/api/memory/v1/explain/{target_id}"), &[])
            .await
    }

    pub async fn query_beliefs(
        &self,
        q: &BeliefsQuery,
    ) -> Result<BeliefsResponse, MemoryClientError> {
        let query = build_beliefs_query(q);
        self.get_json("/api/memory/v1/beliefs", &query).await
    }

    pub async fn belief_history(
        &self,
        issue_key: &str,
    ) -> Result<BeliefHistoryResponse, MemoryClientError> {
        self.get_json(&format!("/api/memory/v1/beliefs/{issue_key}/history"), &[])
            .await
    }

    pub async fn decide_belief(
        &self,
        issue_key: &str,
        req: &BeliefDecideRequest,
    ) -> Result<BeliefDecideResponse, MemoryClientError> {
        self.post_json(
            &format!("/api/memory/v1/beliefs/{issue_key}/decide"),
            Some(&req.operation_id),
            req,
        )
        .await
    }

    pub async fn list_reviews(
        &self,
        context_task: Option<&str>,
        project_id: Option<&str>,
        limit: Option<u32>,
    ) -> Result<ReviewsResponse, MemoryClientError> {
        let mut query = Vec::new();
        push_opt_param(&mut query, "contextTask", context_task);
        push_opt_param(&mut query, "projectId", project_id);
        if let Some(lim) = limit {
            query.push(("limit", lim.to_string()));
        }
        self.get_json("/api/memory/v1/reviews", &query).await
    }

    pub async fn discovery_query(
        &self,
        req: &DiscoveryQueryRequest,
    ) -> Result<DiscoveryQueryResponse, MemoryClientError> {
        self.post_json("/api/memory/v1/discovery/query", None, req)
            .await
    }

    pub async fn create_fork(
        &self,
        req: &CreateForkRequest,
    ) -> Result<CreateForkResponse, MemoryClientError> {
        self.post_json("/api/memory/v1/forks", Some(&req.operation_id), req)
            .await
    }

    pub async fn compare_fork(
        &self,
        fork_id: &str,
    ) -> Result<ForkCompareResponse, MemoryClientError> {
        self.get_json(&format!("/api/memory/v1/forks/{fork_id}/compare"), &[])
            .await
    }

    pub async fn apply_fork(
        &self,
        fork_id: &str,
        req: &ForkApplyRequest,
    ) -> Result<ForkApplyResponse, MemoryClientError> {
        self.post_json(
            &format!("/api/memory/v1/forks/{fork_id}/apply"),
            Some(&req.operation_id),
            req,
        )
        .await
    }

    pub async fn delete_fork(
        &self,
        fork_id: &str,
    ) -> Result<ForkDiscardResponse, MemoryClientError> {
        let resp = self
            .http
            .delete(format!(
                "{}/api/memory/v1/forks/{fork_id}",
                self.config.base_url
            ))
            .headers(self.auth_headers(None))
            .send()
            .await?;
        Self::decode_response(resp).await
    }

    pub async fn export_archive(
        &self,
        req: &ArchiveExportRequest,
    ) -> Result<ArchiveExportResponse, MemoryClientError> {
        self.post_json(
            "/api/memory/v1/archive/export",
            Some(&req.operation_id),
            req,
        )
        .await
    }

    pub async fn preview_archive(
        &self,
        req: &ArchivePreviewRequest,
    ) -> Result<ArchivePreviewResponse, MemoryClientError> {
        self.post_json("/api/memory/v1/archive/preview", None, req)
            .await
    }

    pub async fn restore_archive(
        &self,
        req: &ArchiveRestoreRequest,
    ) -> Result<ArchiveRestoreResponse, MemoryClientError> {
        self.post_json(
            "/api/memory/v1/archive/restore",
            Some(&req.operation_id),
            req,
        )
        .await
    }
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

fn map_error_status(status: u16, bytes: &[u8]) -> MemoryClientError {
    if let Ok(problem) = serde_json::from_slice::<TheoremProblem>(bytes) {
        let detail = problem.detail.unwrap_or(problem.title);
        if status == 401 || status == 403 {
            return MemoryClientError::Unauthorized {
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
