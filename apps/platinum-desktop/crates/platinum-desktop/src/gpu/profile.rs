//! The frozen Design Lab profile workload (GPU-008, GPU-AT-08) and the one
//! way its samples are summarized.
//!
//! The workload is a column of ordinary gpui-kit controls and text rows
//! beside a grid that moves every frame, redrawn continuously. Its specimen
//! area steps through five states:
//!
//! - `disabled`: no specimen; nothing beyond the native workload is drawn.
//! - `native-only`: opaque native panels where the specimens go.
//! - `custom-material`: the SDF material and the shader skin (custom passes).
//! - `glass`: refractive glass and alpha frost sampling the moving grid.
//! - `particles`: the live particle field.
//!
//! Two drivers measure it: `examples/design_lab_profile.rs` in a real
//! on-screen window on the wall clock (present intervals and dropped
//! frames), and the GPU acceptance suite offscreen on a [`WorkloadClock`]
//! stepped one display interval per frame (frame cost only; no display, so
//! no refresh statistics). Thresholds are not applied here; [`measure`] reports the
//! spec's starting gate, p95 within the refresh interval, only when a
//! refresh interval exists.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui_apple::custom_pass::{FrameTiming, PresentEvent, RendererStats};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _, Window,
    canvas, div, point, px, size,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::glass::{GlassMaterial, GlassPanel};
use super::material::SdfMaterial;
use super::particles::{ParticleClock, ParticleConfig, ParticleField};
use super::skin::ShaderSkin;
use super::specimens::SDF_PARAMETER_SETS;
use super::{PassStats, sdf};
use crate::stories::gpu::{GRID_SPACING, GRID_SPEED, paint_grid};

/// Window size of the frozen workload, in points.
pub const WINDOW: (f32, f32) = (1180.0, 640.0);
/// Native text rows in the control column.
pub const ROWS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileState {
    Disabled,
    NativeOnly,
    CustomMaterial,
    Glass,
    Particles,
}

impl ProfileState {
    pub const ALL: [ProfileState; 5] = [
        ProfileState::Disabled,
        ProfileState::NativeOnly,
        ProfileState::CustomMaterial,
        ProfileState::Glass,
        ProfileState::Particles,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ProfileState::Disabled => "disabled",
            ProfileState::NativeOnly => "native-only",
            ProfileState::CustomMaterial => "custom-material",
            ProfileState::Glass => "glass",
            ProfileState::Particles => "particles",
        }
    }

    /// Whether this state mounts anything that may encode a custom pass or
    /// sample the backdrop.
    pub fn uses_custom_work(self) -> bool {
        matches!(
            self,
            ProfileState::CustomMaterial | ProfileState::Glass | ProfileState::Particles
        )
    }
}

/// CPU time of the UI half of each frame, from the root view's render to
/// the last element's paint, and the interval between renders.
#[derive(Default)]
struct UiClock {
    render_start: Option<Instant>,
    ui_ms: Vec<f64>,
    render_intervals_ms: Vec<f64>,
    last_render: Option<Instant>,
}

/// Where the workload's animation time comes from.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkloadClock {
    /// Wall time; the particle field runs only while the window is active.
    Live,
    /// Advances `frame_seconds` per rendered frame, so a driver that is not
    /// paced by a display still does one display frame's work per frame.
    Stepped { frame_seconds: f64 },
}

/// UI-side samples drained from a [`ProfileWorkload`].
#[derive(Default)]
pub struct UiSamples {
    pub ui_ms: Vec<f64>,
    pub render_intervals_ms: Vec<f64>,
}

/// The frozen workload view.
pub struct ProfileWorkload {
    state: ProfileState,
    clock: WorkloadClock,
    started: Instant,
    frames_rendered: u64,
    material: Option<SdfMaterial>,
    skin: Option<ShaderSkin>,
    field: Option<ParticleField>,
    ui_clock: Rc<RefCell<UiClock>>,
}

