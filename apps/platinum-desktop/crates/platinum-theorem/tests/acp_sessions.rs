//! Agent runtime sessions (`/api/chat/v1/acp/*`) against the loopback owner: listing
//! runtimes, ensuring a thread's session exactly once, and what the owner admits for an
//! agent turn. The owner shapes are those of the Theorem node's ACP routes.

use platinum_core::connections::{AcpSessionBinding, AcpTurnBinding, TurnAdmission};
use platinum_core::drafts::{ExecutionPermissionMode, ReasoningEffort};
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, ModelId, ProjectId, ScopedThreadKey, ThreadId,
};
use platinum_theorem::acp::AcpSessionBroker;
use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig, TheoremChatError};
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use serde_json::json;
use std::sync::Arc;

const TOKEN: &str = "acp-token";
const PROJECT: &str = "proj-default";

struct Fixture {
    server: LocalTheoremServer,
    client: TheoremChatClient,
    env: EnvironmentId,
}

impl Fixture {
    async fn start() -> Self {
        let server = LocalTheoremServer::start(
            "tenant-a",
            "principal-a",
            TOKEN,
            None,
            LocalProviderMode::default(),
        )
        .await
        .expect("server");
        let env = EnvironmentId::new("env-a");
        let client = TheoremChatClient::new(
            TheoremChatConfig::new(env.clone(), server.base_url(), TOKEN).with_expected_identity(
                platinum_core::ids::TenantId::new("tenant-a"),
                platinum_core::ids::PrincipalId::new("principal-a"),
            ),
        )
        .expect("client");
        client.bootstrap().await.expect("bootstrap");
        server.set_acp_agents(vec![
            json!({"agentId": "codex", "label": "Codex", "available": true}),
            json!({"agentId": "claude", "label": "Claude", "available": false,
                   "unavailableReason": "provider_login_unavailable_on_host"}),
        ]);
        Self {
            server,
            client,
            env,
        }
    }

    async fn revision(&self, key: &ScopedThreadKey) -> u64 {
        self.client
            .get_thread(&key.thread_id)
            .await
            .expect("thread")
            .thread
            .revision
    }

    async fn thread(&self, title: &str) -> (ScopedThreadKey, String, u64) {
        let created = self
            .client
            .create_thread(
                &ProjectId::new(PROJECT),
                title,
                &IdempotencyKey::new(format!("k-{}", uuid::Uuid::new_v4())),
            )
            .await
            .expect("thread");
        (
            ScopedThreadKey::new(
                self.env.clone(),
                ThreadId::new(created.record.thread_id.clone()),
            ),
            created.record.selected_branch_id,
            created.record.revision,
        )
    }
}

fn turn(
    key: &ScopedThreadKey,
    branch: &str,
    revision: u64,
    acp: Option<AcpTurnBinding>,
) -> TurnAdmission {
    TurnAdmission {
        thread_key: key.clone(),
        idempotency_key: format!("k-{}", uuid::Uuid::new_v4()),
        branch_id: branch.into(),
        prompt_text: "fix the parser".into(),
        expected_revision: revision,
        account_id: AccountId::new("principal-a"),
        model_id: ModelId::new("theorem/default"),
        effort: ReasoningEffort::Medium,
        permission_mode: ExecutionPermissionMode::Supervised,
        context_receipts: Vec::new(),
        upload_ids: Vec::new(),
        acp,
    }
}

fn problem_code(error: TheoremChatError) -> String {
    match error {
        TheoremChatError::Problem { code, .. } => code,
        other => panic!("expected an owner problem, got {other:?}"),
    }
}

#[tokio::test]
async fn the_owner_lists_each_runtime_with_its_availability_and_reason() {
    let fx = Fixture::start().await;
    let agents = fx.client.list_acp_agents().await.expect("agents");
    let codex = agents
        .iter()
        .find(|a| a.agent_id == "codex")
        .expect("codex");
    assert!(codex.available);
    assert_eq!(codex.unavailable_reason, None);
    let claude = agents
        .iter()
        .find(|a| a.agent_id == "claude")
        .expect("claude");
    assert!(!claude.available);
    assert_eq!(claude.label, "Claude");
    assert_eq!(
        claude.unavailable_reason.as_deref(),
        Some("provider_login_unavailable_on_host")
    );
}

#[tokio::test]
async fn ensuring_a_session_starts_one_and_reuses_the_stored_one() {
    let fx = Fixture::start().await;
    let (key, _, _) = fx.thread("agent thread").await;
    let broker = AcpSessionBroker::default();
    let project = ProjectId::new(PROJECT);

    let started = broker
        .ensure(&fx.client, &key, "codex", &project, None, None)
        .await
        .expect("started");
    assert_eq!(fx.server.acp_session_posts(), 1);
    assert!(!started.session_id.is_empty() && !started.workspace_id.is_empty());

    // A later send passes the stored binding: nothing is listed or posted again.
    let again = broker
        .ensure(
            &fx.client,
            &key,
            "codex",
            &project,
            None,
            Some(started.clone()),
        )
        .await
        .expect("reused");
    assert_eq!(again, started);
    assert_eq!(fx.server.acp_session_posts(), 1);

    // Even with no stored binding the broker remembers what it ensured.
    let remembered = broker
        .ensure(&fx.client, &key, "codex", &project, None, None)
        .await
        .expect("remembered");
    assert_eq!(remembered, started);
    assert_eq!(fx.server.acp_session_posts(), 1);
}

