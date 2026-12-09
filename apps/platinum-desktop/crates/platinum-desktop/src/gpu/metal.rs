//! Metal plumbing shared by the host passes: one runtime-compiled library per
//! device, pipeline construction, bounded texture creation, per-window target
//! bookkeeping and pass counters.

use std::collections::HashMap;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow};
use objc2::Message as _;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBuffer, MTLClearColor, MTLCommandBuffer,
    MTLCompileOptions, MTLComputePipelineState, MTLDevice, MTLLibrary, MTLLoadAction, MTLMathMode,
    MTLPixelFormat, MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLResource, MTLResourceOptions, MTLStorageMode, MTLStoreAction,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use serde::Serialize;

use super::governor::{self, Rejection};

/// The host passes' shader source: trusted, compiled once per device.
pub(crate) const SHADER_SOURCE: &str = concat!(
    include_str!("shaders/common.metal"),
    include_str!("shaders/sdf.metal"),
    include_str!("shaders/particles.metal"),
    include_str!("shaders/skin.metal"),
);

/// A retained Metal object that may cross threads.
pub(crate) struct Shared<T: ?Sized>(Retained<ProtocolObject<T>>);

// SAFETY: Metal devices, libraries, pipeline states, buffers and textures may
// be retained, released and bound from any thread. The passes write a
// buffer's contents only when they create it (a live edit allocates a new
// buffer), so the CPU never writes memory the GPU may be reading.
unsafe impl<T: ?Sized> Send for Shared<T> {}
// SAFETY: as above; shared references only read immutable object identity.
unsafe impl<T: ?Sized> Sync for Shared<T> {}

impl<T: ?Sized> Shared<T> {
    pub(crate) fn new(object: Retained<ProtocolObject<T>>) -> Self {
        Self(object)
    }

    pub(crate) fn retained(&self) -> Retained<ProtocolObject<T>> {
        self.0.clone()
    }

    /// The object's address, used as its identity.
    pub(crate) fn address(&self) -> usize {
        address(&*self.0)
    }
}

impl<T: ?Sized> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: ?Sized> Deref for Shared<T> {
    type Target = ProtocolObject<T>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// An Objective-C object's address.
pub(crate) fn address<T: ?Sized>(object: &ProtocolObject<T>) -> usize {
    std::ptr::from_ref(object).cast::<u8>() as usize
}

/// The compiled host library for one device.
pub(crate) struct DeviceKit {
    pub(crate) device: Shared<dyn MTLDevice>,
    pub(crate) library: Shared<dyn MTLLibrary>,
}

static KITS: Mutex<Vec<(usize, Arc<DeviceKit>)>> = Mutex::new(Vec::new());
static LIBRARY_COMPILES: AtomicU64 = AtomicU64::new(0);
static LIBRARY_COMPILE_NANOS: AtomicU64 = AtomicU64::new(0);

/// How many times the host library was compiled, and the total time spent.
pub fn library_compiles() -> (u64, f64) {
    (
        LIBRARY_COMPILES.load(Ordering::Relaxed),
        LIBRARY_COMPILE_NANOS.load(Ordering::Relaxed) as f64 / 1e9,
    )
}

/// The host library for `device`, compiled on first use. The kit retains the
/// device, so its address stays a unique key.
pub(crate) fn device_kit(device: &ProtocolObject<dyn MTLDevice>) -> Result<Arc<DeviceKit>> {
    let key = address(device);
    let mut kits = KITS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, kit)) = kits.iter().find(|(known, _)| *known == key) {
        return Ok(kit.clone());
    }
    let started = Instant::now();
    let options = MTLCompileOptions::new();
    // Precise math keeps the SDF kernel comparable with its CPU reference.
    options.setMathMode(MTLMathMode::Safe);
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(SHADER_SOURCE), Some(&options))
        .map_err(|error| anyhow!("compiling the Design Lab shaders: {error}"))?;
    LIBRARY_COMPILES.fetch_add(1, Ordering::Relaxed);
    LIBRARY_COMPILE_NANOS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    let kit = Arc::new(DeviceKit {
        device: Shared::new(device.retain()),
        library: Shared::new(library),
    });
    kits.push((key, kit.clone()));
    Ok(kit)
}

impl DeviceKit {
    /// A pipeline writing premultiplied color into a `BGRA8Unorm` target with
    /// `One, OneMinusSourceAlpha` blending.
    pub(crate) fn render_pipeline(
        &self,
        label: &str,
        vertex: &str,
        fragment: &str,
    ) -> Result<Shared<dyn MTLRenderPipelineState>> {
        let vertex_fn = self
            .library
            .newFunctionWithName(&NSString::from_str(vertex))
            .with_context(|| format!("locating {vertex}"))?;
        let fragment_fn = self
            .library
            .newFunctionWithName(&NSString::from_str(fragment))
            .with_context(|| format!("locating {fragment}"))?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setLabel(Some(&NSString::from_str(label)));
        descriptor.setVertexFunction(Some(&vertex_fn));
        descriptor.setFragmentFunction(Some(&fragment_fn));
        // SAFETY: index zero is within the color attachment array.
        let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        color.setBlendingEnabled(true);
        color.setRgbBlendOperation(MTLBlendOperation::Add);
        color.setAlphaBlendOperation(MTLBlendOperation::Add);
        color.setSourceRGBBlendFactor(MTLBlendFactor::One);
        color.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        color.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        color.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        self.device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .map(Shared::new)
            .map_err(|error| anyhow!("building {label}: {error}"))
    }

