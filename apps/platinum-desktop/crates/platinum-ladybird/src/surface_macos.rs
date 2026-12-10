//! Real macOS `IOSurface` + `CVPixelBuffer` + Apple Metal GPU frame import bridge
//! (`LB-C1`, `TR-PTL-06`–`TR-PTL-09`, `RUST-004`).
//!
//! Generalizes legacy `vendor/gpui-pre-apple/THEOREM-PATCH.md` (`0.3.9`) for the
//! `gpui-pre 0.3.15` / `objc2-metal 0.3.2` family WITHOUT assuming every `32BGRA`
//! surface is bottom-up OpenGL/Servo:
//! - Explicit per-surface `orientation` (`TopDown` for Ladybird, `BottomUp` for Servo compat)
//! - Explicit `alpha_mode` (`Premultiplied`, `Straight`, `Opaque`)
//! - Explicit `color_space` (`Srgb`, `DisplayP3`)
//! - Explicit rounded-corner SDF clipping & device scale
//! - Real `IOSurface`-backed `CVPixelBuffer` sampled through `CVMetalTextureCache`
//!   (0 extra GPU texture copies from IOSurface to Metal texture)
//! - Real `MTLCommandBuffer::addCompletedHandler` callback releasing `FrameLeasePool`
//!   reader leases ONLY after the Apple Metal GPU finishes sampling.

use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
    CVPixelBufferCreate, CVPixelBufferCreateWithIOSurface, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBytesPerRow, CVPixelBufferGetIOSurface, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_foundation::NSString;
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder,
    MTLCommandQueue, MTLCompileOptions, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary,
    MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSize,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use platinum_core::browser::{
    AlphaMode, ColorSpace, FrameImportError, FrameLeasePool, FrameOrientation,
    FrameSurfaceDescriptor, MAX_SURFACE_DIMENSION, PixelFormat, ReaderLeaseToken,
};
use platinum_core::identity::PresentationId;

use crate::surface::{GpuCompositeRequest, GpuCompositeResult, SurfaceBridgeError};

/// Generalized Metal shader supporting both Ladybird top-down BGRA and legacy
/// Servo bottom-up BGRA, premultiplied vs straight alpha, sRGB vs DisplayP3,
/// and rounded-corner SDF clipping.
const GENERALIZED_SURFACE_SHADER_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct SurfaceUniforms {
    uint flip_y;         // 0 = TopDown (Ladybird), 1 = BottomUp (Servo/OpenGL)
    uint alpha_mode;     // 0 = Premultiplied, 1 = Straight, 2 = Opaque
    uint color_space;    // 0 = sRGB, 1 = DisplayP3
    float corner_radius; // physical pixels
    float2 target_size;  // physical pixels
    float2 uv_scale;     // active content rect / IOSurface backing size (handles resize slack)
};

struct VertexOut {
    float4 position [[position]];
    float2 uv;
    float2 pixel_pos;
};

vertex VertexOut generalized_surface_vertex(
    uint vertex_id [[vertex_id]],
    constant SurfaceUniforms &u [[buffer(0)]]
) {
    float2 unit = float2(float(vertex_id & 1u), float((vertex_id >> 1u) & 1u));
    float2 clip = float2(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0);
    float2 base_uv = float2(unit.x, u.flip_y != 0u ? (1.0 - unit.y) : unit.y);
    float2 uv = base_uv * u.uv_scale;
    VertexOut out;
    out.position = float4(clip, 0.0, 1.0);
    out.uv = uv;
    out.pixel_pos = unit * u.target_size;
    return out;
}

static float rounded_rect_coverage(float2 pos, float2 size, float radius) {
    if (radius <= 0.0) {
        return 1.0;
    }
    float r = min(radius, min(size.x, size.y) * 0.5);
    float2 half_size = size * 0.5;
    float2 centered = abs(pos - half_size) - (half_size - float2(r));
    float dist = length(max(centered, 0.0)) + min(max(centered.x, centered.y), 0.0) - r;
    return clamp(0.5 - dist, 0.0, 1.0);
}

static float3 srgb_eotf(float3 c) {
    float3 lo = c / 12.92;
    float3 hi = pow((c + 0.055) / 1.055, float3(2.4));
    return select(hi, lo, c <= 0.04045);
}

static float3 srgb_oetf(float3 c) {
    float3 clamped = clamp(c, 0.0, 1.0);
    float3 lo = clamped * 12.92;
    float3 hi = 1.055 * pow(clamped, float3(1.0 / 2.4)) - 0.055;
    return select(hi, lo, clamped <= 0.0031308);
}

static float3 display_p3_to_srgb(float3 p3) {
    float3 lin_p3 = srgb_eotf(clamp(p3, 0.0, 1.0));
    float3 lin_srgb = float3(
         1.2249401 * lin_p3.r - 0.2249401 * lin_p3.g,
        -0.0420569 * lin_p3.r + 1.0420569 * lin_p3.g,
        -0.0196376 * lin_p3.r - 0.0786361 * lin_p3.g + 1.0982737 * lin_p3.b
    );
    return srgb_oetf(lin_srgb);
}

