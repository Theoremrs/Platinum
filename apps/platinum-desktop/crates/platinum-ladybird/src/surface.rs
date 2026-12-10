//! Platform-neutral frame import surface contract (`LB-C1`, `TR-PTL-06`–`TR-PTL-09`).
//!
//! - On macOS, [`crate::surface_macos::MetalIosurfaceBridge`] backs this contract
//!   with real `IOSurface` + `CVPixelBuffer` + `CVMetalTextureCache` + Apple Metal
//!   GPU sampling and completion-handler lease release.
//! - On Linux, [`crate::surface_linux::LinuxSharedSurfaceBridge`] backs this
//!   contract with `DMA-BUF` (`LinuxDmaBufHandle`, `DMA_BUF_IOCTL_SYNC`, `sync_file`
//!   fence `poll`) and `memfd` SHM (`mmap`) matching Ladybird's `SharedImage.cpp`.
//! - Platform-neutral descriptors, DRM fourcc/plane/stride validation, and
//!   [`LinuxSurfaceImportCoordinator`] compile and are tested on every host.

use platinum_core::browser::{
    AlphaMode, ColorSpace, FrameGeneration, FrameImportError, FrameLeasePool, FrameOrientation,
    FrameSurfaceDescriptor, FrameTransferTelemetry, MAX_FRAME_SLOTS, MAX_SURFACE_DIMENSION,
    PixelFormat, ProducerState, ReaderLeaseToken,
};
use platinum_core::identity::{
    BrowserPageId, PresentationId, ProcessGeneration, ResizeGeneration, ViewGeneration,
};
use serde::{Deserialize, Serialize};

/// Errors produced by native GPU frame import / compositing bridges.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SurfaceBridgeError {
    #[error("frame contract error: {0}")]
    Contract(#[from] FrameImportError),
    #[error(
        "IOSurface / Metal GPU frame import is unsupported on platform `{platform}`; Linux/other hosts require their own native shared-surface backend"
    )]
    UnsupportedPlatform { platform: &'static str },
    #[error("invalid source pixel buffer length: expected {expected} bytes, got {actual}")]
    InvalidPixelBufferLength { expected: usize, actual: usize },
    #[error("native GPU / CoreVideo error: {0}")]
    NativeGpu(String),
}

/// Decoded BGRA/RGBA frame buffer imported from Ladybird alongside exact metadata.
#[derive(Debug, Clone)]
pub struct ImportedRgbaFrame {
    pub descriptor: FrameSurfaceDescriptor,
    /// Raw BGRA8888 pixels (4 bytes/pixel, `physical_width * physical_height * 4`).
    pub bgra_pixels: Vec<u8>,
}

/// Request to composite an imported IOSurface frame through the generalized
/// Metal shader onto an offscreen BGRA render target for GPUI/verification.
#[derive(Debug, Clone, Copy)]
pub struct GpuCompositeRequest {
    pub target_width: u32,
    pub target_height: u32,
    pub corner_radius_px: f32,
    /// Background clear color `[r, g, b, a]` in normalized `0.0..=1.0`.
    pub background_rgba: [f32; 4],
}

/// Result of a real GPU composite pass, carrying exact RGBA readback pixels,
/// verified format/orientation/alpha/color metadata, and whether the GPU
/// completion handler actually executed and released the frame lease.
#[derive(Debug, Clone)]
pub struct GpuCompositeResult {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub alpha: AlphaMode,
    pub orientation: FrameOrientation,
    pub color_space: ColorSpace,
    pub gpu_completion_signaled: bool,
    /// Readback BGRA8888 pixels from the Metal render target (`width * height * 4`).
    pub readback_bgra: Vec<u8>,
}

/// Explicit non-macOS platform guard (`TR-PTL-09`).
pub fn ensure_macos_iosurface_supported() -> Result<(), SurfaceBridgeError> {
    #[cfg(target_os = "macos")]
    {
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(SurfaceBridgeError::UnsupportedPlatform {
            platform: std::env::consts::OS,
        })
    }
}