    pub(crate) fn compute_pipeline(
        &self,
        function: &str,
    ) -> Result<Shared<dyn MTLComputePipelineState>> {
        let function_object = self
            .library
            .newFunctionWithName(&NSString::from_str(function))
            .with_context(|| format!("locating {function}"))?;
        self.device
            .newComputePipelineStateWithFunction_error(&function_object)
            .map(Shared::new)
            .map_err(|error| anyhow!("building {function}: {error}"))
    }
}

/// Creates a private `BGRA8Unorm` render target after checking the budget.
pub(crate) fn target_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: u32,
    height: u32,
    label: &str,
) -> Result<Shared<dyn MTLTexture>, TargetError> {
    governor::check_texture(width, height).map_err(TargetError::Rejected)?;
    let descriptor = MTLTextureDescriptor::new();
    // SAFETY: the dimensions are positive and within the budget.
    unsafe {
        descriptor.setWidth(width as usize);
        descriptor.setHeight(height as usize);
    }
    descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    descriptor.setStorageMode(MTLStorageMode::Private);
    let texture = device
        .newTextureWithDescriptor(&descriptor)
        .ok_or(TargetError::Allocation)?;
    texture.setLabel(Some(&NSString::from_str(label)));
    Ok(Shared::new(texture))
}

/// A shared-storage buffer holding `bytes` (at least 16 bytes long).
pub(crate) fn buffer_with_bytes(
    device: &ProtocolObject<dyn MTLDevice>,
    bytes: &[u8],
) -> Result<Shared<dyn MTLBuffer>> {
    let mut padded = bytes.to_vec();
    padded.resize(bytes.len().max(16), 0);
    // SAFETY: the pointer covers `padded.len()` initialized bytes, which Metal
    // copies before returning.
    unsafe {
        device.newBufferWithBytes_length_options(
            NonNull::new(padded.as_mut_ptr().cast()).context("buffer bytes")?,
            padded.len(),
            MTLResourceOptions::StorageModeShared,
        )
    }
    .map(Shared::new)
    .context("allocating a uniform buffer")
}

/// A private buffer the GPU alone reads and writes.
pub(crate) fn private_buffer(
    device: &ProtocolObject<dyn MTLDevice>,
    length: usize,
) -> Result<Shared<dyn MTLBuffer>> {
    device
        .newBufferWithLength_options(length.max(16), MTLResourceOptions::StorageModePrivate)
        .map(Shared::new)
        .context("allocating a private buffer")
}

/// Begins a render pass that clears `texture` to transparent.
pub(crate) fn clear_pass(
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    texture: &ProtocolObject<dyn MTLTexture>,
) -> Option<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>> {
    let descriptor = MTLRenderPassDescriptor::new();
    // SAFETY: index zero is within the color attachment array.
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(texture));
    color.setLoadAction(MTLLoadAction::Clear);
    color.setClearColor(MTLClearColor {
        red: 0.0,
        green: 0.0,
        blue: 0.0,
        alpha: 0.0,
    });
    color.setStoreAction(MTLStoreAction::Store);
    command_buffer.renderCommandEncoderWithDescriptor(&descriptor)
}

/// Why a pass target could not be created.
#[derive(Debug)]
pub(crate) enum TargetError {
    Rejected(Rejection),
    Allocation,
}

/// Counters every host pass keeps (GPU-007, GPU-008).
#[derive(Default)]
pub(crate) struct PassCounters {
    pub(crate) encode_calls: AtomicU64,
    pub(crate) encodes: AtomicU64,
    pub(crate) reused: AtomicU64,
    pub(crate) texture_allocations: AtomicU64,
    pub(crate) resident_texture_bytes: AtomicU64,
    pub(crate) buffer_uploads: AtomicU64,
    pub(crate) pipeline_builds: AtomicU64,
    pub(crate) rejections: AtomicU64,
    pub(crate) failures: AtomicU64,
}

/// A snapshot of one pass's counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PassStats {
    /// Times the renderer asked the pass to encode.
    pub encode_calls: u64,
    /// Times the pass encoded GPU work.
    pub encodes: u64,
    /// Times the pass returned its previous texture without encoding.
    pub reused: u64,
    pub texture_allocations: u64,
    /// Bytes of pass textures currently held across windows.
    pub resident_texture_bytes: u64,
    /// Uniform or state buffers created (live edits create a new one).
    pub buffer_uploads: u64,
    pub pipeline_builds: u64,
    /// Requests refused by the governor before allocating.
    pub rejections: u64,
    /// Metal object creation failures.
    pub failures: u64,
}

