//! CPU reference renderer (oracle, not product renderer).
//!
//! Renders a resolved design's role specimens into an RGBA8 image with the
//! same field, material and elevation definitions the native renderer uses.
//! It exists so that geometry, palette, material and inference claims can be
//! measured headlessly and compared numerically with GPU output. Text stays
//! native in the product and is not drawn here.
//!
//! Approximations are explicit: shadows use a smoothstep falloff of the
//! offset signed distance (not a true Gaussian), and glass blur is a bounded
//! box average. GPU comparisons state their tolerance against these.

use std::io::Cursor;

use serde::{Deserialize, Serialize};

use crate::canonical::content_id_of_bytes;
use crate::color::Srgb;
use crate::error::{DesignError, DesignResult};
use crate::expr::hash2;
use crate::geometry::{Field, Point, Size};
use crate::material::{Material, Shadow};
use crate::palette::{ResolvedScheme, Scheme};
use crate::recipe::{ResolvedDesign, Role};

/// Largest image the reference renderer will allocate (device pixels).
pub const MAX_PIXELS: u64 = 4096 * 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8, sRGB-encoded, row-major from the top.
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, fill: Srgb) -> DesignResult<Self> {
        if u64::from(width) * u64::from(height) > MAX_PIXELS || width == 0 || height == 0 {
            return Err(DesignError::Limit {
                what: "raster pixels",
                actual: (u64::from(width) * u64::from(height)) as usize,
                limit: MAX_PIXELS as usize,
            });
        }
        let px = to_u8(fill);
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn get(&self, x: u32, y: u32) -> Srgb {
        let i = ((y * self.width + x) * 4) as usize;
        Srgb::new(
            f64::from(self.rgba[i]) / 255.0,
            f64::from(self.rgba[i + 1]) / 255.0,
            f64::from(self.rgba[i + 2]) / 255.0,
        )
    }

    /// Bilinear-free clamped sample in device pixels.
    pub fn sample(&self, x: f64, y: f64) -> Srgb {
        let xi = (x.floor().max(0.0) as u32).min(self.width - 1);
        let yi = (y.floor().max(0.0) as u32).min(self.height - 1);
        self.get(xi, yi)
    }

    fn set(&mut self, x: u32, y: u32, c: Srgb) {
        let i = ((y * self.width + x) * 4) as usize;
        let p = to_u8(c);
        self.rgba[i] = p[0];
        self.rgba[i + 1] = p[1];
        self.rgba[i + 2] = p[2];
        self.rgba[i + 3] = 255;
    }

    pub fn content_id(&self) -> String {
        let mut bytes = Vec::with_capacity(self.rgba.len() + 8);
        bytes.extend_from_slice(&self.width.to_le_bytes());
        bytes.extend_from_slice(&self.height.to_le_bytes());
        bytes.extend_from_slice(&self.rgba);
        content_id_of_bytes(&bytes)
    }

    pub fn to_png(&self) -> DesignResult<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.width, self.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
            let mut w = enc
                .write_header()
                .map_err(|e| DesignError::Parse(e.to_string()))?;
            w.write_image_data(&self.rgba)
                .map_err(|e| DesignError::Parse(e.to_string()))?;
        }
        Ok(out)
    }

    /// Decode a PNG (any color type, normalized to RGBA8) within the pixel cap.
    pub fn from_png(bytes: &[u8]) -> DesignResult<Self> {
        let mut dec = png::Decoder::new_with_limits(
            Cursor::new(bytes),
            png::Limits {
                bytes: (MAX_PIXELS * 4) as usize,
            },
        );
        dec.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = dec
            .read_info()
            .map_err(|e| DesignError::Parse(e.to_string()))?;
        let size = reader
            .output_buffer_size()
            .ok_or_else(|| DesignError::Parse("png too large".into()))?;
        let mut buf = vec![0; size];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| DesignError::Parse(e.to_string()))?;
        let (w, h) = (info.width, info.height);
        if u64::from(w) * u64::from(h) > MAX_PIXELS {
            return Err(DesignError::Limit {
                what: "raster pixels",
                actual: (u64::from(w) * u64::from(h)) as usize,
                limit: MAX_PIXELS as usize,
            });
        }
        let channels = info.color_type.samples();
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for px in buf[..info.buffer_size()].chunks_exact(channels) {
            match channels {
                1 => rgba.extend_from_slice(&[px[0], px[0], px[0], 255]),
                2 => rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]),
                3 => rgba.extend_from_slice(&[px[0], px[1], px[2], 255]),
                _ => rgba.extend_from_slice(&px[..4]),
            }
        }
        Ok(Self {
            width: w,
            height: h,
            rgba,
        })
    }
}

