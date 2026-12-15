//! The Lab's GPU mode (GPU-003 to GPU-006): the host-pass specimens mounted
//! in the native Lab beside ordinary gpui-kit controls.
//!
//! The bench is built the first time the mode opens, and a specimen encodes
//! only while it is shown, so the workbench does no custom-pass work while
//! the mode is unused (GPU-008). The specimens follow the Lab's conditions:
//! reduced motion pauses the particle field and reduced transparency
//! resolves glass to its opaque fallback. Like the other conditions, they
//! change only the Lab's specimens. The specimens draw in the app's current
//! appearance, not the Lab's light or dark condition.

use gpui_kit::TestSupportExt as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Role as AxRole, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px, size,
};

use crate::gpu::glass::{GlassEnvironment, GlassMaterial, GlassOverride, GlassPanel};
use crate::gpu::material::SdfMaterial;
use crate::gpu::particles::{ParticleClock, ParticleConfig, ParticleField};
use crate::gpu::skin::ShaderSkin;
use crate::gpu::specimens::{SDF_PARAMETER_SETS, SPECIMEN_SIZE};
use crate::gpu::{self, PassStats, glass, sdf};
use crate::stories::gpu::counters_text;

use super::{Chrome, DesignLabView};

/// The specimen the GPU mode shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuSpecimen {
    /// An animated particle field, simulated and drawn by host passes.
    Particles,
    /// A static shader skin with an ordinary button laid on it.
    Skin,
    /// The Makepad-derived SDF material, edited live from its recipe.
    Sdf,
    /// Glass over the shader skin, with its fallback named in words.
    Glass,
}

impl GpuSpecimen {
    pub const ALL: [Self; 4] = [Self::Particles, Self::Skin, Self::Sdf, Self::Glass];

    fn key(self) -> &'static str {
        match self {
            Self::Particles => "particles",
            Self::Skin => "skin",
            Self::Sdf => "sdf",
            Self::Glass => "glass",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Particles => "Particles",
            Self::Skin => "Shader skin",
            Self::Sdf => "SDF material",
            Self::Glass => "Glass",
        }
    }
}

/// Size of the particle, skin and glass specimens, in points. The SDF
/// specimen keeps the size its recipes are authored for.
const STAGE: (f32, f32) = (480.0, 240.0);
/// Size of the glass panel laid over the skin.
const GLASS_PANEL: (f32, f32) = (280.0, 150.0);

/// What the GPU mode holds while the Lab is open.
pub(super) struct GpuBench {
    specimen: GpuSpecimen,
    field: ParticleField,
    /// The person's pause, separate from the Lab's reduced-motion condition.
    paused: bool,
    skin: ShaderSkin,
    skin_presses: u32,
    sdf: SdfMaterial,
    sdf_source: Entity<TextareaState>,
    sdf_status: String,
    glass: GlassMaterial,
    glass_override: GlassOverride,
    counters: Option<String>,
}

impl GpuBench {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DesignLabView>) -> Self {
        gpu::install();
        let (name, recipe) = SDF_PARAMETER_SETS[0];
        let compiled = sdf::compile_json(recipe).expect("the built-in SDF recipes compile");
        let sdf_source = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(10, 18)
                .default_value(recipe)
        });
        Self {
            specimen: GpuSpecimen::Particles,
            field: ParticleField::new(ParticleConfig::default())
                .expect("the default particle count is within the budget"),
            paused: false,
            skin: ShaderSkin::new(),
            skin_presses: 0,
            sdf: SdfMaterial::new(compiled),
            sdf_source,
            sdf_status: format!("Showing the {name} recipe as edit 1."),
            glass: GlassMaterial::REFRACTIVE_GLASS,
            glass_override: GlassOverride::Auto,
            counters: None,
        }
    }

    pub(super) fn specimen(&self) -> GpuSpecimen {
        self.specimen
    }

    pub(super) fn sdf_source(&self) -> Entity<TextareaState> {
        self.sdf_source.clone()
    }

    pub(super) fn sdf_status(&self) -> &str {
        &self.sdf_status
    }

    pub(super) fn sdf_generation(&self) -> u64 {
        self.sdf.installed().map_or(0, |(ticket, _)| ticket.0)
    }

    fn stats(&self) -> PassStats {
        match self.specimen {
            GpuSpecimen::Particles => self.field.stats(),
            GpuSpecimen::Skin | GpuSpecimen::Glass => self.skin.stats(),
            GpuSpecimen::Sdf => self.sdf.stats(),
        }
    }

    /// Compiles the editor's recipe and installs it as the next generation.
    /// Only the material's own resources are replaced; a refused recipe
    /// leaves the installed generation drawing.
    fn apply_sdf(&mut self, cx: &App) {
        let source = self.sdf_source.read(cx).value().to_string();
        self.sdf_status = match self.sdf.edit_json(&source) {
            Ok(ticket) => format!("Applied as edit {}.", ticket.0),
            Err(rejection) => format!(
                "Not applied: {rejection}. Edit {} is still drawn.",
                self.sdf_generation()
            ),
        };
    }

    fn load_sdf_recipe(&mut self, index: usize, window: &mut Window, cx: &mut App) {
        let (_, recipe) = SDF_PARAMETER_SETS[index % SDF_PARAMETER_SETS.len()];
        self.sdf_source
            .update(cx, |source, cx| source.set_value(recipe, window, cx));
        self.apply_sdf(cx);
    }
}

