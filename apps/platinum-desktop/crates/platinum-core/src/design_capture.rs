//! A screenshot the Design Lab analyzes or sends to Theorem (closeout step 6).
//!
//! The order of the checks is the point. A file's size is checked before it is read, and a
//! PNG's header before its pixels are decoded, so an oversized capture is refused before it
//! costs memory. A selection is cropped here, so pixels outside it never leave this Mac. What
//! leaves is re-encoded from pixels alone, which drops the file's metadata chunks.

use std::io::Cursor;

use crate::design::dl;

/// The Pattern Language service's limit on a capture's base64 text.
pub const SERVICE_MAX_BASE64: usize = 24 * 1024 * 1024;

/// The largest PNG the Lab reads or sends: the most bytes whose base64 fits the service.
pub const MAX_CAPTURE_BYTES: u64 = (SERVICE_MAX_BASE64 / 4 * 3) as u64;

/// The most pixels the Lab decodes: the design language's raster limit.
pub const MAX_CAPTURE_PIXELS: u64 = dl::raster::MAX_PIXELS;

/// A capture's size in its own pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureSize {
    pub width: u32,
    pub height: u32,
}

/// A rectangle of a capture, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CaptureRect {
    /// The whole capture.
    pub fn whole(size: CaptureSize) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        }
    }

    /// The rectangle two corners span, in capture pixels, widened to whole pixels and
    /// clamped to the capture. `None` when it holds no pixel, as a click without a drag does.
    pub fn spanning(a: (f64, f64), b: (f64, f64), size: CaptureSize) -> Option<Self> {
        let span = |p: f64, q: f64, limit: u32| {
            let limit = f64::from(limit);
            let lo = p.min(q).floor().clamp(0.0, limit);
            let hi = p.max(q).ceil().clamp(0.0, limit);
            // Clamped to a u32 limit, so the casts are exact.
            (hi > lo).then_some((lo as u32, (hi - lo) as u32))
        };
        let (x, width) = span(a.0, b.0, size.width)?;
        let (y, height) = span(a.1, b.1, size.height)?;
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// Whether this is the whole capture.
    pub fn covers(&self, size: CaptureSize) -> bool {
        *self == Self::whole(size)
    }

    /// Whether every pixel of this rectangle lies in the capture.
    pub fn fits(&self, size: CaptureSize) -> bool {
        self.width > 0
            && self.height > 0
            && u64::from(self.x) + u64::from(self.width) <= u64::from(size.width)
            && u64::from(self.y) + u64::from(self.height) <= u64::from(size.height)
    }
}

/// Why the Lab will not read or send a capture.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureRefusal {
    #[error("The image is {bytes} bytes; the Lab reads images up to {limit} bytes.")]
    TooLarge { bytes: u64, limit: u64 },
    #[error(
        "The selection is {bytes} bytes once encoded; Theorem accepts up to {limit}. Select a smaller area."
    )]
    UploadTooLarge { bytes: u64, limit: u64 },
    #[error("The file is not a PNG the Lab can read ({0}).")]
    NotPng(String),
    #[error("The image is {width} × {height} pixels; the Lab reads images up to {limit} pixels.")]
    TooManyPixels { width: u32, height: u32, limit: u64 },
    #[error("The selection {}×{} at ({}, {}) is outside the {} × {} image.", rect.width, rect.height, rect.x, rect.y, size.width, size.height)]
    SelectionOutside {
        rect: CaptureRect,
        size: CaptureSize,
    },
    #[error("The selection could not be encoded ({0}).")]
    Encode(String),
}

/// Refuse a file larger than the Lab reads, before any of it is read.
pub fn check_file_size(bytes: u64) -> Result<(), CaptureRefusal> {
    if bytes > MAX_CAPTURE_BYTES {
        return Err(CaptureRefusal::TooLarge {
            bytes,
            limit: MAX_CAPTURE_BYTES,
        });
    }
    Ok(())
}

/// A capture's size, read from its PNG header alone: the byte limit first, then the
/// signature and header chunk, then the pixel limit. No pixel is decoded.
pub fn probe_png(bytes: &[u8]) -> Result<CaptureSize, CaptureRefusal> {
    check_file_size(bytes.len() as u64)?;
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    let info = decoder
        .read_header_info()
        .map_err(|err| CaptureRefusal::NotPng(err.to_string()))?;
    let (width, height) = (info.width, info.height);
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_CAPTURE_PIXELS {
        return Err(CaptureRefusal::TooManyPixels {
            width,
            height,
            limit: MAX_CAPTURE_PIXELS,
        });
    }
    Ok(CaptureSize { width, height })
}

/// The pixels the Lab sends for a selection, and where they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CroppedCapture {
    /// The selection re-encoded as a PNG of pixels only: the bytes transferred.
    pub png: Vec<u8>,
    /// The selection, in the source capture's pixels.
    pub rect: CaptureRect,
    pub source: CaptureSize,
    /// Content id of the whole file the selection was cut from.
    pub source_id: String,
    /// Content id of `png`.
    pub upload_id: String,
}

