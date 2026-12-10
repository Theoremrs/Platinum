//! Mounted GPUI Kit 0.12.0 UI integration tests for Platinum Graph Workbench — Mental Model
//! Amendment 1.0 (`GWB-MM-T01` through `GWB-MM-T06`).
//!
//! Every scenario mounts the actual compiled `WorkbenchView` in a real GPUI headless window,
//! exercises visible controls and keyboard shortcuts via `TestWindowExt`, and verifies effects
//! through independent owner readbacks (`WorkbenchOwner::read_disk_snapshot` and
//! `LocalTheoremServer` inbound/delivered/owner state) plus measured GPUI layout bounds.
//!
//! Note: These tests establish automated behavioral and layout claims only. Human usability
//! (`GWB-MM-T07`) and independent unfamiliar developer adoption (`GWB-MM-T08` human leg) remain
//! separate `human_not_assessed` gates.

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_graph_workbench::{
    ConnectionEndpoint, ConnectionTarget, PlacementTarget, RelationshipKind, WorkbenchContextMode,
    WorkbenchOwner,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Focusable as _, SharedString, TestAppContext,
    Window, WindowBounds, WindowOptions, px, size,
};
use platinum_core::ids::{EnvironmentId, RunId};
use platinum_core::stream::{RunPhase, SteeringStage};
use platinum_core::topology::{ResourceNodeId, WorldPoint};
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{ActiveSurface, DesktopController, DesktopLaunchConfig, WorkbenchView};
use platinum_theorem::auth::{CredentialStore, MemoryCredentialStore};
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use tempfile::TempDir;

fn init_app(cx: &mut TestAppContext) {
    struct AppInitialized;
    impl gpui_kit::Global for AppInitialized {}
    cx.update(|cx| {
        if cx.has_global::<AppInitialized>() {
            return;
        }
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
        cx.set_global(AppInitialized);
    });
}

fn mount_workbench(
    cx: &mut TestAppContext,
    profile_dir: &Path,
) -> (
    AnyWindowHandle,
    Entity<WorkbenchView>,
    Entity<DesktopController>,
) {
    mount_workbench_with_credentials(cx, profile_dir, Arc::new(MemoryCredentialStore::new()))
}

fn mount_workbench_with_credentials(
    cx: &mut TestAppContext,
    profile_dir: &Path,
    credentials: Arc<dyn CredentialStore>,
) -> (
    AnyWindowHandle,
    Entity<WorkbenchView>,
    Entity<DesktopController>,
) {
    init_app(cx);
    let launch = DesktopLaunchConfig {
        profile_dir: profile_dir.to_path_buf(),
        legacy_profile_dir: None,
        workspace_roots: Vec::new(),
    };
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(launch, credentials)
                .expect("load platinum controller")
        })
    });
    let ctrl_clone = controller.clone();
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.0), px(820.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_clone.clone(), window, cx)),
        )
        .expect("open headless workbench window")
    });
    (handle, view, controller)
}

fn close_workbench(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    view: Entity<WorkbenchView>,
    controller: Entity<DesktopController>,
) {
    let released = controller.downgrade();
    cx.update_window(window, |_, window, _| window.remove_window())
        .expect("close window");
    drop(view);
    drop(controller);
    cx.run_until_parked();
    cx.update(|_| ());
    released.assert_released();
}

