//! Owner contract fidelity for `theorem-chat/1`.
//!
//! Every JSON shape below is transcribed from Theorem `origin/main`
//! `91b05add` (`rustyredcore_THG/crates/rustyred-thg-server/src`):
//!
//! - model catalog: `chat_model_catalog.rs` `public_model` and `project`;
//! - send turn: `theorem_chat_turns.rs` `TURN_OPTION_KEYS` and `split_turn_request`;
//! - run commands: `theorem_agent_stream.rs` `RunCommandRequest` (deny_unknown_fields),
//!   the `"permission-response" | "approval"` arm, and `run_command`'s error mapping;
//! - approval parts: the ACP permission request, `expired_part`, and the
//!   `CHAT.APPROVAL.DECIDED` payload;
//! - live text: the `text-delta` stream part.
//!
//! The evidence class is source-derived fixtures, not a live owner. The same
//! shapes are asserted against [`LocalTheoremServer`] so the fault-injection
//! server cannot drift from the owner it stands in for.

use platinum_core::connections::TurnAdmission;
use platinum_core::drafts::{ExecutionPermissionMode, ReasoningEffort};
use platinum_core::file_context::{
    AdmittedContextReceipt, FileContextMode, FileLineRange, FileRootDomain, RootId,
};
use platinum_core::ids::{AccountId, EnvironmentId, ModelId, ScopedThreadKey, ThreadId};
use platinum_core::stream::{MessagePart, RequestDeliveryState, RunPhase, StreamEventKind};
use platinum_theorem::chat_client::{
    DecisionChoice, DecisionReceipt, WireModelCatalog, WireProjectedEvent, WireStoredPart,
    approval_command_body, turn_request_body,
};
use serde_json::{Value, json};

/// Route keys and run options the owner admits on a send turn; anything else is a 422.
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

/// Fields (and aliases) `RunCommandRequest` declares; it refuses any other.
const OWNER_COMMAND_KEYS: &[&str] = &[
    "command",
    "reason",
    "approvalId",
    "toolCallId",
    "callId",
    "decision",
    "optionId",
    "requestRef",
    "receipt",
    "text",
];

fn stored(part: Value) -> WireStoredPart {
    WireStoredPart::from_live_part(&part).expect("owner part has type and partId")
}

fn pending_permission_with_options() -> Value {
    json!({
        "type": "tool_approval",
        "partId": "ap-opt",
        "approvalId": "ap-opt",
        "toolCallId": "call-1",
        "toolName": "deploy",
        "summary": "Choose an option for deploy",
        "options": [
            {"optionId": "allow-once", "kind": "allow_once", "name": "Allow once"},
            {"optionId": "reject-once", "kind": "reject_once", "name": "Reject"}
        ],
        "risk": "external_agent_declared",
        "status": "requires_action"
    })
}

fn decided_part(approved: bool, selected: Option<&str>) -> Value {
    json!({
        "type": "tool_approval",
        "partId": "ap-1",
        "approvalId": "ap-1",
        "toolCallId": "call-1",
        "toolName": "shell",
        "summary": "Allow shell to continue?",
        "risk": "provider_declared",
        "status": "complete",
        "approved": approved,
        "selectedOptionId": selected,
        "reason": null
    })
}

fn projected(seq: u64, source_event_type: &str, payload: Value) -> WireProjectedEvent {
    serde_json::from_value(json!({
        "schema": "theorem-chat/1",
        "runId": "run-1",
        "seq": seq,
        "kind": "message",
        "sourceEventType": source_event_type,
        "payload": payload,
        "stateHashAfter": null,
        "idempotencyKey": null
    }))
    .expect("owner ProjectedEvent shape")
}

#[test]
fn completed_approval_reads_back_as_resolved_not_pending() {
    for (approved, outcome) in [(true, "approved"), (false, "denied")] {
        let part = stored(decided_part(approved, None)).into_domain_part();
        let MessagePart::Approval { delivery, .. } = part else {
            panic!("expected approval, got {part:?}");
        };
        assert_eq!(
            delivery,
            RequestDeliveryState::Acknowledged {
                outcome: outcome.into(),
                receipt_seq: None
            }
        );
    }
}

#[test]
fn expired_approval_reads_back_as_expired_with_owner_reason() {
    let part = stored(json!({
        "type": "tool_approval",
        "partId": "ap-x",
        "approvalId": "ap-x",
        "toolCallId": "call-x",
        "toolName": "shell",
        "summary": "Allow shell to continue?",
        "risk": "provider_declared",
        "status": "incomplete",
        "approved": null,
        "reason": "No answer within 10 minutes; the request expired."
    }))
    .into_domain_part();
    let MessagePart::Approval { delivery, .. } = part else {
        panic!("expected approval");
    };
    assert_eq!(
        delivery,
        RequestDeliveryState::Expired {
            reason: "No answer within 10 minutes; the request expired.".into()
        }
    );
}

#[test]
fn approval_with_options_is_a_question_carrying_option_ids() {
    let part = stored(pending_permission_with_options()).into_domain_part();
    let MessagePart::Question {
        request_id,
        prompt,
        options,
        delivery,
        ..
    } = part
    else {
        panic!("expected question");
    };
    assert_eq!(request_id.as_str(), "ap-opt");
    assert_eq!(prompt, "Choose an option for deploy");
    let ids: Vec<_> = options.iter().map(|o| o.option_id.as_str()).collect();
    let names: Vec<_> = options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(ids, ["allow-once", "reject-once"]);
    assert_eq!(names, ["Allow once", "Reject"]);
    assert_eq!(delivery, RequestDeliveryState::Pending);
}

#[test]
fn answered_option_question_reads_back_with_the_selected_option_name() {
    let mut part = pending_permission_with_options();
    part["status"] = json!("complete");
    part["approved"] = json!(true);
    part["selectedOptionId"] = json!("allow-once");
    let MessagePart::Question {
        answered, delivery, ..
    } = stored(part).into_domain_part()
    else {
        panic!("expected question");
    };
    assert_eq!(answered.as_deref(), Some("Allow once"));
    assert!(
        matches!(delivery, RequestDeliveryState::Acknowledged { outcome, .. } if outcome == "Allow once")
    );
}

#[test]
fn live_text_uses_the_stream_delta_not_the_cumulative_part() {
    let chunk = projected(
        4,
        "CHAT.MESSAGE.PART",
        json!({
            "part": {"type": "text", "partId": "t-1", "text": "Hello wor", "status": "running"},
            "streamPart": {"type": "text-delta", "id": "t-1", "delta": "wor"}
        }),
    )
    .into_stream_chunk();
    assert_eq!(chunk.sequence, 4);
    assert_eq!(
        chunk.kind,
        StreamEventKind::AssistantDelta { text: "wor".into() }
    );
}

#[test]
fn sequenced_events_without_a_visible_element_still_occupy_their_sequence() {
    for (source, payload) in [
        (
            "CHAT.MESSAGE.PART",
            json!({"part": {"type": "text", "partId": "t-1", "text": "", "status": "running"},
                   "streamPart": {"type": "text-start", "id": "t-1"}}),
        ),
        ("CHAT.GRAPH.RECEIPTED", json!({"receipt": "r"})),
        ("CHAT.CLIENT_OPERATION.ANSWERED", json!({})),
        // A decision event without the decided part has nothing to replace.
        (
            "CHAT.APPROVAL.DECIDED",
            json!({"approvalId": "ap-1", "decision": "allow"}),
        ),
        // The owner persists the assistant message before it decides the terminal
        // event: an empty answer persists and then fails, so persistence is not completion.
        (
            "CHAT.MESSAGE.PERSISTED",
            json!({"messageId": "m-1", "role": "assistant", "textHash": "h"}),
        ),
    ] {
        let chunk = projected(7, source, payload).into_stream_chunk();
        assert_eq!(chunk.sequence, 7);
        assert_eq!(chunk.kind, StreamEventKind::Sequenced, "{source}");
    }
}

#[test]
fn run_lifecycle_events_project_to_the_run_phase_they_report() {
    for (source, payload, expected) in [
        (
            "RUN.CREATED",
            json!({}),
            StreamEventKind::PhaseChanged {
                phase: RunPhase::Accepted,
            },
        ),
        ("RUN.CLOSED", json!({}), StreamEventKind::Completed),
        (
            "RUN.FAILED",
            json!({"message": "provider timed out"}),
            StreamEventKind::Failed {
                message: "provider timed out".into(),
            },
        ),
        (
            "RUN.FAILED",
            json!({}),
            StreamEventKind::Failed {
                message: "run failed".into(),
            },
        ),
        (
            "RUN.CANCELLED",
            json!({"stop": "cooperative"}),
            StreamEventKind::Cancelled,
        ),
    ] {
        let chunk = projected(9, source, payload).into_stream_chunk();
        assert_eq!(
            (chunk.sequence, chunk.run_id.as_str()),
            (9, "run-1"),
            "{source}"
        );
        assert_eq!(chunk.kind, expected, "{source}");
    }
}

#[test]
fn live_decision_request_and_outcome_project_as_part_upserts() {
    let request = projected(
        5,
        "CHAT.MESSAGE.PART",
        json!({"part": pending_permission_with_options(),
               "streamPart": {"type": "tool-approval-request", "approvalId": "ap-opt"}}),
    )
    .into_stream_chunk();
    let StreamEventKind::PartUpserted { part_id, part } = request.kind else {
        panic!("expected part upsert");
    };
    assert_eq!(part_id.as_str(), "ap-opt");
    assert!(matches!(*part, MessagePart::Question { .. }));

    let decided = projected(
        6,
        "CHAT.APPROVAL.DECIDED",
        json!({"approvalId": "ap-1", "toolCallId": "call-1", "decision": "allow",
               "part": decided_part(true, None),
               "streamPart": {"type": "tool-approval-response", "approvalId": "ap-1", "approved": true}}),
    )
    .into_stream_chunk();
    let StreamEventKind::PartUpserted { part, .. } = decided.kind else {
        panic!("expected part upsert");
    };
    // The event that recorded the decision is its receipt, so a replay restores it.
    assert_eq!(
        part.effective_delivery(),
        Some(RequestDeliveryState::Acknowledged {
            outcome: "approved".into(),
            receipt_seq: Some(6),
        })
    );
}

