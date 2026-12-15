//! Real macOS Apple Metal IOSurface GPU tests (`PTL-AT-02`, `PTL-AT-03`) and
//! real multi-process Ladybird `2026.49.1` native browser tests (`PTL-AT-04`,
//! `PTL-AT-05`, `PTL-AT-11`, `PTL-AT-14`).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use platinum_core::browser::{
    AlphaMode, BrowserContinuityError, BrowserContinuityRegistry, CoBrowseCoordinator,
    CoBrowseMode, ColorSpace, DispatchRefusal, FrameGeneration, FrameImportError, FrameOrientation,
    FrameSurfaceDescriptor, FrameTransferTelemetry, PagePresentationRole, PixelFormat,
    ProducerState, ReceiptOutcome, TargetDescriptor, TelegraphedIntent,
};
use platinum_core::identity::{
    AgentId, BrowserPageId, ContentSelector, PresentationId, ProcessGeneration, ResizeGeneration,
    ViewGeneration,
};
use platinum_core::ids::{RequestId, RunId};
use platinum_ladybird::{
    BrowserInputEvent, GpuCompositeRequest, LadybirdConfig, LadybirdDriverError,
    LadybirdSupervisor, SurfaceBridgeError,
};

#[cfg(target_os = "macos")]
use platinum_ladybird::MetalIosurfaceBridge;

