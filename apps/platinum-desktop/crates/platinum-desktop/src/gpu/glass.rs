//! Glass over the scene (GPU-005) and its named fallbacks (GPU-006).
//!
//! Two separately named materials sample what is behind them through the
//! renderer's backdrop primitive (`Window::paint_backdrop`): refractive glass
//! (blur, refraction from the rim's distance-field normal, edge light, tint)
//! and alpha frost (blur and tint only). Neither ever hands sampled pixels to
//! host code. When transparency is reduced, the user overrides it, the
//! renderer cannot sample, the device failed, or the sample would exceed the
//! renderer's bounds, the panel resolves to an opaque fill or a frosted tint
//! instead, and says so in text.
//!
//! Every tint alpha is chosen so the panel's text keeps at least 4.5:1
//! contrast over any backdrop between black and white, including
//! high-frequency ones: a blurred or refracted backdrop pixel is still a
//! value in that range (see [`contrast::holds`]). The renderer's own tint-only
//! fallback (too many backdrops in one frame) uses the same tint, so it holds
//! too.

use std::sync::Mutex;

use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, BackdropMaterial, Bounds, Corners, ElementId, Hsla, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Size, Styled as _, Window,
    canvas, div, fill, px,
};
use serde::Serialize;

use super::accessibility::{self, DisplaySettings};
use super::contrast::{self, Rgb, TEXT_CONTRAST, WORST_CASE_BACKDROPS};

/// A glass material that samples the scene behind it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "material", rename_all = "kebab-case")]
pub enum GlassMaterial {
    /// Blur, refraction toward the rim, edge light and tint.
    RefractiveGlass {
        blur: f32,
        refraction: f32,
        bezel: f32,
        edge_light: f32,
    },
    /// Blur and tint only: frost that changes clarity and alpha, with no
    /// refraction and no edge light.
    AlphaFrost { blur: f32 },
}

impl GlassMaterial {
    pub const REFRACTIVE_GLASS: Self = Self::RefractiveGlass {
        blur: 14.0,
        refraction: 18.0,
        bezel: 22.0,
        edge_light: 0.55,
    };
    pub const ALPHA_FROST: Self = Self::AlphaFrost { blur: 20.0 };

    pub fn name(&self) -> &'static str {
        match self {
            Self::RefractiveGlass { .. } => "refractive glass",
            Self::AlphaFrost { .. } => "alpha frost",
        }
    }

    /// The tint alpha the material would use if contrast allowed less.
    fn base_alpha(&self) -> f32 {
        match self {
            Self::RefractiveGlass { .. } => 0.35,
            Self::AlphaFrost { .. } => 0.5,
        }
    }

    /// The backdrop primitive for this material, in logical pixels.
    pub fn backdrop(&self, corner_radius: f32, tint: Hsla) -> BackdropMaterial {
        match *self {
            Self::RefractiveGlass {
                blur,
                refraction,
                bezel,
                edge_light,
            } => BackdropMaterial {
                blur_radius: blur,
                refraction,
                bezel,
                corner_radius,
                tint,
                edge_light,
                outline: None,
            },
            Self::AlphaFrost { blur } => BackdropMaterial {
                blur_radius: blur,
                refraction: 0.0,
                bezel: 0.0,
                corner_radius,
                tint,
                edge_light: 0.0,
                outline: None,
            },
        }
    }
}

/// A fallback that samples nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fallback {
    /// The theme's surface color at full opacity.
    Opaque,
    /// The theme's surface color at a high, contrast-safe alpha, unblurred.
    FrostedTint,
}

/// Why a panel fell back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FallbackReason {
    /// The system's (or the overridden) reduce transparency setting is on.
    ReducedTransparency,
    /// The user chose a fallback explicitly.
    UserOverride,
    /// The renderer cannot sample the scene.
    UnsupportedRenderer,
    /// The GPU device reported (or was made to simulate) a failure.
    DeviceError,
    /// Sampling would exceed the renderer's resource bounds.
    ResourceLimit,
    /// The shape has no single outline (a boolean shape) the sample could be
    /// clipped to, so glass would not cover exactly the shape's field.
    NoOutline,
}

