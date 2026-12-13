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

use platinum_core::connections::{AcpTurnBinding, TurnAdmission};
use platinum_core::drafts::{ExecutionPermissionMode, ReasoningEffort};
use platinum_core::file_context::{
    AdmittedContextReceipt, FileContextMode, FileLineRange, FileRootDomain, RootId,
};
use platinum_core::ids::{AccountId, EnvironmentId, ModelId, ScopedThreadKey, ThreadId};
use platinum_core::stream::{MessagePart, PlanStepStatus, RequestDeliveryState, StreamEventKind};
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
        acp: None,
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

/// A Theorem turn with every optional field empty: the body the owner has always received.
#[test]
fn a_theorem_turn_body_is_byte_identical_to_the_one_sent_before_agent_runtimes() {
    let mut plain = admission(&ThreadId::new("thr-1"), "br-1", 4, "theorem/default");
    plain.context_receipts.clear();
    assert_eq!(plain.acp, None);
    // Equal as a whole value: any extra key, such as an agent field, would differ. (Key order
    // is serde_json's and varies with the features a build unifies, so it is not compared.)
    assert_eq!(
        turn_request_body(&plain),
        json!({
            "branchId": "br-1",
            "effort": "high",
            "model": {"model": "default", "provider": "theorem"},
            "text": "Review this"
        })
    );
    let body = turn_request_body(&admission(
        &ThreadId::new("thr-1"),
        "br-1",
        4,
        "theorem/default",
    ));
    for key in ["regime", "acpBinding", "workspaceId"] {
        assert!(body.get(key).is_none(), "a Theorem turn carries no `{key}`");
    }
}

#[test]
fn an_agent_turn_body_names_the_regime_the_session_and_its_workspace() {
    let mut turn = admission(&ThreadId::new("thr-1"), "br-1", 4, "theorem/default");
    turn.acp = Some(AcpTurnBinding {
        agent_id: "codex".into(),
        session_id: "acp-7".into(),
        workspace_id: "ws-3".into(),
    });
    let body = turn_request_body(&turn);
    for key in body.as_object().expect("object").keys() {
        assert!(
            OWNER_TURN_KEYS.contains(&key.as_str()),
            "owner refuses `{key}`"
        );
    }
    assert_eq!(body["regime"], "acp");
    assert_eq!(
        body["acpBinding"],
        json!({"agentId": "codex", "sessionId": "acp-7"})
    );
    assert_eq!(body["workspaceId"], "ws-3");
    // Live node: `chat_acp_selection_mismatch` — an ACP run uses its bound
    // agent and session, never a model or plan selection.
    assert!(
        body.get("model").is_none(),
        "an agent turn carries no model: {body}"
    );
    assert!(
        body.get("plan").is_none(),
        "an agent turn carries no plan: {body}"
    );
    assert_eq!(
        body["text"], "Review this",
        "the rest of the turn is as before"
    );
}

#[test]
fn an_agent_plan_reads_back_as_a_checklist_with_each_entrys_status() {
    let part = stored(json!({
        "type": "plan",
        "partId": "plan-1",
        "entries": [
            {"content": "Read the failing test", "priority": "high", "status": "completed"},
            {"content": "Fix the parser", "priority": "medium", "status": "in_progress"},
            {"content": "Run the suite", "priority": "low", "status": "pending"},
            {"content": "Odd", "priority": "low", "status": "somehow_new"}
        ]
    }))
    .into_domain_part();
    let MessagePart::Plan { steps, .. } = &part else {
        panic!("a plan part is a Plan, got {part:?}");
    };
    let read: Vec<(&str, PlanStepStatus)> = steps
        .iter()
        .map(|step| (step.content.as_str(), step.status))
        .collect();
    assert_eq!(
        read,
        vec![
            ("Read the failing test", PlanStepStatus::Completed),
            ("Fix the parser", PlanStepStatus::InProgress),
            ("Run the suite", PlanStepStatus::Pending),
            ("Odd", PlanStepStatus::Pending),
        ]
    );
    assert_eq!(steps[0].priority.as_deref(), Some("high"));
}

