//! Real WGPU/Vulkan/Metal offscreen GPUI Kit 0.12.0 screenshot generator for Platinum's
//! Graph Workbench Mental Model slices (Task A cold-start calculation + Task B active-agent steering).
//!
//! Run explicitly with:
//! `PLATINUM_SCREENSHOT_DIR=/path/to/out cargo test --locked -p platinum-desktop --test workbench_screenshots`

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_graph_workbench::{
    ConnectionEndpoint, ConnectionTarget, CurrencyCode, OperationKindId, PortId, RelationshipKind,
    WorkbenchContextMode, builtins::OP_TOTAL_CURRENCY_LIST,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, HeadlessAppContext, WindowBounds, WindowOptions, px, size,
};
use platinum_core::ids::EnvironmentId;
use platinum_core::stream::SteeringStage;
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{DesktopController, DesktopLaunchConfig, WorkbenchView};
use platinum_theorem::auth::MemoryCredentialStore;
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use tempfile::TempDir;

fn main() {
    let out_dir = std::env::var_os("PLATINUM_SCREENSHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/workbench-screenshots"));
    std::fs::create_dir_all(&out_dir).expect("create screenshot output dir");
    capture_all(&out_dir);
    println!(
        "Captured Graph Workbench native screenshots to {}",
        out_dir.display()
    );
}

fn save_shot(
    cx: &mut HeadlessAppContext,
    handle: gpui_kit::AnyWindowHandle,
    out_dir: &Path,
    filename: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    })
    .expect("render frame before capture");

    let image = cx
        .capture_screenshot(handle)
        .expect("offscreen GPUI screenshot must succeed");
    let path = out_dir.join(filename);
    image.save(&path).expect("save PNG");
    println!(
        "  saved {} ({}x{})",
        path.display(),
        image.width(),
        image.height()
    );
}

