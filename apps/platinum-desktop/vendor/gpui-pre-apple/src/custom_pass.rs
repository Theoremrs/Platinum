//! THEOREM PATCH (GPU-001, GPU-002, GPU-005, GPU-007, GPU-008): host-registered
//! custom GPU passes, renderer-owned backdrop materials, resource bounds,
//! counters and frame timing for the Metal renderer.
//!
//! The pass contract is an independent implementation of the shape published
//! in the Thinking Sand proposal for a per-backend GPUI pass hook
//! (<https://github.com/zed-industries/zed/discussions/66371>): a
//! platform-neutral `gpui::CustomSurface` payload, a Metal [`MetalPass`] that
//! encodes into one extra command buffer on GPUI's own device and queue,
//! committed before the frame's, and a premultiplied BGRA8 texture the
//! renderer composites at the surface's bounds, clip and draw order. No code
//! or engine from that proposal is included; none was published.
//!
//! Trust boundary: only pass *types* the host registered with
//! [`register_metal_pass`] are executed. A payload of any other type, or a
//! registered pass whose requested size exceeds [`LIMITS`], is dropped before
//! the pass is asked to allocate or encode anything, and a
//! [`RenderDiagnostic`] records why.

use std::{
    any::{Any, TypeId},
    cell::OnceCell,
    collections::{HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use gpui::{CustomSurface, DevicePixels, Size};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::{MTLCommandBuffer, MTLCommandQueue, MTLDevice, MTLTexture};
use parking_lot::Mutex;

/// A host-supplied GPU pass that renders into its own texture.
///
/// [`MetalPass::encode`] is called once per frame in which a surface carrying
/// the pass is drawn, before the frame itself is encoded. Work must be encoded
/// into [`MetalFrame::command_buffer`], which the renderer commits on GPUI's
/// command queue ahead of the frame's command buffer, so the frame reads the
/// finished texture without any CPU synchronization or readback.
pub trait MetalPass: Any + Send + Sync {
    /// Encodes this frame's work for a surface of `frame.size` device pixels
    /// and returns the texture to composite: premultiplied alpha,
    /// `BGRA8Unorm` (or `RGBA8Unorm`/`RGBA16Float`), first row at the top of
    /// the surface, created on `frame.device`. A pass whose content has not
    /// changed encodes nothing and returns its previous texture; when no pass
    /// asks for the command buffer, none is created or committed. `None`
    /// draws nothing and records a diagnostic.
    fn encode(&self, frame: &MetalFrame<'_>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>>;

    /// A short name for diagnostics.
    fn label(&self) -> &'static str {
        "custom pass"
    }
}

/// What a [`MetalPass`] receives for one frame.
pub struct MetalFrame<'a> {
    /// GPUI's device for the window being drawn.
    pub device: &'a ProtocolObject<dyn MTLDevice>,
    /// The surface's snapped size in device pixels.
    pub size: Size<DevicePixels>,
    /// Identifies the renderer (one per window) drawing this frame.
    pub renderer_id: u64,
    /// The renderer's frame counter.
    pub frame_index: u64,
    pub(crate) queue: &'a ProtocolObject<dyn MTLCommandQueue>,
    pub(crate) command_buffer:
        &'a OnceCell<Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>>>,
}

impl MetalFrame<'_> {
    /// The frame's custom-pass command buffer on GPUI's command queue,
    /// created the first time any pass asks for it. `None` if Metal could not
    /// create one.
    pub fn command_buffer(&self) -> Option<&ProtocolObject<dyn MTLCommandBuffer>> {
        self.command_buffer
            .get_or_init(|| {
                let command_buffer = self.queue.commandBuffer()?;
                command_buffer.setLabel(Some(&NSString::from_str("custom passes")));
                Some(command_buffer)
            })
            .as_deref()
    }
}

/// The Metal payload of a `gpui::CustomSurface`.
#[derive(Clone)]
pub struct MetalSurface(pub Arc<dyn MetalPass>);