impl FallbackReason {
    fn describe(&self) -> &'static str {
        match self {
            Self::ReducedTransparency => "reduce transparency is on",
            Self::UserOverride => "you chose it",
            Self::UnsupportedRenderer => "this renderer cannot sample the background",
            Self::DeviceError => "the graphics device reported an error",
            Self::ResourceLimit => "the panel exceeds the renderer's sampling limit",
            Self::NoOutline => "the shape has no single outline to clip the sample to",
        }
    }
}

/// An explicit choice that replaces automatic resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GlassOverride {
    #[default]
    Auto,
    Opaque,
    FrostedTint,
}

/// What the renderer can do for glass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RendererState {
    /// The renderer samples backdrops.
    Backdrop,
    /// No backdrop capability on this platform or renderer.
    Unsupported,
    /// The device failed creating backdrop resources.
    DeviceError,
}

struct Controls {
    user_override: GlassOverride,
    renderer_override: Option<RendererState>,
    device_error: bool,
}

static CONTROLS: Mutex<Controls> = Mutex::new(Controls {
    user_override: GlassOverride::Auto,
    renderer_override: None,
    device_error: false,
});

fn controls() -> std::sync::MutexGuard<'static, Controls> {
    CONTROLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Sets the user's explicit glass choice.
pub fn set_user_override(choice: GlassOverride) {
    controls().user_override = choice;
}

pub fn user_override() -> GlassOverride {
    controls().user_override
}

/// Simulates a renderer state (`Some`) or returns to the real one (`None`),
/// for the Lab's fallback specimens and for tests.
pub fn simulate_renderer(state: Option<RendererState>) {
    controls().renderer_override = state;
}

/// Latches a device error if the renderer reported failing to create
/// backdrop resources. Callers pass the diagnostics they drained.
#[cfg(target_os = "macos")]
pub fn note_diagnostics(diagnostics: &[gpui_apple::custom_pass::RenderDiagnostic]) {
    use gpui_apple::custom_pass::RenderDiagnosticKind;
    if diagnostics
        .iter()
        .any(|d| d.kind == RenderDiagnosticKind::BackdropResourceError)
    {
        controls().device_error = true;
    }
}

/// Forgets a latched device error (for example after the device was reset).
pub fn clear_device_error() {
    controls().device_error = false;
}

/// The renderer's glass capability, after simulation and latched errors.
pub fn renderer_state() -> RendererState {
    let controls = controls();
    if let Some(state) = controls.renderer_override {
        return state;
    }
    if controls.device_error {
        return RendererState::DeviceError;
    }
    if cfg!(target_os = "macos") {
        RendererState::Backdrop
    } else {
        RendererState::Unsupported
    }
}

/// Everything resolution depends on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct GlassEnvironment {
    pub settings: DisplaySettings,
    pub user_override: GlassOverride,
    pub renderer: RendererState,
    /// Device pixels per logical pixel.
    pub scale: f32,
}

impl GlassEnvironment {
    pub fn current(window: &Window) -> Self {
        Self {
            settings: accessibility::effective(),
            user_override: user_override(),
            renderer: renderer_state(),
            scale: window.scale_factor(),
        }
    }
}

/// What a panel draws.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "resolved", rename_all = "kebab-case")]
pub enum Resolved {
    Material {
        material: GlassMaterial,
    },
    Fallback {
        fallback: Fallback,
        reason: FallbackReason,
    },
}

impl Resolved {
    /// The panel's status in words, so state never depends on appearance.
    pub fn status(&self) -> String {
        match self {
            Self::Material { material } => format!("Material: {}", material.name()),
            Self::Fallback { fallback, reason } => {
                let fallback = match fallback {
                    Fallback::Opaque => "opaque",
                    Fallback::FrostedTint => "frosted tint",
                };
                format!("Fallback: {fallback}, because {}", reason.describe())
            }
        }
    }

