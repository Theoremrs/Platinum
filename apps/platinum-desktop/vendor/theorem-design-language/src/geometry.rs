//! Shape vocabulary, outlines and signed distance fields (DL-004).
//!
//! Geometry is normalized in logical pixels with a top-left origin; renderers
//! convert once at their boundary. Size and corner character are independent
//! parameters. Fill, stroke, clip and pointer hit testing all derive from the
//! same [`Field`], so their boundaries agree by construction.
//!
//! The continuous-corner construction is translated from figma-squircle
//! (`src/draw.ts` at 45622dc2e9b23d69a44be673d15d1152c50df8d8, MIT,
//! Copyright (c) 2021 Tien Pham, <https://github.com/phamfoo/figma-squircle>),
//! which implements the
//! construction in Figma's "Desperately seeking squircles"
//! (<https://www.figma.com/blog/desperately-seeking-squircles/>). This module
//! re-expresses the corner math in a corner-local frame; it is a translation,
//! not a copy, and uses Figma's clamp-smoothing behaviour for truncation.

use serde::{Deserialize, Serialize};

use crate::error::{DesignError, DesignResult};

/// Largest logical dimension accepted for an outline or field.
pub const MAX_EXTENT: f64 = 1.0e6;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    fn add(self, o: Point) -> Point {
        Point::new(self.x + o.x, self.y + o.y)
    }
    fn sub(self, o: Point) -> Point {
        Point::new(self.x - o.x, self.y - o.y)
    }
    fn scale(self, k: f64) -> Point {
        Point::new(self.x * k, self.y * k)
    }
    fn dot(self, o: Point) -> f64 {
        self.x * o.x + self.y * o.y
    }
    fn cross(self, o: Point) -> f64 {
        self.x * o.y - self.y * o.x
    }
    pub fn len(self) -> f64 {
        self.dot(self).sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }

    pub fn validate(self) -> DesignResult<()> {
        for (name, v) in [("width", self.width), ("height", self.height)] {
            if !v.is_finite() {
                return Err(DesignError::NonFinite(format!("size.{name}")));
            }
            if !(0.0..=MAX_EXTENT).contains(&v) {
                return Err(DesignError::InvalidParam {
                    node: "size".into(),
                    param: name.into(),
                    reason: format!("{v} outside 0..={MAX_EXTENT}"),
                });
            }
        }
        Ok(())
    }

    pub fn min_side(self) -> f64 {
        self.width.min(self.height)
    }
}

/// The shape vocabulary. Corner parameters are absolute logical pixels; use an
/// expression node to make them relative to the bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    Rect,
    Circle,
    Capsule,
    RoundedRect {
        radius: f64,
    },
    /// Continuous (smoothed) corner rectangle; `smoothing` in `0..=1`.
    ContinuousRect {
        radius: f64,
        smoothing: f64,
    },
    /// Global stretched superellipse `|x/a|^n + |y/b|^n = 1`.
    Superellipse {
        exponent: f64,
    },
    /// Straight runs with localized superellipse corners of extent `radius`.
    TruncatedSuperellipse {
        radius: f64,
        exponent: f64,
    },
    Union {
        a: Box<Shape>,
        b: Box<Shape>,
    },
    Intersect {
        a: Box<Shape>,
        b: Box<Shape>,
    },
    Difference {
        a: Box<Shape>,
        b: Box<Shape>,
    },
    /// Polynomial smooth union with blend radius `k` (Makepad `gloop`-style).
    SmoothUnion {
        a: Box<Shape>,
        b: Box<Shape>,
        k: f64,
    },
    /// Parallel offset; positive `amount` moves the boundary inward.
    Inset {
        base: Box<Shape>,
        amount: f64,
    },
    /// Affine map `[a, b, c, d, e, f]`: `x' = a x + c y + e`, `y' = b x + d y + f`.
    Transform {
        base: Box<Shape>,
        affine: [f64; 6],
    },
}

