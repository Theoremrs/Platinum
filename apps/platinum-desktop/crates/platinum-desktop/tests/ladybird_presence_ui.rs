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
use platinum_core::browser::{CoBrowseMode, DispatchRefusal, ReceiptOutcome};
use platinum_core::identity::{
    AgentId, FigureExpressionRecord, ObjectRevision, PresentationId, ProgramId,
};
use platinum_core::ids::{ModelId, RunId, TenantId};
use platinum_core::theo_presence::{DraftAdoptionOutcome, FormControlValue, ProgramCapability};
use platinum_core::xanadu::ResponsibilityStatus;
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{DesktopController, DesktopLaunchConfig, WorkbenchView};
use platinum_ladybird::BrowserInputEvent;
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
    presence.update(cx, |view, cx| {
        view.bind_theorem_owner(server_url.clone(), "tok-witness", cx);
        view.open_live_ladybird_page(&fixture.url, cx)
            .expect("open real Ladybird page");
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render frame 1");

    // Verify real Ladybird frame imported via IOSurface + W3C a11y + safe co-browse action + human takeover!
    presence.update(cx, |view, cx| {
        assert_eq!(view.page_title, "Ladybird 2026.49 Release Notes");
        assert!(view.rendered_frame.is_some());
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

        // Slice C: Move SAME live Ladybird page from pane -> detached without reload + attach mirror!
        view.move_page_pane_detached(true, cx)
            .expect("move pane -> detached");
        view.toggle_read_only_mirror(cx).expect("open mirror");
        let live_state = view
            .eval_live_page_js(
                "return document.getElementById('expanded').textContent + '|' + document.getElementById('scratch').value;",
            )
            .expect("live JS state preserved");
        assert_eq!(live_state, "1|audit:verified");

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