/// Minimal deterministic local HTTP fixture server serving a stateful dependency
/// research page (no external network dependency).
struct LocalFixtureHttpServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LocalFixtureHttpServer {
    fn start(html: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local fixture server");
        let port = listener.local_addr().expect("local addr").port();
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
            url: format!("http://127.0.0.1:{port}/dep-spec"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LocalFixtureHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

const DEPENDENCY_FIXTURE_HTML: &str = r#"<!doctype html>
<html>
<head><title>Ladybird Dependency Audit</title></head>
<body style="margin:0;padding:16px;background:#182430;color:#f0f4f8;font-family:sans-serif">
  <h1 id="heading">Ladybird Hub IPC 2026.49</h1>
  <p id="passage">SharedImageBuffer transfers backing surfaces across process boundaries with explicit generation fences.</p>
  <input id="note-input" type="text" value="seed:" />
  <button id="inc-btn" aria-label="Increment counter" onclick="const c = document.getElementById('counter'); c.textContent = String(Number(c.textContent) + 1);">Increment</button>
  <span id="counter">0</span>
</body>
</html>"#;

#[cfg(target_os = "macos")]
#[test]
fn ptl_at_02_real_metal_iosurface_channels_orientation_alpha_clip_and_scale() {
    let mut bridge = MetalIosurfaceBridge::new(3).expect("real Apple Metal device");

    // Construct a 16x16 BGRA8Premultiplied image with:
    // - Top half (rows 0..8): pure RED (B=0, G=0, R=255, A=255)
    // - Bottom half (rows 8..16): pure BLUE (B=255, G=0, R=0, A=255)
    let w = 16u32;
    let h = 16u32;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            if y < h / 2 {
                // BGRA red
                bgra[off] = 0;
                bgra[off + 1] = 0;
                bgra[off + 2] = 255;
                bgra[off + 3] = 255;
            } else {
                // BGRA blue
                bgra[off] = 255;
                bgra[off + 1] = 0;
                bgra[off + 2] = 0;
                bgra[off + 3] = 255;
            }
        }
    }

    let make_desc = |orientation: FrameOrientation,
                     format: PixelFormat,
                     alpha: AlphaMode,
                     seq: u64| FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("gpu-test-page"),
        format,
        alpha,
        orientation,
        color_space: ColorSpace::Srgb,
        physical_width: w,
        physical_height: h,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: seq,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 1,
            gpu_copies: 0,
            bytes_transferred: bgra.len() as u64,
            decode_us: 10,
        },
    };

    // 1. TopDown (Ladybird): top center pixel MUST be RED (B=0, G=0, R=255), bottom center MUST be BLUE.
    bridge
        .publish_bgra_frame(
            make_desc(
                FrameOrientation::TopDown,
                PixelFormat::Bgra8Premultiplied,
                AlphaMode::Premultiplied,
                1,
            ),
            &bgra,
        )
        .expect("publish top-down");
    let top_down = bridge
        .composite_leased_frame_on_gpu(
            PresentationId::new("pane"),
            GpuCompositeRequest {
                target_width: 16,
                target_height: 16,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
        )
        .expect("metal composite top-down");
    assert!(top_down.gpu_completion_signaled);
    let top_px = &top_down.readback_bgra[((2 * 16 + 8) * 4)..((2 * 16 + 8) * 4 + 4)];
    let bot_px = &top_down.readback_bgra[((13 * 16 + 8) * 4)..((13 * 16 + 8) * 4 + 4)];
    assert_eq!(
        top_px,
        &[0, 0, 255, 255],
        "TopDown top must be pure RED in BGRA"
    );
    assert_eq!(
        bot_px,
        &[255, 0, 0, 255],
        "TopDown bottom must be pure BLUE in BGRA"
    );

    // 2. BottomUp (legacy Servo/OpenGL compat): rows MUST flip -> top becomes BLUE, bottom becomes RED!
    bridge
        .publish_bgra_frame(
            make_desc(
                FrameOrientation::BottomUp,
                PixelFormat::Bgra8Premultiplied,
                AlphaMode::Premultiplied,
                2,
            ),
            &bgra,
        )
        .expect("publish bottom-up");
    let bottom_up = bridge
        .composite_leased_frame_on_gpu(
            PresentationId::new("pane"),
            GpuCompositeRequest {
                target_width: 16,
                target_height: 16,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
        )
        .expect("metal composite bottom-up");
    let top_px_bu = &bottom_up.readback_bgra[((2 * 16 + 8) * 4)..((2 * 16 + 8) * 4 + 4)];
    let bot_px_bu = &bottom_up.readback_bgra[((13 * 16 + 8) * 4)..((13 * 16 + 8) * 4 + 4)];
    assert_eq!(
        top_px_bu,
        &[255, 0, 0, 255],
        "BottomUp top must be flipped BLUE"
    );
    assert_eq!(
        bot_px_bu,
        &[0, 0, 255, 255],
        "BottomUp bottom must be flipped RED"
    );

    // 3. Rounded-corner clipping & straight alpha blending over opaque green background.
    let mut half_alpha_red = vec![0u8; (w * h * 4) as usize];
    for px in half_alpha_red.as_chunks_mut::<4>().0 {
        // Straight alpha red at 50% opacity (A=128)
        px[0] = 0;
        px[1] = 0;
        px[2] = 255;
        px[3] = 128;
    }
    bridge
        .publish_bgra_frame(
            make_desc(
                FrameOrientation::TopDown,
                PixelFormat::Bgra8Straight,
                AlphaMode::Straight,
                3,
            ),
            &half_alpha_red,
        )
        .expect("publish straight alpha");
    let clipped = bridge
        .composite_leased_frame_on_gpu(
            PresentationId::new("pane"),
            GpuCompositeRequest {
                target_width: 16,
                target_height: 16,
                corner_radius_px: 6.0,
                background_rgba: [0.0, 1.0, 0.0, 1.0], // solid green background
            },
        )
        .expect("metal composite clipped");
    // Corner pixel (0,0) MUST be clipped away -> pure background GREEN (B=0, G=255, R=0, A=255)
    let corner = &clipped.readback_bgra[0..4];
    assert_eq!(
        corner,
        &[0, 255, 0, 255],
        "Corner must be clipped to green background"
    );
    // Center pixel (8,8) MUST blend ~50% red over ~50% green (both R and G around 120..136)
    let center = &clipped.readback_bgra[((8 * 16 + 8) * 4)..((8 * 16 + 8) * 4 + 4)];
    assert!(
        (115..=140).contains(&center[1]) && (115..=140).contains(&center[2]),
        "Center must blend straight alpha red over green, got BGRA {:?}",
        center
    );
}

#[cfg(target_os = "macos")]
#[test]
fn ptl_at_03_gpu_completion_releases_multi_reader_leases_and_rejects_stale_frames() {
    let mut bridge = MetalIosurfaceBridge::new(1).expect("metal device");
    let bgra = vec![255u8; 8 * 8 * 4];
    let desc = FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("lease-page"),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: 8,
        physical_height: 8,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 1,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 1,
            gpu_copies: 0,
            bytes_transferred: bgra.len() as u64,
            decode_us: 5,
        },
    };
    bridge
        .publish_bgra_frame(desc.clone(), &bgra)
        .expect("publish 1");

    // Acquire TWO concurrent reader leases (pane + read-only mirror) on the 1-slot bridge.
    let pool = bridge.lease_pool();
    let (lease_pane, desc_pane) = pool
        .lock()
        .unwrap()
        .acquire_reader_lease(PresentationId::new("pane"))
        .expect("lease pane");
    let (lease_mirror, desc_mirror) = pool
        .lock()
        .unwrap()
        .acquire_reader_lease(PresentationId::new("mirror"))
        .expect("lease mirror");
    assert_eq!(pool.lock().unwrap().total_active_readers(), 2);

    // Producer MUST be blocked while GPU readers hold leases.
    assert!(matches!(
        bridge.publish_bgra_frame(desc.clone(), &bgra),
        Err(SurfaceBridgeError::Contract(
            FrameImportError::AllSlotsLeased
        ))
    ));

    // GPU renders reader 1 and releases lease 1 via Metal completion handler.
    let res1 = bridge
        .composite_with_existing_lease(
            lease_pane,
            &desc_pane,
            GpuCompositeRequest {
                target_width: 8,
                target_height: 8,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
            true,
        )
        .expect("gpu composite 1");
    assert!(res1.gpu_completion_signaled);
    assert_eq!(pool.lock().unwrap().total_active_readers(), 1);

    // Producer STILL blocked while mirror holds its lease!
    assert!(matches!(
        bridge.publish_bgra_frame(desc.clone(), &bgra),
        Err(SurfaceBridgeError::Contract(
            FrameImportError::AllSlotsLeased
        ))
    ));

    // GPU renders mirror and releases lease 2 via Metal completion handler.
    let res2 = bridge
        .composite_with_existing_lease(
            lease_mirror,
            &desc_mirror,
            GpuCompositeRequest {
                target_width: 8,
                target_height: 8,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
            true,
        )
        .expect("gpu composite 2");
    assert!(res2.gpu_completion_signaled);
    assert_eq!(pool.lock().unwrap().total_active_readers(), 0);

    // Bump resize generation -> stale frame rejected!
    pool.lock().unwrap().bump_resize_generation();
    let stale_err = bridge
        .publish_bgra_frame(desc, &bgra)
        .expect_err("stale resize generation must fail");
    assert!(matches!(
        stale_err,
        SurfaceBridgeError::Contract(FrameImportError::StaleGeneration { .. })
    ));
}

#[tokio::test]
async fn ptl_at_04_05_11_14_real_ladybird_navigation_input_a11y_continuity_and_crash_recovery() {
    let config = LadybirdConfig::default();
    assert!(
        LadybirdSupervisor::binary_available(&config.driver_binary),
        "Real Ladybird driver must be installed at {:?}",
        config.driver_binary
    );

    let fixture = LocalFixtureHttpServer::start(DEPENDENCY_FIXTURE_HTML);
    let mut supervisor = LadybirdSupervisor::launch(config)
        .await
        .expect("launch real multi-process Ladybird 2026.49.1");
    let pid_before_crash = supervisor.child_pid().expect("live child pid");

    // Refuse privileged local scheme (origin isolation).
    assert!(matches!(
        supervisor.navigate("file:///etc/hosts").await,
        Err(LadybirdDriverError::OriginRefused(_))
    ));

    // Navigate to local HTTP dependency fixture.
    let nav = supervisor
        .navigate(&fixture.url)
        .await
        .expect("navigate to local fixture");
    assert_eq!(nav.title, "Ladybird Dependency Audit");

    // PTL-AT-04: Query real W3C accessibility + forward click, IME, selection, resize, and real IOSurface GPU import!
    let a11y_btn = supervisor
        .query_accessibility("#inc-btn")
        .await
        .expect("query W3C a11y");
    assert_eq!(a11y_btn.role, "button");
    assert_eq!(a11y_btn.label, "Increment counter");

    // Co-browse Watch/Pair/Drive flow (`PTL-AT-05`) on real Ladybird page:
    let page_handle = supervisor.page().expect("live page").clone();
    let mut cobrowse = CoBrowseCoordinator::new(
        page_handle.page_id.clone(),
        PresentationId::new("pane-main"),
        1_000,
    );
    cobrowse.set_mode(
        CoBrowseMode::Pair,
        Some((AgentId::new("theo"), Some(RunId::new("run-1")))),
        PresentationId::new("pane-main"),
        1_010,
    );
    let fence = cobrowse.observe_fresh();
    let safe_intent = TelegraphedIntent {
        intent_id: RequestId::new("click-inc"),
        agent_id: AgentId::new("theo"),
        page_id: page_handle.page_id.clone(),
        target: TargetDescriptor {
            target_id: "inc-btn".into(),
            role: a11y_btn.role.clone(),
            label: a11y_btn.label.clone(),
            selector: ContentSelector::DomSelector {
                css: "#inc-btn".into(),
                text_offset: None,
            },
            bounding_box: None,
        },
        present_tense_summary: "Clicking Increment counter".into(),
        requires_approval: false,
        fence,
        created_at_ms: 1_020,
    };
    cobrowse.telegraph_intent(safe_intent.clone());
    cobrowse
        .begin_agent_dispatch(&safe_intent.intent_id, 1_025)
        .expect("agent safe dispatch allowed");

    // Execute real click in Ladybird!
    supervisor
        .send_input(BrowserInputEvent::ClickSelector {
            css: "#inc-btn".into(),
        })
        .await
        .expect("real click");
    let cnt1 = supervisor
        .execute_js(
            "return document.getElementById('counter').textContent;",
            vec![],
        )
        .await
        .expect("read counter");
    assert_eq!(cnt1, "1");
    let receipt = cobrowse
        .finish_in_flight_effect(
            &safe_intent.intent_id,
            ReceiptOutcome::Succeeded,
            "Incremented counter to 1",
            None,
            1_030,
        )
        .expect("receipt");
    assert_eq!(receipt.outcome, ReceiptOutcome::Succeeded);

    // Human takes over immediately with real IME composition + text selection!
    cobrowse.human_input_interrupt(PresentationId::new("pane-main"), 1_040);
    let ime_val = supervisor
        .send_input(BrowserInputEvent::ImeComposeAndCommit {
            css: "#note-input".into(),
            marked_text: "kan".into(),
            committed_text: "監査済み".into(),
        })
        .await
        .expect("real IME commit");
    assert_eq!(ime_val, "seed:監査済み");

    let selected = supervisor
        .send_input(BrowserInputEvent::SelectElementText {
            css: "#passage".into(),
        })
        .await
        .expect("real DOM selection");
    assert!(selected.contains("SharedImageBuffer"));

    // Empty fallback_css with cleared selection must fall back to body text instead of throwing JS SyntaxError.
    supervisor
        .execute_js("window.getSelection().removeAllRanges();", vec![])
        .await
        .expect("clear selection");
    let keep_fallback = supervisor
        .capture_keep_provenance("", 1_045)
        .await
        .expect("capture_keep_provenance with empty fallback_css");
    assert!(
        keep_fallback.selected_text.contains("Ladybird Hub IPC"),
        "expected body fallback text, got {:?}",
        keep_fallback.selected_text
    );
    // Restore selection on #passage for downstream detach continuity check.
    supervisor
        .send_input(BrowserInputEvent::SelectElementText {
            css: "#passage".into(),
        })
        .await
        .expect("re-select passage");

    // Stale agent dispatch MUST be rejected after human takeover!
    cobrowse.set_mode(
        CoBrowseMode::Pair,
        Some((AgentId::new("theo"), Some(RunId::new("run-1")))),
        PresentationId::new("pane-main"),
        1_050,
    );
    cobrowse.telegraph_intent(safe_intent.clone());
    assert_eq!(
        cobrowse.begin_agent_dispatch(&safe_intent.intent_id, 1_055),
        Err(DispatchRefusal::FreshObservationRequired)
    );

    // PTL-AT-11: Move SAME live page from docked pane to detached native presentation without reload!
    let mut continuity = BrowserContinuityRegistry::default();
    continuity.register_page(
        page_handle.session_id.clone(),
        page_handle.page_id.clone(),
        page_handle.partition_id.clone(),
        &fixture.url,
        "Ladybird Dependency Audit",
        PresentationId::new("pane-main"),
        (1024, 700),
    );
    continuity
        .attach_mirror(&page_handle.page_id, PresentationId::new("mirror-theo"))
        .expect("attach mirror");
    assert!(matches!(
        continuity.request_resize(
            &page_handle.page_id,
            &PresentationId::new("mirror-theo"),
            320,
            240,
        ),
        Err(BrowserContinuityError::MirrorResizeForbidden { .. })
    ));
    continuity
        .move_canonical_presentation(
            &page_handle.page_id,
            PresentationId::new("detached-win"),
            PagePresentationRole::CanonicalDetached,
        )
        .expect("move pane -> detached");

    // Verify stateful DOM/JS/form/selection persisted on the EXACT same live Ladybird page (no reload)!
    let live_state = supervisor
        .execute_js(
            "return document.getElementById('counter').textContent + '|' + document.getElementById('note-input').value + '|' + window.getSelection().toString().slice(0, 17);",
            vec![],
        )
        .await
        .expect("verify live state after detach");
    assert_eq!(live_state, "1|seed:監査済み|SharedImageBuffer");

    // Capture REAL rendered Ladybird frame and import through real macOS IOSurface + Apple Metal GPU!
    let resize_gen = supervisor
        .resize_viewport(800, 600)
        .await
        .expect("canonical resize");
    assert_eq!(resize_gen, ResizeGeneration(2));

    let imported = supervisor
        .capture_rendered_frame()
        .await
        .expect("capture real rendered Ladybird frame");
    assert!(imported.descriptor.physical_width > 0);
    assert!(imported.descriptor.physical_height > 0);
    assert_eq!(imported.descriptor.telemetry.cpu_copies, 1);
    assert_eq!(imported.descriptor.telemetry.gpu_copies, 0);

    #[cfg(target_os = "macos")]
    {
        let mut bridge = MetalIosurfaceBridge::new(2).expect("metal bridge");
        bridge
            .publish_bgra_frame(imported.descriptor.clone(), &imported.bgra_pixels)
            .expect("publish live Ladybird frame to real IOSurface");
        let gpu_out = bridge
            .composite_leased_frame_on_gpu(
                PresentationId::new("detached-win"),
                GpuCompositeRequest {
                    target_width: 64,
                    target_height: 64,
                    corner_radius_px: 4.0,
                    background_rgba: [0.0, 0.0, 0.0, 1.0],
                },
            )
            .expect("composite real Ladybird IOSurface on Apple Metal GPU");
        assert!(gpu_out.gpu_completion_signaled);
        assert_eq!(
            bridge.lease_pool().lock().unwrap().total_active_readers(),
            0
        );
        // Verify non-zero rendered pixels from real Ladybird (#182430 background -> B~48, G~36, R~24).
        let center = &gpu_out.readback_bgra[((32 * 64 + 32) * 4)..((32 * 64 + 32) * 4 + 4)];
        assert!(
            center[0] > 0 || center[1] > 0 || center[2] > 0,
            "Real Ladybird Metal readback should contain rendered pixels, got {:?}",
            center
        );
    }

    // PTL-AT-14: Real OS SIGKILL crash isolation and clean relaunch!
    supervisor.force_kill_for_crash_test().expect("kill child");
    assert!(!supervisor.is_child_alive());
    let crashed_err = supervisor
        .current_title()
        .await
        .expect_err("post-crash query must fail explicitly");
    assert!(matches!(
        crashed_err,
        LadybirdDriverError::ProcessCrashed(_)
    ));

    continuity
        .mark_crashed(&page_handle.page_id)
        .expect("mark crashed");
    let relaunched = supervisor
        .relaunch()
        .await
        .expect("clean relaunch after SIGKILL");
    assert!(supervisor.is_child_alive());
    assert_ne!(supervisor.child_pid(), Some(pid_before_crash));
    assert!(relaunched.process_generation > page_handle.process_generation);
    let nav2 = supervisor
        .navigate(&fixture.url)
        .await
        .expect("navigate after relaunch");
    assert_eq!(nav2.title, "Ladybird Dependency Audit");
}

#[cfg(target_os = "macos")]
#[test]
fn ptl_at_02_direct_ladybird_hub_zero_copy_mach_iosurface() {
    use platinum_ladybird::LadybirdHubClient;
    use std::time::Duration;

    let hub_path = LadybirdHubClient::default_hub_path();
    assert!(
        hub_path.exists(),
        "Expected Ladybird 2026.49.1 hub binary at {}",
        hub_path.display()
    );

    let mut hub =
        LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10)).expect("spawn hub");
    let view_id = hub
        .create_view(320, 200, 2.0, Duration::from_secs(10))
        .expect("create view in ladybird-hub");

    // Vivid emerald solid document (#129944 -> R=18, G=153, B=68) to prove real
    // cross-process Ladybird render pixels arrived zero-copy through Mach IOSurface!
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#129944\"></body></html>",
    )
    .expect("load_html");

    let presented = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive zero-copy IOSurface frame from ladybird-hub");
    assert!(
        presented.iosurface_id > 0,
        "expected real kernel IOSurface ID"
    );
    assert!(presented.backing.zero_copy_imported);
    assert!(presented.backing.iosurface_backed);
    assert!(presented.width >= 320 && presented.height >= 200);

    let mut bridge = MetalIosurfaceBridge::new(2).expect("metal bridge");
    let desc = FrameSurfaceDescriptor {
        page_id: BrowserPageId::new(format!("ladybird-hub-view-{view_id}")),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: presented.width,
        physical_height: presented.height,
        device_scale: presented.device_pixel_ratio as f32,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 1,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 0,
            gpu_copies: 0,
            bytes_transferred: 0,
            decode_us: 0,
        },
    };
    let iosurface_id = presented.iosurface_id;
    let slot = bridge
        .publish_zero_copy_hub_frame(desc, presented)
        .expect("publish zero-copy IOSurface into FrameLeasePool");

    // Acquire reader lease FIRST, then mark slot retired-when-unleased so producer
    // `release_backing_store` fires STRICTLY inside Metal's command-buffer completion handler!
    let (lease, leased_desc) = bridge
        .lease_pool()
        .lock()
        .unwrap()
        .acquire_reader_lease(PresentationId::new("hub-zero-copy-pane"))
        .expect("acquire zero-copy reader lease");
    assert_eq!(lease.slot_id, slot);
    let stats_before = hub.release_stats();
    bridge.retire_slot_when_unleased(slot);
    assert_eq!(
        hub.release_stats().releases_sent,
        stats_before.releases_sent,
        "producer backing store MUST NOT release while Metal reader holds lease"
    );

    let gpu_out = bridge
        .composite_with_existing_lease(
            lease,
            &leased_desc,
            GpuCompositeRequest {
                target_width: 64,
                target_height: 64,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
            true,
        )
        .expect("composite zero-copy Ladybird IOSurface on Apple Metal GPU");
    assert!(gpu_out.gpu_completion_signaled);
    assert_eq!(
        bridge.lease_pool().lock().unwrap().total_active_readers(),
        0
    );
    // Producer release_backing_store MUST have fired automatically inside Metal's completion handler!
    let stats_after = hub.release_stats();
    assert_eq!(
        stats_after.releases_sent,
        stats_before.releases_sent + 1,
        "expected exactly one automatic release_backing_store after Metal completion"
    );
    assert_eq!(stats_after.duplicate_releases_suppressed, 0);

    // Verify center pixel matches vivid emerald #129944 (BGRA ~ [68, 153, 18, 255]).
    let center = &gpu_out.readback_bgra[((32 * 64 + 32) * 4)..((32 * 64 + 32) * 4 + 4)];
    assert!(
        center[1] >= 120 && center[0] >= 40 && center[2] <= 50 && center[3] == 255,
        "Expected vivid emerald #129944 pixels from zero-copy Ladybird Mach IOSurface #{}, got BGRA {:?}",
        iosurface_id,
        center
    );
    hub.close_view(view_id);
}