fn to_u8(c: Srgb) -> [u8; 3] {
    let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [q(c.r), q(c.g), q(c.b)]
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }
}

/// A role drawn at a logical rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Specimen {
    pub role: Role,
    pub rect: Rect,
}

/// Content painted on the ground before role specimens (backdrop for glass).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Backdrop {
    None,
    /// High-contrast grid lines, `pitch` logical pixels apart, shifted by `phase`.
    Grid {
        pitch: f64,
        phase: f64,
        line: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub size: Size,
    pub scale: f64,
    pub scheme: Scheme,
    pub backdrop: Backdrop,
    pub items: Vec<Specimen>,
}

impl Scene {
    /// The Lab's standard specimen layout: navigation with rows, a toolbar,
    /// a content panel, the composer near the bottom with its inner field,
    /// and a floating popover.
    pub fn standard(width: f64, height: f64, scale: f64, scheme: Scheme) -> Scene {
        let nav_w = (width * 0.22).clamp(120.0, 260.0);
        let pad = 16.0;
        let content_x = nav_w + pad;
        let content_w = width - content_x - pad;
        let composer_h = 72.0_f64.min(height * 0.25);
        let composer = Rect::new(
            content_x + content_w * 0.08,
            height - composer_h - pad,
            content_w * 0.84,
            composer_h,
        );
        let mut items = vec![
            Specimen {
                role: Role::Navigation,
                rect: Rect::new(0.0, 0.0, nav_w, height),
            },
            Specimen {
                role: Role::Toolbar,
                rect: Rect::new(content_x, pad, content_w.min(280.0), 32.0),
            },
        ];
        for i in 0..4 {
            items.push(Specimen {
                role: Role::Row,
                rect: Rect::new(8.0, 64.0 + f64::from(i) * 36.0, nav_w - 16.0, 30.0),
            });
        }
        items.push(Specimen {
            role: Role::Content,
            rect: Rect::new(
                content_x,
                64.0,
                content_w,
                (composer.y - 64.0 - pad).max(0.0),
            ),
        });
        items.push(Specimen {
            role: Role::Composer,
            rect: composer,
        });
        items.push(Specimen {
            role: Role::Input,
            rect: Rect::new(composer.x, composer.y, composer.width, composer.height),
        });
        items.push(Specimen {
            role: Role::Popover,
            rect: Rect::new(
                width - pad - 220.0_f64.min(content_w),
                56.0,
                220.0_f64.min(content_w),
                120.0_f64.min(height * 0.3),
            ),
        });
        Scene {
            size: Size::new(width, height),
            scale,
            scheme,
            backdrop: Backdrop::None,
            items,
        }
    }