    /// A one-line capability diagnostic for logs and evidence.
    pub fn diagnostic(&self, environment: &GlassEnvironment) -> String {
        format!(
            "glass {} (renderer {:?}, reduce transparency {}, override {:?}, scale {})",
            match self {
                Self::Material { material } => material.name().to_string(),
                Self::Fallback { fallback, reason } => format!("fallback {fallback:?}/{reason:?}"),
            },
            environment.renderer,
            environment.settings.reduce_transparency,
            environment.user_override,
            environment.scale,
        )
    }
}

/// Chooses between `material` and a fallback for a panel of `size` logical
/// pixels, before anything is painted or allocated.
pub fn resolve(
    material: GlassMaterial,
    environment: &GlassEnvironment,
    size: Size<Pixels>,
) -> Resolved {
    let fallback = |fallback, reason| Resolved::Fallback { fallback, reason };
    match environment.user_override {
        GlassOverride::Opaque => return fallback(Fallback::Opaque, FallbackReason::UserOverride),
        GlassOverride::FrostedTint => {
            return fallback(Fallback::FrostedTint, FallbackReason::UserOverride);
        }
        GlassOverride::Auto => {}
    }
    if environment.settings.reduce_transparency {
        return fallback(Fallback::Opaque, FallbackReason::ReducedTransparency);
    }
    match environment.renderer {
        RendererState::Unsupported => {
            return fallback(Fallback::FrostedTint, FallbackReason::UnsupportedRenderer);
        }
        RendererState::DeviceError => {
            return fallback(Fallback::FrostedTint, FallbackReason::DeviceError);
        }
        RendererState::Backdrop => {}
    }
    if exceeds_sampling_limit(&material, environment.scale, size) {
        return fallback(Fallback::FrostedTint, FallbackReason::ResourceLimit);
    }
    Resolved::Material { material }
}

/// Whether the renderer would refuse to sample a panel this large (the same
/// region rule it applies: bounds plus the material's sample margin).
fn exceeds_sampling_limit(material: &GlassMaterial, scale: f32, size: Size<Pixels>) -> bool {
    #[cfg(target_os = "macos")]
    let max = gpui_apple::custom_pass::LIMITS.max_backdrop_dimension as f32;
    #[cfg(not(target_os = "macos"))]
    let max = 0.0f32;
    let scale = scale.max(0.0);
    let margin = material
        .backdrop(0.0, Hsla::default())
        .sample_margin_scaled(scale);
    let width = f32::from(size.width) * scale + 2.0 * margin;
    let height = f32::from(size.height) * scale + 2.0 * margin;
    width.ceil() > max || height.ceil() > max
}

trait ScaledMargin {
    fn sample_margin_scaled(&self, scale: f32) -> f32;
}

impl ScaledMargin for BackdropMaterial {
    fn sample_margin_scaled(&self, scale: f32) -> f32 {
        BackdropMaterial {
            blur_radius: self.blur_radius * scale,
            refraction: self.refraction * scale,
            ..self.clone()
        }
        .sample_margin()
    }
}

/// The colors and alpha a resolved panel paints with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassPaint {
    pub resolved: Resolved,
    /// Straight surface color (alpha 1) and the alpha it is laid down at.
    pub tint: Hsla,
    pub tint_alpha: f32,
    pub text: Hsla,
    /// The worst contrast of `text` over the panel across the backdrop range.
    pub worst_contrast: f32,
    /// Paint the tint as a plain fill even when a material resolved.
    pub tint_only: bool,
}

fn rgb(color: Hsla) -> Rgb {
    let rgba = color.to_rgb();
    [rgba.r, rgba.g, rgba.b]
}