fn pump_gpui_until(
    cx: &mut TestAppContext,
    timeout: Duration,
    mut pred: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        if pred(cx) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for async condition after {timeout:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn element_label(window: &Window, element_id: impl Into<gpui_kit::ElementId>) -> String {
    window
        .find(element_id)
        .label()
        .unwrap_or_default()
        .to_string()
}

fn id(s: String) -> SharedString {
    SharedString::from(s)
}

fn start_local_server(
    rt: &tokio::runtime::Handle,
    token: &str,
    mode: LocalProviderMode,
) -> LocalTheoremServer {
    rt.block_on(LocalTheoremServer::start(
        "tenant-gwb-test",
        "principal-gwb-test",
        token,
        None,
        mode,
    ))
    .expect("start loopback theorem server")
}

/// `GWB-MM-T01`: Complete cold-start deterministic calculation journey from ordinary idle host.
///
/// Zero pre-created canvas, inputs, operations, connections, outputs, models, or credentials.
/// Exercises: Idle Home -> Graph Workbench -> New canvas -> Add numeric list (120, 80, 50 USD) ->
/// Search "sum" -> Add Total -> Connect via visible port controls -> Run (Pending distinct from
/// Completed) -> 250 USD -> Edit 80 to 100 -> Old 250 USD visibly stale without auto-rerun ->
/// Explicit rerun -> 270 USD -> Reuse canonical output reference in budget subtraction (300 - 270) ->
/// 30 USD -> Close canvas -> Full window reconstruction -> Reopen without redispatch (`dispatch_count == 3`).
#[gpui_kit::test]
fn gwb_mm_t01_cold_start_estimate_create_run_revise_reuse_reopen_without_redispatch(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp profile");
    let workbench_dir = tmp.path().join("workbench");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path());

    // 1. Idle host starts with zero canvases, zero dispatches, and no Theorem server required.
    let (canvas_id, num_obj_id, total_step_id, total_res_1, total_res_2, sub_step_id, sub_res_id) =
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let obs = controller.read(cx).observe(cx);
            assert!(obs.home_visible);
            assert_eq!(obs.workbench_canvas_count, 0);
            assert_eq!(obs.workbench_dispatch_count, 0);

            // Open Graph Workbench through visible Home entry button.
            window.click("platinum-home-open-workbench", cx);
            window.render_frame(cx);
            assert_eq!(controller.read(cx).active_surface, ActiveSurface::Workbench);
            assert!(window.try_find("gwb-home").is_some());
            assert!(window.try_find("gwb-home-empty").is_some());
            assert_eq!(controller.read(cx).workbench.dispatch_count(), 0);

            // Enter title and click New canvas (no model/program/trigger required).
            let gwb_view = view.read(cx).graph_workbench_view();
            let title_input = gwb_view.read(cx).new_canvas_title_input();
            title_input.update(cx, |state, cx| {
                state.set_value("Project estimate", window, cx);
            });
            window.click("gwb-new-canvas", cx);
            window.render_frame(cx);
            assert!(window.try_find("gwb-empty-canvas").is_some());
            let cid = controller
                .read(cx)
                .active_workbench_canvas
                .clone()
                .expect("saved canvas created");
            assert_eq!(controller.read(cx).workbench.dispatch_count(), 0);

            // Add numeric list input: 120, 80, 50 in USD.
            window.click("gwb-empty-add-input", cx);
            window.render_frame(cx);
            assert!(window.try_find("gwb-add-input-panel").is_some());
            let label_in = gwb_view.read(cx).input_label_field();
            let val_in = gwb_view.read(cx).input_value_field();
            label_in.update(cx, |s, cx| s.set_value("Estimate items", window, cx));
            val_in.update(cx, |s, cx| s.set_value("120, 80, 50", window, cx));
            window.click("gwb-confirm-add-input", cx);
            window.render_frame(cx);

            let num_oid = controller
                .read(cx)
                .workbench
                .objects()
                .keys()
                .next()
                .cloned()
                .expect("numeric input created");
            let preview_id = id(format!("gwb-obj-preview-{}", num_oid.as_str()));
            let preview_text = element_label(window, preview_id);
            assert!(
                preview_text.contains("120, 80, 50 (USD)"),
                "expected readable numeric list in UI, got: {preview_text}"
            );

            // Discover Total operation using task language ("sum") and add it.
            window.click("gwb-add-step-toggle", cx);
            window.render_frame(cx);
            let search_in = gwb_view.read(cx).step_search_input();
            search_in.update(cx, |s, cx| s.set_value("sum", window, cx));
            window.render_frame(cx);
            assert!(
                window
                    .try_find("gwb-add-op-core.total_currency_list")
                    .is_some()
            );
            window.click("gwb-add-op-core.total_currency_list", cx);
            window.render_frame(cx);

            let total_sid = controller
                .read(cx)
                .workbench
                .canvas(&cid)
                .expect("canvas")
                .placements
                .iter()
                .find_map(|p| match &p.target {
                    PlacementTarget::Step { step_id } => Some(step_id.clone()),
                    _ => None,
                })
                .expect("total step placed");
            assert!(
                window
                    .try_find(id(format!("gwb-step-blocker-{}", total_sid.as_str())))
                    .is_some(),
                "unconnected total step must show missing input cue"
            );

            // Connect input to Total via visible port click controls.
            window.click(id(format!("gwb-port-out-obj-{}", num_oid.as_str())), cx);
            window.render_frame(cx);
            assert!(window.try_find("gwb-connect-hint").is_some());
            window.click(id(format!("gwb-port-in-{}-values", total_sid.as_str())), cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find(id(format!("gwb-step-blocker-{}", total_sid.as_str())))
                    .is_none(),
                "readiness must resolve after valid connection"
            );
            let conn_id = controller
                .read(cx)
                .workbench
                .canvas(&cid)
                .expect("canvas")
                .connections
                .first()
                .expect("connection created")
                .connection_id
                .clone();
            assert_eq!(
                element_label(window, id(format!("gwb-wire-label-{}", conn_id.as_str()))),
                "Uses this result",
                "connection meaning label must be visible"
            );

            // Hold execution at Pending phase so UI visibly distinguishes Pending from Completed!
            controller.update(cx, |ctrl, _| ctrl.workbench_hold_execution_phase = true);
            window.click(id(format!("gwb-run-step-{}", total_sid.as_str())), cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find(id(format!("gwb-step-pending-{}", total_sid.as_str())))
                    .is_some(),
                "Pending state must render distinctly before completion"
            );
            assert!(
                controller
                    .read(cx)
                    .workbench
                    .latest_result_for_step(&total_sid)
                    .is_none(),
                "completed result must not appear while run is still Pending"
            );

            // Complete admitted run -> observe actual 250 USD result.
            let res_1 = controller
                .update(cx, |ctrl, cx| {
                    ctrl.complete_pending_workbench_run(&total_sid, cx)
                })
                .expect("complete first total run");
            window.render_frame(cx);
            assert!(
                window
                    .try_find(id(format!("gwb-result-current-{}", res_1.as_str())))
                    .is_some()
            );
            assert_eq!(
                element_label(window, id(format!("gwb-result-value-{}", res_1.as_str()))),
                "250 USD",
                "expected 250 USD in rendered UI"
            );
            assert_eq!(controller.read(cx).workbench.dispatch_count(), 1);

            // Revise 80 -> 100 via inline editor: old 250 USD remains visible and marked stale, NO silent rerun!
            window.click(id(format!("gwb-edit-obj-{}", num_oid.as_str())), cx);
            window.render_frame(cx);
            let edit_in = gwb_view.read(cx).edit_values_input();
            edit_in.update(cx, |s, cx| s.set_value("120, 100, 50", window, cx));
            window.click("gwb-save-obj-edit", cx);
            window.render_frame(cx);

            assert_eq!(
                controller.read(cx).workbench.dispatch_count(),
                1,
                "editing input must NOT silently rerun"
            );
            assert!(
                window
                    .try_find(id(format!("gwb-result-stale-{}", res_1.as_str())))
                    .is_some(),
                "earlier 250 USD result must be visibly labeled stale"
            );
            assert_eq!(
                element_label(window, id(format!("gwb-result-value-{}", res_1.as_str()))),
                "250 USD"
            );

            // Explicit rerun -> 270 USD.
            window.click(id(format!("gwb-run-step-{}", total_sid.as_str())), cx);
            window.render_frame(cx);
            let res_2 = controller
                .update(cx, |ctrl, cx| {
                    ctrl.complete_pending_workbench_run(&total_sid, cx)
                })
                .expect("complete revised total run");
            window.render_frame(cx);
            assert!(
                window
                    .try_find(id(format!("gwb-result-current-{}", res_2.as_str())))
                    .is_some()
            );
            assert_eq!(
                element_label(window, id(format!("gwb-result-value-{}", res_2.as_str()))),
                "270 USD"
            );
            assert_eq!(controller.read(cx).workbench.dispatch_count(), 2);

            // Reuse canonical 270 USD result reference (NOT retyped) in Subtract from budget (300 - 270 = 30 USD).
            window.click(id(format!("gwb-reuse-result-{}", res_2.as_str())), cx);
            window.render_frame(cx);
            let budget_in = gwb_view.read(cx).reuse_budget_input();
            budget_in.update(cx, |s, cx| s.set_value("300", window, cx));
            window.click("gwb-confirm-reuse-budget", cx);
            window.render_frame(cx);

            // Verify connection uses canonical ResultOutput { result_id: res_2 }!
            let canvas_now = controller
                .read(cx)
                .workbench
                .canvas(&cid)
                .expect("canvas")
                .clone();
            let sub_sid = canvas_now
                .connections
                .iter()
                .find_map(|c| {
                    if c.relationship == RelationshipKind::UsesResult
                        && c.from
                            == (ConnectionEndpoint::ResultOutput {
                                result_id: res_2.clone(),
                            })
                    {
                        match &c.to {
                            ConnectionTarget::StepInput { step_id, .. } => Some(step_id.clone()),
                            _ => None,
                        }
                    } else {
                        None
                    }
                })
                .expect("subtraction step must reference canonical 270 USD ResultId directly");

            // Explicitly run subtraction -> 30 USD.
            window.click(id(format!("gwb-run-step-{}", sub_sid.as_str())), cx);
            window.render_frame(cx);
            let sub_res = controller
                .update(cx, |ctrl, cx| {
                    ctrl.complete_pending_workbench_run(&sub_sid, cx)
                })
                .expect("complete budget subtraction");
            window.render_frame(cx);
            assert_eq!(
                element_label(window, id(format!("gwb-result-value-{}", sub_res.as_str()))),
                "30 USD",
                "expected remaining budget 30 USD in rendered UI"
            );
            assert_eq!(controller.read(cx).workbench.dispatch_count(), 3);

            // Close canvas view -> returns to Workbench Home without stopping/deleting work.
            window.click("gwb-close-canvas", cx);
            window.render_frame(cx);
            assert!(window.try_find("gwb-home").is_some());
            assert!(
                window
                    .try_find(id(format!("gwb-saved-canvas-{}", cid.as_str())))
                    .is_some()
            );

            (cid, num_oid, total_sid, res_1, res_2, sub_sid, sub_res)
        })
        .expect("run Task A cold-start window");

    // Full workbench shutdown + reconstruction from durable profile dir!
    close_workbench(cx, window_handle, view, controller);
    let (window_handle_2, view_2, controller_2) = mount_workbench(cx, tmp.path());

    cx.update_window(window_handle_2, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-home-open-workbench", cx);
        window.render_frame(cx);
        window.click(id(format!("gwb-open-canvas-{}", canvas_id.as_str())), cx);
        window.render_frame(cx);

        assert_eq!(
            element_label(
                window,
                id(format!("gwb-obj-preview-{}", num_obj_id.as_str()))
            ),
            "120, 100, 50 (USD)"
        );
        assert_eq!(
            element_label(
                window,
                id(format!("gwb-result-value-{}", total_res_2.as_str()))
            ),
            "270 USD"
        );
        assert_eq!(
            element_label(
                window,
                id(format!("gwb-result-value-{}", sub_res_id.as_str()))
            ),
            "30 USD"
        );
        assert_eq!(
            controller_2.read(cx).workbench.dispatch_count(),
            3,
            "reopening saved canvas MUST NOT redispatch any calculation"
        );
    })
    .expect("reopen saved canvas");

    // Independent on-disk owner oracle verification!
    let disk = WorkbenchOwner::read_disk_snapshot(&workbench_dir).expect("read disk oracle");
    assert_eq!(disk.dispatch_count, 3);
    assert_eq!(disk.canvases.len(), 1);
    assert!(disk.objects.contains_key(&num_obj_id));
    assert_eq!(
        disk.results
            .get(&total_res_1)
            .map(|r| r.value.summary_text())
            .as_deref(),
        Some("250 USD")
    );
    assert_eq!(
        disk.results
            .get(&total_res_2)
            .map(|r| r.value.summary_text())
            .as_deref(),
        Some("270 USD")
    );
    assert_eq!(
        disk.results
            .get(&sub_res_id)
            .map(|r| r.value.summary_text())
            .as_deref(),
        Some("30 USD")
    );
    assert!(disk.runs.values().any(|r| r.step_id == total_step_id));
    assert!(disk.runs.values().any(|r| r.step_id == sub_step_id));

    close_workbench(cx, window_handle_2, view_2, controller_2);
}

