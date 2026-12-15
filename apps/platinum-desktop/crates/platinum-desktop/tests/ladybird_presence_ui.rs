//! Mounted GPUI Kit `0.12.0` ATDD tests (`PTL-AT-18` Integrated Product Witness).
//!
//! Exercises the REAL `WorkbenchView`, REAL multi-process Ladybird `2026.49.1`,
//! REAL macOS `IOSurface` / Apple Metal GPU, REAL `LocalTheoremServer` HTTP
//! owners, and REAL `TheoParticipantSession` with a newly authored functional instrument.

#![cfg(feature = "ladybird-presence")]

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions, px, size};
use platinum_core::browser::{
    AlphaMode, CoBrowseMode, ColorSpace, DispatchRefusal, FrameGeneration, FrameOrientation,
    FrameSurfaceDescriptor, FrameTransferTelemetry, PixelFormat, ProducerState, ReceiptOutcome,
};
use platinum_core::identity::{
    AgentId, FigureExpressionRecord, ObjectRevision, PresentationId, ProcessGeneration, ProgramId,
    ResizeGeneration, ViewGeneration,
};
use platinum_core::ids::{ModelId, RunId, TenantId};
use platinum_core::theo_presence::{DraftAdoptionOutcome, FormControlValue, ProgramCapability};
use platinum_core::xanadu::ResponsibilityStatus;
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::presence_browser::BrowserPresentationMode;
use platinum_desktop::{DesktopController, DesktopLaunchConfig, WorkbenchView};
use platinum_ladybird::{BrowserInputEvent, ImportedRgbaFrame};
use platinum_theo::bridge_ipc::RuneBridgeResponse;
use platinum_theo::session::{DEPENDENCY_EVIDENCE_COMPARE_JS, HardwareCapabilityStatus};
use platinum_theorem::auth::MemoryCredentialStore;
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use platinum_theorem::resources::TheoremOwnerError;
use tempfile::TempDir;