/// Decode a PNG image (e.g., from Ladybird's renderer) into tight BGRA8888 bytes,
/// returning `(width, height, bgra_bytes, decode_us)`.
pub fn decode_png_to_bgra(
    png_bytes: &[u8],
) -> Result<(u32, u32, Vec<u8>, u64), SurfaceBridgeError> {
    let start = std::time::Instant::now();
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    // Validate IHDR dimensions immediately before scanning ancillary/IDAT chunks or allocating buffers.
    {
        let hdr = decoder
            .read_header_info()
            .map_err(|e| SurfaceBridgeError::NativeGpu(format!("png IHDR decode failed: {e}")))?;
        if hdr.width == 0
            || hdr.height == 0
            || hdr.width > MAX_SURFACE_DIMENSION
            || hdr.height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions {
                width: hdr.width,
                height: hdr.height,
            }
            .into());
        }
    }
    // Normalize 16-bit and palette/sub-byte images to 8-bit channels cleanly.
    decoder.set_transformations(png::Transformations::STRIP_16 | png::Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|e| SurfaceBridgeError::NativeGpu(format!("png header decode failed: {e}")))?;
    let output_len = reader
        .output_buffer_size()
        .ok_or_else(|| SurfaceBridgeError::NativeGpu("png output buffer size overflow".into()))?;
    let mut buf = vec![0u8; output_len];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| SurfaceBridgeError::NativeGpu(format!("png frame decode failed: {e}")))?;
    if info.width == 0
        || info.height == 0
        || info.width > MAX_SURFACE_DIMENSION
        || info.height > MAX_SURFACE_DIMENSION
    {
        return Err(FrameImportError::InvalidDimensions {
            width: info.width,
            height: info.height,
        }
        .into());
    }
    let bytes = &buf[..info.buffer_size()];
    let pixel_count = (info.width as usize) * (info.height as usize);
    let mut bgra = Vec::with_capacity(pixel_count * 4);

    match info.color_type {
        png::ColorType::Rgba => {
            for px in bytes.as_chunks::<4>().0 {
                // Convert RGBA straight -> BGRA premultiplied
                let a = u16::from(px[3]);
                let r = ((u16::from(px[0]) * a + 127) / 255) as u8;
                let g = ((u16::from(px[1]) * a + 127) / 255) as u8;
                let b = ((u16::from(px[2]) * a + 127) / 255) as u8;
                bgra.extend_from_slice(&[b, g, r, px[3]]);
            }
        }
        png::ColorType::Rgb => {
            for px in bytes.as_chunks::<3>().0 {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in bytes.as_chunks::<2>().0 {
                let a = u16::from(px[1]);
                let v = ((u16::from(px[0]) * a + 127) / 255) as u8;
                bgra.extend_from_slice(&[v, v, v, px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &v in bytes {
                bgra.extend_from_slice(&[v, v, v, 255]);
            }
        }
        other => {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "unsupported PNG color type: {other:?}"
            )));
        }
    }

    let decode_us = start.elapsed().as_micros() as u64;
    Ok((info.width, info.height, bgra, decode_us))
}

// ---------------------------------------------------------------------------
// Linux DMA-BUF & memfd SHM platform-neutral contracts (Ladybird SharedImage)
// ---------------------------------------------------------------------------

/// `DRM_FORMAT_ARGB8888` (`'A','R','2','4'`) — 32-bit BGRA in little-endian memory.
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
/// `DRM_FORMAT_XRGB8888` (`'X','R','2','4'`) — 32-bit BGRX (opaque) in little-endian memory.
pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
/// `DRM_FORMAT_NV12` (`'N','V','1','2'`) — bi-planar 4:2:0 Y + interleaved UV.
pub const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
/// `DRM_FORMAT_MOD_LINEAR` — linear pitch layout.
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID` — implicit/unspecified tiling modifier.
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// Explicit non-Linux platform guard for Linux DMA-BUF / `memfd` runtime operations.
pub fn ensure_linux_shared_surface_supported() -> Result<(), SurfaceBridgeError> {
    #[cfg(target_os = "linux")]
    {
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(SurfaceBridgeError::UnsupportedPlatform {
            platform: std::env::consts::OS,
        })
    }
}

/// One memory plane inside a Linux `DMA-BUF` handle (mirrors Ladybird `LinuxDmaBufHandle::Plane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxDmaBufPlane {
    /// Index into the companion FD array (`objects`).
    pub object_index: u32,
    /// Byte offset from the start of `objects[object_index]`.
    pub offset: u32,
    /// Row stride in bytes (`>= width * bytes_per_pixel` for linear planes).
    pub pitch: u32,
}

