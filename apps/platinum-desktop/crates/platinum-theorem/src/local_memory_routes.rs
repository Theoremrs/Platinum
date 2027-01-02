//! Stateful `/api/memory/v1/*` handlers mounted by [`crate::local_server::LocalTheoremServer`]
//! so `owner_contract.rs` and headless GPUI UI tests exercise real HTTP wire behavior end-to-end.

use crate::local_server::{ServerInner, check_auth, problem};
use crate::memory::{
    AdapterInfo, AdaptersResponse, AnswerCount, ArchiveAccount, ArchiveCollision,
    ArchiveExportRequest, ArchiveExportResponse, ArchiveManifest, ArchivePreviewRequest,
    ArchivePreviewResponse, ArchiveRestoreRequest, ArchiveRestoreResponse, BeliefActivityEntry,
    BeliefAssessmentView, BeliefDatesView, BeliefDecideRequest, BeliefDecideResponse,
    BeliefHistoryResponse, BeliefStrengthView, BeliefsQuery, BeliefsQueryMeta, BeliefsResponse,
    CreateForkRequest, CreateForkResponse, DateCoverage, DependentIssueOutcome,
    DiscoveryQueryRequest, DiscoveryQueryResponse, EarlierAnswers, ErasureView, ForkApplyRequest,
    ForkApplyResponse, ForkCompareResponse, ForkDiscardResponse, ForkPreviewResponse,
    ForkScopePreview, IncognitoClosedResponse, JustificationPremiseView, JustificationView,
    MemorySettings, MixedContentCheck, PreviewCancelResponse, PreviewReading, ReplicaErasureStatus,
    ReviewQueueItem, ReviewsResponse, RunEventItem, RunEventsResponse, SourceCapabilities,
    SourceConnectRequest, SourceConnectResponse, SourceConnectionView, SourceControlRequest,
    SourceControlResponse, SourceDetailResponse, SourceListResponse, SourcePreviewRequest,
    SourcePreviewResponse, SourcePreviewSample, SourceSyncRequest, SourceSyncResponse,
    WaitingAnswer, WireCoverageInterval, WireMixedContentWarning, WireSourceCounts,
};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Stateful memory/discovery store inside `LocalTheoremServer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalMemoryState {
    /// Take this app for an agent: what would take something away waits.
    #[serde(default)]
    pub agent_client: bool,
    #[serde(default)]
    pub already_declined: bool,
    /// Refuse, as `needs_person`, everything only the person may do.
    #[serde(default)]
    pub needs_person: bool,
    /// The staged file of a restore preview has been dropped.
    #[serde(default)]
    pub staging_gone: bool,
    /// Every answer sent, as received.
    #[serde(default)]
    pub decisions: Vec<BeliefDecideRequest>,
    pub previews: BTreeMap<String, SourcePreviewResponse>,
    pub sources: BTreeMap<String, SourceConnectionView>,
    pub run_events: BTreeMap<String, Vec<RunEventItem>>,
    pub beliefs: BTreeMap<String, BeliefAssessmentView>,
    pub activity: Vec<BeliefActivityEntry>,
    pub reviews: Vec<ReviewQueueItem>,
    pub forks: BTreeMap<String, CreateForkResponse>,
    pub staged_archives: BTreeMap<String, ArchivePreviewResponse>,
    pub op_receipts: BTreeMap<String, (String, Value)>,
    pub graph_version: u64,
    pub policy_epoch: u64,
    pub settings: MemorySettings,
    /// Every memory request received, as `(METHOD path, body)`.
    pub requests: Vec<(String, Value)>,
    pub preview_bodies: BTreeMap<String, SourcePreviewRequest>,
    /// Threads whose Incognito session was destroyed.
    pub incognito_closed: Vec<String>,
    /// Answer this many mutations with 503 after doing them, as a lost response.
    pub lose_responses: u32,
    pub fail_incognito_delete: bool,
    pub fail_source_detail: bool,
    #[serde(default)]
    pub source_pairing_origin: Option<String>,
    /// Beliefs a comparison reports as changed.
    pub changed_in_fork: Vec<String>,
    /// Edits an apply refuses because the record was written since the fork.
    pub refused_on_apply: Vec<String>,
    /// How many polls a new preview needs before it has read everything.
    pub preview_reading_polls: u32,
    /// The reading stops short instead of finishing.
    pub preview_reading_stops: bool,
    /// Items the preview says it could not judge.
    pub preview_not_judged: u64,
    /// Answer this many previews as a server still opening its store.
    pub preview_not_ready: u32,
    /// Say what earlier answers a restore would apply.
    pub archive_answers: bool,
    preview_polls_left: BTreeMap<String, u32>,
    /// Threads holding a session nobody closed: a normal turn on one is refused.
    pub live_incognito: std::collections::BTreeSet<String>,
}

impl Default for LocalMemoryState {
    fn default() -> Self {
        Self {
            previews: BTreeMap::new(),
            sources: BTreeMap::new(),
            run_events: BTreeMap::new(),
            beliefs: BTreeMap::new(),
            activity: Vec::new(),
            reviews: Vec::new(),
            forks: BTreeMap::new(),
            staged_archives: BTreeMap::new(),
            op_receipts: BTreeMap::new(),
            graph_version: 2,
            policy_epoch: 1,
            settings: MemorySettings::default(),
            requests: Vec::new(),
            preview_bodies: BTreeMap::new(),
            incognito_closed: Vec::new(),
            lose_responses: 0,
            fail_incognito_delete: false,
            fail_source_detail: false,
            source_pairing_origin: None,
            changed_in_fork: Vec::new(),
            refused_on_apply: Vec::new(),
            preview_reading_polls: 0,
            preview_reading_stops: false,
            preview_not_judged: 0,
            preview_not_ready: 0,
            archive_answers: false,
            agent_client: false,
            already_declined: false,
            needs_person: false,
            staging_gone: false,
            decisions: Vec::new(),
            preview_polls_left: BTreeMap::new(),
            live_incognito: Default::default(),
        }
    }
}

impl LocalMemoryState {
    /// Sample records for wire-shape tests: one accepted belief, its activity and
    /// one tentative habit waiting for an answer. Nothing is present without this.
    pub fn seed_samples(&mut self) {
        let belief = default_seeded_belief();
        let mut habit = belief.clone();
        habit.issue_key = "avery:language_pref:cpp".into();
        habit.predicate = "language_pref".into();
        habit.display_value = "C++".into();
        habit.value = json!("C++");
        habit.epistemic_badge = "tentative".into();
        self.reviews.push(ReviewQueueItem {
            issue_key: habit.issue_key.clone(),
            prompt: "Do you prefer C++ for new projects?".into(),
            evidence_summary: "Weak evidence, 12 sessions in one codebase".into(),
            consequence_score: 0.82,
            affected_decisions_count: 3,
            why_now: "Needed before choosing a language".into(),
            answer_kind: "habit".into(),
            options: [
                "confirm",
                "had_to_use",
                "dislike",
                "it_depends",
                "edit",
                "skip",
            ]
            .map(String::from)
            .to_vec(),
            current_assessment: habit.clone(),
            request: None,
        });
        self.beliefs.insert(belief.issue_key.clone(), belief);
        self.beliefs.insert(habit.issue_key.clone(), habit);
        self.activity.push(default_seeded_activity());
    }
}

fn default_seeded_belief() -> BeliefAssessmentView {
    BeliefAssessmentView {
        issue_key: "avery:commitment:C:due".into(),
        assessment_id: "asmt-c2".into(),
        claim_id: "claim-c2".into(),
        revision: 2,
        holder: "theorem".into(),
        subject_id: "commitment:C".into(),
        predicate: "due".into(),
        predicate_label: None,
        value: json!("Friday, Dec 4"),
        display_value: "Friday, Dec 4".into(),
        scope: "project:workshop".into(),
        branch: "main".into(),
        epistemic_badge: "you_told_me".into(),
        dates: BeliefDatesView {
            occurred_at: Some("2026-11-27".into()),
            first_proposed_at: Some("2026-11-25T10:00:00Z".into()),
            accepted_at: Some("2026-11-27T12:00:00Z".into()),
            first_ever_accepted_at: Some("2026-11-26T09:00:00Z".into()),
            valid_from: Some("2026-11-23".into()),
            valid_to: None,
            last_changed_at: "2026-11-27T12:00:00Z".into(),
            reported_formed_at: None,
            reconstructed_at: None,
            used_at: Some("2026-11-26T15:00:00Z".into()),
        },
        calibration: None,
        strength: BeliefStrengthView {
            level: "strong".into(),
            independent_sources: 1,
            counterexamples: 0,
            summary: "1 independent source(s), 0 counterexample(s)".into(),
        },
        crm_field_ref: None,
        justifications: vec![JustificationView {
            id: "just-e2".into(),
            rule_id: "direct_statement_v1".into(),
            status: "active".into(),
            premises: vec![JustificationPremiseView {
                evidence_id: "E2".into(),
                origin_family: "orig-e2".into(),
                source_ref: "chat:2026-11-27".into(),
                quote: Some(
                    "I promised Noor the workshop materials list for Friday, Dec 4.".into(),
                ),
                speaker: "avery".into(),
                occurred_at: Some("2026-11-27".into()),
            }],
        }],
        contradictions: Vec::new(),
        uses: Vec::new(),
    }
}

fn default_seeded_activity() -> BeliefActivityEntry {
    BeliefActivityEntry {
        receipt_id: "rcpt-seed-1".into(),
        issue_key: "avery:commitment:C:due".into(),
        holder: "theorem".into(),
        subject_id: "commitment:C".into(),
        predicate: "due".into(),
        category: "corrected".into(),
        summary: "Avery corrected the deadline from Wednesday to Friday.".into(),
        prior_value: Some(json!("Wednesday, Dec 2")),
        next_value: Some(json!("Friday, Dec 4")),
        valid_from: Some("2026-11-23".into()),
        valid_to: None,
        recorded_at: "2026-11-27T12:00:00Z".into(),
        occurred_at: Some("2026-11-27".into()),
        record_ref: Some("commitment:C@2".into()),
        stale_draft_ids: vec!["draft-wednesday".into()],
        affected_count: 1,
    }
}

/// Mount all `/api/memory/v1/*` routes onto the local Theorem Axum router.
pub(crate) fn attach_memory_routes(
    router: Router<Arc<Mutex<ServerInner>>>,
    state: Arc<Mutex<ServerInner>>,
) -> Router<Arc<Mutex<ServerInner>>> {
    let memory = Router::new()
        .route("/api/memory/v1/sources/adapters", get(handle_adapters))
        .route(
            "/api/memory/v1/sources/connections/{id}",
            get(handle_source_detail),
        )
        .route(
            "/api/memory/v1/settings",
            get(handle_get_settings).put(handle_put_settings),
        )
        .route(
            "/api/memory/v1/incognito/{thread_id}",
            delete(handle_delete_incognito),
        )
        .route("/api/memory/v1/forks/preview", post(handle_preview_fork))
        .route(
            "/api/chat/v1/projects/{project_id}/uploads",
            post(handle_upload),
        )
        .route(
            "/api/memory/v1/sources/preview/{preview_id}",
            get(handle_preview_status).delete(handle_preview_cancel),
        )
        .route(
            "/api/memory/v1/sources/preview",
            post(handle_source_preview),
        )
        .route(
            "/api/memory/v1/sources/connect",
            post(handle_source_connect),
        )
        .route("/api/memory/v1/sources", get(handle_list_sources))
        .route(
            "/api/memory/v1/sources/pairings",
            get(handle_list_pairings).post(handle_issue_pairing),
        )
        .route(
            "/api/memory/v1/sources/pairings/{id}",
            delete(handle_revoke_pairing),
        )
        .route("/api/memory/v1/sources/{id}/sync", post(handle_source_sync))
        .route(
            "/api/memory/v1/runs/{run_id}/events",
            get(handle_run_events),
        )
        .route(
            "/api/memory/v1/sources/{id}/control",
            post(handle_source_control),
        )
        .route("/api/memory/v1/explain/{target_id}", get(handle_explain))
        .route("/api/memory/v1/beliefs", get(handle_query_beliefs))
        .route(
            "/api/memory/v1/beliefs/{issue_key}/history",
            get(handle_belief_history),
        )
        .route(
            "/api/memory/v1/beliefs/{issue_key}/decide",
            post(handle_belief_decide),
        )
        .route("/api/memory/v1/reviews", get(handle_list_reviews))
        .route(
            "/api/memory/v1/discovery/query",
            post(handle_discovery_query),
        )
        .route("/api/memory/v1/forks", post(handle_create_fork))
        .route(
            "/api/memory/v1/forks/{fork_id}/compare",
            get(handle_compare_fork),
        )
        .route(
            "/api/memory/v1/forks/{fork_id}/apply",
            post(handle_apply_fork),
        )
        .route(
            "/api/memory/v1/forks/{fork_id}",
            delete(handle_delete_fork).get(handle_get_fork),
        )
        .route("/api/memory/v1/archive/export", post(handle_archive_export))
        .route(
            "/api/memory/v1/archive/preview",
            post(handle_archive_preview),
        )
        .route(
            "/api/memory/v1/archive/restore",
            post(handle_archive_restore),
        )
        .layer(axum::middleware::from_fn_with_state(state, record_request));
    router.merge(memory)
}

/// Record each memory request, and lose a mutation's response when asked to.
async fn record_request(
    State(state): State<Arc<Mutex<ServerInner>>>,
    request: Request,
    next: Next,
) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 64 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let mutation = parts.method == axum::http::Method::POST;
    state
        .lock()
        .expect("server lock poisoned")
        .state
        .memory
        .requests
        .push((
            format!("{} {}", parts.method, parts.uri.path()),
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ));
    let response = next
        .run(Request::from_parts(parts, axum::body::Body::from(bytes)))
        .await;
    let mut guard = state.lock().expect("server lock poisoned");
    if mutation && guard.state.memory.lose_responses > 0 && response.status().is_success() {
        guard.state.memory.lose_responses -= 1;
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "The response was lost.",
        );
    }
    response
}

async fn handle_list_pairings(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let pairings: Vec<_> = guard
        .state
        .memory
        .source_pairing_origin
        .iter()
        .map(|origin| json!({ "id": "7bfe21fa-0441-461f-ba50-c9fdc325ab14", "origin": origin }))
        .collect();
    Json(json!({ "pairings": pairings })).into_response()
}

async fn handle_issue_pairing(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(json!({ "code": "fixture-pairing-code", "expiresInSeconds": 60 })).into_response()
}

async fn handle_revoke_pairing(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    guard.state.memory.source_pairing_origin = None;
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_upload(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let complete = ["x-file-name-b64", "x-file-size", "x-content-sha256"]
        .iter()
        .all(|name| headers.contains_key(*name));
    if !complete {
        return problem(
            StatusCode::BAD_REQUEST,
            "chat_upload_digest_required",
            "Upload headers are missing.",
        );
    }
    let record = json!({ "record": { "uploadId": "upload-1", "state": "ready" } });
    (StatusCode::CREATED, Json(record)).into_response()
}

async fn handle_adapters(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let adapter = |id: &str, label: &str, kind: &str| AdapterInfo {
        id: id.into(),
        label: label.into(),
        kind: kind.into(),
        transport: "live".into(),
        available: true,
        unavailable_reason: None,
    };
    Json(AdaptersResponse {
        local_processor_available: true,
        adapters: vec![
            adapter("claude-code", "Claude Code", "coding"),
            AdapterInfo {
                transport: "file_only".into(),
                ..adapter("chat-export", "Chat export", "general")
            },
        ],
    })
    .into_response()
}

async fn handle_source_detail(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if guard.state.memory.fail_source_detail {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let erasing = guard
        .state
        .memory
        .sources
        .get(&id)
        .is_some_and(|source| source.status == "erasing");
    Json(SourceDetailResponse {
        erasure: erasing.then(|| ErasureView {
            state: "done".into(),
            attempts: 1,
            error: None,
            derivatives_cleared: Some(true),
            pending_backups: None,
        }),
    })
    .into_response()
}

async fn handle_get_settings(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(guard.state.memory.settings.clone()).into_response()
}

async fn handle_put_settings(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(settings): Json<MemorySettings>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    guard.state.memory.settings.generative_models_disabled = settings.generative_models_disabled;
    Json(guard.state.memory.settings.clone()).into_response()
}

async fn handle_delete_incognito(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if guard.state.memory.fail_incognito_delete {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "incognito_unavailable",
            "The session could not be destroyed.",
        );
    }
    guard.state.memory.live_incognito.remove(&thread_id);
    guard.state.memory.incognito_closed.push(thread_id);
    Json(IncognitoClosedResponse {
        purged: true,
        post_exit_catchup_queued: 0,
    })
    .into_response()
}

async fn handle_preview_fork(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(ForkPreviewResponse {
        isolation_mode: "strict".into(),
        untraceable_reasons: Vec::new(),
        scope_preview: ForkScopePreview {
            indirect_dependents: 1,
            ..ForkScopePreview::default()
        },
    })
    .into_response()
}

fn request_digest(command: &str, payload: &impl Serialize) -> String {
    let raw = serde_json::to_vec(payload).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(command.as_bytes());
    hasher.update(b":");
    hasher.update(&raw);
    format!("{:x}", hasher.finalize())
}

fn check_idempotency(
    mem: &LocalMemoryState,
    principal: &str,
    command: &str,
    operation_id: &str,
    digest: &str,
) -> Result<Option<Value>, Response> {
    let key = format!("{principal}:{command}:{operation_id}");
    if let Some((prev_digest, cached)) = mem.op_receipts.get(&key) {
        if prev_digest == digest {
            return Ok(Some(cached.clone()));
        }
        return Err(problem(
            StatusCode::CONFLICT,
            "operation_id_conflict",
            "operationId reused with a different request payload.",
        ));
    }
    Ok(None)
}

fn record_idempotency(
    mem: &mut LocalMemoryState,
    principal: &str,
    command: &str,
    operation_id: &str,
    digest: String,
    resp: Value,
) {
    let key = format!("{principal}:{command}:{operation_id}");
    mem.op_receipts.insert(key, (digest, resp));
}

async fn handle_source_preview(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<SourcePreviewRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if guard.state.memory.preview_not_ready > 0 {
        guard.state.memory.preview_not_ready -= 1;
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "memory_store_unavailable",
            "the memory store is not ready",
        );
    }
    let preview_id = format!("prev-{}", uuid::Uuid::new_v4().simple());
    let hosted = req.processing_mode == "hosted_opt_in";
    if !hosted && req.allow_remote_model.unwrap_or(false) {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "local_only_remote_forbidden",
            "Remote model processing cannot be enabled on a local_only or paired_device path.",
        );
    }
    let processing_location = match req.processing_mode.as_str() {
        "hosted_opt_in" => "hosted",
        "paired_device" => "paired_device",
        _ => "local",
    };
    let warnings = if req.preset == "coding_history" {
        vec![WireMixedContentWarning {
            item_ref: "session/personal-note.md".into(),
            reason: "Looks personal, not coding work".into(),
            suggested_exclusion: true,
        }]
    } else {
        Vec::new()
    };
    let mut approx_counts = BTreeMap::new();
    approx_counts.insert("sessions".into(), 12);
    let preview = SourcePreviewResponse {
        preview_id: preview_id.clone(),
        expires_at: "2026-12-31T23:59:59Z".into(),
        adapter: req.adapter.clone(),
        preset: req.preset.clone(),
        capabilities: SourceCapabilities {
            live_sync: true,
            file_import_only: false,
            incremental_cursor: true,
        },
        approx_counts,
        date_coverage: DateCoverage {
            earliest: Some("2026-11-20".into()),
            latest: Some("2026-11-29".into()),
        },
        overlaps: Vec::new(),
        mixed_content_warnings: warnings,
        sensitive_warnings: Vec::new(),
        storage_location: "local_embedded".into(),
        processing_location: processing_location.into(),
        remote_processing_disclosed: hosted,
        samples: vec![SourcePreviewSample {
            native_id: "sess-1".into(),
            summary: "Workspace build session".into(),
            redacted: true,
        }],
        destinations: vec!["commonplace".into(), "user-model".into()],
        reading: Some(reading(guard.state.memory.preview_reading_polls)),
        mixed_content_check: Some(MixedContentCheck {
            looked: true,
            judged: 2,
            not_judged: guard.state.memory.preview_not_judged,
            by_local_model: false,
            could_not_check: None,
        }),
    };
    let polls = guard.state.memory.preview_reading_polls;
    guard
        .state
        .memory
        .preview_polls_left
        .insert(preview_id.clone(), polls);
    guard
        .state
        .memory
        .preview_bodies
        .insert(preview_id.clone(), req);
    guard
        .state
        .memory
        .previews
        .insert(preview_id, preview.clone());
    (StatusCode::OK, Json(preview)).into_response()
}

fn reading(polls_left: u32) -> PreviewReading {
    let done = polls_left == 0;
    PreviewReading {
        done,
        stopped: false,
        files_read: if done { 3 } else { 2 },
        files_total: 3,
        bytes_read: 0,
        bytes_total: 0,
    }
}

async fn handle_preview_status(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(preview_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let memory = &mut guard.state.memory;
    let left = memory
        .preview_polls_left
        .entry(preview_id.clone())
        .or_default();
    *left = left.saturating_sub(1);
    let left = *left;
    let Some(preview) = memory.previews.get_mut(&preview_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "preview_not_found",
            "No such preview.",
        );
    };
    let mut so_far = reading(left);
    if memory.preview_reading_stops {
        so_far = reading(1);
        so_far.stopped = true;
    }
    preview.reading = Some(so_far);
    Json(preview.clone()).into_response()
}

async fn handle_preview_cancel(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(preview_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    guard.state.memory.previews.remove(&preview_id);
    Json(PreviewCancelResponse {
        cancelled: true,
        preview_id,
    })
    .into_response()
}

async fn handle_source_connect(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<SourceConnectRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("sources.connect", &req);
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "sources.connect",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let Some(preview) = guard.state.memory.previews.get(&req.preview_id).cloned() else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "preview_not_found_or_expired",
            "Unknown or expired previewId; run preview before connecting.",
        );
    };
    let unread = guard
        .state
        .memory
        .preview_polls_left
        .get(&req.preview_id)
        .is_some_and(|left| *left > 0);
    if unread && req.accept_unchecked != Some(true) {
        return problem(
            StatusCode::CONFLICT,
            "preview_unfinished",
            "1 of 3 files has not been checked.",
        );
    }
    if preview.processing_location != "hosted"
        && (req.grants.allow_remote_model || req.grants.allow_server_storage)
    {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "local_only_remote_forbidden",
            "Remote model or server storage grants require an explicit hosted preview.",
        );
    }
    let (adapter, preset, processing_location) =
        (preview.adapter, preview.preset, preview.processing_location);
    let source_id = format!("src-{}", uuid::Uuid::new_v4().simple());
    let run_id = format!("mrun-{}", uuid::Uuid::new_v4().simple());
    let conn = SourceConnectionView {
        id: source_id.clone(),
        adapter,
        preset,
        account_ref: principal.clone(),
        device_ref: Some("local-mac".into()),
        status: "active".into(),
        keep_up_to_date: req.keep_up_to_date,
        grant_revision: 1,
        policy_epoch: guard.state.memory.policy_epoch,
        last_success_at: Some("2026-11-29T12:00:00Z".into()),
        covered_intervals: vec![WireCoverageInterval {
            start: "2026-11-20".into(),
            end: "2026-11-29".into(),
        }],
        gaps: Vec::new(),
        next_check_at: req.keep_up_to_date.then(|| "2026-11-29T13:00:00Z".into()),
        processing_location,
        counts: WireSourceCounts {
            read: 12,
            filed: 12,
            searchable: 12,
            hypotheses_pending: 1,
            applied: 1,
            ..WireSourceCounts::default()
        },
        actionable_errors: Vec::new(),
        last_run_id: Some(run_id.clone()),
    };
    guard.state.memory.sources.insert(source_id, conn.clone());
    let event = |seq: u64, stage: &str, item: String, disposition: &str| RunEventItem {
        seq,
        stage: stage.into(),
        explain_id: Some(item_explain_id(&item)),
        item_ref: Some(item),
        disposition: disposition.into(),
        title: None,
        detail: None,
        at: "2026-11-29T12:00:00Z".into(),
    };
    let mut events = vec![event(1, "filed", "sess-1".into(), "admitted")];
    for item in req.excluded_items.iter().flatten() {
        events.push(event(
            events.len() as u64 + 1,
            "read",
            item.clone(),
            "excluded",
        ));
    }
    guard.state.memory.run_events.insert(run_id.clone(), events);
    let response = SourceConnectResponse {
        connection: conn,
        initial_run_id: run_id,
    };
    let val = serde_json::to_value(&response).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "sources.connect",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::CREATED, Json(response)).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ListSourcesQuery {
    #[serde(default)]
    account_ref: Option<String>,
}

async fn handle_list_sources(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Query(q): Query<ListSourcesQuery>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let sources: Vec<SourceConnectionView> = guard
        .state
        .memory
        .sources
        .values()
        .filter(|s| {
            q.account_ref
                .as_deref()
                .is_none_or(|acc| s.account_ref == acc)
        })
        .cloned()
        .collect();
    Json(SourceListResponse { sources }).into_response()
}

async fn handle_source_sync(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SourceSyncRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("sources.sync", &(&id, &req));
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "sources.sync",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let Some(source) = guard.state.memory.sources.get_mut(&id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "source_not_found",
            "Source not found.",
        );
    };
    source.counts.read += 2;
    source.counts.filed += 2;
    source.counts.searchable += 2;
    let counts = source.counts.clone();
    let run_id = format!("mrun-{}", uuid::Uuid::new_v4().simple());
    guard.state.memory.run_events.insert(
        run_id.clone(),
        vec![RunEventItem {
            seq: 1,
            stage: "searchable".into(),
            item_ref: Some("delta-1".into()),
            explain_id: Some(item_explain_id("delta-1")),
            disposition: "admitted".into(),
            title: None,
            detail: Some("Delta sync completed".into()),
            at: "2026-11-29T12:05:00Z".into(),
        }],
    );
    let response = SourceSyncResponse {
        run_id,
        status: "completed".into(),
        counts,
        receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
    };
    let val = serde_json::to_value(&response).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "sources.sync",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::OK, Json(response)).into_response()
}

#[derive(Deserialize, Default)]
struct RunEventsQuery {
    #[serde(default)]
    after: u64,
}

async fn handle_run_events(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(run_id): Path<String>,
    Query(q): Query<RunEventsQuery>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let events: Vec<RunEventItem> = guard
        .state
        .memory
        .run_events
        .get(&run_id)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.seq > q.after)
        .collect();
    let next_cursor = events.last().map_or(q.after, |e| e.seq);
    Json(RunEventsResponse {
        run_id,
        next_cursor,
        completed: true,
        events,
    })
    .into_response()
}

async fn handle_source_control(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SourceControlRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("sources.control", &(&id, &req));
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "sources.control",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let Some(source) = guard.state.memory.sources.get_mut(&id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "source_not_found",
            "Source not found.",
        );
    };
    let response = apply_source_control(source, &req);
    let val = serde_json::to_value(&response).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "sources.control",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::OK, Json(response)).into_response()
}

fn apply_source_control(
    source: &mut SourceConnectionView,
    req: &SourceControlRequest,
) -> SourceControlResponse {
    let mut surviving = None;
    let mut erasure_scheduled = None;
    let mut replica_status = None;
    match req.command.as_str() {
        "pause" => source.status = "paused".into(),
        "resume" | "retry" => source.status = "active".into(),
        "narrow_scope" => source.grant_revision += 1,
        "disconnect" => {
            source.status = "disconnected".into();
            source.keep_up_to_date = false;
            if req.retain_allowed_history == Some(false) {
                surviving = Some(vec!["commitment:C@2".into()]);
            }
        }
        "stop_using" => {
            source.status = "stopped".into();
            source.keep_up_to_date = false;
            source.policy_epoch += 1;
        }
        "remove_imported_data" => {
            source.status = "erasing".into();
            source.keep_up_to_date = false;
            source.policy_epoch += 1;
            surviving = Some(vec!["commitment:C@2".into()]);
            erasure_scheduled = Some(true);
            replica_status = Some(ReplicaErasureStatus {
                local_cleared: true,
                derivatives_cleared: false,
                pending_backups: None,
            });
        }
        _ => {}
    }
    SourceControlResponse {
        connection: source.clone(),
        surviving_independent_records: surviving,
        erasure_scheduled,
        replica_status,
    }
}

fn item_explain_id(item: &str) -> String {
    let named = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(item);
    format!("item:{named}")
}

/// The real owner's answer for one item of a run: what happened, in words.
fn explain_item(memory: &LocalMemoryState, target: &str) -> Option<BeliefAssessmentView> {
    let event = memory
        .run_events
        .values()
        .flatten()
        .find(|event| event.explain_id.as_deref() == Some(target))?;
    let mut view = default_seeded_belief();
    view.predicate = "provenance".into();
    view.display_value = match event.disposition.as_str() {
        "excluded" => "Left out: you left it out".into(),
        _ => "Filed: it was read and filed".into(),
    };
    Some(view)
}

async fn handle_explain(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(target_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if let Some(view) = explain_item(&guard.state.memory, &target_id) {
        return Json(view).into_response();
    }
    let Some(belief) = guard.state.memory.beliefs.get(&target_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "belief_not_found",
            "Target not found.",
        );
    };
    Json(belief.clone()).into_response()
}

async fn handle_query_beliefs(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Query(q): Query<BeliefsQuery>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let beliefs: Vec<BeliefAssessmentView> = guard
        .state
        .memory
        .beliefs
        .values()
        .filter(|b| q.holder.as_deref().is_none_or(|h| b.holder == h))
        .filter(|b| q.subject.as_deref().is_none_or(|s| b.subject_id == s))
        .filter(|b| q.predicate.as_deref().is_none_or(|p| b.predicate == p))
        .cloned()
        .collect();
    Json(BeliefsResponse {
        beliefs,
        activity: guard.state.memory.activity.clone(),
        query_meta: BeliefsQueryMeta {
            valid_on: q.valid_on,
            known_at: q.known_at,
            branch: q.branch.unwrap_or_else(|| "main".into()),
            policy_epoch: guard.state.memory.policy_epoch,
        },
    })
    .into_response()
}

async fn handle_belief_history(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(issue_key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let episodes: Vec<BeliefAssessmentView> = guard
        .state
        .memory
        .beliefs
        .values()
        .filter(|b| b.issue_key == issue_key)
        .cloned()
        .collect();
    let receipts: Vec<BeliefActivityEntry> = guard
        .state
        .memory
        .activity
        .iter()
        .filter(|a| a.issue_key == issue_key)
        .cloned()
        .collect();
    Json(BeliefHistoryResponse {
        issue_key,
        episodes,
        receipts,
    })
    .into_response()
}

async fn handle_belief_decide(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(issue_key): Path<String>,
    headers: HeaderMap,
    Json(req): Json<BeliefDecideRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    guard.state.memory.decisions.push(req.clone());
    if guard.state.memory.already_declined {
        return problem(
            StatusCode::CONFLICT,
            "already_declined",
            "You declined this before.",
        );
    }
    let takes_away = matches!(
        req.action.as_str(),
        "forget"
            | "stop_using"
            | "always_wrong"
            | "dislike"
            | "it_depends"
            | "only_here"
            | "had_to_use"
            | "revert"
    );
    if guard.state.memory.agent_client && takes_away {
        let waiting = BeliefDecideResponse::Waiting {
            waiting: WaitingAnswer {
                action: req.action,
                asked_at: "2026-12-28T12:00:00Z".into(),
            },
            reason: "not_the_persons_client".into(),
            message: "Nothing has changed yet. It waits in Review for you.".into(),
            assessment: None,
            stale_draft_ids: Vec::new(),
        };
        return (StatusCode::ACCEPTED, Json(waiting)).into_response();
    }
    let digest = request_digest("beliefs.decide", &(&issue_key, &req));
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "beliefs.decide",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let stale = guard
        .state
        .memory
        .beliefs
        .get(&issue_key)
        .is_some_and(|belief| req.expected_revision != Some(belief.revision));
    if stale {
        return problem(
            StatusCode::CONFLICT,
            "revision_conflict",
            "The belief changed since it was read.",
        );
    }
    guard
        .state
        .memory
        .reviews
        .retain(|item| item.issue_key != issue_key);
    let updated = guard
        .state
        .memory
        .beliefs
        .get_mut(&issue_key)
        .map(|belief| {
            if let Some(val) = &req.new_value {
                belief.value = val.clone();
                belief.display_value = val.as_str().unwrap_or(&val.to_string()).to_string();
            }
            if req.action == "confirm" {
                belief.epistemic_badge = "you_confirmed".into();
            }
            belief.clone()
        });
    let receipt = BeliefActivityEntry {
        receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
        issue_key: issue_key.clone(),
        holder: "theorem".into(),
        subject_id: updated
            .as_ref()
            .map_or_else(|| issue_key.clone(), |b| b.subject_id.clone()),
        predicate: updated
            .as_ref()
            .map_or_else(|| "preference".into(), |b| b.predicate.clone()),
        category: "corrected".into(),
        summary: format!("Recorded decision `{}` for {issue_key}", req.action),
        prior_value: None,
        next_value: req.new_value.clone(),
        valid_from: req.effective_from.clone(),
        valid_to: None,
        recorded_at: "2026-11-29T12:10:00Z".into(),
        occurred_at: None,
        record_ref: None,
        stale_draft_ids: Vec::new(),
        affected_count: 1,
    };
    guard.state.memory.activity.push(receipt.clone());
    let response = BeliefDecideResponse::Done {
        assessment: updated.map(Box::new),
        receipt: Box::new(receipt),
        stale_draft_ids: Vec::new(),
    };
    let val = serde_json::to_value(&response).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "beliefs.decide",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::OK, Json(response)).into_response()
}

async fn handle_list_reviews(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(ReviewsResponse {
        items: guard.state.memory.reviews.clone(),
    })
    .into_response()
}

async fn handle_discovery_query(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<DiscoveryQueryRequest>,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    Json(DiscoveryQueryResponse {
        answer: format!("Audited permitted evidence for: {}", req.question.trim()),
        kind: "dependency_audit".into(),
        covered_interval: Some(WireCoverageInterval {
            start: "2026-11-20".into(),
            end: "2026-11-29".into(),
        }),
        missing_contexts: vec!["offline personal notes".into()],
        citations: Vec::new(),
        counterexamples: Vec::new(),
        rival_explanations: vec!["Required legacy project usage".into()],
        suggested_experiment: Some("Try a fork excluding one project".into()),
        dependent_issues: Some(vec![DependentIssueOutcome {
            issue_key: "avery:commitment:C:due".into(),
            predicate: "due".into(),
            outcome_without_scope: "unchanged".into(),
        }]),
    })
    .into_response()
}

async fn handle_create_fork(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<CreateForkRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("forks.create", &req);
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "forks.create",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let fork_id = format!("fork-{}", uuid::Uuid::new_v4().simple());
    let resp = CreateForkResponse {
        fork_id: fork_id.clone(),
        base_graph_version: guard.state.memory.graph_version,
        policy_epoch: guard.state.memory.policy_epoch,
        strict_isolation_verified: req.strict,
        isolation_mode: if req.strict { "strict" } else { "limited" }.into(),
        untraceable_reasons: Vec::new(),
        scope_preview: ForkScopePreview {
            resolved_aliases: req.exclude_person_ids.unwrap_or_default(),
            linked_accounts: Vec::new(),
            coauthored_items: 1,
            indirect_dependents: 1,
            ambiguous_matches: Vec::new(),
        },
        expires_at: "2026-12-31T23:59:59Z".into(),
    };
    guard.state.memory.forks.insert(fork_id, resp.clone());
    let val = serde_json::to_value(&resp).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "forks.create",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::CREATED, Json(resp)).into_response()
}

async fn handle_compare_fork(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(fork_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let Some(fork) = guard.state.memory.forks.get(&fork_id) else {
        return problem(
            StatusCode::NOT_FOUND,
            "fork_not_found",
            "Memory fork not found.",
        );
    };
    let (changed, beliefs): (Vec<BeliefAssessmentView>, Vec<BeliefAssessmentView>) = guard
        .state
        .memory
        .beliefs
        .values()
        .cloned()
        .partition(|belief| {
            guard
                .state
                .memory
                .changed_in_fork
                .contains(&belief.issue_key)
        });
    Json(ForkCompareResponse {
        fork_id,
        isolation_mode: fork.isolation_mode.clone(),
        lost_all_support: Vec::new(),
        retained_independent_support: beliefs,
        changed_scope_or_strength: changed,
        newly_appeared: Vec::new(),
        unresolved: Vec::new(),
        stable_count: 1,
        disclaimer: "Comparison shows support changes within permitted evidence, not counterfactual life history.".into(),
    })
    .into_response()
}

async fn handle_apply_fork(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(fork_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ForkApplyRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    if !guard.state.memory.forks.contains_key(&fork_id) {
        return problem(
            StatusCode::NOT_FOUND,
            "fork_not_found",
            "Memory fork not found.",
        );
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("forks.apply", &(&fork_id, &req));
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "forks.apply",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let refused: Vec<String> = req
        .reviewed_edits
        .iter()
        .map(|edit| edit.issue_key.clone())
        .filter(|issue| guard.state.memory.refused_on_apply.contains(issue))
        .collect();
    let applied_count = (req.reviewed_edits.len() - refused.len()) as u64;
    if applied_count > 0 {
        guard.state.memory.graph_version += 1;
    }
    let resp = ForkApplyResponse {
        applied_count,
        current_values: refused
            .iter()
            .map(|issue| (issue.clone(), json!("Monday")))
            .collect(),
        conflicts: refused,
        new_graph_version: guard.state.memory.graph_version,
    };
    let val = serde_json::to_value(&resp).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "forks.apply",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::OK, Json(resp)).into_response()
}

async fn handle_get_fork(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(fork_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    match guard.state.memory.forks.get(&fork_id) {
        Some(fork) => Json(fork.clone()).into_response(),
        None => problem(
            StatusCode::NOT_FOUND,
            "fork_not_found",
            "Memory fork not found.",
        ),
    }
}

async fn handle_delete_fork(
    State(state): State<Arc<Mutex<ServerInner>>>,
    Path(fork_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    guard.state.memory.forks.remove(&fork_id);
    Json(ForkDiscardResponse {
        discarded: true,
        fork_id,
    })
    .into_response()
}

async fn handle_archive_export(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<ArchiveExportRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("archive.export", &req);
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "archive.export",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let mut counts = BTreeMap::new();
    counts.insert("beliefs".into(), guard.state.memory.beliefs.len() as u64);
    counts.insert("sources".into(), guard.state.memory.sources.len() as u64);
    let resp = ArchiveExportResponse {
        archive_base64: "dGhlb3JlbS1hcmNoaXZlLXYx".into(),
        manifest: ArchiveManifest {
            format_version: "theorem.memory_archive.v1".into(),
            exported_at: "2026-11-29T12:15:00Z".into(),
            owner_id: principal.clone(),
            include_raw_payloads: req.include_raw_payloads,
            encrypted: req.passphrase.is_some(),
            counts,
            offline_unreconstructable_refs: Vec::new(),
            sha256: digest.clone(),
        },
    };
    let val = serde_json::to_value(&resp).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "archive.export",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::OK, Json(resp)).into_response()
}

async fn handle_archive_preview(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<ArchivePreviewRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let staging_id = format!("stg-{}", uuid::Uuid::new_v4().simple());
    let mut principal_remap = BTreeMap::new();
    principal_remap.insert(guard.principal_id.clone(), req.target_owner_id);
    let mut counts = BTreeMap::new();
    counts.insert("beliefs".into(), guard.state.memory.beliefs.len() as u64);
    let preview = ArchivePreviewResponse {
        staging_id: staging_id.clone(),
        valid_integrity: !req.archive_base64.trim().is_empty(),
        principal_remap,
        collisions: vec![ArchiveCollision {
            id: "kept".into(),
            resolution: "keep_newer_local".into(),
        }],
        accounts: vec![ArchiveAccount {
            id: guard.principal_id.clone(),
            label: "This account".into(),
            counts: counts.clone(),
            own: guard.state.memory.archive_answers.then_some(false),
            earlier_answers: guard.state.memory.archive_answers.then(|| EarlierAnswers {
                will_apply: vec![AnswerCount {
                    kind: "confirm".into(),
                    count: 2,
                }],
                history_only: 1,
                grants_ignored: 0,
            }),
        }],
        counts,
        origin_verified: guard.state.memory.archive_answers.then_some(false),
    };
    guard
        .state
        .memory
        .staged_archives
        .insert(staging_id, preview.clone());
    (StatusCode::OK, Json(preview)).into_response()
}

async fn handle_archive_restore(
    State(state): State<Arc<Mutex<ServerInner>>>,
    headers: HeaderMap,
    Json(req): Json<ArchiveRestoreRequest>,
) -> Response {
    let mut guard = state.lock().expect("server lock poisoned");
    if let Err(resp) = check_auth(&headers, &guard, false) {
        return resp;
    }
    let principal = guard.principal_id.clone();
    let digest = request_digest("archive.restore", &req);
    match check_idempotency(
        &guard.state.memory,
        &principal,
        "archive.restore",
        &req.operation_id,
        &digest,
    ) {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Err(resp) => return resp,
        Ok(None) => {}
    }

    let restored = guard
        .state
        .memory
        .staged_archives
        .remove(&req.staging_id)
        .and_then(|s| s.counts.get("beliefs").copied())
        .unwrap_or(0);
    let resp = ArchiveRestoreResponse {
        restored_revisions: restored,
        skipped_newer_local: 0,
        preserved_deletions: 0,
        grants_restored: 0,
        answers_applied: None,
        answers_history_only: None,
    };
    let val = serde_json::to_value(&resp).unwrap_or(Value::Null);
    record_idempotency(
        &mut guard.state.memory,
        &principal,
        "archive.restore",
        &req.operation_id,
        digest,
        val,
    );
    (StatusCode::OK, Json(resp)).into_response()
}
