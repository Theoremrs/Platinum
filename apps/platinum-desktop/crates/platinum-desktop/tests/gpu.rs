//! Design Lab GPU acceptance (SPEC-THEOREM-DESIGN-LAB-1.0, GPU-AT-01 to
//! GPU-AT-07, and the offscreen half of GPU-AT-08) on the real Metal renderer.
//!
//! Every story renders in a headless offscreen GPUI window whose frames the
//! vendored Metal renderer draws, custom passes and backdrop materials
//! included; `capture_screenshot` is the only readback and is counted.
//!
//! Run: `cargo test --locked -p platinum-desktop --test gpu`
//! - `PLATINUM_GPU_WRITE_REFS=1` renders only the CPU references for the SDF
//!   parameter sets into `evidence/refs/` (the reference-first step; commit
//!   them before any GPU comparison).
//! - `PLATINUM_GPU_EVIDENCE=1` also writes collages to `evidence/collages/`
//!   and the measured results to `evidence/gpu/acceptance.json`.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("unsupported: the GPU acceptance suite needs the Metal renderer");
}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyView, AnyWindowHandle, App, AppContext as _, Bounds, Context, HeadlessAppContext, Hsla,
        IntoElement, ParentElement as _, Pixels, Render, Styled as _, Window, WindowBounds,
        WindowOptions, div, point, px, size,
    };
    use image::{Rgba, RgbaImage};
    use platinum_desktop::gpu::glass::{
        self, Fallback, FallbackReason, GlassEnvironment, GlassMaterial, GlassOverride,
        RendererState, Resolved,
    };
    use platinum_desktop::gpu::governor::{BUDGET, Rejection};
    use platinum_desktop::gpu::material::SdfMaterial;
    use platinum_desktop::gpu::particles::{ParticleClock, ParticleConfig, ParticleField};
    use platinum_desktop::gpu::profile::{
        self, FrameSample, ProfileState, ProfileWorkload, WorkloadClock,
    };
    use platinum_desktop::gpu::specimens::{SDF_PARAMETER_SETS, SPECIMEN_SIZE};
    use platinum_desktop::gpu::{self, PassStats, accessibility, contrast, sdf};
    use platinum_desktop::stories::gpu::{
        Backdrop, FallbackStory, GRID_SPACING, GlassGrid, ParticlesStory, SdfStory, SkinStory, Slot,
    };
    use platinum_desktop::stories::{self, Fixture, StoryRecord, specimen_bounds};
    use serde_json::{Value, json};
    use sha2::{Digest as _, Sha256};

    /// Makepad pin the SDF kernels are translated from.
    const PIN: &str = "15cf31c";
    /// Declared before any GPU comparison ran: every channel of every
    /// specimen pixel of the GPU frame lies within this many 8-bit steps of
    /// the CPU reference composed over the same background.
    const SDF_TOLERANCE: u8 = 3;

    pub fn main() {
        if std::env::var_os("PLATINUM_GPU_WRITE_REFS").is_some() {
            write_references();
            return;
        }
        let mut run = Run::new();
        run.case(
            "GPU-AT-04a",
            "CPU Sdf2d translation matches independent analytic distances",
            at04_cpu_vs_analytic,
        );
        run.case(
            "GPU-AT-04b",
            "GPU SDF material matches the committed CPU references",
            at04_gpu_vs_reference,
        );
        run.case(
            "GPU-AT-04c",
            "live recipe edit replaces only the program buffer",
            at04_live_edit,
        );
        run.case(
            "GPU-AT-01",
            "custom surface on GPUI's device, oriented, no readback",
            at01_same_device_no_readback,
        );
        run.case(
            "GPU-AT-02a",
            "particles animate beside working controls",
            at02_particles_motion_and_controls,
        );
        run.case(
            "GPU-AT-02b",
            "bounds, clipping, transparent edges, z-order",
            at02_bounds_clipping_zorder,
        );
        run.case(
            "GPU-AT-02c",
            "resize and backing-scale changes",
            at02_resize_and_scale,
        );
        run.case(
            "GPU-AT-02-lab",
            "the native Lab's GPU mode draws with host passes beside working controls",
            at02_lab_gpu_mode,
        );
        run.case(
            "GPU-HOST",
            "the host reports backdrop and reduce transparency to the appearance owner",
            design_host_reports_renderer,
        );
        run.case("DL-AT-13-workbench", "a workbench preview draws the candidate's composer and navigation; Cancel restores the exact pixels", dl_at13_workbench_preview);
        run.case("DL-GLASS-workbench", "a workbench preview paints the candidate's glass composer; edge light isolated; Cancel restores", dl_workbench_role_glass);
        run.case("DL-GLASS-lab", "the Lab's composer paints the design's glass: blur and refraction isolated, a moving backdrop, fallbacks, two windows, two scales", dl_lab_role_glass);
        run.case(
            "DL-LAB-window",
            "the whole Lab window, light and dark, wide and narrow: panes inside, no overlap, the appearance's background",
            dl_lab_window,
        );
        run.case(
            "GPU-AT-03",
            "two windows, close and reopen",
            at03_two_windows,
        );
        run.case(
            "GPU-AT-03-ladybird",
            "external Ladybird frame lease regression",
            at03_ladybird,
        );
        run.case(
            "GPU-AT-03-presence",
            "the presence pane draws Ladybird's frame through its direct surface: presented rect, default mode, the scene holds the lease as its release value",
            at03_presence_view,
        );
        run.case(
            "GPU-AT-05",
            "glass refracts only the earlier prefix, inside the material",
            at05_glass_grid,
        );
        run.case(
            "GPU-AT-06",
            "named fallbacks keep focus, input, status and contrast",
            at06_fallbacks,
        );
        run.case(
            "GPU-AT-07",
            "governance rejects before work; stale results never install",
            at07_governance,
        );
        run.case(
            "GPU-AT-08-offscreen",
            "per-state frame cost of the frozen workload; no unused pass encoding",
            at08_offscreen_frame_cost,
        );
        run.case(
            "STORIES",
            "story registry matches evidence/stories.json",
            stories_manifest,
        );
        run.finish();
    }

    // ---------------------------------------------------------------- harness

    struct CaseResult {
        id: &'static str,
        title: &'static str,
        status: &'static str,
        measured: Value,
        message: String,
    }

    struct Run {
        driver: Option<Driver>,
        results: Vec<CaseResult>,
    }

    type Outcome = Result<Value, String>;

    macro_rules! ensure {
        ($cond:expr, $($fmt:tt)*) => {
            if !$cond {
                return Err(format!($($fmt)*));
            }
        };
    }

    impl Run {
        fn new() -> Self {
            Self {
                driver: None,
                results: Vec::new(),
            }
        }

        fn case(
            &mut self,
            id: &'static str,
            title: &'static str,
            body: fn(&mut Driver) -> Outcome,
        ) {
            // `PLATINUM_GPU_CASES=DL-GLASS,GPU-AT-05` runs only cases whose id starts with
            // one of the prefixes; the summary counts only what ran.
            if let Ok(filter) = std::env::var("PLATINUM_GPU_CASES")
                && !filter
                    .split(',')
                    .any(|prefix| id.starts_with(prefix.trim()))
            {
                return;
            }
            let driver = self.driver.get_or_insert_with(Driver::new);
            reset_controls();
            let started = Instant::now();
            let result = catch_unwind(AssertUnwindSafe(|| body(driver)));
            let elapsed = started.elapsed();
            let (status, measured, message) = match result {
                Ok(Ok(measured)) if measured.get("blocked").is_some() => (
                    "blocked",
                    measured.clone(),
                    measured["blocked"].as_str().unwrap_or_default().to_string(),
                ),
                Ok(Ok(measured)) => ("pass", measured, String::new()),
                Ok(Err(message)) => ("fail", Value::Null, message),
                Err(panic) => {
                    // The app may be left mid-borrow; start the next case afresh.
                    self.driver = None;
                    let message = panic
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "panic".into());
                    ("fail", Value::Null, format!("panicked: {message}"))
                }
            };
            println!(
                "{status:>7}  {id:<20} {title} ({:.1} s){}",
                elapsed.as_secs_f64(),
                if message.is_empty() {
                    String::new()
                } else {
                    format!("\n         {message}")
                }
            );
            reset_controls();
            self.results.push(CaseResult {
                id,
                title,
                status,
                measured,
                message,
            });
        }

        fn finish(self) {
            let failed = self.results.iter().filter(|r| r.status == "fail").count();
            // A filtered run is partial: it never replaces the suite's report.
            if write_evidence() && std::env::var_os("PLATINUM_GPU_CASES").is_none() {
                let results: Vec<Value> = self
                    .results
                    .iter()
                    .map(|r| {
                        json!({
                            "id": r.id,
                            "title": r.title,
                            "status": r.status,
                            "message": r.message,
                            "measured": r.measured,
                        })
                    })
                    .collect();
                let document = json!({
                    "suite": "platinum-desktop --test gpu",
                    "environment": environment(),
                    "sdf_tolerance_8bit": SDF_TOLERANCE,
                    "results": results,
                });
                let path = evidence_dir().join("gpu/acceptance.json");
                write_file(
                    &path,
                    serde_json::to_string_pretty(&document).unwrap().as_bytes(),
                );
                println!("wrote {}", path.display());
            }
            println!(
                "{} cases: {} passed, {} failed, {} blocked",
                self.results.len(),
                self.results.iter().filter(|r| r.status == "pass").count(),
                failed,
                self.results
                    .iter()
                    .filter(|r| r.status == "blocked")
                    .count(),
            );
            if failed > 0 {
                std::process::exit(1);
            }
        }
    }

    fn reset_controls() {
        accessibility::set_override(None);
        glass::set_user_override(GlassOverride::Auto);
        glass::simulate_renderer(None);
        glass::clear_device_error();
        gpui_apple::custom_pass::take_diagnostics();
    }

    fn write_evidence() -> bool {
        std::env::var_os("PLATINUM_GPU_EVIDENCE").is_some()
    }

    fn evidence_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evidence")
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).expect("create evidence directory");
        std::fs::write(path, bytes).expect("write evidence file");
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn environment() -> Value {
        let os = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let model = std::process::Command::new("sysctl")
            .args(["-n", "hw.model"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        json!({
            "macos": os,
            "hw_model": model,
            "build": if cfg!(debug_assertions) { "debug" } else { "release" },
            "renderer": "gpui-pre-apple 0.3.15 Metal (headless offscreen windows)",
        })
    }

    // ----------------------------------------------------------------- driver

    struct Root(AnyView);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    /// One headless app with the real Metal renderer.
    struct Driver {
        cx: HeadlessAppContext,
    }

    impl Driver {
        fn new() -> Self {
            let mut cx = HeadlessAppContext::with_platform(
                gpui_kit::platform::current_platform(true).text_system(),
                Arc::new(gpui_kit::assets::AllAssets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(gpui_kit::init);
            gpu::install();
            Self { cx }
        }

        fn open(
            &mut self,
            fixture: &Fixture,
            build: impl FnOnce(&Fixture, &mut Window, &mut App) -> AnyView + 'static,
        ) -> (AnyWindowHandle, AnyView) {
            let fixture_copy = *fixture;
            let (handle, root) = self
                .cx
                .update(|cx| {
                    gpui_kit::open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                Default::default(),
                                fixture_copy.window_size(),
                            ))),
                            focus: true,
                            show: false,
                            ..Default::default()
                        },
                        cx,
                        move |window, cx| {
                            let view = build(&fixture_copy, window, cx);
                            cx.new(|_| Root(view))
                        },
                    )
                })
                .expect("open offscreen Metal window");
            if fixture.scale != 2.0 {
                self.cx
                    .simulate_window_scale_factor_change(handle, fixture.scale);
            }
            let view = self.cx.update(|cx| root.read(cx).0.clone());
            self.frame(handle);
            (handle, view)
        }

        fn open_story(&mut self, id: &str, fixture: &Fixture) -> (AnyWindowHandle, AnyView) {
            let story = stories::registry()
                .get(id)
                .unwrap_or_else(|| panic!("story {id} is registered"))
                .clone();
            self.open(fixture, move |fixture, window, cx| {
                (story.build)(fixture, window, cx)
            })
        }

        fn frame(&mut self, handle: AnyWindowHandle) {
            self.cx
                .update_window(handle, |_, window, cx| {
                    window.refresh();
                    window.render_frame(cx);
                })
                .expect("render frame");
        }

        /// Lays out and paints, then has the Metal renderer draw the frame
        /// offscreen and reads it back (the only readback).
        fn shot(&mut self, handle: AnyWindowHandle) -> RgbaImage {
            self.frame(handle);
            self.cx
                .capture_screenshot(handle)
                .expect("Metal offscreen capture")
        }

        fn with_window<R>(
            &mut self,
            handle: AnyWindowHandle,
            f: impl FnOnce(&mut Window, &mut App) -> R,
        ) -> R {
            self.cx
                .update_window(handle, |_, window, cx| f(window, cx))
                .expect("window is open")
        }

        fn close(&mut self, handle: AnyWindowHandle) {
            self.with_window(handle, |window, _| window.remove_window());
            self.cx.run_until_parked();
        }

        fn resize(&mut self, handle: AnyWindowHandle, width: f32, height: f32) {
            let scale = self.with_window(handle, |window, _| {
                window.resize(size(px(width), px(height)));
                window.scale_factor()
            });
            // The test platform delivers the resize through its callback.
            self.cx.simulate_window_scale_factor_change(handle, scale);
            self.frame(handle);
        }

        fn theme_color(&mut self, pick: fn(&gpui_kit::component::Theme) -> Hsla) -> [u8; 3] {
            self.cx.update(|cx| rgb8(pick(cx.theme())))
        }
    }

    // ---------------------------------------------------------- story harness

    /// The registered stories.
    fn list_stories() -> Vec<StoryRecord> {
        stories::registry().manifest()
    }

    /// A story's frame at its fixture with `size` and `scale` overridden.
    fn screenshot_story(
        driver: &mut Driver,
        id: &str,
        size: Option<(f32, f32)>,
        scale: f32,
    ) -> RgbaImage {
        let story = stories::registry().get(id).expect("registered").clone();
        let mut fixture = story.fixture.with_scale(scale);
        if let Some((width, height)) = size {
            fixture = fixture.with_size(width, height);
        }
        let (handle, _) = driver.open_story(id, &fixture);
        let image = driver.shot(handle);
        driver.close(handle);
        image
    }

    struct DiffReport {
        max: u8,
        mean: f64,
        over_tolerance: usize,
        histogram: [usize; 9],
        heatmap: RgbaImage,
    }

    /// Compares a story's specimen with `reference_png` (RGB, the specimen
    /// area at the fixture's scale).
    fn diff_story(
        driver: &mut Driver,
        id: &str,
        fixture: &Fixture,
        reference_png: &Path,
        tolerance: u8,
    ) -> Result<(DiffReport, RgbaImage, RgbaImage), String> {
        let reference = image::open(reference_png)
            .map_err(|e| format!("reference {}: {e}", reference_png.display()))?
            .to_rgba8();
        let (handle, _) = driver.open_story(id, fixture);
        let frame = driver.shot(handle);
        driver.close(handle);
        let render = crop(&frame, specimen_bounds(fixture), fixture.scale);
        ensure!(
            render.dimensions() == reference.dimensions(),
            "render {:?} vs reference {:?}",
            render.dimensions(),
            reference.dimensions()
        );
        Ok((diff(&reference, &render, tolerance), reference, render))
    }

    fn diff(a: &RgbaImage, b: &RgbaImage, tolerance: u8) -> DiffReport {
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut over = 0usize;
        let mut histogram = [0usize; 9];
        let mut heatmap = RgbaImage::new(a.width(), a.height());
        for (x, y, pa) in a.enumerate_pixels() {
            let pb = b.get_pixel(x, y);
            let d = (0..3).map(|i| pa[i].abs_diff(pb[i])).max().unwrap_or(0);
            max = max.max(d);
            sum += d as u64;
            if d > tolerance {
                over += 1;
            }
            histogram[(d as usize).min(8)] += 1;
            let heat = if d == 0 {
                Rgba([0, 0, 0, 255])
            } else {
                let v = (64 + (d as u32 * 24).min(191)) as u8;
                if d > tolerance {
                    Rgba([v, 0, 0, 255])
                } else {
                    Rgba([v, v, 0, 255])
                }
            };
            heatmap.put_pixel(x, y, heat);
        }
        DiffReport {
            max,
            mean: sum as f64 / (a.width() as f64 * a.height() as f64),
            over_tolerance: over,
            histogram,
            heatmap,
        }
    }

    /// reference | render | heatmap with 8 px gutters.
    fn collage(reference: &RgbaImage, render: &RgbaImage, heatmap: &RgbaImage) -> RgbaImage {
        let gutter = 8;
        let width = reference.width() + render.width() + heatmap.width() + 2 * gutter;
        let height = reference
            .height()
            .max(render.height())
            .max(heatmap.height());
        let mut out = RgbaImage::from_pixel(width, height, Rgba([128, 128, 128, 255]));
        let mut x = 0;
        for part in [reference, render, heatmap] {
            image::imageops::replace(&mut out, part, x as i64, 0);
            x += part.width() + gutter;
        }
        out
    }

    fn save_collage(name: &str, image: &RgbaImage) -> Option<Value> {
        if !write_evidence() {
            return None;
        }
        let path = evidence_dir().join("collages").join(format!("{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).ok()?;
        image.save(&path).expect("save collage");
        let bytes = std::fs::read(&path).expect("read collage");
        Some(json!({"path": format!("evidence/collages/{name}.png"), "sha256": sha256_hex(&bytes)}))
    }

    fn crop(image: &RgbaImage, bounds: Bounds<Pixels>, scale: f32) -> RgbaImage {
        let x = (f32::from(bounds.origin.x) * scale).round() as u32;
        let y = (f32::from(bounds.origin.y) * scale).round() as u32;
        let w = (f32::from(bounds.size.width) * scale).round() as u32;
        let h = (f32::from(bounds.size.height) * scale).round() as u32;
        image::imageops::crop_imm(image, x, y, w, h).to_image()
    }

    fn offset(bounds: Bounds<Pixels>, by: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds::new(by.origin + bounds.origin, bounds.size)
    }

    fn rgb8(color: Hsla) -> [u8; 3] {
        let c = color.to_rgb();
        [c.r, c.g, c.b].map(sdf::quantize)
    }

    fn rgb_f(pixel: &Rgba<u8>) -> contrast::Rgb {
        [pixel[0], pixel[1], pixel[2]].map(|c| c as f32 / 255.0)
    }

    fn luminance8(pixel: &Rgba<u8>) -> f32 {
        contrast::relative_luminance(rgb_f(pixel))
    }

    fn differing_pixels(a: &RgbaImage, b: &RgbaImage) -> usize {
        a.pixels()
            .zip(b.pixels())
            .filter(|(pa, pb)| pa.0[..3] != pb.0[..3])
            .count()
    }

    /// Differing pixels of two whole frames inside `within` and outside
    /// `except`, both in logical pixels.
    fn differing_pixels_except(
        a: &RgbaImage,
        b: &RgbaImage,
        within: Bounds<Pixels>,
        except: Bounds<Pixels>,
        scale: f32,
    ) -> usize {
        let device = |bounds: Bounds<Pixels>| {
            (
                (f32::from(bounds.origin.x) * scale).floor() as u32,
                (f32::from(bounds.origin.y) * scale).floor() as u32,
                (f32::from(bounds.origin.x + bounds.size.width) * scale).ceil() as u32,
                (f32::from(bounds.origin.y + bounds.size.height) * scale).ceil() as u32,
            )
        };
        let (x0, y0, x1, y1) = device(within);
        let (ex0, ey0, ex1, ey1) = device(except);
        let mut count = 0;
        for y in y0..y1.min(a.height()) {
            for x in x0..x1.min(a.width()) {
                if (ex0..ex1).contains(&x) && (ey0..ey1).contains(&y) {
                    continue;
                }
                if a.get_pixel(x, y).0[..3] != b.get_pixel(x, y).0[..3] {
                    count += 1;
                }
            }
        }
        count
    }

    // ------------------------------------------------------ CPU references

    fn reference_path(name: &str) -> PathBuf {
        evidence_dir()
            .join("refs")
            .join(format!("sdf-{name}@{PIN}.png"))
    }

    fn sdf_fixture(set: usize) -> Fixture {
        stories::registry()
            .get("gpu/sdf-material")
            .expect("registered")
            .fixture
            .with_scale(2.0)
            .with_appearance(stories::Appearance::Light)
            .at_time(Some(0.0))
            .with_seed(set as u32)
    }

    trait WithSeed {
        fn with_seed(self, seed: u32) -> Self;
    }

    impl WithSeed for Fixture {
        fn with_seed(self, seed: u32) -> Self {
            Fixture { seed, ..self }
        }
    }

    /// The CPU reference for one parameter set, composed over `background`.
    fn cpu_reference(recipe: &str, scale: f32, background: [u8; 3]) -> RgbaImage {
        let compiled = sdf::compile_json(recipe).expect("parameter set compiles");
        let (width, height) = (
            (SPECIMEN_SIZE.0 * scale).round() as u32,
            (SPECIMEN_SIZE.1 * scale).round() as u32,
        );
        let pixels = sdf::render(&compiled, width, height, scale);
        let mut image = RgbaImage::new(width, height);
        for (i, source) in pixels.into_iter().enumerate() {
            let [r, g, b] = sdf::composite_over(source, background);
            image.put_pixel(i as u32 % width, i as u32 / width, Rgba([r, g, b, 255]));
        }
        image
    }

    /// The reference-first step: CPU only, no window, no GPU comparison.
    fn write_references() {
        let mut driver = Driver::new();
        driver.cx.update(|cx| {
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Light, None, cx)
        });
        let background = driver.theme_color(|theme| theme.background);
        let mut manifest = Vec::new();
        for (name, recipe) in SDF_PARAMETER_SETS {
            let image = cpu_reference(recipe, 2.0, background);
            let path = reference_path(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            image.save(&path).expect("save reference");
            let sha = sha256_hex(&std::fs::read(&path).unwrap());
            println!("{}  {}", sha, path.display());
            manifest.push(json!({
                "set": name,
                "path": format!("evidence/refs/sdf-{name}@{PIN}.png"),
                "sha256": sha,
                "width": image.width(),
                "height": image.height(),
            }));
        }
        let document = json!({
            "source": "CPU translation of Makepad Sdf2d (draw/src/shader/sdf.rs) at 15cf31c3a0f67f762acf7c382b8322554b6415d3, MIT",
            "renderer": "platinum_desktop::gpu::sdf::render (f32, pixel centers at (x + 0.5) / scale)",
            "scale": 2.0,
            "specimen_points": SPECIMEN_SIZE,
            "composited_over_rgb8": background,
            "composite": "out = quantize(src / 255 + bg / 255 * (1 - a / 255)), src premultiplied",
            "references": manifest,
        });
        write_file(
            &evidence_dir().join("refs/sdf-refs.json"),
            serde_json::to_string_pretty(&document).unwrap().as_bytes(),
        );
    }

    // ------------------------------------------------------------ GPU-AT-04

    /// Independent closed-form distances (f64), written from the geometry,
    /// not from the Makepad translation.
    fn analytic_circle(p: (f64, f64), c: (f64, f64), r: f64) -> f64 {
        ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt() - r
    }

    fn analytic_rounded_rect(
        p: (f64, f64),
        origin: (f64, f64),
        size: (f64, f64),
        radius: f64,
    ) -> f64 {
        let half = (size.0 / 2.0, size.1 / 2.0);
        let center = (origin.0 + half.0, origin.1 + half.1);
        let q = (
            (p.0 - center.0).abs() - (half.0 - radius),
            (p.1 - center.1).abs() - (half.1 - radius),
        );
        let outside = (q.0.max(0.0).powi(2) + q.1.max(0.0).powi(2)).sqrt();
        outside + q.0.max(q.1).min(0.0) - radius
    }

    /// Makepad's fill coverage for distance `d` at `px` device pixels per
    /// point: `clamp(edge - d * aa)` with `edge` 0.5 and `aa` = px. The
    /// default blur (1e-5) is under `calc_blur`'s 0.001 gate, so no blur term.
    fn fill_coverage(d: f64, px: f64) -> f64 {
        (0.5 - d * px).clamp(0.0, 1.0)
    }

    fn at04_cpu_vs_analytic(_: &mut Driver) -> Outcome {
        let px = 2.0f64;
        let mut worst = 0.0f64;
        let mut samples = 0;
        let shapes: [(&str, Box<dyn Fn((f64, f64)) -> f64>); 4] = [
            (
                r#"{"kind":"circle","x":100,"y":80,"r":30}"#,
                Box::new(|p| analytic_circle(p, (100.0, 80.0), 30.0)),
            ),
            (
                r#"{"kind":"rect","x":40,"y":30,"w":90,"h":50}"#,
                Box::new(|p| analytic_rounded_rect(p, (40.0, 30.0), (90.0, 50.0), 0.0)),
            ),
            // Makepad's box takes half the corner radius: r = 7 draws 14.
            (
                r#"{"kind":"box","x":20,"y":20,"w":120,"h":70,"r":7}"#,
                Box::new(|p| analytic_rounded_rect(p, (20.0, 20.0), (120.0, 70.0), 14.0)),
            ),
            (
                r#"{"kind":"box","x":20,"y":20,"w":40,"h":30,"r":40}"#,
                Box::new(|p| analytic_rounded_rect(p, (20.0, 20.0), (40.0, 30.0), 15.0)),
            ),
        ];
        let mut state = 0x9e37_79b9u32;
        let mut next = || {
            state = sdf::hash(state);
            state as f64 / u32::MAX as f64
        };
        for (shape, distance) in &shapes {
            let recipe = format!(
                r#"{{"version":1,"layers":[{{"paint":"fill","shape":{shape},"color":[1,1,1,1]}}]}}"#
            );
            let compiled = sdf::compile_json(&recipe).map_err(|e| e.to_string())?;
            for _ in 0..4000 {
                let p = (next() * 180.0, next() * 140.0);
                let d = distance(p);
                let expected = fill_coverage(d, px);
                let got = sdf::shade(&compiled, [p.0 as f32, p.1 as f32], px as f32)[3] as f64;
                worst = worst.max((got - expected).abs());
                samples += 1;
            }
        }
        ensure!(worst < 1e-3, "worst coverage error {worst}");
        Ok(json!({"samples": samples, "worst_abs_coverage_error": worst, "tolerance": 1e-3}))
    }

    fn at04_gpu_vs_reference(driver: &mut Driver) -> Outcome {
        let mut sets = Vec::new();
        for (index, (name, _)) in SDF_PARAMETER_SETS.iter().enumerate() {
            let reference = reference_path(name);
            ensure!(
                reference.exists(),
                "missing committed reference {} (run PLATINUM_GPU_WRITE_REFS=1 first)",
                reference.display()
            );
            let fixture = sdf_fixture(index);
            let (report, reference_image, render) = diff_story(
                driver,
                "gpu/sdf-material",
                &fixture,
                &reference,
                SDF_TOLERANCE,
            )?;
            let collage_record = save_collage(
                &format!("gpu/sdf-material@{name}"),
                &collage(&reference_image, &render, &report.heatmap),
            );
            // Orientation: the same frame flipped vertically must not match.
            let flipped = image::imageops::flip_vertical(&reference_image);
            let flipped_report = diff(&flipped, &render, SDF_TOLERANCE);
            ensure!(
                report.over_tolerance == 0,
                "{name}: {} pixels beyond {SDF_TOLERANCE}/255 (max {})",
                report.over_tolerance,
                report.max
            );
            ensure!(
                flipped_report.over_tolerance > 1000,
                "{name}: the vertically flipped reference also matches"
            );
            sets.push(json!({
                "set": name,
                "reference_sha256": sha256_hex(&std::fs::read(&reference).unwrap()),
                "max_channel_error": report.max,
                "mean_channel_error": report.mean,
                "histogram_0_to_8plus": report.histogram,
                "flipped_pixels_over_tolerance": flipped_report.over_tolerance,
                "collage": collage_record,
            }));
        }
        Ok(json!({"tolerance": SDF_TOLERANCE, "sets": sets}))
    }

    fn at04_live_edit(driver: &mut Driver) -> Outcome {
        let fixture = sdf_fixture(0);
        let (handle, view) = driver.open_story("gpu/sdf-material", &fixture);
        let story = view.downcast::<SdfStory>().map_err(|_| "not an SdfStory")?;
        let material = driver.cx.update(|cx| story.read(cx).material().clone());
        let first = driver.shot(handle);
        let before = material.stats();
        let device_before = material.bindings();

        // The Lab's own control performs the edit.
        driver.with_window(handle, |window, cx| window.click("gpu-sdf-next", cx));
        let second = driver.shot(handle);
        let after = material.stats();
        let device_after = material.bindings();

        let render = crop(&second, specimen_bounds(&fixture), fixture.scale);
        let reference = image::open(reference_path(SDF_PARAMETER_SETS[1].0))
            .map_err(|e| e.to_string())?
            .to_rgba8();
        let report = diff(&reference, &render, SDF_TOLERANCE);
        let changed = differing_pixels(&first, &second);
        driver.close(handle);
        ensure!(
            after.buffer_uploads == before.buffer_uploads + 1,
            "uploads {before:?} -> {after:?}"
        );
        ensure!(
            after.pipeline_builds == before.pipeline_builds,
            "pipeline rebuilt: {before:?} -> {after:?}"
        );
        ensure!(
            after.texture_allocations == before.texture_allocations,
            "target reallocated: {before:?} -> {after:?}"
        );
        ensure!(
            device_before.iter().map(|b| b.texture).collect::<Vec<_>>()
                == device_after.iter().map(|b| b.texture).collect::<Vec<_>>(),
            "the target texture changed"
        );
        ensure!(changed > 0, "the edit changed no pixels");
        ensure!(
            report.over_tolerance == 0,
            "edited frame vs reference: max {}",
            report.max
        );
        Ok(json!({
            "before": before, "after": after,
            "changed_pixels": changed,
            "edited_vs_reference_max_error": report.max,
        }))
    }

    // ------------------------------------------------------------ GPU-AT-01

    fn at01_same_device_no_readback(driver: &mut Driver) -> Outcome {
        let fixture = sdf_fixture(0);
        let (handle, view) = driver.open_story("gpu/sdf-material", &fixture);
        let story = view.downcast::<SdfStory>().map_err(|_| "not an SdfStory")?;
        let material = driver.cx.update(|cx| story.read(cx).material().clone());
        let renderer_before = gpui_apple::custom_pass::stats();
        let image = driver.shot(handle);
        let renderer_mid = gpui_apple::custom_pass::stats();
        let _ = driver.shot(handle);
        let _ = driver.shot(handle);
        let renderer_after = gpui_apple::custom_pass::stats();
        let bindings = material.bindings();
        let identities = gpui_apple::custom_pass::renderer_identities();
        let background = driver.theme_color(|theme| theme.background);
        driver.close(handle);

        ensure!(!bindings.is_empty(), "the material holds no target");
        for binding in &bindings {
            let identity = identities
                .iter()
                .find(|i| i.renderer_id == binding.renderer_id)
                .ok_or("binding for an unknown renderer")?;
            ensure!(
                identity.device == binding.device,
                "texture on device {:#x}, renderer on {:#x}",
                binding.device,
                identity.device
            );
        }
        let first = renderer_mid.since(&renderer_before);
        let rest = renderer_after.since(&renderer_mid);
        // One readback per capture and none from the pass itself.
        ensure!(
            first.readbacks == 1,
            "first frame readbacks {}",
            first.readbacks
        );
        ensure!(
            rest.readbacks == 2,
            "two more captures made {} readbacks",
            rest.readbacks
        );
        ensure!(
            first.custom_command_buffers == 1,
            "first frame command buffers {}",
            first.custom_command_buffers
        );
        // Unchanged frames reuse the texture: no further pass command buffers.
        ensure!(
            rest.custom_command_buffers == 0,
            "unchanged frames encoded {} buffers",
            rest.custom_command_buffers
        );
        ensure!(
            rest.custom_surfaces_composited == 2,
            "composited {}",
            rest.custom_surfaces_composited
        );
        // The window background around the specimen is the theme's own color.
        let corner = image.get_pixel(2, 2);
        ensure!(
            corner.0[..3]
                .iter()
                .zip(background)
                .all(|(a, b)| a.abs_diff(b) <= 1),
            "background {:?} vs theme {:?}",
            corner,
            background
        );
        Ok(json!({
            "bindings": bindings,
            "first_frame": format!("{first:?}"),
            "unchanged_frames": format!("{rest:?}"),
            "external_frame_path": "not compared: no CVPixelBuffer producer runs in this suite",
        }))
    }

    // ------------------------------------------------------------ GPU-AT-02

    fn at02_particles_motion_and_controls(driver: &mut Driver) -> Outcome {
        let story = stories::registry().get("gpu/particles").unwrap().clone();
        let at = |t: f64| story.fixture.at_time(Some(t));
        let mut frames = Vec::new();
        let mut counters = Vec::new();
        for step in 0..4 {
            let fixture = at(1.0 + 0.4 * step as f64);
            let (handle, view) = driver.open_story("gpu/particles", &fixture);
            let field = driver.cx.update(|cx| {
                view.downcast::<ParticlesStory>()
                    .unwrap()
                    .read(cx)
                    .field()
                    .clone()
            });
            let frame = driver.shot(handle);
            counters.push(field.stats());
            frames.push(crop(&frame, specimen_bounds(&fixture), fixture.scale));
            driver.close(handle);
        }
        let motion: Vec<usize> = frames
            .windows(2)
            .map(|pair| differing_pixels(&pair[0], &pair[1]))
            .collect();
        ensure!(
            motion.iter().all(|&d| d > 500),
            "frames 400 ms apart barely differ: {motion:?}"
        );

        // The same time renders the same frame (deterministic fixture).
        let fixture = at(1.0);
        let (handle, view) = driver.open_story("gpu/particles", &fixture);
        let again = crop(
            &driver.shot(handle),
            specimen_bounds(&fixture),
            fixture.scale,
        );
        ensure!(
            differing_pixels(&frames[0], &again) == 0,
            "same fixture, different frame"
        );

        // Controls work beside the specimen.
        let entity = view
            .downcast::<ParticlesStory>()
            .map_err(|_| "not a ParticlesStory")?;
        driver.with_window(handle, |window, cx| {
            window.click("gpu-particles-toggle", cx)
        });
        let paused = driver
            .cx
            .update(|cx| entity.read(cx).field().is_suspended());
        driver.with_window(handle, |window, cx| {
            window.click("gpu-particles-counters", cx)
        });
        let label = driver.with_window(handle, |window, cx| {
            window.render_frame(cx);
            window
                .find("gpu-particles-toggle")
                .label()
                .map(str::to_string)
        });
        let field = driver.cx.update(|cx| entity.read(cx).field().clone());
        let stats = field.stats();
        driver.close(handle);
        ensure!(paused, "Pause did not suspend the field");
        ensure!(
            label.as_deref() == Some("Resume particle animation"),
            "toggle label after pause: {label:?}"
        );

        let strip = {
            let mut strip = frames[0].clone();
            for frame in &frames[1..] {
                strip = collage_pair(&strip, frame);
            }
            strip
        };
        let heat = diff(&frames[0], &frames[1], 0).heatmap;
        let record = save_collage("gpu/particles", &collage(&frames[0], &frames[1], &heat));
        let sequence = save_collage("gpu/particles-sequence", &strip);
        Ok(json!({
            "differing_pixels_between_400ms_frames": motion,
            "counters_per_frame": counters,
            "after_controls": stats,
            "collage": record,
            "sequence": sequence,
        }))
    }

    /// GPU-003 in the native Lab: the real `DesignLabView`, mounted on the
    /// Metal renderer, draws its particle field and shader skin with host
    /// passes beside ordinary controls. Nothing is encoded before the GPU
    /// mode opens or after it is left (GPU-008), and pausing stops the work.
    fn at02_lab_gpu_mode(driver: &mut Driver) -> Outcome {
        // The Lab draws in the app's appearance, put on the kit theme, a global the later
        // cases share; it is restored before this case returns.
        let kit_theme = driver
            .cx
            .update(|cx| gpui_kit::component::Theme::global(cx).clone());
        let outcome = lab_gpu_mode_frames(driver);
        driver.cx.update(|cx| cx.set_global(kit_theme));
        outcome
    }

    fn lab_gpu_mode_frames(driver: &mut Driver) -> Outcome {
        use gpui_apple::custom_pass;
        use platinum_desktop::design_lab::{DesignLabView, GpuSpecimen, LabMode};
        use platinum_desktop::{DesktopController, DesktopLaunchConfig};
        use platinum_theorem::auth::MemoryCredentialStore;

        let profile = tempfile::TempDir::new().map_err(|e| e.to_string())?;
        let launch = DesktopLaunchConfig {
            profile_dir: profile.path().to_path_buf(),
            legacy_profile_dir: None,
            workspace_roots: Vec::new(),
        };
        let controller = driver.cx.update(|cx| {
            cx.new(|_| {
                DesktopController::load_with_credentials(
                    launch,
                    Arc::new(MemoryCredentialStore::new()),
                )
                .expect("load platinum controller")
            })
        });
        apply_active_appearance(driver, &controller);
        // An ordinary laptop window: the mode's specimen and its controls fit
        // without scrolling.
        let fixture = Fixture::new(1280.0, 800.0);
        let (handle, view) = driver.open(&fixture, move |_, window, cx| {
            cx.new(|cx| DesignLabView::new(controller, window, cx))
                .into()
        });
        let lab = view
            .downcast::<DesignLabView>()
            .map_err(|_| "not a DesignLabView")?;
        // Bring the window forward as the system does for a launched window:
        // the live field runs only while its window is active.
        driver.with_window(handle, |window, _| window.activate_window());
        driver.cx.run_until_parked();
        let scale = fixture.scale;
        let present = |driver: &mut Driver, frames: usize| {
            let before = custom_pass::stats();
            for _ in 0..frames {
                driver.with_window(handle, |window, cx| {
                    window.refresh();
                    window.render_frame(cx);
                    window.present_if_needed();
                });
            }
            custom_pass::stats().since(&before)
        };

        // GPU-008: the Lab encodes no custom work before its GPU mode opens.
        let unopened = present(driver, 4);
        ensure!(
            driver.cx.update(|cx| lab.read(cx).gpu_specimen()).is_none(),
            "the GPU bench exists before its mode opened"
        );
        ensure!(
            (unopened.frames_with_custom, unopened.custom_command_buffers) == (0, 0),
            "custom work before the GPU mode opened: {unopened:?}"
        );

        driver.with_window(handle, |window, cx| {
            window.click("design-lab-mode-gpu", cx);
            window.render_frame(cx);
        });
        ensure!(
            driver.cx.update(|cx| lab.read(cx).mode()) == LabMode::Gpu,
            "the GPU tab did not open the mode"
        );
        let stage = driver.with_window(handle, |window, _| {
            window.find("design-lab-gpu-specimen").bounds()
        });
        let active = driver.with_window(handle, |window, _| window.is_window_active());

        // Particles move on the GPU: frames ~400 ms apart differ in the stage,
        // and the only readbacks are this test's captures.
        let before = custom_pass::stats();
        let mut frames = Vec::new();
        for step in 0..3 {
            if step > 0 {
                std::thread::sleep(Duration::from_millis(400));
            }
            frames.push(crop(&driver.shot(handle), stage, scale));
        }
        let running = custom_pass::stats().since(&before);
        let motion: Vec<usize> = frames
            .windows(2)
            .map(|pair| differing_pixels(&pair[0], &pair[1]))
            .collect();
        ensure!(
            active,
            "the offscreen Lab window is not active, so the live field cannot run"
        );
        ensure!(
            motion.iter().all(|&d| d > 500),
            "Lab particle frames 400 ms apart barely differ: {motion:?}"
        );
        ensure!(
            running.custom_command_buffers >= 3,
            "the Lab's particles encoded {} GPU command buffers in 3 frames",
            running.custom_command_buffers
        );
        ensure!(
            running.readbacks == 3,
            "{} readbacks for 3 captures",
            running.readbacks
        );

        // The pause beside the specimen stops both the motion and the work.
        driver.with_window(handle, |window, cx| {
            window.click("design-lab-gpu-particles-pause", cx);
            window.render_frame(cx);
        });
        let first = crop(&driver.shot(handle), stage, scale);
        let before = custom_pass::stats();
        std::thread::sleep(Duration::from_millis(400));
        let paused_frame = crop(&driver.shot(handle), stage, scale);
        let paused = custom_pass::stats().since(&before);
        let paused_motion = differing_pixels(&first, &paused_frame);
        ensure!(
            paused_motion == 0,
            "a paused field still moved: {paused_motion} pixels"
        );
        ensure!(
            paused.custom_command_buffers == 0,
            "a paused field encoded {} command buffers",
            paused.custom_command_buffers
        );
        ensure!(
            paused.custom_surfaces_composited >= 1,
            "the paused field stopped being drawn"
        );

        // The static skin draws once and is reused; the button on it works.
        driver.with_window(handle, |window, cx| {
            window.click("design-lab-gpu-skin", cx);
            window.render_frame(cx);
        });
        ensure!(
            driver.cx.update(|cx| lab.read(cx).gpu_specimen()) == Some(GpuSpecimen::Skin),
            "the skin tab did not switch the specimen"
        );
        let skin = crop(&driver.shot(handle), stage, scale);
        let distinct = {
            let mut colors: Vec<[u8; 3]> =
                skin.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]).collect();
            colors.sort_unstable();
            colors.dedup();
            colors.len()
        };
        ensure!(
            distinct > 64,
            "the skin stage has only {distinct} colors; the shader did not draw"
        );
        let steady = present(driver, 4);
        ensure!(
            steady.custom_command_buffers == 0,
            "the static skin re-encoded {} command buffers",
            steady.custom_command_buffers
        );
        ensure!(
            steady.custom_surfaces_composited == 4,
            "the skin composited {} times in 4 frames",
            steady.custom_surfaces_composited
        );
        let pressed = driver.with_window(handle, |window, cx| {
            window.click("design-lab-gpu-skin-action", cx);
            window.render_frame(cx);
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.text().contains("The action has run 1 times."))
        });
        ensure!(pressed, "the button on the skin did not run");

        // Leaving the mode leaves no custom work behind.
        driver.with_window(handle, |window, cx| {
            window.click("design-lab-mode-make", cx);
            window.render_frame(cx);
        });
        let left = present(driver, 4);
        driver.close(handle);
        ensure!(
            (left.frames_with_custom, left.custom_command_buffers) == (0, 0),
            "custom work after leaving the GPU mode: {left:?}"
        );

        let heat = diff(&frames[0], &frames[1], 0).heatmap;
        let particles = save_collage("lab/gpu-particles", &collage(&frames[0], &frames[1], &heat));
        let skin_record = save_collage("lab/gpu-skin", &skin);
        Ok(json!({
            "window_active": active,
            "stage_bounds_pt": format!("{stage:?}"),
            "differing_pixels_between_400ms_frames": motion,
            "while_running": format!("{running:?}"),
            "paused_differing_pixels": paused_motion,
            "while_paused": format!("{paused:?}"),
            "skin_distinct_colors": distinct,
            "skin_steady": format!("{steady:?}"),
            "before_mode_opened": format!("{unopened:?}"),
            "after_mode_left": format!("{left:?}"),
            "collages": [particles, skin_record],
        }))
    }

    /// DL-AT-13 and the self-customization phase on the Metal renderer: a
    /// workbench preview draws the candidate's own composer and navigation
    /// surfaces (shape, material, elevation) in the real workbench, and
    /// Cancel returns the committed pixels exactly.
    fn dl_at13_workbench_preview(driver: &mut Driver) -> Outcome {
        // Previewing writes the controller's appearance into the kit's global theme, which the
        // cases after this one share; it is put back before this case returns.
        let kit_theme = driver
            .cx
            .update(|cx| gpui_kit::component::Theme::global(cx).clone());
        let outcome = workbench_preview_frames(driver);
        driver.cx.update(|cx| cx.set_global(kit_theme));
        outcome
    }

    fn workbench_preview_frames(driver: &mut Driver) -> Outcome {
        use dl::graph::ParamValue;
        use dl::recipe::{Edit, Slot};
        use platinum_core::design::{PreviewScope, dl};
        use platinum_core::design_editor::{DesignEditor, set_number};
        use platinum_core::ids::EnvironmentId;
        use platinum_desktop::{DesktopController, DesktopLaunchConfig, WorkbenchView};
        use platinum_theorem::auth::MemoryCredentialStore;
        use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};

        let profile = tempfile::TempDir::new().map_err(|e| e.to_string())?;
        let launch = DesktopLaunchConfig {
            profile_dir: profile.path().to_path_buf(),
            legacy_profile_dir: None,
            workspace_roots: Vec::new(),
        };
        let controller = driver.cx.update(|cx| {
            cx.new(|_| {
                DesktopController::load_with_credentials(
                    launch,
                    Arc::new(MemoryCredentialStore::new()),
                )
                .expect("load platinum controller")
            })
        });
        let fixture = Fixture::new(1280.0, 800.0);
        let ctrl = controller.clone();
        let (handle, _view) = driver.open(&fixture, move |_, window, cx| {
            cx.new(|cx| WorkbenchView::new(ctrl, window, cx)).into()
        });
        // A real thread on a real loopback Theorem, so the composer is the one a person uses.
        let rt = driver.cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = rt
            .block_on(LocalTheoremServer::start(
                "tenant-gpu-test",
                "principal-gpu-test",
                "gpu-token",
                None,
                LocalProviderMode::FixedReply("ok".to_string()),
            ))
            .map_err(|e| e.to_string())?;
        driver
            .cx
            .update(|cx| {
                controller.update(cx, |ctrl, cx| {
                    ctrl.connect_environment(
                        EnvironmentId::new("local"),
                        "Local Theorem",
                        server.base_url(),
                        Some("gpu-token".to_string()),
                        cx,
                    )?;
                    ctrl.create_thread(Some("Design preview".to_string()), cx)
                })
            })
            .map_err(|e| e.to_string())?;
        driver.cx.run_until_parked();
        driver.frame(handle);
        // Nothing focused draws a caret, so frames differ only by appearance.
        driver.with_window(handle, |window, cx| window.blur(cx));
        let scale = fixture.scale;
        let composer = driver.with_window(handle, |window, _| {
            window.find("platinum-composer").bounds()
        });
        let nav_column =
            driver.with_window(handle, |window, _| window.find("platinum-sidebar").bounds());
        let committed = driver.shot(handle);

        // Candidates from one recipe that differ in a single slot, so their colors are
        // identical and every pixel that differs belongs to that slot's surface.
        let base = dl::Recipe::calm();
        let edited = |edit: &Edit| -> Result<dl::Recipe, String> {
            let mut editor = DesignEditor::new("Calm", base.clone(), None);
            editor.apply(edit).cloned().map_err(|e| format!("{e:?}"))
        };
        let (shape_node, _) = base
            .binding(dl::Role::Composer, Slot::Shape)
            .ok_or("Calm binds the composer's shape")?;
        let rounder = edited(
            &set_number(&base, &shape_node, "radius", 28.0).ok_or("the radius is a number")?,
        )?;
        let (material_node, _) = base
            .binding(dl::Role::Navigation, Slot::Material)
            .ok_or("Calm binds the navigation's material")?;
        let tinted = edited(&Edit::SetParam {
            node: material_node,
            param: "role".to_string(),
            value: ParamValue::text("selection"),
        })?;

        let preview = |driver: &mut Driver, recipe: dl::Recipe| -> Result<RgbaImage, String> {
            driver
                .with_window(handle, |window, cx| {
                    controller.update(cx, |ctrl, cx| {
                        ctrl.stage_design("Calm", recipe, PreviewScope::Workbench, Some(window), cx)
                    })
                })
                .map_err(|e| format!("{e:?}"))?;
            Ok(driver.shot(handle))
        };
        let base_frame = preview(driver, base.clone())?;
        let composer_after = driver.with_window(handle, |window, _| {
            window.find("platinum-composer").bounds()
        });
        let rounder_frame = preview(driver, rounder)?;
        let tinted_frame = preview(driver, tinted)?;
        driver.with_window(handle, |window, cx| {
            controller.update(cx, |ctrl, cx| ctrl.cancel_design_preview(Some(window), cx))
        });
        let restored = driver.shot(handle);
        driver.close(handle);
        server.shutdown();

        // The composer with room for its shadow; the sidebar as laid out.
        let halo = px(24.0);
        let composer_area = Bounds::new(
            point(composer.origin.x - halo, composer.origin.y - halo),
            size(
                composer.size.width + halo * 2.0,
                composer.size.height + halo * 2.0,
            ),
        );
        let region = |a: &RgbaImage, b: &RgbaImage, area: Bounds<Pixels>| {
            diff(&crop(a, area, scale), &crop(b, area, scale), 0)
        };
        let corner_inside = region(&base_frame, &rounder_frame, composer_area);
        let corner_all = diff(&base_frame, &rounder_frame, 0);
        let material_inside = region(&base_frame, &tinted_frame, nav_column);
        let material_all = diff(&base_frame, &tinted_frame, 0);
        let restored_diff = diff(&committed, &restored, 0);

        // A docked region outlines only its free side: under a design, the sidebar's trailing
        // device column carries the navigation edge, and its leading column and top row are
        // ground, as with the built-in border.
        let device = |v: Pixels| (f32::from(v) * scale).round() as u32;
        let left = device(nav_column.origin.x);
        let top = device(nav_column.origin.y);
        let right = device(nav_column.origin.x + nav_column.size.width);
        let middle = device(nav_column.origin.y + nav_column.size.height / 2.0);
        let ground = *base_frame.get_pixel(left + 8, middle);
        let leading = *base_frame.get_pixel(left, middle);
        let top_row = *base_frame.get_pixel(left + 8, top);
        let trailing = *base_frame.get_pixel(right - 1, middle);

        ensure!(
            composer == composer_after,
            "the preview moved the composer: {composer:?} -> {composer_after:?}"
        );
        ensure!(
            corner_inside.over_tolerance > 200,
            "the composer did not take the candidate's corner ({} pixels)",
            corner_inside.over_tolerance
        );
        ensure!(
            corner_all.over_tolerance == corner_inside.over_tolerance,
            "the corner edit changed {} pixels outside the composer",
            corner_all.over_tolerance - corner_inside.over_tolerance
        );
        ensure!(
            material_inside.over_tolerance > 1000,
            "the navigation did not take the candidate's material ({} pixels)",
            material_inside.over_tolerance
        );
        ensure!(
            material_all.over_tolerance == material_inside.over_tolerance,
            "the navigation material changed {} pixels outside the sidebar",
            material_all.over_tolerance - material_inside.over_tolerance
        );
        ensure!(
            leading == ground && top_row == ground,
            "the docked sidebar draws an edge against its neighbors: leading {leading:?}, top {top_row:?}, ground {ground:?}"
        );
        ensure!(
            trailing != ground,
            "the sidebar's trailing edge is missing: {trailing:?} on ground {ground:?}"
        );
        ensure!(
            restored_diff.max == 0,
            "Cancel left {} pixels different from the committed frame (max {})",
            restored_diff.over_tolerance,
            restored_diff.max
        );

        let corner = save_collage(
            "workbench/composer-corner",
            &collage(
                &crop(&base_frame, composer_area, scale),
                &crop(&rounder_frame, composer_area, scale),
                &corner_inside.heatmap,
            ),
        );
        let material = save_collage(
            "workbench/navigation-material",
            &collage(
                &crop(&base_frame, nav_column, scale),
                &crop(&tinted_frame, nav_column, scale),
                &material_inside.heatmap,
            ),
        );
        let preview = save_collage(
            "workbench/committed-and-preview",
            &collage(
                &committed,
                &base_frame,
                &diff(&committed, &base_frame, 0).heatmap,
            ),
        );
        let cancel = save_collage(
            "workbench/cancel-restores",
            &collage(&committed, &restored, &restored_diff.heatmap),
        );
        Ok(json!({
            "composer_bounds_pt": format!("{composer:?}"),
            "composer_pixels_changed_by_corner_14_to_28": corner_inside.over_tolerance,
            "pixels_changed_outside_composer": corner_all.over_tolerance - corner_inside.over_tolerance,
            "sidebar_pixels_changed_by_material_canvas_to_selection": material_inside.over_tolerance,
            "pixels_changed_outside_sidebar": material_all.over_tolerance - material_inside.over_tolerance,
            "sidebar_device_pixels_leading_top_trailing_ground": [leading.0, top_row.0, trailing.0, ground.0],
            "pixels_different_after_cancel": restored_diff.over_tolerance,
            "max_channel_difference_after_cancel": restored_diff.max,
            "collages": [corner, material, preview, cancel],
        }))
    }

    // ------------------------------------------------------ role glass (DL-004, GPU-005)

    /// `bounds` grown by `by` logical pixels on every side.
    fn dilate(bounds: Bounds<Pixels>, by: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(bounds.origin.x - px(by), bounds.origin.y - px(by)),
            size(
                bounds.size.width + px(by * 2.0),
                bounds.size.height + px(by * 2.0),
            ),
        )
    }

    /// Mean absolute luminance step between horizontal neighbors in `area`: high over
    /// sharp stripes, near zero over a flat or blurred fill.
    fn row_energy(frame: &RgbaImage, area: Bounds<Pixels>, scale: f32) -> f32 {
        let image = crop(frame, area, scale);
        let mut sum = 0.0;
        let mut count = 0usize;
        for y in 0..image.height() {
            for x in 1..image.width() {
                sum += (luminance8(image.get_pixel(x, y)) - luminance8(image.get_pixel(x - 1, y)))
                    .abs();
                count += 1;
            }
        }
        sum / count.max(1) as f32
    }

    /// Pixels of `b` inside `within` and outside `except` that are brighter and darker
    /// than in `a`, by luminance.
    fn brighter_darker(
        a: &RgbaImage,
        b: &RgbaImage,
        within: Bounds<Pixels>,
        except: Bounds<Pixels>,
        scale: f32,
    ) -> (usize, usize) {
        let device = |v: Pixels, round: fn(f32) -> f32| round(f32::from(v) * scale) as u32;
        let (x0, y0) = (
            device(within.origin.x, f32::floor),
            device(within.origin.y, f32::floor),
        );
        let (x1, y1) = (
            device(within.origin.x + within.size.width, f32::ceil),
            device(within.origin.y + within.size.height, f32::ceil),
        );
        let (ex0, ey0) = (
            device(except.origin.x, f32::floor),
            device(except.origin.y, f32::floor),
        );
        let (ex1, ey1) = (
            device(except.origin.x + except.size.width, f32::ceil),
            device(except.origin.y + except.size.height, f32::ceil),
        );
        let (mut brighter, mut darker) = (0, 0);
        for y in y0..y1.min(a.height()) {
            for x in x0..x1.min(a.width()) {
                if (ex0..ex1).contains(&x) && (ey0..ey1).contains(&y) {
                    continue;
                }
                let (la, lb) = (luminance8(a.get_pixel(x, y)), luminance8(b.get_pixel(x, y)));
                if lb > la {
                    brighter += 1;
                } else if lb < la {
                    darker += 1;
                }
            }
        }
        (brighter, darker)
    }

    /// Pixels of `a` and `b` that differ inside `bounds`, split into those more than a
    /// logical pixel outside `shape`'s exact outline and the rest.
    fn split_by_outline(
        a: &RgbaImage,
        b: &RgbaImage,
        bounds: Bounds<Pixels>,
        shape: &platinum_core::design::dl::geometry::Shape,
        scale: f32,
    ) -> (usize, usize) {
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let (x0, y0) = ((ox * scale).floor() as u32, (oy * scale).floor() as u32);
        let (x1, y1) = (
            ((ox + w) * scale).ceil() as u32,
            ((oy + h) * scale).ceil() as u32,
        );
        let (mut outside, mut inside) = (0, 0);
        for y in y0..y1.min(a.height()) {
            for x in x0..x1.min(a.width()) {
                if a.get_pixel(x, y).0[..3] == b.get_pixel(x, y).0[..3] {
                    continue;
                }
                let local = ((x as f32 + 0.5) / scale - ox, (y as f32 + 0.5) / scale - oy);
                if platinum_desktop::design_paint::shape_contains(shape, w, h, local, 1.0) {
                    inside += 1;
                } else {
                    outside += 1;
                }
            }
        }
        (outside, inside)
    }

    fn painted_text_containing(window: &mut Window, needle: &str) -> Option<String> {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|snapshot| snapshot.text().to_string())
            .find(|text| text.contains(needle))
    }

    /// Bundles for Calm with the composer's material replaced: glass with the given blur
    /// and refraction (no edge light, the default tint), or Calm's own pigment.
    struct GlassVariants {
        base: platinum_core::design::dl::Recipe,
        node: String,
    }

    impl GlassVariants {
        fn new() -> Result<Self, String> {
            use platinum_core::design::dl;
            let base = dl::Recipe::calm();
            let (node, _) = base
                .binding(dl::Role::Composer, dl::recipe::Slot::Material)
                .ok_or("Calm binds the composer's material")?;
            Ok(Self { base, node })
        }

        fn pigment(&self) -> Result<Vec<u8>, String> {
            use platinum_core::design::dl;
            dl::bundle::export_bundle(&self.base, &[], &dl::Limits::default())
                .map_err(|e| e.to_string())
        }

        /// Calm with a superellipse composer (an outline no rounded box approximates), in
        /// its own pigment or in clear glass.
        fn superellipse(&self, glass: bool) -> Result<Vec<u8>, String> {
            use dl::graph::{Node, ParamValue};
            use platinum_core::design::dl;
            let (shape_node, _) = self
                .base
                .binding(dl::Role::Composer, dl::recipe::Slot::Shape)
                .ok_or("Calm binds the composer's shape")?;
            let limits = dl::Limits::default();
            let mut recipe = self
                .base
                .apply(
                    &dl::recipe::Edit::AddNode {
                        node: shape_node,
                        value: Node::new("shape.superellipse")
                            .with("exponent", ParamValue::number(4.0)),
                    },
                    &limits,
                )
                .map_err(|e| e.to_string())?;
            if glass {
                let value = Node::new("material.glass")
                    .with("tint", ParamValue::text("elevated"))
                    .with("tint_opacity", ParamValue::number(0.35))
                    .with("blur", ParamValue::px(0.0))
                    .with("refraction", ParamValue::px(0.0))
                    .with("edge_light", ParamValue::number(0.0));
                recipe = recipe
                    .apply(
                        &dl::recipe::Edit::AddNode {
                            node: self.node.clone(),
                            value,
                        },
                        &limits,
                    )
                    .map_err(|e| e.to_string())?;
            }
            dl::bundle::export_bundle(&recipe, &[], &limits).map_err(|e| e.to_string())
        }

        /// The recipe a bundle carries, for staging a workbench preview.
        fn recipe(bytes: &[u8]) -> Result<platinum_core::design::dl::Recipe, String> {
            use platinum_core::design::dl;
            dl::bundle::import_bundle(bytes, &dl::Limits::default(), &Default::default())
                .map(|report| report.recipe)
                .map_err(|e| e.to_string())
        }

        fn glass(&self, blur: f64, refraction: f64) -> Result<Vec<u8>, String> {
            self.glass_lit(blur, refraction, 0.0)
        }

        fn glass_lit(
            &self,
            blur: f64,
            refraction: f64,
            edge_light: f64,
        ) -> Result<Vec<u8>, String> {
            use dl::graph::{Node, ParamValue};
            use platinum_core::design::dl;
            let value = Node::new("material.glass")
                .with("tint", ParamValue::text("elevated"))
                .with("tint_opacity", ParamValue::number(0.35))
                .with("blur", ParamValue::px(blur))
                .with("refraction", ParamValue::px(refraction))
                .with("edge_light", ParamValue::number(edge_light));
            let recipe = self
                .base
                .apply(
                    &dl::recipe::Edit::AddNode {
                        node: self.node.clone(),
                        value,
                    },
                    &dl::Limits::default(),
                )
                .map_err(|e| e.to_string())?;
            dl::bundle::export_bundle(&recipe, &[], &dl::Limits::default())
                .map_err(|e| e.to_string())
        }
    }

    type OpenLab = Result<
        (
            AnyWindowHandle,
            gpui_kit::Entity<platinum_desktop::design_lab::DesignLabView>,
            tempfile::TempDir,
        ),
        String,
    >;

    /// In the app the Lab opens inside the workbench, which first puts the controller's
    /// appearance on the kit theme (`WorkbenchView::new`). A Lab window opened on its own
    /// does the same, so it draws at the app's text size and palette, not the kit's
    /// defaults. The theme is a global: each case that calls this restores it.
    fn apply_active_appearance(
        driver: &mut Driver,
        controller: &gpui_kit::Entity<platinum_desktop::DesktopController>,
    ) {
        driver.cx.update(|cx| {
            let active = controller.read(cx).appearance.active().clone();
            platinum_desktop::theme_bridge::apply_appearance_to_theme(&active, None, cx);
        });
    }

    /// One Lab window on a fresh controller that knows what the renderer provides, as the
    /// launcher tells it.
    fn open_lab(driver: &mut Driver, fixture: &Fixture) -> OpenLab {
        open_lab_in(driver, fixture, None)
    }

    /// As `open_lab`, with the app's appearance chosen first when `mode` names one, so the
    /// Lab opens in it as it does after the person picks it in Settings.
    fn open_lab_in(
        driver: &mut Driver,
        fixture: &Fixture,
        mode: Option<platinum_core::appearance::AppearanceMode>,
    ) -> OpenLab {
        use platinum_desktop::design_lab::DesignLabView;
        use platinum_desktop::{DesktopController, DesktopLaunchConfig};
        use platinum_theorem::auth::MemoryCredentialStore;
        let profile = tempfile::TempDir::new().map_err(|e| e.to_string())?;
        let launch = DesktopLaunchConfig {
            profile_dir: profile.path().to_path_buf(),
            legacy_profile_dir: None,
            workspace_roots: Vec::new(),
        };
        let controller = driver.cx.update(|cx| {
            cx.new(|_| {
                DesktopController::load_with_credentials(
                    launch,
                    Arc::new(MemoryCredentialStore::new()),
                )
                .expect("load platinum controller")
            })
        });
        let host = gpu::design_host();
        driver.cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.set_design_environment(host.capabilities, host.reduced_transparency, None, cx)
            })
        });
        match mode {
            Some(mode) => driver
                .cx
                .update(|cx| controller.update(cx, |ctrl, cx| ctrl.set_theme_mode(mode, None, cx)))
                .map_err(|e| e.to_string())?,
            None => apply_active_appearance(driver, &controller),
        }
        let (handle, view) = driver.open(fixture, move |_, window, cx| {
            cx.new(|cx| DesignLabView::new(controller, window, cx))
                .into()
        });
        let lab = view
            .downcast::<DesignLabView>()
            .map_err(|_| "not a DesignLabView")?;
        Ok((handle, lab, profile))
    }

    /// The whole Lab window, light and dark, at 1440 x 900 and 1024 x 700 (closeout step 7):
    /// every pane starts inside the window and the panes do not overlap, the library hides
    /// only in the narrow window, and the window is painted on its appearance's own
    /// background. With `PLATINUM_GPU_EVIDENCE` set the four frames are written out.
    fn dl_lab_window(driver: &mut Driver) -> Outcome {
        // The appearance is the kit theme, a global the later cases share.
        let kit_theme = driver
            .cx
            .update(|cx| gpui_kit::component::Theme::global(cx).clone());
        let outcome = lab_window_frames(driver);
        driver.cx.update(|cx| cx.set_global(kit_theme));
        outcome
    }

    fn lab_window_frames(driver: &mut Driver) -> Outcome {
        use platinum_core::appearance::AppearanceMode;
        let near = |p: &Rgba<u8>, c: [u8; 3]| (0..3).all(|i| p[i].abs_diff(c[i]) <= 2);
        let mut frames = Vec::new();
        let mut grounds = Vec::new();
        for (mode, side) in [
            (AppearanceMode::Light, "light"),
            (AppearanceMode::Dark, "dark"),
        ] {
            let (handle, _lab, _profile) =
                open_lab_in(driver, &Fixture::new(1440.0, 900.0), Some(mode))?;
            let ground = driver.theme_color(|t| t.background);
            grounds.push(ground);
            for (name, width, height) in [("wide", 1440.0, 900.0), ("narrow", 1024.0, 700.0)] {
                driver.resize(handle, width, height);
                let image = driver.shot(handle);
                let (stage, inspector, panel, library) = driver.with_window(handle, |window, _| {
                    (
                        window.find("design-lab-stage").bounds(),
                        window.find("design-lab-inspector").bounds(),
                        window.find("design-lab-mode-panel").bounds(),
                        window.try_find("design-lab-library").map(|n| n.bounds()),
                    )
                });
                let label = format!("{name} {side}");
                ensure!(
                    library.is_some() == (name == "wide"),
                    "{label}: the library is {} in a {width} x {height} window",
                    if library.is_some() { "shown" } else { "hidden" }
                );
                // The mode panel sits beside the stage in the wide window and wraps below it,
                // further down the scrolled column, in the narrow one (the mounted layout
                // test's promise); there only its sides are held to the window.
                let wide = name == "wide";
                ensure!(
                    if wide {
                        panel.left() >= stage.right()
                    } else {
                        panel.top() >= stage.bottom()
                    },
                    "{label}: the panel is not {} the stage: panel {panel:?}, stage {stage:?}",
                    if wide { "beside" } else { "below" }
                );
                for (pane, b) in [("stage", stage), ("inspector", inspector), ("panel", panel)]
                    .into_iter()
                    .chain(library.map(|b| ("library", b)))
                {
                    let wraps = pane == "panel" && !wide;
                    ensure!(
                        f32::from(b.left()) >= 0.0
                            && f32::from(b.right()) <= width + 0.5
                            && f32::from(b.top()) >= 0.0
                            && (wraps || f32::from(b.top()) < height),
                        "{label}: the {pane} does not start inside the window: {b:?}"
                    );
                }
                ensure!(
                    library.is_none_or(|l| l.right() <= stage.left())
                        && stage.right() <= inspector.left()
                        && panel.right() <= inspector.left(),
                    "{label}: panes overlap: library {library:?}, stage {stage:?}, panel {panel:?}, inspector {inspector:?}"
                );
                let on_ground = image.pixels().filter(|p| near(p, ground)).count();
                let share = on_ground as f64 / (image.width() * image.height()) as f64;
                ensure!(
                    share >= 0.1,
                    "{label}: {:.1}% of the window is the {side} background {ground:?}",
                    share * 100.0
                );
                let evidence = save_collage(&format!("lab/window-{name}-{side}"), &image);
                frames.push(json!({
                    "frame": label,
                    "size": [width, height],
                    "background": ground,
                    "background_share": (share * 1000.0).round() / 1000.0,
                    "library": library.map(|b| format!("{b:?}")),
                    "evidence": evidence,
                }));
            }
            driver.close(handle);
        }
        let lum = |c: [u8; 3]| luminance8(&Rgba([c[0], c[1], c[2], 255]));
        ensure!(
            lum(grounds[0]) > lum(grounds[1]) + 0.3,
            "the light background {:?} is not clearly lighter than the dark one {:?}",
            grounds[0],
            grounds[1]
        );
        Ok(json!({ "frames": frames }))
    }

    /// DL-004, DL-006 and GPU-005 in the real Lab: the composer specimen paints the
    /// design's glass through the renderer's backdrop pass, clipped to its exact outline,
    /// over a moving high-contrast backdrop. Blur and refraction each change only what
    /// they should; the named fallbacks sample nothing and say so; two windows and two
    /// backing scales behave the same.
    fn dl_lab_role_glass(driver: &mut Driver) -> Outcome {
        // Importing a design applies its type scale to the kit theme, a
        // global; without the restore every later case draws larger text.
        let kit_theme = driver
            .cx
            .update(|cx| gpui_kit::component::Theme::global(cx).clone());
        reset_controls();
        let outcome = lab_role_glass_frames(driver);
        reset_controls();
        driver.cx.update(|cx| cx.set_global(kit_theme));
        outcome
    }

    fn lab_role_glass_frames(driver: &mut Driver) -> Outcome {
        use gpui_apple::custom_pass;
        use platinum_desktop::design_lab::StageBackdrop;

        let variants = GlassVariants::new()?;
        let fixture = Fixture::new(1280.0, 800.0);
        let (handle, lab, _profile) = open_lab(driver, &fixture)?;
        let mut scale = fixture.scale;
        driver.with_window(handle, |window, cx| window.blur(cx));

        let load = |driver: &mut Driver, bytes: &[u8]| {
            driver.with_window(handle, |window, cx| {
                lab.update(cx, |lab, cx| lab.import_bundle(bytes, window, cx));
            });
            driver.cx.run_until_parked();
            driver.with_window(handle, |window, cx| window.blur(cx));
        };
        let backdrop = |driver: &mut Driver, kind: StageBackdrop, phase: f32| {
            driver.cx.update(|cx| {
                lab.update(cx, |lab, cx| {
                    lab.set_stage_backdrop(kind, cx);
                    lab.set_backdrop_phase(phase, cx);
                })
            });
        };
        // A frame and what the renderer did for it.
        let shot = |driver: &mut Driver| {
            let before = custom_pass::stats();
            let frame = driver.shot(handle);
            (frame, custom_pass::stats().since(&before))
        };
        let status = |driver: &mut Driver| {
            driver.with_window(handle, |window, _| {
                painted_text_containing(window, "samples the scene behind it")
                    .or_else(|| painted_text_containing(window, "requested; drawn as"))
                    .unwrap_or_default()
            })
        };
        let composer = |driver: &mut Driver| {
            driver.with_window(handle, |window, _| {
                window.find("design-lab-specimen-composer").bounds()
            })
        };

        backdrop(driver, StageBackdrop::Stripes, 0.0);
        load(driver, &variants.glass(0.0, 0.0)?);
        let (clear, clear_stats) = shot(driver);
        let clear_status = status(driver);
        let bounds = composer(driver);
        // A band through the composer's middle, clear of its text, icons and rim.
        let band = |b: Bounds<Pixels>| {
            Bounds::new(
                point(b.origin.x + px(40.0), b.origin.y + b.size.height * 0.42),
                size(b.size.width - px(80.0), b.size.height * 0.16),
            )
        };
        // Deeper than the widest rim here (twice a 12 px refraction) plus the edge.
        let deep = |b: Bounds<Pixels>| dilate(b, -28.0);
        let ring = |b: Bounds<Pixels>| dilate(b, 12.0);
        let edge = |b: Bounds<Pixels>| dilate(b, 1.0);

        ensure!(
            clear_status.starts_with("Glass: samples the scene behind it"),
            "the composer's status does not report glass: {clear_status:?}"
        );

        // Blur, alone: the stripes under the composer soften; nothing outside its outline moves.
        load(driver, &variants.glass(16.0, 0.0)?);
        let (blurred, _) = shot(driver);
        let e_clear = row_energy(&clear, band(bounds), scale);
        let e_blurred = row_energy(&blurred, band(bounds), scale);
        let blur_outside =
            differing_pixels_except(&clear, &blurred, ring(bounds), edge(bounds), scale);
        // No self-feedback: the same state paints the same pixels again.
        let (blurred_again, _) = shot(driver);
        let repeat = diff(&blurred, &blurred_again, 0);

        // Refraction, alone: only the rim moves; the deep interior is the same sample.
        load(driver, &variants.glass(0.0, 12.0)?);
        let (refracted, _) = shot(driver);
        let refraction_deep =
            differing_pixels_except(&clear, &refracted, deep(bounds), Bounds::default(), scale);
        let refraction_rim =
            differing_pixels_except(&clear, &refracted, bounds, deep(bounds), scale);
        let refraction_outside =
            differing_pixels_except(&clear, &refracted, ring(bounds), edge(bounds), scale);

        // The backdrop moves: glass shows it; Calm's pigment does not.
        load(driver, &variants.glass(0.0, 0.0)?);
        backdrop(driver, StageBackdrop::Stripes, 6.0);
        let (clear_moved, _) = shot(driver);
        let glass_follows =
            differing_pixels_except(&clear, &clear_moved, band(bounds), Bounds::default(), scale);
        load(driver, &variants.pigment()?);
        backdrop(driver, StageBackdrop::Stripes, 0.0);
        let (pigment, pigment_stats) = shot(driver);
        backdrop(driver, StageBackdrop::Stripes, 6.0);
        let (pigment_moved, _) = shot(driver);
        let pigment_follows = differing_pixels_except(
            &pigment,
            &pigment_moved,
            band(bounds),
            Bounds::default(),
            scale,
        );
        let pigment_ring =
            differing_pixels_except(&pigment, &pigment_moved, ring(bounds), edge(bounds), scale);
        let e_pigment = row_energy(&pigment, band(bounds), scale);

        // The glass takes the composer's exact outline: over a superellipse, which no
        // rounded box approximates, it changes nothing outside the outline.
        load(driver, &variants.superellipse(false)?);
        let (shaped_pigment, _) = shot(driver);
        load(driver, &variants.superellipse(true)?);
        let (shaped_glass, _) = shot(driver);
        let shaped_bounds = composer(driver);
        let superellipse =
            platinum_core::design::dl::geometry::Shape::Superellipse { exponent: 4.0 };
        let (outline_outside, outline_inside) = split_by_outline(
            &shaped_pigment,
            &shaped_glass,
            shaped_bounds,
            &superellipse,
            scale,
        );
        load(driver, &variants.glass(0.0, 0.0)?);

        // Text stays readable over the glass on the darkest and lightest stripe.
        let text = driver.cx.update(|cx| {
            let lab = lab.read(cx);
            let dark = lab.conditions().dark;
            lab.resolved().ok().and_then(|design| {
                platinum_desktop::design_paint::RoleSurface::resolve(
                    design,
                    platinum_core::design::dl::Role::Composer,
                    dark,
                )
                .map(|s| rgb8(s.text))
            })
        });
        let text = text.ok_or("the composer resolves a text color")?;
        let glass_band = crop(&clear, band(bounds), scale);
        let (mut darkest, mut lightest) = ([255u8; 3], [0u8; 3]);
        for p in glass_band.pixels() {
            let rgb = [p[0], p[1], p[2]];
            if luminance8(p) < contrast::relative_luminance(darkest.map(|c| c as f32 / 255.0)) {
                darkest = rgb;
            }
            if luminance8(p) > contrast::relative_luminance(lightest.map(|c| c as f32 / 255.0)) {
                lightest = rgb;
            }
        }
        let ratio = |bg: [u8; 3]| {
            contrast::contrast_ratio(text.map(|v| v as f32 / 255.0), bg.map(|v| v as f32 / 255.0))
        };
        let worst_text_contrast = ratio(darkest).min(ratio(lightest));

        // Fallbacks: each samples nothing and says why.
        load(driver, &variants.glass(16.0, 0.0)?);
        driver.with_window(handle, |window, cx| {
            window.click("design-lab-reduced-transparency", cx)
        });
        driver.cx.run_until_parked();
        let (reduced, reduced_stats) = shot(driver);
        let reduced_status = status(driver);
        driver.with_window(handle, |window, cx| {
            window.click("design-lab-reduced-transparency", cx)
        });
        driver.cx.run_until_parked();
        let _ = reduced;
        glass::simulate_renderer(Some(RendererState::Unsupported));
        let (_, unsupported_stats) = shot(driver);
        let unsupported_status = status(driver);
        glass::simulate_renderer(None);
        glass::set_user_override(GlassOverride::Opaque);
        let (_, override_stats) = shot(driver);
        let override_status = status(driver);
        glass::set_user_override(GlassOverride::Auto);
        let (_, restored_stats) = shot(driver);

        // Backing scale 1: the same material, the same behavior.
        driver.cx.simulate_window_scale_factor_change(handle, 1.0);
        scale = 1.0;
        load(driver, &variants.glass(0.0, 0.0)?);
        backdrop(driver, StageBackdrop::Stripes, 0.0);
        let (clear_1x, _) = shot(driver);
        let bounds_1x = composer(driver);
        load(driver, &variants.glass(16.0, 0.0)?);
        let (blurred_1x, _) = shot(driver);
        let e_clear_1x = row_energy(&clear_1x, band(bounds_1x), scale);
        let e_blurred_1x = row_energy(&blurred_1x, band(bounds_1x), scale);
        let outside_1x = differing_pixels_except(
            &clear_1x,
            &blurred_1x,
            ring(bounds_1x),
            edge(bounds_1x),
            scale,
        );
        driver.cx.simulate_window_scale_factor_change(handle, 2.0);
        scale = 2.0;

        // A second window with a plain ground: each window's glass samples its own scene.
        let (second, second_lab, _second_profile) = open_lab(driver, &fixture)?;
        driver.with_window(second, |window, cx| {
            second_lab.update(cx, |lab, cx| {
                lab.import_bundle(&variants.glass(0.0, 0.0).unwrap_or_default(), window, cx)
            });
            window.blur(cx);
        });
        driver.cx.run_until_parked();
        load(driver, &variants.glass(0.0, 0.0)?);
        let (first_frame, _) = shot(driver);
        let second_frame = driver.shot(second);
        let second_bounds = driver.with_window(second, |window, _| {
            window.find("design-lab-specimen-composer").bounds()
        });
        let e_first = row_energy(&first_frame, band(bounds), scale);
        let e_second = row_energy(&second_frame, band(second_bounds), scale);
        driver.close(second);
        driver.close(handle);

        let collage_blur = save_collage(
            "lab/glass-blur-0-vs-16",
            &collage(
                &crop(&clear, ring(bounds), 2.0),
                &crop(&blurred, ring(bounds), 2.0),
                &diff(
                    &crop(&clear, ring(bounds), 2.0),
                    &crop(&blurred, ring(bounds), 2.0),
                    0,
                )
                .heatmap,
            ),
        );
        let collage_refraction = save_collage(
            "lab/glass-refraction-0-vs-12",
            &collage(
                &crop(&clear, ring(bounds), 2.0),
                &crop(&refracted, ring(bounds), 2.0),
                &diff(
                    &crop(&clear, ring(bounds), 2.0),
                    &crop(&refracted, ring(bounds), 2.0),
                    0,
                )
                .heatmap,
            ),
        );
        let collage_moving = save_collage(
            "lab/glass-follows-moving-backdrop",
            &collage(
                &crop(&clear, ring(bounds), 2.0),
                &crop(&clear_moved, ring(bounds), 2.0),
                &diff(
                    &crop(&clear, ring(bounds), 2.0),
                    &crop(&clear_moved, ring(bounds), 2.0),
                    0,
                )
                .heatmap,
            ),
        );
        ensure!(
            e_clear > 4.0 * e_pigment.max(0.001),
            "clear glass does not show the stripes behind it: energy {e_clear} vs pigment {e_pigment}"
        );
        ensure!(
            e_blurred < 0.35 * e_clear,
            "blur 16 did not soften the backdrop: energy {e_blurred} vs {e_clear} at blur 0"
        );
        ensure!(
            blur_outside == 0,
            "the blur edit changed {blur_outside} pixels outside the composer's outline"
        );
        ensure!(
            repeat.max == 0,
            "the same glass frame repainted differently ({} pixels): self-feedback",
            repeat.over_tolerance
        );
        ensure!(
            refraction_deep == 0,
            "refraction changed {refraction_deep} pixels deep inside the composer"
        );
        ensure!(
            refraction_rim > 500,
            "refraction 12 moved only {refraction_rim} rim pixels"
        );
        ensure!(
            refraction_outside == 0,
            "the refraction edit changed {refraction_outside} pixels outside the outline"
        );
        ensure!(
            outline_outside == 0,
            "the superellipse composer's glass changed {outline_outside} pixels outside its outline"
        );
        ensure!(
            outline_inside > 1000,
            "the superellipse composer's glass changed only {outline_inside} pixels inside"
        );
        ensure!(
            glass_follows > 500,
            "the glass did not follow the moving backdrop ({glass_follows} pixels)"
        );
        ensure!(
            pigment_follows == 0,
            "the opaque pigment showed the moving backdrop ({pigment_follows} pixels)"
        );
        ensure!(
            pigment_ring > 0,
            "positive control: the backdrop around the composer did not move"
        );
        ensure!(
            clear_stats.backdrop_captures >= 1,
            "the glass composer captured no backdrop: {clear_stats:?}"
        );
        ensure!(
            pigment_stats.backdrop_captures == 0,
            "Calm's pigment composer captured a backdrop: {pigment_stats:?}"
        );
        ensure!(
            worst_text_contrast >= 4.5,
            "text over the glass falls to {worst_text_contrast:.2}:1 ({darkest:?} / {lightest:?})"
        );
        ensure!(
            reduced_status.starts_with("Glass requested; drawn as pigment"),
            "reduce transparency status: {reduced_status:?}"
        );
        ensure!(
            reduced_stats.backdrop_captures == 0,
            "reduce transparency still sampled: {reduced_stats:?}"
        );
        ensure!(
            unsupported_status.contains("Fallback: frosted tint, because"),
            "unsupported renderer status: {unsupported_status:?}"
        );
        ensure!(
            unsupported_stats.backdrop_captures == 0,
            "an unsupported renderer still sampled: {unsupported_stats:?}"
        );
        ensure!(
            override_status.contains("Fallback: opaque, because"),
            "user override status: {override_status:?}"
        );
        ensure!(
            override_stats.backdrop_captures == 0,
            "the opaque override still sampled: {override_stats:?}"
        );
        ensure!(
            restored_stats.backdrop_captures >= 1,
            "glass did not return after the fallbacks: {restored_stats:?}"
        );
        ensure!(
            e_blurred_1x < 0.35 * e_clear_1x,
            "at backing scale 1 blur 16 did not soften the backdrop: {e_blurred_1x} vs {e_clear_1x}"
        );
        ensure!(
            outside_1x == 0,
            "at backing scale 1 the blur edit changed {outside_1x} pixels outside the outline"
        );
        ensure!(
            e_first > 4.0 * e_second.max(0.001),
            "the plain window's glass shows stripes from the other window: {e_second} vs {e_first}"
        );

        Ok(json!({
            "composer_bounds_pt": format!("{bounds:?}"),
            "status_glass": clear_status,
            "backdrop_captures_per_glass_frame": clear_stats.backdrop_captures,
            "band_energy": {"pigment": e_pigment, "glass_blur_0": e_clear, "glass_blur_16": e_blurred, "scale_1_blur_0": e_clear_1x, "scale_1_blur_16": e_blurred_1x},
            "pixels_outside_outline_changed": {"blur": blur_outside, "refraction": refraction_outside, "blur_scale_1": outside_1x},
            "refraction_pixels": {"deep_interior": refraction_deep, "rim": refraction_rim},
            "moving_backdrop_band_pixels": {"glass": glass_follows, "pigment": pigment_follows, "ring_around_pigment": pigment_ring},
            "repaint_max_difference": repeat.max,
            "superellipse_glass_vs_pigment_pixels": {"outside_outline": outline_outside, "inside_outline": outline_inside},
            "worst_text_contrast_over_glass": worst_text_contrast,
            "fallbacks": [
                {"case": "lab reduce transparency", "status": reduced_status, "captures": reduced_stats.backdrop_captures},
                {"case": "unsupported renderer", "status": unsupported_status, "captures": unsupported_stats.backdrop_captures},
                {"case": "opaque override", "status": override_status, "captures": override_stats.backdrop_captures},
            ],
            "two_windows_band_energy": {"stripes": e_first, "plain": e_second},
            "collages": [collage_blur, collage_refraction, collage_moving],
        }))
    }

    /// DL-004 in the workbench: previewing a design whose composer is glass paints the
    /// workbench's real composer through the backdrop pass (Calm's pigment captures
    /// nothing), edge light alone changes only the rim, nothing outside the composer
    /// moves, and Cancel restores the exact pixels. The workbench composer sits below the
    /// transcript rather than over it, so its backdrop is the plain thread ground; blur
    /// and refraction over moving content are measured in the Lab case.
    fn dl_workbench_role_glass(driver: &mut Driver) -> Outcome {
        let kit_theme = driver
            .cx
            .update(|cx| gpui_kit::component::Theme::global(cx).clone());
        reset_controls();
        let outcome = workbench_role_glass_frames(driver);
        reset_controls();
        driver.cx.update(|cx| cx.set_global(kit_theme));
        outcome
    }

    fn workbench_role_glass_frames(driver: &mut Driver) -> Outcome {
        use gpui_apple::custom_pass;
        use platinum_core::design::PreviewScope;
        use platinum_core::ids::EnvironmentId;
        use platinum_desktop::{DesktopController, DesktopLaunchConfig, WorkbenchView};
        use platinum_theorem::auth::MemoryCredentialStore;
        use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};

        let variants = GlassVariants::new()?;
        let profile = tempfile::TempDir::new().map_err(|e| e.to_string())?;
        let launch = DesktopLaunchConfig {
            profile_dir: profile.path().to_path_buf(),
            legacy_profile_dir: None,
            workspace_roots: Vec::new(),
        };
        let controller = driver.cx.update(|cx| {
            cx.new(|_| {
                DesktopController::load_with_credentials(
                    launch,
                    Arc::new(MemoryCredentialStore::new()),
                )
                .expect("load platinum controller")
            })
        });
        let host = gpu::design_host();
        driver.cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.set_design_environment(host.capabilities, host.reduced_transparency, None, cx)
            })
        });
        let fixture = Fixture::new(1280.0, 800.0);
        let ctrl = controller.clone();
        let (handle, _view) = driver.open(&fixture, move |_, window, cx| {
            cx.new(|cx| WorkbenchView::new(ctrl, window, cx)).into()
        });
        let rt = driver.cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = rt
            .block_on(LocalTheoremServer::start(
                "tenant-gpu-test",
                "principal-gpu-test",
                "gpu-token",
                None,
                LocalProviderMode::FixedReply("ok".to_string()),
            ))
            .map_err(|e| e.to_string())?;
        driver
            .cx
            .update(|cx| {
                controller.update(cx, |ctrl, cx| {
                    ctrl.connect_environment(
                        EnvironmentId::new("local"),
                        "Local Theorem",
                        server.base_url(),
                        Some("gpu-token".to_string()),
                        cx,
                    )?;
                    ctrl.create_thread(Some("Glass preview".to_string()), cx)
                })
            })
            .map_err(|e| e.to_string())?;
        driver.cx.run_until_parked();
        driver.frame(handle);
        driver.with_window(handle, |window, cx| window.blur(cx));
        let scale = fixture.scale;
        let composer = driver.with_window(handle, |window, _| {
            window.find("platinum-composer-surface").bounds()
        });
        let shot = |driver: &mut Driver| {
            let before = custom_pass::stats();
            let frame = driver.shot(handle);
            (frame, custom_pass::stats().since(&before))
        };
        let (committed, committed_stats) = shot(driver);
        let preview =
            |driver: &mut Driver,
             bytes: Vec<u8>|
             -> Result<(RgbaImage, gpui_apple::custom_pass::RendererStats), String> {
                let recipe = GlassVariants::recipe(&bytes)?;
                driver
                    .with_window(handle, |window, cx| {
                        controller.update(cx, |ctrl, cx| {
                            ctrl.stage_design(
                                "Calm",
                                recipe,
                                PreviewScope::Workbench,
                                Some(window),
                                cx,
                            )
                        })
                    })
                    .map_err(|e| format!("{e:?}"))?;
                Ok(shot(driver))
            };
        let (pigment, pigment_stats) = preview(driver, variants.pigment()?)?;
        let (unlit, unlit_stats) = preview(driver, variants.glass_lit(16.0, 8.0, 0.0)?)?;
        let (lit, _) = preview(driver, variants.glass_lit(16.0, 8.0, 0.8)?)?;
        // The display's reduce transparency: the workbench draws the opaque fallback.
        accessibility::set_override(Some(accessibility::DisplaySettings {
            reduce_transparency: true,
            ..Default::default()
        }));
        let (_, reduced_stats) = shot(driver);
        accessibility::set_override(None);
        driver.with_window(handle, |window, cx| {
            controller.update(cx, |ctrl, cx| ctrl.cancel_design_preview(Some(window), cx))
        });
        let (restored, _) = shot(driver);
        driver.close(handle);
        server.shutdown();

        let halo = 24.0;
        let area = dilate(composer, halo);
        let deep = dilate(composer, -20.0);
        let glass_inside =
            differing_pixels_except(&pigment, &unlit, composer, Bounds::default(), scale);
        let glass_outside =
            differing_pixels_except(&pigment, &unlit, dilate(composer, 400.0), area, scale);
        let light_rim = differing_pixels_except(&unlit, &lit, composer, deep, scale);
        let (lit_brighter, lit_darker) = brighter_darker(&unlit, &lit, composer, deep, scale);
        let light_deep = differing_pixels_except(&unlit, &lit, deep, Bounds::default(), scale);
        let light_outside =
            differing_pixels_except(&unlit, &lit, area, dilate(composer, 1.0), scale);
        let restored_diff = diff(&committed, &restored, 0);

        let glass_collage = save_collage(
            "workbench/composer-glass",
            &collage(
                &crop(&pigment, area, scale),
                &crop(&unlit, area, scale),
                &diff(&crop(&pigment, area, scale), &crop(&unlit, area, scale), 0).heatmap,
            ),
        );
        let light_collage = save_collage(
            "workbench/composer-edge-light",
            &collage(
                &crop(&unlit, area, scale),
                &crop(&lit, area, scale),
                &diff(&crop(&unlit, area, scale), &crop(&lit, area, scale), 0).heatmap,
            ),
        );
        ensure!(
            committed_stats.backdrop_captures == 0,
            "the committed workbench captured a backdrop: {committed_stats:?}"
        );
        ensure!(
            pigment_stats.backdrop_captures == 0,
            "Calm's pigment composer captured a backdrop: {pigment_stats:?}"
        );
        ensure!(
            glass_inside > 1000,
            "the composer did not take the candidate's glass ({glass_inside} pixels)"
        );
        ensure!(
            glass_outside == 0,
            "the glass candidate changed {glass_outside} pixels away from the composer"
        );
        // The renderer's rim light is a band 1.5 device pixels wide that adds light and
        // clamps at white, so on a light composer only part of the band can show: what is
        // asserted is that it is there, only on the rim, and only ever brightens.
        ensure!(
            light_rim > 50,
            "edge light 0.8 lit only {light_rim} rim pixels"
        );
        ensure!(
            lit_darker == 0 && lit_brighter == light_rim,
            "edge light darkened {lit_darker} rim pixels ({lit_brighter} brighter of {light_rim})"
        );
        ensure!(
            light_deep == 0,
            "edge light changed {light_deep} pixels deep inside the composer"
        );
        ensure!(
            light_outside == 0,
            "edge light changed {light_outside} pixels outside the composer's outline"
        );
        ensure!(
            unlit_stats.backdrop_captures >= 1,
            "the glass composer captured no backdrop: {unlit_stats:?}"
        );
        ensure!(
            reduced_stats.backdrop_captures == 0,
            "reduce transparency still sampled: {reduced_stats:?}"
        );
        ensure!(
            restored_diff.max == 0,
            "Cancel left {} pixels different from the committed frame (max {})",
            restored_diff.over_tolerance,
            restored_diff.max
        );
        Ok(json!({
            "composer_bounds_pt": format!("{composer:?}"),
            "backdrop_captures": {"committed": committed_stats.backdrop_captures, "pigment": pigment_stats.backdrop_captures, "glass": unlit_stats.backdrop_captures, "reduce_transparency": reduced_stats.backdrop_captures},
            "glass_vs_pigment_pixels": {"inside_composer": glass_inside, "away_from_composer": glass_outside},
            "edge_light_pixels": {"rim": light_rim, "rim_brighter": lit_brighter, "rim_darker": lit_darker, "deep_interior": light_deep, "outside_outline": light_outside},
            "pixels_different_after_cancel": restored_diff.over_tolerance,
            "collages": [glass_collage, light_collage],
        }))
    }

    /// What the app tells the appearance owner (`gpu::design_host`) follows
    /// the renderer and the display setting: `backdrop` only while glass can
    /// sample the scene, and a reported device error drops it.
    fn design_host_reports_renderer(_driver: &mut Driver) -> Outcome {
        reset_controls();
        let real = gpu::design_host();
        glass::simulate_renderer(Some(RendererState::Unsupported));
        let unsupported = gpu::design_host();
        glass::simulate_renderer(Some(RendererState::DeviceError));
        let device_error = gpu::design_host();
        glass::simulate_renderer(None);
        accessibility::set_override(Some(accessibility::DisplaySettings {
            reduce_transparency: true,
            ..Default::default()
        }));
        let reduced = gpu::design_host();
        reset_controls();
        let after = gpu::design_host();

        let backdrop = |host: &gpu::DesignHost| host.capabilities.contains("backdrop");
        ensure!(
            backdrop(&real),
            "the Metal renderer did not report backdrop: {real:?}"
        );
        ensure!(
            real.capabilities.len() == 1,
            "unexpected capability names: {real:?}"
        );
        ensure!(
            !backdrop(&unsupported),
            "an unsupported renderer reported backdrop"
        );
        ensure!(!backdrop(&device_error), "a device error kept backdrop");
        ensure!(
            reduced.reduced_transparency && backdrop(&reduced),
            "reduce transparency: {reduced:?}"
        );
        ensure!(
            after == real,
            "the host did not return to the real renderer: {after:?}"
        );
        Ok(json!({
            "real": format!("{real:?}"),
            "unsupported": format!("{unsupported:?}"),
            "device_error": format!("{device_error:?}"),
            "reduced_transparency": format!("{reduced:?}"),
        }))
    }

    fn collage_pair(a: &RgbaImage, b: &RgbaImage) -> RgbaImage {
        let mut out = RgbaImage::from_pixel(
            a.width() + 8 + b.width(),
            a.height().max(b.height()),
            Rgba([128, 128, 128, 255]),
        );
        image::imageops::replace(&mut out, a, 0, 0);
        image::imageops::replace(&mut out, b, (a.width() + 8) as i64, 0);
        out
    }

    fn at02_bounds_clipping_zorder(driver: &mut Driver) -> Outcome {
        // Particles: nothing outside the specimen; no dark fringes inside.
        let story = stories::registry().get("gpu/particles").unwrap().clone();
        let fixture = story.fixture.at_time(Some(2.0));
        let (handle, _) = driver.open_story("gpu/particles", &fixture);
        let frame = driver.shot(handle);
        let background = driver.theme_color(|theme| theme.background);
        let palette = driver.cx.update(|cx| {
            let theme = cx.theme();
            [theme.chart_1, theme.chart_2, theme.chart_3].map(rgb8)
        });
        driver.close(handle);
        let bounds = specimen_bounds(&fixture);
        let scale = fixture.scale;
        let (x0, y0) = (
            (f32::from(bounds.origin.x) * scale) as i64,
            (f32::from(bounds.origin.y) * scale) as i64,
        );
        let (x1, y1) = (
            x0 + (f32::from(bounds.size.width) * scale) as i64,
            y0 + (f32::from(bounds.size.height) * scale) as i64,
        );
        let mut outside_mismatch = 0;
        let mut ring = 0;
        for y in (y0 - 6)..(y1 + 6) {
            for x in (x0 - 6)..(x1 + 6) {
                let inside = x >= x0 && x < x1 && y >= y0 && y < y1;
                if inside || x < 0 || y < 0 {
                    continue;
                }
                ring += 1;
                let p = frame.get_pixel(x as u32, y as u32);
                if p.0[..3] != background {
                    outside_mismatch += 1;
                }
            }
        }
        ensure!(
            outside_mismatch == 0,
            "{outside_mismatch} of {ring} pixels around the specimen are not background"
        );
        let floor = palette
            .iter()
            .chain(std::iter::once(&background))
            .map(|c| contrast::relative_luminance(c.map(|v| v as f32 / 255.0)))
            .fold(f32::INFINITY, f32::min);
        let specimen = crop(&frame, bounds, scale);
        let darkest = specimen
            .pixels()
            .map(luminance8)
            .fold(f32::INFINITY, f32::min);
        let painted = specimen.pixels().filter(|p| p.0[..3] != background).count();
        ensure!(painted > 1000, "only {painted} particle pixels");
        ensure!(
            darkest >= floor - 0.01,
            "a pixel darker ({darkest}) than every color it could mix ({floor}): premultiplied edge error"
        );

        // Skin: the control laid over the skin draws on top, and works.
        let skin_fixture = stories::registry().get("gpu/shader-skin").unwrap().fixture;
        let (handle, view) = driver.open_story("gpu/shader-skin", &skin_fixture);
        let frame = driver.shot(handle);
        let button =
            driver.with_window(handle, |window, _| window.find("gpu-skin-action").bounds());
        driver.with_window(handle, |window, cx| window.click("gpu-skin-action", cx));
        let skin_story = view
            .downcast::<SkinStory>()
            .map_err(|_| "not a SkinStory")?;
        let presses = driver.cx.update(|cx| skin_story.read(cx).presses());
        let primary = driver.theme_color(|theme| theme.primary);
        let frame_again = driver.shot(handle);
        let frame_idle = driver.shot(handle);
        let skin = driver.cx.update(|cx| skin_story.read(cx).skin().clone());
        let skin_stats = skin.stats();
        driver.close(handle);
        let center = frame.get_pixel(
            ((f32::from(button.origin.x) + 6.0) * 2.0) as u32,
            ((f32::from(button.center().y)) * 2.0) as u32,
        );
        ensure!(
            presses == 1,
            "the button over the skin took {presses} presses"
        );
        ensure!(
            center.0[..3]
                .iter()
                .zip(primary)
                .all(|(a, b)| a.abs_diff(b) <= 2),
            "button fill {center:?} vs theme primary {primary:?}: the skin is drawn over the control"
        );
        // A static skin encodes once and is reused afterwards.
        ensure!(
            skin_stats.encodes == 1,
            "static skin encoded {} times",
            skin_stats.encodes
        );
        // The press changes the control itself (hover, focus ring) and the
        // caption beside the specimen; every skin pixel outside the control
        // and its 4 pt focus ring is identical across the press, and the
        // whole specimen is identical between two idle frames.
        let control = Bounds::new(
            button.origin - point(px(4.0), px(4.0)),
            button.size + size(px(8.0), px(8.0)),
        );
        let skin_diff = differing_pixels_except(
            &frame,
            &frame_again,
            specimen_bounds(&skin_fixture),
            control,
            2.0,
        );
        ensure!(
            skin_diff == 0,
            "the static skin changed outside the control across the press ({skin_diff} pixels)"
        );
        let idle_diff = differing_pixels(
            &crop(&frame_again, specimen_bounds(&skin_fixture), 2.0),
            &crop(&frame_idle, specimen_bounds(&skin_fixture), 2.0),
        );
        ensure!(
            idle_diff == 0,
            "the static skin changed between idle frames ({idle_diff} pixels)"
        );
        Ok(json!({
            "pixels_checked_around_specimen": ring,
            "darkest_specimen_luminance": darkest,
            "luminance_floor": floor,
            "particle_pixels": painted,
            "skin_stats": skin_stats,
            "button_center_rgb": center.0,
            "control_pixels_changed_by_press": differing_pixels(&crop(&frame, control, 2.0), &crop(&frame_again, control, 2.0)),
        }))
    }

    fn at02_resize_and_scale(driver: &mut Driver) -> Outcome {
        let story = stories::registry().get("gpu/particles").unwrap().clone();
        let fixture = story.fixture.at_time(Some(1.5));
        let (handle, view) = driver.open_story("gpu/particles", &fixture);
        let field = driver.cx.update(|cx| {
            view.downcast::<ParticlesStory>()
                .unwrap()
                .read(cx)
                .field()
                .clone()
        });
        let _ = driver.shot(handle);
        let at_start = field.bindings();
        driver.resize(handle, 900.0, 420.0);
        let resized = driver.shot(handle);
        let after_resize = field.bindings();
        driver.cx.simulate_window_scale_factor_change(handle, 1.0);
        let rescaled = driver.shot(handle);
        let after_scale = field.bindings();
        driver.close(handle);
        let expect = |width: f32, height: f32, scale: f32| {
            let b = specimen_bounds(&fixture.with_size(width, height));
            (
                (f32::from(b.size.width) * scale).round() as u64,
                (f32::from(b.size.height) * scale).round() as u64,
            )
        };
        let dims = |bindings: &[gpu::TargetBinding]| {
            bindings.first().map(|b| (b.width as u64, b.height as u64))
        };
        ensure!(
            dims(&at_start) == Some(expect(fixture.width, fixture.height, 2.0)),
            "start {at_start:?}"
        );
        ensure!(
            dims(&after_resize) == Some(expect(900.0, 420.0, 2.0)),
            "after resize {after_resize:?}"
        );
        ensure!(
            dims(&after_scale) == Some(expect(900.0, 420.0, 1.0)),
            "after scale {after_scale:?}"
        );
        ensure!(
            resized.dimensions() == (1800, 840),
            "frame {:?}",
            resized.dimensions()
        );
        ensure!(
            rescaled.dimensions() == (900, 420),
            "frame {:?}",
            rescaled.dimensions()
        );
        Ok(json!({
            "start": at_start, "after_resize": after_resize, "after_scale": after_scale,
            "stats": field.stats(),
        }))
    }

    // ------------------------------------------------------------ GPU-AT-03

    struct MaterialView {
        material: SdfMaterial,
    }

    impl Render for MaterialView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().bg(cx.theme().background).child(
                div()
                    .absolute()
                    .left(px(stories::GUTTER))
                    .top(px(stories::GUTTER))
                    .w(px(SPECIMEN_SIZE.0))
                    .h(px(SPECIMEN_SIZE.1))
                    .child(gpu::sdf_specimen(self.material.clone())),
            )
        }
    }

    fn at03_two_windows(driver: &mut Driver) -> Outcome {
        let fixture = sdf_fixture(2);
        let shared = SdfMaterial::new(sdf::compile_json(SDF_PARAMETER_SETS[2].1).unwrap());
        let reference = image::open(reference_path(SDF_PARAMETER_SETS[2].0))
            .map_err(|e| e.to_string())?
            .to_rgba8();
        let open = |driver: &mut Driver, material: SdfMaterial| {
            driver.open(&fixture, move |fixture, window, cx| {
                platinum_desktop::stories::gpu::apply_appearance(fixture, window, cx);
                cx.new(|_| MaterialView { material }).into()
            })
        };
        let check = |frame: &RgbaImage| {
            diff(
                &reference,
                &crop(frame, specimen_bounds(&fixture), 2.0),
                SDF_TOLERANCE,
            )
        };
        let (a, _) = open(driver, shared.clone());
        let (b, _) = open(driver, shared.clone());
        let frame_a = driver.shot(a);
        let frame_b = driver.shot(b);
        let both = shared.bindings();
        let resident_both = shared.stats().resident_texture_bytes;
        ensure!(both.len() == 2, "bindings for two windows: {both:?}");
        ensure!(
            both[0].renderer_id != both[1].renderer_id,
            "one renderer for two windows"
        );
        ensure!(
            both[0].texture != both[1].texture,
            "two windows share a texture"
        );
        let (ra, rb) = (check(&frame_a), check(&frame_b));
        ensure!(
            ra.over_tolerance == 0 && rb.over_tolerance == 0,
            "window frames off reference: {} / {}",
            ra.max,
            rb.max
        );

        // Resize one window; the other keeps its target untouched.
        driver.resize(a, 720.0, 300.0);
        let frame_a2 = driver.shot(a);
        let frame_b2 = driver.shot(b);
        let after_resize = shared.bindings();
        let b_id = both.iter().map(|x| x.renderer_id).max().unwrap_or_default();
        let b_kept = after_resize.iter().find(|x| x.renderer_id == b_id).copied();
        ensure!(
            b_kept == both.iter().find(|x| x.renderer_id == b_id).copied(),
            "resizing window A changed window B's target: {both:?} -> {after_resize:?}"
        );
        ensure!(
            check(&frame_a2).over_tolerance == 0,
            "resized window off reference"
        );
        ensure!(
            check(&frame_b2).over_tolerance == 0,
            "other window off reference after resize"
        );

        // Close A: its target is released at the next encode; B still draws.
        driver.close(a);
        let frame_b3 = driver.shot(b);
        let after_close = shared.bindings();
        let resident_after_close = shared.stats().resident_texture_bytes;
        ensure!(after_close.len() == 1, "after close: {after_close:?}");
        ensure!(
            resident_after_close * 2 == resident_both,
            "resident {resident_both} -> {resident_after_close}"
        );
        ensure!(
            check(&frame_b3).over_tolerance == 0,
            "surviving window off reference"
        );

        // Reopen: a fresh renderer and target, correct first frame.
        let (c, _) = open(driver, shared.clone());
        let frame_c = driver.shot(c);
        let reopened = shared.bindings();
        driver.close(c);
        driver.close(b);
        ensure!(reopened.len() == 2, "after reopen: {reopened:?}");
        ensure!(
            check(&frame_c).over_tolerance == 0,
            "reopened window's first frame off reference"
        );
        Ok(json!({
            "two_windows": both,
            "after_resize": after_resize,
            "after_close": after_close,
            "resident_bytes": [resident_both, resident_after_close],
            "reopened": reopened,
            "release_rule": "a closed renderer's target is dropped at the next encode; Metal command buffers retain the textures they reference until they complete",
        }))
    }

    /// Default packaging is browser-free (GPU-AT-09), so the Ladybird crate is
    /// compiled only with the `ladybird-presence` feature.
    #[cfg(not(feature = "ladybird-presence"))]
    fn at03_ladybird(_: &mut Driver) -> Outcome {
        Ok(json!({
            "blocked": "blocked: built without the ladybird-presence feature; run `cargo test -p platinum-desktop --features ladybird-presence --test gpu`"
        }))
    }

    #[cfg(feature = "ladybird-presence")]
    use ladybird_lease::{at03_ladybird, at03_presence_view};

    /// Default packaging is browser-free (GPU-AT-09): the presence view exists only
    /// with the `ladybird-presence` feature.
    #[cfg(not(feature = "ladybird-presence"))]
    fn at03_presence_view(_: &mut Driver) -> Outcome {
        Ok(json!({
            "blocked": "blocked: built without the ladybird-presence feature; run `cargo test -p platinum-desktop --features ladybird-presence --test gpu`"
        }))
    }

    /// GPU-AT-03 with Ladybird's own frames: the hub's zero-copy `IOSurface`
    /// backing stores, leased from the presence lane's `MetalIosurfaceBridge`
    /// and drawn by this renderer as `surface(CVPixelBuffer)` in two windows,
    /// with the Lab's glass over one frame.
    #[cfg(feature = "ladybird-presence")]
    mod ladybird_lease {
        use std::collections::HashMap;
        use std::sync::Mutex as StdMutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use gpui_kit::{
            DevicePixels, Entity, ObjectFit, SurfaceAlpha, SurfaceMetadata, SurfaceRowOrder, canvas,
        };
        use platinum_core::browser::{
            AlphaMode, ColorSpace, FrameGeneration, FrameLeasePool, FrameOrientation,
            FrameSurfaceDescriptor, FrameTransferTelemetry, PixelFormat, ProducerState,
            ReaderLeaseToken,
        };
        use platinum_core::identity::{
            BrowserPageId, PresentationId, ProcessGeneration, ResizeGeneration, ViewGeneration,
        };
        use platinum_ladybird::{
            CvPixelBufferHandle, GpuCompositeRequest, LadybirdHubClient, MetalIosurfaceBridge,
        };

        use super::*;

        /// The hub view, in CSS pixels at two device pixels per pixel.
        const VIEW: (u32, u32) = (320, 200);
        /// Where each window draws the frame (logical pixels).
        const FRAME: (f32, f32, f32, f32) = (16.0, 16.0, 240.0, 150.0);
        /// Glass over the frame: it would sample Ladybird's pixels.
        const OVER: (f32, f32, f32, f32) = (100.0, 60.0, 80.0, 60.0);
        /// Glass over GPUI content only, far beyond its sample margin from the frame.
        const AWAY: (f32, f32, f32, f32) = (380.0, 220.0, 100.0, 70.0);
        /// Points on the frame that no glass covers, near its two lower corners.
        /// Ladybird pads its backing stores with resize slack and presents the page
        /// in the top-left part, so both points would read the slack if the whole
        /// buffer were drawn instead of the presented rect.
        const PROBES: [(f32, f32); 2] = [(40.0, 140.0), (244.0, 154.0)];
        const EMERALD: ([u8; 3], &str) = ([0x12, 0x99, 0x44], "#129944");
        const CRIMSON: ([u8; 3], &str) = ([0xc0, 0x18, 0x2b], "#c0182b");

        /// One GPUI reader lease on one Ladybird frame. It is the surface's release
        /// value, so the renderer keeps a clone until the GPU has finished every frame
        /// that read the buffer; the last clone returns the lease to the pool.
        struct ReaderLease {
            pool: Arc<StdMutex<FrameLeasePool>>,
            token: ReaderLeaseToken,
            returned: Arc<AtomicUsize>,
        }

        impl Drop for ReaderLease {
            fn drop(&mut self) {
                if let Ok(mut pool) = self.pool.lock() {
                    let _ = pool.release_reader_lease(self.token);
                }
                self.returned.fetch_add(1, Ordering::SeqCst);
            }
        }

        struct LeasedFrame {
            buffer: CvPixelBufferHandle,
            /// The presented rect within the backing store, in device pixels.
            content: Bounds<DevicePixels>,
            release: Arc<dyn std::any::Any + Send + Sync>,
        }

        struct LeasedView {
            frame: Option<LeasedFrame>,
            glass: bool,
        }

        fn at(rect: (f32, f32, f32, f32)) -> gpui_kit::Div {
            div()
                .absolute()
                .left(px(rect.0))
                .top(px(rect.1))
                .w(px(rect.2))
                .h(px(rect.3))
        }

        fn glass(rect: (f32, f32, f32, f32), tint: Hsla) -> gpui_kit::Div {
            at(rect).child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        window.paint_backdrop(
                            bounds,
                            GlassMaterial::REFRACTIVE_GLASS.backdrop(12.0, tint),
                        );
                    },
                )
                .size_full(),
            )
        }

        impl Render for LeasedView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme();
                let mut root = div()
                    .size_full()
                    .bg(theme.background)
                    // GPUI content for the control glass to sample.
                    .child(at(AWAY).bg(theme.primary));
                if let Some(frame) = &self.frame {
                    root = root.child(
                        at(FRAME).child(
                            gpui_kit::surface(frame.buffer.clone())
                                .metadata(SurfaceMetadata {
                                    row_order: SurfaceRowOrder::TopDown,
                                    alpha: SurfaceAlpha::Premultiplied,
                                    content: Some(frame.content),
                                })
                                // The presented rect has the frame's aspect ratio.
                                .object_fit(ObjectFit::Fill)
                                .release(frame.release.clone())
                                .size_full(),
                        ),
                    );
                }
                if self.glass {
                    let tint = theme.background.alpha(0.3);
                    root = root.child(glass(OVER, tint)).child(glass(AWAY, tint));
                }
                root
            }
        }

        struct Rig {
            hub: LadybirdHubClient,
            view_id: u64,
            bridge: MetalIosurfaceBridge,
            returned: Arc<AtomicUsize>,
            seq: u64,
            /// Each published slot's presented size, in device pixels.
            presented: HashMap<usize, (u32, u32)>,
        }

        impl Rig {
            /// Loads a solid page and publishes, zero-copy, the first backing store
            /// the hub presents that shows it. Returns its slot.
            ///
            /// The hub can hand back a frame it presented before the page painted
            /// (when the paint lands ahead of the load-finish message), so each frame
            /// is checked through the bridge's own Metal composite, a path separate
            /// from the GPUI renderer under test, and a stale one is superseded.
            fn publish(&mut self, (rgb, color): ([u8; 3], &str)) -> Result<usize, String> {
                self.hub
                    .load_html(
                        self.view_id,
                        &format!(
                            "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:{color}\"></body></html>"
                        ),
                    )
                    .map_err(|e| format!("load {color}: {e}"))?;
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut wait_for_load_finish = true;
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    ensure!(
                        !remaining.is_zero(),
                        "Ladybird never presented a frame showing the {color} page"
                    );
                    let presented = self
                        .hub
                        .recv_next_presented_frame(self.view_id, wait_for_load_finish, remaining)
                        .map_err(|e| format!("Ladybird frame for {color}: {e}"))?;
                    wait_for_load_finish = false;
                    ensure!(
                        presented.backing.zero_copy_imported && presented.backing.iosurface_backed,
                        "the hub's frame was not a zero-copy IOSurface"
                    );
                    self.seq += 1;
                    let descriptor = FrameSurfaceDescriptor {
                        page_id: BrowserPageId::new(format!("ladybird-hub-view-{}", self.view_id)),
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
                            frame_seq: self.seq,
                        },
                        producer_state: ProducerState::Ready,
                        telemetry: FrameTransferTelemetry {
                            cpu_copies: 0,
                            gpu_copies: 0,
                            bytes_transferred: 0,
                            decode_us: 0,
                        },
                    };
                    let presented_size = (presented.width, presented.height);
                    let slot = self
                        .bridge
                        .publish_zero_copy_hub_frame(descriptor, presented)
                        .map_err(|e| format!("publish {color}: {e}"))?;
                    let check = self
                        .bridge
                        .composite_leased_frame_on_gpu(
                            PresentationId::new("gpu-at-03-page-check"),
                            GpuCompositeRequest {
                                target_width: 8,
                                target_height: 8,
                                corner_radius_px: 0.0,
                                background_rgba: [0.0, 0.0, 0.0, 1.0],
                            },
                        )
                        .map_err(|e| format!("check the {color} frame: {e}"))?;
                    // The check releases its lease in the GPU completion handler,
                    // which may run after the composite returns.
                    self.await_readers(slot, 0)?;
                    let i = ((4 * check.width + 4) * 4) as usize;
                    let bgra = &check.readback_bgra[i..i + 4];
                    if near_rgb([bgra[2], bgra[1], bgra[0]], rgb) {
                        self.presented.insert(slot, presented_size);
                        return Ok(slot);
                    }
                }
            }

            /// A reader lease on the latest frame, for one window.
            fn lease(&self, reader: &str) -> Result<(usize, LeasedFrame), String> {
                let (token, _, buffer) = self
                    .bridge
                    .acquire_cv_pixel_buffer_lease(PresentationId::new(reader))
                    .map_err(|e| format!("lease for {reader}: {e}"))?;
                let release = Arc::new(ReaderLease {
                    pool: self.bridge.lease_pool(),
                    token,
                    returned: self.returned.clone(),
                });
                let (width, height) = *self
                    .presented
                    .get(&token.slot_id)
                    .ok_or_else(|| format!("leased slot {} was never published", token.slot_id))?;
                let content = Bounds::new(
                    point(DevicePixels(0), DevicePixels(0)),
                    size(DevicePixels(width as i32), DevicePixels(height as i32)),
                );
                Ok((
                    token.slot_id,
                    LeasedFrame {
                        buffer,
                        content,
                        release,
                    },
                ))
            }

            fn readers(&self, slot: usize) -> usize {
                self.bridge
                    .lease_pool()
                    .lock()
                    .unwrap()
                    .slot_reader_count(slot)
            }

            fn releases(&self) -> (u64, u64) {
                let stats = self.hub.release_stats();
                (stats.releases_sent, stats.duplicate_releases_suppressed)
            }

            /// Waits for the renderers' completion handlers to drop their clones.
            fn await_readers(&self, slot: usize, expected: usize) -> Result<(), String> {
                let deadline = Instant::now() + Duration::from_secs(5);
                while self.readers(slot) != expected {
                    ensure!(
                        Instant::now() < deadline,
                        "slot {slot} kept {} readers, expected {expected}",
                        self.readers(slot)
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
        }

        fn near_rgb(pixel: [u8; 3], expected: [u8; 3]) -> bool {
            (0..3).all(|i| pixel[i].abs_diff(expected[i]) <= 24)
        }

        fn near(pixels: [Rgba<u8>; 2], expected: [u8; 3]) -> bool {
            pixels
                .iter()
                .all(|pixel| near_rgb([pixel[0], pixel[1], pixel[2]], expected))
        }

        fn probe(image: &RgbaImage, scale: f32) -> [Rgba<u8>; 2] {
            PROBES.map(|(x, y)| *image.get_pixel((x * scale) as u32, (y * scale) as u32))
        }

        fn open(
            driver: &mut Driver,
            fixture: &Fixture,
            frame: LeasedFrame,
            glass: bool,
        ) -> (AnyWindowHandle, Entity<LeasedView>) {
            let (handle, view) = driver.open(fixture, move |fixture, window, cx| {
                platinum_desktop::stories::gpu::apply_appearance(fixture, window, cx);
                cx.new(|_| LeasedView {
                    frame: Some(frame),
                    glass,
                })
                .into()
            });
            let view = view
                .downcast::<LeasedView>()
                .unwrap_or_else(|_| panic!("the window shows a leased view"));
            (handle, view)
        }

        fn show(driver: &mut Driver, view: &Entity<LeasedView>, frame: LeasedFrame) {
            driver.cx.update(|cx| {
                view.update(cx, |view, cx| {
                    view.frame = Some(frame);
                    cx.notify();
                })
            });
        }

        /// Draws twice, so no scene of the window still holds the previous frame.
        fn settle(driver: &mut Driver, handle: AnyWindowHandle) {
            driver.frame(handle);
            driver.frame(handle);
        }

        fn external_surface_refusals() -> Result<usize, String> {
            let diagnostics = gpui_apple::custom_pass::take_diagnostics();
            let mut refused = 0;
            for d in &diagnostics {
                match d.kind {
                    gpui_apple::custom_pass::RenderDiagnosticKind::BackdropOverExternalSurface => {
                        refused += 1;
                    }
                    ref other => return Err(format!("unexpected diagnostic {other:?}")),
                }
            }
            Ok(refused)
        }

        pub(super) fn at03_ladybird(driver: &mut Driver) -> Outcome {
            let hub_path = LadybirdHubClient::default_hub_path();
            if !hub_path.exists() {
                return Ok(json!({
                    "blocked": format!("blocked: no Ladybird hub at {}", hub_path.display())
                }));
            }
            let mut hub = LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10))
                .map_err(|e| format!("spawn the Ladybird hub: {e}"))?;
            let view_id = hub
                .create_view(VIEW.0, VIEW.1, 2.0, Duration::from_secs(10))
                .map_err(|e| format!("create a hub view: {e}"))?;
            let mut rig = Rig {
                hub,
                view_id,
                bridge: MetalIosurfaceBridge::new(3).map_err(|e| format!("Metal bridge: {e}"))?,
                returned: Arc::new(AtomicUsize::new(0)),
                seq: 0,
                presented: HashMap::new(),
            };
            let fixture = sdf_fixture(0).with_size(520.0, 320.0);
            let scale = fixture.scale;
            let _ = gpui_apple::custom_pass::take_diagnostics();

            // Frame 1, emerald, drawn in two windows with independent reader leases.
            let first = rig.publish(EMERALD)?;
            let (slot_a, frame_a) = rig.lease("gpu-at-03-a")?;
            let (slot_b, frame_b) = rig.lease("gpu-at-03-b")?;
            ensure!(
                slot_a == first && slot_b == first,
                "leases on slots {slot_a}/{slot_b}, published {first}"
            );
            let (a, view_a) = open(driver, &fixture, frame_a, true);
            let (b, view_b) = open(driver, &fixture, frame_b, false);
            let renderer_before = gpui_apple::custom_pass::stats();
            let shot_a1 = driver.shot(a);
            let renderer_a1 = gpui_apple::custom_pass::stats().since(&renderer_before);
            let refused_a1 = external_surface_refusals()?;
            let shot_b1 = driver.shot(b);
            let (pa1, pb1) = (probe(&shot_a1, scale), probe(&shot_b1, scale));
            ensure!(
                near(pa1, EMERALD.0) && near(pb1, EMERALD.0),
                "Ladybird's emerald frame is not what both windows show: {pa1:?} / {pb1:?}"
            );
            ensure!(
                renderer_a1.image_buffer_surfaces >= 1,
                "window A drew no CoreVideo surface: {renderer_a1:?}"
            );
            ensure!(
                refused_a1 >= 1 && renderer_a1.backdrop_fallbacks >= 1,
                "the glass over Ladybird's frame was not refused: {refused_a1} refusals, {renderer_a1:?}"
            );
            ensure!(
                renderer_a1.backdrop_captures >= 1,
                "the control glass over GPUI content did not sample: {renderer_a1:?}"
            );
            ensure!(
                rig.readers(first) == 2,
                "frame 1 readers {}",
                rig.readers(first)
            );

            // Frame 2, crimson, supersedes frame 1 while both windows still draw it.
            // Receiving it may release frames the hub presented in between, so the
            // release count is compared only across steps that receive nothing. A
            // backing store is released once at most, so had frame 1's gone back
            // early, its expected release below would never be counted.
            let second = rig.publish(CRIMSON)?;
            ensure!(second != first, "frame 2 reused frame 1's slot {first}");
            ensure!(
                rig.readers(first) == 2,
                "frame 1 readers {}",
                rig.readers(first)
            );
            let base = rig.releases();

            // Window A moves to frame 2; window B still shows frame 1.
            let (_, frame_a2) = rig.lease("gpu-at-03-a")?;
            show(driver, &view_a, frame_a2);
            let shot_a2 = driver.shot(a);
            settle(driver, a);
            rig.await_readers(first, 1)?;
            let shot_b2 = driver.shot(b);
            let (pa2, pb2) = (probe(&shot_a2, scale), probe(&shot_b2, scale));
            ensure!(
                near(pa2, CRIMSON.0),
                "window A shows a stale frame after moving to frame 2: {pa2:?}"
            );
            ensure!(
                near(pb2, EMERALD.0),
                "window B lost frame 1 while it still holds its lease: {pb2:?}"
            );
            rig.bridge.retire_slot_when_unleased(first);
            ensure!(
                rig.releases() == base,
                "frame 1's backing store was released while window B reads it"
            );

            // Window B moves too: the last reader of frame 1 is gone, and Ladybird
            // gets its backing store back exactly once.
            let (_, frame_b2) = rig.lease("gpu-at-03-b")?;
            show(driver, &view_b, frame_b2);
            let shot_b3 = driver.shot(b);
            settle(driver, b);
            rig.await_readers(first, 0)?;
            ensure!(
                near(probe(&shot_b3, scale), CRIMSON.0),
                "window B shows a stale frame after moving to frame 2"
            );
            rig.bridge.retire_slot_when_unleased(first);
            let after_first = rig.releases();
            ensure!(
                after_first == (base.0 + 1, base.1),
                "frame 1's backing store: {base:?} -> {after_first:?}, expected exactly one release"
            );
            rig.bridge.retire_slot_when_unleased(first);
            ensure!(
                rig.releases() == after_first,
                "a second retire released frame 1 again"
            );

            // Close A: its lease returns, B keeps drawing frame 2 on its own lease.
            // The window owns its view; this test's handle must not outlive it.
            drop(view_a);
            driver.close(a);
            rig.await_readers(second, 1)?;
            let shot_b4 = driver.shot(b);
            ensure!(
                near(probe(&shot_b4, scale), CRIMSON.0),
                "window B's frame changed when window A closed"
            );

            // Reopen: a new renderer and lease, correct first frame.
            let (_, frame_c) = rig.lease("gpu-at-03-c")?;
            let (c, view_c) = open(driver, &fixture, frame_c, true);
            let shot_c = driver.shot(c);
            let refused_c = external_surface_refusals()?;
            ensure!(
                near(probe(&shot_c, scale), CRIMSON.0),
                "the reopened window's first frame is not frame 2"
            );
            ensure!(
                refused_c >= 1,
                "the reopened window's glass sampled the frame"
            );

            drop(view_c);
            driver.close(c);
            drop(view_b);
            driver.close(b);
            rig.await_readers(second, 0)?;
            rig.bridge.retire_slot_when_unleased(second);
            let end = rig.releases();
            let returned = rig.returned.load(Ordering::SeqCst);
            rig.hub.close_view(rig.view_id);
            ensure!(
                end == (after_first.0 + 1, base.1),
                "frame 2's backing store: {after_first:?} -> {end:?}, expected exactly one release"
            );
            ensure!(
                returned == 5,
                "{returned} reader leases returned, expected 5"
            );
            Ok(json!({
                "ladybird_hub": hub_path.display().to_string(),
                "slots": {"frame_1": first, "frame_2": second},
                "probe_rgba": {
                    "frame_1_windows_a_b": [pa1.map(|p| p.0), pb1.map(|p| p.0)],
                    "a_on_frame_2_b_on_frame_1": [pa2.map(|p| p.0), pb2.map(|p| p.0)],
                },
                "window_a_frame_1": {
                    "image_buffer_surfaces": renderer_a1.image_buffer_surfaces,
                    "glass_refused_over_ladybird": refused_a1,
                    "backdrop_fallbacks": renderer_a1.backdrop_fallbacks,
                    "control_glass_captures": renderer_a1.backdrop_captures,
                },
                "backing_store_releases": end.0 - base.0,
                "duplicate_releases_suppressed": end.1 - base.1,
                "reader_leases_returned": returned,
                "release_rule": "each window's reader lease is its surface's release value; the renderer drops its clone when the GPU has finished the frame, and the backing store returns to Ladybird once its last reader is gone",
            }))
        }

        /// The page's painted rectangle in a capture: the bounding box of the pixels
        /// near `rgb`, in logical pixels, and the share of that box they fill.
        fn painted_rect(
            image: &RgbaImage,
            scale: f32,
            rgb: [u8; 3],
        ) -> Option<(Bounds<Pixels>, f32)> {
            let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
            let mut count = 0u64;
            for (x, y, pixel) in image.enumerate_pixels() {
                if near_rgb([pixel[0], pixel[1], pixel[2]], rgb) {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                    count += 1;
                }
            }
            if count == 0 {
                return None;
            }
            let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
            let fill = count as f32 / (w as f32 * h as f32);
            Some((
                Bounds::new(
                    point(px(x0 as f32 / scale), px(y0 as f32 / scale)),
                    size(px(w as f32 / scale), px(h as f32 / scale)),
                ),
                fill,
            ))
        }

        /// The presence pane's viewport is 176 logical pixels tall with a 1-pixel
        /// border, so a page fitted inside it is this tall.
        const PANE_INNER_HEIGHT: f32 = 174.0;

        /// Checks one painted page: solid, as tall as the pane, and with the
        /// presented frame's aspect ratio, so neither the resize slack nor a fit on
        /// the padded buffer's shape was drawn.
        fn check_fitted(
            image: &RgbaImage,
            scale: f32,
            (rgb, color): ([u8; 3], &str),
            presented: (u32, u32),
        ) -> Result<Value, String> {
            let (rect, fill) = painted_rect(image, scale, rgb)
                .ok_or_else(|| format!("the pane shows no {color} page"))?;
            let (w, h) = (f32::from(rect.size.width), f32::from(rect.size.height));
            let aspect = w / h;
            let expected = presented.0 as f32 / presented.1 as f32;
            ensure!(
                fill >= 0.98,
                "the {color} page is not one solid rectangle: {fill:.3} of {w}x{h} at {:?}",
                rect.origin
            );
            ensure!(
                (h - PANE_INNER_HEIGHT).abs() <= 2.0,
                "the {color} page is {h} logical pixels tall in a pane {PANE_INNER_HEIGHT} tall: part of the padded buffer was drawn"
            );
            ensure!(
                (aspect - expected).abs() <= expected * 0.03,
                "the {color} page is drawn {w}x{h} (aspect {aspect:.3}), the presented frame is {}x{} (aspect {expected:.3})",
                presented.0,
                presented.1
            );
            Ok(json!({
                "painted_logical": [f32::from(rect.origin.x), f32::from(rect.origin.y), w, h],
                "fill": fill,
                "presented_px": [presented.0, presented.1],
            }))
        }

        /// GPU-AT-03 at the product path: `PresenceBrowserView` mounted in a Metal
        /// window draws Ladybird's zero-copy frames through its own direct surface,
        /// which is the default. The page fills the pane at the presented frame's
        /// shape, the scene that draws a frame holds its lease guard as the surface's
        /// release value, and a superseded frame's backing store returns to Ladybird
        /// exactly once, when its last holder is gone.
        pub(super) fn at03_presence_view(driver: &mut Driver) -> Outcome {
            // The pane draws in the app's appearance, put on the kit theme, a global the
            // later cases share; it is restored before this case returns.
            let kit_theme = driver
                .cx
                .update(|cx| gpui_kit::component::Theme::global(cx).clone());
            let outcome = presence_view_frames(driver);
            driver.cx.update(|cx| cx.set_global(kit_theme));
            outcome
        }

        fn presence_view_frames(driver: &mut Driver) -> Outcome {
            use platinum_desktop::presence_browser::{
                BrowserPresentationMode, PresenceBrowserView,
            };
            use platinum_desktop::{DesktopController, DesktopLaunchConfig};
            use platinum_theorem::auth::MemoryCredentialStore;

            let hub_path = LadybirdHubClient::default_hub_path();
            if !hub_path.exists() {
                return Ok(json!({
                    "blocked": format!("blocked: no Ladybird hub at {}", hub_path.display())
                }));
            }
            let mut hub = LadybirdHubClient::spawn(Some(&hub_path), Duration::from_secs(10))
                .map_err(|e| format!("spawn the Ladybird hub: {e}"))?;
            let view_id = hub
                .create_view(VIEW.0, VIEW.1, 2.0, Duration::from_secs(10))
                .map_err(|e| format!("create a hub view: {e}"))?;
            let receive = |hub: &mut LadybirdHubClient, (_, color): ([u8; 3], &str)| {
                hub.load_html(
                    view_id,
                    &format!(
                        "<!doctype html><html><body style=\"margin:0;width:100vw;height:100vh;background:{color}\"></body></html>"
                    ),
                )
                .map_err(|e| format!("load {color}: {e}"))?;
                hub.recv_next_presented_frame(view_id, true, Duration::from_secs(15))
                    .map_err(|e| format!("Ladybird frame for {color}: {e}"))
            };

            let profile = tempfile::TempDir::new().map_err(|e| e.to_string())?;
            let launch = DesktopLaunchConfig {
                profile_dir: profile.path().to_path_buf(),
                legacy_profile_dir: None,
                workspace_roots: Vec::new(),
            };
            let controller = driver.cx.update(|cx| {
                cx.new(|_| {
                    DesktopController::load_with_credentials(
                        launch,
                        Arc::new(MemoryCredentialStore::new()),
                    )
                    .expect("load platinum controller")
                })
            });
            apply_active_appearance(driver, &controller);
            let fixture = Fixture::new(520.0, 900.0);
            let scale = fixture.scale;
            let (handle, view) = driver.open(&fixture, move |_, window, cx| {
                cx.new(|cx| PresenceBrowserView::new(controller.clone(), window, cx))
                    .into()
            });
            let view = view
                .downcast::<PresenceBrowserView>()
                .unwrap_or_else(|_| panic!("the window shows the presence view"));
            let default_mode = driver.cx.update(|cx| view.read(cx).presentation_mode);
            ensure!(
                default_mode == BrowserPresentationMode::DirectGpuiSurface,
                "a new presence view presents through {default_mode:?}, not the direct surface"
            );

            // Frame 1: emerald, drawn in the pane through the view's direct surface.
            let frame1 = receive(&mut hub, EMERALD)?;
            let presented1 = (frame1.width, frame1.height);
            let mounted1 = driver
                .cx
                .update(|cx| {
                    view.update(cx, |view, cx| {
                        view.set_open(true, cx);
                        view.present_zero_copy_hub_frame(frame1, cx)
                    })
                })
                .map_err(|e| format!("present frame 1: {e}"))?;
            ensure!(mounted1, "the view did not mount frame 1");
            let (backing1, guard1) = driver
                .cx
                .update(|cx| {
                    view.read(cx)
                        .direct_pane_surface()
                        .map(|leased| (leased.backing_size_px, Arc::downgrade(&leased.lease_guard)))
                })
                .ok_or("the view holds no direct pane lease for frame 1")?;
            let renderer_before = gpui_apple::custom_pass::stats();
            let shot1 = driver.shot(handle);
            let renderer1 = gpui_apple::custom_pass::stats().since(&renderer_before);
            ensure!(
                renderer1.image_buffer_surfaces >= 1,
                "the pane drew no CoreVideo surface: {renderer1:?}"
            );
            let fitted1 = check_fitted(&shot1, scale, EMERALD, presented1)?;
            // The view keeps two clones of frame 1's guard (its pane lease and the
            // detached window's snapshot). The surface's release value is a third,
            // held by the window's scene, as the renderer holds one until the GPU
            // finishes the frame that read the buffer (the vendored renderer's
            // `surface_release_waits_for_the_gpu_to_finish_the_frame`).
            let holders = guard1.strong_count();
            ensure!(
                holders >= 3,
                "frame 1's lease guard has {holders} holders after the window drew it: no scene holds it as the surface's release value"
            );

            // Frame 2 supersedes frame 1. Receiving it may release frames the hub
            // presented in between, so releases are counted only across steps that
            // receive nothing. In test mode the flush after the update redraws the
            // window, so once the view moves to frame 2 no scene draws frame 1.
            let frame2 = receive(&mut hub, CRIMSON)?;
            let presented2 = (frame2.width, frame2.height);
            let base = hub.release_stats();
            ensure!(
                guard1.strong_count() == holders,
                "frame 1's lease guard lost a holder while the window still drew it"
            );
            let mounted2 = driver
                .cx
                .update(|cx| {
                    view.update(cx, |view, cx| view.present_zero_copy_hub_frame(frame2, cx))
                })
                .map_err(|e| format!("present frame 2: {e}"))?;
            ensure!(mounted2, "the view did not mount frame 2");
            let shot2 = driver.shot(handle);
            settle(driver, handle);
            let deadline = Instant::now() + Duration::from_secs(5);
            while guard1.strong_count() > 0 {
                ensure!(
                    Instant::now() < deadline,
                    "frame 1's lease guard kept {} holders after the window stopped drawing it",
                    guard1.strong_count()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let after = hub.release_stats();
            ensure!(
                after.releases_sent == base.releases_sent + 1
                    && after.duplicate_releases_suppressed == base.duplicate_releases_suppressed,
                "frame 1's backing store: {base:?} -> {after:?}, expected exactly one release"
            );
            let fitted2 = check_fitted(&shot2, scale, CRIMSON, presented2)?;

            drop(view);
            driver.close(handle);
            hub.close_view(view_id);
            Ok(json!({
                "ladybird_hub": hub_path.display().to_string(),
                "default_mode": format!("{default_mode:?}"),
                "frame_1": fitted1,
                "frame_1_backing_px": [backing1.0, backing1.1],
                "frame_1_guard_holders_while_drawn": holders,
                "frame_2": fitted2,
                "pane_image_buffer_surfaces": renderer1.image_buffer_surfaces,
                "frame_1_releases": after.releases_sent - base.releases_sent,
                "release_rule": "the view's lease guard is the surface's release value, so the scene that draws a frame holds a clone (and the renderer one until the GPU finishes, per the vendored renderer's test); moving the view to the next frame drops only the view's clones, and the backing store returns to Ladybird once the last holder is gone",
            }))
        }
    }

    // ------------------------------------------------------------ GPU-AT-05

    fn grid_fixture(time: f64) -> Fixture {
        stories::registry()
            .get("gpu/glass-grid")
            .unwrap()
            .fixture
            .at_time(Some(time))
    }

    fn open_grid(
        driver: &mut Driver,
        fixture: &Fixture,
        slots: [Slot; 3],
        overlay: bool,
    ) -> RgbaImage {
        let (handle, _) = driver.open(fixture, move |fixture, window, cx| {
            GlassGrid::view(fixture, (slots, overlay), window, cx)
        });
        let frame = driver.shot(handle);
        driver.close(handle);
        frame
    }

    /// Positions (in device pixels) of the dark grid-line centers along row
    /// `y` between `x0` and `x1`.
    /// Centers of the dark grid lines crossing row `y` between `x0` and `x1`.
    fn line_centers(frame: &RgbaImage, y: u32, x0: u32, x1: u32) -> Vec<f32> {
        let lum: Vec<f32> = (x0..x1)
            .map(|x| luminance8(frame.get_pixel(x, y)))
            .collect();
        centers_of(&lum, x0)
    }

    /// Centers of the dark grid lines crossing column `x` between `y0` and `y1`.
    fn line_centers_column(frame: &RgbaImage, x: u32, y0: u32, y1: u32) -> Vec<f32> {
        let lum: Vec<f32> = (y0..y1)
            .map(|y| luminance8(frame.get_pixel(x, y)))
            .collect();
        centers_of(&lum, y0)
    }

    fn centers_of(lum: &[f32], origin: u32) -> Vec<f32> {
        let x0 = origin;
        let (lo, hi) = lum.iter().fold((f32::INFINITY, 0.0f32), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
        let threshold = (lo + hi) / 2.0;
        let mut centers = Vec::new();
        let mut run: Option<(usize, f32, f32)> = None; // start, weighted sum, weight
        for (i, &v) in lum.iter().enumerate() {
            if v < threshold {
                let w = threshold - v;
                let entry = run.get_or_insert((i, 0.0, 0.0));
                entry.1 += w * i as f32;
                entry.2 += w;
            } else if let Some((_, sum, weight)) = run.take() {
                centers.push(x0 as f32 + sum / weight);
            }
        }
        if let Some((_, sum, weight)) = run {
            centers.push(x0 as f32 + sum / weight);
        }
        centers
    }

    fn at05_glass_grid(driver: &mut Driver) -> Outcome {
        let fixture = grid_fixture(1.0);
        let scale = fixture.scale;
        let specimen = specimen_bounds(&fixture);
        let panel = offset(GlassGrid::slot_bounds(0), specimen);
        // Blur off so displacement is measurable line by line.
        let sharp = GlassMaterial::RefractiveGlass {
            blur: 0.0,
            refraction: 18.0,
            bezel: 22.0,
            edge_light: 0.0,
        };
        let glass_frame = open_grid(
            driver,
            &fixture,
            [Slot::Material(sharp), Slot::Empty, Slot::Empty],
            false,
        );
        let control_frame = open_grid(
            driver,
            &fixture,
            [Slot::TintOnly(sharp), Slot::Empty, Slot::Empty],
            false,
        );
        let captures = gpui_apple::custom_pass::stats();

        // 1. Outside the material the two frames are identical.
        let (px0, py0) = (
            (f32::from(panel.origin.x) * scale) as u32,
            (f32::from(panel.origin.y) * scale) as u32,
        );
        let (px1, py1) = (
            px0 + (f32::from(panel.size.width) * scale) as u32,
            py0 + (f32::from(panel.size.height) * scale) as u32,
        );
        let spec = crop(&glass_frame, specimen, scale);
        let spec_control = crop(&control_frame, specimen, scale);
        let (sx, sy) = (
            (f32::from(specimen.origin.x) * scale) as u32,
            (f32::from(specimen.origin.y) * scale) as u32,
        );
        let mut outside_diff = 0;
        for (x, y, p) in spec.enumerate_pixels() {
            let (gx, gy) = (x + sx, y + sy);
            let inside = gx >= px0 && gx < px1 && gy >= py0 && gy < py1;
            if !inside && p.0[..3] != spec_control.get_pixel(x, y).0[..3] {
                outside_diff += 1;
            }
        }
        ensure!(
            outside_diff == 0,
            "{outside_diff} pixels outside the material differ from the control"
        );

        // 2. Grid intersections in both axes: vertical lines along a row below
        //    the panel text, horizontal lines down a column below it. Lines
        //    inside the bezel move, lines in the center stay. A glass line
        //    farther than half a grid period from its control line is
        //    unmatched (it left the scan or merged with the border), never a
        //    displacement.
        let bezel = 22.0 * scale;
        let half_period = GRID_SPACING * scale / 2.0;
        // Entries are (depth from the nearest edge, control position, displacement).
        type Pairs = Vec<(f32, f32, Option<f32>)>;
        let pair = |control: &[f32],
                    glass: &[f32],
                    lo: u32,
                    hi: u32,
                    rim: &mut Pairs,
                    center: &mut Pairs| {
            for &c in control {
                let d = glass
                    .iter()
                    .map(|g| g - c)
                    .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                    .filter(|d| d.abs() < half_period);
                let from_edge = (c - lo as f32).min(hi as f32 - c);
                if from_edge < bezel {
                    rim.push((from_edge, c, d));
                } else if from_edge > bezel + 8.0 {
                    center.push((from_edge, c, d));
                }
            }
        };
        // The grid moves 30 pt/s in both axes: eight phases 0.1 s apart put
        // lines at every depth of the bezel across one grid period.
        let (mut rim, mut center, mut rim_y, mut center_y) =
            (Pairs::new(), Pairs::new(), Pairs::new(), Pairs::new());
        let row = py0 + (140.0 * scale) as u32;
        let column = px0 + (120.0 * scale) as u32;
        let below_text = py0 + (100.0 * scale) as u32;
        for phase in 0..8 {
            let phased = grid_fixture(1.0 + phase as f64 * 0.1);
            let (glass, control) = if phase == 0 {
                (glass_frame.clone(), control_frame.clone())
            } else {
                (
                    open_grid(
                        driver,
                        &phased,
                        [Slot::Material(sharp), Slot::Empty, Slot::Empty],
                        false,
                    ),
                    open_grid(
                        driver,
                        &phased,
                        [Slot::TintOnly(sharp), Slot::Empty, Slot::Empty],
                        false,
                    ),
                )
            };
            // Start inside the panel's 1-point border.
            pair(
                &line_centers(&control, row, px0 + 4, px1 - 4),
                &line_centers(&glass, row, px0 + 4, px1 - 4),
                px0,
                px1,
                &mut rim,
                &mut center,
            );
            pair(
                &line_centers_column(&control, column, below_text, py1 - 4),
                &line_centers_column(&glass, column, below_text, py1 - 4),
                py0,
                py1,
                &mut rim_y,
                &mut center_y,
            );
        }
        let matched_max = |pairs: &[(f32, f32, Option<f32>)]| {
            pairs
                .iter()
                .filter_map(|(_, _, d)| d.map(f32::abs))
                .fold(0.0f32, f32::max)
        };
        for (axis, rim, center) in [("x", &rim, &center), ("y", &rim_y, &center_y)] {
            ensure!(
                !center.is_empty() && !rim.is_empty(),
                "{axis}: lines found: rim {rim:?} center {center:?}"
            );
            ensure!(
                matched_max(rim) >= 1.0,
                "{axis}: no matched refraction at the rim: {rim:?}"
            );
            ensure!(
                center
                    .iter()
                    .all(|(_, _, d)| d.is_some_and(|d| d.abs() <= 0.75)),
                "{axis}: center lines displaced or lost: {center:?}"
            );
        }
        let (rim_max, center_max) = (
            matched_max(&rim).max(matched_max(&rim_y)),
            matched_max(&center).max(matched_max(&center_y)),
        );

        // 3. The material samples the current prefix: the grid moving moves
        //    what shows through.
        let later = open_grid(
            driver,
            &grid_fixture(1.4),
            [Slot::Material(sharp), Slot::Empty, Slot::Empty],
            false,
        );
        let inner = Bounds::new(
            panel.origin + gpui_kit::point(px(30.0), px(100.0)),
            size(panel.size.width - px(60.0), px(60.0)),
        );
        let moved = differing_pixels(
            &crop(&glass_frame, inner, scale),
            &crop(&later, inner, scale),
        );
        ensure!(
            moved > 100,
            "the glass interior did not follow the moving grid ({moved})"
        );

        // 4. No self-feedback: the same frame twice is identical.
        let repeat = open_grid(
            driver,
            &fixture,
            [Slot::Material(sharp), Slot::Empty, Slot::Empty],
            false,
        );
        ensure!(
            differing_pixels(&glass_frame, &repeat) == 0,
            "the glass fed back on itself"
        );

        // 5. The overlay painted after the glass is never sampled: with the
        //    overlay, everything outside the overlay is unchanged.
        let story_slots = GlassGrid::STORY.0;
        let without = open_grid(driver, &fixture, story_slots, false);
        let with = open_grid(driver, &fixture, story_slots, true);
        let overlay = offset(GlassGrid::overlay_bounds(), specimen);
        let (ox0, oy0) = (
            (f32::from(overlay.origin.x) * scale) as u32,
            (f32::from(overlay.origin.y) * scale) as u32,
        );
        let (ox1, oy1) = (
            ox0 + (f32::from(overlay.size.width) * scale) as u32,
            oy0 + (f32::from(overlay.size.height) * scale) as u32,
        );
        let mut overlay_leak = 0;
        for (x, y, p) in with.enumerate_pixels() {
            let in_overlay = x + 1 >= ox0 && x <= ox1 && y + 1 >= oy0 && y <= oy1;
            if !in_overlay && p.0[..3] != without.get_pixel(x, y).0[..3] {
                overlay_leak += 1;
            }
        }
        ensure!(
            overlay_leak == 0,
            "{overlay_leak} pixels outside the overlay changed when it was added"
        );

        // 6. Text on glass is as sharp as text on an opaque fallback: compare
        //    the strongest horizontal edges in the title.
        accessibility::set_override(Some(accessibility::DisplaySettings {
            reduce_transparency: true,
            ..Default::default()
        }));
        let opaque = open_grid(driver, &fixture, story_slots, false);
        accessibility::set_override(None);
        let title = Bounds::new(
            panel.origin + gpui_kit::point(px(16.0), px(16.0)),
            size(px(120.0), px(20.0)),
        );
        let edge = |frame: &RgbaImage| {
            let t = crop(frame, title, scale);
            let mut edges: Vec<f32> = Vec::new();
            for y in 0..t.height() {
                for x in 1..t.width() {
                    edges.push(
                        (luminance8(t.get_pixel(x, y)) - luminance8(t.get_pixel(x - 1, y))).abs(),
                    );
                }
            }
            edges.sort_by(|a, b| b.total_cmp(a));
            edges[..edges.len().min(40)].iter().sum::<f32>() / 40.0
        };
        let (glass_edge, opaque_edge) = (edge(&without), edge(&opaque));
        ensure!(
            glass_edge >= 0.8 * opaque_edge,
            "title edges on glass {glass_edge} vs opaque {opaque_edge}"
        );

        let heat = diff(&spec_control, &spec, 0).heatmap;
        let record = save_collage("gpu/glass-grid", &collage(&spec_control, &spec, &heat));
        let story_spec = crop(&with, specimen, scale);
        let story_record = save_collage(
            "gpu/glass-grid-story",
            &collage(
                &crop(&without, specimen, scale),
                &story_spec,
                &diff(&crop(&without, specimen, scale), &story_spec, 0).heatmap,
            ),
        );
        Ok(json!({
            "outside_material_differing_pixels": outside_diff,
            "rim_displacement_device_px": {"x": rim, "y": rim_y},
            "center_displacement_device_px": {"x": center, "y": center_y},
            "displacement_entries": "(depth from nearest panel edge, control line position, glass minus control), device px, over 8 grid phases",
            "unmatched_means": "no glass line within half a grid period of the control line",
            "rim_max": rim_max,
            "center_max": center_max,
            "interior_pixels_changed_by_grid_motion": moved,
            "overlay_leak_pixels": overlay_leak,
            "title_edge_strength": {"glass": glass_edge, "opaque": opaque_edge},
            "renderer_counters_after_captures": format!("{captures:?}"),
            "collage": record,
            "story_collage": story_record,
            "limitation": "imported frames (LB-01 surfaces, such as Ladybird's BGRA frames) and native views are excluded from sampling, sample margin included, by the renderer's BackdropOverExternalSurface and BackdropOverNativeView rules; neither is exercised here: the imported-frame rule is tested in gpui-pre-apple's metal_renderer tests at the real IOSurface path, and no native view runs headless",
        }))
    }

    // ------------------------------------------------------------ GPU-AT-06

    /// Worst-case contrast measured from the composed frame: the panel's text
    /// pixels against the panel's own composed background.
    fn measured_contrast(
        frame: &RgbaImage,
        panel: Bounds<Pixels>,
        scale: f32,
    ) -> (f32, [u8; 3], [u8; 3]) {
        // Background: the median of a text-free strip at the panel's bottom.
        let strip = Bounds::new(
            panel.origin + gpui_kit::point(px(28.0), panel.size.height - px(36.0)),
            size(panel.size.width - px(56.0), px(10.0)),
        );
        let strip = crop(frame, strip, scale);
        let mut lums: Vec<(f32, [u8; 3])> = strip
            .pixels()
            .map(|p| (luminance8(p), [p[0], p[1], p[2]]))
            .collect();
        lums.sort_by(|a, b| a.0.total_cmp(&b.0));
        // The worst background is its extreme toward the text; take both ends.
        let (bg_low, bg_high) = (
            lums[lums.len() / 50].1,
            lums[lums.len() - 1 - lums.len() / 50].1,
        );
        // Text: the title's pixel farthest from the background.
        let title = crop(
            frame,
            Bounds::new(
                panel.origin + gpui_kit::point(px(16.0), px(16.0)),
                size(px(140.0), px(20.0)),
            ),
            scale,
        );
        let bg_mid = lums[lums.len() / 2].1.map(|v| v as f32 / 255.0);
        let text = title
            .pixels()
            .max_by(|a, b| {
                contrast::contrast_ratio(rgb_f(a), bg_mid)
                    .total_cmp(&contrast::contrast_ratio(rgb_f(b), bg_mid))
            })
            .map(|p| [p[0], p[1], p[2]])
            .unwrap();
        let ratio = |bg: [u8; 3]| {
            contrast::contrast_ratio(text.map(|v| v as f32 / 255.0), bg.map(|v| v as f32 / 255.0))
        };
        let worst = ratio(bg_low).min(ratio(bg_high));
        (
            worst,
            text,
            if ratio(bg_low) < ratio(bg_high) {
                bg_low
            } else {
                bg_high
            },
        )
    }

    fn at06_fallbacks(driver: &mut Driver) -> Outcome {
        let story = stories::registry()
            .get("gpu/glass-fallback-reduced-transparency")
            .unwrap()
            .clone();
        let panel =
            |fixture: &Fixture| offset(FallbackStory::panel_bounds(), specimen_bounds(fixture));
        let mut contrasts = Vec::new();

        // Resolution of every named fallback.
        let env = GlassEnvironment {
            settings: Default::default(),
            user_override: GlassOverride::Auto,
            renderer: RendererState::Backdrop,
            scale: 2.0,
        };
        let size_ok = size(px(300.0), px(200.0));
        let cases = [
            (
                "reduced-transparency",
                GlassEnvironment {
                    settings: accessibility::DisplaySettings {
                        reduce_transparency: true,
                        ..Default::default()
                    },
                    ..env
                },
                size_ok,
                Fallback::Opaque,
                FallbackReason::ReducedTransparency,
            ),
            (
                "unsupported-renderer",
                GlassEnvironment {
                    renderer: RendererState::Unsupported,
                    ..env
                },
                size_ok,
                Fallback::FrostedTint,
                FallbackReason::UnsupportedRenderer,
            ),
            (
                "device-error",
                GlassEnvironment {
                    renderer: RendererState::DeviceError,
                    ..env
                },
                size_ok,
                Fallback::FrostedTint,
                FallbackReason::DeviceError,
            ),
            (
                "resource-limit",
                env,
                size(px(1100.0), px(200.0)),
                Fallback::FrostedTint,
                FallbackReason::ResourceLimit,
            ),
            (
                "user-override",
                GlassEnvironment {
                    user_override: GlassOverride::Opaque,
                    ..env
                },
                size_ok,
                Fallback::Opaque,
                FallbackReason::UserOverride,
            ),
        ];
        let mut diagnostics = Vec::new();
        for (name, environment, panel_size, fallback, reason) in cases {
            let resolved =
                glass::resolve(GlassMaterial::REFRACTIVE_GLASS, &environment, panel_size);
            ensure!(
                resolved == Resolved::Fallback { fallback, reason },
                "{name}: resolved {resolved:?}"
            );
            diagnostics.push(json!({"case": name, "status": resolved.status(), "diagnostic": resolved.diagnostic(&environment)}));
        }

        // A real renderer diagnostic latches the device-error fallback.
        glass::note_diagnostics(&[gpui_apple::custom_pass::RenderDiagnostic {
            renderer_id: 0,
            frame_index: 0,
            kind: gpui_apple::custom_pass::RenderDiagnosticKind::BackdropResourceError,
        }]);
        ensure!(
            glass::renderer_state() == RendererState::DeviceError,
            "diagnostic did not latch"
        );
        glass::clear_device_error();

        // The story itself: reduced transparency, real input and focus.
        for appearance in [stories::Appearance::Light, stories::Appearance::Dark] {
            for backdrop in [Backdrop::Black, Backdrop::White, Backdrop::Checker] {
                let fixture = story.fixture.with_appearance(appearance);
                let (handle, view) = driver.open(&fixture, move |fixture, window, cx| {
                    FallbackStory::view(fixture, backdrop, window, cx)
                });
                let frame = driver.shot(handle);
                let (ratio, text, background) =
                    measured_contrast(&frame, panel(&fixture), fixture.scale);
                contrasts.push(json!({"panel": "opaque fallback", "appearance": format!("{appearance:?}"), "backdrop": format!("{backdrop:?}"), "ratio": ratio, "text": text, "background": background}));
                ensure!(
                    ratio >= contrast::TEXT_CONTRAST,
                    "opaque fallback {appearance:?}/{backdrop:?}: {ratio}"
                );
                if backdrop == Backdrop::Checker && appearance == stories::Appearance::Light {
                    // Status in words, the control focusable by keyboard and working.
                    let status = driver.with_window(handle, |window, _| {
                        gpui_kit::base::test_support::texts(window)
                            .iter()
                            .map(|t| t.text().to_string())
                            .find(|t| t.starts_with("Fallback:"))
                    });
                    ensure!(
                        status.as_deref()
                            == Some("Fallback: opaque, because reduce transparency is on"),
                        "status text {status:?}"
                    );
                    let story_view = view
                        .downcast::<FallbackStory>()
                        .map_err(|_| "not a FallbackStory")?;
                    let focus = driver
                        .cx
                        .update(|cx| story_view.read(cx).acknowledge_focus().clone());
                    let (focused, button) = driver.with_window(handle, |window, cx| {
                        window.press("tab", cx);
                        (
                            focus.is_focused(window),
                            window.find("gpu-fallback-acknowledge"),
                        )
                    });
                    ensure!(focused, "Tab did not reach the button: {button:?}");
                    ensure!(
                        button.label() == Some("Acknowledge the consent notice"),
                        "button label {:?}",
                        button.label()
                    );
                    driver.with_window(handle, |window, cx| window.press("enter", cx));
                    let acknowledged = driver.cx.update(|cx| story_view.read(cx).acknowledged());
                    ensure!(acknowledged, "Enter on the focused button did nothing");
                    let unforced = {
                        let (h, _) = driver.open(&fixture, move |fixture, window, cx| {
                            FallbackStory::view_unforced(fixture, backdrop, window, cx)
                        });
                        let f = driver.shot(h);
                        driver.close(h);
                        f
                    };
                    let a = crop(&unforced, specimen_bounds(&fixture), 2.0);
                    let b = crop(&frame, specimen_bounds(&fixture), 2.0);
                    save_collage(
                        "gpu/glass-fallback-reduced-transparency",
                        &collage(&a, &b, &diff(&a, &b, 0).heatmap),
                    );
                }
                driver.close(handle);
            }
        }

        // Glass and the frosted fallbacks over the same worst-case backdrops.
        for (label, renderer) in [
            ("refractive material", None),
            (
                "frosted tint (unsupported renderer)",
                Some(RendererState::Unsupported),
            ),
            (
                "frosted tint (device error)",
                Some(RendererState::DeviceError),
            ),
        ] {
            glass::simulate_renderer(renderer);
            for appearance in [stories::Appearance::Light, stories::Appearance::Dark] {
                for backdrop in [Backdrop::Black, Backdrop::White, Backdrop::Checker] {
                    let fixture = story.fixture.with_appearance(appearance);
                    let (handle, _) = driver.open(&fixture, move |fixture, window, cx| {
                        FallbackStory::view_unforced(fixture, backdrop, window, cx)
                    });
                    let frame = driver.shot(handle);
                    let status = driver.with_window(handle, |window, _| {
                        gpui_kit::base::test_support::texts(window)
                            .iter()
                            .map(|t| t.text().to_string())
                            .find(|t| t.starts_with("Fallback:") || t.starts_with("Material:"))
                    });
                    driver.close(handle);
                    let (ratio, text, background) =
                        measured_contrast(&frame, panel(&fixture), fixture.scale);
                    contrasts.push(json!({"panel": label, "status": status, "appearance": format!("{appearance:?}"), "backdrop": format!("{backdrop:?}"), "ratio": ratio, "text": text, "background": background}));
                    ensure!(
                        ratio >= contrast::TEXT_CONTRAST,
                        "{label} {appearance:?}/{backdrop:?}: {ratio} ({status:?}), text {text:?} on {background:?}"
                    );
                }
            }
            glass::simulate_renderer(None);
        }
        Ok(
            json!({"resolutions": diagnostics, "measured_contrast": contrasts, "target": contrast::TEXT_CONTRAST,
            "limitation": "the AccessKit tree is not built in headless test windows (no assistive client activates it); semantics were read through gpui-kit's element and text snapshots"}),
        )
    }

    // ------------------------------------------------------------ GPU-AT-07

    fn at07_governance(driver: &mut Driver) -> Outcome {
        let mut record = serde_json::Map::new();
        // Recipes: depth, size, code import, unauthorized sample.
        let deep = (0..BUDGET.max_recipe_depth + 1).fold(
            r#"{"kind":"circle","x":0,"y":0,"r":1}"#.to_string(),
            |inner, _| {
                format!(
                    r#"{{"kind":"union","a":{inner},"b":{{"kind":"circle","x":0,"y":0,"r":1}}}}"#
                )
            },
        );
        let deep = format!(
            r#"{{"version":1,"layers":[{{"paint":"fill","shape":{deep},"color":[1,1,1,1]}}]}}"#
        );
        let huge = format!(
            r#"{{"version":1,"layers":[],"pad":"{}"}}"#,
            "x".repeat(BUDGET.max_recipe_bytes + 1)
        );
        let cases = [
            ("depth", deep.as_str()),
            ("bytes", huge.as_str()),
            (
                "code-import",
                r##"{"version":1,"layers":[],"shader":"#include <metal_stdlib>"}"##,
            ),
            (
                "unauthorized-sample",
                r#"{"version":1,"layers":[{"paint":"pattern","source":"window","cell":4,"shape":{"kind":"circle","x":1,"y":1,"r":1},"color":[1,1,1,1]}]}"#,
            ),
            (
                "binary",
                r#"{"version":1,"layers":[],"library":"default.metallib"}"#,
            ),
        ];
        let material = SdfMaterial::new(sdf::compile_json(SDF_PARAMETER_SETS[0].1).unwrap());
        let before = material.stats();
        for (name, document) in cases {
            let started = Instant::now();
            let rejection = material
                .edit_json(document)
                .err()
                .ok_or(format!("{name} accepted"))?;
            let elapsed = started.elapsed();
            let ok = match name {
                "depth" => matches!(rejection, Rejection::RecipeDepth { .. }),
                "bytes" => matches!(rejection, Rejection::RecipeBytes { .. }),
                "code-import" | "binary" => matches!(rejection, Rejection::CodeImport { .. }),
                _ => matches!(rejection, Rejection::UnauthorizedSample { .. }),
            };
            ensure!(ok, "{name}: {rejection}");
            record.insert(
                name.into(),
                json!({"rejection": rejection.to_string(), "micros": elapsed.as_micros() as u64}),
            );
        }
        let after = material.stats();
        // Each refusal is counted; no work counter may move.
        ensure!(
            after.rejections == before.rejections + cases.len() as u64,
            "rejections not counted: {before:?} -> {after:?}"
        );
        ensure!(
            PassStats {
                rejections: before.rejections,
                ..after
            } == before,
            "rejections touched GPU state: {before:?} -> {after:?}"
        );

        // Particles: an excessive count is refused before any allocation.
        let refused = ParticleField::new(ParticleConfig {
            count: BUDGET.max_particles + 1,
            ..Default::default()
        });
        ensure!(
            matches!(refused, Err(Rejection::ParticleCount { .. })),
            "oversized field accepted"
        );

        // Stale compilation results never replace a newer candidate.
        let older = material.begin_edit();
        let newer = material.begin_edit();
        let compiled = |set: usize| sdf::compile_json(SDF_PARAMETER_SETS[set].1).unwrap();
        material
            .install(newer, compiled(1))
            .map_err(|e| format!("newest refused: {e:?}"))?;
        let stale = material.install(older, compiled(2));
        ensure!(stale.is_err(), "a stale result installed");
        ensure!(
            material.installed().map(|(t, _)| t) == Some(newer),
            "installed generation changed"
        );

        // Oversized surfaces are refused by the renderer before encode.
        let fixture = sdf_fixture(0).with_size(2400.0, 300.0);
        let renderer_before = gpui_apple::custom_pass::stats();
        let oversized = SdfMaterial::new(compiled(0));
        let big = oversized.clone();
        let (handle, _) = driver.open(&fixture, move |fixture, window, cx| {
            platinum_desktop::stories::gpu::apply_appearance(fixture, window, cx);
            cx.new(|_| WideView { material: big }).into()
        });
        let _ = driver.shot(handle);
        driver.close(handle);
        let renderer_after = gpui_apple::custom_pass::stats().since(&renderer_before);
        let diagnostics = gpui_apple::custom_pass::take_diagnostics();
        ensure!(
            oversized.stats().encode_calls == 0,
            "an oversized surface reached encode"
        );
        ensure!(renderer_after.custom_rejected >= 1, "no rejection counted");
        ensure!(
            diagnostics.iter().any(|d| matches!(
                d.kind,
                gpui_apple::custom_pass::RenderDiagnosticKind::OversizedSurface { .. }
            )),
            "no oversize diagnostic: {diagnostics:?}"
        );

        // Simulation work per frame is bounded: a 100 s jump runs at most
        // the step budget and counts the skip.
        let field = ParticleField::new(ParticleConfig::default()).unwrap();
        let story = stories::registry().get("gpu/particles").unwrap().clone();
        let f1 = field.clone();
        let (handle, _) = driver.open(&story.fixture, move |fixture, window, cx| {
            platinum_desktop::stories::gpu::apply_appearance(fixture, window, cx);
            cx.new(|_| FieldView {
                field: f1,
                clock: ParticleClock::Fixed(1.0),
            })
            .into()
        });
        let _ = driver.shot(handle);
        let first = field.stats();
        // Jump: show the same field at t = 101 s in a new window.
        driver.close(handle);
        let f3 = field.clone();
        let (handle, _) = driver.open(&story.fixture, move |fixture, window, cx| {
            platinum_desktop::stories::gpu::apply_appearance(fixture, window, cx);
            cx.new(|_| FieldView {
                field: f3,
                clock: ParticleClock::Fixed(101.0),
            })
            .into()
        });
        let _ = driver.shot(handle);
        let jumped = field.stats();
        // Unchanged time: nothing is encoded (no idle work).
        let _ = driver.shot(handle);
        let _ = driver.shot(handle);
        let idle = field.stats();
        driver.close(handle);
        ensure!(
            jumped.rejections == first.rejections + 1,
            "step budget not enforced: {first:?} -> {jumped:?}"
        );
        ensure!(
            idle.encodes == jumped.encodes,
            "idle frames encoded: {jumped:?} -> {idle:?}"
        );

        // Suspension and inactivity pause the live clock.
        let live = ParticleField::new(ParticleConfig::default()).unwrap();
        ensure!(
            live.update_activity(true, false),
            "an active window should run"
        );
        std::thread::sleep(Duration::from_millis(30));
        let t0 = live.live_time();
        ensure!(
            !live.update_activity(false, false),
            "an inactive window kept running"
        );
        std::thread::sleep(Duration::from_millis(30));
        let t1 = live.live_time();
        live.set_suspended(true);
        ensure!(
            !live.update_activity(true, false),
            "a suspended field kept running"
        );
        ensure!(
            !live.update_activity(true, true),
            "reduced motion kept running"
        );
        std::thread::sleep(Duration::from_millis(30));
        let t2 = live.live_time();
        ensure!(
            t0 > 0.0 && (t1 - t0).abs() < 0.005 && (t2 - t1).abs() < 0.005,
            "paused clock moved: {t0} {t1} {t2}"
        );

        record.insert("stats_unchanged_by_rejections".into(), json!(after));
        record.insert("oversized_surface".into(), json!({"renderer": format!("{renderer_after:?}"), "diagnostics": format!("{diagnostics:?}")}));
        record.insert(
            "step_budget".into(),
            json!({"first": first, "after_jump": jumped, "idle": idle}),
        );
        record.insert("paused_clock".into(), json!([t0, t1, t2]));
        Ok(Value::Object(record))
    }

    struct WideView {
        material: SdfMaterial,
    }

    impl Render for WideView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(gpu::sdf_specimen(self.material.clone()))
        }
    }

    struct FieldView {
        field: ParticleField,
        clock: ParticleClock,
    }

    impl Render for FieldView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(gpu::particle_specimen(self.field.clone(), self.clock))
        }
    }

    // ------------------------------------------------------------ GPU-AT-08

    /// Frames measured right after a state appears, frames discarded to
    /// settle, then frames measured steady.
    const AT08_MOUNT: usize = 10;
    const AT08_SETTLE: usize = 10;
    const AT08_STEADY: usize = 120;
    /// Workload time per offscreen frame: one refresh of this machine's
    /// 120 Hz display, so each frame does one display frame's work.
    const AT08_FRAME_SECONDS: f64 = 1.0 / 120.0;

    /// Draws `frames` frames the way the platform frame callback does
    /// (layout and paint, then present to the renderer), with no readback.
    fn at08_sample(
        driver: &mut Driver,
        handle: AnyWindowHandle,
        workload: &gpui_kit::Entity<ProfileWorkload>,
        frames: usize,
    ) -> Result<FrameSample, String> {
        use gpui_apple::custom_pass;
        custom_pass::take_frame_timings();
        custom_pass::take_present_events();
        driver.cx.update(|cx| workload.read(cx).take_ui_samples());
        let before = custom_pass::stats();
        let started = Instant::now();
        let mut frame_cpu_ms = Vec::with_capacity(frames);
        for _ in 0..frames {
            let frame = Instant::now();
            driver.with_window(handle, |window, cx| {
                window.render_frame(cx);
                window.present_if_needed();
            });
            frame_cpu_ms.push(frame.elapsed().as_secs_f64() * 1e3);
        }
        let seconds = started.elapsed().as_secs_f64();
        // Timings arrive from Metal's completion handlers once the GPU is done.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut timings = Vec::new();
        loop {
            timings.extend(custom_pass::take_frame_timings());
            if timings.len() >= frames || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        ensure!(
            timings.len() == frames,
            "{} frame timings for {frames} presented frames",
            timings.len()
        );
        let (ui, specimens) = driver.cx.update(|cx| {
            let workload = workload.read(cx);
            (workload.take_ui_samples(), workload.specimen_stats())
        });
        Ok(FrameSample {
            timings,
            presents: custom_pass::take_present_events(),
            renderer: custom_pass::stats().since(&before),
            ui,
            frame_cpu_ms,
            specimens,
            resident_backdrop_bytes: custom_pass::resident_backdrop_bytes(),
            seconds,
        })
    }

    fn at08_offscreen_frame_cost(driver: &mut Driver) -> Outcome {
        use gpui_apple::custom_pass;
        let fixture = Fixture::new(profile::WINDOW.0, profile::WINDOW.1);
        let clock = WorkloadClock::Stepped {
            frame_seconds: AT08_FRAME_SECONDS,
        };
        let (handle, view) = driver.open(&fixture, move |_, _, cx| {
            cx.new(|_| ProfileWorkload::new(clock)).into()
        });
        let workload = view
            .downcast::<ProfileWorkload>()
            .map_err(|_| "not a ProfileWorkload")?;
        let compiles_before = gpu::library_compiles();
        custom_pass::set_frame_timing_capture(true);
        let mut states = Vec::new();
        let mut checks = Vec::new();
        let result = (|| -> Result<(), String> {
            for state in ProfileState::ALL {
                driver.cx.update(|cx| {
                    workload.update(cx, |workload, cx| {
                        workload.set_state(state);
                        cx.notify();
                    })
                });
                let mount = at08_sample(driver, handle, &workload, AT08_MOUNT)?;
                at08_sample(driver, handle, &workload, AT08_SETTLE)?;
                let steady = at08_sample(driver, handle, &workload, AT08_STEADY)?;
                let name = state.name();
                for (phase, sample, frames) in [
                    ("mount", &mount, AT08_MOUNT),
                    ("steady", &steady, AT08_STEADY),
                ] {
                    let r = &sample.renderer;
                    ensure!(
                        r.frames == frames as u64,
                        "{name} {phase}: renderer drew {} of {frames} frames",
                        r.frames
                    );
                    ensure!(
                        r.readbacks == 0,
                        "{name} {phase}: {} CPU readbacks",
                        r.readbacks
                    );
                    if !state.uses_custom_work() {
                        // GPU-008: no custom-pass encoding when unused.
                        let encoded = (
                            r.frames_with_custom,
                            r.custom_passes_encoded,
                            r.custom_command_buffers,
                            r.custom_surfaces_composited,
                            r.backdrop_captures,
                        );
                        ensure!(
                            encoded == (0, 0, 0, 0, 0),
                            "{name} {phase}: custom work (frames, passes, buffers, composited, backdrops) {encoded:?}"
                        );
                        let per_frame = sample.timings.iter().any(|t| {
                            t.custom_surfaces != 0
                                || t.backdrop_captures != 0
                                || t.custom_gpu_start != 0.0
                        });
                        ensure!(
                            !per_frame,
                            "{name} {phase}: a frame timing shows custom work"
                        );
                    }
                }
                // Positive controls: the states that should do custom work did.
                let s = &steady.renderer;
                match state {
                    ProfileState::CustomMaterial => {
                        ensure!(
                            mount.renderer.custom_command_buffers > 0,
                            "custom-material mount encoded no GPU work"
                        );
                        ensure!(
                            s.custom_surfaces_composited == 2 * AT08_STEADY as u64,
                            "custom-material composited {}",
                            s.custom_surfaces_composited
                        );
                        // Static specimens reuse their textures once drawn.
                        ensure!(
                            s.custom_command_buffers == 0,
                            "static specimens encoded {} command buffers",
                            s.custom_command_buffers
                        );
                    }
                    ProfileState::Glass => {
                        ensure!(
                            s.backdrop_captures == 2 * AT08_STEADY as u64,
                            "glass captured {} backdrops",
                            s.backdrop_captures
                        );
                    }
                    ProfileState::Particles => {
                        // One simulation step and draw per display frame.
                        ensure!(
                            s.custom_command_buffers == AT08_STEADY as u64,
                            "particles encoded GPU work in {} of {AT08_STEADY} frames",
                            s.custom_command_buffers
                        );
                    }
                    _ => {}
                }
                checks.push(json!({
                    "state": name,
                    "steady": {
                        "custom_passes_encoded": s.custom_passes_encoded,
                        "custom_command_buffers": s.custom_command_buffers,
                        "custom_surfaces_composited": s.custom_surfaces_composited,
                        "backdrop_captures": s.backdrop_captures,
                        "readbacks": s.readbacks,
                    },
                }));
                states.push(json!({
                    "state": name,
                    "mount": profile::measure(&mount, None),
                    "steady": profile::measure(&steady, None),
                }));
            }
            Ok(())
        })();
        custom_pass::set_frame_timing_capture(false);
        driver.close(handle);
        result?;
        Ok(json!({
            "claim": "offscreen frame cost only: no display, so no present intervals, refresh or dropped-frame statistics; the live window profile is evidence/gpu/profile.json",
            "workload": {
                "module": "platinum_desktop::gpu::profile",
                "clock": clock,
                "window_points": profile::WINDOW,
                "scale": fixture.scale,
                "frames": {"mount": AT08_MOUNT, "settle": AT08_SETTLE, "steady": AT08_STEADY},
                "frame_path": "render_frame + present_if_needed per frame: layout, paint, encode, commit without waiting; no readback",
            },
            "metal_library_compiles_before": {"count": compiles_before.0, "seconds": compiles_before.1},
            "metal_library_compiles_after": {
                "count": gpu::library_compiles().0,
                "seconds": gpu::library_compiles().1,
            },
            "mount_note": "mount = the first frames after the state appears; earlier cases in this process may already have built the Metal library and pipelines",
            "checks": checks,
            "states": states,
        }))
    }

    // ---------------------------------------------------------------- stories

    fn stories_manifest(driver: &mut Driver) -> Outcome {
        let manifest = list_stories();
        let ids: Vec<&str> = manifest.iter().map(|s| s.id.as_str()).collect();
        ensure!(ids == stories::GPU_STORY_IDS, "registry ids {ids:?}");
        let path = evidence_dir().join("stories.json");
        let rendered = serde_json::to_string_pretty(&json!({"stories": manifest})).unwrap() + "\n";
        if write_evidence() {
            write_file(&path, rendered.as_bytes());
        }
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        ensure!(
            committed == rendered,
            "evidence/stories.json is stale (rerun with PLATINUM_GPU_EVIDENCE=1)"
        );
        // Every story renders at its fixture; static ones twice identically.
        let mut sizes = Vec::new();
        for record in &manifest {
            let first = screenshot_story(driver, &record.id, None, record.fixture.scale);
            if record.oracle == stories::OracleClass::Static {
                let second = screenshot_story(driver, &record.id, None, record.fixture.scale);
                ensure!(
                    differing_pixels(&first, &second) == 0,
                    "{} is not static",
                    record.id
                );
            }
            sizes.push(json!({"id": record.id, "size": first.dimensions()}));
        }
        Ok(json!({"stories": sizes, "manifest_sha256": sha256_hex(rendered.as_bytes())}))
    }
}
