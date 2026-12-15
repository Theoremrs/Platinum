//! Material hypotheses from registered evidence frames (PL-004, PL-AT-05).
//!
//! One capture of a surface over a uniform backdrop cannot separate an opaque
//! fill from a translucent tint over that backdrop: every opacity in a
//! feasible interval reproduces the observed fill exactly, and glass has no
//! backdrop detail to blur. This module keeps every hypothesis the evidence
//! does not rule out, names the observation that would separate them, and
//! narrows them when that observation arrives:
//!
//! - a second frame of the same surface, registered with the first, over a
//!   changed backdrop. Pigment transmits nothing, frost transmits backdrop
//!   detail and backdrop mean equally, glass blurs detail more than the mean.
//!   When the capturer controlled the backdrop it is declared and every
//!   hypothesis is fitted by forward rendering with the reference raster;
//!   otherwise transmission is estimated statistically under a declared
//!   stationarity assumption.
//! - an authorized source fact (a declared style, token or code reading).
//!   Facts filter hypotheses with [`Origin::SourceVerified`]; a fact that
//!   contradicts the pixels is reported as a conflict, never resolved silently.
//!
//! Static frames never yield motion, and nothing here claims a shader.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::color::{linear_to_srgb, srgb_to_linear, Srgb};
use crate::error::{DesignError, DesignResult};
use crate::geometry::Shape;
use crate::graph::{Node, ParamValue};
use crate::infer::{measure, Features, Origin};
use crate::limits::Limits;
use crate::material::Material;
use crate::palette::{ColorRole, Pin, Scheme};
use crate::raster::{render_window, Backdrop, Image, Rect, Scene, Specimen, Window};
use crate::recipe::{Edit, Recipe, ResolveOptions, ResolvedDesign, Role, Scope, Slot};

pub const MATERIAL_METHOD_VERSION: &str = "theorem.design-infer-material/1";

/// Glass blur grid (logical px). Glass with blur below 1px and no refraction
/// is optically the frost hypothesis and is reported as such.
const GLASS_BLURS: [f64; 6] = [1.0, 2.0, 4.0, 8.0, 14.0, 24.0];
const GLASS_REFRACTIONS: [f64; 3] = [0.0, 4.0, 8.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialOptions {
    /// Device pixels per logical pixel in every frame.
    pub scale: f64,
    pub scheme: Scheme,
    pub role: Role,
    /// Logical px between the surface and the backdrop ring used for statistics.
    pub ring_gap: f64,
    /// Opacity grid step.
    pub opacity_step: f64,
    /// Transmitted fraction below which the backdrop counts as not visible.
    pub transmission_floor: f64,
    /// Detail-to-mean transmission ratio at or above which blur is ruled out.
    pub unblurred_ratio: f64,
    /// Ratio below which frost (which never blurs) is ruled out.
    pub frost_min_ratio: f64,
    /// Half-width of the opacity interval from a statistical estimate.
    pub statistical_tolerance: f64,
    /// Keep hypotheses whose residual is within `best * (1 + margin) + floor`.
    pub ambiguity_margin: f64,
    pub noise_floor: f64,
}

impl Default for MaterialOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            scheme: Scheme::Light,
            role: Role::Composer,
            ring_gap: 16.0,
            opacity_step: 0.01,
            transmission_floor: 0.05,
            unblurred_ratio: 0.8,
            frost_min_ratio: 0.6,
            statistical_tolerance: 0.08,
            ambiguity_margin: 0.15,
            noise_floor: 0.6,
        }
    }
}

/// One capture. Every frame after the primary must be registered with it:
/// same size and scale, the surface at the same place.
#[derive(Debug, Clone)]
pub struct EvidenceFrame<'a> {
    pub id: String,
    pub image: &'a Image,
    /// The backdrop behind the surface when the capturer controlled it.
    /// `None` means unknown; the primary frame is always measured as uniform.
    pub backdrop: Option<Backdrop>,
}

/// A material fact read from an authorized source, never from pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclaredMaterial {
    pub source_id: String,
    /// pigment, paper, gradient, frost or glass.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blur: Option<f64>,
}

