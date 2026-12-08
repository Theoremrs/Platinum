//! Deterministic stories for the Design Lab's GPU specimens.
//!
//! A story is a named view built from a [`Fixture`] (seed, simulation time,
//! window size, backing scale and appearance), so a test, an evidence run or
//! the Lab can rebuild exactly the same frame. Every story lays its specimen
//! out at [`specimen_bounds`] and its ordinary gpui-kit controls in a column
//! to the right. The registry is open: [`Registry::register`] adds more.
//! `evidence/stories.json` records the registered stories; the `gpu` test
//! checks it against [`Registry::manifest`].

use std::fmt;

use gpui_kit::{AnyView, App, Bounds, Pixels, Size, Window, point, px, size};
use serde::{Deserialize, Serialize};

/// The GPU story ids, in registry order.
pub const GPU_STORY_IDS: [&str; 5] = [
    "gpu/particles",
    "gpu/shader-skin",
    "gpu/sdf-material",
    "gpu/glass-grid",
    "gpu/glass-fallback-reduced-transparency",
];

/// Width of the controls column at the right of every story.
pub const CONTROLS_WIDTH: f32 = 232.0;
/// Gap around and between the specimen and the controls.
pub const GUTTER: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Appearance {
    Light,
    Dark,
}

/// Everything a story's frame depends on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fixture {
    pub seed: u32,
    /// Simulation time in seconds; `None` runs live from the clock.
    pub time: Option<f64>,
    /// Window size in logical pixels.
    pub width: f32,
    pub height: f32,
    /// Backing scale (device pixels per logical pixel).
    pub scale: f32,
    pub appearance: Appearance,
}

impl Fixture {
    pub const fn new(width: f32, height: f32) -> Self {
        Self {
            seed: 7,
            time: Some(1.0),
            width,
            height,
            scale: 2.0,
            appearance: Appearance::Light,
        }
    }

    pub fn at_time(self, time: Option<f64>) -> Self {
        Self { time, ..self }
    }

    pub fn with_appearance(self, appearance: Appearance) -> Self {
        Self { appearance, ..self }
    }

    pub fn with_scale(self, scale: f32) -> Self {
        Self { scale, ..self }
    }

    pub fn with_size(self, width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            ..self
        }
    }

    pub fn window_size(&self) -> Size<Pixels> {
        size(px(self.width), px(self.height))
    }
}

/// Where a story's specimen sits in a window opened at the fixture's size,
/// in logical pixels.
pub fn specimen_bounds(fixture: &Fixture) -> Bounds<Pixels> {
    specimen_bounds_in(fixture.window_size())
}

/// Where the specimen sits in a window of `window_size`: it fills what the
/// gutters and the control column leave, so it follows every resize.
pub fn specimen_bounds_in(window_size: Size<Pixels>) -> Bounds<Pixels> {
    let width = (f32::from(window_size.width) - 3.0 * GUTTER - CONTROLS_WIDTH).max(1.0);
    let height = (f32::from(window_size.height) - 2.0 * GUTTER).max(1.0);
    Bounds::new(point(px(GUTTER), px(GUTTER)), size(px(width), px(height)))
}

/// How a story's evidence is judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OracleClass {
    /// The same fixture renders the same frame.
    Static,
    /// Frames 400 ms apart differ inside the specimen.
    Motion,
    /// Input through the controls changes the frame or the semantics.
    Interaction,
}

/// Builds a story's root view for a fixture.
pub type BuildStory = fn(&Fixture, &mut Window, &mut App) -> AnyView;

#[derive(Clone)]
pub struct Story {
    pub id: &'static str,
    pub title: &'static str,
    pub oracle: OracleClass,
    pub fixture: Fixture,
    pub build: BuildStory,
}

/// The serializable part of a story.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoryRecord {
    pub id: String,
    pub title: String,
    pub oracle: OracleClass,
    pub fixture: Fixture,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateStory(pub String);

impl fmt::Display for DuplicateStory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a story with id {} is already registered", self.0)
    }
}

impl std::error::Error for DuplicateStory {}

#[derive(Clone, Default)]
pub struct Registry {
    stories: Vec<Story>,
}