impl GlassPaint {
    /// Picks the tint alpha for `resolved` that keeps `text` readable on
    /// `surface` over any backdrop. If even an opaque surface falls short the
    /// panel paints opaque and reports the shortfall in `worst_contrast`.
    pub fn new(resolved: Resolved, surface: Hsla, text: Hsla) -> Self {
        let material_alpha = match resolved {
            Resolved::Material { material } => material.base_alpha(),
            Resolved::Fallback { .. } => 1.0,
        };
        Self::with_alphas(resolved, surface, text, material_alpha, 0.86)
    }

    /// As [`Self::new`], with the tint alphas a caller asks for: `material`
    /// when the material resolves (a design's own tint opacity) and `frosted`
    /// for the frosted-tint fallback. Contrast can only raise them.
    pub fn with_alphas(
        resolved: Resolved,
        surface: Hsla,
        text: Hsla,
        material: f32,
        frosted: f32,
    ) -> Self {
        let surface = surface.alpha(1.0);
        let (tint_rgb, text_rgb) = (rgb(surface), rgb(text));
        let required =
            contrast::min_tint_alpha(text_rgb, tint_rgb, &WORST_CASE_BACKDROPS, TEXT_CONTRAST);
        let wanted = match resolved {
            Resolved::Material { .. } => material.clamp(0.0, 1.0),
            Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                ..
            } => frosted.clamp(0.0, 1.0),
            Resolved::Fallback {
                fallback: Fallback::Opaque,
                ..
            } => 1.0,
        };
        let tint_alpha = required.map_or(1.0, |required| wanted.max(required).min(1.0));
        let worst_contrast = WORST_CASE_BACKDROPS
            .iter()
            .map(|backdrop| {
                contrast::stored_contrast_ratio(
                    text_rgb,
                    contrast::over(tint_rgb, tint_alpha, *backdrop),
                )
            })
            .fold(f32::INFINITY, f32::min);
        Self {
            resolved,
            tint: surface,
            tint_alpha,
            text,
            worst_contrast,
            tint_only: false,
        }
    }

    /// Paints the panel's surface at `bounds`.
    pub fn paint(&self, bounds: Bounds<Pixels>, corner_radius: Pixels, window: &mut Window) {
        let tint = self.tint.alpha(self.tint_alpha);
        match self.resolved {
            Resolved::Material { material } if !self.tint_only => {
                window.paint_backdrop(bounds, material.backdrop(f32::from(corner_radius), tint));
            }
            Resolved::Material { .. } | Resolved::Fallback { .. } => {
                window.paint_quad(fill(bounds, tint).corner_radii(Corners::all(corner_radius)));
            }
        }
    }
}

/// A panel of glass with a title, its status in words, and caller content
/// (controls stay ordinary focusable gpui-kit elements).
#[derive(IntoElement)]
pub struct GlassPanel {
    id: ElementId,
    material: GlassMaterial,
    title: SharedString,
    size: Size<Pixels>,
    corner_radius: Pixels,
    environment: Option<GlassEnvironment>,
    tint_only: bool,
    children: Vec<AnyElement>,
}

impl GlassPanel {
    pub fn new(
        id: impl Into<ElementId>,
        material: GlassMaterial,
        title: impl Into<SharedString>,
        size: Size<Pixels>,
    ) -> Self {
        Self {
            id: id.into(),
            material,
            title: title.into(),
            size,
            corner_radius: px(16.0),
            environment: None,
            tint_only: false,
            children: Vec::new(),
        }
    }

    pub fn corner_radius(mut self, radius: Pixels) -> Self {
        self.corner_radius = radius;
        self
    }

    /// Resolves against `environment` instead of the window's current one.
    pub fn environment(mut self, environment: GlassEnvironment) -> Self {
        self.environment = Some(environment);
        self
    }

    /// A control for comparisons: the material's own tint and alpha laid
    /// down as a plain fill, sampling nothing.
    pub fn tint_only(mut self) -> Self {
        self.tint_only = true;
        self
    }
}