/// Linear-light luminance statistics of one frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameMeasurement {
    pub frame: String,
    pub backdrop_declared: bool,
    pub ring_mean: f64,
    pub ring_activity: f64,
    pub interior_mean: f64,
    pub interior_activity: f64,
    pub interior_hex: String,
    /// Fraction of the backdrop mean change seen through the surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_transmission: Option<f64>,
    /// Fraction of backdrop detail (standard deviation) seen through the surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_transmission: Option<f64>,
    /// `detail / mean`: 1 for an unblurred tint, below 1 when blurred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_ratio: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HypothesisStatus {
    Retained,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rejection {
    /// Frame id or source id.
    pub by: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialHypothesis {
    pub kind: String,
    /// The material with its tint carried by [`ColorRole::Elevated`].
    pub material: Material,
    /// Tint in the observed scheme.
    pub tint: String,
    pub opacity: f64,
    pub opacity_interval: (f64, f64),
    /// Extra parameter estimates (blur, refraction, grain) with intervals.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, (f64, f64)>,
    pub origin: Origin,
    pub status: HypothesisStatus,
    /// Frame id -> RMS interior residual (8-bit channel units) of the forward render.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub residuals: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub support: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected_by: Vec<Rejection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equivalent_to: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialMethod {
    pub version: String,
    pub objective: String,
    pub glass_blurs: Vec<f64>,
    pub glass_refractions: Vec<f64>,
    pub options: MaterialOptions,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialInference {
    pub method: MaterialMethod,
    pub role: Role,
    pub features: Features,
    pub frames: Vec<FrameMeasurement>,
    pub hypotheses: Vec<MaterialHypothesis>,
    /// What separates the retained hypotheses; empty when one remains.
    pub distinguishing: Vec<String>,
    /// Frames and sources that removed hypotheses or narrowed intervals.
    pub narrowed_by: Vec<String>,
    /// Source facts that contradict the pixels; reported, never resolved.
    pub conflicts: Vec<String>,
    pub unidentifiable: Vec<String>,
}

impl MaterialInference {
    pub fn retained(&self) -> Vec<&MaterialHypothesis> {
        self.hypotheses
            .iter()
            .filter(|h| h.status == HypothesisStatus::Retained)
            .collect()
    }
    pub fn hypothesis(&self, kind: &str) -> Option<&MaterialHypothesis> {
        self.hypotheses.iter().find(|h| h.kind == kind)
    }
}

fn lin(c: Srgb) -> [f64; 3] {
    [
        srgb_to_linear(c.r),
        srgb_to_linear(c.g),
        srgb_to_linear(c.b),
    ]
}

fn from_lin(v: [f64; 3]) -> Srgb {
    Srgb::new(
        linear_to_srgb(v[0].clamp(0.0, 1.0)),
        linear_to_srgb(v[1].clamp(0.0, 1.0)),
        linear_to_srgb(v[2].clamp(0.0, 1.0)),
    )
}

/// Tint that, at `alpha` over `ground`, reproduces `fill` (linear light).
fn tint_for(fill: Srgb, ground: Srgb, alpha: f64) -> Srgb {
    let (f, g) = (lin(fill), lin(ground));
    from_lin([0, 1, 2].map(|i| (f[i] - (1.0 - alpha) * g[i]) / alpha))
}

/// Smallest opacity whose tint stays in gamut.
fn min_opacity(fill: Srgb, ground: Srgb) -> f64 {
    let (f, g) = (lin(fill), lin(ground));
    let mut lo: f64 = 0.0;
    for i in 0..3 {
        if f[i] > g[i] + 1e-9 {
            lo = lo.max((f[i] - g[i]) / (1.0 - g[i]).max(1e-9));
        } else if f[i] < g[i] - 1e-9 {
            lo = lo.max(1.0 - f[i] / g[i].max(1e-9));
        }
    }
    lo
}

struct Regions {
    interior: Window,
    ring_inner: [f64; 4],
}

fn regions(rect: Rect, scale: f64, gap: f64, img: &Image) -> DesignResult<Regions> {
    let inset = (rect.width.min(rect.height) * 0.2).max(2.0);
    let ix0 = ((rect.x + inset) * scale).ceil().max(0.0) as u32;
    let iy0 = ((rect.y + inset) * scale).ceil().max(0.0) as u32;
    let ix1 = (((rect.x + rect.width - inset) * scale).floor().max(0.0) as u32).min(img.width);
    let iy1 = (((rect.y + rect.height - inset) * scale).floor().max(0.0) as u32).min(img.height);
    if ix1 <= ix0 + 1 || iy1 <= iy0 + 1 {
        return Err(DesignError::InvalidParam {
            node: "material".into(),
            param: "surface".into(),
            reason: "surface interior too small to measure".into(),
        });
    }
    Ok(Regions {
        interior: [ix0, iy0, ix1, iy1],
        ring_inner: [
            (rect.x - gap) * scale,
            (rect.y - gap) * scale,
            (rect.x + rect.width + gap) * scale,
            (rect.y + rect.height + gap) * scale,
        ],
    })
}

fn stats(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    (mean, var.sqrt())
}

fn measure_frame(frame: &EvidenceFrame<'_>, r: &Regions) -> (FrameMeasurement, Vec<f64>) {
    let img = frame.image;
    let [ix0, iy0, ix1, iy1] = r.interior;
    let mut inner = Vec::new();
    let mut inner_colors = [0.0; 3];
    for y in iy0..iy1 {
        for x in ix0..ix1 {
            let c = img.get(x, y);
            inner.push(c.relative_luminance());
            let l = lin(c);
            for i in 0..3 {
                inner_colors[i] += l[i];
            }
        }
    }
    let n = inner.len().max(1) as f64;
    let mut ring = Vec::new();
    let [rx0, ry0, rx1, ry1] = r.ring_inner;
    for y in 0..img.height {
        for x in 0..img.width {
            let (fx, fy) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            if fx < rx0 || fx > rx1 || fy < ry0 || fy > ry1 {
                ring.push(img.get(x, y).relative_luminance());
            }
        }
    }
    let (ring_mean, ring_activity) = stats(&ring);
    let (interior_mean, interior_activity) = stats(&inner);
    let mean_color = from_lin(inner_colors.map(|v| v / n));
    (
        FrameMeasurement {
            frame: frame.id.clone(),
            backdrop_declared: frame.backdrop.is_some(),
            ring_mean,
            ring_activity,
            interior_mean,
            interior_activity,
            interior_hex: mean_color.to_hex(),
            mean_transmission: None,
            detail_transmission: None,
            detail_ratio: None,
        },
        ring,
    )
}

/// Forward model shared by every hypothesis: the measured ground, the surface
/// at the measured rect, and the frame's backdrop.
struct Forward<'a> {
    base: ResolvedDesign,
    role: Role,
    scheme: Scheme,
    interior: Window,
    scale: f64,
    rect: Rect,
    size: (u32, u32),
    frame: &'a Image,
}

impl Forward<'_> {
    fn residual(&self, backdrop: Backdrop, material: &Material, tint: Srgb) -> DesignResult<f64> {
        let mut design = self.base.clone();
        {
            let r = design.roles.get_mut(&self.role).expect("role resolved");
            r.material = material.clone();
            r.effective_material = material.clone();
            r.shape = Shape::Rect;
        }
        let mut pal = design.palette_for(self.role).clone();
        let scheme = match self.scheme {
            Scheme::Light => &mut pal.light,
            Scheme::Dark => &mut pal.dark,
        };
        if let Some(c) = scheme.colors.get_mut(&ColorRole::Elevated) {
            c.hex = tint.to_hex();
        }
        design.role_palettes.insert(self.role, pal);
        let scene = Scene {
            size: crate::geometry::Size::new(
                f64::from(self.size.0) / self.scale,
                f64::from(self.size.1) / self.scale,
            ),
            scale: self.scale,
            scheme: self.scheme,
            backdrop,
            items: vec![Specimen {
                role: self.role,
                rect: self.rect,
            }],
        };
        // Glass samples outside the compared window, so render a margin.
        let margin = match material {
            Material::Glass {
                blur, refraction, ..
            } => ((blur * 0.5 + refraction + 2.0) * self.scale).ceil() as u32,
            _ => 0,
        };
        let [x0, y0, x1, y1] = self.interior;
        let window = [
            x0.saturating_sub(margin),
            y0.saturating_sub(margin),
            (x1 + margin).min(self.size.0),
            (y1 + margin).min(self.size.1),
        ];
        let out = render_window(&design, &scene, Some(window))?;
        let mut sum = 0.0;
        let mut n = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let (a, b) = (out.get(x, y), self.frame.get(x, y));
                sum += (a.r - b.r).powi(2) + (a.g - b.g).powi(2) + (a.b - b.b).powi(2);
                n += 3;
            }
        }
        Ok((sum / n.max(1) as f64).sqrt() * 255.0)
    }
}