impl Registry {
    pub fn register(&mut self, story: Story) -> Result<(), DuplicateStory> {
        if self.get(story.id).is_some() {
            return Err(DuplicateStory(story.id.to_string()));
        }
        self.stories.push(story);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Story> {
        self.stories.iter().find(|story| story.id == id)
    }

    pub fn stories(&self) -> &[Story] {
        &self.stories
    }

    pub fn manifest(&self) -> Vec<StoryRecord> {
        self.stories
            .iter()
            .map(|story| StoryRecord {
                id: story.id.to_string(),
                title: story.title.to_string(),
                oracle: story.oracle,
                fixture: story.fixture,
            })
            .collect()
    }
}

/// Every story this build can show.
pub fn registry() -> Registry {
    #[allow(unused_mut)]
    let mut registry = Registry::default();
    #[cfg(target_os = "macos")]
    gpu::register(&mut registry);
    registry
}

#[cfg(target_os = "macos")]
pub mod gpu {
    //! The GPU stories' views.

    use std::time::Instant;

    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, v_flex};
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{
        AnyView, App, AppContext as _, Bounds, Context, Div, FocusHandle, Hsla, IntoElement,
        ParentElement as _, Pixels, Render, SharedString, Styled as _, Window, canvas, div, fill,
        point, px, size,
    };

    use super::{Appearance, Fixture, OracleClass, Registry, Story, specimen_bounds_in};
    use crate::gpu::glass::{GlassEnvironment, GlassMaterial, GlassPanel};
    use crate::gpu::material::SdfMaterial;
    use crate::gpu::particles::{ParticleClock, ParticleConfig, ParticleField};
    use crate::gpu::skin::ShaderSkin;
    use crate::gpu::specimens::{SDF_PARAMETER_SETS, SPECIMEN_SIZE};
    use crate::gpu::{self, PassStats, sdf};

    pub(super) fn register(registry: &mut Registry) {
        let stories = [
            Story {
                id: "gpu/particles",
                title: "Particle field",
                oracle: OracleClass::Motion,
                fixture: Fixture::new(720.0, 360.0),
                build: |fixture, window, cx| ParticlesStory::view(fixture, window, cx),
            },
            Story {
                id: "gpu/shader-skin",
                title: "Static shader skin",
                oracle: OracleClass::Static,
                fixture: Fixture::new(720.0, 360.0),
                build: |fixture, window, cx| SkinStory::view(fixture, window, cx),
            },
            Story {
                id: "gpu/sdf-material",
                title: "SDF material (translated from Makepad Sdf2d)",
                oracle: OracleClass::Interaction,
                fixture: Fixture::new(
                    SPECIMEN_SIZE.0 + 3.0 * super::GUTTER + super::CONTROLS_WIDTH,
                    SPECIMEN_SIZE.1 + 2.0 * super::GUTTER,
                ),
                build: |fixture, window, cx| SdfStory::view(fixture, window, cx),
            },
            Story {
                id: "gpu/glass-grid",
                title: "Glass over a moving grid",
                oracle: OracleClass::Motion,
                fixture: Fixture::new(1080.0, 300.0),
                build: |fixture, window, cx| GlassGrid::view(fixture, GlassGrid::STORY, window, cx),
            },
            Story {
                id: "gpu/glass-fallback-reduced-transparency",
                title: "Glass with reduced transparency",
                oracle: OracleClass::Interaction,
                fixture: Fixture::new(640.0, 300.0),
                build: |fixture, window, cx| {
                    FallbackStory::view(fixture, Backdrop::Checker, window, cx)
                },
            },
        ];
        for story in stories {
            registry
                .register(story)
                .expect("GPU story ids are distinct");
        }
    }

    /// Applies the fixture's appearance to the app theme.
    pub fn apply_appearance(fixture: &Fixture, window: &mut Window, cx: &mut App) {
        let mode = match fixture.appearance {
            Appearance::Light => ThemeMode::Light,
            Appearance::Dark => ThemeMode::Dark,
        };
        Theme::change(mode, Some(window), cx);
    }