/// Cut `rect` out of a PNG capture and re-encode it, checking the header before decoding
/// and the result against the service limit.
pub fn crop_png(bytes: &[u8], rect: CaptureRect) -> Result<CroppedCapture, CaptureRefusal> {
    let source = probe_png(bytes)?;
    if !rect.fits(source) {
        return Err(CaptureRefusal::SelectionOutside { rect, size: source });
    }
    let image = dl::raster::Image::from_png(bytes)
        .map_err(|err| CaptureRefusal::NotPng(err.to_string()))?;
    let stride = image.width as usize * 4;
    let row = rect.width as usize * 4;
    let mut rgba = Vec::with_capacity(row * rect.height as usize);
    for y in rect.y..rect.y + rect.height {
        let start = y as usize * stride + rect.x as usize * 4;
        rgba.extend_from_slice(&image.rgba[start..start + row]);
    }
    drop(image);
    let png = dl::raster::Image {
        width: rect.width,
        height: rect.height,
        rgba,
    }
    .to_png()
    .map_err(|err| CaptureRefusal::Encode(err.to_string()))?;
    if png.len() as u64 > MAX_CAPTURE_BYTES {
        return Err(CaptureRefusal::UploadTooLarge {
            bytes: png.len() as u64,
            limit: MAX_CAPTURE_BYTES,
        });
    }
    Ok(CroppedCapture {
        upload_id: dl::canonical::content_id_of_bytes(&png),
        source_id: dl::canonical::content_id_of_bytes(bytes),
        png,
        rect,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: [u8; 4] = [200, 30, 40, 255];
    const RIGHT: [u8; 4] = [20, 40, 220, 255];

    /// A capture whose left half is one color and right half another.
    fn two_tone(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = Vec::new();
        for _ in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(if x < width / 2 { &LEFT } else { &RIGHT });
            }
        }
        dl::raster::Image {
            width,
            height,
            rgba,
        }
        .to_png()
        .unwrap()
    }

    /// A PNG whose header claims `width` × `height` and which holds no pixel data.
    fn header_only(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let writer = encoder.write_header().unwrap();
            drop(writer);
        }
        out
    }

    #[test]
    fn the_file_size_limit_is_what_the_service_accepts() {
        assert_eq!(check_file_size(MAX_CAPTURE_BYTES), Ok(()));
        assert_eq!(
            check_file_size(MAX_CAPTURE_BYTES + 1),
            Err(CaptureRefusal::TooLarge {
                bytes: MAX_CAPTURE_BYTES + 1,
                limit: MAX_CAPTURE_BYTES
            })
        );
        let base64_len = (MAX_CAPTURE_BYTES as usize).div_ceil(3) * 4;
        assert!(base64_len <= SERVICE_MAX_BASE64);
    }

    #[test]
    fn the_probe_reads_the_header_without_decoding_pixels() {
        assert_eq!(
            probe_png(&two_tone(8, 4)),
            Ok(CaptureSize {
                width: 8,
                height: 4
            })
        );
        // The header claims more pixels than the Lab decodes, and no pixel data follows:
        // a probe that decoded would fail on the missing data instead.
        assert_eq!(
            probe_png(&header_only(5000, 5000)),
            Err(CaptureRefusal::TooManyPixels {
                width: 5000,
                height: 5000,
                limit: MAX_CAPTURE_PIXELS
            })
        );
        // Control: a small header with no pixel data probes, though it cannot be decoded.
        assert_eq!(
            probe_png(&header_only(2, 2)),
            Ok(CaptureSize {
                width: 2,
                height: 2
            })
        );
        assert!(dl::raster::Image::from_png(&header_only(2, 2)).is_err());
        assert!(matches!(
            probe_png(b"not a png at all"),
            Err(CaptureRefusal::NotPng(_))
        ));
    }

    #[test]
    fn a_crop_keeps_only_the_selected_pixels_and_records_where_they_came_from() {
        let source = two_tone(8, 4);
        let rect = CaptureRect {
            x: 1,
            y: 1,
            width: 3,
            height: 2,
        };
        let crop = crop_png(&source, rect).unwrap();
        let kept = dl::raster::Image::from_png(&crop.png).unwrap();
        assert_eq!((kept.width, kept.height), (3, 2));
        assert!(kept.rgba.as_chunks::<4>().0.iter().all(|px| *px == LEFT));
        assert_eq!(crop.rect, rect);
        assert_eq!(
            crop.source,
            CaptureSize {
                width: 8,
                height: 4
            }
        );
        assert_eq!(crop.source_id, dl::canonical::content_id_of_bytes(&source));
        assert_eq!(
            crop.upload_id,
            dl::canonical::content_id_of_bytes(&crop.png)
        );
    }

    #[test]
    fn the_whole_capture_is_re_encoded_from_its_pixels() {
        let source = two_tone(8, 4);
        let size = probe_png(&source).unwrap();
        let crop = crop_png(&source, CaptureRect::whole(size)).unwrap();
        assert_eq!(
            dl::raster::Image::from_png(&crop.png).unwrap(),
            dl::raster::Image::from_png(&source).unwrap()
        );
    }

    #[test]
    fn a_selection_outside_the_capture_is_refused() {
        let source = two_tone(8, 4);
        let rect = CaptureRect {
            x: 6,
            y: 0,
            width: 4,
            height: 4,
        };
        assert!(matches!(
            crop_png(&source, rect),
            Err(CaptureRefusal::SelectionOutside { .. })
        ));
    }

    #[test]
    fn two_corners_span_whole_pixels_inside_the_capture() {
        let size = CaptureSize {
            width: 10,
            height: 6,
        };
        assert_eq!(
            CaptureRect::spanning((7.6, 5.2), (2.2, -3.0), size),
            Some(CaptureRect {
                x: 2,
                y: 0,
                width: 6,
                height: 6
            })
        );
        assert_eq!(
            CaptureRect::spanning((-4.0, -4.0), (40.0, 40.0), size),
            Some(CaptureRect::whole(size))
        );
        assert_eq!(CaptureRect::spanning((3.0, 3.0), (3.0, 3.0), size), None);
        assert!(CaptureRect::whole(size).covers(size));
        assert!(!CaptureRect::whole(size).fits(CaptureSize {
            width: 9,
            height: 6
        }));
    }
}