impl PassCounters {
    pub(crate) fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(&self) -> PassStats {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        PassStats {
            encode_calls: read(&self.encode_calls),
            encodes: read(&self.encodes),
            reused: read(&self.reused),
            texture_allocations: read(&self.texture_allocations),
            resident_texture_bytes: read(&self.resident_texture_bytes),
            buffer_uploads: read(&self.buffer_uploads),
            pipeline_builds: read(&self.pipeline_builds),
            rejections: read(&self.rejections),
            failures: read(&self.failures),
        }
    }
}

/// Which texture a pass gave which window's renderer (GPU-AT-03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TargetBinding {
    pub renderer_id: u64,
    /// Address of the `MTLDevice` the texture was created on.
    pub device: usize,
    /// Address of the texture.
    pub texture: usize,
    pub width: u32,
    pub height: u32,
}

/// A pass's render target for one window.
pub(crate) struct Target {
    pub(crate) device: usize,
    pub(crate) texture: Shared<dyn MTLTexture>,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl Target {
    fn bytes(&self) -> u64 {
        self.width as u64 * self.height as u64 * 4
    }

    pub(crate) fn binding(&self, renderer_id: u64) -> TargetBinding {
        TargetBinding {
            renderer_id,
            device: self.device,
            texture: self.texture.address(),
            width: self.width,
            height: self.height,
        }
    }
}

/// Per-window targets of one pass. Targets of renderers that no longer exist
/// are released; a command buffer still in flight keeps its own reference to
/// the texture until the GPU completes it.
pub(crate) struct Targets<T> {
    entries: HashMap<u64, (Target, T)>,
}

impl<T> Default for Targets<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

/// What [`Targets::ensure`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ensured {
    /// The existing target fits.
    Kept,
    /// A new texture was created; its content is undefined. Per-window state
    /// survives a resize on the same device and starts fresh otherwise.
    Created,
}

impl<T> Targets<T> {
    /// Drops the targets of renderers that are gone.
    pub(crate) fn prune(&mut self, counters: &PassCounters) {
        let live: Vec<u64> = gpui_apple::custom_pass::renderer_identities()
            .iter()
            .map(|identity| identity.renderer_id)
            .collect();
        self.entries.retain(|renderer_id, (target, _)| {
            let keep = live.contains(renderer_id);
            if !keep {
                counters
                    .resident_texture_bytes
                    .fetch_sub(target.bytes(), Ordering::Relaxed);
            }
            keep
        });
    }

    /// Makes sure `renderer_id` has a target of `width` x `height` on `device`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure(
        &mut self,
        renderer_id: u64,
        device: &ProtocolObject<dyn MTLDevice>,
        width: u32,
        height: u32,
        label: &str,
        counters: &PassCounters,
        fresh: impl FnOnce() -> T,
    ) -> Result<Ensured, TargetError> {
        let device_address = address(device);
        if let Some((target, _)) = self.entries.get(&renderer_id)
            && target.device == device_address
            && target.width == width
            && target.height == height
        {
            return Ok(Ensured::Kept);
        }
        let texture =
            target_texture(device, width, height, label).inspect_err(|error| match error {
                TargetError::Rejected(rejection) => {
                    tracing::warn!(
                        pass = label,
                        ?rejection,
                        "pass target rejected before allocation"
                    );
                    PassCounters::bump(&counters.rejections);
                }
                TargetError::Allocation => {
                    tracing::warn!(pass = label, width, height, "pass target allocation failed");
                    PassCounters::bump(&counters.failures);
                }
            })?;
        PassCounters::bump(&counters.texture_allocations);
        let target = Target {
            device: device_address,
            texture,
            width,
            height,
        };
        counters
            .resident_texture_bytes
            .fetch_add(target.bytes(), Ordering::Relaxed);
        match self.entries.get_mut(&renderer_id) {
            Some((old, _)) if old.device == device_address => {
                let old = std::mem::replace(old, target);
                counters
                    .resident_texture_bytes
                    .fetch_sub(old.bytes(), Ordering::Relaxed);
            }
            _ => {
                if let Some((old, _)) = self.entries.insert(renderer_id, (target, fresh())) {
                    counters
                        .resident_texture_bytes
                        .fetch_sub(old.bytes(), Ordering::Relaxed);
                }
            }
        }
        Ok(Ensured::Created)
    }

    pub(crate) fn get_mut(&mut self, renderer_id: u64) -> Option<&mut (Target, T)> {
        self.entries.get_mut(&renderer_id)
    }

    pub(crate) fn bindings(&self) -> Vec<TargetBinding> {
        let mut bindings: Vec<_> = self
            .entries
            .iter()
            .map(|(renderer_id, (target, _))| target.binding(*renderer_id))
            .collect();
        bindings.sort_by_key(|binding| binding.renderer_id);
        bindings
    }
}

/// Recovers a poisoned lock: pass state stays usable after a panic elsewhere.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