    /// One role filling a padded canvas, for isolated specimens and inference fixtures.
    pub fn single(role: Role, item: Size, pad: f64, scale: f64, scheme: Scheme) -> Scene {
        Scene {
            size: Size::new(item.width + pad * 2.0, item.height + pad * 2.0),
            scale,
            scheme,
            backdrop: Backdrop::None,
            items: vec![Specimen {
                role,
                rect: Rect::new(pad, pad, item.width, item.height),
            }],
        }
    }
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    if e1 <= e0 {
        return if x < e0 { 0.0 } else { 1.0 };
    }
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Coverage of a signed distance at one device pixel (1 logical px = `scale` device px).
pub fn coverage(distance: f64, scale: f64) -> f64 {
    (0.5 - distance * scale).clamp(0.0, 1.0)
}

/// Shadow alpha at a point, given the item field distance with the shadow
/// offset applied. Shared with the GPU pass as the reference formula.
pub fn shadow_alpha(shadow: &Shadow, distance_at_offset: f64) -> f64 {
    let d = distance_at_offset - shadow.spread;
    let half = (shadow.blur * 0.5).max(0.25);
    shadow.opacity * (1.0 - smoothstep(-half, half, d))
}

struct Prepared {
    field: Field,
    rect: Rect,
    role: Role,
}

/// Render a scene. Deterministic for fixed inputs.
pub fn render(design: &ResolvedDesign, scene: &Scene) -> DesignResult<Image> {
    render_window(design, scene, None)
}

/// Device-pixel window `[x0, y0, x1, y1)` (exclusive end).
pub type Window = [u32; 4];

/// Render only the pixels inside `window` (the rest keep the ground color).
/// Used by inverse fitting to evaluate candidates on a corner patch.
pub fn render_window(
    design: &ResolvedDesign,
    scene: &Scene,
    window: Option<Window>,
) -> DesignResult<Image> {
    scene.size.validate()?;
    if !(scene.scale.is_finite() && (0.25..=8.0).contains(&scene.scale)) {
        return Err(DesignError::InvalidParam {
            node: "scene".into(),
            param: "scale".into(),
            reason: format!("{} outside 0.25..=8", scene.scale),
        });
    }
    let w = (scene.size.width * scene.scale).round() as u32;
    let h = (scene.size.height * scene.scale).round() as u32;
    let ground_role = &design.roles[&Role::WorkspaceGround];
    let ground_palette = design
        .palette_for(Role::WorkspaceGround)
        .scheme(scene.scheme);
    let mut img = Image::new(
        w.max(1),
        h.max(1),
        ground_palette.srgb(ground_role.effective_material.base_role()),
    )?;
    // Ground material across the whole canvas.
    let full = Rect::new(0.0, 0.0, scene.size.width, scene.size.height);
    let ground_field = ground_role.shape.field(full.size())?;
    fill(
        &mut img,
        scene,
        window,
        &ground_field,
        full,
        &ground_role.effective_material,
        ground_palette,
        0.0,
    )?;
    paint_backdrop(&mut img, scene, window);

    let mut prepared = Vec::new();
    for item in &scene.items {
        let r = &design.roles[&item.role];
        prepared.push(Prepared {
            field: r.shape.field(item.rect.size())?,
            rect: item.rect,
            role: item.role,
        });
    }
    for p in &prepared {
        let r = &design.roles[&p.role];
        let palette = design.palette_for(p.role).scheme(scene.scheme);
        let dark = scene.scheme == Scheme::Dark;
        for shadow in [&r.elevation.ambient, &r.elevation.contact]
            .into_iter()
            .flatten()
        {
            paint_shadow(&mut img, scene, window, &p.field, p.rect, shadow, dark);
        }
        fill(
            &mut img,
            scene,
            window,
            &p.field,
            p.rect,
            &r.effective_material,
            palette,
            r.elevation.edge_light,
        )?;
    }
    Ok(img)
}

fn paint_backdrop(img: &mut Image, scene: &Scene, window: Option<Window>) {
    if let Backdrop::Grid { pitch, phase, line } = scene.backdrop {
        if pitch <= 0.0 {
            return;
        }
        let ink = match scene.scheme {
            Scheme::Light => Srgb::new(0.1, 0.1, 0.1),
            Scheme::Dark => Srgb::new(0.95, 0.95, 0.95),
        };
        let [x0, y0, x1, y1] = window.unwrap_or([0, 0, img.width, img.height]);
        for y in y0..y1.min(img.height) {
            for x in x0..x1.min(img.width) {
                let lx = (f64::from(x) + 0.5) / scene.scale + phase;
                let ly = (f64::from(y) + 0.5) / scene.scale;
                let gx = (lx.rem_euclid(pitch)).min(pitch - lx.rem_euclid(pitch));
                let gy = (ly.rem_euclid(pitch)).min(pitch - ly.rem_euclid(pitch));
                let d = gx.min(gy) - line * 0.5;
                let a = coverage(d, scene.scale);
                if a > 0.0 {
                    let under = img.get(x, y);
                    img.set(x, y, ink.over(a, under));
                }
            }
        }
    }
}

fn bounds(
    img: &Image,
    scene: &Scene,
    window: Option<Window>,
    rect: Rect,
    margin: f64,
) -> (u32, u32, u32, u32) {
    let s = scene.scale;
    let [wx0, wy0, wx1, wy1] = window.unwrap_or([0, 0, img.width, img.height]);
    let x0 = (((rect.x - margin) * s).floor().max(0.0) as u32).clamp(wx0, wx1.min(img.width));
    let y0 = (((rect.y - margin) * s).floor().max(0.0) as u32).clamp(wy0, wy1.min(img.height));
    let x1 =
        (((rect.x + rect.width + margin) * s).ceil().max(0.0) as u32).clamp(x0, wx1.min(img.width));
    let y1 = (((rect.y + rect.height + margin) * s).ceil().max(0.0) as u32)
        .clamp(y0, wy1.min(img.height));
    (x0, y0, x1, y1)
}

fn local(scene: &Scene, rect: Rect, x: u32, y: u32) -> Point {
    Point::new(
        (f64::from(x) + 0.5) / scene.scale - rect.x,
        (f64::from(y) + 0.5) / scene.scale - rect.y,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_shadow(
    img: &mut Image,
    scene: &Scene,
    window: Option<Window>,
    field: &Field,
    rect: Rect,
    shadow: &Shadow,
    dark: bool,
) {
    let margin =
        shadow.blur + shadow.offset_x.abs().max(shadow.offset_y.abs()) + shadow.spread.abs() + 2.0;
    let (x0, y0, x1, y1) = bounds(img, scene, window, rect, margin);
    let factor = if dark { 1.8 } else { 1.0 };
    for y in y0..y1 {
        for x in x0..x1 {
            let p = local(scene, rect, x, y);
            let d_item = field.distance(p);
            let a = if shadow.inset {
                if d_item > 0.0 {
                    0.0
                } else {
                    // Inner shadow: darker near the edge facing the light offset.
                    let q = Point::new(p.x - shadow.offset_x, p.y - shadow.offset_y);
                    let d = -field.distance(q);
                    shadow.opacity * factor * (1.0 - smoothstep(0.0, shadow.blur.max(0.5), d))
                }
            } else {
                if d_item < -0.5 {
                    continue; // covered by the item's own fill
                }
                let q = Point::new(p.x - shadow.offset_x, p.y - shadow.offset_y);
                shadow_alpha(shadow, field.distance(q)) * factor
            };
            if a > 0.0 {
                let under = img.get(x, y);
                img.set(x, y, Srgb::new(0.0, 0.0, 0.0).over(a.min(1.0), under));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill(
    img: &mut Image,
    scene: &Scene,
    window: Option<Window>,
    field: &Field,
    rect: Rect,
    material: &Material,
    palette: &ResolvedScheme,
    edge_light: f64,
) -> DesignResult<()> {
    let (x0, y0, x1, y1) = bounds(img, scene, window, rect, 1.0);
    // Glass samples the scene prefix painted so far.
    let snapshot = matches!(material, Material::Glass { .. }).then(|| img.clone());
    for y in y0..y1 {
        for x in x0..x1 {
            let p = local(scene, rect, x, y);
            let d = field.distance(p);
            let a = coverage(d, scene.scale);
            if a <= 0.0 {
                continue;
            }
            let under = img.get(x, y);
            let mut c = match material {
                Material::Pigment { role } => palette.srgb(*role),
                Material::Paper { role, grain, seed } => {
                    let base = palette.srgb(*role);
                    let n = (hash2(*seed, x as i64, y as i64) - 0.5) * grain * 0.5;
                    Srgb::new(base.r + n, base.g + n, base.b + n).clamped()
                }
                Material::Gradient { from, to } => {
                    let t = (p.y / rect.height.max(1e-9)).clamp(0.0, 1.0);
                    let (a0, b0) = (palette.srgb(*from), palette.srgb(*to));
                    Srgb::new(
                        a0.r + (b0.r - a0.r) * t,
                        a0.g + (b0.g - a0.g) * t,
                        a0.b + (b0.b - a0.b) * t,
                    )
                }
                Material::Frost { role, opacity } => palette.srgb(*role).over(*opacity, under),
                Material::Glass {
                    tint,
                    tint_opacity,
                    blur,
                    refraction,
                    edge_light: glass_edge,
                } => {
                    let snap = snapshot.as_ref().expect("snapshot taken for glass");
                    // Displace toward the interior near the edge (lens rim).
                    let rim = (1.0 - smoothstep(0.0, refraction.max(0.5) * 2.0, -d)).max(0.0);
                    let n = field.normal(p);
                    let sx = f64::from(x) + 0.5 - n.x * refraction * rim * scene.scale;
                    let sy = f64::from(y) + 0.5 - n.y * refraction * rim * scene.scale;
                    let r = (blur * 0.5 * scene.scale).min(16.0);
                    let mut acc = (0.0, 0.0, 0.0);
                    let taps = [-1.0, -0.5, 0.0, 0.5, 1.0];
                    for ty in taps {
                        for tx in taps {
                            let s = snap.sample(sx + tx * r, sy + ty * r);
                            acc.0 += s.r;
                            acc.1 += s.g;
                            acc.2 += s.b;
                        }
                    }
                    let k = 1.0 / 25.0;
                    let back = Srgb::new(acc.0 * k, acc.1 * k, acc.2 * k);
                    let tinted = palette.srgb(*tint).over(*tint_opacity, back);
                    let glint = glass_edge * (1.0 - smoothstep(0.0, 1.5, -d)) * (-n.y).max(0.0);
                    Srgb::new(1.0, 1.0, 1.0).over(glint, tinted)
                }
            };
            if edge_light > 0.0 {
                let n = field.normal(p);
                let band = 1.0 - smoothstep(0.0, 1.25, -d);
                c = Srgb::new(1.0, 1.0, 1.0).over(edge_light * band * (-n.y).max(0.0), c);
            }
            img.set(x, y, c.over(a, under));
        }
    }
    Ok(())
}

/// Per-pixel difference summary between two images of equal size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub max_channel: u8,
    pub mean_abs: f64,
    /// Fraction of pixels whose largest channel difference exceeds `threshold`.
    pub over_threshold: f64,
    pub threshold: u8,
}

pub fn diff(a: &Image, b: &Image, threshold: u8) -> DesignResult<Diff> {
    if a.width != b.width || a.height != b.height {
        return Err(DesignError::InvalidParam {
            node: "diff".into(),
            param: "size".into(),
            reason: format!("{}x{} vs {}x{}", a.width, a.height, b.width, b.height),
        });
    }
    let mut max_channel = 0u8;
    let mut sum = 0u64;
    let mut over = 0u64;
    for (pa, pb) in a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)) {
        let mut m = 0u8;
        for i in 0..3 {
            let d = pa[i].abs_diff(pb[i]);
            sum += u64::from(d);
            m = m.max(d);
        }
        max_channel = max_channel.max(m);
        if m > threshold {
            over += 1;
        }
    }
    let n = u64::from(a.width) * u64::from(a.height);
    Ok(Diff {
        max_channel,
        mean_abs: sum as f64 / (n as f64 * 3.0),
        over_threshold: over as f64 / n as f64,
        threshold,
    })
}

/// A heat map of `|a - b|` (black = equal, bright = different), for collages.
pub fn diff_heatmap(a: &Image, b: &Image) -> DesignResult<Image> {
    diff(a, b, 0)?;
    let mut out = Image::new(a.width, a.height, Srgb::new(0.0, 0.0, 0.0))?;
    for y in 0..a.height {
        for x in 0..a.width {
            let (ca, cb) = (a.get(x, y), b.get(x, y));
            let d = ((ca.r - cb.r)
                .abs()
                .max((ca.g - cb.g).abs())
                .max((ca.b - cb.b).abs())
                * 4.0)
                .min(1.0);
            out.set(x, y, Srgb::new(d, d * 0.35, 0.0));
        }
    }
    Ok(out)
}

/// Side-by-side collage `reference | render | heatmap` (ui-graph-plans evidence).
pub fn collage(reference: &Image, render: &Image) -> DesignResult<Image> {
    let heat = diff_heatmap(reference, render)?;
    let gap = 8;
    let w = reference.width * 3 + gap * 2;
    let mut out = Image::new(w, reference.height, Srgb::new(0.5, 0.5, 0.5))?;
    for (k, img) in [reference, render, &heat].into_iter().enumerate() {
        let ox = k as u32 * (reference.width + gap);
        for y in 0..img.height {
            for x in 0..img.width {
                out.set(ox + x, y, img.get(x, y));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Limits;
    use crate::recipe::{Recipe, ResolveOptions};

    fn calm() -> ResolvedDesign {
        Recipe::calm()
            .resolve(&ResolveOptions::default(), &Limits::default())
            .unwrap()
    }

    #[test]
    fn render_is_deterministic_and_png_round_trips() {
        let d = calm();
        let scene = Scene::standard(320.0, 200.0, 1.0, Scheme::Light);
        let a = render(&d, &scene).unwrap();
        let b = render(&d, &scene).unwrap();
        assert_eq!(a.content_id(), b.content_id());
        let png = a.to_png().unwrap();
        let back = Image::from_png(&png).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn composer_is_raised_input_is_flat() {
        let d = calm();
        let scene = Scene::single(
            Role::Composer,
            Size::new(120.0, 48.0),
            16.0,
            1.0,
            Scheme::Light,
        );
        let img = render(&d, &scene).unwrap();
        let ground = d.palette.light.srgb(crate::palette::ColorRole::Canvas);
        // Below the composer there is shadow; above it, far less.
        let below = img.get(76, 16 + 48);
        let above = img.get(76, 16 - 3);
        assert!(below.relative_luminance() < ground.relative_luminance());
        assert!(below.relative_luminance() < above.relative_luminance());
    }

    #[test]
    fn retina_scale_matches_logical_geometry() {
        let d = calm();
        let s1 = render(
            &d,
            &Scene::single(
                Role::Toolbar,
                Size::new(64.0, 32.0),
                8.0,
                1.0,
                Scheme::Light,
            ),
        )
        .unwrap();
        let s2 = render(
            &d,
            &Scene::single(
                Role::Toolbar,
                Size::new(64.0, 32.0),
                8.0,
                2.0,
                Scheme::Light,
            ),
        )
        .unwrap();
        assert_eq!((s2.width, s2.height), (s1.width * 2, s1.height * 2));
    }

    #[test]
    fn oversize_refused() {
        assert!(Image::new(5000, 5000, Srgb::new(0.0, 0.0, 0.0)).is_err());
    }
}
