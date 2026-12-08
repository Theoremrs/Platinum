//! Wire reconciliation and live HTTP integration tests against Theorem `origin/main`
//! (`/api/chat/v1/*`, `/api/resources/v1/*` PR #1203, `/api/xanadu/v1/*` PR #1295).

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use platinum_core::ids::{EnvironmentId, IdempotencyKey, ProjectId, ThreadId};
use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig, WireThreadView};
use platinum_theorem::resources::{
    RESOURCE_REFERENCE_CONTRACT, ResourceState, TheoremOwnerError, TheoremResourceLocation,
    TheoremResourcesClient, TheoremXanaduActor, TheoremXanaduActorKind, TheoremXanaduBody,
    TheoremXanaduCreate, TheoremXanaduLifecycle, TheoremXanaduLineageCreate,
    TheoremXanaduOriginClaim, TheoremXanaduTarget, TheoremXanaduVisibility, TypedResourceRef,
    XANADU_CONTRACT,
};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_loopback_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

#[test]
fn theorem_origin_main_wire_dtos_serialize_with_exact_contract_tags() {
    let loc = TheoremResourceLocation::live(TypedResourceRef::Conversation {
        thread_id: "thr-123".into(),
    });
    let loc_json = serde_json::to_value(&loc).expect("serialize resource location");
    assert_eq!(loc_json["resource"]["kind"], "conversation");
    assert_eq!(loc_json["resource"]["threadId"], "thr-123");

    let create = TheoremXanaduCreate {
        author: TheoremXanaduActor {
            principal_id: "owner".into(),
            kind: TheoremXanaduActorKind::Agent,
            display_name: Some("Theo".into()),
            run_id: None,
        },
        motivation: "assessing".into(),
        bodies: vec![TheoremXanaduBody::Textual {
            text: "Verified zero-copy Mach IOSurface.".into(),
            format: Some("text/plain".into()),
        }],
        targets: vec![TheoremXanaduTarget {
            location: loc,
            selector: None,
            source_state: None,
        }],
        visibility: TheoremXanaduVisibility::Tenant,
    };
    let json = serde_json::to_value(&create).expect("serialize xanadu create");
    assert_eq!(json["author"]["kind"], "agent");
    assert_eq!(json["author"]["principalId"], "owner");
    assert_eq!(json["bodies"][0]["kind"], "textual");
    assert_eq!(json["visibility"]["kind"], "tenant");

    // Verify WireThreadView decodes Theorem origin/main `figureExpression`.
    let view_json = serde_json::json!({
        "thread": {
            "threadId": "thr-1",
            "projectId": "proj-1",
            "title": "Live Theo",
            "selectedBranchId": "br-1",
            "revision": 1
        },
        "project": {
            "projectId": "proj-1",
            "title": "Platinum"
        },
        "branches": [{ "branchId": "br-1", "threadId": "thr-1" }],
        "selectedBranch": { "branchId": "br-1", "threadId": "thr-1" },
        "messages": [],
        "figureExpression": {
            "form": "boombox",
            "seed": 7
        }
    });
    let view: WireThreadView = serde_json::from_value(view_json).expect("decode WireThreadView");
    assert_eq!(
        view.figure_expression
            .as_ref()
            .and_then(|v| v.get("form"))
            .and_then(|v| v.as_str()),
        Some("boombox")
    );
}

