//! A real Codex turn through the desktop's own client against a running
//! Theorem node in local-host ACP mode. Ignored by default; run with
//! `THEOREM_LIVE_URL`, `THEOREM_LIVE_TOKEN` and `THEOREM_LIVE_PROJECT` set, and optionally
//! `THEOREM_LIVE_FOLDER` (a folder inside the node's `THEOREM_ACP_LOCAL_ROOTS`) as the thread's folder:
//! `cargo test --locked -p platinum-theorem --test live_acp -- --ignored --nocapture`.

use platinum_core::connections::{AcpTurnBinding, TurnAdmission};
use platinum_core::drafts::{ExecutionPermissionMode, ReasoningEffort};
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, ModelId, ProjectId, RunId, ScopedThreadKey, ThreadId,
};
use platinum_theorem::acp::AcpSessionBroker;
use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig};
use std::time::{Duration, Instant};

fn live(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is required for the live test"))
}

#[tokio::test]
#[ignore = "needs a running Theorem node with a signed-in Codex"]
async fn a_real_codex_turn_runs_through_the_desktop_client() {
    let (url, token, project) = (
        live("THEOREM_LIVE_URL"),
        live("THEOREM_LIVE_TOKEN"),
        ProjectId::new(live("THEOREM_LIVE_PROJECT")),
    );
    let env = EnvironmentId::new("live");
    let client =
        TheoremChatClient::new(TheoremChatConfig::new(env.clone(), url, token)).expect("client");
    let boot = client.bootstrap().await.expect("bootstrap");

    let agents = client.list_acp_agents().await.expect("agents");
    let codex = agents
        .iter()
        .find(|a| a.agent_id == "codex")
        .expect("codex listed");
    assert!(
        codex.available,
        "codex unavailable: {:?}",
        codex.unavailable_reason
    );

    let created = client
        .create_thread(
            &project,
            "desktop live proof",
            &IdempotencyKey::new(format!("live-{}", uuid::Uuid::new_v4())),
        )
        .await
        .expect("thread");
    let key = ScopedThreadKey::new(env, ThreadId::new(created.record.thread_id.clone()));
    // The thread's folder, as the desktop sends it: canonical, as admitting a root makes it.
    let folder = std::env::var("THEOREM_LIVE_FOLDER")
        .ok()
        .map(|f| std::fs::canonicalize(f).expect("THEOREM_LIVE_FOLDER exists"));
    let session = AcpSessionBroker::default()
        .ensure(&client, &key, "codex", &project, folder.as_deref(), None)
        .await
        .expect("session");

    let admission = TurnAdmission {
        thread_key: key.clone(),
        idempotency_key: format!("live-{}", uuid::Uuid::new_v4()),
        branch_id: created.record.selected_branch_id.clone(),
        prompt_text: "Run exactly these two shell commands in your working directory and \
            report each output verbatim on its own line: `pwd` and \
            `python3 -c 'print(sum(i*i for i in range(1, 25)))'`. Do not run anything else."
            .into(),
        expected_revision: created.record.revision,
        account_id: AccountId::new(boot.principal_id.clone()),
        model_id: ModelId::new("theorem/default"),
        effort: ReasoningEffort::Medium,
        permission_mode: ExecutionPermissionMode::Supervised,
        context_receipts: Vec::new(),
        upload_ids: Vec::new(),
        acp: Some(AcpTurnBinding {
            agent_id: "codex".into(),
            session_id: session.session_id.clone(),
            workspace_id: session.workspace_id.clone(),
        }),
    };
    let sent = client.send_turn(&admission).await;
    let close = || async {
        client
            .close_acp_session(
                &session.session_id,
                &IdempotencyKey::new(format!("close-{}", session.session_id)),
            )
            .await
    };
    let sent = match sent {
        Ok(sent) => sent,
        Err(error) => {
            let _ = close().await;
            panic!("turn admitted: {error:?}");
        }
    };
    let run = RunId::new(sent.run.run_id.clone());

    let started = Instant::now();
    let (mut after, mut events) = (0, Vec::new());
    loop {
        let snapshot = client
            .get_run_snapshot(&run, after, 500)
            .await
            .expect("snapshot");
        after = snapshot.next_after_seq;
        events.extend(snapshot.events);
        if snapshot.terminal {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(600),
            "run did not settle"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    // The owner settles the session's run binding just after the run reads
    // terminal; a close inside that window is `chat_acp_session_in_use`.
    let mut closed = close().await;
    for _ in 0..20 {
        match &closed {
            Err(platinum_theorem::chat_client::TheoremChatError::Problem { code, .. })
                if code == "chat_acp_session_in_use" =>
            {
                tokio::time::sleep(Duration::from_millis(500)).await;
                closed = close().await;
            }
            _ => break,
        }
    }
    let runtime = events
        .iter()
        .find(|e| e.source_event_type == "RUN.CREATED")
        .map(|e| e.payload["scope"]["acp_runtime"].clone())
        .expect("RUN.CREATED");
    assert_eq!(runtime["runtime"], "codex", "{runtime}");
    let text: String = events
        .iter()
        .filter_map(|e| {
            let part = &e.payload["part"];
            (part["type"] == "text" && part["status"] == "complete")
                .then(|| part["text"].as_str().unwrap_or_default().to_string())
        })
        .collect();
    println!("runtime: {runtime}\nanswer:\n{text}");
    assert!(!text.trim().is_empty(), "no completed answer text");
    // Only a real command run reports this sum; the directory is the session's own.
    assert!(text.contains("4900"), "no computed output in: {text}");
    let workspace = runtime["workspace"].as_str().expect("bound workspace");
    assert!(
        text.contains(workspace),
        "pwd is not the bound workspace {workspace}: {text}"
    );
    if let Some(folder) = &folder {
        assert_eq!(
            workspace,
            folder.to_str().expect("utf-8 folder"),
            "the session did not run in the thread's folder"
        );
    }
    closed.expect("session closed");
}