fn base_design(
    features: &Features,
    scheme: Scheme,
    limits: &Limits,
) -> DesignResult<ResolvedDesign> {
    let pin = |hex: &str| match scheme {
        Scheme::Light => Pin {
            light: Some(hex.into()),
            dark: None,
        },
        Scheme::Dark => Pin {
            light: None,
            dark: Some(hex.into()),
        },
    };
    let base = Recipe::calm()
        .apply(
            &Edit::SetParam {
                node: "palette".into(),
                param: "canvas".into(),
                value: ParamValue::text(&features.ground),
            },
            limits,
        )?
        .apply(
            &Edit::Pin {
                scope: Scope::Global,
                role: ColorRole::Canvas,
                pin: Some(pin(&features.ground)),
            },
            limits,
        )?;
    let mut options = ResolveOptions::default();
    options.capabilities.insert("backdrop".into());
    base.resolve(&options, limits)
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn grid(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let mut v = Vec::new();
    let mut x = lo;
    while x <= hi + 1e-9 {
        v.push(round3(x));
        x += step;
    }
    v
}

fn glass(alpha: f64, blur: f64, refraction: f64) -> Material {
    Material::Glass {
        tint: ColorRole::Elevated,
        tint_opacity: alpha,
        blur,
        refraction,
        edge_light: 0.0,
    }
}

fn reject(h: &mut MaterialHypothesis, by: &str, reason: String) {
    if h.status == HypothesisStatus::Retained {
        h.status = HypothesisStatus::Rejected;
    }
    h.rejected_by.push(Rejection {
        by: by.into(),
        reason,
    });
}

/// Infer material hypotheses for the surface in `primary`, narrowed by
/// registered `frames` and authorized `declared` facts.
pub fn infer_material(
    primary: &EvidenceFrame<'_>,
    frames: &[EvidenceFrame<'_>],
    declared: &[DeclaredMaterial],
    options: &MaterialOptions,
    limits: &Limits,
) -> DesignResult<MaterialInference> {
    if !(options.scale.is_finite() && (0.25..=8.0).contains(&options.scale)) {
        return Err(DesignError::InvalidParam {
            node: "infer_material".into(),
            param: "scale".into(),
            reason: "scale outside 0.25..=8".into(),
        });
    }
    let img = primary.image;
    for f in frames {
        if f.image.width != img.width || f.image.height != img.height {
            return Err(DesignError::InvalidParam {
                node: "infer_material".into(),
                param: f.id.clone(),
                reason: format!(
                    "frame is {}x{}, the primary is {}x{}; frames must be registered",
                    f.image.width, f.image.height, img.width, img.height
                ),
            });
        }
    }
    let features = measure(img, options.scale)?;
    let ground = Srgb::from_hex(&features.ground)?;
    let fill = Srgb::from_hex(&features.fill)?;
    let r = regions(features.rect, options.scale, options.ring_gap, img)?;
    let (primary_m, _) = measure_frame(primary, &r);
    let forward_base = base_design(&features, options.scheme, limits)?;
    fn forward<'a>(
        base: &ResolvedDesign,
        options: &MaterialOptions,
        r: &Regions,
        rect: Rect,
        size: (u32, u32),
        frame: &'a Image,
    ) -> Forward<'a> {
        Forward {
            base: base.clone(),
            role: options.role,
            scheme: options.scheme,
            interior: r.interior,
            scale: options.scale,
            rect,
            size,
            frame,
        }
    }
    let size = (img.width, img.height);

    // Hypotheses from the primary frame over its uniform backdrop.
    let alpha_lo = round3(min_opacity(fill, ground).max(options.opacity_step));
    let alpha_hi = round3(1.0 - options.opacity_step);
    let textured = features.fill_std > 0.004 && features.vertical_slope.abs() < 0.01;
    let sloped = features.vertical_slope.abs() >= 0.01;
    let mut hyps: Vec<MaterialHypothesis> = Vec::new();
    let new = |kind: &str,
               material: Material,
               tint: Srgb,
               opacity: f64,
               interval: (f64, f64),
               origin: Origin| MaterialHypothesis {
        kind: kind.into(),
        material,
        tint: tint.to_hex(),
        opacity,
        opacity_interval: interval,
        parameters: BTreeMap::new(),
        origin,
        status: HypothesisStatus::Retained,
        residuals: BTreeMap::new(),
        support: Vec::new(),
        rejected_by: Vec::new(),
        equivalent_to: Vec::new(),
    };
    let mut pigment = new(
        "pigment",
        Material::Pigment {
            role: ColorRole::Elevated,
        },
        fill,
        1.0,
        (1.0, 1.0),
        Origin::Observed,
    );
    let mid = round3((alpha_lo + alpha_hi) / 2.0);
    let mut frost = new(
        "frost",
        Material::Frost {
            role: ColorRole::Elevated,
            opacity: mid,
        },
        tint_for(fill, ground, mid),
        mid,
        (alpha_lo, alpha_hi),
        Origin::Unidentifiable,
    );
    frost
        .equivalent_to
        .push("glass with blur below 1px and no refraction".into());
    let mut glass_h = new(
        "glass",
        glass(mid, 14.0, 0.0),
        tint_for(fill, ground, mid),
        mid,
        (alpha_lo, alpha_hi),
        Origin::Unidentifiable,
    );
    glass_h.parameters.insert("blur".into(), (0.0, 64.0));
    glass_h.parameters.insert("refraction".into(), (0.0, 32.0));
    glass_h
        .equivalent_to
        .push("frost over a uniform backdrop: blur and refraction have nothing to act on".into());
    if alpha_lo > alpha_hi {
        let why = format!(
            "no in-gamut tint reproduces fill {} over ground {}",
            features.fill, features.ground
        );
        reject(&mut frost, &primary.id, why.clone());
        reject(&mut glass_h, &primary.id, why);
    }
    if textured || sloped {
        let what = if textured {
            format!(
                "interior luminance varies (std {:.4}) without a slope",
                features.fill_std
            )
        } else {
            format!(
                "interior luminance has a vertical slope of {:.4}",
                features.vertical_slope
            )
        };
        for h in [&mut pigment, &mut frost, &mut glass_h] {
            reject(
                h,
                &primary.id,
                format!("{what}; a flat fill over a uniform backdrop is uniform"),
            );
        }
    }
    let flat_support = format!(
        "reproduces the interior mean {} over the uniform ground {} of frame {}",
        primary_m.interior_hex, features.ground, primary.id
    );
    for h in [&mut pigment, &mut frost, &mut glass_h] {
        if h.status == HypothesisStatus::Retained {
            h.support.push(flat_support.clone());
        }
    }
    hyps.push(pigment);
    hyps.push(frost);
    hyps.push(glass_h);
    if textured {
        let grain = (primary_m.interior_activity / (fill.relative_luminance().max(1e-3))
            * 4.0
            * 3f64.sqrt())
        .clamp(0.0, 1.0);
        let mut paper = new(
            "paper",
            Material::Paper {
                role: ColorRole::Elevated,
                grain: round3(grain),
                seed: 1,
            },
            fill,
            1.0,
            (1.0, 1.0),
            Origin::Fitted,
        );
        paper.parameters.insert(
            "grain".into(),
            (round3(grain * 0.5), round3((grain * 1.5).min(1.0))),
        );
        paper.support.push(format!(
            "interior texture std {:.4} with no slope",
            features.fill_std
        ));
        hyps.push(paper);
    }
    if sloped {
        let mut g = new(
            "gradient",
            Material::Gradient {
                from: ColorRole::Elevated,
                to: ColorRole::Panel,
            },
            fill,
            1.0,
            (1.0, 1.0),
            Origin::Fitted,
        );
        g.support
            .push(format!("vertical slope {:.4}", features.vertical_slope));
        hyps.push(g);
    }

    // Forward residuals on the primary frame (uniform backdrop) for the flat family.
    {
        let fwd = forward(&forward_base, options, &r, features.rect, size, img);
        for h in hyps
            .iter_mut()
            .filter(|h| matches!(h.kind.as_str(), "pigment" | "frost" | "glass"))
        {
            let tint = Srgb::from_hex(&h.tint)?;
            let res = fwd.residual(Backdrop::None, &h.material, tint)?;
            h.residuals.insert(primary.id.clone(), round3(res));
        }
    }

    let mut measurements = vec![primary_m.clone()];
    let mut narrowed_by = Vec::new();
    let mut notes = Vec::new();
    for frame in frames {
        let (mut m, _) = measure_frame(frame, &r);
        let dm = m.ring_mean - primary_m.ring_mean;
        if dm.abs() > 0.005 {
            m.mean_transmission = Some(round3((m.interior_mean - primary_m.interior_mean) / dm));
        }
        if m.ring_activity > 0.01 {
            let extra = (m.interior_activity.powi(2) - primary_m.interior_activity.powi(2))
                .max(0.0)
                .sqrt();
            m.detail_transmission = Some(round3(extra / m.ring_activity));
        }
        if let (Some(t), Some(d)) = (m.mean_transmission, m.detail_transmission) {
            if t > options.transmission_floor {
                m.detail_ratio = Some(round3(d / t));
            }
        }
        let informative = m.mean_transmission.is_some() || m.detail_transmission.is_some();
        if !informative {
            notes.push(format!("frame {}: the backdrop did not change from the primary; it carries no material evidence", frame.id));
            measurements.push(m);
            continue;
        }
        match frame.backdrop {
            Some(backdrop) => {
                narrow_forward(
                    &mut hyps,
                    &forward(&forward_base, options, &r, features.rect, size, frame.image),
                    backdrop,
                    frame,
                    fill,
                    ground,
                    options,
                )?;
            }
            None => narrow_statistical(&mut hyps, &m, &frame.id, options),
        }
        narrowed_by.push(format!(
            "frame {} ({})",
            frame.id,
            if frame.backdrop.is_some() {
                "declared backdrop, forward fit"
            } else {
                "unknown backdrop, stationary statistics"
            }
        ));
        measurements.push(m);
    }

    // Source facts.
    let mut conflicts = Vec::new();
    for d in declared {
        let Some(idx) = hyps.iter().position(|h| h.kind == d.kind) else {
            conflicts.push(format!(
                "{} declares material {} which no frame supports as a hypothesis",
                d.source_id, d.kind
            ));
            continue;
        };
        if hyps[idx].status == HypothesisStatus::Rejected {
            let why = hyps[idx]
                .rejected_by
                .iter()
                .map(|r| format!("{}: {}", r.by, r.reason))
                .collect::<Vec<_>>()
                .join("; ");
            conflicts.push(format!(
                "{} declares {}, but the pixels rule it out ({why})",
                d.source_id, d.kind
            ));
            continue;
        }
        if let Some(op) = d.opacity {
            let (lo, hi) = hyps[idx].opacity_interval;
            if op < lo - 1e-9 || op > hi + 1e-9 {
                conflicts.push(format!(
                    "{} declares opacity {op}, outside the fitted interval {lo}..{hi}",
                    d.source_id
                ));
                continue;
            }
            let h = &mut hyps[idx];
            h.opacity = op;
            h.opacity_interval = (op, op);
            h.tint = tint_for(fill, ground, op).to_hex();
            h.material = match &h.material {
                Material::Frost { role, .. } => Material::Frost {
                    role: *role,
                    opacity: op,
                },
                Material::Glass {
                    tint,
                    blur,
                    refraction,
                    edge_light,
                    ..
                } => Material::Glass {
                    tint: *tint,
                    tint_opacity: op,
                    blur: *blur,
                    refraction: *refraction,
                    edge_light: *edge_light,
                },
                other => other.clone(),
            };
        }
        if let (
            Some(b),
            Material::Glass {
                tint,
                tint_opacity,
                refraction,
                edge_light,
                ..
            },
        ) = (d.blur, hyps[idx].material.clone())
        {
            let h = &mut hyps[idx];
            h.material = Material::Glass {
                tint,
                tint_opacity,
                blur: b,
                refraction,
                edge_light,
            };
            h.parameters.insert("blur".into(), (b, b));
        }
        hyps[idx].origin = Origin::SourceVerified;
        hyps[idx]
            .support
            .push(format!("declared by {}", d.source_id));
        for (i, h) in hyps.iter_mut().enumerate() {
            if i != idx {
                reject(
                    h,
                    &d.source_id,
                    format!("{} declares {}", d.source_id, d.kind),
                );
            }
        }
        narrowed_by.push(format!("source {}", d.source_id));
    }

    let retained: Vec<&MaterialHypothesis> = hyps
        .iter()
        .filter(|h| h.status == HypothesisStatus::Retained)
        .collect();
    let mut distinguishing = Vec::new();
    if retained.len() > 1 {
        let kinds: Vec<&str> = retained.iter().map(|h| h.kind.as_str()).collect();
        distinguishing.push(format!(
            "the same surface over a registered high-frequency backdrop separates {}: pigment transmits nothing, frost transmits backdrop detail and mean equally, glass blurs detail more than the mean",
            kinds.join(" vs ")
        ));
        distinguishing.push(
            "an authorized source fact for this surface (declared style, token or code)".into(),
        );
    }
    let mut unidentifiable = vec!["motion (static frames)".to_string()];
    for h in &retained {
        let (lo, hi) = h.opacity_interval;
        if hi - lo > options.opacity_step * 2.0 {
            unidentifiable.push(format!("{} opacity (fits from {lo} to {hi})", h.kind));
        }
        for (name, (lo, hi)) in &h.parameters {
            if hi - lo > 1e-9 {
                unidentifiable.push(format!("{} {name} (fits from {lo} to {hi})", h.kind));
            }
        }
    }
    unidentifiable.extend(notes);

    Ok(MaterialInference {
        method: MaterialMethod {
            version: MATERIAL_METHOD_VERSION.into(),
            objective: "RMS of sRGB channel differences (8-bit units) between each frame and the reference raster over the surface interior (rect inset by 20% of its short side); statistics are linear-light luminance means and standard deviations of the interior and of the ring outside the surface".into(),
            glass_blurs: GLASS_BLURS.to_vec(),
            glass_refractions: GLASS_REFRACTIONS.to_vec(),
            options: options.clone(),
        },
        role: options.role,
        features,
        frames: measurements,
        hypotheses: hyps,
        distinguishing,
        narrowed_by,
        conflicts,
        unidentifiable,
    })
}

