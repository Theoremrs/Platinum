//! Live frame profile of the Design Lab GPU states (GPU-008, GPU-AT-08).
//!
//! Opens one real on-screen window with the frozen workload of
//! `platinum_desktop::gpu::profile` and steps its specimen area through the
//! five states (disabled, native-only, custom-material, glass, particles).
//! Each state is measured cold (the first second after it appears; in
//! round 1 that includes pipeline creation) and warm (after a settle), in
//! two rounds.
//!
//! A live profile needs an awake, unlocked display: with the session locked
//! or the display asleep, no frame is drawn or presented. The run checks
//! that first, and also treats any state that presented no frames as
//! blocked, so it never records an undrawn run as a measurement.
//!
//! Results go to `evidence/gpu/profile.json` and `evidence/gpu/profile.md`.
//! The only threshold reported is the spec's starting gate, p95 within the
//! refresh interval; it is not an owner-approved limit. The window takes
//! focus for the length of the run.
//!
//! Run: `cargo run --locked -p platinum-desktop --example design_lab_profile`

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("unsupported: the Design Lab profile needs the Metal renderer");
}

#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(live::main());
}

#[cfg(target_os = "macos")]
mod live {
    use std::path::PathBuf;
    use std::time::Duration;

    use gpui_apple::custom_pass::{self, RendererStats};
    use gpui_kit::{App, AppContext as _, Bounds, Entity, WindowBounds, WindowOptions, px, size};
    use platinum_desktop::gpu::profile::{
        FrameSample, ProfileState, ProfileWorkload, ROWS, WINDOW, WorkloadClock, measure,
    };
    use platinum_desktop::gpu::{self, library_compiles};
    use platinum_desktop::stories::gpu::GRID_SPEED;
    use serde_json::{Value, json};

    const COLD: Duration = Duration::from_secs(1);
    const SETTLE: Duration = Duration::from_secs(1);
    const WARM: Duration = Duration::from_secs(5);
    const ROUNDS: usize = 2;

    /// What the main display and console session are doing.
    struct DisplayState {
        max_fps: f64,
        backing_scale: f64,
        asleep: bool,
        session_locked: bool,
    }

