//! PL-AT-01, PL-AT-07 and PL-AT-09 over HTTP through Platinum's own client: the Lab's
//! Pattern Language calls, against a running Theorem server rather than the local stand-in.
//!
//! Ignored by default. Run it against a server you started, for example the step 5
//! witness server, with:
//!
//! ```text
//! PLATINUM_PL_LIVE_URL=http://127.0.0.1:PORT \
//! PLATINUM_PL_LIVE_TOKEN_FILE=/path/to/api-token \
//! PLATINUM_PL_LIVE_CAPTURE=/path/to/capture.png \
//! PLATINUM_PL_LIVE_SELECTION=x,y,width,height \
//! PLATINUM_PL_LIVE_APPROVAL_FILE=/path/to/approval-token \
//! cargo test --locked -p platinum-theorem --test live_pattern_language -- --ignored --nocapture
//! ```
//!
//! Tokens are read from files so they never appear in a command line or in this test's
//! output. Without `PLATINUM_PL_LIVE_APPROVAL_FILE` the test stops after proposing the
//! activation. With it, the user's signed session token approves the proposal through
//! the approval owner's `agency_approve` and the client activates the revision.

use std::time::{SystemTime, UNIX_EPOCH};

use platinum_core::design::dl;
use platinum_core::design_capture::{CaptureRect, crop_png};
use platinum_core::ids::EnvironmentId;
use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig};
use platinum_theorem::pattern_language::{
    ActivationTarget, Approval, Capture, PatternLanguageClient, PatternRef,
};
use serde_json::json;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name} (see this file's header)"))
}

fn read_secret(var: &str) -> String {
    let path = env(var);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {var} at {path}: {e}"))
        .trim()
        .to_owned()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_millis() as i64
}