/// How a requested corner was realized; truncation is intentional and visible.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CornerResolution {
    pub requested_radius: f64,
    pub radius: f64,
    pub requested_smoothing: f64,
    pub smoothing: f64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    /// Closed polygon (the last point connects back to the first), clockwise in
    /// screen coordinates. Empty when the shape is degenerate.
    pub points: Vec<Point>,
    pub degenerate: bool,
    pub corner: Option<CornerResolution>,
}

impl Shape {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Shape::Rect => "rect",
            Shape::Circle => "circle",
            Shape::Capsule => "capsule",
            Shape::RoundedRect { .. } => "rounded_rect",
            Shape::ContinuousRect { .. } => "continuous_rect",
            Shape::Superellipse { .. } => "superellipse",
            Shape::TruncatedSuperellipse { .. } => "truncated_superellipse",
            Shape::Union { .. } => "union",
            Shape::Intersect { .. } => "intersect",
            Shape::Difference { .. } => "difference",
            Shape::SmoothUnion { .. } => "smooth_union",
            Shape::Inset { .. } => "inset",
            Shape::Transform { .. } => "transform",
        }
    }

    /// Parameter validation independent of bounds.
    pub fn validate(&self) -> DesignResult<()> {
        let finite = |name: &str, v: f64| {
            if v.is_finite() {
                Ok(())
            } else {
                Err(DesignError::NonFinite(format!("shape.{name}")))
            }
        };
        let range = |name: &str, v: f64, lo: f64, hi: f64| {
            finite(name, v)?;
            if (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(DesignError::InvalidParam {
                    node: self.kind_name().into(),
                    param: name.into(),
                    reason: format!("{v} outside {lo}..={hi}"),
                })
            }
        };
        match self {
            Shape::Rect | Shape::Circle | Shape::Capsule => Ok(()),
            Shape::RoundedRect { radius } => range("radius", *radius, 0.0, MAX_EXTENT),
            Shape::ContinuousRect { radius, smoothing } => {
                range("radius", *radius, 0.0, MAX_EXTENT)?;
                range("smoothing", *smoothing, 0.0, 1.0)
            }
            Shape::Superellipse { exponent } => range("exponent", *exponent, 1.5, 20.0),
            Shape::TruncatedSuperellipse { radius, exponent } => {
                range("radius", *radius, 0.0, MAX_EXTENT)?;
                range("exponent", *exponent, 1.5, 20.0)
            }
            Shape::Union { a, b } | Shape::Intersect { a, b } | Shape::Difference { a, b } => {
                a.validate()?;
                b.validate()
            }
            Shape::SmoothUnion { a, b, k } => {
                range("k", *k, 0.0, MAX_EXTENT)?;
                a.validate()?;
                b.validate()
            }
            Shape::Inset { base, amount } => {
                range("amount", *amount, -MAX_EXTENT, MAX_EXTENT)?;
                base.validate()
            }
            Shape::Transform { base, affine } => {
                for (i, v) in affine.iter().enumerate() {
                    finite(&format!("affine[{i}]"), *v)?;
                }
                let det = affine[0] * affine[3] - affine[1] * affine[2];
                if det.abs() < 1e-9 {
                    return Err(DesignError::InvalidParam {
                        node: "transform".into(),
                        param: "affine".into(),
                        reason: "singular transform".into(),
                    });
                }
                base.validate()
            }
        }
    }

    /// True for shapes whose base outline is convex (and therefore simple).
    pub fn is_convex_base(&self) -> bool {
        match self {
            Shape::Rect
            | Shape::Circle
            | Shape::Capsule
            | Shape::RoundedRect { .. }
            | Shape::ContinuousRect { .. }
            | Shape::Superellipse { .. }
            | Shape::TruncatedSuperellipse { .. } => true,
            Shape::Inset { base, .. } | Shape::Transform { base, .. } => base.is_convex_base(),
            Shape::Intersect { a, b } => a.is_convex_base() && b.is_convex_base(),
            _ => false,
        }
    }

    /// Flattened closed outline at `size`.
    pub fn outline(&self, size: Size) -> DesignResult<Outline> {
        size.validate()?;
        self.validate()?;
        if size.width <= 0.0 || size.height <= 0.0 {
            return Ok(Outline {
                points: Vec::new(),
                degenerate: true,
                corner: None,
            });
        }
        match self {
            Shape::Rect => Ok(plain(rect_points(size))),
            Shape::Circle => {
                let r = size.min_side() / 2.0;
                let c = Point::new(size.width / 2.0, size.height / 2.0);
                Ok(plain(ellipse_points(c, r, r)))
            }
            Shape::Capsule => {
                let r = size.min_side() / 2.0;
                Ok(plain(continuous_points(size, r, 0.0).0))
            }
            Shape::RoundedRect { radius } => {
                let (pts, res) = continuous_points(size, *radius, 0.0);
                Ok(Outline {
                    points: pts,
                    degenerate: false,
                    corner: Some(res),
                })
            }
            Shape::ContinuousRect { radius, smoothing } => {
                let (pts, res) = continuous_points(size, *radius, *smoothing);
                Ok(Outline {
                    points: pts,
                    degenerate: false,
                    corner: Some(res),
                })
            }
            Shape::Superellipse { exponent } => Ok(plain(superellipse_points(size, *exponent))),
            Shape::TruncatedSuperellipse { radius, exponent } => {
                let (pts, res) = truncated_superellipse_points(size, *radius, *exponent);
                Ok(Outline {
                    points: pts,
                    degenerate: false,
                    corner: Some(res),
                })
            }
            Shape::Inset { base, amount } => {
                if !base.is_convex_base() {
                    return Err(DesignError::InvalidParam {
                        node: "inset".into(),
                        param: "base".into(),
                        reason: "outline offset is defined for convex bases; use the field".into(),
                    });
                }
                let base_outline = base.outline(size)?;
                let field = base.field(size)?;
                let points = offset_level_set(&base_outline.points, &field, -*amount);
                Ok(Outline {
                    degenerate: points.len() < 3,
                    points,
                    corner: base_outline.corner,
                })
            }
            Shape::Transform { base, affine } => {
                let o = base.outline(size)?;
                let mut points: Vec<Point> = o.points.iter().map(|p| apply(affine, *p)).collect();
                if affine[0] * affine[3] - affine[1] * affine[2] < 0.0 {
                    points.reverse();
                }
                Ok(Outline { points, ..o })
            }
            _ => Err(DesignError::InvalidParam {
                node: self.kind_name().into(),
                param: "outline".into(),
                reason: "boolean shapes render through their field; no single outline".into(),
            }),
        }
    }

    /// Signed distance field at `size` (negative inside).
    pub fn field(&self, size: Size) -> DesignResult<Field> {
        size.validate()?;
        self.validate()?;
        let half = Point::new(size.width / 2.0, size.height / 2.0);
        Ok(match self {
            Shape::Rect => Field::RoundBox {
                center: half,
                half,
                radius: 0.0,
            },
            Shape::Circle => Field::Circle {
                center: half,
                radius: size.min_side() / 2.0,
            },
            Shape::Capsule => Field::RoundBox {
                center: half,
                half,
                radius: size.min_side() / 2.0,
            },
            Shape::RoundedRect { radius } => Field::RoundBox {
                center: half,
                half,
                radius: radius.min(size.min_side() / 2.0),
            },
            Shape::ContinuousRect { .. }
            | Shape::Superellipse { .. }
            | Shape::TruncatedSuperellipse { .. } => {
                if size.width <= 0.0 || size.height <= 0.0 {
                    Field::RoundBox {
                        center: half,
                        half,
                        radius: 0.0,
                    }
                } else {
                    Field::Polygon(self.outline(size)?.points)
                }
            }
            Shape::Union { a, b } => {
                Field::Union(Box::new(a.field(size)?), Box::new(b.field(size)?))
            }
            Shape::Intersect { a, b } => {
                Field::Intersect(Box::new(a.field(size)?), Box::new(b.field(size)?))
            }
            Shape::Difference { a, b } => {
                Field::Difference(Box::new(a.field(size)?), Box::new(b.field(size)?))
            }
            Shape::SmoothUnion { a, b, k } => Field::SmoothUnion {
                a: Box::new(a.field(size)?),
                b: Box::new(b.field(size)?),
                k: *k,
            },
            Shape::Inset { base, amount } => Field::Offset {
                base: Box::new(base.field(size)?),
                amount: *amount,
            },
            Shape::Transform { base, affine } => {
                let inv = invert(affine);
                // Lipschitz bound of the forward map keeps the distance conservative.
                let s = (affine[0].hypot(affine[1])).min(affine[2].hypot(affine[3]));
                Field::Transformed {
                    base: Box::new(base.field(size)?),
                    inverse: inv,
                    scale: s,
                }
            }
        })
    }
}