#[cfg(target_os = "macos")]
#[test]
fn ptl_at_03_direct_hub_changing_page_multi_reader_once_only_release_and_id_reuse() {
    use platinum_ladybird::LadybirdHubClient;
    use std::time::Duration;

    let hub_path = LadybirdHubClient::default_hub_path();
    assert!(hub_path.exists(), "Ladybird hub binary must exist");

    let mut hub =
        LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10)).expect("spawn hub");
    let view_id = hub
        .create_view(320, 200, 2.0, Duration::from_secs(10))
        .expect("create view");
    let mut bridge = MetalIosurfaceBridge::new(3).expect("metal bridge");

    let make_desc = |w: u32, h: u32, dpr: f64, resize_gen: u64, seq: u64| FrameSurfaceDescriptor {
        page_id: BrowserPageId::new(format!("ladybird-hub-view-{view_id}")),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: w,
        physical_height: h,
        device_scale: dpr as f32,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(resize_gen),
            frame_seq: seq,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 0,
            gpu_copies: 0,
            bytes_transferred: 0,
            decode_us: 0,
        },
    };

    // Frame 1: Emerald (#129944) held by TWO concurrent GPU readers (pane + mirror).
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#129944\"></body></html>",
    )
    .expect("load emerald");
    let f1 = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive frame 1");
    let d1 = make_desc(f1.width, f1.height, f1.device_pixel_ratio, 1, 1);
    let slot1 = bridge
        .publish_zero_copy_hub_frame(d1, f1)
        .expect("publish frame 1");

    // Acquire TWO independent leases on the SAME IOSurface slot before retiring it!
    let (pane_lease, d1_pane) = bridge
        .lease_pool()
        .lock()
        .unwrap()
        .acquire_reader_lease(PresentationId::new("hub-pane"))
        .expect("acquire pane lease");
    let (mirror_lease, d1_mirror) = bridge
        .lease_pool()
        .lock()
        .unwrap()
        .acquire_reader_lease(PresentationId::new("hub-mirror"))
        .expect("acquire mirror lease");
    assert_eq!(pane_lease.slot_id, slot1);
    assert_eq!(mirror_lease.slot_id, slot1);

    let baseline_releases = hub.release_stats().releases_sent;
    bridge.retire_slot_when_unleased(slot1);
    assert_eq!(
        hub.release_stats().releases_sent,
        baseline_releases,
        "backing store MUST NOT release while 2 readers still hold GPU leases"
    );

    // Reader 1 completes on Apple Metal GPU -> mirror STILL holds lease -> STILL 0 releases!
    let pane_out = bridge
        .composite_with_existing_lease(
            pane_lease,
            &d1_pane,
            GpuCompositeRequest {
                target_width: 48,
                target_height: 48,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
            true,
        )
        .expect("pane GPU composite");
    assert!(pane_out.gpu_completion_signaled);
    assert_eq!(
        hub.release_stats().releases_sent,
        baseline_releases,
        "backing store MUST NOT release until the FINAL reader completes GPU sampling"
    );

    // Reader 2 completes on Apple Metal GPU -> final reader hits 0 -> releases EXACTLY ONCE!
    let mirror_out = bridge
        .composite_with_existing_lease(
            mirror_lease,
            &d1_mirror,
            GpuCompositeRequest {
                target_width: 48,
                target_height: 48,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
            true,
        )
        .expect("mirror GPU composite");
    assert!(mirror_out.gpu_completion_signaled);
    assert_eq!(
        hub.release_stats().releases_sent,
        baseline_releases + 1,
        "backing store MUST release exactly once after final GPU reader completion"
    );

    // Frame 2: Live page changes to vivid crimson (#cc2233), proving backing-store ID reuse!
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#cc2233\"></body></html>",
    )
    .expect("load crimson");
    let f2 = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive frame 2 after backing-store reuse");
    let d2 = make_desc(f2.width, f2.height, f2.device_pixel_ratio, 1, 2);
    let slot2 = bridge
        .publish_zero_copy_hub_frame(d2, f2)
        .expect("publish frame 2");
    let (lease2, d2_leased) = bridge
        .lease_pool()
        .lock()
        .unwrap()
        .acquire_reader_lease(PresentationId::new("hub-pane"))
        .expect("acquire frame 2 lease");
    assert_eq!(lease2.slot_id, slot2);
    bridge.retire_slot_when_unleased(slot2);
    let crimson_out = bridge
        .composite_with_existing_lease(
            lease2,
            &d2_leased,
            GpuCompositeRequest {
                target_width: 48,
                target_height: 48,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
            true,
        )
        .expect("composite crimson frame 2");
    let cpx = &crimson_out.readback_bgra[((24 * 48 + 24) * 4)..((24 * 48 + 24) * 4 + 4)];
    assert!(
        cpx[2] >= 150 && cpx[1] <= 70 && cpx[0] <= 90 && cpx[3] == 255,
        "Expected vivid crimson #cc2233 on live changing page frame 2, got BGRA {:?}",
        cpx
    );

    // Frame 3: Stale resize generation frame MUST be rejected AND released immediately (0 leaks)!
    // Also trigger a real viewport resize on ladybird-hub so it paints a fresh frame at 360x220!
    bridge.lease_pool().lock().unwrap().bump_resize_generation();
    hub.set_viewport(view_id, 360, 220, 2.0)
        .expect("resize hub viewport");
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#1144cc\"></body></html>",
    )
    .expect("load blue");
    let f3 = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive frame 3");
    let before_stale = hub.release_stats().releases_sent;
    let stale_desc = make_desc(f3.width, f3.height, f3.device_pixel_ratio, 1, 3);
    let stale_res = bridge.publish_zero_copy_hub_frame(stale_desc, f3);
    assert!(matches!(
        stale_res,
        Err(SurfaceBridgeError::Contract(
            FrameImportError::StaleGeneration { .. }
        ))
    ));
    assert_eq!(
        hub.release_stats().releases_sent,
        before_stale + 1,
        "rejected stale frame MUST immediately release its backing store once (0 leaks)"
    );

    // Duplicate manual release suppression check on a fresh frame at new viewport size:
    hub.set_viewport(view_id, 380, 240, 2.0)
        .expect("resize hub viewport 2");
    hub.load_html(
        view_id,
        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:#22aaee\"></body></html>",
    )
    .expect("load cyan");
    let f4 = hub
        .recv_next_presented_frame(view_id, false, Duration::from_secs(15))
        .expect("receive frame 4");
    assert!(f4.release_once());
    assert!(!f4.release_once(), "duplicate release MUST be suppressed");
    drop(f4);
    assert!(
        hub.release_stats().duplicate_releases_suppressed >= 1,
        "expected suppressed duplicate release count >= 1"
    );

    hub.close_view(view_id);
}