fn capture_all(out_dir: &Path) {
    let tmp = TempDir::new().expect("temp dir");
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });

    let launch = DesktopLaunchConfig {
        profile_dir: tmp.path().to_path_buf(),
        legacy_profile_dir: None,
        workspace_roots: Vec::new(),
    };
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(launch, Arc::new(MemoryCredentialStore::new()))
                .expect("load controller")
        })
    });
    let ctrl_view = controller.clone();
    let (handle, _view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(840.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_view.clone(), window, cx)),
        )
        .expect("open headless window")
    });

    // Shot 1: Ordinary idle Platinum Home with visible Graph Workbench entry
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "01-idle-home-with-workbench-entry.png",
    );

    // Shot 2: Workbench Home (empty, zero pre-created canvases or dispatches)
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| ctrl.open_workbench(cx));
    });
    save_shot(&mut cx, handle, out_dir, "02-workbench-home-empty.png");

    // Shot 3: Task A complete composition (`120, 100, 50 (USD)` -> `Total = 270 USD` -> `Subtract from budget = 30 USD`)
    let (text_oid, total_sid) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.workbench_hold_execution_phase = true;
            ctrl.create_workbench_canvas("Project estimate", None, cx)
                .expect("create canvas");
            let (num_oid, _) = ctrl
                .add_workbench_numeric_list(
                    "Estimate items",
                    "120, 80, 50",
                    CurrencyCode::usd(),
                    cx,
                )
                .expect("add numeric list");
            let (text_oid, _) = ctrl
                .add_workbench_text_note("Scope note", "Client estimate draft", cx)
                .expect("add text note");
            let (total_sid, _) = ctrl
                .add_workbench_step(&OperationKindId::new(OP_TOTAL_CURRENCY_LIST), None, cx)
                .expect("add total");
            ctrl.connect_workbench_endpoints(
                RelationshipKind::UsesResult,
                ConnectionEndpoint::ObjectOutput {
                    object_id: num_oid.clone(),
                },
                ConnectionTarget::StepInput {
                    step_id: total_sid.clone(),
                    port_id: PortId::new("values"),
                },
                cx,
            )
            .expect("connect valid");
            ctrl.run_workbench_step(&total_sid, cx).expect("admit 250");
            ctrl.complete_pending_workbench_run(&total_sid, cx)
                .expect("complete 250");
            ctrl.update_workbench_numeric_list(&num_oid, "120, 100, 50", cx)
                .expect("revise 80->100");
            ctrl.run_workbench_step(&total_sid, cx).expect("admit 270");
            let res_270 = ctrl
                .complete_pending_workbench_run(&total_sid, cx)
                .expect("complete 270");
            let sub_sid = ctrl
                .reuse_workbench_result_in_budget_subtraction(&res_270, "300", cx)
                .expect("reuse 270");
            ctrl.run_workbench_step(&sub_sid, cx).expect("admit 30");
            ctrl.complete_pending_workbench_run(&sub_sid, cx)
                .expect("complete 30");
            (text_oid, total_sid)
        })
    });
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "03-task-a-estimate-270-and-30-usd.png",
    );

    // Shot 4: T02 incompatible connection refusal alert with retained authored values
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.connect_workbench_endpoints(
                RelationshipKind::UsesResult,
                ConnectionEndpoint::ObjectOutput {
                    object_id: text_oid,
                },
                ConnectionTarget::StepInput {
                    step_id: total_sid,
                    port_id: PortId::new("values"),
                },
                cx,
            );
        });
    });
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "04-t02-incompatible-connection-refusal.png",
    );

    // Shot 5 & 6: Task B Compact Overview + Expanded Operate steering with real loopback Theorem server
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-shot",
            "principal-shot",
            "tok-shot",
            None,
            LocalProviderMode::HeldActiveRun {
                partial_text: "Reviewing cost breakdown and budget bounds…".to_string(),
            },
        ))
        .expect("start loopback theorem");

    let (thr_a, thr_b) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.workbench_last_connection_refusal = None;
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-shot".to_string()),
                cx,
            )
            .expect("connect");
            let a = ctrl
                .create_thread(Some("Budget Analysis".to_string()), cx)
                .expect("thread A");
            let b = ctrl
                .create_thread(Some("Sibling Audit".to_string()), cx)
                .expect("thread B");
            ctrl.send_prompt_async(a.clone(), Some("Analyze estimate".to_string()), cx)
                .expect("send A");
            ctrl.send_prompt_async(b.clone(), Some("Audit repo".to_string()), cx)
                .expect("send B");
            (a, b)
        })
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(30));
        cx.run_until_parked();
        let both_active = cx.update(|cx| {
            let ctrl = controller.read(cx);
            ctrl.catalog
                .thread(&thr_a)
                .is_some_and(|t| t.active_run_id.is_some() && t.run_phase.is_active())
                && ctrl
                    .catalog
                    .thread(&thr_b)
                    .is_some_and(|t| t.active_run_id.is_some() && t.run_phase.is_active())
        });
        if both_active || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let run_a = cx.update(|cx| {
        controller
            .read(cx)
            .catalog
            .thread(&thr_a)
            .and_then(|t| t.active_run_id.clone())
            .expect("run A")
    });

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.open_workbench(cx);
            ctrl.set_workbench_compact_mode(true, cx);
            ctrl.select_workbench_steering_target(thr_a.clone(), run_a.clone(), cx);
            ctrl.set_workbench_steering_draft(
                &thr_a,
                "Prioritize remaining 30 USD budget check".to_string(),
                cx,
            );
        });
    });
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "05-task-b-compact-overview-steering.png",
    );

    // Send steering instruction -> wait for AcceptedQueued -> apply at checkpoint -> capture Operate view!
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.set_workbench_compact_mode(false, cx);
            ctrl.set_workbench_context_mode(WorkbenchContextMode::Operate, cx);
            ctrl.steer_active_run_async(thr_a.clone(), run_a.clone(), None, cx)
                .expect("send steering");
        });
    });
    // Wait until the real Theorem owner has recorded the inbound message before advancing checkpoint.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(30));
        cx.run_until_parked();
        let queued = cx.update(|cx| {
            controller.read(cx).catalog.thread(&thr_a).is_some_and(|t| {
                t.steering_records
                    .iter()
                    .any(|r| matches!(r.stage, SteeringStage::AcceptedQueued { .. }))
            })
        });
        if queued && !server.inbound_messages(run_a.as_str()).is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let delivered = server.apply_inbound_to_held_run(
        run_a.as_str(),
        &["\nPost-instruction output: verified 30 USD remaining budget against 270 USD total."],
        false,
    );
    assert_eq!(delivered.len(), 1, "owner checkpoint must consume steering");
    assert!(
        server
            .emit_correlated_steering_effect(
                run_a.as_str(),
                &delivered[0].0,
                "artifact:budget-30-usd",
                "30 USD remaining budget verified against 270 USD total",
            )
            .is_some(),
        "emit correlated steering effect"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut verified_ok = false;
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(30));
        cx.run_until_parked();
        let _ = cx.update_window(handle, |_, w, cx| w.render_frame(cx));
        let verified = cx.update(|cx| {
            controller.read(cx).catalog.thread(&thr_a).is_some_and(|t| {
                t.steering_records
                    .iter()
                    .any(|r| matches!(r.stage, SteeringStage::EffectVerified { .. }))
            })
        });
        if verified {
            verified_ok = true;
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        verified_ok,
        "EffectVerified stage must render before capturing shot 06"
    );
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "06-task-b-operate-steered-result.png",
    );

    server.shutdown();
}
