//! Real Retina Metal offscreen GPUI screenshots for Pass 5 Ladybird + Theo
//! Presence (`PTL-AT-19`).
//!
//! Run with:
//! `PLATINUM_SCREENSHOT_DIR=/path/to/out cargo test -p platinum-desktop --features ladybird-presence --test presence_screenshots`

#![cfg(feature = "ladybird-presence")]

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, HeadlessAppContext, WindowBounds, WindowOptions, px, size,
};
use platinum_core::browser::{CoBrowseMode, DispatchFence, TargetDescriptor, TelegraphedIntent};
use platinum_core::identity::{AgentId, BrowserPageId, ContentSelector, PresentationId, ProgramId};
use platinum_core::ids::{RequestId, RunId};
use platinum_core::theo_presence::{FormControlValue, ProgramCapability};
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{DesktopController, DesktopLaunchConfig, WorkbenchView};
use platinum_ladybird::BrowserInputEvent;
use platinum_theo::session::{DEPENDENCY_EVIDENCE_COMPARE_JS, HardwareCapabilityStatus};
use platinum_theorem::auth::MemoryCredentialStore;
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use tempfile::TempDir;

struct FixtureHttp {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FixtureHttp {
    fn start(html: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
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
            url: format!("http://127.0.0.1:{port}/spec"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for FixtureHttp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

const SHOT_HTML: &str = r#"<!doctype html>
<html>
<head><title>Ladybird 2026.49 Spec</title></head>
<body style="margin:0;padding:24px;background:#161b22;color:#e6edf3;font-family:system-ui,sans-serif">
  <h1 style="margin:0 0 12px 0;font-size:20px;color:#f0f6fc">Ladybird Multi-Process Frame Import</h1>
  <p id="passage" style="line-height:1.5;color:#c9d1d9">SharedImageBuffer publishes top-down BGRA IOSurface frames with explicit generation fences and reader GPU-completion leases.</p>
  <button id="btn" style="padding:8px 14px;background:#238636;color:#fff;border:0;border-radius:6px">Inspect Surface</button>
</body>
</html>"#;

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
    .expect("render frame");
    let img = cx
        .capture_screenshot(handle)
        .expect("capture Metal Retina screenshot");
    img.save(out_dir.join(filename))
        .expect("write PNG screenshot");
}

fn main() {
    let out_dir = std::env::var_os("PLATINUM_SCREENSHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/screenshots-presence"));
    std::fs::create_dir_all(&out_dir).expect("create output dir");

    let fixture = FixtureHttp::start(SHOT_HTML);
    let profile_dir = TempDir::new().expect("profile dir");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-local",
            "travis",
            "tok-shot",
            None,
            LocalProviderMode::default(),
        ))
        .expect("server");
    let server_url = server.base_url();

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );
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
            .expect("controller")
        })
    });
    let ctrl_clone = controller.clone();
    let (handle, workbench) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1400.0), px(880.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_clone.clone(), window, cx)),
        )
        .expect("open window")
    });
    let presence = workbench.read_with(&cx, |wb, _| wb.presence_browser());

    presence.update(&mut cx, |view, cx| {
        view.bind_theorem_owner(server_url.clone(), "tok-shot", cx);
        view.open_live_ladybird_page(&fixture.url, cx)
            .expect("open live Ladybird page");
        let _ = view.send_human_input(
            BrowserInputEvent::SelectElementText {
                css: "#passage".into(),
            },
            cx,
        );
        let kept = view
            .keep_selection_to_theorem("#passage", cx)
            .expect("keep");
        let form_id = ProgramId::new("dependency-evidence-compare");
        let caps = BTreeSet::from([
            ProgramCapability::ReadBoundResource,
            ProgramCapability::UpdateBoundObject,
            ProgramCapability::PostXanaduFinding,
            ProgramCapability::RequestResponsibility,
            ProgramCapability::ReadSignal,
        ]);
        let _ = view.load_authored_form(
            form_id.clone(),
            DEPENDENCY_EVIDENCE_COMPARE_JS,
            caps,
            vec![kept.object.resource_ref.clone()],
            cx,
        );
        let _ = view.apply_authored_control(
            form_id.clone(),
            "share_finding",
            FormControlValue::Trigger,
            cx,
        );
        let _ = view.apply_authored_control(form_id, "watch_dep", FormControlValue::Trigger, cx);
        view.theo.start_audio_boombox(
            "Ambient Focus",
            None,
            HardwareCapabilityStatus::Unmetered {
                reason: "unmetered".into(),
            },
            1_000.0,
        );
        view.cobrowse.set_mode(
            CoBrowseMode::Pair,
            Some((AgentId::new("theo-primary"), Some(RunId::new("run-1")))),
            PresentationId::new("gpui-pane"),
            1_500,
        );
        let fence: DispatchFence = view.cobrowse.observe_fresh();
        view.cobrowse.telegraph_intent(TelegraphedIntent {
            intent_id: RequestId::new("gated-1"),
            agent_id: AgentId::new("theo-primary"),
            page_id: BrowserPageId::new("lb-page-1"),
            target: TargetDescriptor {
                target_id: "btn".into(),
                role: "button".into(),
                label: "Inspect Surface".into(),
                selector: ContentSelector::DomSelector {
                    css: "#btn".into(),
                    text_offset: None,
                },
                bounding_box: None,
            },
            present_tense_summary: "Inspecting IOSurface metadata".into(),
            requires_approval: true,
            fence,
            created_at_ms: 1_600,
        });
        let _ = view.toggle_read_only_mirror(cx);
    });

    save_shot(
        &mut cx,
        handle,
        &out_dir,
        "01-ladybird-theo-presence-dark.png",
    );
    println!(
        "Captured Retina Metal screenshot to {}",
        out_dir.join("01-ladybird-theo-presence-dark.png").display()
    );

    presence.update(&mut cx, |view, cx| {
        view.set_open(false, cx);
    });
    save_shot(
        &mut cx,
        handle,
        &out_dir,
        "02-open-home-split-caps-dark.png",
    );
    println!(
        "Captured Retina Metal screenshot to {}",
        out_dir.join("02-open-home-split-caps-dark.png").display()
    );
}