#[tokio::test]
async fn concurrent_sends_share_one_session_start() {
    let fx = Fixture::start().await;
    let (key, _, _) = fx.thread("agent thread").await;
    let broker = Arc::new(AcpSessionBroker::default());
    let project = ProjectId::new(PROJECT);

    let starts = (0..6).map(|_| {
        let (broker, client, key, project) = (
            Arc::clone(&broker),
            fx.client.clone(),
            key.clone(),
            project.clone(),
        );
        tokio::spawn(async move {
            broker
                .ensure(&client, &key, "codex", &project, None, None)
                .await
        })
    });
    let bindings: Vec<AcpSessionBinding> = futures::future::join_all(starts)
        .await
        .into_iter()
        .map(|joined| joined.expect("task").expect("ensured"))
        .collect();
    assert_eq!(
        fx.server.acp_session_posts(),
        1,
        "one start, however many sends"
    );
    assert!(bindings.iter().all(|binding| binding == &bindings[0]));
}

#[tokio::test]
async fn an_available_session_already_on_the_thread_is_adopted_not_replaced() {
    let fx = Fixture::start().await;
    let (key, _, _) = fx.thread("agent thread").await;
    let (other, _, _) = fx.thread("other thread").await;
    fx.server.seed_acp_session(json!({
        "agentId": "codex", "sessionId": "sess-other", "available": true,
        "projectId": PROJECT, "workspaceId": "ws-other", "threadId": other.thread_id.as_str()
    }));
    fx.server.seed_acp_session(json!({
        "agentId": "claude", "sessionId": "sess-wrong-agent", "available": true,
        "projectId": PROJECT, "workspaceId": "ws-wrong", "threadId": key.thread_id.as_str()
    }));
    fx.server.seed_acp_session(json!({
        "agentId": "codex", "sessionId": "sess-down", "available": false,
        "projectId": PROJECT, "workspaceId": "ws-down", "threadId": key.thread_id.as_str()
    }));
    fx.server.seed_acp_session(json!({
        "agentId": "codex", "sessionId": "sess-mine", "available": true,
        "projectId": PROJECT, "workspaceId": "ws-mine", "threadId": key.thread_id.as_str()
    }));

    let adopted = AcpSessionBroker::default()
        .ensure(
            &fx.client,
            &key,
            "codex",
            &ProjectId::new(PROJECT),
            None,
            None,
        )
        .await
        .expect("adopted");
    assert_eq!(
        adopted,
        AcpSessionBinding {
            session_id: "sess-mine".into(),
            workspace_id: "ws-mine".into()
        }
    );
    assert_eq!(fx.server.acp_session_posts(), 0, "nothing new was started");

    // A thread with no session of its own gets a new one rather than another thread's.
    let (fresh, _, _) = fx.thread("fresh").await;
    let started = AcpSessionBroker::default()
        .ensure(
            &fx.client,
            &fresh,
            "codex",
            &ProjectId::new(PROJECT),
            None,
            None,
        )
        .await
        .expect("started");
    assert_ne!(started.session_id, "sess-other");
    assert_eq!(fx.server.acp_session_posts(), 1);
}

#[tokio::test]
async fn a_failed_start_is_not_remembered_and_the_next_send_starts_again() {
    let fx = Fixture::start().await;
    let (key, _, _) = fx.thread("agent thread").await;
    let broker = AcpSessionBroker::default();
    let project = ProjectId::new(PROJECT);
    fx.server.fail_acp_session_start(true);
    assert!(
        broker
            .ensure(&fx.client, &key, "codex", &project, None, None)
            .await
            .is_err()
    );
    fx.server.fail_acp_session_start(false);
    broker
        .ensure(&fx.client, &key, "codex", &project, None, None)
        .await
        .expect("started on the next send");
    assert_eq!(fx.server.acp_session_posts(), 1);
}