#[tokio::test]
#[ignore = "needs a running Theorem server; see the file header"]
async fn pl_at_01_07_09_the_labs_calls_reach_a_running_theorem_over_http() {
    let base_url = env("PLATINUM_PL_LIVE_URL");
    let token = read_secret("PLATINUM_PL_LIVE_TOKEN_FILE");
    let chat = TheoremChatClient::new(TheoremChatConfig::new(
        EnvironmentId::new("pl-live"),
        base_url.clone(),
        token,
    ))
    .expect("client");
    let client = PatternLanguageClient::new(chat.clone());

    // What the Lab sends: the selection, cropped and re-encoded on this Mac.
    let png = std::fs::read(env("PLATINUM_PL_LIVE_CAPTURE")).expect("read the capture");
    let parts: Vec<u32> = env("PLATINUM_PL_LIVE_SELECTION")
        .split(',')
        .map(|p| p.trim().parse().expect("selection is x,y,width,height"))
        .collect();
    let rect = CaptureRect {
        x: parts[0],
        y: parts[1],
        width: parts[2],
        height: parts[3],
    };
    let crop = crop_png(&png, rect).expect("crop the selection");
    println!(
        "server {base_url}: sending {} x {} px ({} bytes) of {} x {}",
        rect.width,
        rect.height,
        crop.png.len(),
        crop.source.width,
        crop.source.height
    );

    let before = client
        .scope_state("workbench")
        .await
        .expect("inspect the workbench scope");
    println!(
        "inspect workbench: selection {:?}",
        before.result.selection.as_ref().map(|s| &s.revision_id)
    );

    let imported = client
        .import_capture(&Capture {
            png: &crop.png,
            selection: None,
            view: "composer".into(),
            scale: 1.0,
            scheme: dl::palette::Scheme::Light,
            role: Some(dl::Role::Composer),
            extractor_version: "platinum-live-test/1".into(),
            title: Some("platinum live capture".into()),
        })
        .await
        .expect("import_evidence");
    assert!(!imported.result.evidence_id.is_empty());
    assert_eq!(imported.receipt.operation, "import_evidence");
    println!(
        "import_evidence: {} (already present {}), receipt writes {}",
        imported.result.evidence_id,
        imported.result.already_present,
        imported.receipt.writes.len()
    );

    let run = client
        .infer(
            std::slice::from_ref(&imported.result.evidence_id),
            "Design Lab composer",
            Some(dl::Role::Composer),
        )
        .await
        .expect("infer")
        .result;
    assert_eq!(
        run.recipe.program_id().expect("the inferred recipe hashes"),
        run.program_id,
        "the program id names the recipe the client decoded"
    );
    println!(
        "infer: run {} program {} with {} estimates and {} alternatives",
        run.run_node_id,
        run.program_id,
        run.estimates.len(),
        run.alternatives.len()
    );

    let name = format!("platinum live {}", now_ms());
    let published = client
        .publish(&name, &run.recipe, None)
        .await
        .expect("publish")
        .result;
    assert!(!published.active, "publishing never activates");
    let program = client
        .revision_program(&published.revision_id)
        .await
        .expect("generate from the revision")
        .result;
    // The service stores the recipe under the revision's name; the program id does not
    // depend on the name, so it and every other field read back unchanged.
    assert_eq!(program.recipe.name, name);
    assert_eq!(
        program.program_id, run.program_id,
        "the revision holds the inferred program"
    );
    let mut renamed = run.recipe.clone();
    renamed.name = name.clone();
    assert_eq!(
        program.recipe, renamed,
        "the revision reads back the published recipe"
    );
    println!(
        "publish: {} reads back program {}",
        published.revision_id, program.program_id
    );

    // PL-AT-07: a starter by id and a pattern the Lab holds, sent whole, composed in order.
    let corners = dl::pattern::starter("related-corners").expect("starter");
    let raised = dl::pattern::starter("raised-functional-surface").expect("starter");
    let pattern_id = format!("platinum-live-{}", now_ms());
    let composed = client
        .compose(
            &pattern_id,
            "Platinum live pair",
            "Rows and the composer of one workspace.",
            &[
                PatternRef::Starter {
                    id: corners.id.clone(),
                },
                PatternRef::Inline {
                    pattern: Box::new(raised.clone()),
                },
            ],
        )
        .await
        .expect("compose");
    let expected = dl::pattern::Pattern::compose(
        &pattern_id,
        "Platinum live pair",
        "Rows and the composer of one workspace.",
        &[&corners, &raised],
        &dl::Limits::default(),
    )
    .expect("compose here");
    let result = &composed.result;
    assert_eq!(
        result.pattern, expected,
        "the service composes what the design language composes"
    );
    assert_eq!(result.content_id, expected.content_id().expect("hash"));
    assert_eq!(
        result.depends_on,
        vec![
            (corners.id.clone(), corners.content_id().expect("hash")),
            (raised.id.clone(), raised.content_id().expect("hash")),
        ],
        "the exact versions composed, in order"
    );
    assert_eq!(
        result.params,
        expected.params.keys().cloned().collect::<Vec<_>>()
    );
    assert!(
        result
            .node_id
            .ends_with(&format!("{pattern_id}@{}", result.content_id)),
        "{}",
        result.node_id
    );
    assert!(
        composed.receipt.writes.contains(&result.node_id)
            && composed.receipt.writes.contains(&result.head_node_id),
        "the receipt names the pattern and its head: {:?}",
        composed.receipt.writes
    );
    println!(
        "compose: {} as {} from {:?}; params {:?}",
        result.node_id, result.content_id, result.depends_on, result.params
    );

    let target = ActivationTarget::Revision(published.revision_id.clone());
    let base = before
        .result
        .selection
        .as_ref()
        .and_then(|s| s.revision_id.clone());
    let nonce = format!("platinum-live-{}", now_ms());
    let expires_at_ms = now_ms() + 30 * 60 * 1000;
    let proposed = client
        .propose_activation("workbench", &target, base.as_deref(), &nonce, expires_at_ms)
        .await
        .expect("propose_activation")
        .result;
    println!(
        "propose_activation: binding {} approval request {}",
        proposed.binding_id, proposed.approval_request_id
    );

    let Ok(approval_path) = std::env::var("PLATINUM_PL_LIVE_APPROVAL_FILE") else {
        println!("no approval token given: stopping before activation");
        return;
    };
    let signature = std::fs::read_to_string(&approval_path)
        .expect("read the approval token")
        .trim()
        .to_owned();
    let approved = chat
        .call_native_tool(
            "agency_approve",
            &json!({
                "proposal_id": proposed.approval_request_id,
                "user_signature_ref": signature,
                "expires_at_ms": expires_at_ms,
            }),
        )
        .await
        .expect("agency_approve over the native door");
    assert!(
        approved.ok,
        "agency_approve refused: {:?}",
        approved.refusal.map(|r| (r.code, r.message))
    );
    let approval_receipt_id = approved
        .result
        .as_ref()
        .and_then(|r| r.get("approval_receipt_id"))
        .and_then(|v| v.as_str())
        .expect("approval_receipt_id")
        .to_owned();

    let activation = client
        .activate(
            "workbench",
            &target,
            base.as_deref(),
            &Approval {
                approval_receipt_id,
                nonce,
                expires_at_ms,
            },
        )
        .await
        .expect("activate")
        .result;
    assert_eq!(
        activation.receipt.revision_id.as_deref(),
        Some(published.revision_id.as_str())
    );
    let reading = client
        .read_receipt(&activation.receipt.receipt_id)
        .await
        .expect("read_receipt")
        .result;
    assert!(reading.current_is_this_receipt);
    let after = client
        .scope_state("workbench")
        .await
        .expect("inspect after")
        .result;
    assert_eq!(
        after.selection.and_then(|s| s.revision_id),
        Some(published.revision_id.clone()),
        "the workbench scope now selects the published revision"
    );
    println!(
        "activate: receipt {} approved by {}; the workbench selects {}",
        activation.receipt.receipt_id, activation.receipt.approved_by, published.revision_id
    );
}