#[test]
fn model_catalog_parses_the_owner_projection_with_default_or_error() {
    let with_default: WireModelCatalog = serde_json::from_value(json!({
        "models": [{
            "ref": "openrouter/thinkingmachines/inkling",
            "id": "thinkingmachines/inkling", "name": "thinkingmachines/inkling",
            "source": "openrouter", "context_length": 200000,
            "architecture": {"input_modalities": ["text"]},
            "supported_parameters": ["tools", "reasoning"],
            "top_provider": {"max_completion_tokens": 32000},
            "effort_levels": ["low", "high"]
        }],
        "defaultRef": "openrouter/thinkingmachines/inkling",
        "openrouter": {"status": "ready", "error": null}
    }))
    .expect("owner catalog");
    assert_eq!(
        with_default.model_ids(),
        vec![ModelId::new("openrouter/thinkingmachines/inkling")]
    );
    assert_eq!(
        with_default.default_ref.as_deref(),
        Some("openrouter/thinkingmachines/inkling")
    );

    let without: WireModelCatalog = serde_json::from_value(json!({
        "models": [],
        "defaultError": {"code": "chat_model_credential_missing", "message": "Add a provider key."},
        "openrouter": {"status": "unavailable"}
    }))
    .expect("owner catalog without default");
    assert!(without.model_ids().is_empty());
    assert_eq!(
        without.default_error.map(|e| e.code).as_deref(),
        Some("chat_model_credential_missing")
    );
}

fn receipt() -> AdmittedContextReceipt {
    AdmittedContextReceipt {
        attachment_id: "att-1".into(),
        environment_id: EnvironmentId::new("env-1"),
        root_id: RootId::new("root-repo"),
        domain: FileRootDomain::ProjectCheckout,
        relative_path: "src/main.rs".into(),
        mode: FileContextMode::SelectedRange,
        resolved_sha256: "abc123".into(),
        resolved_bytes_len: 42,
        resolved_revision: Some(9),
        line_range: Some(FileLineRange {
            start_line: 3,
            end_line: 7,
        }),
        resolved_newer_than_attached: false,
        excerpt_preview: "fn main".into(),
        admitted_text: "fn main() {}\n// the whole admitted range".into(),
    }
}

fn admission(thread: &ThreadId, branch: &str, revision: u64, model: &str) -> TurnAdmission {
    TurnAdmission {
        thread_key: ScopedThreadKey::new(EnvironmentId::new("env-c"), thread.clone()),
        idempotency_key: format!("k-{}", uuid::Uuid::new_v4()),
        branch_id: branch.into(),
        prompt_text: "Review this".into(),
        expected_revision: revision,
        account_id: AccountId::new("principal-c"),
        model_id: ModelId::new(model),
        effort: ReasoningEffort::High,
        permission_mode: ExecutionPermissionMode::FullAccess,
        context_receipts: vec![receipt()],
        upload_ids: Vec::new(),
    }
}

#[test]
fn turn_body_uses_only_owner_keys_and_typed_model_and_file_references() {
    let body = turn_request_body(&admission(
        &ThreadId::new("thr-1"),
        "br-1",
        4,
        "openrouter/thinkingmachines/inkling",
    ));
    let object = body.as_object().expect("object body");
    for key in object.keys() {
        assert!(
            OWNER_TURN_KEYS.contains(&key.as_str()),
            "owner refuses `{key}`"
        );
    }
    assert_eq!(
        body["model"],
        json!({"provider": "openrouter", "model": "thinkingmachines/inkling"})
    );
    assert!(object.get("clientSurface").is_none());
    assert_eq!(
        body["branchId"], "br-1",
        "the thread's own branch, which the owner requires"
    );
    assert_eq!(body["text"], "Review this");
    assert_eq!(
        body["effort"], "high",
        "the composer's effort reaches the owner"
    );
    let reference = &body["contextReferences"][0];
    assert_eq!(reference["location"]["resource"]["kind"], "file");
    assert_eq!(
        reference["location"]["resource"]["workspaceId"],
        "root-repo"
    );
    assert_eq!(reference["location"]["resource"]["path"], "src/main.rs");
    assert_eq!(
        reference["excerpt"], "fn main() {}\n// the whole admitted range",
        "the owner reads only the excerpt, so it must be the admitted text, not the preview"
    );
    assert_eq!(
        reference["location"]["range"],
        json!({"start": {"line": 2, "character": 0}, "end": {"line": 7, "character": 0}, "unit": "utf8"})
    );
}

#[test]
fn turn_body_omits_a_model_the_owner_cannot_resolve() {
    let body = turn_request_body(&admission(
        &ThreadId::new("thr-1"),
        "br-1",
        4,
        "unavailable",
    ));
    assert!(body.get("model").is_none());
}

#[test]
fn approval_command_body_uses_owner_fields_only() {
    let with_option = approval_command_body("ap-opt", &DecisionChoice::Option("allow-once".into()));
    let allow = approval_command_body("ap-1", &DecisionChoice::Allow);
    let reject = approval_command_body("ap-1", &DecisionChoice::Reject);
    for body in [&with_option, &allow, &reject] {
        for key in body.as_object().expect("object").keys() {
            assert!(
                OWNER_COMMAND_KEYS.contains(&key.as_str()),
                "owner refuses `{key}`"
            );
        }
        assert_eq!(body["command"], "approval");
    }
    assert_eq!(with_option["optionId"], "allow-once");
    assert_eq!(allow["decision"], "allow");
    assert_eq!(reject["decision"], "reject");
}

#[test]
fn decision_receipts_parse_recorded_event_and_already_decided() {
    let recorded = DecisionReceipt::from_owner_response(json!({
        "schema": "theorem-chat/1", "runId": "run-1", "seq": 12, "kind": "tool-call",
        "sourceEventType": "CHAT.APPROVAL.DECIDED",
        "payload": {"approvalId": "ap-1", "part": decided_part(false, None)},
        "stateHashAfter": null, "idempotencyKey": "k"
    }))
    .expect("recorded");
    let DecisionReceipt::Recorded {
        seq: 12,
        part: Some(part),
    } = recorded
    else {
        panic!("expected the recorded event at seq 12, got {recorded:?}");
    };
    assert!(matches!(*part, MessagePart::Approval { .. }));

    let repeated = DecisionReceipt::from_owner_response(json!({
        "approvalId": "ap-1", "status": "already_decided", "approved": true, "selectedOptionId": null
    }))
    .expect("already decided");
    assert_eq!(
        repeated,
        DecisionReceipt::AlreadyDecided {
            approved: true,
            selected_option_id: None
        }
    );
}