fn plain(points: Vec<Point>) -> Outline {
    Outline {
        points,
        degenerate: false,
        corner: None,
    }
}

/// A prepared signed distance field.
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    RoundBox {
        center: Point,
        half: Point,
        radius: f64,
    },
    Circle {
        center: Point,
        radius: f64,
    },
    Polygon(Vec<Point>),
    Union(Box<Field>, Box<Field>),
    Intersect(Box<Field>, Box<Field>),
    Difference(Box<Field>, Box<Field>),
    SmoothUnion {
        a: Box<Field>,
        b: Box<Field>,
        k: f64,
    },
    Offset {
        base: Box<Field>,
        amount: f64,
    },
    Transformed {
        base: Box<Field>,
        inverse: [f64; 6],
        scale: f64,
    },
}

impl Field {
    pub fn distance(&self, p: Point) -> f64 {
        match self {
            Field::RoundBox {
                center,
                half,
                radius,
            } => {
                // Inigo Quilez / Makepad `box` SDF with uniform corner radius.
                let r = radius.min(half.x).min(half.y).max(0.0);
                let q = Point::new(
                    (p.x - center.x).abs() - half.x + r,
                    (p.y - center.y).abs() - half.y + r,
                );
                let outside = Point::new(q.x.max(0.0), q.y.max(0.0)).len();
                outside + q.x.max(q.y).min(0.0) - r
            }
            Field::Circle { center, radius } => p.sub(*center).len() - radius,
            Field::Polygon(points) => polygon_distance(points, p),
            Field::Union(a, b) => a.distance(p).min(b.distance(p)),
            Field::Intersect(a, b) => a.distance(p).max(b.distance(p)),
            Field::Difference(a, b) => a.distance(p).max(-b.distance(p)),
            Field::SmoothUnion { a, b, k } => {
                let (da, db) = (a.distance(p), b.distance(p));
                if *k <= 0.0 {
                    return da.min(db);
                }
                let h = (0.5 + 0.5 * (db - da) / k).clamp(0.0, 1.0);
                db + (da - db) * h - k * h * (1.0 - h)
            }
            Field::Offset { base, amount } => base.distance(p) + amount,
            Field::Transformed {
                base,
                inverse,
                scale,
            } => base.distance(apply(inverse, p)) * scale,
        }
    }