impl ProfileWorkload {
    pub fn new(clock: WorkloadClock) -> Self {
        Self {
            state: ProfileState::Disabled,
            clock,
            started: Instant::now(),
            frames_rendered: 0,
            material: None,
            skin: None,
            field: None,
            ui_clock: Rc::default(),
        }
    }

    pub fn state(&self) -> ProfileState {
        self.state
    }

    /// Switches the specimen area. Specimens are created on first use and
    /// kept, so returning to a state reuses its resources.
    pub fn set_state(&mut self, state: ProfileState) {
        self.state = state;
        match state {
            ProfileState::CustomMaterial if self.material.is_none() => {
                let compiled =
                    sdf::compile_json(SDF_PARAMETER_SETS[0].1).expect("parameter set compiles");
                self.material = Some(SdfMaterial::new(compiled));
                self.skin = Some(ShaderSkin::new());
            }
            ProfileState::Particles if self.field.is_none() => {
                self.field = Some(
                    ParticleField::new(ParticleConfig::default())
                        .expect("default field is within budget"),
                );
            }
            _ => {}
        }
    }

    /// Counters of every specimen created so far.
    pub fn specimen_stats(&self) -> Vec<(&'static str, PassStats)> {
        let mut out = Vec::new();
        if let Some(material) = &self.material {
            out.push(("sdf-material", material.stats()));
        }
        if let Some(skin) = &self.skin {
            out.push(("shader-skin", skin.stats()));
        }
        if let Some(field) = &self.field {
            out.push(("particle-field", field.stats()));
        }
        out
    }

    /// Drains the UI samples taken since the last call.
    pub fn take_ui_samples(&self) -> UiSamples {
        let mut clock = self.ui_clock.borrow_mut();
        UiSamples {
            ui_ms: std::mem::take(&mut clock.ui_ms),
            render_intervals_ms: std::mem::take(&mut clock.render_intervals_ms),
        }
    }
}

fn panel(index: usize) -> Bounds<Pixels> {
    Bounds::new(
        point(px(24.0 + index as f32 * 272.0), px(40.0)),
        size(px(240.0), px(180.0)),
    )
}

fn place(bounds: Bounds<Pixels>) -> gpui_kit::Div {
    div()
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .w(bounds.size.width)
        .h(bounds.size.height)
}

impl Render for ProfileWorkload {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        {
            let mut clock = self.ui_clock.borrow_mut();
            if let Some(last) = clock.last_render {
                let interval = now.duration_since(last).as_secs_f64() * 1e3;
                clock.render_intervals_ms.push(interval);
            }
            clock.last_render = Some(now);
            clock.render_start = Some(now);
        }
        // The frozen workload redraws every frame in every state.
        window.request_animation_frame();
        let theme = cx.theme();
        let (ground, line) = (theme.background, theme.foreground);
        let (time, particle_clock) = match self.clock {
            WorkloadClock::Live => (self.started.elapsed().as_secs_f64(), ParticleClock::Live),
            WorkloadClock::Stepped { frame_seconds } => {
                // Mid-frame, so the particle step count never rounds down.
                let time = (self.frames_rendered as f64 + 0.5) * frame_seconds;
                (time, ParticleClock::Fixed(time))
            }
        };
        self.frames_rendered += 1;
        let offset = (time as f32 * GRID_SPEED).rem_euclid(GRID_SPACING);

        let controls = v_flex()
            .gap_1()
            .w(px(300.0))
            .p_4()
            .child(
                Button::new("profile-primary")
                    .primary()
                    .label("Primary action"),
            )
            .child(Button::new("profile-secondary").label("Secondary action"))
            .children((0..ROWS).map(|row| {
                div()
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(format!("Row {row}: ordinary native text and layout"))
            }));