/// The fault-injection server must refuse and answer exactly as the owner does, or
/// tests that pass against it say nothing about the owner.
mod local_server_fidelity {
    use super::*;
    use platinum_core::ids::{IdempotencyKey, ProjectId, RunId};
    use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig, TheoremChatError};
    use platinum_theorem::local_server::{
        LOCAL_DEFAULT_MODEL_REF, LocalProviderMode, LocalTheoremServer,
    };

    const TOKEN: &str = "contract-token";

    struct Fixture {
        server: LocalTheoremServer,
        client: TheoremChatClient,
        http: reqwest::Client,
        csrf: String,
    }

    impl Fixture {
        async fn start(mode: LocalProviderMode) -> Self {
            let server = LocalTheoremServer::start("tenant-c", "principal-c", TOKEN, None, mode)
                .await
                .expect("server");
            let client = TheoremChatClient::new(TheoremChatConfig::new(
                EnvironmentId::new("env-c"),
                server.base_url(),
                TOKEN,
            ))
            .expect("client");
            let boot = client.bootstrap().await.expect("bootstrap");
            Self {
                server,
                client,
                http: reqwest::Client::new(),
                csrf: boot.csrf_token,
            }
        }

        async fn thread(&self) -> (ThreadId, String, u64) {
            let created = self
                .client
                .create_thread(
                    &ProjectId::new("proj-default"),
                    "Contract",
                    &IdempotencyKey::new(format!("k-{}", uuid::Uuid::new_v4())),
                )
                .await
                .expect("thread");
            (
                ThreadId::new(created.record.thread_id),
                created.record.selected_branch_id,
                created.record.revision,
            )
        }

        async fn post(&self, path: &str, revision: Option<u64>, body: Value) -> (u16, Value) {
            let mut request = self
                .http
                .post(format!("{}{path}", self.server.base_url()))
                .bearer_auth(TOKEN)
                .header("X-CSRF-Token", &self.csrf)
                .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
                .json(&body);
            if let Some(revision) = revision {
                request = request.header("If-Match", format!("\"{revision}\""));
            }
            let response = request.send().await.expect("http");
            let status = response.status().as_u16();
            (status, response.json().await.unwrap_or(Value::Null))
        }

        /// Post a run command under `key` (no `Idempotency-Key` header when `None`).
        async fn command(&self, run: &str, key: Option<&str>, body: Value) -> (u16, Value) {
            let mut request = self
                .http
                .post(format!(
                    "{}/v1/theorem/agent/stream/{run}/commands",
                    self.server.base_url()
                ))
                .bearer_auth(TOKEN)
                .header("X-CSRF-Token", &self.csrf)
                .json(&body);
            if let Some(key) = key {
                request = request.header("Idempotency-Key", key);
            }
            let response = request.send().await.expect("http");
            let status = response.status().as_u16();
            (status, response.json().await.unwrap_or(Value::Null))
        }
    }

    fn problem_code(error: TheoremChatError) -> (u16, String) {
        match error {
            TheoremChatError::Problem { status, code, .. } => (status, code),
            TheoremChatError::IdempotencyConflict { .. } => {
                (409, "chat_idempotency_conflict".into())
            }
            other => panic!("expected an owner problem, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn send_refuses_what_the_owner_refuses() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, branch, revision) = fx.thread().await;
        let path = format!("/api/chat/v1/threads/{thread}/messages");
        for (body, why) in [
            (
                json!({"branchId": branch, "text": "hi", "permissionMode": "supervised"}),
                "a key outside the route keys and TURN_OPTION_KEYS",
            ),
            (
                json!({"branchId": branch, "text": "hi", "model": LOCAL_DEFAULT_MODEL_REF}),
                "a model that is a string, not a ChatResolvedModel",
            ),
            (
                json!({"branchId": branch, "text": "hi", "clientSurface": {"accountId": "a"}}),
                "a clientSurface field outside {revision, capabilities}",
            ),
        ] {
            let (status, problem) = fx.post(&path, Some(revision), body).await;
            assert_eq!(status, 422, "{why}");
            assert_eq!(problem["code"], "invalid_chat_request", "{why}");
        }
        let (status, problem) = fx
            .post(
                &path,
                Some(revision),
                json!({"branchId": branch, "text": "hi", "contextReferences": [
                    {"location": {"resource": {"kind": "file", "workspaceId": "w", "path": "a.rs"}}}
                ]}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("context_resource_unsupported"))
        );
        let (status, problem) = fx.post(&path, Some(revision), json!({"text": "hi"})).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("invalid_chat_request"))
        );
        let (status, _) = fx
            .post(
                &path,
                Some(revision),
                json!({"branchId": "main", "text": "hi"}),
            )
            .await;
        assert_eq!(status, 404, "a branch the thread does not have");
        assert_eq!(
            fx.server.read_owner_state(Some(thread.as_str())).send_count,
            0
        );
    }

    #[tokio::test]
    async fn send_admits_the_turn_body_platinum_builds() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, branch, revision) = fx.thread().await;
        fx.client
            .send_turn(&admission(
                &thread,
                &branch,
                revision,
                LOCAL_DEFAULT_MODEL_REF,
            ))
            .await
            .expect("owner admits the turn");
        let owner = fx.server.read_owner_state(Some(thread.as_str()));
        assert_eq!(owner.send_count, 1);
        assert_eq!(
            owner.selected_model.as_deref(),
            Some(LOCAL_DEFAULT_MODEL_REF)
        );
        assert_eq!(owner.admitted_context_references.len(), 1);
        assert_eq!(
            owner.admitted_context_references[0]["excerpt"],
            "fn main() {}\n// the whole admitted range"
        );
    }

    #[tokio::test]
    async fn the_connect_snapshot_carries_threads_branches_and_a_failed_catalog_as_a_notice() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, branch, _) = fx.thread().await;
        let env = EnvironmentId::new("env-c");

        let snapshot = fx
            .client
            .environment_snapshot(&env)
            .await
            .expect("snapshot");
        assert_eq!(snapshot.bootstrap.principal_id, "principal-c");
        let record = snapshot
            .threads
            .iter()
            .find(|record| record.key.thread_id == thread)
            .expect("the created thread");
        assert_eq!(record.selected_branch_id.as_deref(), Some(branch.as_str()));
        assert_eq!(
            snapshot.catalog.expect("catalog").model_ids(),
            vec![ModelId::new(LOCAL_DEFAULT_MODEL_REF)]
        );

        fx.server
            .update_faults(|faults| faults.models_unavailable = true);
        let degraded = fx
            .client
            .environment_snapshot(&env)
            .await
            .expect("still connects");
        assert!(
            degraded.catalog.is_err(),
            "the directory outage is reported, not hidden"
        );
        assert!(!degraded.threads.is_empty());
    }

    #[tokio::test]
    async fn models_route_serves_the_owner_catalog_and_its_default_error() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let catalog = fx.client.list_models().await.expect("catalog");
        assert_eq!(
            catalog.model_ids(),
            vec![ModelId::new(LOCAL_DEFAULT_MODEL_REF)]
        );
        assert_eq!(
            catalog.default_ref.as_deref(),
            Some(LOCAL_DEFAULT_MODEL_REF)
        );

        fx.server.set_model_catalog(Vec::new(), None);
        let empty = fx.client.list_models().await.expect("catalog");
        assert!(empty.models.is_empty());
        assert_eq!(
            empty.default_error.map(|notice| notice.code).as_deref(),
            Some("chat_model_unconfigured")
        );
    }

    #[tokio::test]
    async fn commands_follow_the_owner_run_command_contract() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, _, _) = fx.thread().await;
        fx.server.seed_pending_decision(
            thread.as_str(),
            "run-c",
            "ap-opt",
            "deploy",
            &[
                ("allow-once", "Allow once", "allow_once"),
                ("reject-once", "Reject", "reject_once"),
            ],
        );
        let path = "/v1/theorem/agent/stream/run-c/commands";

        let (status, problem) = fx
            .post(
                path,
                None,
                json!({"command": "question", "approvalId": "ap-opt"}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("chat_command_unknown"))
        );
        let (status, problem) = fx
            .post(
                path,
                None,
                json!({"command": "approval", "approvalId": "ap-opt", "answer": "x"}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (400, Some("invalid_chat_command"))
        );
        let (status, problem) = fx
            .post(
                path,
                None,
                json!({"command": "approval", "approvalId": "ap-opt", "decision": "allow"}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("approval_option_id_required"))
        );
        let (status, problem) = fx
            .post(
                path,
                None,
                json!({"command": "approval", "approvalId": "ap-opt", "optionId": "nope"}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("approval_option_id_not_offered"))
        );
        let (status, _) = fx
            .post(
                path,
                None,
                json!({"command": "approval", "approvalId": "missing", "decision": "allow"}),
            )
            .await;
        assert_eq!(status, 404);

        let run = RunId::new("run-c");
        let choice = DecisionChoice::Option("allow-once".into());
        let recorded = fx
            .client
            .decide_approval(&run, "ap-opt", &choice, &IdempotencyKey::new("k-1"))
            .await
            .expect("decision recorded");
        let DecisionReceipt::Recorded {
            part: Some(part), ..
        } = recorded
        else {
            panic!("expected the owner's completed part, got {recorded:?}");
        };
        let MessagePart::Approval { delivery, .. } = *part else {
            panic!("expected an approval part");
        };
        assert!(matches!(
            delivery,
            RequestDeliveryState::Acknowledged { .. }
        ));

        // A retry under a new key is the same decision: the owner reports it, not a conflict.
        let repeated = fx
            .client
            .decide_approval(&run, "ap-opt", &choice, &IdempotencyKey::new("k-2"))
            .await
            .expect("repeat");
        assert_eq!(
            repeated,
            DecisionReceipt::AlreadyDecided {
                approved: true,
                selected_option_id: Some("allow-once".into())
            }
        );
        let changed = fx
            .client
            .decide_approval(
                &run,
                "ap-opt",
                &DecisionChoice::Option("reject-once".into()),
                &IdempotencyKey::new("k-3"),
            )
            .await
            .expect_err("a different decision conflicts");
        assert_eq!(
            problem_code(changed),
            (409, "approval_already_decided".into())
        );

        // Readback is the owner's fold: still a question, answered by the option's name.
        // In-flight parts persist only when the run closes.
        fx.server.advance_held_run("run-c", &[], true);
        let view = fx.client.get_thread(&thread).await.expect("thread");
        let parts: Vec<MessagePart> = view
            .messages
            .into_iter()
            .flat_map(|message| message.into_domain().parts)
            .collect();
        assert!(parts.iter().any(|part| matches!(
            part,
            MessagePart::Question { answered: Some(name), .. } if name == "Allow once"
        )));
    }

    /// Seed one run holding a plain approval per id, then answer each through the
    /// command route; ids that are not answered stay pending.
    async fn plain_requests(fx: &Fixture, run: &str, ids: &[&str]) {
        let (thread, _, _) = fx.thread().await;
        fx.server
            .seed_pending_approval(thread.as_str(), run, ids[0], "shell");
        for id in &ids[1..] {
            fx.server.emit_pending_decision(run, id, "shell", &[]);
        }
    }

    fn admitted(fx: &Fixture, request: &str) -> Option<(String, String)> {
        fx.server
            .read_owner_state(None)
            .admitted_approvals
            .into_iter()
            .find(|record| record.request_id == request)
            .map(|record| (record.kind, record.value))
    }

    #[tokio::test]
    async fn a_plain_approval_takes_the_owners_allow_and_deny_words() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let words = [
            ("allow", true),
            ("approved", true),
            (" approve ", true),
            ("reject", false),
            ("rejected", false),
            ("deny", false),
        ];
        let ids: Vec<String> = (0..words.len()).map(|i| format!("ap-w{i}")).collect();
        let mut all: Vec<&str> = ids.iter().map(String::as_str).collect();
        all.push("ap-unanswered");
        plain_requests(&fx, "run-w", &all).await;
        let path = "/v1/theorem/agent/stream/run-w/commands";

        for bad in [json!("maybe"), json!(""), Value::Null] {
            let (status, problem) = fx
                .post(
                    path,
                    None,
                    json!({"command": "approval", "approvalId": "ap-unanswered", "decision": bad}),
                )
                .await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (422, Some("approval_decision_invalid")),
                "{bad}"
            );
        }
        assert_eq!(admitted(&fx, "ap-unanswered"), None);

        for ((word, approved), id) in words.iter().zip(&ids) {
            let (status, event) = fx
                .post(
                    path,
                    None,
                    json!({"command": "approval", "approvalId": id, "decision": word}),
                )
                .await;
            assert_eq!(status, 200, "{word}");
            let recorded = if *approved { "allow" } else { "reject" };
            let payload = &event["payload"];
            assert_eq!(event["sourceEventType"], "CHAT.APPROVAL.DECIDED");
            assert_eq!(
                (
                    &payload["approvalId"],
                    &payload["toolCallId"],
                    &payload["decision"]
                ),
                (&json!(id), &json!(format!("call-{id}")), &json!(recorded)),
                "{word}"
            );
            assert_eq!(
                payload["part"],
                json!({
                    "type": "tool_approval",
                    "partId": id,
                    "approvalId": id,
                    "toolCallId": format!("call-{id}"),
                    "toolName": "shell",
                    "summary": "Allow shell to continue?",
                    "risk": "provider_declared",
                    "status": "complete",
                    "approved": approved,
                    "selectedOptionId": null,
                    "reason": null,
                }),
                "{word}"
            );
            assert_eq!(
                payload["streamPart"],
                json!({
                    "type": "tool-approval-response",
                    "approvalId": id,
                    "approved": approved,
                    "selectedOptionId": null,
                    "reason": null,
                }),
                "{word}"
            );
            assert_eq!(
                admitted(&fx, id),
                Some(("decision".into(), recorded.into())),
                "{word}"
            );
        }
    }

    #[tokio::test]
    async fn an_offered_option_is_trimmed_and_its_kind_decides_the_answer() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, _, _) = fx.thread().await;
        let options = [
            ("allow-once", "Allow once", "allow_once"),
            ("allow-always", "Always allow", "allow_always"),
            ("reject-always", "Never", "reject_always"),
            ("ask", "Ask later", "ask_later"),
        ];
        fx.server
            .seed_pending_decision(thread.as_str(), "run-o", "ap-o0", "deploy", &options);
        for id in ["ap-o1", "ap-o2", "ap-o3"] {
            fx.server
                .emit_pending_decision("run-o", id, "deploy", &options);
        }
        let path = "/v1/theorem/agent/stream/run-o/commands";

        let (status, problem) = fx
            .post(
                path,
                None,
                json!({"command": "approval", "approvalId": "ap-o0", "optionId": "   "}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("approval_option_id_required"))
        );

        for (id, option, approved) in [
            ("ap-o0", " allow-always ", true),
            ("ap-o1", "allow-once", true),
            ("ap-o2", "reject-always", false),
            ("ap-o3", "ask", false),
        ] {
            let (status, event) = fx
                .post(
                    path,
                    None,
                    json!({"command": "approval", "approvalId": id, "optionId": option, "decision": "allow"}),
                )
                .await;
            assert_eq!(status, 200, "{option}");
            let chosen = option.trim();
            let payload = &event["payload"];
            assert_eq!(
                payload["decision"],
                if approved { "allow" } else { "reject" },
                "{option}"
            );
            for part in [&payload["part"], &payload["streamPart"]] {
                assert_eq!(
                    (&part["approved"], &part["selectedOptionId"]),
                    (&json!(approved), &json!(chosen)),
                    "{option}"
                );
            }
            assert_eq!(
                admitted(&fx, id),
                Some(("option".into(), chosen.into())),
                "{option}"
            );
        }
    }

    #[tokio::test]
    async fn a_request_known_only_by_its_part_id_is_decided_under_that_id() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, _, _) = fx.thread().await;
        fx.server.seed_active_run(thread.as_str(), "run-p");
        fx.server.append_sequenced_event(
            "run-p",
            "CHAT.MESSAGE.PART",
            json!({"part": {"type": "tool_approval", "partId": "perm-1", "status": "requires_action"}}),
        );
        let (status, event) = fx
            .post(
                "/v1/theorem/agent/stream/run-p/commands",
                None,
                json!({"command": "approval", "approvalId": "perm-1", "decision": "allow"}),
            )
            .await;
        assert_eq!(status, 200);
        let payload = &event["payload"];
        assert_eq!(
            (
                &payload["approvalId"],
                &payload["toolCallId"],
                &payload["part"]["partId"]
            ),
            (&json!("perm-1"), &json!(""), &json!("perm-1"))
        );
        assert_eq!(payload["part"]["summary"], "Allow  to continue?");
        assert_eq!(
            admitted(&fx, "perm-1"),
            Some(("decision".into(), "allow".into()))
        );

        // A completed request that records no approval reads as denied.
        fx.server.append_sequenced_event(
            "run-p",
            "CHAT.MESSAGE.PART",
            json!({"part": {"type": "tool_approval", "partId": "done-1", "status": "complete"}}),
        );
        let answer = |decision: &str| json!({"command": "approval", "approvalId": "done-1", "decision": decision});
        let path = "/v1/theorem/agent/stream/run-p/commands";
        let (status, repeated) = fx.post(path, None, answer("reject")).await;
        assert_eq!(
            (status, &repeated["status"], &repeated["approved"]),
            (200, &json!("already_decided"), &json!(false))
        );
        let (status, problem) = fx.post(path, None, answer("allow")).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (409, Some("approval_already_decided"))
        );
    }

    fn decision(id: &str, word: &str) -> Value {
        json!({"command": "approval", "approvalId": id, "decision": word})
    }

    fn code(answer: &(u16, Value)) -> (u16, Option<&str>) {
        (answer.0, answer.1["code"].as_str())
    }

    #[tokio::test]
    async fn a_command_key_replays_its_answer_and_refuses_a_different_command() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        plain_requests(&fx, "run-k", &["ap-k"]).await;

        for key in [None, Some("   ")] {
            let refused = fx.command("run-k", key, decision("ap-k", "allow")).await;
            assert_eq!(
                code(&refused),
                (400, Some("idempotency_key_required")),
                "{key:?}"
            );
        }
        assert_eq!(admitted(&fx, "ap-k"), None);

        let (status, first) = fx
            .command("run-k", Some("key-1"), decision("ap-k", "allow"))
            .await;
        assert_eq!(status, 200);
        assert_eq!(first["sourceEventType"], "CHAT.APPROVAL.DECIDED");
        let replayed = fx
            .command("run-k", Some("key-1"), decision("ap-k", "allow"))
            .await;
        assert_eq!(
            replayed,
            (200, first),
            "the same command replays its answer"
        );

        let changed = fx
            .command("run-k", Some("key-1"), decision("ap-k", "reject"))
            .await;
        assert_eq!(code(&changed), (409, Some("chat_idempotency_conflict")));
        // The run is part of the command, so the same body on another run conflicts too.
        let elsewhere = fx
            .command("run-elsewhere", Some("key-1"), decision("ap-k", "allow"))
            .await;
        assert_eq!(code(&elsewhere), (409, Some("chat_idempotency_conflict")));
        assert_eq!(
            fx.server.read_owner_state(None).admitted_approvals.len(),
            1,
            "replays and conflicts record nothing"
        );
    }

    #[tokio::test]
    async fn a_command_is_refused_by_run_kind_and_request_before_it_is_decided() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        plain_requests(&fx, "run-n", &["ap-t", "ap-t2"]).await;

        let csrf_refused = fx
            .http
            .post(format!(
                "{}/v1/theorem/agent/stream/run-n/commands",
                fx.server.base_url()
            ))
            .bearer_auth(TOKEN)
            .header("Idempotency-Key", "k-auth")
            .json(&decision("ap-t", "allow"))
            .send()
            .await
            .expect("http");
        assert_eq!(csrf_refused.status().as_u16(), 403);

        let missing_run = fx
            .command("run-missing", Some("k-run"), decision("ap-t", "allow"))
            .await;
        assert_eq!(code(&missing_run), (404, Some("chat_resource_not_found")));
        // `message` is modelled (steering, GWB-MM-T03): without text it is a
        // validation refusal, never the unmodelled answer; with text it is
        // recorded on the run. Both in this fixture, so the refusal is not a
        // property of an empty run.
        let blank = fx
            .command(
                "run-n",
                Some("k-message-blank"),
                json!({"command": "message", "approvalId": "ap-t"}),
            )
            .await;
        assert_eq!(code(&blank), (422, Some("chat_message_text_required")));
        assert!(fx.server.inbound_messages("run-n").is_empty());
        let steered = fx
            .command(
                "run-n",
                Some("k-message"),
                json!({"command": "message", "text": "Prefer the USD budget"}),
            )
            .await;
        assert_eq!(steered.0, 200, "{:?}", steered.1);
        assert_eq!(fx.server.inbound_messages("run-n").len(), 1);
        for name in ["cancel", "workspace-receipt", "client-operation-receipt"] {
            let unmodelled = fx
                .command(
                    "run-n",
                    Some(&format!("k-{name}")),
                    json!({"command": name, "approvalId": "ap-t"}),
                )
                .await;
            assert_eq!(
                code(&unmodelled),
                (501, Some("local_command_unmodelled")),
                "{name}"
            );
        }
        let no_request = fx
            .command(
                "run-n",
                Some("k-none"),
                json!({"command": "approval", "approvalId": " ", "decision": "allow"}),
            )
            .await;
        assert_eq!(code(&no_request), (404, Some("chat_resource_not_found")));
        assert!(
            fx.server
                .read_owner_state(None)
                .admitted_approvals
                .is_empty()
        );

        // A blank approval id falls through to the tool call id, under either name.
        for (key, body, id) in [
            (
                "k-tool",
                json!({"command": "permission-response", "approvalId": "  ",
                       "toolCallId": "call-ap-t", "decision": "allow"}),
                "ap-t",
            ),
            (
                "k-call",
                json!({"command": "approval", "callId": "call-ap-t2", "decision": "deny"}),
                "ap-t2",
            ),
        ] {
            let (status, event) = fx.command("run-n", Some(key), body).await;
            assert_eq!(
                (status, &event["payload"]["approvalId"]),
                (200, &json!(id)),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn injected_command_faults_refuse_or_drop_the_answer_after_recording_it() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        plain_requests(&fx, "run-f", &["ap-f", "ap-f2"]).await;

        for (status, expected) in [(503, 503), (42, 500)] {
            fx.server.update_faults(|faults| {
                faults.reject_commands_with =
                    Some((status, "owner_busy".into(), "Try later".into()));
            });
            let (got, problem) = fx
                .command(
                    "run-f",
                    Some(&format!("k-busy-{status}")),
                    decision("ap-f", "allow"),
                )
                .await;
            assert_eq!(
                (got, &problem["code"], &problem["detail"]),
                (expected, &json!("owner_busy"), &json!("Try later")),
                "{status}"
            );
        }
        assert_eq!(admitted(&fx, "ap-f"), None);

        fx.server.update_faults(|faults| {
            faults.reject_commands_with = None;
            faults.drop_command_response_after_admit = true;
        });
        let dropped = fx
            .command("run-f", Some("k-drop"), decision("ap-f", "allow"))
            .await;
        assert_eq!(code(&dropped), (503, Some("response_dropped_after_admit")));
        assert_eq!(
            admitted(&fx, "ap-f"),
            Some(("decision".into(), "allow".into())),
            "the owner recorded the decision before the response was lost"
        );
        let (status, retried) = fx
            .command("run-f", Some("k-drop"), decision("ap-f", "allow"))
            .await;
        assert_eq!(
            (status, &retried["payload"]["approvalId"]),
            (200, &json!("ap-f"))
        );
        // The fault drops one response only.
        let (status, _) = fx
            .command("run-f", Some("k-next"), decision("ap-f2", "allow"))
            .await;
        assert_eq!(status, 200);
    }

    #[tokio::test]
    async fn a_repeated_decision_matches_only_with_the_same_answer_and_reason() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        plain_requests(&fx, "run-r", &["ap-r"]).await;
        let path = "/v1/theorem/agent/stream/run-r/commands";
        let answer = |decision: &str, reason: Option<&str>| json!({"command": "approval", "approvalId": "ap-r", "decision": decision, "reason": reason});

        let (status, event) = fx
            .post(path, None, answer("reject", Some("too risky")))
            .await;
        assert_eq!(status, 200);
        assert_eq!(event["payload"]["part"]["reason"], "too risky");
        assert_eq!(event["payload"]["streamPart"]["reason"], "too risky");

        let (status, repeated) = fx.post(path, None, answer("deny", Some("too risky"))).await;
        assert_eq!(status, 200);
        assert_eq!(
            repeated,
            json!({
                "approvalId": "ap-r",
                "status": "already_decided",
                "approved": false,
                "selectedOptionId": null,
            })
        );
        for (decision, reason) in [
            ("reject", Some("changed my mind")),
            ("reject", None),
            ("allow", Some("too risky")),
        ] {
            let (status, problem) = fx.post(path, None, answer(decision, reason)).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (409, Some("approval_already_decided")),
                "{decision} {reason:?}"
            );
        }
        assert_eq!(
            fx.server
                .read_owner_state(None)
                .admitted_approvals
                .iter()
                .filter(|record| record.request_id == "ap-r")
                .count(),
            1,
            "only the first decision is recorded"
        );
    }

    #[tokio::test]
    async fn an_expired_request_refuses_a_late_answer() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, _, _) = fx.thread().await;
        fx.server
            .seed_pending_approval(thread.as_str(), "run-x", "ap-x", "shell");
        fx.server.expire_pending_decision("run-x", "ap-x");
        let late = fx
            .client
            .decide_approval(
                &RunId::new("run-x"),
                "ap-x",
                &DecisionChoice::Allow,
                &IdempotencyKey::new("k-late"),
            )
            .await
            .expect_err("expired");
        assert_eq!(problem_code(late), (409, "approval_expired".into()));
        // The answer is validated before the request's state is consulted.
        let (status, problem) = fx
            .post(
                "/v1/theorem/agent/stream/run-x/commands",
                None,
                json!({"command": "approval", "approvalId": "ap-x", "decision": "maybe"}),
            )
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (422, Some("approval_decision_invalid"))
        );
        assert!(
            fx.server
                .read_owner_state(None)
                .admitted_approvals
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_cancel_stops_a_live_run_once_and_its_snapshot_reports_the_stop() {
        let fx = Fixture::start(LocalProviderMode::HeldActiveRun {
            partial_text: "Working".into(),
        })
        .await;
        let (thread, branch, revision) = fx.thread().await;
        let turn = fx
            .client
            .send_turn(&admission(
                &thread,
                &branch,
                revision,
                LOCAL_DEFAULT_MODEL_REF,
            ))
            .await
            .expect("send");
        let run = RunId::new(turn.run.run_id.clone());

        let cancelled = fx
            .client
            .cancel_run(&run, Some("user_requested"), &IdempotencyKey::new("k-c1"))
            .await
            .expect("the owner stops a live run");
        assert_eq!(
            cancelled["cancellation"],
            json!({
                "scope": "run_and_delegated_children",
                "affectedRunIds": [run.as_str()],
                "stop": "cooperative"
            })
        );
        assert_eq!(cancelled["event"]["sourceEventType"], "RUN.CANCELLED");
        let cancel_seq = cancelled["event"]["seq"].as_u64().expect("sequenced");

        let stopped = fx
            .client
            .get_run_snapshot(&run, 0, 200)
            .await
            .expect("snapshot");
        assert_eq!(
            (stopped.status.as_str(), stopped.terminal),
            ("cancelled", true)
        );
        assert_eq!(
            stopped
                .events
                .last()
                .map(|event| (event.seq, event.source_event_type.as_str())),
            Some((cancel_seq, "RUN.CANCELLED"))
        );

        // The run is already stopped: a second cancel reports that and records nothing.
        let again = fx
            .client
            .cancel_run(&run, None, &IdempotencyKey::new("k-c2"))
            .await
            .expect("a stopped run answers too");
        assert_eq!(again["cancellation"]["stop"], "already_terminal");
        assert_eq!(
            again["cancellation"]["affectedRunIds"],
            json!([run.as_str()])
        );
        assert!(again.get("event").is_none());
        let after = fx
            .client
            .get_run_snapshot(&run, 0, 200)
            .await
            .expect("snapshot");
        assert_eq!(after.events, stopped.events);

        let missing = fx
            .client
            .cancel_run(
                &RunId::new("run-missing"),
                None,
                &IdempotencyKey::new("k-c3"),
            )
            .await
            .expect_err("no such run");
        assert_eq!(
            problem_code(missing),
            (404, "chat_resource_not_found".into())
        );
    }

    #[tokio::test]
    async fn a_run_snapshot_pages_the_events_after_its_cursor() {
        let fx = Fixture::start(LocalProviderMode::default()).await;
        let (thread, _, _) = fx.thread().await;
        fx.server.seed_active_run(thread.as_str(), "run-s");
        for source in ["CHAT.GRAPH.RECEIPTED", "CHAT.GRAPH.RECEIPTED", "RUN.CLOSED"] {
            fx.server.append_sequenced_event("run-s", source, json!({}));
        }
        let run = RunId::new("run-s");
        let seqs = |snapshot: &platinum_theorem::chat_client::WireRunSnapshot| {
            snapshot
                .events
                .iter()
                .map(|event| (event.seq, event.source_event_type.clone()))
                .collect::<Vec<_>>()
        };

        let first = fx.client.get_run_snapshot(&run, 0, 2).await.expect("page");
        assert_eq!(
            (first.run_id.as_str(), first.thread_id.as_str()),
            ("run-s", thread.as_str())
        );
        assert_eq!(
            seqs(&first),
            [
                (1, "RUN.CREATED".to_string()),
                (2, "CHAT.GRAPH.RECEIPTED".to_string())
            ]
        );
        assert_eq!((first.next_after_seq, first.has_more), (2, true));

        let rest = fx
            .client
            .get_run_snapshot(&run, first.next_after_seq, 200)
            .await
            .expect("page");
        assert_eq!(
            seqs(&rest),
            [
                (3, "CHAT.GRAPH.RECEIPTED".to_string()),
                (4, "RUN.CLOSED".to_string())
            ]
        );
        assert_eq!((rest.next_after_seq, rest.has_more), (4, false));

        let caught_up = fx
            .client
            .get_run_snapshot(&run, 4, 200)
            .await
            .expect("page");
        assert!(caught_up.events.is_empty());
        assert_eq!(
            (caught_up.next_after_seq, caught_up.has_more),
            (4, false),
            "an empty page keeps the cursor"
        );

        // A page holds at least one event.
        let smallest = fx.client.get_run_snapshot(&run, 0, 0).await.expect("page");
        assert_eq!(seqs(&smallest), [(1, "RUN.CREATED".to_string())]);

        let missing = fx
            .client
            .get_run_snapshot(&RunId::new("run-missing"), 0, 200)
            .await
            .expect_err("no such run");
        assert_eq!(
            problem_code(missing),
            (404, "chat_resource_not_found".into())
        );
    }

    #[tokio::test]
    async fn an_open_stream_delivers_a_decision_and_the_run_continuing_after_it() {
        let fx = Fixture::start(LocalProviderMode::HeldActiveRun {
            partial_text: "Working".into(),
        })
        .await;
        let (thread, branch, revision) = fx.thread().await;
        let turn = fx
            .client
            .send_turn(&admission(
                &thread,
                &branch,
                revision,
                LOCAL_DEFAULT_MODEL_REF,
            ))
            .await
            .expect("send");
        let run = RunId::new(turn.run.run_id.clone());
        let mut events = fx.client.stream_run_events(&run, 0).await.expect("stream");
        let created = events.recv().await.expect("run created");
        assert!(matches!(created.kind, StreamEventKind::PhaseChanged { .. }));
        let first = events.recv().await.expect("held text");
        assert_eq!(
            first.kind,
            StreamEventKind::AssistantDelta {
                text: "Working".into()
            }
        );

        fx.server
            .append_sequenced_event(run.as_str(), "CHAT.GRAPH.RECEIPTED", json!({}));
        fx.server
            .emit_pending_decision(run.as_str(), "ap-live", "shell", &[]);
        let invisible = events.recv().await.expect("invisible");
        assert_eq!(invisible.kind, StreamEventKind::Sequenced);
        let asked = events.recv().await.expect("decision request");
        assert!(matches!(asked.kind, StreamEventKind::PartUpserted { .. }));
        assert_eq!(asked.sequence, invisible.sequence + 1);

        fx.client
            .decide_approval(
                &run,
                "ap-live",
                &DecisionChoice::Allow,
                &IdempotencyKey::new("k-live"),
            )
            .await
            .expect("answer");
        let decided = events.recv().await.expect("decided");
        let StreamEventKind::PartUpserted { part, .. } = decided.kind else {
            panic!("expected the decided part");
        };
        assert!(matches!(
            *part,
            MessagePart::Approval {
                delivery: RequestDeliveryState::Acknowledged { .. },
                ..
            }
        ));

        fx.server.advance_held_run(run.as_str(), &[" done"], true);
        let more = events.recv().await.expect("continued text");
        assert_eq!(
            more.kind,
            StreamEventKind::AssistantDelta {
                text: " done".into()
            }
        );
        // The answer persists before the run closes; persisting alone is not completion.
        let persisted = events.recv().await.expect("persisted");
        assert_eq!(persisted.kind, StreamEventKind::Sequenced);
        let closed = events.recv().await.expect("closed");
        assert_eq!(closed.kind, StreamEventKind::Completed);
        assert!(
            events.recv().await.is_none(),
            "a terminal run ends its stream"
        );
    }

    #[tokio::test]
    async fn run_message_command_distinguishes_accepted_applied_result_rejection_and_sibling_isolation()
     {
        let fx = Fixture::start(LocalProviderMode::HeldActiveRun {
            partial_text: "Starting analysis…".into(),
        })
        .await;
        let (thr_a, branch_a, rev_a) = fx.thread().await;
        let (thr_b, branch_b, rev_b) = fx.thread().await;

        let turn_a = fx
            .client
            .send_turn(&admission(
                &thr_a,
                &branch_a,
                rev_a,
                LOCAL_DEFAULT_MODEL_REF,
            ))
            .await
            .expect("start run A");
        let turn_b = fx
            .client
            .send_turn(&admission(
                &thr_b,
                &branch_b,
                rev_b,
                LOCAL_DEFAULT_MODEL_REF,
            ))
            .await
            .expect("start sibling run B");

        let run_a = RunId::new(turn_a.run.run_id.clone());
        let run_b = RunId::new(turn_b.run.run_id.clone());
        let mut stream_a = fx
            .client
            .stream_run_events(&run_a, 0)
            .await
            .expect("stream A");
        let mut proj_a = platinum_core::stream::StreamProjector::for_run(run_a.clone(), 1);
        for _ in 0..2 {
            let ev = stream_a.recv().await.expect("initial run A event");
            proj_a.ingest(1, ev);
        }

        // Owner rejection path: inject temporary command refusal -> returns typed error, zero inbound recorded.
        fx.server.update_faults(|f| {
            f.reject_commands_with = Some((
                409,
                "checkpoint_busy".into(),
                "Run checkpoint busy; retry shortly.".into(),
            ));
        });
        let rejected = fx
            .client
            .send_run_message(
                &run_a,
                "Switch focus to USD budget",
                &IdempotencyKey::new("steer-fail"),
            )
            .await
            .expect_err("injected owner refusal must propagate");
        assert!(rejected.to_string().contains("checkpoint_busy"));
        assert!(fx.server.inbound_messages(run_a.as_str()).is_empty());

        // Clear fault and steer run A -> AcceptedQueued (`CHAT.MESSAGE.INBOUND`), NOT yet applied!
        fx.server.update_faults(|f| f.reject_commands_with = None);
        let receipt = fx
            .client
            .send_run_message(
                &run_a,
                "Switch focus to USD budget",
                &IdempotencyKey::new("steer-ok"),
            )
            .await
            .expect("steering accepted");
        assert_eq!(receipt.text, "Switch focus to USD budget");
        assert_eq!(
            receipt.idempotency_key.as_deref(),
            Some("chat-command:steer-ok"),
            "owner event key must match Theorem's chat-command:<client_key> prefix"
        );
        assert!(
            !receipt.message_id.contains("steer-ok"),
            "owner message_id must be opaque, not embedding raw client key"
        );
        let accepted_ev = stream_a.recv().await.expect("inbound event");
        proj_a.ingest(1, accepted_ev);
        assert!(matches!(
            proj_a.steering_records()[0].stage,
            platinum_core::stream::SteeringStage::AcceptedQueued { .. }
        ));
        assert!(
            fx.server.delivered_messages(run_a.as_str()).is_empty(),
            "accepted is not yet applied"
        );

        // Apply at checkpoint + emit negative post-steering prose -> OutputAfterApplied (NOT EffectVerified!)
        // and preview slices ONLY post-steering output without pre-steering "Starting analysis…" header!
        let applied = fx.server.apply_inbound_to_held_run(
            run_a.as_str(),
            &["\nI could not make that change yet; awaiting USD ledger."],
            false,
        );
        assert_eq!(applied.len(), 1);
        let applied_ev = stream_a.recv().await.expect("delivered event");
        proj_a.ingest(1, applied_ev);
        assert!(matches!(
            proj_a.steering_records()[0].stage,
            platinum_core::stream::SteeringStage::Applied { .. }
        ));

        let delta_ev = stream_a.recv().await.expect("steered output delta");
        proj_a.ingest(1, delta_ev);
        match &proj_a.steering_records()[0].stage {
            platinum_core::stream::SteeringStage::OutputAfterApplied {
                post_delivery_preview,
                ..
            } => {
                assert!(post_delivery_preview.contains("I could not make that change yet"));
                assert!(
                    !post_delivery_preview.contains("Starting analysis"),
                    "post-steering preview must never slice pre-steering output"
                );
            }
            other => panic!("expected truthful OutputAfterApplied, got {other:?}"),
        }

        // Now emit an explicitly correlated owner effect -> promotes to EffectVerified!
        fx.server.emit_correlated_steering_effect(
            run_a.as_str(),
            &receipt.message_id,
            "artifact:usd-budget-report",
            "Applied USD budget filter",
        );
        fx.server.advance_held_run(run_a.as_str(), &[], true);
        let effect_ev = stream_a.recv().await.expect("correlated effect event");
        proj_a.ingest(1, effect_ev);
        assert!(matches!(
            &proj_a.steering_records()[0].stage,
            platinum_core::stream::SteeringStage::EffectVerified {
                correlation_ref,
                effect_summary,
                ..
            } if correlation_ref == "artifact:usd-budget-report"
                && effect_summary.contains("Applied USD budget filter")
        ));

        // Independent owner readback confirms sibling run B received zero steering commands.
        assert_eq!(fx.server.inbound_messages(run_a.as_str()).len(), 1);
        assert_eq!(fx.server.delivered_messages(run_a.as_str()).len(), 1);
        assert!(
            fx.server.inbound_messages(run_b.as_str()).is_empty(),
            "sibling run B must be completely unaffected"
        );
        assert!(fx.server.delivered_messages(run_b.as_str()).is_empty());
    }

    #[tokio::test]
    async fn steering_reconciles_chat_command_prefix_in_both_orders_and_deduplicates_dropped_response_retry()
     {
        use platinum_core::stream::{
            SteeringStage, begin_steering_submission, reconcile_owner_steering_projection,
            reconcile_steering_failure, reconcile_steering_http_receipt,
            retry_steering_idempotency_key,
        };

        let fx = Fixture::start(LocalProviderMode::HeldActiveRun {
            partial_text: "Pre-steering context. ".repeat(12),
        })
        .await;
        let (thr, branch, rev) = fx.thread().await;
        let turn = fx
            .client
            .send_turn(&admission(&thr, &branch, rev, LOCAL_DEFAULT_MODEL_REF))
            .await
            .expect("start run");
        let run_id = RunId::new(turn.run.run_id.clone());
        let mut stream = fx
            .client
            .stream_run_events(&run_id, 0)
            .await
            .expect("open stream");
        let mut proj = platinum_core::stream::StreamProjector::for_run(run_id.clone(), 1);
        for _ in 0..2 {
            proj.ingest(1, stream.recv().await.expect("initial event"));
        }

        let mut records = Vec::new();

        // 1. Dropped HTTP response AFTER owner admits command (`503 response_dropped_after_admit`):
        //    First test without draining SSE yet so client sees `DeliveryUncertain` and retries
        //    with the EXACT preserved client idempotency key `k-uncertain`!
        fx.server
            .update_faults(|f| f.drop_command_response_after_admit = true);
        begin_steering_submission(
            &mut records,
            "k-uncertain",
            run_id.clone(),
            "Verify EUR conversion".into(),
        );
        let dropped = fx
            .client
            .send_run_message(
                &run_id,
                "Verify EUR conversion",
                &IdempotencyKey::new("k-uncertain"),
            )
            .await
            .expect_err("503 dropped response after admit");
        let (status, code) = problem_code(dropped);
        assert_eq!(status, 503);
        reconcile_steering_failure(
            &mut records,
            "k-uncertain",
            &run_id,
            status >= 500,
            code,
            "response dropped".into(),
        );
        assert!(matches!(
            records[0].stage,
            SteeringStage::DeliveryUncertain {
                attempt_count: 1,
                ..
            }
        ));
        let retry_key = retry_steering_idempotency_key(&records, &run_id, "Verify EUR conversion")
            .expect("must reuse exact client key on uncertain delivery");
        assert_eq!(retry_key, "k-uncertain");

        // Now SSE event (`chat-command:k-uncertain`) arrives BEFORE the retry HTTP receipt!
        let sse_inbound = stream.recv().await.expect("SSE inbound for k-uncertain");
        proj.ingest(1, sse_inbound);
        reconcile_owner_steering_projection(&mut records, proj.steering_records());
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].idempotency_key, "k-uncertain");
        assert!(matches!(
            records[0].stage,
            SteeringStage::AcceptedQueued { .. }
        ));

        // Retry HTTP call with the preserved `retry_key` arrives AFTER SSE:
        // owner deduplicates (`inbound_messages.len() == 1`) and client keeps ONE record!
        let retry_receipt = fx
            .client
            .send_run_message(
                &run_id,
                "Verify EUR conversion",
                &IdempotencyKey::new(&retry_key),
            )
            .await
            .expect("idempotent retry succeeds");
        reconcile_steering_http_receipt(
            &mut records,
            &retry_key,
            &run_id,
            &retry_receipt.message_id,
            retry_receipt.idempotency_key,
            retry_receipt.seq,
            &retry_receipt.text,
        );
        assert_eq!(
            records.len(),
            1,
            "SSE-before-HTTP + retry must reconcile to one single record"
        );
        assert_eq!(
            fx.server.inbound_messages(run_id.as_str()).len(),
            1,
            "owner must record exactly one inbound message across uncertain retry"
        );

        // 2. Opposite ordering (HTTP receipt BEFORE SSE) on a second instruction `k-http-first`:
        begin_steering_submission(
            &mut records,
            "k-http-first",
            run_id.clone(),
            "Include GBP fallback".into(),
        );
        let receipt_2 = fx
            .client
            .send_run_message(
                &run_id,
                "Include GBP fallback",
                &IdempotencyKey::new("k-http-first"),
            )
            .await
            .expect("second steering accepted");
        reconcile_steering_http_receipt(
            &mut records,
            "k-http-first",
            &run_id,
            &receipt_2.message_id,
            receipt_2.idempotency_key,
            receipt_2.seq,
            &receipt_2.text,
        );
        assert_eq!(records.len(), 2);

        // Now SSE arrives AFTER HTTP receipt -> still 2 records total!
        let sse_inbound_2 = stream.recv().await.expect("SSE inbound for k-http-first");
        proj.ingest(1, sse_inbound_2);
        reconcile_owner_steering_projection(&mut records, proj.steering_records());
        assert_eq!(
            records.len(),
            2,
            "HTTP-before-SSE with chat-command: prefix must also reconcile without duplicates"
        );
    }
}