    /// Pointer semantics: inside the visual shape or within `hit_slop` of it.
    pub fn contains(&self, p: Point, hit_slop: f64) -> bool {
        self.distance(p) <= hit_slop.max(0.0)
    }

    /// Outward normal from the central-difference gradient.
    pub fn normal(&self, p: Point) -> Point {
        let e = 1e-3;
        let dx = self.distance(Point::new(p.x + e, p.y)) - self.distance(Point::new(p.x - e, p.y));
        let dy = self.distance(Point::new(p.x, p.y + e)) - self.distance(Point::new(p.x, p.y - e));
        let n = Point::new(dx, dy);
        let l = n.len();
        if l < 1e-12 {
            Point::new(0.0, 0.0)
        } else {
            n.scale(1.0 / l)
        }
    }
}

fn apply(m: &[f64; 6], p: Point) -> Point {
    Point::new(
        m[0] * p.x + m[2] * p.y + m[4],
        m[1] * p.x + m[3] * p.y + m[5],
    )
}

fn invert(m: &[f64; 6]) -> [f64; 6] {
    let det = m[0] * m[3] - m[1] * m[2];
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    let e = -(a * m[4] + c * m[5]);
    let f = -(b * m[4] + d * m[5]);
    [a, b, c, d, e, f]
}