/// Fit each flat hypothesis by forward rendering against a frame with a
/// declared backdrop, then keep those within the ambiguity rule.
fn narrow_forward(
    hyps: &mut [MaterialHypothesis],
    fwd: &Forward<'_>,
    backdrop: Backdrop,
    frame: &EvidenceFrame<'_>,
    fill: Srgb,
    ground: Srgb,
    options: &MaterialOptions,
) -> DesignResult<()> {
    let mut best_by_kind: BTreeMap<String, f64> = BTreeMap::new();
    for h in hyps
        .iter_mut()
        .filter(|h| h.status == HypothesisStatus::Retained)
    {
        match h.kind.as_str() {
            "pigment" => {
                let res = fwd.residual(backdrop, &h.material, Srgb::from_hex(&h.tint)?)?;
                h.residuals.insert(frame.id.clone(), round3(res));
                best_by_kind.insert(h.kind.clone(), res);
            }
            "frost" => {
                let (lo, hi) = h.opacity_interval;
                let mut fits = Vec::new();
                for a in grid(lo, hi, options.opacity_step) {
                    let m = Material::Frost {
                        role: ColorRole::Elevated,
                        opacity: a,
                    };
                    fits.push((a, fwd.residual(backdrop, &m, tint_for(fill, ground, a))?));
                }
                let (a, res) = fits
                    .iter()
                    .copied()
                    .min_by(|x, y| x.1.total_cmp(&y.1))
                    .expect("frost grid");
                let keep = res * (1.0 + options.ambiguity_margin) + options.noise_floor;
                let within: Vec<f64> = fits.iter().filter(|f| f.1 <= keep).map(|f| f.0).collect();
                h.opacity = a;
                h.opacity_interval = (
                    within.iter().copied().fold(f64::INFINITY, f64::min),
                    within.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                );
                h.material = Material::Frost {
                    role: ColorRole::Elevated,
                    opacity: a,
                };
                h.tint = tint_for(fill, ground, a).to_hex();
                h.origin = Origin::Fitted;
                h.residuals.insert(frame.id.clone(), round3(res));
                h.support.push(format!(
                    "frame {}: forward fit opacity {a} (interval {:?})",
                    frame.id, h.opacity_interval
                ));
                best_by_kind.insert(h.kind.clone(), res);
            }
            "glass" => {
                let (lo, hi) = h.opacity_interval;
                let mut best = (f64::INFINITY, 0.0, 0.0, 0.0);
                let mut fits = Vec::new();
                for &b in &GLASS_BLURS {
                    for &rf in &GLASS_REFRACTIONS {
                        for a in grid(lo, hi, (options.opacity_step * 4.0).max(0.02)) {
                            let res = fwd.residual(
                                backdrop,
                                &glass(a, b, rf),
                                tint_for(fill, ground, a),
                            )?;
                            fits.push((a, b, rf, res));
                            if res < best.0 {
                                best = (res, a, b, rf);
                            }
                        }
                    }
                }
                let (res, a, b, rf) = best;
                let keep = res * (1.0 + options.ambiguity_margin) + options.noise_floor;
                let within: Vec<_> = fits.iter().filter(|f| f.3 <= keep).collect();
                let span = |pick: fn(&&(f64, f64, f64, f64)) -> f64| {
                    (
                        within.iter().map(pick).fold(f64::INFINITY, f64::min),
                        within.iter().map(pick).fold(f64::NEG_INFINITY, f64::max),
                    )
                };
                h.opacity = a;
                h.opacity_interval = span(|f| f.0);
                h.parameters.insert("blur".into(), span(|f| f.1));
                h.parameters.insert("refraction".into(), span(|f| f.2));
                h.material = glass(a, b, rf);
                h.tint = tint_for(fill, ground, a).to_hex();
                h.origin = Origin::Fitted;
                h.residuals.insert(frame.id.clone(), round3(res));
                best_by_kind.insert(h.kind.clone(), res);
            }
            _ => {}
        }
    }
    let Some(best) = best_by_kind.values().copied().min_by(f64::total_cmp) else {
        return Ok(());
    };
    let keep = best * (1.0 + options.ambiguity_margin) + options.noise_floor;
    let best_kind = best_by_kind
        .iter()
        .find(|(_, v)| **v == best)
        .map(|(k, _)| k.clone())
        .unwrap_or_default();
    for h in hyps.iter_mut() {
        if let Some(res) = best_by_kind.get(&h.kind) {
            if *res > keep {
                reject(
                    h,
                    &frame.id,
                    format!("forward residual {:.3} exceeds the keep bound {:.3} set by {best_kind} ({:.3})", res, keep, best),
                );
            }
        }
    }
    Ok(())
}