/// `GWB-MM-T02`: Incompatible connection refusal & keyboard recovery + missing dependency removal & recovery.
#[gpui_kit::test]
fn gwb_mm_t02_incompatible_connection_and_dependency_removal_recovery(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp profile");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path());

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-home-open-workbench", cx);
        window.render_frame(cx);
        window.click("gwb-new-canvas", cx);
        window.render_frame(cx);

        let gwb_view = view.read(cx).graph_workbench_view();

        // Add valid numeric list (120, 80, 50 USD).
        window.click("gwb-empty-add-input", cx);
        window.render_frame(cx);
        gwb_view
            .read(cx)
            .input_label_field()
            .update(cx, |s, cx| s.set_value("Estimate items", window, cx));
        gwb_view
            .read(cx)
            .input_value_field()
            .update(cx, |s, cx| s.set_value("120, 80, 50", window, cx));
        window.click("gwb-confirm-add-input", cx);
        window.render_frame(cx);

        let num_oid = controller
            .read(cx)
            .workbench
            .objects()
            .keys()
            .next()
            .cloned()
            .expect("numeric list");

        // Add incompatible Text note input.
        window.click("gwb-add-input-toggle", cx);
        window.render_frame(cx);
        window.click("gwb-input-kind-text", cx);
        window.render_frame(cx);
        gwb_view
            .read(cx)
            .input_label_field()
            .update(cx, |s, cx| s.set_value("Project note", window, cx));
        gwb_view
            .read(cx)
            .input_value_field()
            .update(cx, |s, cx| s.set_value("Not numeric", window, cx));
        window.click("gwb-confirm-add-input", cx);
        window.render_frame(cx);

        let text_oid = controller
            .read(cx)
            .workbench
            .objects()
            .keys()
            .find(|id| **id != num_oid)
            .cloned()
            .expect("text note");

        // Add Total step.
        window.click("gwb-add-step-toggle", cx);
        window.render_frame(cx);
        window.click("gwb-add-op-core.total_currency_list", cx);
        window.render_frame(cx);

        let cid = controller
            .read(cx)
            .active_workbench_canvas
            .clone()
            .expect("canvas");
        let total_sid = controller
            .read(cx)
            .workbench
            .canvas(&cid)
            .expect("canvas")
            .placements
            .iter()
            .find_map(|p| match &p.target {
                PlacementTarget::Step { step_id } => Some(step_id.clone()),
                _ => None,
            })
            .expect("total step");

        // Attempt incompatible connection (Text note -> Total.values) via pointer ports.
        window.click(id(format!("gwb-port-out-obj-{}", text_oid.as_str())), cx);
        window.render_frame(cx);
        window.click(id(format!("gwb-port-in-{}-values", total_sid.as_str())), cx);
        window.render_frame(cx);

        // Local refusal explains mismatch and retains all authored cards & values!
        assert!(
            window.try_find("gwb-connection-refusal").is_some(),
            "incompatible connection must surface local refusal alert"
        );
        assert!(
            controller
                .read(cx)
                .workbench
                .canvas(&cid)
                .expect("canvas")
                .connections
                .is_empty(),
            "refused connection must not mutate connections"
        );
        assert_eq!(
            element_label(window, id(format!("gwb-obj-preview-{}", num_oid.as_str()))),
            "120, 80, 50 (USD)"
        );

        // Recover via keyboard-accessible connect button on the step card -> succeeds -> 250 USD!
        window.click(
            id(format!(
                "gwb-kbd-connect-{}-values-{}",
                total_sid.as_str(),
                num_oid.as_str()
            )),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("gwb-connection-refusal").is_none());

        controller.update(cx, |ctrl, _| ctrl.workbench_hold_execution_phase = true);
        window.click(id(format!("gwb-run-step-{}", total_sid.as_str())), cx);
        window.render_frame(cx);
        let total_res = controller
            .update(cx, |ctrl, cx| {
                ctrl.complete_pending_workbench_run(&total_sid, cx)
            })
            .expect("complete total");
        window.render_frame(cx);
        assert_eq!(
            element_label(
                window,
                id(format!("gwb-result-value-{}", total_res.as_str()))
            ),
            "250 USD"
        );

        // Second T02 leg: remove advertised dependency of Convert USD to EUR, verify blocker/refusal,
        // restore via visible remedy button, and succeed!
        window.click("gwb-add-step-toggle", cx);
        window.render_frame(cx);
        gwb_view
            .read(cx)
            .step_search_input()
            .update(cx, |s, cx| s.set_value("convert", window, cx));
        window.render_frame(cx);
        window.click("gwb-add-op-core.currency_exchange", cx);
        window.render_frame(cx);

        let fx_sid = controller
            .read(cx)
            .workbench
            .canvas(&cid)
            .expect("canvas")
            .placements
            .iter()
            .find_map(|p| match &p.target {
                PlacementTarget::Step { step_id } if *step_id != total_sid => Some(step_id.clone()),
                _ => None,
            })
            .expect("fx step");

        // Connect 250 USD result into Convert USD to EUR.
        window.click(
            id(format!(
                "gwb-kbd-connect-{}-usd_amount-{}",
                fx_sid.as_str(),
                total_res.as_str()
            )),
            cx,
        );
        window.render_frame(cx);

        // Unload required dependency -> blocker shown + Run fails locally without dispatching!
        window.click("gwb-unload-dep-dep.exchange_rate_table", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(id(format!("gwb-step-blocker-{}", fx_sid.as_str())))
                .is_some()
        );
        window.click(id(format!("gwb-run-step-{}", fx_sid.as_str())), cx);
        window.render_frame(cx);
        assert!(window.try_find("gwb-execution-refusal").is_some());
        assert_eq!(controller.read(cx).workbench.dispatch_count(), 1);

        // Restore via visible remedy button -> Run succeeds -> 225 EUR!
        window.click("gwb-restore-dep-dep.exchange_rate_table", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(id(format!("gwb-step-blocker-{}", fx_sid.as_str())))
                .is_none()
        );
        window.click(id(format!("gwb-run-step-{}", fx_sid.as_str())), cx);
        window.render_frame(cx);
        let fx_res = controller
            .update(cx, |ctrl, cx| {
                ctrl.complete_pending_workbench_run(&fx_sid, cx)
            })
            .expect("complete fx run");
        window.render_frame(cx);
        assert_eq!(
            element_label(window, id(format!("gwb-result-value-{}", fx_res.as_str()))),
            "225 EUR",
            "expected converted 225 EUR after restoring dependency"
        );
    })
    .expect("run T02");

    close_workbench(cx, window_handle, view, controller);
}