fn polygon_distance(points: &[Point], p: Point) -> f64 {
    if points.len() < 2 {
        return points.first().map_or(f64::INFINITY, |q| p.sub(*q).len());
    }
    let mut best = f64::INFINITY;
    let mut inside = false;
    let n = points.len();
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        let ab = b.sub(a);
        let t = if ab.dot(ab) > 0.0 {
            (p.sub(a).dot(ab) / ab.dot(ab)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        best = best.min(p.sub(a.add(ab.scale(t))).len());
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if p.x < x {
                inside = !inside;
            }
        }
    }
    if inside {
        -best
    } else {
        best
    }
}

fn rect_points(size: Size) -> Vec<Point> {
    vec![
        Point::new(0.0, 0.0),
        Point::new(size.width, 0.0),
        Point::new(size.width, size.height),
        Point::new(0.0, size.height),
    ]
}

fn segments_for(length: f64) -> usize {
    (length / 1.0).ceil().clamp(4.0, 48.0) as usize
}

fn ellipse_points(c: Point, rx: f64, ry: f64) -> Vec<Point> {
    let n = segments_for(std::f64::consts::TAU * rx.max(ry)).max(16) * 2;
    (0..n)
        .map(|i| {
            // Start at the top and run clockwise on screen.
            let t = -std::f64::consts::FRAC_PI_2 + std::f64::consts::TAU * i as f64 / n as f64;
            Point::new(c.x + rx * t.cos(), c.y + ry * t.sin())
        })
        .collect()
}

/// Corner-local frame: vertex, incoming and outgoing edge directions, clockwise
/// order top-right, bottom-right, bottom-left, top-left.
fn corner_frames(size: Size) -> [(Point, Point, Point); 4] {
    let (w, h) = (size.width, size.height);
    [
        (
            Point::new(w, 0.0),
            Point::new(1.0, 0.0),
            Point::new(0.0, 1.0),
        ),
        (
            Point::new(w, h),
            Point::new(0.0, 1.0),
            Point::new(-1.0, 0.0),
        ),
        (
            Point::new(0.0, h),
            Point::new(-1.0, 0.0),
            Point::new(0.0, -1.0),
        ),
        (
            Point::new(0.0, 0.0),
            Point::new(0.0, -1.0),
            Point::new(1.0, 0.0),
        ),
    ]
}

fn cubic(p0: Point, p1: Point, p2: Point, p3: Point, out: &mut Vec<Point>) {
    let approx = p0.sub(p1).len() + p1.sub(p2).len() + p2.sub(p3).len();
    let n = segments_for(approx);
    for i in 1..=n {
        let t = i as f64 / n as f64;
        let mt = 1.0 - t;
        let p = p0
            .scale(mt * mt * mt)
            .add(p1.scale(3.0 * mt * mt * t))
            .add(p2.scale(3.0 * mt * t * t))
            .add(p3.scale(t * t * t));
        out.push(p);
    }
}

fn arc(center: Point, from: Point, to: Point, out: &mut Vec<Point>) {
    let a0 = (from.y - center.y).atan2(from.x - center.x);
    let mut a1 = (to.y - center.y).atan2(to.x - center.x);
    while a1 < a0 {
        a1 += std::f64::consts::TAU;
    }
    let r = from.sub(center).len();
    let n = segments_for(r * (a1 - a0));
    for i in 1..=n {
        let t = a0 + (a1 - a0) * i as f64 / n as f64;
        out.push(Point::new(center.x + r * t.cos(), center.y + r * t.sin()));
    }
}

