//! Platform-neutral frame import surface contract (`LB-C1`, `TR-PTL-06`–`TR-PTL-09`).
//!
//! On macOS, [`crate::surface_macos::MetalIosurfaceBridge`] backs this contract
//! with real `IOSurface` + `CVPixelBuffer` + `CVMetalTextureCache` + Apple Metal
//! GPU sampling and completion-handler lease release.
//! On non-macOS platforms, IOSurface calls fail explicitly with
//! [`SurfaceBridgeError::UnsupportedPlatform`] rather than shipping a mock.

use platinum_core::browser::{
    AlphaMode, ColorSpace, FrameImportError, FrameOrientation, FrameSurfaceDescriptor, PixelFormat,
};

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
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| SurfaceBridgeError::NativeGpu(format!("png header decode failed: {e}")))?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| SurfaceBridgeError::NativeGpu(format!("png frame decode failed: {e}")))?;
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