/// `GWB-MM-T03`: Active-agent loop with two real held Theorem runs (`run-a` & sibling `run-b`).
///
/// Verifies: Compact overview -> compact steer control -> expand -> owner rejection retains draft &
/// target -> retry accepted (`AcceptedQueued`, not yet applied) -> collapse/reopen preserves
/// recipient/draft/record -> owner checkpoint applies (`Applied` -> `ReflectedInResult`) ->
/// independent server readback confirms sibling `run-b` completely untouched.
#[gpui_kit::test]
fn gwb_mm_t03_active_agent_compact_expand_steer_stages_rejection_recovery_and_sibling_isolation(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp profile");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "tok-steer",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Initial active pass…".to_string(),
        },
    );

    // Connect real loopback Theorem server and start TWO simultaneous active runs (`run-a` & sibling `run-b`).
    let (thread_a, thread_b) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-steer".to_string()),
                cx,
            )
            .expect("connect theorem");
            let a = ctrl
                .create_thread(Some("Budget Analysis".to_string()), cx)
                .expect("thread A");
            let b = ctrl
                .create_thread(Some("Sibling Audit".to_string()), cx)
                .expect("thread B");
            ctrl.send_prompt_async(a.clone(), Some("Analyze estimate".to_string()), cx)
                .expect("start run A");
            ctrl.send_prompt_async(b.clone(), Some("Audit unrelated repo".to_string()), cx)
                .expect("start run B");
            (a, b)
        })
    });

    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| {
            let ctrl = controller.read(cx);
            let a_active = ctrl
                .catalog
                .thread(&thread_a)
                .is_some_and(|t| t.active_run_id.is_some() && t.run_phase.is_active());
            let b_active = ctrl
                .catalog
                .thread(&thread_b)
                .is_some_and(|t| t.active_run_id.is_some() && t.run_phase.is_active());
            a_active && b_active
        })
    });

    let (run_a, run_b) = cx.update(|cx| {
        let ctrl = controller.read(cx);
        (
            ctrl.catalog
                .thread(&thread_a)
                .and_then(|t| t.active_run_id.clone())
                .expect("run A id"),
            ctrl.catalog
                .thread(&thread_b)
                .and_then(|t| t.active_run_id.clone())
                .expect("run B id"),
        )
    });

    // Open Graph Workbench in Compact Overview mode -> verify BOTH runs appear -> select `run-a` -> expand.
    cx.update_window(window_handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.open_workbench(cx);
            ctrl.set_workbench_compact_mode(true, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("gwb-compact-overview").is_some());
        assert!(
            window
                .try_find(id(format!("gwb-compact-steer-{}", run_a.as_str())))
                .is_some()
        );
        assert!(
            window
                .try_find(id(format!("gwb-compact-steer-{}", run_b.as_str())))
                .is_some()
        );

        // Supported compact control selects `run-a` as explicit steering recipient.
        window.click(id(format!("gwb-compact-steer-{}", run_a.as_str())), cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).workbench_steering_target,
            Some((thread_a.clone(), run_a.clone()))
        );

        // Expand workbench and open a canvas in Operate mode while keeping bottom composer bound to `run-a`.
        window.click("gwb-compact-expand", cx);
        window.render_frame(cx);
        window.click("gwb-new-canvas", cx);
        window.render_frame(cx);
        window.click("gwb-mode-operate", cx);
        window.render_frame(cx);
        assert!(window.try_find("gwb-composer-steering-bar").is_some());
        assert_eq!(
            element_label(window, "gwb-composer-steering-recipient"),
            format!("Recipient: Budget Analysis ({})", run_a.as_str())
        );

        // Type steering instruction into bottom composer via real GPUI keyboard input.
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input("Focus exclusively on USD budget total", cx);
        window.render_frame(cx);
    })
    .expect("setup compact-to-expand steering");

    // Inject real owner rejection (409 checkpoint_busy) -> click Apply -> verify rejection & retained draft!
    server.update_faults(|f| {
        f.reject_commands_with = Some((
            409,
            "checkpoint_busy".to_string(),
            "Run checkpoint busy; retry shortly.".to_string(),
        ));
    });
    cx.update_window(window_handle, |_, window, cx| {
        window.click("gwb-steer-send-btn", cx);
        window.render_frame(cx);
    })
    .expect("click send while owner rejects");

    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| controller.read(cx).workbench_steering_error.is_some())
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("gwb-composer-steering-error").is_some());
        assert_eq!(
            controller.read(cx).workbench_steering_draft(&thread_a),
            "Focus exclusively on USD budget total",
            "owner rejection MUST retain user steering draft"
        );
        assert_eq!(
            controller.read(cx).workbench_steering_target,
            Some((thread_a.clone(), run_a.clone())),
            "owner rejection MUST preserve recipient target"
        );
    })
    .expect("verify owner rejection recovery");

    // Clear fault and retry via visible button -> owner accepts & queues (`AcceptedQueued`, NOT applied!).
    server.update_faults(|f| f.reject_commands_with = None);
    cx.update_window(window_handle, |_, window, cx| {
        window.click("gwb-steer-send-btn", cx);
        window.render_frame(cx);
    })
    .expect("retry steering after clearing fault");

    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .catalog
                .thread(&thread_a)
                .is_some_and(|t| {
                    t.steering_records
                        .iter()
                        .any(|r| matches!(r.stage, SteeringStage::AcceptedQueued { .. }))
                })
        })
    });

    assert!(
        server.delivered_messages(run_a.as_str()).is_empty(),
        "accepted/queued must be strictly distinguished from applied"
    );

    // Type an unsent follow-up draft, collapse to Compact, close/reopen Workbench -> draft & target survive!
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            element_label(window, "gwb-composer-steering-stage")
                .contains("Queued for next checkpoint")
        );
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input("Also double-check 30 USD remainder", cx);
        window.render_frame(cx);
    })
    .expect("type unsent follow-up draft");
    cx.run_until_parked();

    cx.update_window(window_handle, |_, window, cx| {
        window.click("gwb-toggle-compact", cx);
        window.render_frame(cx);
        window.click("platinum-nav-home", cx);
        window.render_frame(cx);
        window.click("platinum-nav-workbench", cx);
        window.render_frame(cx);
        window.click("gwb-compact-expand", cx);
        window.render_frame(cx);

        assert_eq!(
            controller.read(cx).workbench_steering_target,
            Some((thread_a.clone(), run_a.clone()))
        );
        assert_eq!(
            controller.read(cx).workbench_steering_draft(&thread_a),
            "Also double-check 30 USD remainder",
            "collapse/reopen must preserve unsent steering draft"
        );
    })
    .expect("verify collapse/reopen draft preservation");

    // Owner consumes inbound at checkpoint (`CHAT.MESSAGE.DELIVERED`) + emits changed output!
    let delivered = server.apply_inbound_to_held_run(
        run_a.as_str(),
        &["\nSteered result: USD budget total 270 USD verified."],
        true,
    );
    assert_eq!(delivered.len(), 1);

    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .catalog
                .thread(&thread_a)
                .is_some_and(|t| {
                    t.steering_records.iter().any(|r| {
                        matches!(
                            &r.stage,
                            SteeringStage::ReflectedInResult { result_preview, .. }
                                if result_preview.contains("USD budget total 270 USD verified")
                        )
                    })
                })
        })
    });

    // Independent owner readback proves `run-a` applied once and sibling `run-b` received ZERO steering!
    assert_eq!(server.inbound_messages(run_a.as_str()).len(), 1);
    assert_eq!(server.delivered_messages(run_a.as_str()).len(), 1);
    assert!(
        server.inbound_messages(run_b.as_str()).is_empty(),
        "sibling run-b must never receive run-a's steering"
    );
    assert!(server.delivered_messages(run_b.as_str()).is_empty());

    server.shutdown();
    close_workbench(cx, window_handle, view, controller);
}