fragment float4 generalized_surface_fragment(
    VertexOut in [[stage_in]],
    texture2d<float> bgra_tex [[texture(0)]],
    constant SurfaceUniforms &u [[buffer(0)]]
) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    float4 sample = bgra_tex.sample(s, in.uv);

    float alpha = (u.alpha_mode == 2u) ? 1.0 : sample.a;
    float3 straight_rgb;
    if (u.alpha_mode == 0u) {
        straight_rgb = (alpha > 0.0001) ? clamp(sample.rgb / alpha, 0.0, 1.0) : float3(0.0);
    } else {
        straight_rgb = sample.rgb;
    }

    if (u.color_space == 1u) {
        straight_rgb = display_p3_to_srgb(straight_rgb);
    }

    float4 premul = float4(straight_rgb * alpha, alpha);
    float cov = rounded_rect_coverage(in.pixel_pos, u.target_size, u.corner_radius);
    return premul * cov;
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct SurfaceUniforms {
    flip_y: u32,
    alpha_mode: u32,
    color_space: u32,
    corner_radius: f32,
    target_size: [f32; 2],
    uv_scale: [f32; 2],
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLookupFromMachPort(port: u32) -> *mut IOSurfaceRef;
    fn IOSurfaceGetWidth(buffer: *const IOSurfaceRef) -> usize;
    fn IOSurfaceGetHeight(buffer: *const IOSurfaceRef) -> usize;
    fn IOSurfaceGetID(buffer: *const IOSurfaceRef) -> u32;
    fn IOSurfaceGetPixelFormat(buffer: *const IOSurfaceRef) -> u32;
}

/// Retained CoreVideo `CVPixelBuffer` handle passed directly into GPUI's `surface(CVPixelBuffer)`.
pub type CvPixelBufferHandle = CFRetained<CVPixelBuffer>;

/// Real macOS `IOSurface`-backed `CVPixelBuffer` handle retained per frame slot.
#[derive(Clone)]
pub struct IosurfaceBacking {
    pixel_buffer: CFRetained<CVPixelBuffer>,
    pub width: u32,
    pub height: u32,
    pub iosurface_id: u32,
    pub iosurface_backed: bool,
    pub zero_copy_imported: bool,
}

// SAFETY: `CVPixelBuffer` is an immutable reference-counted CoreFoundation object
// whose backing IOSurface access is explicitly serialized by `FrameLeasePool`
// (producer writes only when `active_readers == 0`, readers sample read-only).
unsafe impl Send for IosurfaceBacking {}
unsafe impl Sync for IosurfaceBacking {}

impl IosurfaceBacking {
    /// Allocate a real `IOSurface`-backed `kCVPixelFormatType_32BGRA` `CVPixelBuffer`
    /// and upload `bgra_pixels` into it.
    pub fn from_bgra_pixels(
        width: u32,
        height: u32,
        bgra_pixels: &[u8],
    ) -> Result<Self, SurfaceBridgeError> {
        if width == 0
            || height == 0
            || width > MAX_SURFACE_DIMENSION
            || height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions { width, height }.into());
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(SurfaceBridgeError::InvalidPixelBufferLength {
                expected: usize::MAX,
                actual: bgra_pixels.len(),
            })?;
        if bgra_pixels.len() != expected {
            return Err(SurfaceBridgeError::InvalidPixelBufferLength {
                expected,
                actual: bgra_pixels.len(),
            });
        }