    /// The shared layout: specimen at [`specimen_bounds_in`] the window's
    /// current size, controls beside it.
    fn layout(
        window: &Window,
        specimen: impl IntoElement,
        controls: impl IntoElement,
        cx: &App,
    ) -> Div {
        let theme = cx.theme();
        let bounds = specimen_bounds_in(window.viewport_size());
        div()
            .size_full()
            .relative()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .absolute()
                    .left(bounds.origin.x)
                    .top(bounds.origin.y)
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .overflow_hidden()
                    .child(specimen),
            )
            .child(
                v_flex()
                    .absolute()
                    .right(px(super::GUTTER))
                    .top(px(super::GUTTER))
                    .w(px(super::CONTROLS_WIDTH))
                    .gap_2()
                    .child(controls),
            )
    }

    /// Counters as a short multi-line text.
    pub fn counters_text(stats: PassStats) -> String {
        let renderer = gpui_apple::custom_pass::stats();
        format!(
            "Pass: {} encodes in {} calls, {} reused\nTextures: {} allocated, {} KiB resident\nUploads: {}; pipelines: {}; rejected: {}\nRenderer: {} readbacks, {} pass command buffers",
            stats.encodes,
            stats.encode_calls,
            stats.reused,
            stats.texture_allocations,
            stats.resident_texture_bytes / 1024,
            stats.buffer_uploads,
            stats.pipeline_builds,
            stats.rejections,
            renderer.readbacks,
            renderer.custom_command_buffers,
        )
    }

    fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
        div()
            .text_sm()
            .text_color(cx.theme().foreground)
            .child(text.into())
    }

    /// GPU-003: an animated particle field beside working controls.
    pub struct ParticlesStory {
        field: ParticleField,
        clock: ParticleClock,
        counters: Option<String>,
    }

    impl ParticlesStory {
        pub fn view(fixture: &Fixture, window: &mut Window, cx: &mut App) -> AnyView {
            apply_appearance(fixture, window, cx);
            gpu::install();
            let field = ParticleField::new(ParticleConfig {
                seed: fixture.seed,
                ..ParticleConfig::default()
            })
            .expect("the default particle count is within the budget");
            let clock = fixture
                .time
                .map_or(ParticleClock::Live, ParticleClock::Fixed);
            cx.new(|_| Self {
                field,
                clock,
                counters: None,
            })
            .into()
        }

        pub fn field(&self) -> &ParticleField {
            &self.field
        }
    }

    impl Render for ParticlesStory {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let suspended = self.field.is_suspended();
            let config = self.field.config();
            let controls = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(caption(
                    format!("{} particles, seed {}", config.count, config.seed),
                    cx,
                ))
                .child(caption(
                    if suspended {
                        "Animation paused"
                    } else {
                        "Animation running"
                    },
                    cx,
                ))
                .child(
                    Button::new("gpu-particles-toggle")
                        .label(if suspended { "Resume" } else { "Pause" })
                        .accessibility_label(if suspended {
                            "Resume particle animation"
                        } else {
                            "Pause particle animation"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.field.set_suspended(!this.field.is_suspended());
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("gpu-particles-counters")
                        .label("Sample counters")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.counters = Some(counters_text(this.field.stats()));
                            cx.notify();
                        })),
                )
                .child(caption(
                    self.counters
                        .clone()
                        .unwrap_or_else(|| "Counters not sampled".into()),
                    cx,
                ));
            layout(
                window,
                gpu::particle_specimen(self.field.clone(), self.clock),
                controls,
                cx,
            )
        }
    }

    /// GPU-003: a static shader skin with a control laid over it.
    pub struct SkinStory {
        skin: ShaderSkin,
        presses: u32,
        counters: Option<String>,
    }

    impl SkinStory {
        pub fn view(fixture: &Fixture, window: &mut Window, cx: &mut App) -> AnyView {
            apply_appearance(fixture, window, cx);
            gpu::install();
            cx.new(|_| Self {
                skin: ShaderSkin::new(),
                presses: 0,
                counters: None,
            })
            .into()
        }

        pub fn skin(&self) -> &ShaderSkin {
            &self.skin
        }

        pub fn presses(&self) -> u32 {
            self.presses
        }
    }

    impl Render for SkinStory {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let specimen = div()
                .size_full()
                .relative()
                .child(gpu::skin_specimen(self.skin.clone(), None))
                .child(
                    div().absolute().left(px(24.0)).top(px(24.0)).child(
                        Button::new("gpu-skin-action")
                            .primary()
                            .label("Action on the skin")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.presses += 1;
                                cx.notify();
                            })),
                    ),
                );
            let controls = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(caption(
                    format!("Skin action pressed {} times", self.presses),
                    cx,
                ))
                .child(
                    Button::new("gpu-skin-counters")
                        .label("Sample counters")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.counters = Some(counters_text(this.skin.stats()));
                            cx.notify();
                        })),
                )
                .child(caption(
                    self.counters
                        .clone()
                        .unwrap_or_else(|| "Counters not sampled".into()),
                    cx,
                ));
            layout(window, specimen, controls, cx)
        }
    }

    /// GPU-004: the Makepad-derived SDF material, live-editable.
    pub struct SdfStory {
        material: SdfMaterial,
        set: usize,
        status: String,
        counters: Option<String>,
    }

    impl SdfStory {
        pub fn view(fixture: &Fixture, window: &mut Window, cx: &mut App) -> AnyView {
            apply_appearance(fixture, window, cx);
            gpu::install();
            let set = fixture.seed as usize % SDF_PARAMETER_SETS.len();
            let (name, recipe) = SDF_PARAMETER_SETS[set];
            let compiled = sdf::compile_json(recipe).expect("parameter sets compile");
            cx.new(|_| Self {
                material: SdfMaterial::new(compiled),
                set,
                status: format!("Parameter set {name}"),
                counters: None,
            })
            .into()
        }

        pub fn material(&self) -> &SdfMaterial {
            &self.material
        }

        /// Installs parameter set `set` as a live edit.
        pub fn select(&mut self, set: usize) {
            let set = set % SDF_PARAMETER_SETS.len();
            let (name, recipe) = SDF_PARAMETER_SETS[set];
            self.status = match self.material.edit_json(recipe) {
                Ok(ticket) => {
                    self.set = set;
                    format!("Parameter set {name}, generation {}", ticket.0)
                }
                Err(rejection) => format!("Edit rejected: {rejection}"),
            };
        }
    }

    impl Render for SdfStory {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let controls = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(caption(
                    "Translated from Makepad Sdf2d (MIT) at 15cf31c",
                    cx,
                ))
                .child(caption(self.status.clone(), cx))
                .child(
                    Button::new("gpu-sdf-next")
                        .label("Next parameter set")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.select(this.set + 1);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("gpu-sdf-counters")
                        .label("Sample counters")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.counters = Some(counters_text(this.material.stats()));
                            cx.notify();
                        })),
                )
                .when_some(self.counters.clone(), |column, counters| {
                    column.child(caption(counters, cx))
                });
            layout(
                window,
                gpu::sdf_specimen(self.material.clone()),
                controls,
                cx,
            )
        }
    }

    /// What a glass-grid slot shows.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Slot {
        Material(GlassMaterial),
        /// The material's tint and alpha as a plain fill (the control).
        TintOnly(GlassMaterial),
        Empty,
    }

    /// Grid line spacing and width, and how fast the grid moves.
    pub const GRID_SPACING: f32 = 24.0;
    pub const GRID_LINE: f32 = 2.0;
    pub const GRID_SPEED: f32 = 30.0;
    /// Glass panel size in the grid story.
    pub const PANEL_SIZE: (f32, f32) = (240.0, 180.0);

    /// GPU-005: refractive glass and alpha frost over a moving grid, beside a
    /// tint-only control, with an overlay painted after the glass.
    pub struct GlassGrid {
        fixture: Fixture,
        slots: [Slot; 3],
        overlay: bool,
        started: Instant,
    }

    impl GlassGrid {
        pub const STORY: ([Slot; 3], bool) = (
            [
                Slot::Material(GlassMaterial::REFRACTIVE_GLASS),
                Slot::Material(GlassMaterial::ALPHA_FROST),
                Slot::TintOnly(GlassMaterial::REFRACTIVE_GLASS),
            ],
            true,
        );

        pub fn view(
            fixture: &Fixture,
            (slots, overlay): ([Slot; 3], bool),
            window: &mut Window,
            cx: &mut App,
        ) -> AnyView {
            apply_appearance(fixture, window, cx);
            let fixture = *fixture;
            cx.new(|_| Self {
                fixture,
                slots,
                overlay,
                started: Instant::now(),
            })
            .into()
        }

        /// The panel rectangles relative to the specimen's origin.
        pub fn slot_bounds(slot: usize) -> Bounds<Pixels> {
            let x = 24.0 + slot as f32 * (PANEL_SIZE.0 + 32.0);
            Bounds::new(
                point(px(x), px(26.0)),
                size(px(PANEL_SIZE.0), px(PANEL_SIZE.1)),
            )
        }

        /// The overlay rectangle relative to the specimen's origin: across
        /// the top-right corner of the first panel.
        pub fn overlay_bounds() -> Bounds<Pixels> {
            let panel = Self::slot_bounds(0);
            Bounds::new(
                point(
                    panel.origin.x + px(PANEL_SIZE.0 - 56.0),
                    panel.origin.y - px(14.0),
                ),
                size(px(96.0), px(32.0)),
            )
        }

        /// The grid's horizontal and vertical offset at `time`.
        pub fn grid_offset(time: f64) -> f32 {
            ((time as f32) * GRID_SPEED).rem_euclid(GRID_SPACING)
        }
    }

    /// Paints the grid at `offset` across `bounds`.
    pub fn paint_grid(
        bounds: Bounds<Pixels>,
        offset: f32,
        ground: Hsla,
        line: Hsla,
        window: &mut Window,
    ) {
        window.paint_quad(fill(bounds, ground));
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let mut x = offset - GRID_SPACING;
        while x < width {
            if x + GRID_LINE > 0.0 {
                let left = x.max(0.0);
                let right = (x + GRID_LINE).min(width);
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(left), px(0.0)),
                        size(px(right - left), bounds.size.height),
                    ),
                    line,
                ));
            }
            x += GRID_SPACING;
        }
        let mut y = offset - GRID_SPACING;
        while y < height {
            if y + GRID_LINE > 0.0 {
                let top = y.max(0.0);
                let bottom = (y + GRID_LINE).min(height);
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(0.0), px(top)),
                        size(bounds.size.width, px(bottom - top)),
                    ),
                    line,
                ));
            }
            y += GRID_SPACING;
        }
    }

    impl Render for GlassGrid {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let time = self
                .fixture
                .time
                .unwrap_or_else(|| self.started.elapsed().as_secs_f64());
            if self.fixture.time.is_none() && !crate::gpu::accessibility::effective().reduce_motion
            {
                window.request_animation_frame();
            }
            let theme = cx.theme();
            let (ground, line) = (theme.background, theme.foreground);
            let offset = Self::grid_offset(time);
            let mut specimen = div().size_full().relative().child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint_grid(bounds, offset, ground, line, window),
                )
                .absolute()
                .size_full(),
            );
            for (index, slot) in self.slots.iter().enumerate() {
                let bounds = Self::slot_bounds(index);
                let panel_size = bounds.size;
                let panel = match *slot {
                    Slot::Empty => continue,
                    Slot::Material(material) => GlassPanel::new(
                        ("gpu-glass-panel", index),
                        material,
                        material.name(),
                        panel_size,
                    ),
                    Slot::TintOnly(material) => GlassPanel::new(
                        ("gpu-glass-panel", index),
                        material,
                        "Tint-only control",
                        panel_size,
                    )
                    .tint_only(),
                };
                specimen = specimen.child(
                    div()
                        .absolute()
                        .left(bounds.origin.x)
                        .top(bounds.origin.y)
                        .child(panel),
                );
            }
            if self.overlay {
                let overlay = Self::overlay_bounds();
                specimen = specimen.child(
                    div()
                        .absolute()
                        .left(overlay.origin.x)
                        .top(overlay.origin.y)
                        .w(overlay.size.width)
                        .h(overlay.size.height)
                        .rounded(px(8.0))
                        .bg(theme.chart_4)
                        .text_color(theme.background)
                        .text_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("Overlay"),
                );
            }
            let controls = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(caption(format!("Grid offset {offset:.1} px"), cx))
                .child(caption(
                    "Glass samples only what was painted before it; the overlay is painted after.",
                    cx,
                ));
            layout(window, specimen, controls, cx)
        }
    }

    /// What a fallback story shows behind its panel.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Backdrop {
        Black,
        White,
        /// 2-pixel checker: the highest-frequency permitted backdrop.
        Checker,
        Grid,
    }

    /// GPU-006: glass resolved under reduce transparency, with a working
    /// focusable control and its status in words.
    pub struct FallbackStory {
        backdrop: Backdrop,
        material: GlassMaterial,
        force_reduce_transparency: bool,
        acknowledged: bool,
        acknowledge_focus: FocusHandle,
    }

    impl FallbackStory {
        /// The story: reduce transparency forced on, whatever the system says.
        pub fn view(
            fixture: &Fixture,
            backdrop: Backdrop,
            window: &mut Window,
            cx: &mut App,
        ) -> AnyView {
            Self::build(fixture, backdrop, true, window, cx)
        }

        /// The same panel resolved against the window's own environment, so
        /// the material (or whichever fallback applies) shows.
        pub fn view_unforced(
            fixture: &Fixture,
            backdrop: Backdrop,
            window: &mut Window,
            cx: &mut App,
        ) -> AnyView {
            Self::build(fixture, backdrop, false, window, cx)
        }

        fn build(
            fixture: &Fixture,
            backdrop: Backdrop,
            force_reduce_transparency: bool,
            window: &mut Window,
            cx: &mut App,
        ) -> AnyView {
            apply_appearance(fixture, window, cx);
            cx.new(|cx| Self {
                backdrop,
                material: GlassMaterial::REFRACTIVE_GLASS,
                force_reduce_transparency,
                acknowledged: false,
                acknowledge_focus: cx.focus_handle(),
            })
            .into()
        }

        pub fn acknowledged(&self) -> bool {
            self.acknowledged
        }

        /// The focus handle of the panel's control, so keyboard focus on it
        /// can be observed.
        pub fn acknowledge_focus(&self) -> &FocusHandle {
            &self.acknowledge_focus
        }

        /// The panel's rectangle relative to the specimen's origin.
        pub fn panel_bounds() -> Bounds<Pixels> {
            Bounds::new(point(px(32.0), px(28.0)), size(px(300.0), px(200.0)))
        }
    }

    fn paint_backdrop(
        backdrop: Backdrop,
        bounds: Bounds<Pixels>,
        (dark, light): (Hsla, Hsla),
        window: &mut Window,
    ) {
        match backdrop {
            Backdrop::Black => window.paint_quad(fill(bounds, dark)),
            Backdrop::White => window.paint_quad(fill(bounds, light)),
            Backdrop::Grid => paint_grid(bounds, 0.0, light, dark, window),
            Backdrop::Checker => {
                window.paint_quad(fill(bounds, light));
                // One logical pixel squares: at scale 2 these are 2x2 device
                // pixel cells.
                let cell = 1.0f32;
                let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let mut y = 0.0;
                let mut row = 0;
                while y < height {
                    let mut x = if row % 2 == 0 { 0.0 } else { cell };
                    while x < width {
                        window.paint_quad(fill(
                            Bounds::new(
                                bounds.origin + point(px(x), px(y)),
                                size(px(cell), px(cell)),
                            ),
                            dark,
                        ));
                        x += 2.0 * cell;
                    }
                    y += cell;
                    row += 1;
                }
            }
        }
    }

    impl Render for FallbackStory {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut environment = GlassEnvironment::current(window);
            if self.force_reduce_transparency {
                environment.settings.reduce_transparency = true;
            }
            let backdrop = self.backdrop;
            // The extremes are the theme's own darkest and lightest roles
            // forced to pure black and white, so the worst case is exact.
            let extremes = (
                gpui_kit::hsla(0.0, 0.0, 0.0, 1.0),
                gpui_kit::hsla(0.0, 0.0, 1.0, 1.0),
            );
            let panel_bounds = Self::panel_bounds();
            let acknowledged = self.acknowledged;
            let specimen =
                div()
                    .size_full()
                    .relative()
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, _| {
                                paint_backdrop(backdrop, bounds, extremes, window)
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(panel_bounds.origin.x)
                            .top(panel_bounds.origin.y)
                            .child(
                                GlassPanel::new(
                                    "gpu-fallback-panel",
                                    self.material,
                                    "Consent required",
                                    panel_bounds.size,
                                )
                                .environment(environment)
                                .child(
                                    Button::new("gpu-fallback-acknowledge")
                                        .primary()
                                        .label("Acknowledge")
                                        .accessibility_label("Acknowledge the consent notice")
                                        .track_focus(&self.acknowledge_focus)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.acknowledged = true;
                                            cx.notify();
                                        })),
                                )
                                .child(div().text_sm().child(if acknowledged {
                                    "Acknowledged"
                                } else {
                                    "Not acknowledged"
                                })),
                            ),
                    );
            let controls = div().flex().flex_col().gap_2().child(caption(
                format!(
                    "Reduce transparency {}; backdrop {:?}",
                    if self.force_reduce_transparency {
                        "forced on"
                    } else {
                        "from the system"
                    },
                    self.backdrop
                ),
                cx,
            ));
            layout(window, specimen, controls, cx)
        }
    }
}