/// Continuous-corner rectangle; `smoothing = 0` is a circular rounded rect.
fn continuous_points(size: Size, radius: f64, smoothing: f64) -> (Vec<Point>, CornerResolution) {
    let budget = size.min_side() / 2.0;
    let r = radius.clamp(0.0, budget);
    let mut s = smoothing.clamp(0.0, 1.0);
    let mut p = (1.0 + s) * r;
    if r > 0.0 {
        let max_s = (budget / r - 1.0).max(0.0);
        s = s.min(max_s);
        p = p.min(budget);
    }
    let resolution = CornerResolution {
        requested_radius: radius,
        radius: r,
        requested_smoothing: smoothing,
        smoothing: s,
        truncated: (r - radius).abs() > 1e-9 || (s - smoothing).abs() > 1e-9,
    };
    if r <= 1e-9 {
        return (rect_points(size), resolution);
    }
    let arc_measure = 90.0 * (1.0 - s);
    let arc_len = (arc_measure / 2.0).to_radians().sin() * r * std::f64::consts::SQRT_2;
    let alpha = (90.0 - arc_measure) / 2.0;
    let p3_to_p4 = r * (alpha / 2.0).to_radians().tan();
    let beta = 45.0 * s;
    let c = p3_to_p4 * beta.to_radians().cos();
    let d = c * beta.to_radians().tan();
    let b = (p - arc_len - c - d) / 3.0;
    let a = 2.0 * b;

    let mut out = Vec::new();
    for (v, din, dout) in corner_frames(size) {
        let at = |u: f64, w: f64| v.add(din.scale(u)).add(dout.scale(w));
        let start = at(-p, 0.0);
        // Straight run arrives at `start` from the previous corner.
        out.push(start);
        let e1 = at(-p + a + b + c, d);
        cubic(start, at(-p + a, 0.0), at(-p + a + b, 0.0), e1, &mut out);
        let e2 = e1.add(din.scale(arc_len)).add(dout.scale(arc_len));
        let center = at(-r, r);
        if arc_len > 1e-9 {
            arc(center, e1, e2, &mut out);
        }
        let e3 = e2.add(din.scale(d)).add(dout.scale(a + b + c));
        cubic(
            e2,
            e2.add(din.scale(d)).add(dout.scale(c)),
            e2.add(din.scale(d)).add(dout.scale(b + c)),
            e3,
            &mut out,
        );
    }
    (dedup(out), resolution)
}

fn superellipse_points(size: Size, n: f64) -> Vec<Point> {
    let (a, b) = (size.width / 2.0, size.height / 2.0);
    let c = Point::new(a, b);
    let count = segments_for(std::f64::consts::TAU * a.max(b)).max(16) * 4;
    let e = 2.0 / n;
    (0..count)
        .map(|i| {
            let t = -std::f64::consts::FRAC_PI_2 + std::f64::consts::TAU * i as f64 / count as f64;
            let (ct, st) = (t.cos(), t.sin());
            Point::new(
                c.x + a * ct.signum() * ct.abs().powf(e),
                c.y + b * st.signum() * st.abs().powf(e),
            )
        })
        .collect()
}

fn truncated_superellipse_points(
    size: Size,
    radius: f64,
    n: f64,
) -> (Vec<Point>, CornerResolution) {
    let budget = size.min_side() / 2.0;
    let r = radius.clamp(0.0, budget);
    let resolution = CornerResolution {
        requested_radius: radius,
        radius: r,
        requested_smoothing: 0.0,
        smoothing: 0.0,
        truncated: (r - radius).abs() > 1e-9,
    };
    if r <= 1e-9 {
        return (rect_points(size), resolution);
    }
    let e = 2.0 / n;
    let steps = segments_for(r * 1.6).max(8);
    let mut out = Vec::new();
    for (v, din, dout) in corner_frames(size) {
        let center = v.sub(din.scale(r)).add(dout.scale(r));
        for i in 0..=steps {
            let t = std::f64::consts::FRAC_PI_2 * (1.0 - i as f64 / steps as f64);
            let (ct, st) = (t.cos(), t.sin());
            let p = center
                .add(din.scale(r * ct.powf(e)))
                .add(dout.scale(-r * st.powf(e)));
            out.push(p);
        }
    }
    (dedup(out), resolution)
}