        // SAFETY: `kCVPixelBufferIOSurfacePropertiesKey` is a valid CoreFoundation
        // static key, and the empty CFDictionary requests IOSurface backing.
        let attrs = unsafe {
            CFDictionary::from_slices(
                &[kCVPixelBufferIOSurfacePropertiesKey as &CFType],
                &[&*CFDictionary::<CFType, CFType>::empty() as &CFType],
            )
        };
        let mut raw_buf: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: Output pointer is valid and writable; `attrs` requests IOSurface backing.
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                kCVPixelFormatType_32BGRA,
                Some(attrs.as_opaque()),
                NonNull::from(&mut raw_buf),
            )
        };
        if status != kCVReturnSuccess {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "CVPixelBufferCreate(32BGRA, IOSurface) failed with status {status}"
            )));
        }
        let non_null = NonNull::new(raw_buf).ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("CVPixelBufferCreate returned null buffer".into())
        })?;
        // SAFETY: `CVPixelBufferCreate` transferred +1 ownership to `non_null`.
        let pixel_buffer = unsafe { CFRetained::from_raw(non_null) };

        // Verify the buffer is genuinely backed by an IOSurface!
        let iosurface_backed = CVPixelBufferGetIOSurface(Some(&pixel_buffer)).is_some();
        if !iosurface_backed {
            return Err(SurfaceBridgeError::NativeGpu(
                "CVPixelBuffer was not backed by an IOSurface".into(),
            ));
        }

        // SAFETY: Locking base address with flags 0 allows exclusive CPU write
        // before publishing the frame to any GPU reader.
        let lock_status =
            unsafe { CVPixelBufferLockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags(0)) };
        if lock_status != kCVReturnSuccess {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "CVPixelBufferLockBaseAddress failed with status {lock_status}"
            )));
        }

        let copy_res = (|| -> Result<(), SurfaceBridgeError> {
            let base = CVPixelBufferGetBaseAddress(&pixel_buffer) as *mut u8;
            if base.is_null() {
                return Err(SurfaceBridgeError::NativeGpu(
                    "CVPixelBufferGetBaseAddress returned null".into(),
                ));
            }
            let bytes_per_row = CVPixelBufferGetBytesPerRow(&pixel_buffer);
            let src_stride = (width as usize) * 4;
            if bytes_per_row < src_stride {
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "CVPixelBuffer bytes_per_row ({bytes_per_row}) < row width ({src_stride})"
                )));
            }
            for row in 0..(height as usize) {
                // SAFETY: Both pointers stay strictly within their allocated buffers:
                // `row * src_stride + src_stride <= bgra_pixels.len()` and
                // `row * bytes_per_row + src_stride <= height * bytes_per_row`.
                unsafe {
                    ptr::copy_nonoverlapping(
                        bgra_pixels.as_ptr().add(row * src_stride),
                        base.add(row * bytes_per_row),
                        src_stride,
                    );
                }
            }
            Ok(())
        })();

        // SAFETY: Always balance the successful lock above.
        unsafe {
            CVPixelBufferUnlockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags(0));
        }
        copy_res?;

        let iosurface_id = CVPixelBufferGetIOSurface(Some(&pixel_buffer))
            // SAFETY: `CVPixelBufferGetIOSurface` returned a valid retained `IOSurfaceRef`.
            .map(|surf| unsafe { IOSurfaceGetID(CFRetained::as_ptr(&surf).as_ptr()) })
            .unwrap_or(0);

        Ok(Self {
            pixel_buffer,
            width,
            height,
            iosurface_id,
            iosurface_backed,
            zero_copy_imported: false,
        })
    }

    /// Adopt a cross-process macOS `IOSurface` directly from a Mach port send right
    /// (`IOSurfaceLookupFromMachPort` -> `CVPixelBufferCreateWithIOSurface`) with
    /// **ZERO CPU copies and ZERO GPU texture copies** (`LB-C1`, `TR-PTL-06`).
    pub fn from_mach_port(mach_port: u32) -> Result<Self, SurfaceBridgeError> {
        // SAFETY: `IOSurfaceLookupFromMachPort` validates the Mach port and returns
        // either null or a +1 retained `IOSurfaceRef`.
        let raw_surface = unsafe { IOSurfaceLookupFromMachPort(mach_port) };
        let surface_ptr = NonNull::new(raw_surface).ok_or_else(|| {
            SurfaceBridgeError::NativeGpu(format!(
                "IOSurfaceLookupFromMachPort({mach_port}) returned null"
            ))
        })?;
        // SAFETY: `IOSurfaceLookupFromMachPort` transferred +1 CoreFoundation ownership.
        let surface: CFRetained<IOSurfaceRef> = unsafe { CFRetained::from_raw(surface_ptr) };

        // SAFETY: `surface` is a valid retained `IOSurfaceRef`.
        let (width, height, iosurface_id, pixel_format) = unsafe {
            let ptr = CFRetained::as_ptr(&surface).as_ptr();
            (
                IOSurfaceGetWidth(ptr) as u32,
                IOSurfaceGetHeight(ptr) as u32,
                IOSurfaceGetID(ptr),
                IOSurfaceGetPixelFormat(ptr),
            )
        };
        if width == 0
            || height == 0
            || width > MAX_SURFACE_DIMENSION
            || height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions { width, height }.into());
        }
        if pixel_format != kCVPixelFormatType_32BGRA {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "Imported IOSurface #{iosurface_id} has unsupported pixel format 0x{pixel_format:08x} (expected 32BGRA 0x{:08x})",
                kCVPixelFormatType_32BGRA
            )));
        }

        let mut raw_buf: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: `surface` is a valid IOSurfaceRef and `raw_buf` is a writable output pointer.
        let status = unsafe {
            CVPixelBufferCreateWithIOSurface(None, &surface, None, NonNull::from(&mut raw_buf))
        };
        if status != kCVReturnSuccess {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "CVPixelBufferCreateWithIOSurface(IOSurface #{iosurface_id}, {width}x{height}, fmt=0x{pixel_format:08x}) failed with status {status}"
            )));
        }
        let non_null = NonNull::new(raw_buf).ok_or_else(|| {
            SurfaceBridgeError::NativeGpu(
                "CVPixelBufferCreateWithIOSurface returned null buffer".into(),
            )
        })?;
        // SAFETY: `CVPixelBufferCreateWithIOSurface` transferred +1 ownership (retaining `surface`).
        let pixel_buffer = unsafe { CFRetained::from_raw(non_null) };

        Ok(Self {
            pixel_buffer,
            width,
            height,
            iosurface_id,
            iosurface_backed: true,
            zero_copy_imported: true,
        })
    }

    /// Borrow the underlying CoreVideo `CVPixelBuffer` (for `CVMetalTextureCache` or GPUI `surface()`).
    #[must_use]
    pub fn pixel_buffer(&self) -> &CFRetained<CVPixelBuffer> {
        &self.pixel_buffer
    }

    /// Retain (+1 CFRetain, 0 copies) the underlying `CVPixelBuffer` for GPUI `surface(CVPixelBuffer)`.
    #[must_use]
    pub fn clone_cv_pixel_buffer(&self) -> CFRetained<CVPixelBuffer> {
        self.pixel_buffer.clone()
    }
}

struct SlotProducerRelease {
    on_release: Option<Box<dyn FnOnce() + Send>>,
    release_when_unleased: bool,
}

impl SlotProducerRelease {
    fn new(cb: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            on_release: Some(cb),
            release_when_unleased: false,
        }
    }

    fn fire_once(&mut self) {
        if let Some(cb) = self.on_release.take() {
            cb();
        }
    }
}

impl Drop for SlotProducerRelease {
    fn drop(&mut self) {
        self.fire_once();
    }
}