    fn display_state() -> DisplayState {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject};

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGMainDisplayID() -> u32;
            fn CGDisplayIsAsleep(display: u32) -> bool;
        }

        let (mut max_fps, mut backing_scale) = (0.0, 0.0);
        // SAFETY: NSScreen class methods read state on the main thread.
        unsafe {
            if let Some(class) = AnyClass::get(c"NSScreen") {
                let screen: *mut AnyObject = msg_send![class, mainScreen];
                if !screen.is_null() {
                    let fps: isize = msg_send![screen, maximumFramesPerSecond];
                    max_fps = fps as f64;
                    backing_scale = msg_send![screen, backingScaleFactor];
                }
            }
        }
        // SAFETY: plain CoreGraphics queries with no preconditions.
        let asleep = unsafe { CGDisplayIsAsleep(CGMainDisplayID()) };
        DisplayState {
            max_fps,
            backing_scale,
            asleep,
            session_locked: session_locked(),
        }
    }

    /// `CGSSessionScreenIsLocked` from the console session dictionary.
    fn session_locked() -> bool {
        use std::ffi::{c_char, c_void};

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGSessionCopyCurrentDictionary() -> *const c_void;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
            fn CFStringCreateWithCString(
                alloc: *const c_void,
                cstr: *const c_char,
                encoding: u32,
            ) -> *const c_void;
            fn CFBooleanGetValue(boolean: *const c_void) -> bool;
            fn CFRelease(cf: *const c_void);
        }
        const UTF8: u32 = 0x0800_0100;
        // SAFETY: each CF object is checked for null before use, and the two
        // objects this function copies or creates are released once.
        unsafe {
            let dict = CGSessionCopyCurrentDictionary();
            if dict.is_null() {
                return false;
            }
            let key = CFStringCreateWithCString(
                std::ptr::null(),
                c"CGSSessionScreenIsLocked".as_ptr(),
                UTF8,
            );
            let locked = !key.is_null() && {
                let value = CFDictionaryGetValue(dict, key);
                CFRelease(key);
                !value.is_null() && CFBooleanGetValue(value)
            };
            CFRelease(dict);
            locked
        }
    }

    fn command(program: &str, args: &[&str]) -> String {
        std::process::Command::new(program)
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }

    fn hardware(display: &DisplayState, window_scale: Option<f32>) -> Value {
        json!({
            "hw_model": command("sysctl", &["-n", "hw.model"]),
            "cpu": command("sysctl", &["-n", "machdep.cpu.brand_string"]),
            "macos": command("sw_vers", &["-productVersion"]),
            "display_max_fps": display.max_fps,
            "screen_backing_scale": display.backing_scale,
            "display_asleep": display.asleep,
            "session_locked": display.session_locked,
            "window_scale": window_scale,
        })
    }

    fn reset(view: &Entity<ProfileWorkload>, cx: &mut App) -> RendererStats {
        custom_pass::take_frame_timings();
        custom_pass::take_present_events();
        view.read(cx).take_ui_samples();
        custom_pass::stats()
    }

    fn take(
        view: &Entity<ProfileWorkload>,
        before: RendererStats,
        seconds: f64,
        cx: &mut App,
    ) -> FrameSample {
        let view = view.read(cx);
        FrameSample {
            timings: custom_pass::take_frame_timings(),
            presents: custom_pass::take_present_events(),
            renderer: custom_pass::stats().since(&before),
            ui: view.take_ui_samples(),
            specimens: view.specimen_stats(),
            resident_backdrop_bytes: custom_pass::resident_backdrop_bytes(),
            seconds,
            ..FrameSample::default()
        }
    }

    pub fn main() -> i32 {
        let display = display_state();
        if display.session_locked || display.asleep {
            let reason = format!(
                "blocked: the live profile needs an awake, unlocked display \
                 (session locked: {}, display asleep: {}); no window was opened",
                display.session_locked, display.asleep
            );
            println!("{reason}");
            write(&json!({
                "suite": "platinum-desktop --example design_lab_profile",
                "status": "blocked",
                "blocked": reason,
                "hardware": hardware(&display, None),
            }));
            return 2;
        }
        let status = std::rc::Rc::new(std::cell::Cell::new(0));
        let exit = status.clone();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::AllAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                gpu::install();
                custom_pass::set_frame_timing_capture(true);
                let bounds = Bounds::centered(None, size(px(WINDOW.0), px(WINDOW.1)), cx);
                let (handle, view) = gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        focus: true,
                        show: true,
                        ..Default::default()
                    },
                    cx,
                    |_, cx| cx.new(|_| ProfileWorkload::new(WorkloadClock::Live)),
                )
                .expect("open the profile window");
                cx.activate(true);

                cx.spawn(async move |cx| {
                    let timer =
                        |cx: &gpui_kit::AsyncApp, d: Duration| cx.background_executor().timer(d);
                    let window_scale = cx.update(|cx| {
                        handle
                            .update(cx, |_, window, _| window.scale_factor())
                            .ok()
                    });
                    let refresh_ms = if display.max_fps > 0.0 {
                        1e3 / display.max_fps
                    } else {
                        1e3 / 60.0
                    };
                    let mut results = Vec::new();
                    let mut undrawn = Vec::new();
                    // Let the window reach the screen.
                    timer(cx, Duration::from_millis(800)).await;
                    for round in 0..ROUNDS {
                        for state in ProfileState::ALL {
                            let before = cx.update(|cx| {
                                view.update(cx, |view, cx| {
                                    view.set_state(state);
                                    cx.notify();
                                });
                                reset(&view, cx)
                            });
                            timer(cx, COLD).await;
                            let cold = cx.update(|cx| take(&view, before, COLD.as_secs_f64(), cx));
                            timer(cx, SETTLE).await;
                            let before = cx.update(|cx| reset(&view, cx));
                            timer(cx, WARM).await;
                            let warm = cx.update(|cx| take(&view, before, WARM.as_secs_f64(), cx));
                            let warm = measure(&warm, Some(refresh_ms));
                            if warm["frames_presented"].as_u64().unwrap_or(0) == 0 {
                                undrawn.push(format!("{} round {}", state.name(), round + 1));
                            }
                            println!(
                                "{:>16} round {}: warm gpu p95 {} ms, present p95 {} ms, dropped {}",
                                state.name(),
                                round + 1,
                                warm["gpu_ms"]["p95"],
                                warm["present_interval_ms"]["p95"],
                                warm["dropped_frames"],
                            );
                            results.push(json!({
                                "state": state.name(),
                                "round": round + 1,
                                "cold_label": if round == 0 {
                                    "first second after the state first appears"
                                } else {
                                    "first second after re-entry; resources from round 1 reused"
                                },
                                "cold": measure(&cold, Some(refresh_ms)),
                                "warm": warm,
                            }));
                        }
                    }
                    let display = display_state();
                    let (compiles, compile_seconds) = library_compiles();
                    let (status_text, blocked) = if undrawn.is_empty() {
                        ("measured", Value::Null)
                    } else {
                        (
                            "blocked",
                            json!(format!(
                                "blocked: no frame was presented for {}",
                                undrawn.join(", ")
                            )),
                        )
                    };
                    write(&json!({
                        "suite": "platinum-desktop --example design_lab_profile",
                        "status": status_text,
                        "blocked": blocked,
                        "hardware": hardware(&display, window_scale),
                        "renderer": "gpui-pre-apple 0.3.15 Metal, on-screen window",
                        "build": if cfg!(debug_assertions) {
                            "dev profile: gpui-pre at opt-level 3; gpui-pre-apple and app crates unoptimized"
                        } else {
                            "release"
                        },
                        "workload": {
                            "module": "platinum_desktop::gpu::profile",
                            "clock": WorkloadClock::Live,
                            "window_points": WINDOW,
                            "native_rows": ROWS,
                            "grid": format!("moving {GRID_SPEED} pt/s behind the specimen area"),
                            "redraw": "request_animation_frame every frame in every state",
                            "cold_seconds": COLD.as_secs_f64(),
                            "settle_seconds": SETTLE.as_secs_f64(),
                            "warm_seconds": WARM.as_secs_f64(),
                            "rounds": ROUNDS,
                        },
                        "metal_library_compiles": {"count": compiles, "seconds": compile_seconds},
                        "results": results,
                    }));
                    if !undrawn.is_empty() {
                        exit.set(2);
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        status.get()
    }

    fn write(document: &Value) {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evidence/gpu");
        std::fs::create_dir_all(&dir).expect("create evidence/gpu");
        let json_path = dir.join("profile.json");
        std::fs::write(
            &json_path,
            serde_json::to_string_pretty(document).unwrap() + "\n",
        )
        .expect("write profile.json");
        std::fs::write(dir.join("profile.md"), markdown(document)).expect("write profile.md");
        println!("wrote {}", json_path.display());
    }

    fn markdown(document: &Value) -> String {
        let hardware = &document["hardware"];
        let mut md = String::from("# Design Lab GPU profile (live window)\n\n");
        md.push_str(&format!(
            "Status: {}. Hardware: {} ({}), macOS {}, display max {} fps, window scale {}.\n\n",
            document["status"].as_str().unwrap_or_default(),
            hardware["hw_model"].as_str().unwrap_or_default(),
            hardware["cpu"].as_str().unwrap_or_default(),
            hardware["macos"].as_str().unwrap_or_default(),
            hardware["display_max_fps"],
            hardware["window_scale"],
        ));
        if let Some(blocked) = document["blocked"].as_str() {
            md.push_str(&format!("{blocked}\n"));
            if document["results"].is_null() {
                return md;
            }
            md.push('\n');
        }
        md.push_str(&format!(
            "Build: {}.\n\nWarm samples (ms). Gate = the spec's starting gate, p95 within the refresh interval; not owner-approved.\n\n",
            document["build"].as_str().unwrap_or_default()
        ));
        md.push_str("| state | round | frames | GPU p50/p95/p99 | encode CPU p50/p95/p99 | UI CPU p50/p95/p99 | present p50/p95/p99 | dropped | custom passes | backdrop captures | readbacks | pass textures (B) | backdrop (B) | gate GPU / CPU / present |\n");
        md.push_str("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
        let f = |v: &Value| v.as_f64().map_or("-".to_string(), |v| format!("{v:.2}"));
        let triple = |v: &Value| format!("{}/{}/{}", f(&v["p50"]), f(&v["p95"]), f(&v["p99"]));
        for entry in document["results"].as_array().into_iter().flatten() {
            let warm = &entry["warm"];
            let gate = &warm["starting_gate"];
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} / {} / {} |\n",
                entry["state"].as_str().unwrap_or_default(),
                entry["round"],
                warm["frames_encoded"],
                triple(&warm["gpu_ms"]),
                triple(&warm["cpu_encode_ms"]),
                triple(&warm["cpu_ui_ms"]),
                triple(&warm["present_interval_ms"]),
                warm["dropped_frames"],
                warm["renderer"]["custom_passes_encoded"],
                warm["renderer"]["backdrop_captures"],
                warm["renderer"]["readbacks"],
                warm["memory"]["resident_pass_texture_bytes"],
                warm["memory"]["resident_backdrop_bytes"],
                gate["gpu_p95_within"],
                gate["cpu_ui_plus_encode_p95_within"],
                gate["present_interval_p95_within"],
            ));
        }
        md
    }
}
