//! Inverse procedural design from a static image (PL-004).
//!
//! Deterministic feature measurement followed by bounded analysis-by-synthesis:
//! candidate shapes and elevations are rendered with the reference raster and
//! compared pixel-for-pixel with the evidence over fixed patches. The
//! objective, grids and method version are recorded so a run is reproducible.
//! When families fit within the ambiguity margin of the best, every one is
//! kept as a candidate. Static imagery yields appearance only: no motion,
//! translucency (from a uniform backdrop) or source implementation claims.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::color::Srgb;
use crate::error::{DesignError, DesignResult};
use crate::geometry::{Shape, Size};
use crate::graph::{Node, ParamValue};
use crate::limits::Limits;
use crate::material::{resolve_elevation, ElevationLevel, Lighting};
use crate::palette::{ColorRole, Pin, Scheme};
use crate::raster::{render_window, Image, Rect, Scene, Specimen, Window};
use crate::recipe::{Edit, Recipe, ResolveOptions, ResolvedDesign, Role, Scope, Slot};

pub const METHOD_VERSION: &str = "theorem.design-infer/1";

/// Where an estimated value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Read directly from pixels.
    Observed,
    /// Fitted by the bounded objective.
    Fitted,
    /// Not observable here; taken from the prior (the Calm library).
    Prior,
    /// Several values fit equally; see `interval`.
    Unidentifiable,
    /// Read from an authorized source fact (declared style, token or code),
    /// not from pixels.
    SourceVerified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    pub name: String,
    pub value: String,
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub label: String,
    pub shape: Shape,
    pub elevation: ElevationLevel,
    pub elevation_height: f64,
    /// RMS pixel residual on the fitting patches, in 8-bit channel units.
    pub residual: f64,
    pub recipe: Recipe,
    pub estimates: Vec<Estimate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Features {
    pub ground: String,
    pub fill: String,
    /// Surface bounds in logical pixels.
    pub rect: Rect,
    pub fill_std: f64,
    pub vertical_slope: f64,
    pub accent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Method {
    pub version: String,
    pub objective: String,
    pub ambiguity_margin: f64,
    pub radius_step: f64,
    pub smoothing_grid: Vec<f64>,
    pub exponent_grid: Vec<f64>,
    pub elevation_grid: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inference {
    pub method: Method,
    /// Role this surface is hypothesized to fill; a person or agent may rebind.
    pub role: Role,
    pub features: Features,
    /// Best first. More than one when the evidence does not distinguish them.
    pub candidates: Vec<Candidate>,
    pub unidentifiable: Vec<String>,
    pub next_evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InferOptions {
    /// Device pixels per logical pixel in the evidence.
    pub scale: f64,
    pub scheme: Scheme,
    pub role: Role,
    /// Keep families whose residual is within `best * (1 + margin) + floor`.
    pub ambiguity_margin: f64,
    pub noise_floor: f64,
}

impl Default for InferOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            scheme: Scheme::Light,
            role: Role::Composer,
            ambiguity_margin: 0.15,
            noise_floor: 0.6,
        }
    }
}

fn dist(a: Srgb, b: Srgb) -> f64 {
    a.to_oklab().delta_e(b.to_oklab())
}

fn quantize(c: Srgb) -> (u8, u8, u8) {
    let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (q(c.r), q(c.g), q(c.b))
}

fn median_color(colors: &mut [Srgb]) -> Srgb {
    let n = colors.len();
    if n == 0 {
        return Srgb::new(0.0, 0.0, 0.0);
    }
    let ch = |f: fn(&Srgb) -> f64| {
        let mut v: Vec<f64> = colors.iter().map(f).collect();
        v.sort_by(f64::total_cmp);
        v[n / 2]
    };
    Srgb::new(ch(|c| c.r), ch(|c| c.g), ch(|c| c.b))
}