#[tokio::test]
async fn the_owner_admits_an_agent_turn_only_in_its_session_and_workspace() {
    let fx = Fixture::start().await;
    let (key, branch, revision) = fx.thread("agent thread").await;
    let session = AcpSessionBroker::default()
        .ensure(
            &fx.client,
            &key,
            "codex",
            &ProjectId::new(PROJECT),
            None,
            None,
        )
        .await
        .expect("session");
    let binding = |session_id: &str, workspace_id: &str| AcpTurnBinding {
        agent_id: "codex".into(),
        session_id: session_id.into(),
        workspace_id: workspace_id.into(),
    };

    // What the desktop must not send: an agent session on a turn the owner reads as Theorem.
    let mut bare = turn(&key, &branch, revision, None);
    bare.acp = None;
    let theorem = fx.client.send_turn(&bare).await.expect("a theorem turn");
    assert!(theorem.thread_revision > revision);
    assert!(fx.server.admitted_acp_turns().is_empty());

    let revision = fx.revision(&key).await;
    let wrong_session = turn(
        &key,
        &branch,
        revision,
        Some(binding("nope", &session.workspace_id)),
    );
    assert_eq!(
        problem_code(
            fx.client
                .send_turn(&wrong_session)
                .await
                .expect_err("refused")
        ),
        "chat_acp_binding_mismatch"
    );
    let wrong_workspace = turn(
        &key,
        &branch,
        revision,
        Some(binding(&session.session_id, "ws-else")),
    );
    assert_eq!(
        problem_code(
            fx.client
                .send_turn(&wrong_workspace)
                .await
                .expect_err("refused")
        ),
        "chat_acp_workspace_required"
    );

    let good = turn(
        &key,
        &branch,
        revision,
        Some(binding(&session.session_id, &session.workspace_id)),
    );
    fx.client.send_turn(&good).await.expect("admitted");
    let admitted = fx.server.admitted_acp_turns();
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0]["regime"], "acp");
    assert_eq!(admitted[0]["acpBinding"]["sessionId"], session.session_id);
    assert_eq!(admitted[0]["workspaceId"], session.workspace_id);
}

#[tokio::test]
async fn a_closed_session_leaves_the_list_and_an_unknown_one_is_refused() {
    let fx = Fixture::start().await;
    let (key, _, _) = fx.thread("closing").await;
    let session = AcpSessionBroker::default()
        .ensure(
            &fx.client,
            &key,
            "codex",
            &ProjectId::new(PROJECT),
            None,
            None,
        )
        .await
        .expect("session");
    let listed = |sessions: Vec<platinum_theorem::chat_client::WireAcpSession>| {
        sessions.iter().any(|s| s.session_id == session.session_id)
    };
    assert!(listed(fx.client.list_acp_sessions().await.expect("list")));

    fx.client
        .close_acp_session(&session.session_id, &IdempotencyKey::new("close-1"))
        .await
        .expect("closed");
    assert!(!listed(fx.client.list_acp_sessions().await.expect("list")));

    assert_eq!(
        problem_code(
            fx.client
                .close_acp_session("acp-unknown", &IdempotencyKey::new("close-2"))
                .await
                .expect_err("unknown")
        ),
        "chat_acp_session_not_found"
    );
}

#[tokio::test]
async fn a_session_start_sends_the_thread_folder_as_cwd_and_omits_it_when_none() {
    let fx = Fixture::start().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (with_folder, _, _) = fx.thread("repo thread").await;
    let (without_folder, _, _) = fx.thread("plain thread").await;
    let project = ProjectId::new(PROJECT);

    AcpSessionBroker::default()
        .ensure(
            &fx.client,
            &with_folder,
            "codex",
            &project,
            Some(dir.path()),
            None,
        )
        .await
        .expect("started in the folder");
    AcpSessionBroker::default()
        .ensure(&fx.client, &without_folder, "codex", &project, None, None)
        .await
        .expect("started in the owner workspace");

    let bodies = fx.server.acp_session_requests();
    assert_eq!(bodies.len(), 2);
    assert_eq!(
        bodies[0]["cwd"],
        json!(dir.path()),
        "the folder is sent: {}",
        bodies[0]
    );
    assert_eq!(bodies[0]["agentId"], "codex");
    assert_eq!(bodies[0]["projectId"], PROJECT);
    assert!(
        bodies[1].get("cwd").is_none(),
        "no folder means no `cwd` key at all: {}",
        bodies[1]
    );
    let sessions = fx.client.list_acp_sessions().await.expect("sessions");
    let listed = |cwd: Option<&std::path::Path>| {
        sessions
            .iter()
            .filter(|session| session.workspace.as_deref() == cwd.and_then(|p| p.to_str()))
            .count()
    };
    assert_eq!(
        listed(Some(dir.path())),
        1,
        "the owner records the folder on the session"
    );
    assert_eq!(listed(None), 1);
}

#[tokio::test]
async fn the_owner_refuses_a_relative_or_missing_folder_with_workspace_unavailable() {
    let fx = Fixture::start().await;
    let (key, _, _) = fx.thread("agent thread").await;
    let project = ProjectId::new(PROJECT);
    let missing = std::env::temp_dir().join(format!("no-such-dir-{}", uuid::Uuid::new_v4()));
    for folder in [std::path::Path::new("relative/dir"), missing.as_path()] {
        let error = AcpSessionBroker::default()
            .ensure(&fx.client, &key, "codex", &project, Some(folder), None)
            .await
            .expect_err("refused");
        match error {
            TheoremChatError::Problem { code, status, .. } => {
                assert_eq!(code, "workspace_unavailable", "{folder:?}");
                assert_eq!(status, 422);
            }
            other => panic!("expected an owner problem, got {other:?}"),
        }
    }
    assert_eq!(fx.server.acp_session_posts(), 0, "nothing was started");
}