/// Atomically release one `FrameLeasePool` reader lease and, if this was the final
/// active reader on a retired slot, extract & fire the slot's producer backing-store
/// release callback strictly once OUTSIDE both mutexes.
///
/// Global lock order is ALWAYS `lease_pool` first, `slot_releases` second.
fn release_reader_and_fire_if_retired(
    lease_pool: &Mutex<FrameLeasePool>,
    slot_releases: &Mutex<Vec<Option<SlotProducerRelease>>>,
    token: ReaderLeaseToken,
) -> Result<usize, SurfaceBridgeError> {
    let (remaining, to_fire) = {
        let mut pool = lease_pool
            .lock()
            .map_err(|_| SurfaceBridgeError::NativeGpu("lease pool mutex poisoned".into()))?;
        let remaining = pool.release_reader_lease(token)?;
        let to_fire = if remaining == 0
            && let Ok(mut releases) = slot_releases.lock()
            && let Some(slot_entry) = releases.get_mut(token.slot_id)
            && slot_entry.as_ref().is_some_and(|e| e.release_when_unleased)
        {
            slot_entry.take()
        } else {
            None
        };
        (remaining, to_fire)
    };
    if let Some(mut entry) = to_fire {
        entry.fire_once();
    }
    Ok(remaining)
}

/// `Send + Sync` RAII guard holding one reader lease on a [`MetalIosurfaceBridge`] slot.
///
/// Wrap in `Arc<SurfaceLeaseGuard>` (which coerces to `Arc<dyn Any + Send + Sync>`) and
/// pass to GPUI's `Surface::release(...)` so the reader lease stays active until every
/// Metal command buffer sampling the `CVPixelBuffer` completes. When the final `Arc`
/// clone drops, `Drop` releases the reader lease in `FrameLeasePool` and fires any
/// retired slot's producer `release_backing_store` callback strictly once.
pub struct SurfaceLeaseGuard {
    lease_pool: Arc<Mutex<FrameLeasePool>>,
    slot_releases: Arc<Mutex<Vec<Option<SlotProducerRelease>>>>,
    token: ReaderLeaseToken,
    released: AtomicBool,
}

// Compile-time guarantee that `Arc<SurfaceLeaseGuard>` coerces to GPUI's
// `SurfaceRelease = Arc<dyn Any + Send + Sync>`.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SurfaceLeaseGuard>();
};

impl SurfaceLeaseGuard {
    fn new(
        lease_pool: Arc<Mutex<FrameLeasePool>>,
        slot_releases: Arc<Mutex<Vec<Option<SlotProducerRelease>>>>,
        token: ReaderLeaseToken,
    ) -> Self {
        Self {
            lease_pool,
            slot_releases,
            token,
            released: AtomicBool::new(false),
        }
    }

    /// Borrow the underlying [`ReaderLeaseToken`].
    #[must_use]
    pub const fn token(&self) -> ReaderLeaseToken {
        self.token
    }

    /// Whether this guard has already released its reader lease.
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.released.load(Ordering::Acquire)
    }

    /// Release the reader lease immediately (idempotent; subsequent drops are no-ops).
    pub fn release_now(&self) -> Result<usize, SurfaceBridgeError> {
        if self.released.swap(true, Ordering::AcqRel) {
            return Ok(0);
        }
        release_reader_and_fire_if_retired(&self.lease_pool, &self.slot_releases, self.token)
    }
}

impl Drop for SurfaceLeaseGuard {
    fn drop(&mut self) {
        if !self.released.swap(true, Ordering::AcqRel) {
            let _ = release_reader_and_fire_if_retired(
                &self.lease_pool,
                &self.slot_releases,
                self.token,
            );
        }
    }
}

/// Complete GPUI scene reader lease over an IOSurface-backed `CVPixelBuffer`, bundling
/// the active presented content rect (excluding Ladybird resize slack) and a `Send + Sync`
/// RAII [`SurfaceLeaseGuard`] for GPU-completion lifetime tracking (`Surface::release`).
#[derive(Clone)]
pub struct LeasedCvPixelBuffer {
    pub token: ReaderLeaseToken,
    pub descriptor: FrameSurfaceDescriptor,
    /// Presented page dimensions in device pixels `(width, height)` anchored at `(0, 0)`.
    pub presented_size_px: (u32, u32),
    /// Physical IOSurface dimensions `(width, height)` (may exceed `presented_size_px` by resize slack).
    pub backing_size_px: (u32, u32),
    /// Retained `CVPixelBuffer` (0-copy `CFRetain` on clone).
    pub pixel_buffer: CvPixelBufferHandle,
    /// `Send + Sync` RAII guard kept alive until both UI and final GPU reader finish.
    pub lease_guard: Arc<SurfaceLeaseGuard>,
}

/// Real Apple Metal GPU bridge owning `MTLDevice`, `MTLCommandQueue`,
/// `CVMetalTextureCache`, and the generalized BGRA surface pipeline.
pub struct MetalIosurfaceBridge {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    command_queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    texture_cache: CFRetained<CVMetalTextureCache>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    slot_surfaces: Vec<Option<IosurfaceBacking>>,
    slot_releases: Arc<Mutex<Vec<Option<SlotProducerRelease>>>>,
    lease_pool: Arc<Mutex<FrameLeasePool>>,
}