fn dedup(points: Vec<Point>) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for p in points {
        if out.last().is_none_or(|q| q.sub(p).len() > 1e-9) {
            out.push(p);
        }
    }
    while out.len() > 1 && out[0].sub(*out.last().unwrap()).len() <= 1e-9 {
        out.pop();
    }
    out
}

/// Level set `field = level` sampled on rays from the centroid through the base
/// outline points (valid for convex bases, whose level sets stay star-shaped).
fn offset_level_set(base: &[Point], field: &Field, level: f64) -> Vec<Point> {
    if base.len() < 3 {
        return Vec::new();
    }
    let centroid = base
        .iter()
        .fold(Point::new(0.0, 0.0), |acc, p| acc.add(*p))
        .scale(1.0 / base.len() as f64);
    if field.distance(centroid) > level {
        // The inward offset consumed the whole shape.
        return Vec::new();
    }
    let mut out = Vec::with_capacity(base.len());
    for p in base {
        let dir = p.sub(centroid);
        let len = dir.len();
        if len < 1e-12 {
            continue;
        }
        let dir = dir.scale(1.0 / len);
        let (mut lo, mut hi) = (0.0, len);
        // Ensure the bracket contains the crossing for outward offsets.
        while field.distance(centroid.add(dir.scale(hi))) < level && hi < MAX_EXTENT * 4.0 {
            hi *= 2.0;
        }
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            if field.distance(centroid.add(dir.scale(mid))) < level {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        out.push(centroid.add(dir.scale((lo + hi) / 2.0)));
    }
    dedup(out)
}

/// Geometric checks used by property tests and the Lab's diagnostics.
pub mod checks {
    use super::*;

    pub fn all_finite(points: &[Point]) -> bool {
        points.iter().all(|p| p.x.is_finite() && p.y.is_finite())
    }

    /// Strictly convex or straight at every vertex (clockwise on screen means
    /// the cross product of consecutive edges is non-negative).
    pub fn is_convex(points: &[Point], tolerance: f64) -> bool {
        let n = points.len();
        if n < 3 {
            return false;
        }
        let mut sign = 0.0_f64;
        for i in 0..n {
            let a = points[i];
            let b = points[(i + 1) % n];
            let c = points[(i + 2) % n];
            let e1 = b.sub(a);
            let e2 = c.sub(b);
            let scale = e1.len() * e2.len();
            if scale < 1e-18 {
                continue;
            }
            let cr = e1.cross(e2) / scale;
            if cr.abs() <= tolerance {
                continue;
            }
            if sign == 0.0 {
                sign = cr.signum();
            } else if cr.signum() != sign {
                return false;
            }
        }
        true
    }

    /// Largest turning angle (radians) between consecutive segments; a smooth
    /// outline keeps this small, a sharp corner shows as ~pi/2.
    pub fn max_turn(points: &[Point]) -> f64 {
        let n = points.len();
        let mut worst: f64 = 0.0;
        for i in 0..n {
            let e1 = points[(i + 1) % n].sub(points[i]);
            let e2 = points[(i + 2) % n].sub(points[(i + 1) % n]);
            if e1.len() < 1e-12 || e2.len() < 1e-12 {
                continue;
            }
            let ang = e1.cross(e2).atan2(e1.dot(e2)).abs();
            worst = worst.max(ang);
        }
        worst
    }

    /// Simple polygon test by pairwise segment intersection (O(n^2); test use).
    pub fn is_simple(points: &[Point]) -> bool {
        let n = points.len();
        let seg_intersect = |a: Point, b: Point, c: Point, d: Point| {
            let d1 = (b.sub(a)).cross(c.sub(a));
            let d2 = (b.sub(a)).cross(d.sub(a));
            let d3 = (d.sub(c)).cross(a.sub(c));
            let d4 = (d.sub(c)).cross(b.sub(c));
            (d1 > 1e-12 && d2 < -1e-12 || d1 < -1e-12 && d2 > 1e-12)
                && (d3 > 1e-12 && d4 < -1e-12 || d3 < -1e-12 && d4 > 1e-12)
        };
        for i in 0..n {
            for j in (i + 2)..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                if seg_intersect(
                    points[i],
                    points[(i + 1) % n],
                    points[j],
                    points[(j + 1) % n],
                ) {
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_field_matches_outline() {
        let s = Shape::RoundedRect { radius: 8.0 };
        let size = Size::new(120.0, 40.0);
        let f = s.field(size).unwrap();
        for p in s.outline(size).unwrap().points {
            assert!(f.distance(p).abs() < 0.02, "{p:?} -> {}", f.distance(p));
        }
    }

    #[test]
    fn continuous_corner_zero_smoothing_equals_round() {
        let size = Size::new(100.0, 60.0);
        let round = Shape::RoundedRect { radius: 12.0 }.field(size).unwrap();
        let o = Shape::ContinuousRect {
            radius: 12.0,
            smoothing: 0.0,
        }
        .outline(size)
        .unwrap();
        for p in &o.points {
            assert!(round.distance(*p).abs() < 0.05);
        }
    }

    #[test]
    fn continuous_corner_is_smoother_than_round() {
        let size = Size::new(200.0, 100.0);
        let smooth = Shape::ContinuousRect {
            radius: 20.0,
            smoothing: 0.6,
        }
        .outline(size)
        .unwrap();
        let res = smooth.corner.unwrap();
        assert!(!res.truncated);
        assert!(checks::is_convex(&smooth.points, 1e-9));
        assert!(checks::max_turn(&smooth.points) < 0.35);
        // The smoothed corner starts earlier along the edge than the arc would.
        let first = smooth.points[0];
        assert!((first.x - (200.0 - 32.0)).abs() < 1e-9 && first.y == 0.0);
    }

    #[test]
    fn oversized_corner_truncates_explicitly() {
        let o = Shape::ContinuousRect {
            radius: 80.0,
            smoothing: 1.0,
        }
        .outline(Size::new(100.0, 40.0))
        .unwrap();
        let r = o.corner.unwrap();
        assert!(r.truncated);
        assert_eq!(r.radius, 20.0);
        assert_eq!(r.smoothing, 0.0);
    }

    #[test]
    fn inset_matches_reference_offset() {
        let base = Shape::ContinuousRect {
            radius: 18.0,
            smoothing: 0.6,
        };
        let size = Size::new(180.0, 64.0);
        let field = base.field(size).unwrap();
        let inset = Shape::Inset {
            base: Box::new(base),
            amount: 6.0,
        };
        let o = inset.outline(size).unwrap();
        assert!(o.points.len() > 20);
        for p in &o.points {
            assert!((field.distance(*p) + 6.0).abs() < 0.05);
        }
        assert!(checks::is_simple(&o.points));
    }

    #[test]
    fn degenerate_sizes_are_defined() {
        let o = Shape::ContinuousRect {
            radius: 10.0,
            smoothing: 0.5,
        }
        .outline(Size::new(0.0, 30.0))
        .unwrap();
        assert!(o.degenerate && o.points.is_empty());
        assert!(Shape::Rect.outline(Size::new(-1.0, 3.0)).is_err());
        assert!(Shape::Rect.outline(Size::new(f64::NAN, 3.0)).is_err());
    }

    #[test]
    fn hit_slop_extends_pointer_target_beyond_ink() {
        let f = Shape::Capsule.field(Size::new(80.0, 24.0)).unwrap();
        let just_outside = Point::new(-3.0, 12.0);
        assert!(!f.contains(just_outside, 0.0));
        assert!(f.contains(just_outside, 4.0));
    }
}