/// Closeout step 6: a Pattern Language answer over the tool's inline budget comes back as a
/// `tool_result_fetch` handle, and the client reads it back page by page. The stand-in
/// stores it as the api's result budget does (compact JSON behind a `tool-blob:` handle,
/// with its BLAKE3 digest) and cuts pages on character boundaries as the api cuts them.
mod pattern_language_spill {
    use platinum_core::design::dl;
    use platinum_core::ids::EnvironmentId;
    use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig};
    use platinum_theorem::local_server::{
        LocalProviderMode, LocalTheoremServer, PatternLanguageSpill, SpillDigest,
    };
    use platinum_theorem::pattern_language::{PatternLanguageClient, PatternLanguageError};

    const TOKEN: &str = "spill-token";

    async fn start(
        spill: Option<PatternLanguageSpill>,
    ) -> (LocalTheoremServer, PatternLanguageClient, dl::Recipe) {
        let server = LocalTheoremServer::start(
            "tenant-s",
            "principal-s",
            TOKEN,
            None,
            LocalProviderMode::default(),
        )
        .await
        .expect("server");
        let mut recipe = dl::Recipe::calm();
        recipe.name = "Grüne Stille \u{2014} geteilt".into();
        let program = recipe.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "rev-1",
            &recipe,
            &program,
            "receipt-1",
            "user:t",
        );
        if let Some(spill) = spill {
            server.spill_pattern_language(spill);
        }
        let client = TheoremChatClient::new(TheoremChatConfig::new(
            EnvironmentId::new("env-s"),
            server.base_url(),
            TOKEN,
        ))
        .expect("client");
        (server, PatternLanguageClient::new(client), recipe)
    }

    /// Theorem's api names its envelope `theorem.native.invoke/v1` and promises a new string
    /// when a field changes meaning. An answer under any other schema is refused, not read as
    /// if the fields still meant what this client expects.
    #[tokio::test]
    async fn an_envelope_under_another_schema_is_refused() {
        let (server, client, _) = start(None).await;
        server.answer_with_native_schema("theorem.native.invoke/v2");
        let err = client
            .revision_program("rev-1")
            .await
            .expect_err("a v2 envelope is not read as v1");
        assert!(
            matches!(err, PatternLanguageError::Transport(_)),
            "the contract mismatch is the server's, not the service's: {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains("theorem.native.invoke/v2")
                && message.contains("theorem.native.invoke/v1"),
            "names both schemas: {message}"
        );
    }

    #[tokio::test]
    async fn an_answer_within_the_budget_is_not_fetched() {
        let (server, client, recipe) = start(None).await;
        let program = client
            .revision_program("rev-1")
            .await
            .expect("inline")
            .result;
        assert_eq!(program.recipe, recipe);
        assert!(server.tool_result_fetches().is_empty());
    }

    #[tokio::test]
    async fn a_stored_answer_is_read_back_in_pages() {
        // 4 bytes holds any UTF-8 character, so every page makes progress. With no digest
        // (the api's in-process store) the length alone shows the read is whole.
        for (page_bytes, digest) in [4, 7, 97, 1 << 20]
            .into_iter()
            .flat_map(|page| [(page, SpillDigest::Correct), (page, SpillDigest::Absent)])
        {
            let (server, client, recipe) = start(Some(PatternLanguageSpill {
                budget: 64,
                page_bytes,
                digest,
            }))
            .await;
            let outcome = client.revision_program("rev-1").await.expect("read back");
            assert_eq!(outcome.result.recipe, recipe, "page size {page_bytes}");
            assert_eq!(outcome.receipt.operation, "generate");
            let fetches = server.tool_result_fetches();
            assert!(!fetches.is_empty(), "page size {page_bytes}");
            assert!(
                fetches.iter().all(|(h, _)| h == "tool-blob:1"),
                "{fetches:?}"
            );
            if page_bytes == 1 << 20 {
                assert_eq!(fetches.len(), 1, "one page holds it");
            } else {
                assert!(fetches.len() > 1, "page size {page_bytes}: {fetches:?}");
            }
        }
    }

    /// A server whose page is smaller than the next character returns no bytes; the client
    /// stops instead of asking for the same page forever.
    #[tokio::test]
    async fn a_page_that_returns_no_bytes_is_refused() {
        let (server, client, _recipe) = start(Some(PatternLanguageSpill {
            budget: 64,
            page_bytes: 1,
            digest: SpillDigest::Correct,
        }))
        .await;
        match client.revision_program("rev-1").await.unwrap_err() {
            PatternLanguageError::Decode(message) => {
                assert!(message.contains("returned no bytes at offset"), "{message}");
            }
            other => panic!("expected the stalled read refused, got {other:?}"),
        }
        let fetches = server.tool_result_fetches();
        let last = fetches.last().expect("fetched").1;
        assert_eq!(
            fetches.iter().filter(|(_, offset)| *offset == last).count(),
            1,
            "the stalled offset was asked for once: {fetches:?}"
        );
    }

    #[tokio::test]
    async fn a_stored_answer_that_does_not_match_its_digest_is_refused() {
        let (_server, client, _recipe) = start(Some(PatternLanguageSpill {
            budget: 64,
            page_bytes: 97,
            digest: SpillDigest::Wrong,
        }))
        .await;
        match client.revision_program("rev-1").await.unwrap_err() {
            PatternLanguageError::Decode(message) => {
                assert!(message.contains("tool-blob:1 has digest"), "{message}");
            }
            other => panic!("expected the stored answer refused, got {other:?}"),
        }
    }
}