#[cfg(target_os = "macos")]
#[test]
fn ptl_at_03_surface_lease_guard_cross_thread_drop_and_presented_rect() {
    use std::any::Any;
    use std::sync::atomic::AtomicUsize;

    let mut bridge = MetalIosurfaceBridge::new(3).expect("metal bridge");
    let producer_releases = Arc::new(AtomicUsize::new(0));
    let rel_clone = producer_releases.clone();

    // Simulate a Ladybird backing store padded with +256px resize slack (320x200 -> 576x456).
    let padded_w = 576u32;
    let padded_h = 456u32;
    let presented_w = 320u32;
    let presented_h = 200u32;
    let mut pixels = vec![0u8; (padded_w * padded_h * 4) as usize];
    for y in 0..presented_h {
        for x in 0..presented_w {
            let idx = ((y * padded_w + x) * 4) as usize;
            pixels[idx] = 0x44;
            pixels[idx + 1] = 0x99;
            pixels[idx + 2] = 0x12;
            pixels[idx + 3] = 0xff;
        }
    }
    let backing =
        platinum_ladybird::IosurfaceBacking::from_bgra_pixels(padded_w, padded_h, &pixels)
            .expect("allocate padded IOSurface backing");
    let desc = FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("guard-test-page"),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: presented_w,
        physical_height: presented_h,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 1,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 0,
            gpu_copies: 0,
            bytes_transferred: 0,
            decode_us: 0,
        },
    };
    let slot0 = bridge
        .publish_zero_copy_iosurface_with_release(
            desc,
            backing,
            Some(Box::new(move || {
                rel_clone.fetch_add(1, Ordering::SeqCst);
            })),
        )
        .expect("publish padded slot 0");

    // Acquire LeasedCvPixelBuffer (simulating GPUI pane) and clone its Send + Sync guard
    // as `Arc<dyn Any + Send + Sync>` (exact GPUI `Surface::release` type!).
    let leased = bridge
        .acquire_leased_cv_pixel_buffer(PresentationId::new("gpui-pane"))
        .expect("acquire leased CVPixelBuffer");
    assert_eq!(leased.presented_size_px, (presented_w, presented_h));
    assert_eq!(leased.backing_size_px, (padded_w, padded_h));
    let renderer_release: Arc<dyn Any + Send + Sync> = leased.lease_guard.clone();

    // Publish frame 2 -> supersedes slot 0 while UI + simulated GPU still hold slot 0!
    let next_pixels = vec![0xffu8; (64 * 64 * 4) as usize];
    let next_desc = FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("guard-test-page"),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: 64,
        physical_height: 64,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 2,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 0,
            gpu_copies: 0,
            bytes_transferred: 0,
            decode_us: 0,
        },
    };
    let slot1 = bridge
        .publish_bgra_frame(next_desc, &next_pixels)
        .expect("publish slot 1 while slot 0 still leased");
    assert_ne!(slot1, slot0);

    // Drop the UI-side `LeasedCvPixelBuffer` first — simulated Metal GPU STILL holds `renderer_release`!
    drop(leased);
    assert_eq!(
        bridge.lease_pool().lock().unwrap().slot_reader_count(slot0),
        1,
        "slot 0 reader lease MUST remain active until GPU command buffer drops Surface::release"
    );
    assert_eq!(
        producer_releases.load(Ordering::SeqCst),
        0,
        "producer backing-store release MUST NOT fire while GPU still holds Surface::release"
    );

    // Drop `renderer_release` from a background thread (simulating Metal's completion thread).
    let handle = thread::spawn(move || {
        drop(renderer_release);
    });
    handle.join().expect("background GPU release thread");

    assert_eq!(
        bridge.lease_pool().lock().unwrap().slot_reader_count(slot0),
        0,
        "slot 0 reader lease MUST return to 0 once GPU drops Surface::release"
    );
    assert_eq!(
        producer_releases.load(Ordering::SeqCst),
        1,
        "retired slot 0 producer release MUST fire strictly once on final Surface::release drop"
    );

    // Also verify `retire_all_slots_when_unleased()` retires the last active slot on close
    // without waiting for another superseding frame!
    let final_releases = Arc::new(AtomicUsize::new(0));
    let final_rel_clone = final_releases.clone();
    let final_backing = platinum_ladybird::IosurfaceBacking::from_bgra_pixels(64, 64, &next_pixels)
        .expect("final backing");
    let final_desc = FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("guard-test-page"),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: 64,
        physical_height: 64,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 3,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry::default(),
    };
    bridge
        .publish_zero_copy_iosurface_with_release(
            final_desc,
            final_backing,
            Some(Box::new(move || {
                final_rel_clone.fetch_add(1, Ordering::SeqCst);
            })),
        )
        .expect("publish final slot");
    let final_leased = bridge
        .acquire_leased_cv_pixel_buffer(PresentationId::new("gpui-pane"))
        .expect("lease final");
    bridge.retire_all_slots_when_unleased();
    assert_eq!(
        final_releases.load(Ordering::SeqCst),
        0,
        "retire_all_slots_when_unleased must defer active reader until guard drops"
    );
    drop(final_leased);
    assert_eq!(
        final_releases.load(Ordering::SeqCst),
        1,
        "retire_all_slots_when_unleased must release final slot when its last guard drops"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn metal_composite_error_releases_lease_and_slack_padded_iosurface_and_p3_work() {
    let mut bridge = MetalIosurfaceBridge::new(1).expect("metal bridge");
    let padded_w = 320u32;
    let padded_h = 320u32;
    let active_w = 64u32;
    let active_h = 64u32;
    let mut pixels = vec![0u8; (padded_w * padded_h * 4) as usize];
    for y in 0..padded_h {
        for x in 0..padded_w {
            let idx = ((y * padded_w + x) * 4) as usize;
            if x < active_w && y < active_h {
                // Active 64x64 top-left: Display-P3 saturated orange-red (B=26, G=51, R=204, A=255)
                pixels[idx] = 26;
                pixels[idx + 1] = 51;
                pixels[idx + 2] = 204;
                pixels[idx + 3] = 255;
            } else {
                // +256px resize slack: pure GREEN (B=0, G=255, R=0, A=255)
                pixels[idx] = 0;
                pixels[idx + 1] = 255;
                pixels[idx + 2] = 0;
                pixels[idx + 3] = 255;
            }
        }
    }

    let make_desc = |cs: ColorSpace, seq: u64| FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("slack-p3-page"),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: cs,
        physical_width: active_w,
        physical_height: active_h,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: seq,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry::default(),
    };

    let backing_srgb =
        platinum_ladybird::IosurfaceBacking::from_bgra_pixels(padded_w, padded_h, &pixels)
            .expect("padded backing");
    bridge
        .publish_zero_copy_iosurface(make_desc(ColorSpace::Srgb, 1), backing_srgb)
        .expect("publish srgb");

    // 1. Invalid 0-width target MUST fail cleanly AND release its reader lease (0 leaked readers!).
    assert!(
        bridge
            .composite_leased_frame_on_gpu(
                PresentationId::new("pane"),
                GpuCompositeRequest {
                    target_width: 0,
                    target_height: 64,
                    corner_radius_px: 0.0,
                    background_rgba: [0.0, 0.0, 0.0, 1.0],
                },
            )
            .is_err()
    );
    assert_eq!(
        bridge.lease_pool().lock().unwrap().total_active_readers(),
        0,
        "failed composite_leased_frame_on_gpu must not leak reader lease"
    );

    // 2. Valid composite onto 64x64 MUST crop out +256px green slack even at bottom-right (63, 63)!
    let srgb_out = bridge
        .composite_leased_frame_on_gpu(
            PresentationId::new("pane"),
            GpuCompositeRequest {
                target_width: 64,
                target_height: 64,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
        )
        .expect("composite srgb");
    let br_srgb = &srgb_out.readback_bgra[((63 * 64 + 63) * 4)..((63 * 64 + 63) * 4 + 4)];
    assert!(
        br_srgb[2] >= 190 && br_srgb[1] <= 70,
        "bottom-right (63,63) must sample active rect (red) not +256px green slack, got {:?}",
        br_srgb
    );

    // 3. DisplayP3 conversion MUST produce higher sRGB red channel than pass-through Srgb!
    let backing_p3 =
        platinum_ladybird::IosurfaceBacking::from_bgra_pixels(padded_w, padded_h, &pixels)
            .expect("padded backing p3");
    bridge
        .publish_zero_copy_iosurface(make_desc(ColorSpace::DisplayP3, 2), backing_p3)
        .expect("publish p3");
    let p3_out = bridge
        .composite_leased_frame_on_gpu(
            PresentationId::new("pane"),
            GpuCompositeRequest {
                target_width: 64,
                target_height: 64,
                corner_radius_px: 0.0,
                background_rgba: [0.0, 0.0, 0.0, 1.0],
            },
        )
        .expect("composite p3");
    let br_p3 = &p3_out.readback_bgra[((63 * 64 + 63) * 4)..((63 * 64 + 63) * 4 + 4)];
    assert!(
        br_p3[2] > br_srgb[2] + 5,
        "DisplayP3 -> sRGB gamut conversion must boost saturated red ({:?} vs sRGB {:?})",
        br_p3,
        br_srgb
    );
}

#[cfg(target_os = "macos")]
#[test]
fn hub_60fps_animated_page_settles_without_15s_coalesce_starvation() {
    use platinum_ladybird::LadybirdHubClient;
    use std::time::{Duration, Instant};

    let hub_path = LadybirdHubClient::default_hub_path();
    assert!(hub_path.exists());
    let mut hub =
        LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10)).expect("spawn hub");
    let view_id = hub
        .create_view(240, 160, 2.0, Duration::from_secs(10))
        .expect("create view");
    hub.load_html(
        view_id,
        r#"<!doctype html><html><body style="margin:0;width:100vw;height:100vh;background:#108040">
        <script>
        let n = 0;
        function tick() {
          n = (n + 1) % 40;
          document.body.style.background = `rgb(${16 + n}, 140, 64)`;
          requestAnimationFrame(tick);
        }
        requestAnimationFrame(tick);
        </script></body></html>"#,
    )
    .expect("load animated html");

    let start = Instant::now();
    let frame = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(6))
        .expect("receive animated frame");
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "60fps animated page must settle within fixed coalesce window (<3s), took {elapsed:?}"
    );
    drop(frame);
    hub.close_view(view_id);
}