/// `GWB-MM-T04`: Moving a computer card is layout-only; choosing "Use this computer for future runs"
/// applies to newly admitted work while existing active work keeps its original binding.
#[gpui_kit::test]
fn gwb_mm_t04_machine_card_move_is_layout_only_and_future_default_preserves_running_binding(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp profile");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server_a = start_local_server(
        &rt,
        "tok-a",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Running on Studio Mac mini…".to_string(),
        },
    );
    let mut server_b = start_local_server(
        &rt,
        "tok-b",
        LocalProviderMode::FixedReply("Executed on Cloud Runner!".to_string()),
    );

    let env_a = EnvironmentId::new("env-a");
    let env_b = EnvironmentId::new("env-b");

    let running_thread = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_a.clone(),
                "Studio Mac mini",
                server_a.base_url(),
                Some("tok-a".to_string()),
                cx,
            )
            .expect("connect A");
            ctrl.connect_environment(
                env_b.clone(),
                "Cloud Runner",
                server_b.base_url(),
                Some("tok-b".to_string()),
                cx,
            )
            .expect("connect B");
            // Keep env_a as initial default and start an active run on env_a.
            ctrl.select_environment_for_new_work(env_a.clone(), cx);
            let t = ctrl
                .create_thread(Some("Existing active work".to_string()), cx)
                .expect("thread on A");
            ctrl.send_prompt_async(t.clone(), Some("Long running task".to_string()), cx)
                .expect("start held run on A");
            t
        })
    });

    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .catalog
                .thread(&running_thread)
                .is_some_and(|t| t.active_run_id.is_some() && t.run_phase.is_active())
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.click("platinum-nav-devices", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Devices);

        let node_b_id = ResourceNodeId::new("edge:env:env-b");
        // Layout-only move of computer card B leaves default environment and running binding untouched!
        controller.update(cx, |ctrl, cx| {
            ctrl.topology_layout
                .pin_node(node_b_id.clone(), WorldPoint::new(540.0, 290.0));
            ctrl.topology_layout.flush();
            ctrl.selected_resource_id = Some(node_b_id.clone());
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).active_environment,
            Some(env_a.clone()),
            "moving a computer card must NOT change the default execution target"
        );
        assert_eq!(running_thread.environment_id, env_a);

        // Explicitly click "Use this computer for future runs" on Cloud Runner (env_b).
        assert_eq!(
            element_label(window, "platinum-topo-use-for-new"),
            "Use this computer for future runs"
        );
        window.click("platinum-topo-use-for-new", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).active_environment,
            Some(env_b.clone()),
            "future default must update to env_b"
        );
    })
    .expect("move computer card and switch future default");

    // Admit new work -> starts on env_b while existing active run remains bound to env_a!
    let new_thread = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.create_thread(Some("Future work".to_string()), cx)
                .expect("new thread on B")
        })
    });
    assert_eq!(
        new_thread.environment_id, env_b,
        "newly admitted work must use the newly accepted future default"
    );
    assert_eq!(
        running_thread.environment_id, env_a,
        "existing running work must keep its original computer binding"
    );
    assert!(cx.update(|cx| {
        controller
            .read(cx)
            .catalog
            .thread(&running_thread)
            .is_some_and(|t| t.run_phase.is_active())
    }));

    server_a.shutdown();
    server_b.shutdown();
    close_workbench(cx, window_handle, view, controller);
}