        let mut specimen = div().relative().flex_1().h_full().child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| paint_grid(bounds, offset, ground, line, window),
            )
            .absolute()
            .size_full(),
        );
        match self.state {
            ProfileState::Disabled => {}
            ProfileState::NativeOnly => {
                for index in 0..2 {
                    specimen = specimen.child(
                        place(panel(index))
                            .rounded(px(14.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover)
                            .p_4()
                            .text_color(theme.popover_foreground)
                            .child("Native panel"),
                    );
                }
            }
            ProfileState::CustomMaterial => {
                if let (Some(material), Some(skin)) = (&self.material, &self.skin) {
                    specimen = specimen
                        .child(place(panel(0)).child(super::sdf_specimen(material.clone())))
                        .child(place(panel(1)).child(super::skin_specimen(skin.clone(), None)));
                }
            }
            ProfileState::Glass => {
                let materials = [GlassMaterial::REFRACTIVE_GLASS, GlassMaterial::ALPHA_FROST];
                for (index, material) in materials.into_iter().enumerate() {
                    let bounds = panel(index);
                    specimen = specimen.child(place(bounds).child(GlassPanel::new(
                        ("profile-glass", index),
                        material,
                        material.name(),
                        bounds.size,
                    )));
                }
            }
            ProfileState::Particles => {
                if let Some(field) = &self.field {
                    let bounds = Bounds::new(point(px(24.0), px(40.0)), size(px(512.0), px(360.0)));
                    specimen = specimen.child(
                        place(bounds)
                            .child(super::particle_specimen(field.clone(), particle_clock)),
                    );
                }
            }
        }
        let clock = self.ui_clock.clone();
        div()
            .size_full()
            .flex()
            .bg(theme.background)
            .child(controls)
            .child(specimen)
            .child(
                // Painted last: closes the frame's UI time.
                canvas(
                    |_, _, _| (),
                    move |_, (), _, _| {
                        let mut clock = clock.borrow_mut();
                        if let Some(start) = clock.render_start.take() {
                            clock.ui_ms.push(start.elapsed().as_secs_f64() * 1e3);
                        }
                    },
                )
                .absolute()
                .size(px(1.0)),
            )
    }
}

/// Nearest-rank percentile; `None` for no samples.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
    Some(sorted[rank.min(sorted.len() - 1)])
}

/// Count, p50, p95, p99 and max of `values`.
pub fn summary(values: &[f64]) -> Value {
    json!({
        "n": values.len(),
        "p50": percentile(values, 50.0),
        "p95": percentile(values, 95.0),
        "p99": percentile(values, 99.0),
        "max": values.iter().copied().reduce(f64::max),
    })
}