/// Narrow with transmission statistics when the backdrop is unknown. Assumes
/// the hidden backdrop under the surface has the statistics of the visible ring.
fn narrow_statistical(
    hyps: &mut [MaterialHypothesis],
    m: &FrameMeasurement,
    frame: &str,
    options: &MaterialOptions,
) {
    let t = m
        .mean_transmission
        .unwrap_or(0.0)
        .max(m.detail_transmission.unwrap_or(0.0));
    for h in hyps
        .iter_mut()
        .filter(|h| h.status == HypothesisStatus::Retained)
    {
        match h.kind.as_str() {
            "pigment" | "paper" | "gradient" => {
                if t > options.transmission_floor {
                    reject(h, frame, format!("the backdrop shows through (transmission {t:.3}); an opaque fill transmits nothing"));
                } else {
                    h.support
                        .push(format!("frame {frame}: no backdrop transmitted ({t:.3})"));
                }
            }
            "frost" | "glass" => {
                let Some(tm) = m.mean_transmission else {
                    h.support.push(format!(
                        "frame {frame}: backdrop mean unchanged; opacity not narrowed"
                    ));
                    continue;
                };
                if tm <= options.transmission_floor {
                    reject(h, frame, format!("no backdrop transmitted ({tm:.3}); a translucent surface at opacity below {} would show it", round3(1.0 - options.transmission_floor)));
                    continue;
                }
                let ratio = m.detail_ratio.unwrap_or(1.0);
                if h.kind == "frost" && ratio < options.frost_min_ratio {
                    reject(h, frame, format!("backdrop detail is attenuated more than its mean (ratio {ratio:.3}); frost does not blur"));
                    continue;
                }
                if h.kind == "glass" && ratio >= options.unblurred_ratio {
                    reject(h, frame, format!("backdrop detail passes unblurred (ratio {ratio:.3}); glass with blur of 1px or more would soften it, and glass without blur is the frost hypothesis"));
                    continue;
                }
                let a = round3(1.0 - tm);
                let (lo, hi) = h.opacity_interval;
                let (nlo, nhi) = (
                    round3((a - options.statistical_tolerance).max(lo)),
                    round3((a + options.statistical_tolerance).min(hi)),
                );
                if nlo > nhi {
                    reject(
                        h,
                        frame,
                        format!(
                            "estimated opacity {a} lies outside the feasible interval {lo}..{hi}"
                        ),
                    );
                    continue;
                }
                h.opacity = a.clamp(nlo, nhi);
                h.opacity_interval = (nlo, nhi);
                h.origin = Origin::Fitted;
                h.support.push(format!("frame {frame}: mean transmission {tm:.3}, detail ratio {ratio:.3} (stationary backdrop assumed)"));
            }
            _ => {}
        }
    }
}