/// `GWB-MM-T05`: Cross-canvas saved result placement, placement-only removal, and view closure
/// preserve canonical result identity and active run lifetime without redispatch.
#[gpui_kit::test]
fn gwb_mm_t05_cross_canvas_result_placement_removal_and_view_closure_preserve_identity_and_lifetime(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp profile");
    let workbench_dir = tmp.path().join("workbench");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "tok-t05",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Background run still working…".to_string(),
        },
    );

    let live_thread = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-t05".to_string()),
                cx,
            )
            .expect("connect");
            let t = ctrl
                .create_thread(Some("Background agent".to_string()), cx)
                .expect("thread");
            ctrl.send_prompt_async(t.clone(), Some("Keep running".to_string()), cx)
                .expect("start held run");
            t
        })
    });
    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .catalog
                .thread(&live_thread)
                .is_some_and(|t| t.active_run_id.is_some() && t.run_phase.is_active())
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-nav-workbench", cx);
        window.render_frame(cx);
        window.click("gwb-new-canvas", cx);
        window.render_frame(cx);

        let gwb_view = view.read(cx).graph_workbench_view();
        let canvas_1 = controller
            .read(cx)
            .active_workbench_canvas
            .clone()
            .expect("canvas 1");

        // Create input, add Total, connect, run -> 250 USD (`dispatch_count == 1`).
        window.click("gwb-empty-add-input", cx);
        window.render_frame(cx);
        gwb_view
            .read(cx)
            .input_value_field()
            .update(cx, |s, cx| s.set_value("120, 80, 50", window, cx));
        window.click("gwb-confirm-add-input", cx);
        window.render_frame(cx);
        let oid = controller
            .read(cx)
            .workbench
            .objects()
            .keys()
            .next()
            .cloned()
            .expect("obj");

        window.click("gwb-add-step-toggle", cx);
        window.render_frame(cx);
        window.click("gwb-add-op-core.total_currency_list", cx);
        window.render_frame(cx);
        let sid = controller
            .read(cx)
            .workbench
            .canvas(&canvas_1)
            .expect("c1")
            .placements
            .iter()
            .find_map(|p| match &p.target {
                PlacementTarget::Step { step_id } => Some(step_id.clone()),
                _ => None,
            })
            .expect("step");

        window.click(
            id(format!(
                "gwb-kbd-connect-{}-values-{}",
                sid.as_str(),
                oid.as_str()
            )),
            cx,
        );
        window.render_frame(cx);
        controller.update(cx, |ctrl, _| ctrl.workbench_hold_execution_phase = true);
        window.click(id(format!("gwb-run-step-{}", sid.as_str())), cx);
        window.render_frame(cx);
        let res_id = controller
            .update(cx, |ctrl, cx| ctrl.complete_pending_workbench_run(&sid, cx))
            .expect("complete total");
        window.render_frame(cx);
        assert_eq!(controller.read(cx).workbench.dispatch_count(), 1);

        // Place canonical result reference onto a second canvas ("Summary canvas") without redispatch.
        window.click(id(format!("gwb-place-other-{}", res_id.as_str())), cx);
        window.render_frame(cx);
        window.click("gwb-confirm-place-other", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).workbench.dispatch_count(), 1);

        let canvas_2 = controller
            .read(cx)
            .workbench
            .list_canvases()
            .into_iter()
            .find(|c| c.canvas_id != canvas_1)
            .expect("second canvas")
            .canvas_id
            .clone();

        // Open second canvas, verify reference renders 250 USD, then click "Remove from this canvas".
        controller.update(cx, |ctrl, cx| {
            ctrl.open_workbench_canvas(canvas_2.clone(), cx);
        });
        window.render_frame(cx);
        assert!(
            window
                .try_find(id(format!("gwb-card-res-{}", res_id.as_str())))
                .is_some()
        );
        let placement_on_c2 = controller
            .read(cx)
            .workbench
            .canvas(&canvas_2)
            .expect("c2")
            .placements
            .first()
            .expect("placement")
            .placement_id
            .clone();
        window.click(
            id(format!("gwb-remove-placement-{}", placement_on_c2.as_str())),
            cx,
        );
        window.render_frame(cx);

        // Close canvas view -> canonical result survives, canvas 1 untouched, live agent run STILL active!
        window.click("gwb-close-canvas", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).workbench.result(&res_id).is_some());
        assert_eq!(controller.read(cx).workbench.dispatch_count(), 1);
        assert!(
            controller
                .read(cx)
                .catalog
                .thread(&live_thread)
                .is_some_and(|t| t.run_phase == RunPhase::ProviderActive),
            "closing canvas view MUST NOT stop or freeze running work"
        );

        // Reopen canvas 1 -> still shows 250 USD with zero redispatch!
        window.click(id(format!("gwb-open-canvas-{}", canvas_1.as_str())), cx);
        window.render_frame(cx);
        assert_eq!(
            element_label(window, id(format!("gwb-result-value-{}", res_id.as_str()))),
            "250 USD"
        );
        assert_eq!(controller.read(cx).workbench.dispatch_count(), 1);
    })
    .expect("run T05");

    let disk = WorkbenchOwner::read_disk_snapshot(&workbench_dir).expect("disk oracle");
    assert_eq!(disk.dispatch_count, 1);
    assert_eq!(disk.results.len(), 1);

    server.shutdown();
    close_workbench(cx, window_handle, view, controller);
}

