//! The SDF material pass (GPU-004): the recipe program from [`super::sdf`]
//! run by the trusted `sdf_material_fragment` kernel.
//!
//! The kernel's pipeline is built once per device. A live edit compiles the
//! new recipe on the CPU (bounded, before any GPU work) and, when installed,
//! replaces only the program buffer: no shader compile, no pipeline rebuild,
//! no application rebuild. Each window's texture is re-encoded only when the
//! installed generation or its size changes.

use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use gpui_apple::{MetalFrame, MetalPass, MetalSurface};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBuffer, MTLCommandEncoder, MTLPrimitiveType, MTLRenderCommandEncoder,
    MTLRenderPipelineState, MTLTexture,
};

use super::governor::{GenerationSlot, Rejection, Stale, Ticket};
use super::metal::{
    self, Ensured, PassCounters, PassStats, Shared, TargetBinding, Targets, device_kit, lock,
};
use super::sdf::{self, CompiledRecipe};

/// A live-editable SDF material shared by every window that paints it.
#[derive(Clone)]
pub struct SdfMaterial(Arc<MaterialState>);

struct MaterialState {
    slot: GenerationSlot<CompiledRecipe>,
    counters: PassCounters,
    gpu: Mutex<MaterialGpu>,
}

#[derive(Default)]
struct MaterialGpu {
    pipelines: HashMap<usize, Shared<dyn MTLRenderPipelineState>>,
    /// The program buffer per device and the generation it holds.
    programs: HashMap<usize, (Ticket, Shared<dyn MTLBuffer>)>,
    /// Per window: the generation and scale its texture was drawn with.
    targets: Targets<Option<(Ticket, u32)>>,
}

/// The header the kernel reads with the program (`SdfHeader` in Metal).
#[repr(C)]
#[derive(Clone, Copy)]
struct SdfHeader {
    op_count: u32,
    scale: f32,
    _pad: [f32; 2],
}

impl SdfMaterial {
    /// A material with `recipe` installed as generation 1.
    pub fn new(recipe: CompiledRecipe) -> Self {
        let material = Self(Arc::new(MaterialState {
            slot: GenerationSlot::default(),
            counters: PassCounters::default(),
            gpu: Mutex::new(MaterialGpu::default()),
        }));
        let ticket = material.begin_edit();
        // A fresh slot's first ticket is always the newest.
        let _ = material.install(ticket, recipe);
        material
    }

    /// Compiles an untrusted recipe document and installs it. Nothing reaches
    /// the GPU unless every bound passes.
    pub fn edit_json(&self, document: &str) -> Result<Ticket, Rejection> {
        let ticket = self.begin_edit();
        let compiled = sdf::compile_json(document).inspect_err(|_| {
            PassCounters::bump(&self.0.counters.rejections);
        })?;
        self.install(ticket, compiled)
            .map_err(|stale| Rejection::Malformed {
                message: stale.to_string(),
            })?;
        Ok(ticket)
    }

    /// Issues the ticket for an edit compiled elsewhere (for example on a
    /// background executor). Pair with [`SdfMaterial::install`].
    pub fn begin_edit(&self) -> Ticket {
        self.0.slot.begin()
    }

    /// Installs a compiled edit if it is still the newest one requested.
    pub fn install(&self, ticket: Ticket, compiled: CompiledRecipe) -> Result<(), Stale> {
        self.0.slot.offer(ticket, compiled).map(|_| ())
    }

    /// The installed generation and recipe.
    pub fn installed(&self) -> Option<(Ticket, Arc<CompiledRecipe>)> {
        self.0.slot.installed()
    }

    pub fn stats(&self) -> PassStats {
        self.0.counters.snapshot()
    }

    /// Which texture each window's renderer holds.
    pub fn bindings(&self) -> Vec<TargetBinding> {
        lock(&self.0.gpu).targets.bindings()
    }

    /// The surface to paint at `scale` device pixels per point.
    pub fn surface(&self, scale: f32) -> MetalSurface {
        MetalSurface(Arc::new(SdfSurface {
            material: self.0.clone(),
            scale,
        }))
    }
}

/// One paint of an [`SdfMaterial`]; registered with the renderer.
pub(crate) struct SdfSurface {
    material: Arc<MaterialState>,
    scale: f32,
}

impl MetalPass for SdfSurface {
    fn label(&self) -> &'static str {
        "sdf material"
    }

    fn encode(&self, frame: &MetalFrame<'_>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        let state = &*self.material;
        let counters = &state.counters;
        PassCounters::bump(&counters.encode_calls);
        let (ticket, compiled) = state.slot.installed()?;
        let width = frame.size.width.0.max(0) as u32;
        let height = frame.size.height.0.max(0) as u32;
        let device = metal::address(frame.device);

        let mut gpu = lock(&state.gpu);
        gpu.targets.prune(counters);
        if let std::collections::hash_map::Entry::Vacant(slot) = gpu.pipelines.entry(device) {
            let pipeline = device_kit(frame.device)
                .and_then(|kit| {
                    kit.render_pipeline(
                        "sdf material",
                        "host_fullscreen_vertex",
                        "sdf_material_fragment",
                    )
                })
                .inspect_err(|error| {
                    tracing::warn!("sdf material pipeline: {error:#}");
                    PassCounters::bump(&counters.failures);
                })
                .ok()?;
            PassCounters::bump(&counters.pipeline_builds);
            slot.insert(pipeline);
        }
        if gpu.programs.get(&device).map(|(held, _)| *held) != Some(ticket) {
            let buffer = metal::buffer_with_bytes(frame.device, compiled.op_bytes())
                .inspect_err(|_| PassCounters::bump(&counters.failures))
                .ok()?;
            PassCounters::bump(&counters.buffer_uploads);
            gpu.programs.insert(device, (ticket, buffer));
        }
        let ensured = gpu
            .targets
            .ensure(
                frame.renderer_id,
                frame.device,
                width,
                height,
                "sdf material",
                counters,
                || None,
            )
            .ok()?;

        let pipeline = gpu.pipelines.get(&device)?.clone();
        let (_, program) = gpu.programs.get(&device)?.clone();
        let (target, drawn) = gpu.targets.get_mut(frame.renderer_id)?;
        if ensured == Ensured::Created {
            *drawn = None;
        }
        let content = (ticket, self.scale.to_bits());
        if *drawn == Some(content) {
            PassCounters::bump(&counters.reused);
            return Some(target.texture.retained());
        }

        let command_buffer = frame.command_buffer()?;
        let encoder = metal::clear_pass(command_buffer, &target.texture)?;
        encoder.setRenderPipelineState(&pipeline);
        let header = SdfHeader {
            op_count: compiled.ops.len() as u32,
            scale: self.scale,
            _pad: [0.0; 2],
        };
        // SAFETY: the header is 16 plain bytes copied by Metal before
        // returning; the program buffer holds `op_count` operations.
        unsafe {
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(&header).cast(),
                std::mem::size_of::<SdfHeader>(),
                0,
            );
            encoder.setFragmentBuffer_offset_atIndex(Some(&program), 0, 1);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        *drawn = Some(content);
        PassCounters::bump(&counters.encodes);
        Some(target.texture.retained())
    }
}