/// Everything one measurement window collected.
#[derive(Default)]
pub struct FrameSample {
    pub timings: Vec<FrameTiming>,
    /// Empty offscreen, where nothing reaches a display.
    pub presents: Vec<PresentEvent>,
    pub renderer: RendererStats,
    pub ui: UiSamples,
    /// Wall time of the driver's whole frame call (layout, paint, encode,
    /// commit); recorded by the offscreen driver only.
    pub frame_cpu_ms: Vec<f64>,
    pub specimens: Vec<(&'static str, PassStats)>,
    pub resident_backdrop_bytes: u64,
    pub seconds: f64,
}

/// Summarizes `sample`. With a refresh interval (on-screen), it adds present
/// intervals, dropped frames and the spec's starting gate.
pub fn measure(sample: &FrameSample, refresh_ms: Option<f64>) -> Value {
    let span_ms = |a: f64, b: f64| (b - a) * 1e3;
    let encode: Vec<f64> = sample
        .timings
        .iter()
        .map(|t| t.cpu_encode_seconds * 1e3)
        .collect();
    let gpu: Vec<f64> = sample
        .timings
        .iter()
        .filter(|t| t.gpu_start > 0.0 && t.gpu_end >= t.gpu_start)
        .map(|t| span_ms(t.gpu_start, t.gpu_end))
        .collect();
    let custom_gpu: Vec<f64> = sample
        .timings
        .iter()
        .filter(|t| t.custom_gpu_start > 0.0 && t.custom_gpu_end >= t.custom_gpu_start)
        .map(|t| span_ms(t.custom_gpu_start, t.custom_gpu_end))
        .collect();
    let device_bytes = sample
        .timings
        .iter()
        .map(|t| t.device_allocated_bytes)
        .max()
        .unwrap_or(0);
    let resident_pass_bytes: u64 = sample
        .specimens
        .iter()
        .map(|(_, stats)| stats.resident_texture_bytes)
        .sum();
    let renderer = &sample.renderer;
    let mut out = json!({
        "seconds": sample.seconds,
        "frames_encoded": sample.timings.len(),
        "frames_with_gpu_span": gpu.len(),
        "cpu_ui_ms": summary(&sample.ui.ui_ms),
        "cpu_encode_ms": summary(&encode),
        "gpu_ms": summary(&gpu),
        "custom_pass_gpu_ms": summary(&custom_gpu),
        "render_interval_ms": summary(&sample.ui.render_intervals_ms),
        "renderer": {
            "frames": renderer.frames,
            "frames_with_custom": renderer.frames_with_custom,
            "custom_passes_encoded": renderer.custom_passes_encoded,
            "custom_command_buffers": renderer.custom_command_buffers,
            "custom_surfaces_composited": renderer.custom_surfaces_composited,
            "custom_rejected": renderer.custom_rejected,
            "backdrop_captures": renderer.backdrop_captures,
            "backdrop_captured_bytes": renderer.backdrop_captured_bytes,
            "backdrop_fallbacks": renderer.backdrop_fallbacks,
            "backdrop_encoder_splits": renderer.backdrop_encoder_splits,
            "readbacks": renderer.readbacks,
            "image_buffer_surfaces": renderer.image_buffer_surfaces,
        },
        "memory": {
            "resident_pass_texture_bytes": resident_pass_bytes,
            "resident_backdrop_bytes": sample.resident_backdrop_bytes,
            "device_allocated_bytes_max": device_bytes,
        },
        "specimens": sample
            .specimens
            .iter()
            .map(|(name, stats)| json!({"name": name, "stats": stats}))
            .collect::<Vec<_>>(),
    });
    if !sample.frame_cpu_ms.is_empty() {
        out["frame_cpu_ms"] = summary(&sample.frame_cpu_ms);
    }
    let Some(refresh_ms) = refresh_ms else {
        return out;
    };
    let mut presented: Vec<f64> = sample
        .presents
        .iter()
        .filter(|p| p.presented_time > 0.0)
        .map(|p| p.presented_time)
        .collect();
    presented.sort_by(f64::total_cmp);
    let intervals: Vec<f64> = presented.windows(2).map(|w| span_ms(w[0], w[1])).collect();
    // A present interval spanning n refresh periods dropped n - 1 frames.
    let dropped: u64 = intervals
        .iter()
        .map(|interval| ((interval / refresh_ms).round() as u64).saturating_sub(1))
        .sum();
    let p95 = |values: &[f64]| percentile(values, 95.0);
    out["frames_presented"] = json!(presented.len());
    out["presents_skipped"] = json!(
        sample
            .presents
            .iter()
            .filter(|p| p.presented_time == 0.0)
            .count()
    );
    out["dropped_frames"] = json!(dropped);
    out["present_interval_ms"] = summary(&intervals);
    out["starting_gate"] = json!({
        "rule": "p95 within the refresh interval (spec starting gate; not owner-approved)",
        "refresh_interval_ms": refresh_ms,
        "gpu_p95_within": p95(&gpu).map(|v| v <= refresh_ms),
        "cpu_ui_plus_encode_p95_within": match (p95(&sample.ui.ui_ms), p95(&encode)) {
            (Some(ui), Some(enc)) => Some(ui + enc <= refresh_ms),
            _ => None,
        },
        "present_interval_p95_within": p95(&intervals).map(|v| v <= refresh_ms),
    });
    out
}
