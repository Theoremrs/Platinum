//! GPU specimens for the Design Lab (SPEC-THEOREM-DESIGN-LAB-1.0, GPU-003 to
//! GPU-008): a particle field and a static shader skin drawn by host Metal
//! passes beside ordinary gpui-kit controls, Makepad-derived SDF materials
//! with a CPU reference, refractive glass and alpha frost over the scene with
//! named fallbacks, and the governance that bounds all of them.
//!
//! Passes run through the vendored renderer's custom-pass hook (see
//! `vendor/PATCHES.md`): only the pass types [`install`] registers execute,
//! on GPUI's own device and queue, and they never read the window back.

pub mod accessibility;
pub mod contrast;
pub mod glass;
pub mod governor;
pub mod sdf;
pub mod specimens;

#[cfg(target_os = "macos")]
pub mod material;
#[cfg(target_os = "macos")]
mod metal;
#[cfg(target_os = "macos")]
pub mod particles;
#[cfg(target_os = "macos")]
pub mod profile;
#[cfg(target_os = "macos")]
pub mod skin;

#[cfg(target_os = "macos")]
pub use metal::{PassStats, TargetBinding, library_compiles};

use serde::Serialize;

/// What this build can draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    /// Host passes run (Metal custom-pass hook present).
    pub custom_passes: bool,
    /// The renderer samples the scene for glass.
    pub backdrop: bool,
    pub renderer: &'static str,
}

pub fn capabilities() -> Capabilities {
    let metal = cfg!(target_os = "macos");
    Capabilities {
        custom_passes: metal,
        backdrop: metal && glass::renderer_state() == glass::RendererState::Backdrop,
        renderer: if metal { "metal" } else { "none" },
    }
}

/// What designs may require of this host, as the appearance owner reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignHost {
    /// Capability names the renderer provides now: `backdrop` while it can
    /// sample the scene behind a glass surface.
    pub capabilities: std::collections::BTreeSet<String>,
    pub reduced_transparency: bool,
}

/// The host as it is now. Drains the renderer's diagnostics first, so a
/// backdrop device error reported since the last call drops `backdrop`.
pub fn design_host() -> DesignHost {
    #[cfg(target_os = "macos")]
    glass::note_diagnostics(&gpui_apple::custom_pass::take_diagnostics());
    let mut names = std::collections::BTreeSet::new();
    if capabilities().backdrop {
        names.insert("backdrop".to_string());
    }
    DesignHost {
        capabilities: names,
        reduced_transparency: accessibility::effective().reduce_transparency,
    }
}

/// Registers the Lab's pass types with the renderer, once. Nothing else
/// executes: a surface of any other type is dropped with a diagnostic.
pub fn install() {
    #[cfg(target_os = "macos")]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            gpui_apple::register_metal_pass::<material::SdfSurface>();
            gpui_apple::register_metal_pass::<skin::SkinSurface>();
            gpui_apple::register_metal_pass::<particles::ParticleSurface>();
        });
    }
}

/// Straight RGBA from a theme color.
pub fn rgba(color: gpui_kit::Hsla) -> sdf::Rgba {
    let rgba = color.to_rgb();
    [rgba.r, rgba.g, rgba.b, rgba.a]
}

#[cfg(target_os = "macos")]
mod elements {
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{IntoElement, Styled as _, canvas};

    use super::accessibility;
    use super::material::SdfMaterial;
    use super::particles::{ParticleClock, ParticleField};
    use super::rgba;
    use super::skin::{ShaderSkin, SkinParams};

    /// Fills its bounds with `material`.
    pub fn sdf_specimen(material: SdfMaterial) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let surface = material.surface(window.scale_factor());
                window.paint_custom(bounds, surface.into_custom_surface());
            },
        )
        .size_full()
    }

    /// Fills its bounds with `skin`; `params` of `None` derive from the theme.
    pub fn skin_specimen(skin: ShaderSkin, params: Option<SkinParams>) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let params = params.unwrap_or_else(|| SkinParams::from_theme(cx.theme()));
                let surface = skin.surface(params, window.scale_factor());
                window.paint_custom(bounds, surface.into_custom_surface());
            },
        )
        .size_full()
    }

    /// Fills its bounds with `field`, colored from the theme's chart colors.
    /// A live field keeps requesting frames only while the window is active,
    /// motion is not reduced and the field is not suspended.
    pub fn particle_specimen(field: ParticleField, clock: ParticleClock) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let theme = cx.theme();
                let palette = [
                    rgba(theme.chart_1),
                    rgba(theme.chart_2),
                    rgba(theme.chart_3),
                ];
                let reduce_motion = accessibility::effective().reduce_motion;
                let running = field.update_activity(window.is_window_active(), reduce_motion);
                let surface = field.surface(clock, window.scale_factor(), palette);
                window.paint_custom(bounds, surface.into_custom_surface());
                if running && matches!(clock, ParticleClock::Live) {
                    window.request_animation_frame();
                }
            },
        )
        .size_full()
    }
}

#[cfg(target_os = "macos")]
pub use elements::{particle_specimen, sdf_specimen, skin_specimen};