impl MetalSurface {
    /// Wraps the surface in the platform-neutral payload `Window::paint_custom` takes.
    pub fn into_custom_surface(self) -> CustomSurface {
        CustomSurface(Arc::new(self))
    }
}

static REGISTERED_PASSES: Mutex<Option<HashSet<TypeId>>> = Mutex::new(None);

/// Admits pass type `P`. Only registered types are ever executed.
pub fn register_metal_pass<P: MetalPass>() {
    REGISTERED_PASSES
        .lock()
        .get_or_insert_with(HashSet::default)
        .insert(TypeId::of::<P>());
}

/// Whether `pass`'s concrete type was registered.
pub fn is_registered(pass: &dyn MetalPass) -> bool {
    let any: &dyn Any = pass;
    REGISTERED_PASSES
        .lock()
        .as_ref()
        .is_some_and(|types| types.contains(&any.type_id()))
}

/// Resource bounds the renderer enforces before any custom or backdrop
/// allocation (GPU-007).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomPassLimits {
    /// Largest width or height of a custom pass surface, in device pixels.
    pub max_texture_dimension: u32,
    /// Largest texture a single custom pass may be asked to fill.
    pub max_texture_bytes: u64,
    /// Most custom pass surfaces encoded in one frame.
    pub max_passes_per_frame: usize,
    /// Most backdrop materials sampled in one frame; later ones fall back.
    pub max_backdrops_per_frame: usize,
    /// Largest width or height of a sampled backdrop region.
    pub max_backdrop_dimension: u32,
    /// Most samples on each side of a backdrop blur tap (2n + 1 per pass).
    pub max_blur_taps: u32,
}

/// The bounds this renderer enforces.
pub const LIMITS: CustomPassLimits = CustomPassLimits {
    max_texture_dimension: 4096,
    max_texture_bytes: 64 * 1024 * 1024,
    max_passes_per_frame: 16,
    max_backdrops_per_frame: 4,
    max_backdrop_dimension: 2048,
    max_blur_taps: 16,
};

impl CustomPassLimits {
    /// Checks a requested custom surface size against the limits.
    pub fn check_surface(&self, size: Size<DevicePixels>) -> Result<(), RenderDiagnosticKind> {
        let (width, height) = (size.width.0, size.height.0);
        if width <= 0 || height <= 0 {
            return Err(RenderDiagnosticKind::EmptySurface);
        }
        let (width, height) = (width as u64, height as u64);
        if width > self.max_texture_dimension as u64 || height > self.max_texture_dimension as u64
        {
            return Err(RenderDiagnosticKind::OversizedSurface { width, height });
        }
        if width * height * 4 > self.max_texture_bytes {
            return Err(RenderDiagnosticKind::OversizedSurface { width, height });
        }
        Ok(())
    }
}