/// Platform-neutral metadata describing a Linux `DMA-BUF` backing store from Ladybird
/// (`Libraries/LibGfx/SharedImage.cpp`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinuxDmaBufDescriptor {
    pub width: u32,
    pub height: u32,
    pub drm_format: u32,
    pub modifier: u64,
    pub object_count: usize,
    pub planes: Vec<LinuxDmaBufPlane>,
    pub alpha: AlphaMode,
    pub orientation: FrameOrientation,
    pub color_space: ColorSpace,
    pub device_scale: f32,
}

impl LinuxDmaBufDescriptor {
    /// Validate dimensions, DRM fourcc, plane count, stride bounds, and alpha compatibility,
    /// returning the mapped bounded SDR [`PixelFormat`].
    pub fn validate(&self) -> Result<PixelFormat, SurfaceBridgeError> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_SURFACE_DIMENSION
            || self.height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions {
                width: self.width,
                height: self.height,
            }
            .into());
        }
        if !self.device_scale.is_finite() || self.device_scale <= 0.0 || self.device_scale > 8.0 {
            return Err(FrameImportError::InvalidScale.into());
        }
        if self.object_count == 0 {
            return Err(SurfaceBridgeError::NativeGpu(
                "DMA-BUF descriptor must reference at least one backing FD object".into(),
            ));
        }

        let (format, expected_planes) = match (self.drm_format, self.alpha) {
            (DRM_FORMAT_ARGB8888, AlphaMode::Premultiplied) => (PixelFormat::Bgra8Premultiplied, 1),
            (DRM_FORMAT_ARGB8888, AlphaMode::Straight) => (PixelFormat::Bgra8Straight, 1),
            (DRM_FORMAT_ARGB8888, AlphaMode::Opaque) => (PixelFormat::Bgra8Premultiplied, 1),
            (DRM_FORMAT_XRGB8888, AlphaMode::Opaque) => (PixelFormat::Bgra8Premultiplied, 1),
            (DRM_FORMAT_XRGB8888, other) => {
                return Err(FrameImportError::IncompatibleFormatAlpha {
                    format: PixelFormat::Bgra8Premultiplied,
                    alpha: other,
                }
                .into());
            }
            (DRM_FORMAT_NV12, AlphaMode::Opaque) => (PixelFormat::Nv12BiPlanar, 2),
            (DRM_FORMAT_NV12, other) => {
                return Err(FrameImportError::IncompatibleFormatAlpha {
                    format: PixelFormat::Nv12BiPlanar,
                    alpha: other,
                }
                .into());
            }
            (unknown, _) => {
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "unsupported Linux DRM fourcc 0x{unknown:08x}; bounded SDR supports AR24, XR24, NV12"
                )));
            }
        };

        if self.planes.len() != expected_planes {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "DRM format 0x{:08x} requires {expected_planes} plane(s), got {}",
                self.drm_format,
                self.planes.len()
            )));
        }

        for (plane_idx, plane) in self.planes.iter().enumerate() {
            if (plane.object_index as usize) >= self.object_count {
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "DMA-BUF plane {plane_idx} references object_index {} >= object_count {}",
                    plane.object_index, self.object_count
                )));
            }
            let min_pitch: u64 = match format {
                PixelFormat::Bgra8Premultiplied | PixelFormat::Bgra8Straight => {
                    u64::from(self.width) * 4
                }
                PixelFormat::Nv12BiPlanar => u64::from(self.width),
            };
            let plane_rows: u64 = match (format, plane_idx) {
                (PixelFormat::Nv12BiPlanar, 1) => u64::from(self.height).div_ceil(2),
                _ => u64::from(self.height),
            };
            if u64::from(plane.pitch) < min_pitch {
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "DMA-BUF plane {plane_idx} pitch {} < minimum row bytes {min_pitch}",
                    plane.pitch
                )));
            }
            let _end_byte =
                u64::from(plane.offset)
                    .checked_add(u64::from(plane.pitch).checked_mul(plane_rows).ok_or_else(
                        || SurfaceBridgeError::NativeGpu("DMA-BUF plane byte size overflow".into()),
                    )?)
                    .ok_or_else(|| {
                        SurfaceBridgeError::NativeGpu("DMA-BUF plane offset+size overflow".into())
                    })?;
        }

        Ok(format)
    }

    /// Convert a validated `DMA-BUF` descriptor into a canonical [`FrameSurfaceDescriptor`]
    /// with truthful zero-copy telemetry (`cpu_copies = 0`, `gpu_copies = 0`).
    pub fn to_frame_descriptor(
        &self,
        page_id: BrowserPageId,
        generation: FrameGeneration,
        producer_state: ProducerState,
    ) -> Result<FrameSurfaceDescriptor, SurfaceBridgeError> {
        let format = self.validate()?;
        let desc = FrameSurfaceDescriptor {
            page_id,
            format,
            alpha: self.alpha,
            orientation: self.orientation,
            color_space: self.color_space,
            physical_width: self.width,
            physical_height: self.height,
            device_scale: self.device_scale,
            generation,
            producer_state,
            telemetry: FrameTransferTelemetry {
                cpu_copies: 0,
                gpu_copies: 0,
                bytes_transferred: 0,
                decode_us: 0,
            },
        };
        desc.validate()?;
        Ok(desc)
    }
}