impl MetalIosurfaceBridge {
    /// Initialize the real Apple Metal device, `CVMetalTextureCache`, generalized
    /// surface shader pipeline, and synchronized [`FrameLeasePool`].
    pub fn new(slot_count: usize) -> Result<Self, SurfaceBridgeError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("MTLCreateSystemDefaultDevice returned None".into())
        })?;
        let command_queue = device.newCommandQueue().ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("MTLDevice::newCommandQueue returned None".into())
        })?;

        let mut raw_cache: *mut CVMetalTextureCache = ptr::null_mut();
        // SAFETY: Output pointer is writable and optional attribute dicts are None.
        let status = unsafe {
            CVMetalTextureCache::create(None, None, &device, None, NonNull::from(&mut raw_cache))
        };
        if status != kCVReturnSuccess {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "CVMetalTextureCache::create failed with status {status}"
            )));
        }
        let cache_ptr = NonNull::new(raw_cache).ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("CVMetalTextureCache::create returned null".into())
        })?;
        // SAFETY: `CVMetalTextureCache::create` transferred +1 ownership.
        let texture_cache = unsafe { CFRetained::from_raw(cache_ptr) };

        let source = NSString::from_str(GENERALIZED_SURFACE_SHADER_MSL);
        let compile_opts = MTLCompileOptions::new();
        let library = device
            .newLibraryWithSource_options_error(&source, Some(&compile_opts))
            .map_err(|e| {
                SurfaceBridgeError::NativeGpu(format!("Metal shader compile failed: {e}"))
            })?;
        let vert_fn = library
            .newFunctionWithName(&NSString::from_str("generalized_surface_vertex"))
            .ok_or_else(|| {
                SurfaceBridgeError::NativeGpu("missing generalized_surface_vertex".into())
            })?;
        let frag_fn = library
            .newFunctionWithName(&NSString::from_str("generalized_surface_fragment"))
            .ok_or_else(|| {
                SurfaceBridgeError::NativeGpu("missing generalized_surface_fragment".into())
            })?;

        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&vert_fn));
        desc.setFragmentFunction(Some(&frag_fn));
        // SAFETY: Color attachment 0 always exists on a fresh `MTLRenderPipelineDescriptor`.
        let color0 = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        color0.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        color0.setBlendingEnabled(true);
        color0.setRgbBlendOperation(MTLBlendOperation::Add);
        color0.setAlphaBlendOperation(MTLBlendOperation::Add);
        color0.setSourceRGBBlendFactor(MTLBlendFactor::One);
        color0.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        color0.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        color0.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);

        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&desc)
            .map_err(|e| {
                SurfaceBridgeError::NativeGpu(format!("Metal pipeline creation failed: {e}"))
            })?;

        let count = slot_count.clamp(1, platinum_core::browser::MAX_FRAME_SLOTS);
        let mut slot_surfaces = Vec::with_capacity(count);
        let mut slot_releases = Vec::with_capacity(count);
        for _ in 0..count {
            slot_surfaces.push(None);
            slot_releases.push(None);
        }

        Ok(Self {
            device,
            command_queue,
            texture_cache,
            pipeline,
            slot_surfaces,
            slot_releases: Arc::new(Mutex::new(slot_releases)),
            lease_pool: Arc::new(Mutex::new(FrameLeasePool::new(count))),
        })
    }

    /// Access the synchronized [`FrameLeasePool`] mutex (for generation bumps and inspection).
    #[must_use]
    pub fn lease_pool(&self) -> Arc<Mutex<FrameLeasePool>> {
        self.lease_pool.clone()
    }

    /// Producer upload: acquires a free lease slot, allocates a real `IOSurface`-backed
    /// `CVPixelBuffer` (`kCVPixelFormatType_32BGRA`), copies `bgra_pixels`, and commits
    /// `descriptor` under generation fencing.
    pub fn publish_bgra_frame(
        &mut self,
        descriptor: FrameSurfaceDescriptor,
        bgra_pixels: &[u8],
    ) -> Result<usize, SurfaceBridgeError> {
        descriptor.validate()?;
        if !matches!(
            descriptor.format,
            PixelFormat::Bgra8Premultiplied | PixelFormat::Bgra8Straight
        ) {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "publish_bgra_frame expects BGRA format, got {:?}",
                descriptor.format
            )));
        }

        let backing = IosurfaceBacking::from_bgra_pixels(
            descriptor.physical_width,
            descriptor.physical_height,
            bgra_pixels,
        )?;
        self.publish_zero_copy_iosurface_with_release(descriptor, backing, None)
    }

    /// Zero-copy producer import: publishes an already-adopted cross-process
    /// `IOSurface` (e.g. from Ladybird `HubClient::view_install_backing_stores`
    /// Mach port) directly into `FrameLeasePool` with **0 CPU copies and 0 GPU copies**.
    pub fn publish_zero_copy_iosurface(
        &mut self,
        descriptor: FrameSurfaceDescriptor,
        backing: IosurfaceBacking,
    ) -> Result<usize, SurfaceBridgeError> {
        self.publish_zero_copy_iosurface_with_release(descriptor, backing, None)
    }

    /// Zero-copy producer import with an attached once-only producer release callback
    /// (e.g. `HubBackingStoreLease::release_once`).
    ///
    /// - If validation or generation fencing rejects the frame, `on_producer_release`
    ///   executes immediately so discarded/stale backing stores never leak.
    /// - Any previously superseded slot's release callback fires once its active readers reach 0.
    pub fn publish_zero_copy_iosurface_with_release(
        &mut self,
        descriptor: FrameSurfaceDescriptor,
        backing: IosurfaceBacking,
        mut on_producer_release: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<usize, SurfaceBridgeError> {
        let fire_on_err = |cb: &mut Option<Box<dyn FnOnce() + Send>>| {
            if let Some(f) = cb.take() {
                f();
            }
        };
        if let Err(err) = descriptor.validate() {
            fire_on_err(&mut on_producer_release);
            return Err(SurfaceBridgeError::Contract(err));
        }
        // Ladybird intentionally over-allocates IOSurface backing stores with resize slack
        // (e.g., +256px) and reports the active presented content rect in `descriptor`.
        if backing.width < descriptor.physical_width || backing.height < descriptor.physical_height
        {
            fire_on_err(&mut on_producer_release);
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "zero-copy IOSurface #{} dimensions {}x{} are smaller than presented rect {}x{}",
                backing.iosurface_id,
                backing.width,
                backing.height,
                descriptor.physical_width,
                descriptor.physical_height
            )));
        }

        let mut to_fire = Vec::new();
        let slot_id = {
            // Fixed global lock order: ALWAYS `lease_pool` first, `slot_releases` second (`CON-004`).
            let mut pool = self
                .lease_pool
                .lock()
                .map_err(|_| SurfaceBridgeError::NativeGpu("lease pool mutex poisoned".into()))?;
            let slot_id = match pool.begin_producer_write() {
                Ok(id) => id,
                Err(err) => {
                    drop(pool);
                    fire_on_err(&mut on_producer_release);
                    return Err(SurfaceBridgeError::Contract(err));
                }
            };
            if let Err(err) = pool.commit_producer_frame(slot_id, descriptor) {
                drop(pool);
                fire_on_err(&mut on_producer_release);
                return Err(SurfaceBridgeError::Contract(err));
            }
            self.slot_surfaces[slot_id] = Some(backing);

            let mut releases = self.slot_releases.lock().map_err(|_| {
                SurfaceBridgeError::NativeGpu("slot releases mutex poisoned".into())
            })?;
            for (idx, entry) in releases.iter_mut().enumerate() {
                if idx == slot_id {
                    // Slot `slot_id` has 0 active readers (guaranteed while `pool` remains locked).
                    if let Some(prev_entry) = std::mem::replace(
                        entry,
                        on_producer_release.take().map(SlotProducerRelease::new),
                    ) {
                        to_fire.push(prev_entry);
                    }
                } else if let Some(prev) = entry.as_mut() {
                    prev.release_when_unleased = true;
                    if pool.slot_reader_count(idx) == 0
                        && let Some(done) = entry.take()
                    {
                        to_fire.push(done);
                    }
                }
            }
            slot_id
        };
        // Fire Mach IPC producer releases OUTSIDE both mutexes.
        for mut entry in to_fire {
            entry.fire_once();
        }
        Ok(slot_id)
    }

    /// Publish a [`crate::hub_macos::PresentedHubFrame`] zero-copy into the bridge,
    /// binding its RAII [`crate::hub_macos::HubBackingStoreLease`] strictly to slot
    /// retirement and final GPU reader completion.
    pub fn publish_zero_copy_hub_frame(
        &mut self,
        descriptor: FrameSurfaceDescriptor,
        presented: crate::hub_macos::PresentedHubFrame,
    ) -> Result<usize, SurfaceBridgeError> {
        let (backing, lease) = presented.into_parts();
        self.publish_zero_copy_iosurface_with_release(
            descriptor,
            backing,
            Some(Box::new(move || {
                let _ = lease.release_once();
            })),
        )
    }

    /// Mark `slot_id` so its producer backing-store release fires immediately once all
    /// active GPU/scene readers on that slot release their leases (or immediately if 0).
    pub fn retire_slot_when_unleased(&self, slot_id: usize) {
        let to_fire = {
            // Fixed global lock order: ALWAYS `lease_pool` first, `slot_releases` second!
            let Ok(pool_guard) = self.lease_pool.lock() else {
                return;
            };
            let readers = pool_guard.slot_reader_count(slot_id);
            if let Ok(mut releases) = self.slot_releases.lock()
                && let Some(slot_entry) = releases.get_mut(slot_id)
                && let Some(entry) = slot_entry.as_mut()
            {
                entry.release_when_unleased = true;
                if readers == 0 {
                    slot_entry.take()
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(mut entry) = to_fire {
            entry.fire_once();
        }
    }

    /// Mark every slot in the bridge retired-when-unleased (e.g. on view close or mode switch),
    /// immediately releasing unleased slots and deferring active GPU-sampled slots to their
    /// final [`SurfaceLeaseGuard`] drop (`CON-004`).
    pub fn retire_all_slots_when_unleased(&self) {
        let mut to_fire = Vec::new();
        {
            let Ok(pool_guard) = self.lease_pool.lock() else {
                return;
            };
            let Ok(mut releases) = self.slot_releases.lock() else {
                return;
            };
            for (slot_id, slot_entry) in releases.iter_mut().enumerate() {
                if let Some(entry) = slot_entry.as_mut() {
                    entry.release_when_unleased = true;
                    if pool_guard.slot_reader_count(slot_id) == 0
                        && let Some(done) = slot_entry.take()
                    {
                        to_fire.push(done);
                    }
                }
            }
        }
        for mut entry in to_fire {
            entry.fire_once();
        }
    }

    /// Acquire a reader lease + retained `CVPixelBuffer` + `Send + Sync` RAII
    /// [`SurfaceLeaseGuard`] + exact presented content dimensions (excluding any
    /// Ladybird backing-store resize slack) for direct GPUI `surface(CVPixelBuffer)`
    /// scene presentation (`0 CPU readback copies`).
    ///
    /// Pass `leased.lease_guard.clone()` to GPUI's `Surface::release(...)` so the lease
    /// remains active until the GPU finishes reading every frame that sampled this buffer.
    pub fn acquire_leased_cv_pixel_buffer(
        &self,
        reader: PresentationId,
    ) -> Result<LeasedCvPixelBuffer, SurfaceBridgeError> {
        let (token, descriptor) = {
            let mut pool = self
                .lease_pool
                .lock()
                .map_err(|_| SurfaceBridgeError::NativeGpu("lease pool mutex poisoned".into()))?;
            pool.acquire_reader_lease(reader)?
        };
        let backing = self
            .slot_surfaces
            .get(token.slot_id)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                let _ = release_reader_and_fire_if_retired(
                    &self.lease_pool,
                    &self.slot_releases,
                    token,
                );
                SurfaceBridgeError::NativeGpu(format!(
                    "missing IOSurface backing for slot {}",
                    token.slot_id
                ))
            })?;
        let presented_size_px = (descriptor.physical_width, descriptor.physical_height);
        let backing_size_px = (backing.width, backing.height);
        let pixel_buffer = backing.clone_cv_pixel_buffer();
        let lease_guard = Arc::new(SurfaceLeaseGuard::new(
            self.lease_pool.clone(),
            self.slot_releases.clone(),
            token,
        ));
        Ok(LeasedCvPixelBuffer {
            token,
            descriptor,
            presented_size_px,
            backing_size_px,
            pixel_buffer,
            lease_guard,
        })
    }

    /// Acquire a reader lease + retained `CVPixelBuffer` for direct GPUI `surface(CVPixelBuffer)`
    /// scene presentation (`0 CPU readback copies`). Prefer [`Self::acquire_leased_cv_pixel_buffer`]
    /// when passing an RAII `Surface::release(...)` guard into the renderer.
    pub fn acquire_cv_pixel_buffer_lease(
        &self,
        reader: PresentationId,
    ) -> Result<
        (
            ReaderLeaseToken,
            FrameSurfaceDescriptor,
            CFRetained<CVPixelBuffer>,
        ),
        SurfaceBridgeError,
    > {
        let (token, descriptor) = {
            let mut pool = self
                .lease_pool
                .lock()
                .map_err(|_| SurfaceBridgeError::NativeGpu("lease pool mutex poisoned".into()))?;
            pool.acquire_reader_lease(reader)?
        };
        let backing = self
            .slot_surfaces
            .get(token.slot_id)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                let _ = release_reader_and_fire_if_retired(
                    &self.lease_pool,
                    &self.slot_releases,
                    token,
                );
                SurfaceBridgeError::NativeGpu(format!(
                    "missing IOSurface backing for slot {}",
                    token.slot_id
                ))
            })?;
        Ok((token, descriptor, backing.clone_cv_pixel_buffer()))
    }

    /// Release a previously acquired GPUI scene/reader lease; if this was the final reader
    /// on a retired slot, triggers its producer `release_backing_store` callback once.
    pub fn release_surface_lease(
        &self,
        token: ReaderLeaseToken,
    ) -> Result<usize, SurfaceBridgeError> {
        release_reader_and_fire_if_retired(&self.lease_pool, &self.slot_releases, token)
    }

    /// Sample the latest leased `IOSurface` frame on the real Apple Metal GPU
    /// (`CVMetalTextureCache` -> zero extra GPU texture upload copies), composite
    /// onto an offscreen BGRA8Unorm Metal render target, release the reader lease
    /// inside `MTLCommandBuffer::addCompletedHandler`, and return verified pixels.
    pub fn composite_leased_frame_on_gpu(
        &self,
        reader: PresentationId,
        request: GpuCompositeRequest,
    ) -> Result<GpuCompositeResult, SurfaceBridgeError> {
        let (lease_token, descriptor) = {
            let mut pool = self
                .lease_pool
                .lock()
                .map_err(|_| SurfaceBridgeError::NativeGpu("lease pool mutex poisoned".into()))?;
            pool.acquire_reader_lease(reader)?
        };

        self.composite_with_existing_lease(lease_token, &descriptor, request, true)
    }

    /// Composite a caller-acquired [`ReaderLeaseToken`] on the real Apple Metal GPU.
    /// When `release_on_gpu_completion` is `true`, the lease is released strictly
    /// inside `MTLCommandBuffer::addCompletedHandler` (or immediately on early setup error).
    pub fn composite_with_existing_lease(
        &self,
        lease_token: ReaderLeaseToken,
        descriptor: &FrameSurfaceDescriptor,
        request: GpuCompositeRequest,
        release_on_gpu_completion: bool,
    ) -> Result<GpuCompositeResult, SurfaceBridgeError> {
        // RAII guard ensures `lease_token` is never leaked if any setup step fails before `addCompletedHandler`.
        let auto_release_guard = release_on_gpu_completion.then(|| {
            SurfaceLeaseGuard::new(
                self.lease_pool.clone(),
                self.slot_releases.clone(),
                lease_token,
            )
        });

        if request.target_width == 0
            || request.target_height == 0
            || request.target_width > MAX_SURFACE_DIMENSION
            || request.target_height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions {
                width: request.target_width,
                height: request.target_height,
            }
            .into());
        }

        let backing = self
            .slot_surfaces
            .get(lease_token.slot_id)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                SurfaceBridgeError::NativeGpu(format!(
                    "missing IOSurface backing for slot {}",
                    lease_token.slot_id
                ))
            })?;

        // Bind IOSurface-backed CVPixelBuffer directly as a Metal texture via CVMetalTextureCache.
        let mut raw_cv_tex: *mut CVMetalTexture = ptr::null_mut();
        // SAFETY: Output pointer is writable; pixel buffer is 32BGRA single-plane IOSurface.
        let cv_status = unsafe {
            CVMetalTextureCache::create_texture_from_image(
                None,
                &self.texture_cache,
                backing.pixel_buffer(),
                None,
                MTLPixelFormat::BGRA8Unorm,
                backing.width as usize,
                backing.height as usize,
                0,
                NonNull::from(&mut raw_cv_tex),
            )
        };
        if cv_status != kCVReturnSuccess {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "CVMetalTextureCache::create_texture_from_image failed: {cv_status}"
            )));
        }
        let cv_tex_ptr = NonNull::new(raw_cv_tex).ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("CVMetalTextureCache returned null texture".into())
        })?;
        // SAFETY: Successful create call transferred +1 ownership.
        let cv_texture = unsafe { CFRetained::from_raw(cv_tex_ptr) };
        let src_mtl_tex = CVMetalTextureGetTexture(&cv_texture).ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("CVMetalTextureGetTexture returned None".into())
        })?;

        // Create offscreen BGRA8Unorm render target texture (Shared storage for deterministic readback).
        // SAFETY: Valid non-zero dimensions and BGRA8Unorm format.
        let target_desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                request.target_width as usize,
                request.target_height as usize,
                false,
            )
        };
        target_desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let target_tex = self
            .device
            .newTextureWithDescriptor(&target_desc)
            .ok_or_else(|| {
                SurfaceBridgeError::NativeGpu("newTextureWithDescriptor returned None".into())
            })?;

        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: Attachment 0 is always present on a render pass descriptor.
        let color0 = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color0.setTexture(Some(&target_tex));
        color0.setLoadAction(MTLLoadAction::Clear);
        color0.setStoreAction(MTLStoreAction::Store);
        color0.setClearColor(MTLClearColor {
            red: f64::from(request.background_rgba[0]),
            green: f64::from(request.background_rgba[1]),
            blue: f64::from(request.background_rgba[2]),
            alpha: f64::from(request.background_rgba[3]),
        });

        let command_buffer = self.command_queue.commandBuffer().ok_or_else(|| {
            SurfaceBridgeError::NativeGpu("MTLCommandQueue::commandBuffer returned None".into())
        })?;
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or_else(|| {
                SurfaceBridgeError::NativeGpu("renderCommandEncoderWithDescriptor failed".into())
            })?;

        let uniforms = SurfaceUniforms {
            flip_y: match descriptor.orientation {
                FrameOrientation::TopDown => 0,
                FrameOrientation::BottomUp => 1,
            },
            alpha_mode: match descriptor.alpha {
                AlphaMode::Premultiplied => 0,
                AlphaMode::Straight => 1,
                AlphaMode::Opaque => 2,
            },
            color_space: match descriptor.color_space {
                ColorSpace::Srgb => 0,
                ColorSpace::DisplayP3 => 1,
            },
            corner_radius: request.corner_radius_px,
            target_size: [request.target_width as f32, request.target_height as f32],
            uv_scale: [
                (descriptor.physical_width as f32 / backing.width.max(1) as f32).clamp(0.0, 1.0),
                (descriptor.physical_height as f32 / backing.height.max(1) as f32).clamp(0.0, 1.0),
            ],
        };

        encoder.setRenderPipelineState(&self.pipeline);
        // SAFETY: `uniforms` layout matches `SurfaceUniforms` in MSL; texture slot 0 matches fragment shader.
        unsafe {
            encoder.setVertexBytes_length_atIndex(
                NonNull::from(&uniforms).cast(),
                std::mem::size_of::<SurfaceUniforms>(),
                0,
            );
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(&uniforms).cast(),
                std::mem::size_of::<SurfaceUniforms>(),
                0,
            );
            encoder.setFragmentTexture_atIndex(Some(&src_mtl_tex), 0);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::TriangleStrip, 0, 4);
        }
        encoder.endEncoding();

        // Retain `cv_texture` until GPU completion and release the `FrameLeasePool`
        // reader lease INSIDE Metal's command-buffer completion handler (`TR-PTL-08`).
        // If this was the final reader on a retired slot, fire the producer backing-store
        // release callback right here (strictly once, after GPU sampling finishes!).
        let completed_flag = Arc::new(AtomicBool::new(false));
        let completed_for_block = completed_flag.clone();
        let retained_cv = Mutex::new(Some(cv_texture));
        let guard_for_block = Mutex::new(auto_release_guard);
        let block = RcBlock::new(move |_cb: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
            // Drop CVMetalTexture wrapper only after GPU finishes sampling.
            let _ = retained_cv.lock().map(|mut guard| guard.take());
            if let Ok(mut g) = guard_for_block.lock()
                && let Some(guard) = g.take()
            {
                let _ = guard.release_now();
            }
            completed_for_block.store(true, Ordering::SeqCst);
        });
        // SAFETY: Metal copies the block and invokes it once upon command-buffer completion.
        unsafe {
            command_buffer.addCompletedHandler(RcBlock::as_ptr(&block));
        }
        command_buffer.commit();
        command_buffer.waitUntilCompleted();

        // Read back composited BGRA pixels from the real Metal GPU texture.
        let bytes_per_row = (request.target_width as usize) * 4;
        let mut readback = vec![0u8; bytes_per_row * (request.target_height as usize)];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: request.target_width as usize,
                height: request.target_height as usize,
                depth: 1,
            },
        };
        // SAFETY: `readback` holds `bytes_per_row * target_height` writable bytes matching `region`.
        unsafe {
            target_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(readback.as_mut_ptr())
                    .expect("non-empty readback buffer")
                    .cast(),
                bytes_per_row,
                region,
                0,
            );
        }

        Ok(GpuCompositeResult {
            width: request.target_width,
            height: request.target_height,
            format: descriptor.format,
            alpha: descriptor.alpha,
            orientation: descriptor.orientation,
            color_space: descriptor.color_space,
            gpu_completion_signaled: completed_flag.load(Ordering::SeqCst),
            readback_bgra: readback,
        })
    }
}