#[test]
fn a_live_plan_event_upserts_the_plan_part() {
    let event = projected(
        9,
        "CHAT.MESSAGE.PART",
        json!({"part": {"type": "plan", "partId": "plan-1", "entries": [
            {"content": "Fix it", "priority": "high", "status": "in_progress"}]}}),
    )
    .into_stream_chunk();
    let StreamEventKind::PartUpserted { part_id, part } = event.kind else {
        panic!("a plan event is a part upsert");
    };
    assert_eq!(part_id.as_str(), "plan-1");
    assert!(matches!(*part, MessagePart::Plan { .. }));
}

#[test]
fn an_agent_tool_result_shows_its_safe_output_text() {
    let result = stored(json!({
        "type": "tool_result",
        "partId": "res-1",
        "toolCallId": "call-1",
        "toolName": "shell",
        "status": "complete",
        "safeOutput": {"text": "3 files changed"}
    }))
    .into_domain_part();
    let MessagePart::ToolActivity {
        tool_name, detail, ..
    } = result
    else {
        panic!("a tool result renders as tool activity");
    };
    assert_eq!(tool_name, "shell");
    assert_eq!(detail, "3 files changed");
}

#[test]
fn an_agent_reasoning_part_keeps_its_text() {
    let part = stored(json!({
        "type": "reasoning", "partId": "r-1", "text": "Checking the parser first"
    }))
    .into_domain_part();
    let MessagePart::Reasoning { text, .. } = part else {
        panic!("reasoning");
    };
    assert_eq!(text, "Checking the parser first");
}

#[test]
fn a_later_plan_part_replaces_the_earlier_one_by_its_part_id() {
    // The agent re-sends its whole plan on every change; the owner replaces by partId.
    let first = stored(json!({"type":"plan","partId":"plan-1","entries":[
        {"content":"a","priority":"high","status":"in_progress"}]}))
    .into_domain_part();
    let second = stored(json!({"type":"plan","partId":"plan-1","entries":[
        {"content":"a","priority":"high","status":"completed"}]}))
    .into_domain_part();
    let MessagePart::Plan { steps, .. } = first.fold(second) else {
        panic!("plan");
    };
    assert_eq!(steps[0].status, PlanStepStatus::Completed);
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
}

/// The receipt a real Theorem node returns (captured 2026-12-13 from
/// `POST /api/chat/v1/projects/:id/threads`): the owner reports a hash of the
/// idempotency key, never the key itself.
#[test]
fn a_mutation_receipt_from_the_real_owner_decodes() {
    let receipt: platinum_theorem::chat_client::WireMutationReceipt =
        serde_json::from_value(serde_json::json!({
            "receiptId": "chatreceipt_sha256:df4c7bbf488bfc0bec8e0e3af",
            "schema": "theorem-chat/1",
            "operation": "thread.create",
            "requestHash": "sha256:3c030d55ac5fd165ccc07d7c2ccc7872211b9144d0ebb5eb0b7a83f0bfe6be91",
            "idempotencyKeyHash": "sha256:df4c7bbf488bfc0bec8e0e3afb1ef3191efe52982977367ea9af6975ff7f5ccc",
            "resourceId": "chatthread_sha256:fe8ad9b02bf4c0187c0fa61c8",
            "revision": 1,
            "createdAtMs": 1797191752540u64,
            "reused": false
        }))
        .expect("the owner's receipt decodes");
    assert_eq!(
        receipt.receipt_id,
        "chatreceipt_sha256:df4c7bbf488bfc0bec8e0e3af"
    );
    assert_eq!(
        receipt.idempotency_key_hash.as_deref(),
        Some("sha256:df4c7bbf488bfc0bec8e0e3afb1ef3191efe52982977367ea9af6975ff7f5ccc")
    );
    assert!(!receipt.reused);
}