/// Platform-neutral metadata describing a Linux `memfd` shared-memory backing store
/// (Ladybird `ShareableBitmap` SHM fallback when GPU `DMA-BUF` export is unavailable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinuxShmDescriptor {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub byte_len: usize,
    pub format: PixelFormat,
    pub alpha: AlphaMode,
    pub orientation: FrameOrientation,
    pub color_space: ColorSpace,
    pub device_scale: f32,
}

impl LinuxShmDescriptor {
    /// Validate SHM backing dimensions, row stride, and total mapped byte length.
    pub fn validate(&self) -> Result<(), SurfaceBridgeError> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_SURFACE_DIMENSION
            || self.height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions {
                width: self.width,
                height: self.height,
            }
            .into());
        }
        if !self.device_scale.is_finite() || self.device_scale <= 0.0 || self.device_scale > 8.0 {
            return Err(FrameImportError::InvalidScale.into());
        }
        if self.format == PixelFormat::Nv12BiPlanar {
            return Err(SurfaceBridgeError::NativeGpu(
                "memfd SHM fallback requires single-plane 32-bit BGRA; use DMA-BUF for NV12".into(),
            ));
        }
        let min_stride = u64::from(self.width) * 4;
        if u64::from(self.stride_bytes) < min_stride {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "memfd SHM stride {} < minimum row bytes {min_stride}",
                self.stride_bytes
            )));
        }
        let required = (self.stride_bytes as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| {
                SurfaceBridgeError::NativeGpu("memfd SHM byte length overflow".into())
            })?;
        if self.byte_len < required {
            return Err(SurfaceBridgeError::InvalidPixelBufferLength {
                expected: required,
                actual: self.byte_len,
            });
        }
        Ok(())
    }

    /// Convert a validated `memfd` SHM descriptor into a canonical [`FrameSurfaceDescriptor`].
    pub fn to_frame_descriptor(
        &self,
        page_id: BrowserPageId,
        generation: FrameGeneration,
        producer_state: ProducerState,
        cpu_copies: u32,
        gpu_copies: u32,
    ) -> Result<FrameSurfaceDescriptor, SurfaceBridgeError> {
        self.validate()?;
        let desc = FrameSurfaceDescriptor {
            page_id,
            format: self.format,
            alpha: self.alpha,
            orientation: self.orientation,
            color_space: self.color_space,
            physical_width: self.width,
            physical_height: self.height,
            device_scale: self.device_scale,
            generation,
            producer_state,
            telemetry: FrameTransferTelemetry {
                cpu_copies,
                gpu_copies,
                bytes_transferred: self.byte_len as u64,
                decode_us: 0,
            },
        };
        desc.validate()?;
        Ok(desc)
    }
}