struct LocalFixtureServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LocalFixtureServer {
    fn start(html: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let port = listener.local_addr().expect("addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0u8; 2048];
                        let _ = stream.read(&mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://127.0.0.1:{port}/ladybird-dep"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LocalFixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

const WITNESS_HTML: &str = r#"<!doctype html>
<html>
<head><title>Ladybird 2026.49 Release Notes</title></head>
<body style="margin:0;padding:18px;background:#161b22;color:#e6edf3;font-family:sans-serif">
  <h1 id="title">Ladybird 2026.49.1 Changelog</h1>
  <p id="passage">SharedImageBuffer exports top-down BGRA IOSurface frames across Hub and WebContent process boundaries.</p>
  <input id="scratch" type="text" value="audit:" />
  <button id="expand-btn" aria-label="Expand compatibility matrix" onclick="const el = document.getElementById('expanded'); el.textContent = String(Number(el.textContent) + 1);">Expand</button>
  <span id="expanded">0</span>
</body>
</html>"#;

#[gpui_kit::test]
fn ptl_at_18_integrated_product_witness_mounted_gpui_ladybird_theo_and_theorem(
    cx: &mut TestAppContext,
) {
    let fixture = LocalFixtureServer::start(WITNESS_HTML);
    let profile_dir = TempDir::new().expect("profile dir");
    let owner_store = profile_dir.path().join("owner.json");

    // 1. Start real loopback canonical Theorem HTTP owner.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio rt");
    let server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-local",
            "travis",
            "tok-witness",
            Some(owner_store),
            LocalProviderMode::default(),
        ))
        .expect("start LocalTheoremServer");
    let server_url = server.base_url();

    // 2. Mount real GPUI Kit `WorkbenchView`!
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(
                DesktopLaunchConfig {
                    profile_dir: profile_dir.path().to_path_buf(),
                    legacy_profile_dir: None,
                    workspace_roots: vec![],
                },
                Arc::new(MemoryCredentialStore::new()),
            )
            .expect("load controller")
        })
    });
    let (handle, workbench) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(controller.clone(), window, cx)),
        )
        .expect("open window")
    });
    let presence = workbench.read_with(cx, |wb, _| wb.presence_browser());

    // Bind real canonical Theorem owner + open REAL multi-process Ladybird page!
    // A new view presents through the direct surface on macOS; this witness selects
    // the metered fallback explicitly so the readback path stays covered.
    presence.update(cx, |view, cx| {
        assert_eq!(
            view.presentation_mode,
            BrowserPresentationMode::DirectGpuiSurface
        );
        view.set_presentation_mode(BrowserPresentationMode::FallbackCpuRenderImage, cx);
        view.bind_theorem_owner(server_url.clone(), "tok-witness", cx);
        view.open_live_ladybird_page(&fixture.url, cx)
            .expect("open real Ladybird page");
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render frame 1");

    // Verify real Ladybird frame imported via IOSurface + truthful fallback telemetry + W3C a11y!
    presence.update(cx, |view, cx| {
        assert_eq!(view.page_title, "Ladybird 2026.49 Release Notes");
        assert!(view.rendered_frame.is_some());
        assert_eq!(
            view.presentation_mode,
            BrowserPresentationMode::FallbackCpuRenderImage
        );
        let e2e = view
            .end_to_end_telemetry
            .as_ref()
            .expect("end-to-end telemetry recorded");
        assert_eq!(e2e.mode, BrowserPresentationMode::FallbackCpuRenderImage);
        assert!(
            !e2e.zero_copy,
            "fallback CPU RenderImage path must never claim zero-copy"
        );
        assert!(e2e.total_cpu_copies >= 3);
        assert!(e2e.total_gpu_copies >= 2);
        assert!(e2e.summary_caption().contains("non-zero-copy"));
        assert!(!view.rune_companion_connected());
        assert!(view.rune_companion_status_label().contains("disconnected"));

        let a11y = view
            .inspect_accessibility("#expand-btn", cx)
            .expect("W3C a11y");
        assert_eq!(a11y.role, "button");
        assert_eq!(a11y.label, "Expand compatibility matrix");

        // Switch to Pair mode, telegraph & click safe button.
        view.cobrowse.set_mode(
            CoBrowseMode::Pair,
            Some((AgentId::new("theo-primary"), Some(RunId::new("run-1")))),
            PresentationId::new("gpui-pane"),
            2_000,
        );
        let rcpt = view
            .agent_observe_telegraph_and_click(
                "#expand-btn",
                "Expanding compatibility matrix",
                false,
                cx,
            )
            .expect("safe click succeeds");
        assert_eq!(rcpt.outcome, ReceiptOutcome::Succeeded);
        assert_eq!(
            view.eval_live_page_js("return document.getElementById('expanded').textContent;")
                .unwrap(),
            "1"
        );

        // Human takes over immediately (types + selects passage) -> stale agent dispatch refused!
        let typed = view
            .send_human_input(
                BrowserInputEvent::ImeComposeAndCommit {
                    css: "#scratch".into(),
                    marked_text: "ok".into(),
                    committed_text: "verified".into(),
                },
                cx,
            )
            .expect("human IME input");
        assert_eq!(typed, "audit:verified");
        let sel = view
            .send_human_input(
                BrowserInputEvent::SelectElementText {
                    css: "#passage".into(),
                },
                cx,
            )
            .expect("human selection");
        assert!(sel.contains("SharedImageBuffer"));
        assert_eq!(view.cobrowse.mode, CoBrowseMode::HumanDrive);

        // Negative Keep denial check (HTTP 403) MUST NOT fake success!
        server.update_faults(|f| f.deny_keep = true);
        let denied = view
            .keep_selection_to_theorem("#passage", cx)
            .expect_err("denied Keep must fail");
        assert!(matches!(denied, TheoremOwnerError::Forbidden(_)));
        assert!(view.shared_object.is_none());

        // Real Keep ingestion into canonical Theorem owner!
        server.update_faults(|f| f.deny_keep = false);
        let kept = view
            .keep_selection_to_theorem("#passage", cx)
            .expect("real Keep succeeds");
        assert_eq!(kept.object.revision, ObjectRevision(1));

        // Slice B: Load newly authored functional instrument at runtime (absent from compiled enum!)
        let form_id = ProgramId::new("dependency-evidence-compare");
        let caps = BTreeSet::from([
            ProgramCapability::ReadBoundResource,
            ProgramCapability::UpdateBoundObject,
            ProgramCapability::PostXanaduFinding,
            ProgramCapability::RequestResponsibility,
            ProgramCapability::ReadSignal,
        ]);
        let proj = view
            .load_authored_form(
                form_id.clone(),
                DEPENDENCY_EVIDENCE_COMPARE_JS,
                caps,
                vec![kept.object.resource_ref],
                cx,
            )
            .expect("load newly authored functional form");
        assert_eq!(proj.title, "Dependency Evidence Compare");

        // Manipulate authored form controls -> save to canonical Theorem object + post Xanadu finding + create responsibility!
        view.apply_authored_control(
            form_id.clone(),
            "confidence_weight",
            FormControlValue::Number(0.90),
            cx,
        )
        .expect("slider");
        view.apply_authored_control(
            form_id.clone(),
            "evidence_note",
            FormControlValue::Text(
                "Audited Ladybird 2026.49.1 IOSurface top-down BGRA with Metal completion fence."
                    .into(),
            ),
            cx,
        )
        .expect("note");
        view.apply_authored_control(form_id.clone(), "save_note", FormControlValue::Trigger, cx)
            .expect("save to Theorem object");
        assert_eq!(
            view.shared_object.as_ref().unwrap().revision,
            ObjectRevision(2)
        );
        view.apply_authored_control(
            form_id.clone(),
            "share_finding",
            FormControlValue::Trigger,
            cx,
        )
        .expect("post Xanadu finding");
        assert_eq!(view.xanadu_findings.len(), 1);
        view.apply_authored_control(form_id, "watch_dep", FormControlValue::Trigger, cx)
            .expect("create maintained responsibility");
        assert_eq!(view.responsibilities.len(), 1);

        // Overlapping activities: boombox keeps playing while brief capture runs, then returns!
        view.theo.start_audio_boombox(
            "Research Ambient",
            None,
            HardwareCapabilityStatus::Unmetered {
                reason: "unmetered".into(),
            },
            3_000.0,
        );
        view.theo
            .trigger_brief_capture(HardwareCapabilityStatus::Available, 3_100.0)
            .expect("brief capture");
        assert_eq!(
            view.theo.primary_activity(),
            Some(("capture.brief".into(), "camera".into()))
        );
        view.theo.finish_brief_capture("Captured evidence");
        assert_eq!(
            view.theo.primary_activity(),
            Some(("audio.playback".into(), "boombox".into()))
        );

        // Slice C: Move SAME live Ladybird page from pane -> REAL detached GPUI window without reload + attach independent mirror!
        let page_id = view.cobrowse.page_id.clone();
        view.move_page_pane_detached(true, cx)
            .expect("move pane -> detached window");
        assert!(view.has_detached_window());
        assert_eq!(
            view.continuity
                .get(&page_id)
                .unwrap()
                .canonical_presentation,
            Some(PresentationId::new("gpui-detached"))
        );

        view.toggle_read_only_mirror(cx).expect("open mirror");
        assert!(view.mirror_open);
        assert!(view.mirror_frame.is_some());
        assert!(view.mirror_lease_passes >= 1);
        assert!(
            view.continuity
                .get(&page_id)
                .unwrap()
                .mirror_presentations
                .contains(&PresentationId::new("gpui-mirror"))
        );

        let live_state = view
            .eval_live_page_js(
                "return document.getElementById('expanded').textContent + '|' + document.getElementById('scratch').value;",
            )
            .expect("live JS state preserved");
        assert_eq!(live_state, "1|audit:verified");
    });

    // Render BOTH the main workbench window AND the REAL detached native GPUI window!
    let detached_handle = presence
        .read_with(cx, |v, _| v.detached_window_handle())
        .expect("detached GPUI window handle");
    cx.update_window(detached_handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render detached GPUI window");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render docked workbench with detached indicator");

    presence.update(cx, |view, cx| {
        let page_id = view.cobrowse.page_id.clone();
        // Closing mirror MUST unregister gpui-mirror in continuity and clear mirror_frame!
        view.toggle_read_only_mirror(cx).expect("close mirror");
        assert!(!view.mirror_open);
        assert!(view.mirror_frame.is_none());
        assert!(
            view.continuity
                .get(&page_id)
                .unwrap()
                .mirror_presentations
                .is_empty()
        );

        // Docking back MUST close the detached GPUI window and return canonical ownership cleanly!
        view.move_page_pane_detached(false, cx)
            .expect("dock detached -> pane");
        assert!(!view.has_detached_window());
        assert_eq!(
            view.continuity
                .get(&page_id)
                .unwrap()
                .canonical_presentation,
            Some(PresentationId::new("gpui-pane"))
        );
        let live_state_after_dock = view
            .eval_live_page_js(
                "return document.getElementById('expanded').textContent + '|' + document.getElementById('scratch').value;",
            )
            .expect("live JS state preserved after docking");
        assert_eq!(live_state_after_dock, "1|audit:verified");

        // Model rebind preserves canonical AgentId + persisted FigureExpression on Theorem owner!
        let expr = FigureExpressionRecord {
            tenant_id: TenantId::new("tenant-local"),
            agent_id: AgentId::new("theo-primary"),
            pose: Some("focused".into()),
            energy: Some(0.55),
            breath: Some(1.0),
            tilt: Some(0.05),
            hue: Some(200.0),
            updated_at_ms: 4_500,
        };
        view.persist_expression_and_rebind_model(expr.clone(), ModelId::new("model-next"), cx)
            .expect("persist expression");
        assert_eq!(
            view.identities
                .get(&AgentId::new("theo-primary"))
                .unwrap()
                .expression,
            expr
        );

        // Checkpoint unsaved local draft, collapse panel, mutate watched source while views closed!
        view.checkpoint_unsaved_draft("Follow-up note retained across collapse", cx);
        view.set_open(false, cx);
        assert!(!view.open);
        assert!(view.theo.audio.active, "hiding never stops ongoing audio");
        // Hidden panel MUST skip async refresh (zero busy work while collapsed).
        assert!(!view.request_async_frame_refresh(cx));
        assert!(view.hidden_skipped_refreshes >= 1);

        let resp_id = view.responsibilities[0].responsibility_id.clone();
        let watched_ref = view.shared_object.as_ref().unwrap().resource_ref.clone();
        view.simulate_closed_view_source_update(
            &resp_id,
            &watched_ref,
            ObjectRevision(3),
            "Detected Ladybird 2026.49.2 release update while views were closed",
        )
        .expect("closed-view owner-fenced publication");

        // Reopen panel -> draft preserved, genuine responsibility update visible, no duplicate agent!
        view.set_open(true, cx);

        // Bounded capacity-1 mailbox overwrites unconsumed frames and refuses stale generations!
        let stale_page_id = view.cobrowse.page_id.clone();
        let make_stale_frame = |seq: u64| ImportedRgbaFrame {
            descriptor: FrameSurfaceDescriptor {
                page_id: stale_page_id.clone(),
                format: PixelFormat::Bgra8Premultiplied,
                alpha: AlphaMode::Premultiplied,
                orientation: FrameOrientation::TopDown,
                color_space: ColorSpace::Srgb,
                physical_width: 4,
                physical_height: 4,
                device_scale: 1.0,
                generation: FrameGeneration {
                    view_generation: ViewGeneration(0),
                    process_generation: ProcessGeneration(1),
                    resize_generation: ResizeGeneration(1),
                    frame_seq: seq,
                },
                producer_state: ProducerState::Ready,
                telemetry: FrameTransferTelemetry {
                    cpu_copies: 0,
                    gpu_copies: 0,
                    bytes_transferred: 64,
                    decode_us: 0,
                },
            },
            bgra_pixels: vec![0x80; 64],
        };
        view.enqueue_mailbox_frame(make_stale_frame(100));
        view.enqueue_mailbox_frame(make_stale_frame(101));
        assert!(view.mailbox_overwritten_frames() >= 1);
        assert!(!view.drain_frame_mailbox());
        assert!(view.dropped_stale_frames >= 1);

        // Live mounted PresenceBrowserView <-> real standalone apps/theo-rune companion lifecycle!
        let rune_state = view
            .connect_standalone_rune_companion(None, profile_dir.path(), true, cx)
            .expect("connect real standalone theo-rune binary");
        assert!(matches!(rune_state, RuneBridgeResponse::Ack { .. }));
        assert!(view.rune_companion_connected());
        let rune_pid_1 = view.rune_companion_pid().expect("live theo-rune PID");
        let rune_epoch_1 = view.rune_companion_epoch().expect("rune epoch");
        assert_eq!(view.rune_companion_revision(), Some(1));
        assert!(view.rune_companion_status_label().contains("connected"));

        let rune_prog = ProgramId::new("dependency-evidence-compare");
        let bad_reload = view
            .hot_reload_rune_companion(
                &rune_prog,
                vec!["ReadBoundResource".into()],
                "function render() { broken( ",
                cx,
            )
            .expect("bad reload response");
        assert!(matches!(
            bad_reload,
            RuneBridgeResponse::Rejected {
                preserved_revision: 1,
                ..
            }
        ));
        assert_eq!(view.rune_companion_revision(), Some(1));

        let good_v2 = r#"
const ui = require("@rune/ui");
const state = { weightPct: 92, verdict: "verified-from-gpui" };
function render() {
  return ui.col({ key: "v2-root", w: "full", pad: 12, gap: 6 }, [
    ui.row({ w: "full", gap: 6 }, [
      ui.text("Dependency Evidence Compare v2", { size: 13, weight: "semibold" }),
      ui.text("rev 2", { size: 11 }),
    ]),
    ui.text("Verdict: " + state.verdict, { size: 12 }),
  ]);
}
function saveHotState() { return state; }
function loadHotState(saved) {
  if (saved && typeof saved.weightPct === "number") state.weightPct = saved.weightPct;
}
function snapshotState() { return state; }
module.exports = { render, saveHotState, loadHotState, snapshotState };
"#;
        let ok_reload = view
            .hot_reload_rune_companion(
                &rune_prog,
                vec!["ReadBoundResource".into(), "UpdateBoundObject".into()],
                good_v2,
                cx,
            )
            .expect("v2 reload response");
        match ok_reload {
            RuneBridgeResponse::Applied {
                revision,
                snapshot_state,
                ..
            } => {
                assert_eq!(revision, 2);
                assert_eq!(
                    snapshot_state
                        .as_ref()
                        .and_then(|v| v.get("verdict"))
                        .and_then(|v| v.as_str()),
                    Some("verified-from-gpui")
                );
            }
            other => panic!("expected Applied rev 2 from live theo-rune VM, got {other:?}"),
        }
        assert_eq!(view.rune_companion_revision(), Some(2));

        // Crash standalone theo-rune -> honest disconnect -> respawn & re-sync under advancing epoch!
        view.simulate_rune_companion_crash(cx);
        assert!(!view.rune_companion_connected());
        let reconnected = view
            .recover_rune_companion_after_crash(cx)
            .expect("reconnect standalone theo-rune");
        assert!(reconnected);
        assert!(view.rune_companion_connected());
        let rune_pid_2 = view.rune_companion_pid().expect("respawned theo-rune PID");
        assert_ne!(rune_pid_1, rune_pid_2);
        assert!(view.rune_companion_epoch().unwrap() > rune_epoch_1);
        assert_eq!(view.identities.agent_count(), 1);

        view.disconnect_rune_companion(cx);
        assert!(!view.rune_companion_connected());

        view.sync_from_canonical_owner(cx)
            .expect("sync from canonical owner");
        assert_eq!(view.identities.agent_count(), 1);
        assert_eq!(view.responsibilities[0].status, ResponsibilityStatus::Current);
        assert_eq!(
            view.responsibilities[0]
                .last_receipt
                .as_ref()
                .map(|r| r.summary.as_str()),
            Some("Detected Ladybird 2026.49.2 release update while views were closed")
        );
        let adopted = view.adopt_unsaved_draft(cx).expect("adopt draft");
        assert!(matches!(adopted, DraftAdoptionOutcome::ReadyToPublish { .. }));
        assert_eq!(
            view.shared_object.as_ref().unwrap().body,
            "Follow-up note retained across collapse"
        );

        // Real SIGKILL browser crash leaves workspace, Theorem object, and responsibilities intact & relaunches cleanly!
        view.simulate_browser_crash(cx);
        assert!(view.browser_crashed);
        assert!(view.shared_object.is_some());
        assert_eq!(view.responsibilities.len(), 1);
        // Stale dispatch rejected while crashed.
        let stale_post_crash = view.agent_observe_telegraph_and_click("#expand-btn", "stale", false, cx);
        assert!(matches!(stale_post_crash, Err(DispatchRefusal::HumanDriveMode)));
        view.relaunch_browser(cx).expect("relaunch Ladybird");
        assert!(!view.browser_crashed);
    });

    // Render final mounted GPUI frame with all live elements visible!
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    })
    .expect("final GPUI render");
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn ptl_at_03_mounted_presence_view_zero_copy_hub_lease_guard_lifetime(cx: &mut TestAppContext) {
    use std::any::Any;
    use std::time::Duration;

    use platinum_ladybird::LadybirdHubClient;

    let hub_path = LadybirdHubClient::default_hub_path();
    assert!(hub_path.exists(), "Ladybird hub binary must exist");

    let profile_dir = TempDir::new().expect("profile dir");
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(
                DesktopLaunchConfig {
                    profile_dir: profile_dir.path().to_path_buf(),
                    legacy_profile_dir: None,
                    workspace_roots: vec![],
                },
                Arc::new(MemoryCredentialStore::new()),
            )
            .expect("load controller")
        })
    });
    let (_handle, workbench) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1200.0), px(800.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(controller.clone(), window, cx)),
        )
        .expect("open window")
    });
    let presence = workbench.read_with(cx, |wb, _| wb.presence_browser());

    let mut hub =
        LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10)).expect("spawn hub");
    let view_id = hub
        .create_view(320, 200, 2.0, Duration::from_secs(10))
        .expect("create view");
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#129944\"></body></html>",
    )
    .expect("load emerald");
    let frame1 = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive frame 1");
    let f1_w = frame1.width;
    let f1_h = frame1.height;

    let mut simulated_gpu_release: Option<Arc<dyn Any + Send + Sync>> = None;
    presence.update(cx, |view, cx| {
        view.set_open(true, cx);
        assert!(
            view.present_zero_copy_hub_frame(frame1, cx)
                .expect("mount zero-copy hub frame")
        );
        let e2e = view
            .end_to_end_telemetry
            .as_ref()
            .expect("zero-copy telemetry");
        assert_eq!(e2e.mode, BrowserPresentationMode::DirectGpuiSurface);
        assert!(e2e.zero_copy);
        assert_eq!(e2e.total_cpu_copies, 0);
        assert_eq!(e2e.total_gpu_copies, 0);

        let leased = view
            .direct_pane_surface()
            .expect("direct pane surface lease active");
        assert_eq!(leased.presented_size_px, (f1_w, f1_h));
        assert!(leased.backing_size_px.0 >= f1_w && leased.backing_size_px.1 >= f1_h);
        // Simulate GPUI's vendored Metal renderer retaining `Surface::release(lease_guard.clone())`.
        simulated_gpu_release = Some(leased.lease_guard.clone());
    });

    let releases_before_frame2 = hub.release_stats().releases_sent;

    // Load a second page -> publishing frame 2 supersedes slot 0 while simulated GPU STILL holds frame 1!
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#cc2233\"></body></html>",
    )
    .expect("load crimson");
    let frame2 = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive frame 2");
    let releases_after_recv2 = hub.release_stats().releases_sent;

    presence.update(cx, |view, cx| {
        assert!(
            view.present_zero_copy_hub_frame(frame2, cx)
                .expect("mount frame 2 while GPU still holds frame 1")
        );
    });

    // Even after UI swapped to frame 2, frame 1's backing store MUST NOT have released yet!
    assert_eq!(
        hub.release_stats().releases_sent,
        releases_after_recv2,
        "frame 1 backing store must remain held while simulated GPU still owns Surface::release"
    );
    assert!(releases_after_recv2 >= releases_before_frame2);

    // Dropping the simulated GPU command buffer's `Surface::release` from a background thread
    // MUST release frame 1's backing store back to `ladybird-hub` strictly once!
    let guard = simulated_gpu_release.take().expect("gpu guard");
    thread::spawn(move || drop(guard))
        .join()
        .expect("background GPU release thread");
    assert_eq!(
        hub.release_stats().releases_sent,
        releases_after_recv2 + 1,
        "final Surface::release drop MUST fire ladybird-hub release_backing_store strictly once"
    );

    hub.close_view(view_id);
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn mounted_zero_copy_hub_url_interactive_controls_approval_gate_and_rune_owner_round_trip(
    cx: &mut TestAppContext,
) {
    let fixture = LocalFixtureServer::start(WITNESS_HTML);
    let profile_dir = TempDir::new().expect("profile dir");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio rt");
    let server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-local",
            "travis",
            "tok-hub-ui",
            None,
            LocalProviderMode::default(),
        ))
        .expect("start LocalTheoremServer");
    let server_url = server.base_url();

    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(
                DesktopLaunchConfig {
                    profile_dir: profile_dir.path().to_path_buf(),
                    legacy_profile_dir: None,
                    workspace_roots: vec![],
                },
                Arc::new(MemoryCredentialStore::new()),
            )
            .expect("load controller")
        })
    });
    let (handle, workbench) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(controller.clone(), window, cx)),
        )
        .expect("open window")
    });
    let presence = workbench.read_with(cx, |wb, _| wb.presence_browser());

    // 1. Default DirectGpuiSurface mode MUST open real HTTP URLs over zero-copy LadybirdHubClient (0 CPU / 0 GPU copies!).
    presence.update(cx, |view, cx| {
        assert_eq!(
            view.presentation_mode,
            BrowserPresentationMode::DirectGpuiSurface
        );
        view.bind_theorem_owner(server_url.clone(), "tok-hub-ui", cx);
        view.open_live_ladybird_page(&fixture.url, cx)
            .expect("open live HTTP URL on zero-copy Hub");

        assert_eq!(view.page_title, "Ladybird 2026.49 Release Notes");
        assert!(view.direct_pane_surface().is_some());
        let e2e = view
            .end_to_end_telemetry
            .as_ref()
            .expect("zero-copy e2e telemetry");
        assert_eq!(e2e.mode, BrowserPresentationMode::DirectGpuiSurface);
        assert!(
            e2e.zero_copy,
            "default macOS DirectGpuiSurface path must be genuinely zero-copy (0 CPU / 0 GPU copies), got {e2e:?}"
        );
        assert_eq!(e2e.total_cpu_copies, 0);
        assert_eq!(e2e.total_gpu_copies, 0);

        // 2. Fileport AX + live click + live Keep without hardcoded #passage selector!
        let a11y = view
            .inspect_accessibility("#expand-btn", cx)
            .expect("fileport AX query");
        assert_eq!(a11y.role, "button");
        assert_eq!(a11y.label, "Expand compatibility matrix");

        view.cobrowse.set_mode(
            CoBrowseMode::Pair,
            Some((AgentId::new("theo-primary"), Some(RunId::new("run-hub-1")))),
            PresentationId::new("gpui-pane"),
            2_000,
        );
        let rcpt = view
            .agent_observe_telegraph_and_click(
                "#expand-btn",
                "Expanding compatibility matrix",
                false,
                cx,
            )
            .expect("zero-copy Hub click");
        assert_eq!(rcpt.outcome, ReceiptOutcome::Succeeded);

        let kept = view
            .keep_selection_to_theorem("", cx)
            .expect("Keep live selection without fallback CSS");
        assert_eq!(kept.object.revision, ObjectRevision(1));
        assert!(kept.object.body.contains("SharedImageBuffer"));

        // 3. Custom authored form with requires_approval: true action button MUST gate until approved!
        let custom_js = r#"
        export default defineForm({
          title: "Custom Approval Form",
          subtitle: "Interactive GPUI controls + approval gate",
          declared_capabilities: ["update_bound_object", "post_xanadu_finding"],
          initial_state: { custom_rationale: "Initial rationale", strict_mode: true, tier: "medium", weight: 0.7 },
          controls: [
            { kind: "toggle", control_id: "strict_mode", label: "Strict", value: true },
            { kind: "select", control_id: "tier", label: "Tier", options: ["low", "medium", "high"], selected: "medium" },
            { kind: "slider", control_id: "weight", label: "Weight", min: 0.0, max: 1.0, step: 0.1, value: 0.7 },
            { kind: "text_note", control_id: "custom_rationale", label: "Rationale", text: "Initial rationale" },
            { kind: "action_button", control_id: "gated_finding", label: "Publish Gated Finding", operation: "post_xanadu_finding", requires_approval: true }
          ]
        });
        "#;
        let form_id = ProgramId::new("custom-approval-form");
        view.load_authored_form(
            form_id.clone(),
            custom_js,
            BTreeSet::from([
                ProgramCapability::UpdateBoundObject,
                ProgramCapability::PostXanaduFinding,
            ]),
            vec![kept.object.resource_ref],
            cx,
        )
        .expect("load custom form");

        view.apply_authored_control(form_id, "gated_finding", FormControlValue::Trigger, cx)
            .expect("trigger gated_finding");
        assert!(
            view.xanadu_findings.is_empty(),
            "requires_approval: true must not execute before human approval"
        );
        assert!(view.pending_form_approval().is_some());
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render frame with pending form approval and interactive controls");

    presence.update(cx, |view, cx| {
        // Approve gated operation -> executes against LocalTheoremServer!
        view.decide_pending_form_approval(true, cx);
        assert!(view.pending_form_approval().is_none());
        assert_eq!(view.xanadu_findings.len(), 1);

        // 4. Standalone apps/theo-rune @platinum/host operation round-trip through PresenceBrowserView!
        let _ = view
            .connect_standalone_rune_companion(None, profile_dir.path(), true, cx)
            .expect("connect standalone theo-rune");
        let rune_prog = ProgramId::new("custom-approval-form");
        let rune_op_js = r#"
        const ui = require("@rune/ui");
        const host = require("@platinum/host");
        let requested = false;
        let lastReceipt = null;
        host.onReceipt.Connect((r) => { lastReceipt = r; });
        function render() {
          if (!requested) {
            requested = true;
            host.requestOperation("update_bound_object", "Rune companion save", "Saved from standalone Rune companion");
          }
          return ui.col({ pad: 8 }, [ui.text("Rune host test")]);
        }
        function snapshotState() { return { requested, lastReceipt }; }
        module.exports = { render, snapshotState, onHostReceipt(r) { lastReceipt = r; } };
        "#;
        let applied = view
            .hot_reload_rune_companion(
                &rune_prog,
                vec!["update_bound_object".into()],
                rune_op_js,
                cx,
            )
            .expect("reload rune_op_js");
        assert!(matches!(applied, RuneBridgeResponse::Applied { .. }));

        let drained = view
            .pump_rune_companion_operations(cx)
            .expect("pump rune companion operations");
        assert_eq!(drained, 1);
        assert_eq!(
            view.shared_object.as_ref().unwrap().revision,
            ObjectRevision(2)
        );
        assert_eq!(
            view.shared_object.as_ref().unwrap().body,
            "Saved from standalone Rune companion"
        );
        view.disconnect_rune_companion(cx);

        // 5. Escape dismissal closes the presence panel cleanly.
        assert!(view.open);
        view.dismiss_on_escape(cx);
        assert!(!view.open);
    });
}