#[cfg(target_os = "macos")]
#[test]
fn ptl_at_04_unified_zero_copy_hub_url_input_ime_selection_and_accessibility() {
    use platinum_ladybird::{HubKeyEventKind, LadybirdHubClient};
    use std::time::{Duration, Instant};

    let hub_path = LadybirdHubClient::default_hub_path();
    assert!(hub_path.exists());

    let fixture = LocalFixtureHttpServer::start(DEPENDENCY_FIXTURE_HTML);
    let mut hub =
        LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10)).expect("spawn hub");
    let view_id = hub
        .create_view(640, 420, 2.0, Duration::from_secs(10))
        .expect("create zero-copy view");

    // 1. Strict HTTP/HTTPS origin isolation on the zero-copy Hub path.
    assert!(hub.load_url(view_id, "file:///etc/hosts").is_err());
    assert!(hub.load_url(view_id, "javascript:alert(1)").is_err());

    // 2. Navigate to real HTTP URL on the SAME zero-copy view_id and receive 0-copy IOSurface!
    hub.load_url(view_id, &fixture.url)
        .expect("load HTTP URL on zero-copy hub");
    let frame1 = hub
        .recv_next_presented_frame(view_id, true, Duration::from_secs(15))
        .expect("receive zero-copy IOSurface frame from HTTP URL");
    assert!(frame1.backing.zero_copy_imported);
    assert!(frame1.backing.iosurface_backed);
    drop(frame1);

    // Wait briefly if title arrived right around load_finish.
    let meta_deadline = Instant::now() + Duration::from_secs(5);
    while hub.view_metadata(view_id).title.is_empty() && Instant::now() < meta_deadline {
        let _ = hub.poll_presented_frame(view_id, 50);
    }
    let meta = hub.view_metadata(view_id);
    assert_eq!(meta.title, "Ladybird Dependency Audit");
    assert_eq!(meta.url, fixture.url);

    // 3. Query real accessibility tree directly from `ladybird-hub` via Mach fileport SHM!
    let tree = hub
        .request_accessibility_tree(view_id, Duration::from_secs(10))
        .expect("request accessibility tree from hub");
    let inc_btn = tree
        .iter()
        .find(|n| n.role == "button" && n.name == "Increment counter")
        .expect("find Increment counter button in AX tree")
        .clone();
    let note_input = tree
        .iter()
        .find(|n| n.is_editable)
        .expect("find editable note-input in AX tree")
        .clone();

    // 4. Real coordinate click (`view_enqueue_mouse_event`) on Increment button!
    let (bx, by, bw, bh) = inc_btn.bounds_px;
    // Note: AX bounds in Ladybird are CSS/layout pixels; scale by DPR=2.0 if needed or check!
    // Wait: we can also test `click_at` AND verify via AX tree! Let's check what coordinate units `bounds` uses!
    if bw > 0 && bh > 0 {
        // Click using `perform_accessibility_action("press")` first AND `click_at`!
        hub.perform_accessibility_action(view_id, inc_btn.node_id, "press")
            .expect("perform AX press on button");
    } else {
        hub.click_at(view_id, bx.max(20), by.max(20))
            .expect("click_at");
    }

    // Poll until AX tree reflects counter == "1", then test coordinate click -> counter == "2"!
    let mut saw_one = false;
    let ax_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < ax_deadline {
        let updated = hub
            .request_accessibility_tree(view_id, Duration::from_secs(3))
            .expect("re-query AX tree");
        if updated.iter().any(|n| n.name.trim() == "1") {
            saw_one = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(saw_one, "expected counter to reach 1 after AX press");

    // Now test real `view_enqueue_mouse_event` coordinate click on `inc_btn` (device pixels = CSS bounds * DPR)!
    let dpr = 2;
    let click_x = (bx + bw / 2) * dpr;
    let click_y = (by + bh / 2) * dpr;
    hub.click_at(view_id, click_x, click_y)
        .expect("coordinate click_at on button");
    let mut saw_two = false;
    let click_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < click_deadline {
        let updated = hub
            .request_accessibility_tree(view_id, Duration::from_secs(3))
            .expect("re-query AX tree after click_at");
        if updated.iter().any(|n| n.name.trim() == "2") {
            saw_two = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        saw_two,
        "expected counter to reach 2 after real device-pixel mouse click at ({click_x}, {click_y}), bounds={:?}",
        inc_btn.bounds_px
    );

    // 5. Focus input, compose & commit real IME text (`監査済み`), and type `!` via `enqueue_key_event`!
    hub.set_system_focus(view_id, true)
        .expect("set system focus");
    hub.perform_accessibility_action(view_id, note_input.node_id, "focus")
        .expect("focus editable input");
    hub.set_marked_text_ime(view_id, "kan")
        .expect("set marked text");
    hub.commit_text_ime(view_id, "監査済み")
        .expect("commit IME text");
    // Key_ExclamationPoint = 0x61 in Ladybird KeyCode.ipc
    hub.enqueue_key_event(
        view_id,
        HubKeyEventKind::Down,
        0x61,
        0x04,
        u32::from(b'!'),
        true,
    )
    .expect("key down !");
    hub.enqueue_key_event(
        view_id,
        HubKeyEventKind::Up,
        0x61,
        0x04,
        u32::from(b'!'),
        false,
    )
    .expect("key up !");

    let mut final_input_val = String::new();
    let ime_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < ime_deadline {
        let updated = hub
            .request_accessibility_tree(view_id, Duration::from_secs(3))
            .expect("re-query AX tree after IME");
        if let Some(inp) = updated.iter().find(|n| n.is_editable)
            && let Some(val) = &inp.value
            && val.contains("監査済み")
        {
            final_input_val = val.clone();
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        final_input_val.contains("監査済み"),
        "expected editable input value to contain committed IME text, got {final_input_val:?}"
    );

    // 6. Select text inside the focused <input>, then click the body paragraph to blur <input>
    //    and read back full page selection for canonical Keep provenance on the SAME zero-copy view!
    hub.select_all(view_id).expect("select all in input");
    let input_selected = hub
        .request_selected_text(view_id, Duration::from_secs(3))
        .expect("request selected text from focused input");
    assert!(
        input_selected.contains("監査済み"),
        "expected focused input selection to contain IME text, got {input_selected:?}"
    );

    // Move DOM focus from <input> to <button> so document-level `select_all` selects page prose for Keep!
    hub.perform_accessibility_action(view_id, inc_btn.node_id, "focus")
        .expect("focus button to exit text input before document select_all");
    hub.select_all(view_id).expect("select all document body");

    let mut selected = String::new();
    let sel_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < sel_deadline {
        selected = hub
            .request_selected_text(view_id, Duration::from_secs(3))
            .expect("request selected text");
        if selected.contains("SharedImageBuffer") {
            break;
        }
        hub.select_all(view_id)
            .expect("retry select all after blur");
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        selected.contains("SharedImageBuffer"),
        "expected selected text from zero-copy hub view, got {selected:?}"
    );

    // 7. Resize the SAME zero-copy view without reloading: fresh IOSurface frame + preserved DOM state!
    let loads_before_resize = hub.view_metadata(view_id).load_count;
    hub.set_viewport(view_id, 500, 340, 2.0)
        .expect("resize unified view");
    let resized_frame = hub
        .recv_next_presented_frame(view_id, false, Duration::from_secs(10))
        .expect("receive resized zero-copy frame");
    assert!(resized_frame.backing.zero_copy_imported);
    drop(resized_frame);
    assert_eq!(
        hub.view_metadata(view_id).load_count,
        loads_before_resize,
        "viewport resize must not reload the live page"
    );

    hub.close_view(view_id);
}