/// Transport backing type selected for one Linux shared-surface frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LinuxSurfaceTransport {
    DmaBuf(LinuxDmaBufDescriptor),
    MemfdShm(LinuxShmDescriptor),
}

/// Platform-neutral slot lease and generation-fence coordinator for Linux
/// `DMA-BUF` / `memfd` frame imports (`LB-C1`, `TR-PTL-06`–`TR-PTL-09`).
///
/// Enforces bounded [`MAX_FRAME_SLOTS`] recycling, rejects stale view/process/resize
/// generations, and prevents producer overwrites while any GPU reader lease is active.
pub struct LinuxSurfaceImportCoordinator {
    page_id: BrowserPageId,
    lease_pool: FrameLeasePool,
    transports: [Option<LinuxSurfaceTransport>; MAX_FRAME_SLOTS],
}

impl LinuxSurfaceImportCoordinator {
    /// Create a coordinator for `page_id`.
    #[must_use]
    pub fn new(page_id: BrowserPageId) -> Self {
        Self {
            page_id,
            lease_pool: FrameLeasePool::new(MAX_FRAME_SLOTS),
            transports: std::array::from_fn(|_| None),
        }
    }

    /// Borrow the underlying [`FrameLeasePool`] for telemetry/generation inspection.
    #[must_use]
    pub fn lease_pool(&self) -> &FrameLeasePool {
        &self.lease_pool
    }

    /// Bump the expected resize generation fence (invalidating stale in-flight frames).
    pub fn bump_resize_generation(&mut self) -> ResizeGeneration {
        self.lease_pool.bump_resize_generation()
    }

    /// Bump the expected process generation fence (on browser crash/relaunch).
    pub fn bump_process_generation(&mut self) -> ProcessGeneration {
        self.lease_pool.bump_process_generation()
    }

    /// Bump the expected view generation fence (on remount/detach).
    pub fn bump_view_generation(&mut self) -> ViewGeneration {
        self.lease_pool.bump_view_generation()
    }

    /// Publish a validated Linux `DMA-BUF` or `memfd` frame into an unleased ring slot.
    pub fn publish_transport(
        &mut self,
        transport: LinuxSurfaceTransport,
        generation: FrameGeneration,
    ) -> Result<usize, SurfaceBridgeError> {
        let desc = match &transport {
            LinuxSurfaceTransport::DmaBuf(dmabuf) => dmabuf.to_frame_descriptor(
                self.page_id.clone(),
                generation,
                ProducerState::Ready,
            )?,
            LinuxSurfaceTransport::MemfdShm(shm) => shm.to_frame_descriptor(
                self.page_id.clone(),
                generation,
                ProducerState::Ready,
                0,
                1,
            )?,
        };
        let slot = self.lease_pool.begin_producer_write()?;
        self.lease_pool.commit_producer_frame(slot, desc)?;
        self.transports[slot] = Some(transport);
        Ok(slot)
    }

    /// Acquire a multi-reader GPU sampling lease on the latest ready frame.
    pub fn acquire_latest_lease(
        &mut self,
        reader_presentation: PresentationId,
    ) -> Result<
        (
            ReaderLeaseToken,
            &LinuxSurfaceTransport,
            FrameSurfaceDescriptor,
        ),
        SurfaceBridgeError,
    > {
        let (token, desc) = self.lease_pool.acquire_reader_lease(reader_presentation)?;
        let transport = self.transports[token.slot_id]
            .as_ref()
            .ok_or(FrameImportError::NoReadyFrame)?;
        Ok((token, transport, desc))
    }

    /// Release a GPU completion lease so its slot may be recycled once all readers finish.
    pub fn release_lease(&mut self, token: ReaderLeaseToken) -> Result<(), SurfaceBridgeError> {
        self.lease_pool.release_reader_lease(token)?;
        Ok(())
    }
}

#[cfg(test)]
mod linux_contract_tests {
    use super::*;
    use platinum_core::identity::{ProcessGeneration, ResizeGeneration, ViewGeneration};

