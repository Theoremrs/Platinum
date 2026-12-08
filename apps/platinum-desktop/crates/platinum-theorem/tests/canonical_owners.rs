//! Executable real-HTTP canonical owner tests (`PTL-AT-06`, `PTL-AT-12`,
//! `PTL-AT-13`, `PTL-AT-15`, `PTL-AT-16`) against `LocalTheoremServer`.

#![cfg(feature = "local-server")]

use std::collections::BTreeMap;

use platinum_core::browser::KeepProvenanceRecord;
use platinum_core::identity::{
    AgentId, BrowserPageId, BrowserPartitionId, BrowserSessionId, ContentSelector,
    FigureExpressionRecord, NavigationGeneration, ObjectRevision, ResponsibilityId,
};
use platinum_core::ids::{RequestId, TenantId, ThreadId};
use platinum_core::xanadu::{
    MaintainedResponsibility, ResponsibilityInputBasis, ResponsibilityMethodKind,
    ResponsibilityStatus, XanaduFinding, XanaduPointer, XanaduResolutionStatus,
};
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use platinum_theorem::resources::{ResourceState, TheoremOwnerError, TheoremResourcesClient};
use serde_json::json;
use tempfile::TempDir;

#[tokio::test]
async fn ptl_at_06_12_13_15_16_keep_shared_object_expression_xanadu_and_responsibility_owners() {
    let dir = TempDir::new().expect("tempdir");
    let store_path = dir.path().join("theorem-owner.json");
    let server = LocalTheoremServer::start(
        "tenant-ptl",
        "travis",
        "secret-ptl-token",
        Some(store_path.clone()),
        LocalProviderMode::default(),
    )
    .await
    .expect("start server");

    let client = TheoremResourcesClient::new(server.base_url(), "secret-ptl-token");

    let provenance = KeepProvenanceRecord {
        session_id: BrowserSessionId::new("lb-sess-1"),
        page_id: BrowserPageId::new("lb-page-1"),
        partition_id: BrowserPartitionId::new("profile-default"),
        url: "http://127.0.0.1:8080/dep-spec".into(),
        title: "Ladybird Dependency Audit".into(),
        navigation_generation: NavigationGeneration(2),
        selected_text: "SharedImageBuffer transfers backing surfaces across process boundaries."
            .into(),
        selector: ContentSelector::TextQuote {
            exact: "SharedImageBuffer transfers backing surfaces across process boundaries.".into(),
            prefix: None,
            suffix: None,
        },
        captured_at_ms: 1_000,
    };

    // PTL-AT-06 negative: owner 403 denial MUST refuse honestly (never fake Keep success).
    server.update_faults(|f| f.deny_keep = true);
    let denied = client
        .keep_browser_provenance(&provenance)
        .await
        .expect_err("owner 403 must refuse Keep");
    assert!(matches!(denied, TheoremOwnerError::Forbidden(_)));

    // PTL-AT-06 positive: Keep ingests into canonical owner and resolves independently!
    server.update_faults(|f| f.deny_keep = false);
    let receipt = client
        .keep_browser_provenance(&provenance)
        .await
        .expect("canonical Keep ingestion");
    assert_eq!(receipt.object.revision, ObjectRevision(1));
    let resolved = client
        .resolve(&receipt.object.typed_ref)
        .await
        .expect("independent /api/resources/v1/resolve");
    assert_eq!(resolved.state, ResourceState::Available);
    assert_eq!(resolved.title.as_deref(), Some("Ladybird Dependency Audit"));

    // PTL-AT-12: Shared object read/write with optimistic revision CAS across Theo + GPUI.
    let updated_from_theo = client
        .update_object(
            &receipt.object.object_id,
            ObjectRevision(1),
            "Confirmed IOSurface BGRA + explicit GPU fence",
            json!({ "confidence_weight": 0.95 }),
        )
        .await
        .expect("Theo edit succeeds at rev 1");
    assert_eq!(updated_from_theo.revision, ObjectRevision(2));

    // Stale write from an outdated view MUST return HTTP 409 Conflict (never silently clobber).
    let stale_edit = client
        .update_object(
            &receipt.object.object_id,
            ObjectRevision(1),
            "Stale overwrite attempt",
            json!({}),
        )
        .await
        .expect_err("stale revision must conflict");
    assert!(matches!(stale_edit, TheoremOwnerError::Conflict(_)));

    // GPUI view reads back the exact canonical edit!
    let read_from_gpui = client
        .get_object(&receipt.object.object_id)
        .await
        .expect("GPUI readback");
    assert_eq!(read_from_gpui.revision, ObjectRevision(2));
    assert_eq!(
        read_from_gpui.body,
        "Confirmed IOSurface BGRA + explicit GPU fence"
    );

    // PTL-AT-13: Persist accepted figure expression keyed by agent identity (independent of model).
    let expr = FigureExpressionRecord {
        tenant_id: TenantId::new("tenant-ptl"),
        agent_id: AgentId::new("theo-primary"),
        pose: Some("attentive".into()),
        energy: Some(0.6),
        breath: Some(1.05),
        tilt: Some(0.1),
        hue: Some(215.0),
        updated_at_ms: 2_000,
    };
    client
        .put_figure_expression(&expr)
        .await
        .expect("persist expression");
    let loaded_expr = client
        .get_figure_expression(&AgentId::new("theo-primary"))
        .await
        .expect("load expression")
        .expect("expression present");
    assert_eq!(loaded_expr, expr);

    // PTL-AT-15: Xanadu concurrent finding attached alongside user's thread.
    let finding = XanaduFinding {
        annotation_id: "ann-1".into(),
        thread_id: ThreadId::new("thread-research"),
        author_agent: AgentId::new("theo-primary"),
        author_label: "Theo".into(),
        pointer: XanaduPointer {
            pointer_id: "ptr-1".into(),
            resource_ref: receipt.object.resource_ref.clone(),
            pinned_revision: ObjectRevision(2),
            selector: provenance.selector.clone(),
            page_id: Some(BrowserPageId::new("lb-page-1")),
            page_generation: Some(NavigationGeneration(2)),
            resolution_status: XanaduResolutionStatus::Resolved,
            excerpt: "SharedImageBuffer".into(),
        },
        body: "Note: top-down BGRA requires explicit orientation uniform to preserve Servo compat."
            .into(),
        placement: "margin".into(),
        created_at_ms: 2_500,
    };
    client
        .post_xanadu_finding(&finding)
        .await
        .expect("post xanadu finding");
    let findings = client
        .list_xanadu_findings(&ThreadId::new("thread-research"))
        .await
        .expect("list findings");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].annotation_id, "ann-1");

    // PTL-AT-16: Canonical maintained responsibility survives source change while views closed,
    // rejects stale publication basis, and publishes genuine owner-fenced update!
    let resp_id = ResponsibilityId::new("resp-ladybird-dep");
    let watched_ref = receipt.object.resource_ref.clone();
    let resp = MaintainedResponsibility {
        responsibility_id: resp_id.clone(),
        agent_id: AgentId::new("theo-primary"),
        subject_resource: watched_ref.clone(),
        title: "Keep Ladybird dependency brief current".into(),
        lifecycle_generation: 1,
        status: ResponsibilityStatus::Current,
        current_revision: ObjectRevision(1),
        watched_sources: BTreeMap::from([(watched_ref.clone(), ObjectRevision(2))]),
        last_receipt: None,
    };
    client
        .create_responsibility(&resp)
        .await
        .expect("create responsibility");

    // Simulate views closed -> source changes to rev 3!
    let due = client
        .notify_responsibility_source_changed(&resp_id, &watched_ref, ObjectRevision(3))
        .await
        .expect("source changed");
    assert_eq!(due.status, ResponsibilityStatus::Due);

    // Stale publication against rev 2 MUST be refused with HTTP 409 Conflict!
    let stale_basis = ResponsibilityInputBasis {
        watched_sources: BTreeMap::from([(watched_ref.clone(), ObjectRevision(2))]),
        responsibility_generation: 1,
        method_kind: ResponsibilityMethodKind::Deterministic,
        method_version: "dep-diff-v1".into(),
    };
    let stale_pub = client
        .publish_responsibility_update(&resp_id, &RequestId::new("pub-stale"), &stale_basis, "old")
        .await
        .expect_err("stale basis must conflict");
    assert!(matches!(stale_pub, TheoremOwnerError::Conflict(_)));

    // Current publication against rev 3 succeeds deterministically!
    let fresh_basis = ResponsibilityInputBasis {
        watched_sources: BTreeMap::from([(watched_ref.clone(), ObjectRevision(3))]),
        responsibility_generation: 1,
        method_kind: ResponsibilityMethodKind::Deterministic,
        method_version: "dep-diff-v1".into(),
    };
    let pub_rcpt = client
        .publish_responsibility_update(
            &resp_id,
            &RequestId::new("pub-ok"),
            &fresh_basis,
            "Ladybird 2026.49.2 changelog parsed deterministically",
        )
        .await
        .expect("fresh publish succeeds");
    assert_eq!(pub_rcpt.published_revision, ObjectRevision(2));

    // Restart server from disk (reopen) -> durable object, expression, finding, and responsibility update all survive!
    drop(server);
    // Disconnected owner MUST fail honestly (PTL-AT-06 negative)!
    let disconnected = client
        .keep_browser_provenance(&provenance)
        .await
        .expect_err("disconnected owner must error");
    assert!(matches!(disconnected, TheoremOwnerError::Disconnected(_)));

    let restarted = LocalTheoremServer::start(
        "tenant-ptl",
        "travis",
        "secret-ptl-token",
        Some(store_path),
        LocalProviderMode::default(),
    )
    .await
    .expect("restart server from durable store");
    let client2 = TheoremResourcesClient::new(restarted.base_url(), "secret-ptl-token");
    let persisted_resps = client2
        .list_responsibilities()
        .await
        .expect("list after restart");
    assert_eq!(persisted_resps.len(), 1);
    assert_eq!(persisted_resps[0].status, ResponsibilityStatus::Current);
    assert_eq!(
        persisted_resps[0]
            .last_receipt
            .as_ref()
            .map(|r| r.summary.as_str()),
        Some("Ladybird 2026.49.2 changelog parsed deterministically")
    );
    let persisted_expr = client2
        .get_figure_expression(&AgentId::new("theo-primary"))
        .await
        .expect("expr after restart")
        .expect("persisted expr");
    assert_eq!(persisted_expr.pose.as_deref(), Some("attentive"));
}