/// Closeout step 6, the rest of the service through the Lab: publish, propose an activation,
/// stage and close a preview, read an activation receipt, and decode validate and compare.
/// The stand-in makes the service's checks in its order with its refusal codes; validate and
/// compare are computed only by the real service, so their answers here are supplied in the
/// service's shape and the live test reads the real ones.
mod pattern_language_lifecycle {
    use platinum_core::design::dl;
    use platinum_core::ids::EnvironmentId;
    use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig};
    use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
    use platinum_theorem::pattern_language::{
        ActivationTarget, ClaimKind, ClaimStatus, PatternLanguageClient, PatternLanguageError,
        PreviewStatus, ProgramTarget,
    };
    use serde_json::json;

    const TOKEN: &str = "lifecycle-token";

    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
    }

    /// A stand-in whose workbench selects `rev-1` (Calm) under `receipt-1`, and a draft
    /// with another accent.
    async fn start() -> (LocalTheoremServer, PatternLanguageClient, dl::Recipe) {
        let server = LocalTheoremServer::start(
            "tenant-l",
            "principal-l",
            TOKEN,
            None,
            LocalProviderMode::default(),
        )
        .await
        .expect("server");
        let shared = dl::Recipe::calm();
        let program = shared.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "rev-1",
            &shared,
            &program,
            "receipt-1",
            "user:l",
        );
        let client = TheoremChatClient::new(TheoremChatConfig::new(
            EnvironmentId::new("env-l"),
            server.base_url(),
            TOKEN,
        ))
        .expect("client");
        let mut draft = dl::Recipe::calm();
        draft.name = "Draft".into();
        draft
            .graph
            .get_mut("palette")
            .expect("calm has a palette node")
            .params
            .insert("accent".into(), dl::graph::ParamValue::text("#2e8b57"));
        (server, PatternLanguageClient::new(client), draft)
    }

    fn refusal_code(err: PatternLanguageError) -> String {
        match err {
            PatternLanguageError::Refused { code, .. } => code,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn publish_saves_the_design_languages_revision_and_activates_nothing() {
        let (server, client, draft) = start().await;
        let outcome = client
            .publish("Sea glass", &draft, None)
            .await
            .expect("publish");
        let expected =
            dl::bundle::Revision::new("Sea glass", draft.clone(), None, &dl::Limits::default())
                .unwrap();
        let published = outcome.result;
        assert_eq!(published.revision_id, expected.id);
        assert_eq!(published.program_id, expected.program_id);
        assert!(!published.active && !published.already_present);
        assert_eq!(outcome.receipt.writes, vec![published.node_id.clone()]);
        let (held, _) = server
            .pattern_language_revision(&published.revision_id)
            .expect("the owner holds the revision");
        assert_eq!(held.name, "Sea glass", "stored under the revision's name");
        assert_eq!(
            server
                .pattern_language_selection("workbench")
                .and_then(|s| s.revision_id),
            Some("rev-1".into()),
            "publishing selects nothing"
        );

        let again = client
            .publish("Sea glass", &draft, None)
            .await
            .expect("again");
        assert_eq!(again.result.revision_id, published.revision_id);
        assert!(again.result.already_present);
        assert!(
            again.receipt.writes.is_empty(),
            "a republish writes nothing"
        );

        let err = client
            .publish("Sea glass", &draft, Some("rev-404"))
            .await
            .expect_err("an unknown parent");
        assert_eq!(refusal_code(err), "missing_reference");
        let err = client
            .publish("  ", &draft, None)
            .await
            .expect_err("no name");
        assert_eq!(refusal_code(err), "invalid_arguments");
    }

    #[tokio::test]
    async fn a_proposal_binds_the_current_base_and_selects_nothing() {
        let (server, client, draft) = start().await;
        let published = client
            .publish("Sea glass", &draft, None)
            .await
            .unwrap()
            .result;
        let target = ActivationTarget::Revision(published.revision_id.clone());
        let expires = now_ms() + 60_000;

        let err = client
            .propose_activation("workbench", &target, None, "nonce-1", expires)
            .await
            .expect_err("the workbench is at rev-1, not empty");
        assert_eq!(refusal_code(err), "stale_base");
        let err = client
            .propose_activation("workbench", &target, Some("rev-1"), "nonce-1", now_ms() - 1)
            .await
            .expect_err("already expired");
        assert_eq!(refusal_code(err), "approval_expired");
        let err = client
            .propose_activation(
                "workbench",
                &target,
                Some("rev-1"),
                "seeded-receipt-1",
                expires,
            )
            .await
            .expect_err("the seeded activation used this nonce");
        assert_eq!(refusal_code(err), "approval_replayed");

        let proposed = client
            .propose_activation("workbench", &target, Some("rev-1"), "nonce-1", expires)
            .await
            .expect("propose")
            .result;
        assert!(proposed.approval_request_id.starts_with("agency-proposal:"));
        assert_eq!(proposed.approve_with["tool"], "agency_approve");
        assert_eq!(
            proposed.approve_with["arguments"]["proposal_id"],
            json!(proposed.approval_request_id)
        );
        assert!(!proposed.already_present);
        let sent = server.pattern_language_requests("propose_activation");
        assert_eq!(
            sent.last().unwrap(),
            &json!({
                "operation": "propose_activation", "scope": "workbench",
                "revision_id": published.revision_id, "expected_base": "rev-1",
                "nonce": "nonce-1", "expires_at_ms": expires,
            }),
            "the proposal names the exact activation"
        );
        assert_eq!(
            server
                .pattern_language_selection("workbench")
                .and_then(|s| s.revision_id),
            Some("rev-1".into()),
            "proposing selects nothing"
        );
        let again = client
            .propose_activation("workbench", &target, Some("rev-1"), "nonce-1", expires)
            .await
            .unwrap()
            .result;
        assert!(again.already_present);
        assert_eq!(again.binding_id, proposed.binding_id);
    }

    #[tokio::test]
    async fn a_preview_is_staged_against_the_base_and_closed_without_selecting() {
        let (server, client, draft) = start().await;
        let target = ProgramTarget::Inline {
            recipe: Box::new(draft.clone()),
        };
        let err = client
            .preview("workbench", &target, None, false)
            .await
            .expect_err("the workbench is at rev-1");
        assert_eq!(refusal_code(err), "stale_base");

        let staged = client
            .preview("workbench", &target, Some("rev-1"), false)
            .await
            .expect("preview")
            .result;
        assert_eq!(staged.status, PreviewStatus::Open);
        assert!(!staged.workbench);
        assert_eq!(staged.presentation, "the specimen only");
        assert_eq!(staged.base_revision_id.as_deref(), Some("rev-1"));
        assert_eq!(staged.program_id, draft.program_id().unwrap());
        // The first request is the refused one.
        let sent = server.pattern_language_requests("preview");
        assert!(
            sent[1].get("workbench").is_none(),
            "the whole workbench is never implied: {}",
            sent[1]
        );
        let whole = client
            .preview("workbench", &target, Some("rev-1"), true)
            .await
            .unwrap()
            .result;
        assert!(whole.workbench);
        assert_eq!(
            server.pattern_language_requests("preview")[2]["workbench"],
            true
        );
        assert_eq!(server.open_pattern_language_previews().len(), 2);

        let closed = client
            .cancel_preview(&staged.preview_id)
            .await
            .expect("cancel");
        assert_eq!(closed.result.status, PreviewStatus::Cancelled);
        assert_eq!(closed.receipt.writes.len(), 1);
        let twice = client.cancel_preview(&staged.preview_id).await.unwrap();
        assert!(
            twice.receipt.writes.is_empty(),
            "closing again writes nothing"
        );
        assert_eq!(
            server.open_pattern_language_previews(),
            vec![whole.preview_id]
        );
        let err = client
            .cancel_preview("preview-404")
            .await
            .expect_err("unknown");
        assert_eq!(refusal_code(err), "missing_reference");
        assert_eq!(
            server
                .pattern_language_selection("workbench")
                .and_then(|s| s.revision_id),
            Some("rev-1".into()),
            "previews select nothing"
        );
    }

    #[tokio::test]
    async fn a_receipt_reads_back_with_whether_it_is_still_current() {
        let (_server, client, _) = start().await;
        let reading = client.read_receipt("receipt-1").await.expect("read").result;
        assert_eq!(reading.receipt.revision_id.as_deref(), Some("rev-1"));
        assert_eq!(reading.receipt.approved_by, "user:l");
        assert!(reading.current_is_this_receipt);
        assert_eq!(reading.receipt.rollback["clear"], true);
        let err = client
            .read_receipt("receipt-404")
            .await
            .expect_err("unknown");
        assert_eq!(refusal_code(err), "missing_reference");
    }

    /// The service's `validate` and `compare` answers, field for field as its types serialize
    /// them, decode into the client's types; a refusal stays a refusal.
    #[tokio::test]
    async fn validate_and_compare_answers_decode_and_refusals_stay_refusals() {
        let (server, client, draft) = start().await;
        let program = draft.program_id().unwrap();
        server.supply_pattern_language_answer(
            "validate",
            json!({
                "target": {"kind": "inline", "program_id": program},
                "program_id": program,
                "scene": {},
                "claims": [
                    {"kind": "structural", "check": "graph", "consumer": "lab", "status": "passed", "detail": "acyclic"},
                    {"kind": "accessibility", "check": "contrast", "consumer": "lab", "status": "failed",
                     "subject": "accent", "detail": "2.9:1 on ground", "measured": 2.9},
                    {"kind": "interaction", "check": "focus", "consumer": "lab", "status": "pending", "detail": "not mounted"},
                ],
                "summary": {
                    "structural": {"passed": 1, "failed": 0, "pending": 0, "unsupported": 0},
                    "accessibility": {"passed": 0, "failed": 1, "pending": 0, "unsupported": 0},
                    "interaction": {"passed": 0, "failed": 0, "pending": 1, "unsupported": 0},
                },
                "design_check": null,
                "note": "no aggregate score",
            }),
        );
        let target = ProgramTarget::Inline {
            recipe: Box::new(draft.clone()),
        };
        let report = client.validate(&target).await.expect("validate").result;
        assert_eq!(report.claims.len(), 3);
        assert_eq!(report.claims[1].status, ClaimStatus::Failed);
        assert_eq!(report.summary[&ClaimKind::Accessibility].failed, 1);
        assert_eq!(
            server.pattern_language_requests("validate")[0]["target"]["kind"],
            "inline"
        );

        server.supply_pattern_language_answer(
            "compare",
            json!({
                "a": {"kind": "revision", "node_id": "n", "revision_id": "rev-1", "program_id": "p-a"},
                "b": {"kind": "inline", "program_id": program},
                "same_program": false,
                "nodes": [{"node": "glow", "b_op": "shadow"}],
                "params": [{"node": "corner", "param": "radius",
                            "a": {"kind": "number", "value": 8.0},
                            "b": {"kind": "number", "value": 14.0},
                            "affects": ["composer"]}],
                "pins_only_in_a": [], "pins_only_in_b": [],
                "roles": [{"role": "composer", "field": "radius", "a": 8.0, "b": 14.0}],
                "colors": [{"palette": "calm", "scheme": "light", "role": "action_accent", "a": "#3d6fd9", "b": "#2e8b57"}],
                "visual": {"renderer": "raster", "a_content_id": "a", "b_content_id": "b",
                           "pixels": {"max_channel": 90, "mean_abs": 1.5, "over_threshold": 0.04, "threshold": 8},
                           "features": {"ground_delta_e": 0.0, "fill_delta_e": 3.1, "size_error_px": 0.0}},
                "note": "nothing here ranks one side above the other",
            }),
        );
        let comparison = client
            .compare(
                &ProgramTarget::Revision {
                    revision_id: "rev-1".into(),
                },
                &target,
            )
            .await
            .expect("compare")
            .result;
        assert!(!comparison.same_program);
        assert_eq!(comparison.params[0].affects.len(), 1);
        assert_eq!(comparison.colors[0].b, "#2e8b57");
        assert_eq!(comparison.visual.pixels.over_threshold, 0.04);

        server.supply_pattern_language_refusal(
            "validate",
            "invalid_program",
            "inline program: cycle",
        );
        let err = client.validate(&target).await.expect_err("refused");
        assert_eq!(refusal_code(err), "invalid_program");
    }
}