    fn frame_gen(view: u64, proc: u64, resize: u64, seq: u64) -> FrameGeneration {
        FrameGeneration {
            view_generation: ViewGeneration(view),
            process_generation: ProcessGeneration(proc),
            resize_generation: ResizeGeneration(resize),
            frame_seq: seq,
        }
    }

    #[test]
    fn dmabuf_argb8888_xrgb8888_and_nv12_validate_zero_copy() {
        let argb = LinuxDmaBufDescriptor {
            width: 1280,
            height: 720,
            drm_format: DRM_FORMAT_ARGB8888,
            modifier: DRM_FORMAT_MOD_LINEAR,
            object_count: 1,
            planes: vec![LinuxDmaBufPlane {
                object_index: 0,
                offset: 0,
                pitch: 1280 * 4 + 64,
            }],
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            device_scale: 2.0,
        };
        let frame = argb
            .to_frame_descriptor(
                BrowserPageId::new("page-linux-1"),
                frame_gen(1, 1, 1, 1),
                ProducerState::Ready,
            )
            .expect("valid ARGB8888 DMA-BUF");
        assert_eq!(frame.format, PixelFormat::Bgra8Premultiplied);
        assert_eq!(frame.telemetry.cpu_copies, 0);
        assert_eq!(frame.telemetry.gpu_copies, 0);

        let xrgb = LinuxDmaBufDescriptor {
            drm_format: DRM_FORMAT_XRGB8888,
            alpha: AlphaMode::Opaque,
            ..argb
        };
        assert_eq!(
            xrgb.validate().expect("valid XRGB8888"),
            PixelFormat::Bgra8Premultiplied
        );

        let nv12 = LinuxDmaBufDescriptor {
            width: 1920,
            height: 1080,
            drm_format: DRM_FORMAT_NV12,
            modifier: DRM_FORMAT_MOD_INVALID,
            object_count: 1,
            planes: vec![
                LinuxDmaBufPlane {
                    object_index: 0,
                    offset: 0,
                    pitch: 1920,
                },
                LinuxDmaBufPlane {
                    object_index: 0,
                    offset: 1920 * 1080,
                    pitch: 1920,
                },
            ],
            alpha: AlphaMode::Opaque,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            device_scale: 1.0,
        };
        assert_eq!(
            nv12.validate().expect("valid NV12"),
            PixelFormat::Nv12BiPlanar
        );
    }

    #[test]
    fn dmabuf_rejects_understrided_planes_unknown_fourcc_and_bad_object_index() {
        let understrided = LinuxDmaBufDescriptor {
            width: 640,
            height: 480,
            drm_format: DRM_FORMAT_ARGB8888,
            modifier: DRM_FORMAT_MOD_LINEAR,
            object_count: 1,
            planes: vec![LinuxDmaBufPlane {
                object_index: 0,
                offset: 0,
                pitch: 640 * 2,
            }],
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            device_scale: 1.0,
        };
        assert!(understrided.validate().is_err());

        let bad_obj = LinuxDmaBufDescriptor {
            planes: vec![LinuxDmaBufPlane {
                object_index: 2,
                offset: 0,
                pitch: 640 * 4,
            }],
            ..understrided
        };
        assert!(bad_obj.validate().is_err());

        let bad_fourcc = LinuxDmaBufDescriptor {
            drm_format: u32::from_le_bytes(*b"RGBA"),
            planes: vec![LinuxDmaBufPlane {
                object_index: 0,
                offset: 0,
                pitch: 640 * 4,
            }],
            ..understrided
        };
        assert!(bad_fourcc.validate().is_err());
    }

    #[test]
    fn shm_validates_stride_and_length_bounds() {
        let valid = LinuxShmDescriptor {
            width: 320,
            height: 200,
            stride_bytes: 320 * 4 + 32,
            byte_len: (320 * 4 + 32) * 200,
            format: PixelFormat::Bgra8Premultiplied,
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            device_scale: 1.0,
        };
        assert!(valid.validate().is_ok());

        let too_short = LinuxShmDescriptor {
            byte_len: valid.byte_len - 1,
            ..valid
        };
        assert!(matches!(
            too_short.validate(),
            Err(SurfaceBridgeError::InvalidPixelBufferLength { .. })
        ));
    }