fn glass_label(material: GlassMaterial) -> &'static str {
    match material {
        GlassMaterial::RefractiveGlass { .. } => "Refractive glass",
        GlassMaterial::AlphaFrost { .. } => "Alpha frost",
    }
}

fn caption(text: impl Into<SharedString>, chrome: Chrome) -> impl IntoElement {
    let text = text.into();
    div()
        .text_xs()
        .text_color(chrome.muted)
        .child(text.clone())
        .test_text(text)
}

impl DesignLabView {
    pub(super) fn render_gpu(
        &mut self,
        chrome: Chrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.gpu.is_none() {
            self.gpu = Some(GpuBench::new(window, cx));
        }
        let conditions = self.conditions;
        let Some(bench) = self.gpu.as_ref() else {
            return div().into_any_element();
        };
        bench
            .field
            .set_suspended(bench.paused || conditions.reduced_motion);

        let tabs = h_flex().gap_1().children(GpuSpecimen::ALL.map(|specimen| {
            Button::new(SharedString::from(format!(
                "design-lab-gpu-{}",
                specimen.key()
            )))
            .small()
            .ghost()
            .label(specimen.label())
            .selected(bench.specimen == specimen)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(bench) = this.gpu.as_mut() {
                    bench.specimen = specimen;
                    bench.counters = None;
                }
                cx.notify();
            }))
        }));

        let capabilities = gpu::capabilities();
        let renderer = if !capabilities.custom_passes {
            "This renderer runs no host passes, so the specimens are not drawn.".to_string()
        } else {
            let glass = match glass::renderer_state() {
                glass::RendererState::Backdrop => "can sample the scene behind glass",
                glass::RendererState::Unsupported => {
                    "cannot sample the scene, so glass draws its fallback"
                }
                glass::RendererState::DeviceError => {
                    "reported a device error, so glass draws its fallback"
                }
            };
            format!("Drawn by host passes on the Metal renderer, which {glass}.")
        };

        let (width, height) = match bench.specimen {
            GpuSpecimen::Sdf => SPECIMEN_SIZE,
            _ => STAGE,
        };
        let specimen: AnyElement = match bench.specimen {
            GpuSpecimen::Particles => {
                gpu::particle_specimen(bench.field.clone(), ParticleClock::Live).into_any_element()
            }
            GpuSpecimen::Skin => div()
                .size_full()
                .relative()
                .child(gpu::skin_specimen(bench.skin.clone(), None))
                .child(
                    div().absolute().left(px(24.0)).top(px(24.0)).child(
                        Button::new("design-lab-gpu-skin-action")
                            .primary()
                            .label("Action on the skin")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let Some(bench) = this.gpu.as_mut() {
                                    bench.skin_presses += 1;
                                }
                                cx.notify();
                            })),
                    ),
                )
                .into_any_element(),
            GpuSpecimen::Sdf => gpu::sdf_specimen(bench.sdf.clone()).into_any_element(),
            GpuSpecimen::Glass => {
                let mut environment = GlassEnvironment::current(window);
                environment.settings.reduce_transparency |= conditions.reduced_transparency;
                environment.user_override = bench.glass_override;
                div()
                    .size_full()
                    .relative()
                    .child(gpu::skin_specimen(bench.skin.clone(), None))
                    .child(
                        div()
                            .absolute()
                            .left(px((STAGE.0 - GLASS_PANEL.0) / 2.0))
                            .top(px((STAGE.1 - GLASS_PANEL.1) / 2.0))
                            .child(
                                GlassPanel::new(
                                    "design-lab-gpu-glass-panel",
                                    bench.glass,
                                    glass_label(bench.glass),
                                    size(px(GLASS_PANEL.0), px(GLASS_PANEL.1)),
                                )
                                .environment(environment),
                            ),
                    )
                    .into_any_element()
            }
        };
        let stage = div()
            .id("design-lab-gpu-specimen")
            .role(AxRole::Group)
            .aria_label(format!("{} specimen", bench.specimen.label()))
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h(px(height))
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(chrome.border)
            .child(specimen)
            .test_support();

        let controls = v_flex()
            .w(px(280.0))
            .flex_shrink_0()
            .gap_2()
            .children(self.gpu_controls(chrome, cx))
            .child(
                Button::new("design-lab-gpu-counters")
                    .small()
                    .outline()
                    .label("Sample counters")
                    .tooltip("Read this specimen's pass, texture and readback counters")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(bench) = this.gpu.as_mut() {
                            bench.counters = Some(counters_text(bench.stats()));
                        }
                        cx.notify();
                    })),
            )
            .when_some(
                self.gpu.as_ref().and_then(|bench| bench.counters.clone()),
                |column, counters| column.child(caption(counters, chrome)),
            );

        Self::section("GPU specimens", chrome)
            .child(tabs)
            .child(caption(renderer, chrome))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_4()
                    .child(stage)
                    .child(controls),
            )
            .into_any_element()
    }

    fn gpu_controls(&self, chrome: Chrome, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(bench) = self.gpu.as_ref() else {
            return Vec::new();
        };
        match bench.specimen {
            GpuSpecimen::Particles => {
                let config = bench.field.config();
                let status = if self.conditions.reduced_motion {
                    "Paused: Reduce motion is on in the Lab."
                } else if bench.paused {
                    "Paused."
                } else {
                    "Running while this window is active."
                };
                vec![
                    caption(
                        format!("{} particles, seed {}.", config.count, config.seed),
                        chrome,
                    )
                    .into_any_element(),
                    caption(status, chrome).into_any_element(),
                    Button::new("design-lab-gpu-particles-pause")
                        .small()
                        .outline()
                        .label(if bench.paused { "Resume" } else { "Pause" })
                        .disabled(self.conditions.reduced_motion)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(bench) = this.gpu.as_mut() {
                                bench.paused = !bench.paused;
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ]
            }
            GpuSpecimen::Skin => vec![
                caption(
                    "A static shader in the theme's surface colors. The button on it is an ordinary control.",
                    chrome,
                )
                .into_any_element(),
                caption(
                    format!("The action has run {} times.", bench.skin_presses),
                    chrome,
                )
                .into_any_element(),
            ],
            GpuSpecimen::Sdf => {
                let presets = h_flex().flex_wrap().gap_1().children(
                    SDF_PARAMETER_SETS
                        .iter()
                        .enumerate()
                        .map(|(index, (name, _))| {
                            Button::new(SharedString::from(format!(
                                "design-lab-gpu-sdf-recipe-{name}"
                            )))
                            .xsmall()
                            .ghost()
                            .label(*name)
                            .tooltip(format!("Load and apply the {name} recipe"))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    if let Some(bench) = this.gpu.as_mut() {
                                        bench.load_sdf_recipe(index, window, cx);
                                    }
                                    cx.notify();
                                },
                            ))
                        }),
                );
                vec![
                    caption(
                        "Translated from Makepad Sdf2d (MIT) at 15cf31c. Edit the recipe and apply it; nothing is rebuilt.",
                        chrome,
                    )
                    .into_any_element(),
                    presets.into_any_element(),
                    Textarea::new(&bench.sdf_source)
                        .aria_label("SDF recipe")
                        .into_any_element(),
                    Button::new("design-lab-gpu-sdf-apply")
                        .small()
                        .primary()
                        .label("Apply recipe")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(bench) = this.gpu.as_mut() {
                                bench.apply_sdf(cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                    caption(bench.sdf_status.clone(), chrome).into_any_element(),
                ]
            }
            GpuSpecimen::Glass => {
                let material = |id: &'static str, value: GlassMaterial| {
                    Button::new(id)
                        .xsmall()
                        .ghost()
                        .label(glass_label(value))
                        .selected(bench.glass == value)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(bench) = this.gpu.as_mut() {
                                bench.glass = value;
                            }
                            cx.notify();
                        }))
                };
                let choice = |id: &'static str, label: &'static str, value: GlassOverride| {
                    Button::new(id)
                        .xsmall()
                        .ghost()
                        .label(label)
                        .selected(bench.glass_override == value)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(bench) = this.gpu.as_mut() {
                                bench.glass_override = value;
                            }
                            cx.notify();
                        }))
                };
                vec![
                    caption("Material", chrome).into_any_element(),
                    h_flex()
                        .gap_1()
                        .child(material(
                            "design-lab-gpu-glass-refractive",
                            GlassMaterial::REFRACTIVE_GLASS,
                        ))
                        .child(material(
                            "design-lab-gpu-glass-frost",
                            GlassMaterial::ALPHA_FROST,
                        ))
                        .into_any_element(),
                    caption("Draw as", chrome).into_any_element(),
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(choice(
                            "design-lab-gpu-glass-auto",
                            "Automatic",
                            GlassOverride::Auto,
                        ))
                        .child(choice(
                            "design-lab-gpu-glass-opaque",
                            "Opaque",
                            GlassOverride::Opaque,
                        ))
                        .child(choice(
                            "design-lab-gpu-glass-frosted-tint",
                            "Frosted tint",
                            GlassOverride::FrostedTint,
                        ))
                        .into_any_element(),
                ]
            }
        }
    }
}