impl ParentElement for GlassPanel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for GlassPanel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let environment = self
            .environment
            .unwrap_or_else(|| GlassEnvironment::current(window));
        let resolved = resolve(self.material, &environment, self.size);
        let theme = cx.theme();
        let mut paint = GlassPaint::new(resolved, theme.popover, theme.popover_foreground);
        let status = if self.tint_only {
            paint.tint_only = true;
            format!("Control: {} tint only, no sampling", self.material.name())
        } else {
            resolved.status()
        };
        let border = theme.border;
        let radius = self.corner_radius;
        div()
            .id(self.id)
            .relative()
            .w(self.size.width)
            .h(self.size.height)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint.paint(bounds, radius, window),
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(radius)
                    .border_1()
                    .border_color(border)
                    .text_color(paint.text)
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(self.title.clone())
                            .test_text(self.title),
                    )
                    // Status in words, announced by assistive technology when
                    // it changes; the material never carries it alone.
                    .child(
                        LiveRegion::new("glass-status", status.clone())
                            .text_sm()
                            .test_text(status),
                    )
                    .when(!self.children.is_empty(), |panel| {
                        panel.child(div().flex().flex_col().gap_2().children(self.children))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;

    fn environment() -> GlassEnvironment {
        GlassEnvironment {
            settings: DisplaySettings::default(),
            user_override: GlassOverride::Auto,
            renderer: RendererState::Backdrop,
            scale: 2.0,
        }
    }

    #[test]
    fn resolution_order_and_named_fallbacks() {
        let panel = size(px(320.0), px(200.0));
        let material = GlassMaterial::REFRACTIVE_GLASS;
        let mut env = environment();
        assert_eq!(
            resolve(material, &env, panel),
            Resolved::Material { material }
        );

        env.renderer = RendererState::Unsupported;
        assert!(matches!(
            resolve(material, &env, panel),
            Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                reason: FallbackReason::UnsupportedRenderer
            }
        ));
        env.renderer = RendererState::DeviceError;
        assert!(matches!(
            resolve(material, &env, panel),
            Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                reason: FallbackReason::DeviceError
            }
        ));
        env.settings.reduce_transparency = true;
        assert!(matches!(
            resolve(material, &env, panel),
            Resolved::Fallback {
                fallback: Fallback::Opaque,
                reason: FallbackReason::ReducedTransparency
            }
        ));
        env.user_override = GlassOverride::FrostedTint;
        assert!(matches!(
            resolve(material, &env, panel),
            Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                reason: FallbackReason::UserOverride
            }
        ));

        let env = environment();
        assert!(matches!(
            resolve(material, &env, size(px(1100.0), px(200.0))),
            Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                reason: FallbackReason::ResourceLimit
            }
        ));
    }

    #[test]
    fn every_paint_keeps_text_contrast() {
        let surfaces = [
            (
                gpui_kit::hsla(0.0, 0.0, 0.98, 1.0),
                gpui_kit::hsla(0.0, 0.0, 0.09, 1.0),
            ),
            (
                gpui_kit::hsla(0.6, 0.1, 0.12, 1.0),
                gpui_kit::hsla(0.0, 0.0, 0.96, 1.0),
            ),
        ];
        let resolutions = [
            Resolved::Material {
                material: GlassMaterial::REFRACTIVE_GLASS,
            },
            Resolved::Material {
                material: GlassMaterial::ALPHA_FROST,
            },
            Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                reason: FallbackReason::DeviceError,
            },
            Resolved::Fallback {
                fallback: Fallback::Opaque,
                reason: FallbackReason::ReducedTransparency,
            },
        ];
        for (surface, text) in surfaces {
            for resolved in resolutions {
                let paint = GlassPaint::new(resolved, surface, text);
                assert!(
                    paint.worst_contrast >= TEXT_CONTRAST,
                    "{resolved:?}: {}",
                    paint.worst_contrast
                );
                assert!(contrast::holds(
                    rgb(text),
                    rgb(surface),
                    paint.tint_alpha,
                    &WORST_CASE_BACKDROPS,
                    TEXT_CONTRAST
                ));
            }
        }
    }
}