/// Why the renderer did not draw something as requested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderDiagnosticKind {
    /// The custom payload is not a `MetalSurface`.
    UnsupportedPayload,
    /// The pass type was never registered by the host.
    UnregisteredPass { label: &'static str },
    /// The surface had no area.
    EmptySurface,
    /// The surface exceeded [`LIMITS`].
    OversizedSurface { width: u64, height: u64 },
    /// More custom surfaces than [`CustomPassLimits::max_passes_per_frame`].
    TooManyPasses,
    /// The pass returned no texture from `encode`.
    MissingTexture { label: &'static str },
    /// The pass texture had a pixel format the compositor does not read.
    UnsupportedTextureFormat { label: &'static str },
    /// A backdrop fell back to its tint because its sample area overlaps a
    /// native view, whose pixels are not in GPUI's texture.
    BackdropOverNativeView,
    /// THEOREM PATCH (closeout step 4, LB-01): a backdrop fell back to its
    /// tint because its sample area, sample margin included, overlaps a
    /// surface drawn earlier in the frame from a CoreVideo buffer made outside
    /// GPUI (a browser engine's frame, a screen capture, protected media). A
    /// material never reads those pixels.
    BackdropOverExternalSurface,
    /// A backdrop fell back because the drawable cannot be read.
    BackdropFramebufferOnly,
    /// A backdrop fell back because its sample area exceeds the limits.
    BackdropOversized { width: u64, height: u64 },
    /// A backdrop fell back because the frame already sampled the maximum.
    BackdropBudgetExhausted,
    /// A backdrop fell back because a GPU resource could not be created.
    BackdropResourceError,
}

/// A diagnostic, with the renderer and frame it happened in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderDiagnostic {
    pub renderer_id: u64,
    pub frame_index: u64,
    pub kind: RenderDiagnosticKind,
}

const MAX_DIAGNOSTICS: usize = 256;
static DIAGNOSTICS: Mutex<VecDeque<RenderDiagnostic>> = Mutex::new(VecDeque::new());

pub(crate) fn report(renderer_id: u64, frame_index: u64, kind: RenderDiagnosticKind) {
    log::warn!("renderer {renderer_id} frame {frame_index}: {kind:?}");
    let mut diagnostics = DIAGNOSTICS.lock();
    if diagnostics.len() == MAX_DIAGNOSTICS {
        diagnostics.pop_front();
    }
    diagnostics.push_back(RenderDiagnostic {
        renderer_id,
        frame_index,
        kind,
    });
}

/// Drains the diagnostics recorded since the last call.
pub fn take_diagnostics() -> Vec<RenderDiagnostic> {
    DIAGNOSTICS.lock().drain(..).collect()
}

macro_rules! counters {
    ($($(#[$meta:meta])* $name:ident),* $(,)?) => {
        pub(crate) struct Counters {
            $(pub(crate) $name: AtomicU64,)*
        }

        pub(crate) static COUNTERS: Counters = Counters {
            $($name: AtomicU64::new(0),)*
        };

        /// Process-wide renderer counters (every window's renderer adds to them).
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct RendererStats {
            $($(#[$meta])* pub $name: u64,)*
        }

        /// Reads the counters.
        pub fn stats() -> RendererStats {
            RendererStats {
                $($name: COUNTERS.$name.load(Ordering::Relaxed),)*
            }
        }

        impl RendererStats {
            /// How much each counter grew since `earlier`.
            pub fn since(&self, earlier: &RendererStats) -> RendererStats {
                RendererStats {
                    $($name: self.$name.saturating_sub(earlier.$name),)*
                }
            }
        }
    };
}

counters! {
    /// Frames encoded by any renderer.
    frames,
    /// Frames that carried at least one custom surface.
    frames_with_custom,
    /// `MetalPass::encode` calls.
    custom_passes_encoded,
    /// Extra command buffers committed for custom passes (only frames in
    /// which a pass asked for one).
    custom_command_buffers,
    /// Custom textures composited into a frame.
    custom_surfaces_composited,
    /// Custom payloads dropped: unsupported, unregistered, oversized, over budget.
    custom_rejected,
    /// Backdrop materials that sampled the scene.
    backdrop_captures,
    /// Bytes copied from the frame into backdrop textures.
    backdrop_captured_bytes,
    /// Backdrop materials drawn as their tint only.
    backdrop_fallbacks,
    /// Render passes split to sample a backdrop.
    backdrop_encoder_splits,
    /// Pixel readbacks from GPU to CPU (screenshots only).
    readbacks,
    /// CoreVideo frame surfaces drawn.
    image_buffer_surfaces,
}

/// Adds `by` to one of the [`COUNTERS`].
pub(crate) fn bump(counter: &AtomicU64, by: u64) {
    counter.fetch_add(by, Ordering::Relaxed);
}

static RESIDENT_BACKDROP_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn add_resident_backdrop_bytes(delta: i64) {
    if delta >= 0 {
        RESIDENT_BACKDROP_BYTES.fetch_add(delta as u64, Ordering::Relaxed);
    } else {
        RESIDENT_BACKDROP_BYTES.fetch_sub(delta.unsigned_abs(), Ordering::Relaxed);
    }
}

/// Bytes held by renderer-owned backdrop textures across live renderers.
pub fn resident_backdrop_bytes() -> u64 {
    RESIDENT_BACKDROP_BYTES.load(Ordering::Relaxed)
}

/// A renderer's GPU objects, for checking which device and queue a pass used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RendererIdentity {
    pub renderer_id: u64,
    /// Address of the renderer's `MTLDevice`.
    pub device: usize,
    /// Address of the renderer's `MTLCommandQueue`.
    pub command_queue: usize,
}

static IDENTITIES: Mutex<Vec<RendererIdentity>> = Mutex::new(Vec::new());
static NEXT_RENDERER_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_renderer_id() -> u64 {
    NEXT_RENDERER_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn record_identity(identity: RendererIdentity) {
    let mut identities = IDENTITIES.lock();
    identities.retain(|known| known.renderer_id != identity.renderer_id);
    identities.push(identity);
}

pub(crate) fn forget_identity(renderer_id: u64) {
    IDENTITIES
        .lock()
        .retain(|known| known.renderer_id != renderer_id);
}

/// The device and queue of a live renderer.
pub fn renderer_identity(renderer_id: u64) -> Option<RendererIdentity> {
    IDENTITIES
        .lock()
        .iter()
        .find(|known| known.renderer_id == renderer_id)
        .copied()
}

/// Every live renderer's identity.
pub fn renderer_identities() -> Vec<RendererIdentity> {
    IDENTITIES.lock().clone()
}

/// One frame's measured timing (GPU-008). Times are host seconds
/// (`CACurrentMediaTime` base) as Metal reports them; zero when unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameTiming {
    pub renderer_id: u64,
    pub frame_index: u64,
    /// CPU time spent encoding the frame, in seconds.
    pub cpu_encode_seconds: f64,
    pub gpu_start: f64,
    pub gpu_end: f64,
    /// GPU span of the extra custom-pass command buffer, if any.
    pub custom_gpu_start: f64,
    pub custom_gpu_end: f64,
    pub custom_surfaces: u32,
    pub backdrop_captures: u32,
    /// `MTLDevice.currentAllocatedSize` when the frame was encoded.
    pub device_allocated_bytes: u64,
}

/// When a drawable reached the display.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PresentEvent {
    pub renderer_id: u64,
    pub frame_index: u64,
    /// `MTLDrawable.presentedTime`; zero when the frame was skipped.
    pub presented_time: f64,
}

static TIMING_ENABLED: AtomicBool = AtomicBool::new(false);
const MAX_TIMINGS: usize = 16 * 1024;
static TIMINGS: Mutex<VecDeque<FrameTiming>> = Mutex::new(VecDeque::new());
static PRESENTS: Mutex<VecDeque<PresentEvent>> = Mutex::new(VecDeque::new());

/// Turns per-frame timing capture on or off. It is off by default.
pub fn set_frame_timing_capture(enabled: bool) {
    TIMING_ENABLED.store(enabled, Ordering::Relaxed);
}

pub(crate) fn frame_timing_enabled() -> bool {
    TIMING_ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn push_timing(timing: FrameTiming) {
    let mut timings = TIMINGS.lock();
    if timings.len() == MAX_TIMINGS {
        timings.pop_front();
    }
    timings.push_back(timing);
}

pub(crate) fn push_present(event: PresentEvent) {
    let mut presents = PRESENTS.lock();
    if presents.len() == MAX_TIMINGS {
        presents.pop_front();
    }
    presents.push_back(event);
}

/// Drains the captured frame timings.
pub fn take_frame_timings() -> Vec<FrameTiming> {
    TIMINGS.lock().drain(..).collect()
}

/// Drains the captured present events.
pub fn take_present_events() -> Vec<PresentEvent> {
    PRESENTS.lock().drain(..).collect()
}