#[tokio::test]
#[ignore = "requires PLATINUM_LIVE_THEOREM_BIN pointing to a compiled rustyred-thg-server binary"]
async fn live_theorem_origin_main_resources_xanadu_and_chat_round_trip() {
    let server_bin = std::env::var("PLATINUM_LIVE_THEOREM_BIN").expect(
        "PLATINUM_LIVE_THEOREM_BIN must be set when running live_theorem_origin_main_resources_xanadu_and_chat_round_trip",
    );

    let data_dir = tempfile::tempdir().expect("tempdir for live Theorem embedded store");
    let port = free_loopback_port();
    let base_url = format!("http://127.0.0.1:{port}");
    let token = "platinum-live-token";

    let child = Command::new(&server_bin)
        .env("RUSTY_RED_HOST", "127.0.0.1")
        .env("RUSTY_RED_PORT", port.to_string())
        .env("RUSTY_RED_MODE", "embedded")
        .env("RUSTY_RED_DATA_DIR", data_dir.path())
        .env("RUSTY_RED_DEPLOYMENT_ID", "platinum-live-test")
        .env("RUSTY_RED_REQUIRE_AUTH", "true")
        .env("RUSTY_RED_CHAT_RULE_LANE", "true")
        .env(
            "RUSTY_RED_API_TOKENS",
            format!("{token}=tenant:tenant-platinum|tenant:read|tenant:write"),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn real rustyred-thg-server");
    let _guard = ChildGuard(child);

    // Wait for live Theorem server to accept HTTP requests.
    let chat = TheoremChatClient::new(TheoremChatConfig::new(
        EnvironmentId::new("theorem-live"),
        &base_url,
        token,
    ))
    .expect("construct TheoremChatClient");

    let deadline = Instant::now() + Duration::from_secs(20);
    let bootstrap = loop {
        match chat.bootstrap().await {
            Ok(b) => break b,
            Err(err) => {
                assert!(
                    Instant::now() < deadline,
                    "live rustyred-thg-server did not become ready at {base_url}: {err}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    assert_eq!(bootstrap.tenant_id, "tenant-platinum");
    assert!(
        !bootstrap.csrf_token.is_empty(),
        "bootstrap must issue a non-empty CSRF token"
    );

    // 1. Create a real Theorem project + two chat threads and read ThreadView (with figureExpression support).
    let project_mut = chat
        .create_project("Platinum Live Witness", &IdempotencyKey::new("idem-proj-1"))
        .await
        .expect("POST /api/chat/v1/projects");
    let project_id = ProjectId::new(project_mut.record.project_id.clone());

    let thread_a = chat
        .create_thread(
            &project_id,
            "Ladybird Zero-Copy Research",
            &IdempotencyKey::new("idem-thr-a"),
        )
        .await
        .expect("POST /api/chat/v1/projects/:id/threads (A)");
    let thread_b = chat
        .create_thread(
            &project_id,
            "Derived Evidence Note",
            &IdempotencyKey::new("idem-thr-b"),
        )
        .await
        .expect("POST /api/chat/v1/projects/:id/threads (B)");

    let view_a = chat
        .get_thread(&ThreadId::new(thread_a.record.thread_id.clone()))
        .await
        .expect("GET /api/chat/v1/threads/:id");
    assert_eq!(view_a.thread.title, "Ladybird Zero-Copy Research");

    // 2. `/api/resources/v1/providers` & `/api/resources/v1/resolve` (`theorem.resource-ref/1`, PR #1203).
    let resources =
        TheoremResourcesClient::new(&base_url, token).with_csrf_token(bootstrap.csrf_token.clone());

    let catalog = resources
        .list_providers()
        .await
        .expect("GET /api/resources/v1/providers");
    assert_eq!(catalog.contract, RESOURCE_REFERENCE_CONTRACT);
    assert!(
        !catalog.providers.is_empty(),
        "live Theorem server must register built-in resource providers"
    );

    let loc_a = TheoremResourceLocation::live(TypedResourceRef::Conversation {
        thread_id: thread_a.record.thread_id.clone(),
    });
    let loc_b = TheoremResourceLocation::live(TypedResourceRef::Conversation {
        thread_id: thread_b.record.thread_id.clone(),
    });

    let resolved = resources
        .resolve_locations(std::slice::from_ref(&loc_a))
        .await
        .expect("POST /api/resources/v1/resolve");
    assert_eq!(resolved.contract, RESOURCE_REFERENCE_CONTRACT);
    assert_eq!(resolved.results.len(), 1);
    assert_eq!(resolved.results[0].state, ResourceState::Available);

    // 3. `/api/xanadu/v1/interchange/profile` (`theorem.xanadu/1`, PR #1295).
    let profile = resources
        .xanadu_interchange_profile()
        .await
        .expect("GET /api/xanadu/v1/interchange/profile");
    assert!(
        profile.is_object(),
        "expected structured W3C/PROV interchange profile object"
    );

    // 4. `POST /api/xanadu/v1/annotations` + idempotent replay verification.
    let create_req = TheoremXanaduCreate {
        author: TheoremXanaduActor {
            principal_id: bootstrap.principal_id.clone(),
            kind: TheoremXanaduActorKind::Agent,
            display_name: Some("Theo".into()),
            run_id: None,
        },
        motivation: "assessing".into(),
        bodies: vec![TheoremXanaduBody::Textual {
            text: "Live Ladybird Mach IOSurface zero-copy evidence verified.".into(),
            format: Some("text/plain".into()),
        }],
        targets: vec![TheoremXanaduTarget {
            location: loc_a.clone(),
            selector: None,
            source_state: None,
        }],
        visibility: TheoremXanaduVisibility::Tenant,
    };

    let created = resources
        .create_xanadu_annotation("idem-xan-ann-1", &create_req)
        .await
        .expect("POST /api/xanadu/v1/annotations");
    assert_eq!(created.record.schema, XANADU_CONTRACT);
    assert!(!created.receipt.reused);
    assert_eq!(created.record.revision, 1);
    assert_eq!(created.record.lifecycle, TheoremXanaduLifecycle::Active);

    // Replay same idempotency key -> reused receipt with identical annotation_id!
    let replayed = resources
        .create_xanadu_annotation("idem-xan-ann-1", &create_req)
        .await
        .expect("idempotent replay POST /api/xanadu/v1/annotations");
    assert!(replayed.receipt.reused);
    assert_eq!(replayed.record.annotation_id, created.record.annotation_id);

    // 5. `GET`, `POST /annotations/inbound`, and `GET /export/w3c`.
    let fetched = resources
        .get_xanadu_annotation(&created.record.annotation_id)
        .await
        .expect("GET /api/xanadu/v1/annotations/:id");
    assert_eq!(fetched.annotation_id, created.record.annotation_id);

    let inbound = resources
        .list_inbound_xanadu_annotations(&loc_a, false)
        .await
        .expect("POST /api/xanadu/v1/annotations/inbound");
    assert!(
        inbound
            .items
            .iter()
            .any(|a| a.annotation_id == created.record.annotation_id),
        "inbound annotations must include the newly created annotation"
    );

    let w3c = resources
        .export_xanadu_annotation_w3c(&created.record.annotation_id)
        .await
        .expect("GET /api/xanadu/v1/annotations/:id/export/w3c");
    assert!(
        w3c.get("@context").is_some() && w3c.get("type").is_some(),
        "W3C export must contain @context and type, got {w3c}"
    );

    // 6. Retract with wrong revision -> 409 Conflict; then retract with revision 1 -> Retracted!
    let stale = resources
        .retract_xanadu_annotation(
            &created.record.annotation_id,
            99,
            "idem-xan-retract-stale",
            Some("stale attempt"),
        )
        .await;
    assert!(
        matches!(stale, Err(TheoremOwnerError::Conflict(_))),
        "expected 409 Conflict on stale If-Match, got {stale:?}"
    );

    let retracted = resources
        .retract_xanadu_annotation(
            &created.record.annotation_id,
            created.record.revision,
            "idem-xan-retract-1",
            Some("superseded by v2"),
        )
        .await
        .expect("POST /api/xanadu/v1/annotations/:id/retract");
    assert!(matches!(
        retracted.record.lifecycle,
        TheoremXanaduLifecycle::Retracted { .. }
    ));

    // 7. Lineage assertion (`thread_b -> thread_a`) + DAG cycle rejection (`thread_a -> thread_b`).
    let actor = TheoremXanaduActor {
        principal_id: bootstrap.principal_id.clone(),
        kind: TheoremXanaduActorKind::Agent,
        display_name: Some("Theo".into()),
        run_id: None,
    };
    let lineage_ok = resources
        .assert_xanadu_lineage(
            "idem-xan-lin-1",
            &[TheoremXanaduLineageCreate {
                from: loc_b.clone(),
                to: loc_a.clone(),
                relation: "recorded_derivation".into(),
                asserting_actor: actor.clone(),
                activity_id: None,
                evidence: Some("Derived evidence note from Ladybird research thread".into()),
                origin_claim: TheoremXanaduOriginClaim::Internal,
                visibility: TheoremXanaduVisibility::Tenant,
            }],
        )
        .await
        .expect("POST /api/xanadu/v1/lineage/assert");
    assert!(lineage_ok.is_object() || lineage_ok.is_array());

    let cycle_err = resources
        .assert_xanadu_lineage(
            "idem-xan-lin-cycle",
            &[TheoremXanaduLineageCreate {
                from: loc_a,
                to: loc_b,
                relation: "recorded_derivation".into(),
                asserting_actor: actor,
                activity_id: None,
                evidence: Some("Illegal circular derivation".into()),
                origin_claim: TheoremXanaduOriginClaim::Internal,
                visibility: TheoremXanaduVisibility::Tenant,
            }],
        )
        .await;
    assert!(
        matches!(cycle_err, Err(TheoremOwnerError::Http { status: 422, .. })),
        "Theorem must reject immutable derivation cycle with 422, got {cycle_err:?}"
    );
}