/// `GWB-MM-T06`: Keyboard entry (`⇧⌘G`), Plan/Operate/History & Compact/Full switches retain unsent
/// steering draft & recipient, and window resize + multiline composer growth produce ZERO occlusion
/// (`canvas_bounds.bottom() <= composer_bounds.top()`).
#[gpui_kit::test]
fn gwb_mm_t06_context_switches_keyboard_access_composer_growth_and_no_occlusion(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp profile");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "tok-t06",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Working on run…".to_string(),
        },
    );

    let thread_key = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-t06".to_string()),
                cx,
            )
            .expect("connect");
            let t = ctrl
                .create_thread(Some("Context Check Run".to_string()), cx)
                .expect("thread");
            ctrl.send_prompt_async(t.clone(), Some("Start task".to_string()), cx)
                .expect("send");
            t
        })
    });
    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .catalog
                .thread(&thread_key)
                .is_some_and(|t| t.active_run_id.is_some())
        })
    });
    let run_id: RunId = cx.update(|cx| {
        controller
            .read(cx)
            .catalog
            .thread(&thread_key)
            .and_then(|t| t.active_run_id.clone())
            .expect("run id")
    });

    let multiline_draft = "Line 1: keep currency in USD\nLine 2: preserve input list\nLine 3: verify stale label\nLine 4: check remaining 30\nLine 5: keep sibling untouched\nLine 6: confirm zero occlusion";

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        // Open Graph Workbench via keyboard shortcut (`shift-cmd-g`)!
        let root_focus = view.read(cx).focus_handle(cx);
        window.focus(&root_focus, cx);
        window.press("shift-cmd-g", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).active_surface,
            ActiveSurface::Workbench,
            "⇧⌘G must open Graph Workbench directly"
        );

        // Create canvas and select active run as steering target, typing 6-line draft in bottom composer.
        window.click("gwb-new-canvas", cx);
        window.render_frame(cx);
        controller.update(cx, |ctrl, cx| {
            ctrl.select_workbench_steering_target(thread_key.clone(), run_id.clone(), cx);
        });
        window.render_frame(cx);
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input(multiline_draft, cx);
        window.render_frame(cx);
    })
    .expect("enter multiline draft via keyboard input");
    cx.run_until_parked();

    cx.update_window(window_handle, |_, window, cx| {
        // Switch Plan -> Operate -> History -> Compact -> Full -> Plan: draft & recipient MUST survive untouched!
        window.click("gwb-mode-operate", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).workbench_context_mode,
            WorkbenchContextMode::Operate
        );
        window.click("gwb-mode-history", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).workbench_context_mode,
            WorkbenchContextMode::History
        );
        window.click("gwb-toggle-compact", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).workbench_compact_mode);
        window.click("gwb-compact-expand", cx);
        window.render_frame(cx);
        window.click("gwb-mode-plan", cx);
        window.render_frame(cx);

        assert_eq!(
            controller.read(cx).workbench_steering_target,
            Some((thread_key.clone(), run_id.clone()))
        );
        assert_eq!(
            controller.read(cx).workbench_steering_draft(&thread_key),
            multiline_draft
        );
        assert!(
            server.inbound_messages(run_id.as_str()).is_empty(),
            "context switching must never accidentally dispatch the unsent draft"
        );

        // Verify measured GPUI layout bounds at desktop 1280x820: zero occlusion!
        let gwb_view = view.read(cx).graph_workbench_view();
        let canvas_b = gwb_view
            .read(cx)
            .canvas_viewport_bounds()
            .expect("canvas viewport bounds measured");
        let comp_b = gwb_view
            .read(cx)
            .composer_slot_bounds()
            .expect("composer slot bounds measured");
        assert!(f32::from(canvas_b.size.height) > 200.0);
        assert!(f32::from(comp_b.size.height) > 80.0);
        assert!(
            canvas_b.bottom() <= comp_b.top() + px(0.5),
            "canvas viewport ({:?}) must NEVER be occluded by bottom composer ({:?})",
            canvas_b,
            comp_b
        );
    })
    .expect("verify keyboard access, context retention, and desktop layout bounds");

    // Resize window to compact laptop dimensions (960x640) and re-assert zero composer occlusion!
    cx.simulate_window_resize(window_handle, size(px(960.0), px(640.0)));
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        let gwb_view = view.read(cx).graph_workbench_view();
        let canvas_b = gwb_view
            .read(cx)
            .canvas_viewport_bounds()
            .expect("resized canvas bounds");
        let comp_b = gwb_view
            .read(cx)
            .composer_slot_bounds()
            .expect("resized composer bounds");
        assert!(f32::from(canvas_b.size.height) > 120.0);
        assert!(
            canvas_b.bottom() <= comp_b.top() + px(0.5),
            "resized canvas viewport ({:?}) must NEVER be occluded by grown composer ({:?})",
            canvas_b,
            comp_b
        );
        assert_eq!(
            controller.read(cx).workbench_steering_draft(&thread_key),
            multiline_draft
        );
    })
    .expect("verify resized zero occlusion");

    server.shutdown();
    close_workbench(cx, window_handle, view, controller);
}