/// Measure ground, the dominant surface and its bounds.
pub fn measure(img: &Image, scale: f64) -> DesignResult<Features> {
    if img.width < 8 || img.height < 8 {
        return Err(DesignError::InvalidParam {
            node: "evidence".into(),
            param: "size".into(),
            reason: "image smaller than 8x8".into(),
        });
    }
    // Ground: most frequent color on the border.
    let mut counts: BTreeMap<(u8, u8, u8), usize> = BTreeMap::new();
    for x in 0..img.width {
        *counts.entry(quantize(img.get(x, 0))).or_default() += 1;
        *counts
            .entry(quantize(img.get(x, img.height - 1)))
            .or_default() += 1;
    }
    for y in 0..img.height {
        *counts.entry(quantize(img.get(0, y))).or_default() += 1;
        *counts
            .entry(quantize(img.get(img.width - 1, y)))
            .or_default() += 1;
    }
    let (g, _) = counts
        .iter()
        .max_by_key(|(k, v)| (**v, std::cmp::Reverse(**k)))
        .expect("border pixels");
    let ground = Srgb::new(
        f64::from(g.0) / 255.0,
        f64::from(g.1) / 255.0,
        f64::from(g.2) / 255.0,
    );

    // Candidate surface: bounding box of pixels lighter-or-different from ground
    // that are not darker (shadows are darker than ground).
    let lum_g = ground.relative_luminance();
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    let mut differs = 0usize;
    for y in 0..img.height {
        for x in 0..img.width {
            let c = img.get(x, y);
            let d = dist(c, ground);
            let darker = c.relative_luminance() < lum_g && d < 0.08;
            if d > 0.008 && !darker {
                differs += 1;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if differs == 0 {
        return Err(DesignError::InvalidParam {
            node: "evidence".into(),
            param: "surface".into(),
            reason: "no surface distinct from the ground was found".into(),
        });
    }
    // Fill: median of the inner region.
    let (ix0, iy0) = (x0 + (x1 - x0) / 4, y0 + (y1 - y0) / 4);
    let (ix1, iy1) = (x1 - (x1 - x0) / 4, y1 - (y1 - y0) / 4);
    let mut inner = Vec::new();
    for y in iy0..iy1.max(iy0 + 1) {
        for x in ix0..ix1.max(ix0 + 1) {
            inner.push(img.get(x, y));
        }
    }
    let fill = median_color(&mut inner.clone());
    let lums: Vec<f64> = inner.iter().map(|c| c.relative_luminance()).collect();
    let mean = lums.iter().sum::<f64>() / lums.len() as f64;
    let fill_std =
        (lums.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / lums.len() as f64).sqrt();
    // Vertical slope: mean luminance of the inner top row vs bottom row.
    let row_mean = |y: u32| {
        let v: Vec<f64> = (ix0..ix1.max(ix0 + 1))
            .map(|x| img.get(x, y).relative_luminance())
            .collect();
        v.iter().sum::<f64>() / v.len() as f64
    };
    let vertical_slope = row_mean(iy1.saturating_sub(1).max(iy0)) - row_mean(iy0);

    // Subpixel edges along the center row and column by coverage crossing 0.5.
    let axis = (fill.r - ground.r, fill.g - ground.g, fill.b - ground.b);
    let norm = axis.0 * axis.0 + axis.1 * axis.1 + axis.2 * axis.2;
    let cov = |c: Srgb| {
        if norm < 1e-9 {
            return 0.0;
        }
        (((c.r - ground.r) * axis.0 + (c.g - ground.g) * axis.1 + (c.b - ground.b) * axis.2) / norm)
            .clamp(-1.0, 2.0)
    };
    let cy = (y0 + y1) / 2;
    let cx = (x0 + x1) / 2;
    let edge = |from: i64, to: i64, step: i64, at: &dyn Fn(i64) -> Srgb| -> f64 {
        // Walk from outside to inside; return the fractional position of the 0.5 crossing.
        let mut prev = cov(at(from));
        let mut i = from;
        while i != to {
            let next = cov(at(i + step));
            if prev < 0.5 && next >= 0.5 {
                let t = (0.5 - prev) / (next - prev).max(1e-9);
                return i as f64 + 0.5 + step as f64 * t;
            }
            prev = next;
            i += step;
        }
        from as f64
    };
    let row = |x: i64| img.get(x.clamp(0, img.width as i64 - 1) as u32, cy);
    let col = |y: i64| img.get(cx, y.clamp(0, img.height as i64 - 1) as u32);
    let left = edge(x0 as i64 - 2, cx as i64, 1, &row);
    let right = edge(x1 as i64 + 1, cx as i64, -1, &row);
    let top = edge(y0 as i64 - 2, cy as i64, 1, &col);
    let bottom = edge(y1 as i64 + 1, cy as i64, -1, &col);
    let rect = Rect::new(
        left / scale,
        top / scale,
        ((right - left) / scale).max(1.0),
        ((bottom - top) / scale).max(1.0),
    );

    // Accent: chromatic pixels outside the surface.
    let mut chromatic = Vec::new();
    for y in (0..img.height).step_by(2) {
        for x in (0..img.width).step_by(2) {
            let c = img.get(x, y);
            if c.to_oklch().c > 0.06 && dist(c, fill) > 0.05 {
                chromatic.push(c);
            }
        }
    }
    let accent = (chromatic.len() * 4 > (img.width * img.height / 500) as usize)
        .then(|| median_color(&mut chromatic).to_hex());

    Ok(Features {
        ground: ground.to_hex(),
        fill: fill.to_hex(),
        rect,
        fill_std,
        vertical_slope,
        accent,
    })
}

struct Fitter<'a> {
    img: &'a Image,
    design: ResolvedDesign,
    scene: Scene,
    windows: Vec<Window>,
    role: Role,
}

impl Fitter<'_> {
    fn residual(&mut self, shape: &Shape) -> DesignResult<f64> {
        self.design
            .roles
            .get_mut(&self.role)
            .expect("role resolved")
            .shape = shape.clone();
        let mut sum = 0.0;
        let mut n = 0usize;
        for w in &self.windows {
            let r = render_window(&self.design, &self.scene, Some(*w))?;
            for y in w[1]..w[3] {
                for x in w[0]..w[2] {
                    let (a, b) = (r.get(x, y), self.img.get(x, y));
                    sum += (a.r - b.r).powi(2) + (a.g - b.g).powi(2) + (a.b - b.b).powi(2);
                    n += 3;
                }
            }
        }
        Ok((sum / n.max(1) as f64).sqrt() * 255.0)
    }
}

fn grid(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let mut v = Vec::new();
    let mut x = lo;
    while x <= hi + 1e-9 {
        v.push((x * 1000.0).round() / 1000.0);
        x += step;
    }
    v
}

/// Infer candidate design programs from one image.
pub fn infer(img: &Image, options: &InferOptions, limits: &Limits) -> DesignResult<Inference> {
    if !(options.scale.is_finite() && (0.25..=8.0).contains(&options.scale)) {
        return Err(DesignError::InvalidParam {
            node: "infer".into(),
            param: "scale".into(),
            reason: "scale outside 0.25..=8".into(),
        });
    }
    let scale = options.scale;
    let features = measure(img, scale)?;
    let rect = features.rect;
    let half = rect.width.min(rect.height) / 2.0;

    // Prior recipe with observed colors pinned so the synthesis reproduces them.
    let mut base = Recipe::calm();
    base = base.apply(
        &Edit::SetParam {
            node: "palette".into(),
            param: "canvas".into(),
            value: ParamValue::text(&features.ground),
        },
        limits,
    )?;
    let pin_scheme = |hex: &str| match options.scheme {
        Scheme::Light => Pin {
            light: Some(hex.into()),
            dark: None,
        },
        Scheme::Dark => Pin {
            light: None,
            dark: Some(hex.into()),
        },
    };
    base = base.apply(
        &Edit::Pin {
            scope: Scope::Global,
            role: ColorRole::Canvas,
            pin: Some(pin_scheme(&features.ground)),
        },
        limits,
    )?;
    base = base.apply(
        &Edit::Pin {
            scope: Scope::Global,
            role: ColorRole::Elevated,
            pin: Some(pin_scheme(&features.fill)),
        },
        limits,
    )?;
    if let Some(accent) = &features.accent {
        base = base.apply(
            &Edit::SetParam {
                node: "palette".into(),
                param: "accent".into(),
                value: ParamValue::text(accent),
            },
            limits,
        )?;
    }
    let mut design = base.resolve(&ResolveOptions::default(), limits)?;
    let scene = Scene {
        size: Size::new(f64::from(img.width) / scale, f64::from(img.height) / scale),
        scale,
        scheme: options.scheme,
        backdrop: crate::raster::Backdrop::None,
        items: vec![Specimen {
            role: options.role,
            rect,
        }],
    };
    // Make sure the fitted role draws the observed fill.
    {
        let r = design.roles.get_mut(&options.role).expect("role");
        r.material = crate::material::Material::Pigment {
            role: ColorRole::Elevated,
        };
        r.effective_material = r.material.clone();
    }

    // Elevation: fit the shadow profile below the surface on the center column.
    let lighting = Lighting::default();
    let elevation_grid = vec![0.0, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0];
    let cx = ((rect.x + rect.width / 2.0) * scale) as u32;
    let below0 = ((rect.y + rect.height) * scale).ceil() as u32 + 1;
    let below1 = (below0 + (24.0 * scale) as u32).min(img.height);
    let mut best_h = (f64::INFINITY, 0.0);
    {
        let probe = [
            cx.saturating_sub(1),
            below0.min(img.height - 1),
            (cx + 2).min(img.width),
            below1.max(below0 + 1).min(img.height),
        ];
        for &h in &elevation_grid {
            let e = resolve_elevation(level_for(h), Some(h), &lighting)?;
            let r = design.roles.get_mut(&options.role).expect("role");
            r.elevation = e;
            r.shape = Shape::RoundedRect {
                radius: (half * 0.3).min(12.0),
            };
            let out = render_window(&design, &scene, Some(probe))?;
            let mut sum = 0.0;
            let mut n = 0.0;
            for y in probe[1]..probe[3] {
                for x in probe[0]..probe[2] {
                    let (a, b) = (out.get(x, y), img.get(x, y));
                    sum += (a.relative_luminance() - b.relative_luminance()).powi(2);
                    n += 1.0;
                }
            }
            let res = (sum / f64::max(n, 1.0)).sqrt();
            if res < best_h.0 - 1e-12 {
                best_h = (res, h);
            }
        }
    }
    let height = best_h.1;
    let level = level_for(height);
    design.roles.get_mut(&options.role).expect("role").elevation =
        resolve_elevation(level, Some(height), &lighting)?;

    // Shape: analysis-by-synthesis on the two top corner patches.
    let patch = (half.min(28.0) + 3.0) * scale;
    let (px0, py0) = (
        (rect.x * scale - 2.0 * scale).max(0.0),
        (rect.y * scale - 2.0 * scale).max(0.0),
    );
    let px1 = ((rect.x + rect.width) * scale + 2.0 * scale).min(f64::from(img.width));
    let windows = vec![
        [
            px0 as u32,
            py0 as u32,
            (px0 + patch).min(f64::from(img.width)) as u32,
            (py0 + patch).min(f64::from(img.height)) as u32,
        ],
        [
            (px1 - patch).max(0.0) as u32,
            py0 as u32,
            px1 as u32,
            (py0 + patch).min(f64::from(img.height)) as u32,
        ],
    ];
    let mut fitter = Fitter {
        img,
        design: design.clone(),
        scene: scene.clone(),
        windows,
        role: options.role,
    };
    let radius_step = 0.5;
    let radii = grid(0.5, half.min(64.0), radius_step);
    let smoothing_grid = vec![0.0, 0.2, 0.4, 0.6, 0.8, 1.0];
    let exponent_grid = vec![2.0, 3.0, 4.0, 5.0, 6.0, 8.0];

    let mut families: Vec<(String, Shape, f64)> = Vec::new();
    families.push(("rect".into(), Shape::Rect, fitter.residual(&Shape::Rect)?));
    // Rounded.
    let mut best_round = (f64::INFINITY, 0.0);
    for &r in &radii {
        let res = fitter.residual(&Shape::RoundedRect { radius: r })?;
        if res < best_round.0 {
            best_round = (res, r);
        }
    }
    families.push((
        "rounded_rect".into(),
        Shape::RoundedRect {
            radius: best_round.1,
        },
        best_round.0,
    ));
    // Continuous: per smoothing, best radius (coarse then refined).
    let mut cont: Vec<(f64, f64, f64)> = Vec::new();
    for &s in &smoothing_grid {
        let mut best = (f64::INFINITY, 0.0);
        for &r in radii.iter().step_by(2) {
            let res = fitter.residual(&Shape::ContinuousRect {
                radius: r,
                smoothing: s,
            })?;
            if res < best.0 {
                best = (res, r);
            }
        }
        for r in grid(
            (best.1 - 1.0).max(0.5),
            (best.1 + 1.0).min(half.max(0.5)),
            0.25,
        ) {
            let res = fitter.residual(&Shape::ContinuousRect {
                radius: r,
                smoothing: s,
            })?;
            if res < best.0 {
                best = (res, r);
            }
        }
        cont.push((s, best.1, best.0));
    }
    let best_cont = cont
        .iter()
        .copied()
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .expect("smoothing grid");
    families.push((
        "continuous_rect".into(),
        Shape::ContinuousRect {
            radius: best_cont.1,
            smoothing: best_cont.0,
        },
        best_cont.2,
    ));
    // Truncated superellipse.
    let mut best_trunc = (f64::INFINITY, 0.0, 4.0);
    for &n in &exponent_grid {
        for &r in radii.iter().step_by(2) {
            let res = fitter.residual(&Shape::TruncatedSuperellipse {
                radius: r,
                exponent: n,
            })?;
            if res < best_trunc.0 {
                best_trunc = (res, r, n);
            }
        }
    }
    families.push((
        "truncated_superellipse".into(),
        Shape::TruncatedSuperellipse {
            radius: best_trunc.1,
            exponent: best_trunc.2,
        },
        best_trunc.0,
    ));
    families.sort_by(|a, b| a.2.total_cmp(&b.2));
    let best = families[0].2;
    let keep_under = best * (1.0 + options.ambiguity_margin) + options.noise_floor;
    let kept: Vec<_> = families
        .iter()
        .filter(|f| f.2 <= keep_under)
        .cloned()
        .collect();

    // Identifiability within the continuous family.
    let smoothing_fits: Vec<f64> = cont
        .iter()
        .filter(|c| c.2 <= best_cont.2 * (1.0 + options.ambiguity_margin) + options.noise_floor)
        .map(|c| c.0)
        .collect();
    let s_lo = smoothing_fits.iter().copied().fold(f64::INFINITY, f64::min);
    let s_hi = smoothing_fits
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let mut unidentifiable = vec![
        "motion (static image)".to_string(),
        "translucency / backdrop response (single view over a uniform backdrop)".to_string(),
        "dark-scheme colors (one scheme observed)".to_string(),
    ];
    if s_hi - s_lo >= 0.4 {
        unidentifiable.push(format!("corner smoothing (fits from {s_lo} to {s_hi})"));
    }
    if features.accent.is_none() {
        unidentifiable.push("accent (no chromatic element visible)".into());
    }
    let mut next_evidence = vec![
        "a second viewport size to separate absolute from relative corner extent".to_string(),
        "the same surface over a high-frequency backdrop to identify glass or frost".to_string(),
        "the dark scheme".to_string(),
    ];
    if kept.len() > 1 {
        next_evidence.insert(
            0,
            format!(
                "a larger or higher-scale capture of a corner to separate {}",
                kept.iter()
                    .map(|k| k.0.as_str())
                    .collect::<Vec<_>>()
                    .join(" vs ")
            ),
        );
    }

    let material_estimate = if features.fill_std > 0.004 && features.vertical_slope.abs() < 0.01 {
        ("paper", Origin::Fitted)
    } else if features.vertical_slope.abs() >= 0.01 {
        ("gradient", Origin::Fitted)
    } else {
        ("pigment", Origin::Observed)
    };

    let mut candidates = Vec::new();
    for (i, (family, shape, residual)) in kept.iter().enumerate() {
        let label = format!("{} {}", (b'A' + i as u8) as char, family);
        let recipe = candidate_recipe(&base, shape, level, height, options.role, &label, limits)?;
        let mut estimates = vec![
            Estimate {
                name: "canvas".into(),
                value: features.ground.clone(),
                origin: Origin::Observed,
                interval: None,
            },
            Estimate {
                name: "surface fill".into(),
                value: features.fill.clone(),
                origin: Origin::Observed,
                interval: None,
            },
            Estimate {
                name: "surface size (logical px)".into(),
                value: format!("{:.2} x {:.2}", rect.width, rect.height),
                origin: Origin::Observed,
                interval: None,
            },
            Estimate {
                name: "shape family".into(),
                value: family.clone(),
                origin: Origin::Fitted,
                interval: None,
            },
            Estimate {
                name: "elevation".into(),
                value: format!("{level:?} ({height}px)").to_lowercase(),
                origin: Origin::Fitted,
                interval: None,
            },
            Estimate {
                name: "material".into(),
                value: material_estimate.0.into(),
                origin: material_estimate.1,
                interval: None,
            },
            Estimate {
                name: "accent".into(),
                value: features.accent.clone().unwrap_or_else(|| "#7b3a2c".into()),
                origin: if features.accent.is_some() {
                    Origin::Observed
                } else {
                    Origin::Prior
                },
                interval: None,
            },
            Estimate {
                name: "motion".into(),
                value: "spring 400/40 (Calm)".into(),
                origin: Origin::Prior,
                interval: None,
            },
        ];
        match shape {
            Shape::RoundedRect { radius } => estimates.push(Estimate {
                name: "corner radius".into(),
                value: format!("{radius}"),
                origin: Origin::Fitted,
                interval: Some((radius - radius_step, radius + radius_step)),
            }),
            Shape::ContinuousRect { radius, smoothing } => {
                estimates.push(Estimate {
                    name: "corner extent".into(),
                    value: format!("{radius}"),
                    origin: Origin::Fitted,
                    interval: Some((radius - 0.25, radius + 0.25)),
                });
                let ident = s_hi - s_lo < 0.4;
                estimates.push(Estimate {
                    name: "corner smoothing".into(),
                    value: format!("{smoothing}"),
                    origin: if ident {
                        Origin::Fitted
                    } else {
                        Origin::Unidentifiable
                    },
                    interval: Some((s_lo, s_hi)),
                });
            }
            Shape::TruncatedSuperellipse { radius, exponent } => {
                estimates.push(Estimate {
                    name: "corner extent".into(),
                    value: format!("{radius}"),
                    origin: Origin::Fitted,
                    interval: Some((radius - 1.0, radius + 1.0)),
                });
                estimates.push(Estimate {
                    name: "exponent".into(),
                    value: format!("{exponent}"),
                    origin: Origin::Fitted,
                    interval: None,
                });
            }
            _ => {}
        }
        candidates.push(Candidate {
            label,
            shape: shape.clone(),
            elevation: level,
            elevation_height: height,
            residual: *residual,
            recipe,
            estimates,
        });
    }

    Ok(Inference {
        method: Method {
            version: METHOD_VERSION.into(),
            objective: "RMS of sRGB channel differences (8-bit units) between the evidence and the reference raster over both top corner patches; elevation by RMS luminance below the surface".into(),
            ambiguity_margin: options.ambiguity_margin,
            radius_step,
            smoothing_grid,
            exponent_grid,
            elevation_grid,
        },
        role: options.role,
        features,
        candidates,
        unidentifiable,
        next_evidence,
    })
}

fn level_for(h: f64) -> ElevationLevel {
    if h < 0.0 {
        ElevationLevel::Recessed
    } else if h == 0.0 {
        ElevationLevel::Ground
    } else if h <= 4.0 {
        ElevationLevel::Raised
    } else if h <= 12.0 {
        ElevationLevel::Floating
    } else {
        ElevationLevel::Overlay
    }
}

fn candidate_recipe(
    base: &Recipe,
    shape: &Shape,
    level: ElevationLevel,
    height: f64,
    role: Role,
    label: &str,
    limits: &Limits,
) -> DesignResult<Recipe> {
    let shape_node = match shape {
        Shape::Rect => Node::new("shape.rect"),
        Shape::RoundedRect { radius } => {
            Node::new("shape.rounded_rect").with("radius", ParamValue::px(*radius))
        }
        Shape::ContinuousRect { radius, smoothing } => Node::new("shape.continuous_rect")
            .with("radius", ParamValue::px(*radius))
            .with("smoothing", ParamValue::number(*smoothing)),
        Shape::TruncatedSuperellipse { radius, exponent } => {
            Node::new("shape.truncated_superellipse")
                .with("radius", ParamValue::px(*radius))
                .with("exponent", ParamValue::number(*exponent))
        }
        other => {
            return Err(DesignError::InvalidParam {
                node: "infer".into(),
                param: "shape".into(),
                reason: format!("{} is not a fitted family", other.kind_name()),
            })
        }
    };
    let level_name = format!("{level:?}").to_lowercase();
    let mut elevation = Node::new("elevation")
        .with("level", ParamValue::text(&level_name))
        .with("lighting", ParamValue::reference("light"));
    if (height - level.height()).abs() > 1e-9 {
        elevation = elevation.with("height", ParamValue::px(height));
    }
    let mut r = base.clone();
    for edit in [
        Edit::AddNode {
            node: "inferred.shape".into(),
            value: shape_node,
        },
        Edit::AddNode {
            node: "inferred.material".into(),
            value: Node::new("material.pigment").with("role", ParamValue::text("elevated")),
        },
        Edit::AddNode {
            node: "inferred.elevation".into(),
            value: elevation,
        },
        Edit::Bind {
            role,
            slot: Slot::Shape,
            node: Some("inferred.shape".into()),
        },
        Edit::Bind {
            role,
            slot: Slot::Material,
            node: Some("inferred.material".into()),
        },
        Edit::Bind {
            role,
            slot: Slot::Elevation,
            node: Some("inferred.elevation".into()),
        },
        Edit::Rename {
            name: format!("Inferred {label}"),
        },
    ] {
        r = r.apply(&edit, limits)?;
    }
    Ok(r)
}

/// Feature-level comparison of two images (held-out checks, PL-005).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureComparison {
    pub ground_delta_e: f64,
    pub fill_delta_e: f64,
    pub size_error_px: f64,
}

pub fn compare_features(a: &Image, b: &Image, scale: f64) -> DesignResult<FeatureComparison> {
    let (fa, fb) = (measure(a, scale)?, measure(b, scale)?);
    let c = |h: &str| Srgb::from_hex(h);
    Ok(FeatureComparison {
        ground_delta_e: dist(c(&fa.ground)?, c(&fb.ground)?),
        fill_delta_e: dist(c(&fa.fill)?, c(&fb.fill)?),
        size_error_px: (fa.rect.width - fb.rect.width)
            .abs()
            .max((fa.rect.height - fb.rect.height).abs()),
    })
}