/// Bind a hypothesis to `role` in `recipe`: a role-scoped tint pin on
/// [`ColorRole::Elevated`] and an `inferred.material` node.
pub fn apply_material(
    recipe: &Recipe,
    role: Role,
    hypothesis: &MaterialHypothesis,
    scheme: Scheme,
    limits: &Limits,
) -> DesignResult<Recipe> {
    let pin = match scheme {
        Scheme::Light => Pin {
            light: Some(hypothesis.tint.clone()),
            dark: None,
        },
        Scheme::Dark => Pin {
            light: None,
            dark: Some(hypothesis.tint.clone()),
        },
    };
    let elevated = ParamValue::text("elevated");
    let node = match &hypothesis.material {
        Material::Pigment { .. } => Node::new("material.pigment").with("role", elevated),
        Material::Paper { grain, seed, .. } => Node::new("material.paper")
            .with("role", elevated)
            .with("grain", ParamValue::number(*grain))
            .with("seed", ParamValue::number(*seed as f64)),
        Material::Gradient { .. } => Node::new("material.gradient")
            .with("from", elevated)
            .with("to", ParamValue::text("panel")),
        Material::Frost { opacity, .. } => Node::new("material.frost")
            .with("role", elevated)
            .with("opacity", ParamValue::number(*opacity)),
        Material::Glass {
            tint_opacity,
            blur,
            refraction,
            edge_light,
            ..
        } => Node::new("material.glass")
            .with("tint", elevated)
            .with("tint_opacity", ParamValue::number(*tint_opacity))
            .with("blur", ParamValue::px(*blur))
            .with("refraction", ParamValue::px(*refraction))
            .with("edge_light", ParamValue::number(*edge_light)),
    };
    let mut r = recipe.clone();
    for edit in [
        Edit::Pin {
            scope: Scope::Role(role),
            role: ColorRole::Elevated,
            pin: Some(pin),
        },
        Edit::AddNode {
            node: "inferred.material".into(),
            value: node,
        },
        Edit::Bind {
            role,
            slot: Slot::Material,
            node: Some("inferred.material".into()),
        },
    ] {
        r = r.apply(&edit, limits)?;
    }
    Ok(r)
}
