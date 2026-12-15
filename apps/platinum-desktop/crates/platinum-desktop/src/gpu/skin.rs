//! The static shader skin pass (GPU-003): a themed panel material drawn by
//! the trusted `skin_fragment` kernel. It is encoded once per window, size,
//! scale and parameter set; every other frame composites the texture it
//! already holds and asks the renderer for no command buffer at all.

use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use gpui_apple::{MetalFrame, MetalPass, MetalSurface};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLCommandEncoder, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPipelineState,
    MTLTexture,
};

use super::metal::{
    self, Ensured, PassCounters, PassStats, Shared, TargetBinding, Targets, device_kit, lock,
};
use super::sdf::Rgba;

/// The skin's look. Colors come from the active theme's semantic roles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinParams {
    pub base: Rgba,
    pub highlight: Rgba,
    pub rim: Rgba,
    /// Corner radius in points.
    pub radius: f32,
    pub seed: u32,
    /// Grain amplitude, 0..=1.
    pub grain: f32,
}

impl SkinParams {
    /// The skin in the theme's surface roles: the secondary surface as base,
    /// the accent as sheen and the border as rim.
    pub fn from_theme(theme: &gpui_kit::component::Theme) -> Self {
        Self {
            base: super::rgba(theme.secondary),
            highlight: super::rgba(theme.accent),
            rim: super::rgba(theme.border),
            radius: 14.0,
            seed: 0x5eed,
            grain: if theme.is_dark() { 0.05 } else { 0.035 },
        }
    }
}

/// `SkinParams` as the kernel reads it.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct SkinUniforms {
    size: [f32; 2],
    scale: f32,
    radius: f32,
    base: Rgba,
    highlight: Rgba,
    rim: Rgba,
    seed: u32,
    grain: f32,
    _pad: [f32; 2],
}

/// A static skin shared by every window that paints it.
#[derive(Clone, Default)]
pub struct ShaderSkin(Arc<SkinState>);

#[derive(Default)]
struct SkinState {
    counters: PassCounters,
    gpu: Mutex<SkinGpu>,
}

#[derive(Default)]
struct SkinGpu {
    pipelines: HashMap<usize, Shared<dyn MTLRenderPipelineState>>,
    targets: Targets<Option<SkinUniforms>>,
}

impl ShaderSkin {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> PassStats {
        self.0.counters.snapshot()
    }

    pub fn bindings(&self) -> Vec<TargetBinding> {
        lock(&self.0.gpu).targets.bindings()
    }

    /// The surface to paint with `params` at `scale` device pixels per point.
    pub fn surface(&self, params: SkinParams, scale: f32) -> MetalSurface {
        MetalSurface(Arc::new(SkinSurface {
            skin: self.0.clone(),
            params,
            scale,
        }))
    }
}

/// One paint of a [`ShaderSkin`]; registered with the renderer.
pub(crate) struct SkinSurface {
    skin: Arc<SkinState>,
    params: SkinParams,
    scale: f32,
}

impl MetalPass for SkinSurface {
    fn label(&self) -> &'static str {
        "shader skin"
    }

    fn encode(&self, frame: &MetalFrame<'_>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        let state = &*self.skin;
        let counters = &state.counters;
        PassCounters::bump(&counters.encode_calls);
        let width = frame.size.width.0.max(0) as u32;
        let height = frame.size.height.0.max(0) as u32;
        let device = metal::address(frame.device);

        let mut gpu = lock(&state.gpu);
        gpu.targets.prune(counters);
        if let std::collections::hash_map::Entry::Vacant(slot) = gpu.pipelines.entry(device) {
            let pipeline = device_kit(frame.device)
                .and_then(|kit| {
                    kit.render_pipeline("shader skin", "host_fullscreen_vertex", "skin_fragment")
                })
                .inspect_err(|error| {
                    tracing::warn!("shader skin pipeline: {error:#}");
                    PassCounters::bump(&counters.failures);
                })
                .ok()?;
            PassCounters::bump(&counters.pipeline_builds);
            slot.insert(pipeline);
        }
        let ensured = gpu
            .targets
            .ensure(
                frame.renderer_id,
                frame.device,
                width,
                height,
                "shader skin",
                counters,
                || None,
            )
            .ok()?;
        let pipeline = gpu.pipelines.get(&device)?.clone();
        let (target, drawn) = gpu.targets.get_mut(frame.renderer_id)?;
        if ensured == Ensured::Created {
            *drawn = None;
        }
        let p = self.params;
        let uniforms = SkinUniforms {
            size: [width as f32, height as f32],
            scale: self.scale,
            radius: p.radius,
            base: p.base,
            highlight: p.highlight,
            rim: p.rim,
            seed: p.seed,
            grain: p.grain,
            _pad: [0.0; 2],
        };
        if *drawn == Some(uniforms) {
            PassCounters::bump(&counters.reused);
            return Some(target.texture.retained());
        }

        let command_buffer = frame.command_buffer()?;
        let encoder = metal::clear_pass(command_buffer, &target.texture)?;
        encoder.setRenderPipelineState(&pipeline);
        // SAFETY: plain `repr(C)` bytes, copied by Metal before returning.
        unsafe {
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(&uniforms).cast(),
                std::mem::size_of::<SkinUniforms>(),
                0,
            );
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        *drawn = Some(uniforms);
        PassCounters::bump(&counters.encodes);
        Some(target.texture.retained())
    }
}