    #[test]
    fn linux_coordinator_enforces_generation_fences_and_multi_reader_lease_exclusion() {
        let mut coord = LinuxSurfaceImportCoordinator::new(BrowserPageId::new("page-linux-2"));
        let dmabuf = LinuxSurfaceTransport::DmaBuf(LinuxDmaBufDescriptor {
            width: 800,
            height: 600,
            drm_format: DRM_FORMAT_ARGB8888,
            modifier: DRM_FORMAT_MOD_LINEAR,
            object_count: 1,
            planes: vec![LinuxDmaBufPlane {
                object_index: 0,
                offset: 0,
                pitch: 800 * 4,
            }],
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            device_scale: 1.0,
        });

        // Advance to resize gen 2; stale resize gen 1 must be rejected.
        let bumped = coord.bump_resize_generation();
        assert_eq!(bumped, ResizeGeneration(2));
        assert!(matches!(
            coord.publish_transport(dmabuf.clone(), frame_gen(1, 1, 1, 1)),
            Err(SurfaceBridgeError::Contract(
                FrameImportError::StaleGeneration { .. }
            ))
        ));

        // Publish and pin all MAX_FRAME_SLOTS slots with active GPU reader leases.
        let mut tokens = Vec::new();
        for seq in 1..=(MAX_FRAME_SLOTS as u64) {
            coord
                .publish_transport(dmabuf.clone(), frame_gen(1, 1, 2, seq))
                .expect("publish frame into free slot");
            let (tok, _t, desc) = coord
                .acquire_latest_lease(PresentationId::new(format!("linux-viewport-{seq}")))
                .expect("acquire lease");
            assert_eq!(desc.generation.frame_seq, seq);
            tokens.push(tok);
        }

        // Next publish MUST fail with AllSlotsLeased until a GPU completion lease is released.
        assert!(matches!(
            coord.publish_transport(dmabuf.clone(), frame_gen(1, 1, 2, 99)),
            Err(SurfaceBridgeError::Contract(
                FrameImportError::AllSlotsLeased
            ))
        ));

        // Release one lease -> slot recycles cleanly!
        coord
            .release_lease(tokens.remove(0))
            .expect("release lease");
        coord
            .publish_transport(dmabuf, frame_gen(1, 1, 2, 99))
            .expect("publish into recycled slot");
    }

    #[test]
    fn decode_png_rejects_oversized_header_before_alloc_and_handles_16bit_rgba() {
        let mut oversized_png = Vec::new();
        {
            let mut enc = png::Encoder::new(
                &mut oversized_png,
                MAX_SURFACE_DIMENSION + 100,
                MAX_SURFACE_DIMENSION + 100,
            );
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().expect("header");
            // Tiny 1-pixel bogus payload or drop before full image: dimension validation MUST reject IHDR first!
            let _ = writer.write_image_data(&[0; 4]);
        }
        assert!(
            matches!(
                decode_png_to_bgra(&oversized_png),
                Err(SurfaceBridgeError::Contract(
                    FrameImportError::InvalidDimensions { .. }
                ))
            ),
            "oversized PNG IHDR must be rejected with InvalidDimensions before frame buffer allocation"
        );

        let mut png16 = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png16, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut writer = enc.write_header().expect("16-bit header");
            // 4 pixels of 16-bit big-endian RGBA pure red: R=0xFFFF, G=0, B=0, A=0xFFFF
            let px16 = [0xFFu8, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF];
            let mut raw = Vec::with_capacity(32);
            for _ in 0..4 {
                raw.extend_from_slice(&px16);
            }
            writer.write_image_data(&raw).expect("write 16-bit rgba");
        }
        let (w, h, bgra, _) = decode_png_to_bgra(&png16).expect("decode 16-bit PNG");
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            bgra.len(),
            16,
            "16-bit PNG must strip to 8-bit BGRA (4 bytes/px)"
        );
        assert_eq!(&bgra[0..4], &[0, 0, 255, 255]);
    }
}
