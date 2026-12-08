//! Theo's face drawn as a Rune `Shape`: the dark plate, the superellipse grains
//! driven by `crates/theo`, and the sound-wave arcs while emitting.

use std::f64::consts::PI;

use rune::color::srgb_decode;
use rune::shape::{LineCap, Shape};
use rune::{Color, oklch};
use theo::engine::{Emitting, Head};
use theo::particles::GRAIN_STRIDE;

/// The visor's width, in points.
pub const VISOR_PX: f64 = 120.0;

const PLATE_RADIUS_PX: f64 = 21.6;
const RING_PX: f64 = 1.5;
const WAVE_FROM: (f64, f64) = (44.0, 3.0);
const WAVE_NEAR: f64 = 20.0;
const WAVE_FAR: f64 = 52.0;
const WAVE_OPEN: f64 = 0.66;
const WAVE_PERIOD: f64 = 1_150.0;
const WAVE_WIDTH: f64 = 2.6;
const ARC_STEPS: usize = 14;
const CORNER_STEPS: usize = 6;
const SHADOW_DROP: f64 = 3.0;
const SHADOW_LAYERS: [(f64, f32); 3] = [(1.5, 0.12), (3.5, 0.08), (6.0, 0.05)];

/// One frame of Theo's face copied out of `companion::Companion`.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceFrame {
    pub grains: Vec<f32>,
    pub head: Head,
    pub emitting: Emitting,
    pub width: f64,
    pub height: f64,
    pub hue: f64,
    pub still: bool,
    pub now: f64,
    pub dark: bool,
}

impl FaceFrame {
    pub fn of(companion: &mut companion::Companion, now: f64, dark: bool) -> Self {
        let grains = companion.frame(now).to_vec();
        let face = &companion.face;
        Self {
            grains,
            head: face.head(),
            emitting: face.emitting(),
            width: face.identity.width,
            height: face.identity.height,
            hue: face.hue,
            still: face.still(),
            now,
            dark,
        }
    }

    pub fn plate_half(&self) -> (f64, f64) {
        (VISOR_PX / 2.0, VISOR_PX * self.height / self.width / 2.0)
    }

    pub fn drawn_grains(&self) -> usize {
        let place = Placement::new((0.0, 0.0), self);
        let (hw, hh) = self.plate_half();
        self.grains
            .as_chunks::<GRAIN_STRIDE>()
            .0
            .iter()
            .filter(|g| g[7] > 0.004)
            .filter(|g| {
                let (x, y) = (f64::from(g[0]) * place.unit, f64::from(g[1]) * place.unit);
                on_plate(x, y, hw, hh, PLATE_RADIUS_PX)
            })
            .count()
    }
}

struct Placement {
    centre: (f64, f64),
    unit: f64,
    cos: f64,
    sin: f64,
    sx: f64,
    sy: f64,
}

impl Placement {
    fn new(centre: (f64, f64), frame: &FaceFrame) -> Self {
        let unit = VISOR_PX / frame.width;
        let head = frame.head;
        let (sin, cos) = head.tilt.to_radians().sin_cos();
        Self {
            centre: (centre.0 + head.dx * unit, centre.1 + head.dy * unit),
            unit,
            cos,
            sin,
            sx: head.scale * (1.0 + head.squash),
            sy: head.scale * (1.0 - head.squash),
        }
    }

    fn at(&self, x: f64, y: f64) -> [f32; 2] {
        let (x, y) = (x * self.sx, y * self.sy);
        [
            (self.centre.0 + x * self.cos - y * self.sin) as f32,
            (self.centre.1 + x * self.sin + y * self.cos) as f32,
        ]
    }

    fn scale(&self) -> f64 {
        (self.sx + self.sy) / 2.0
    }
}

fn outline(half_w: f64, half_h: f64, radius: f64, inset: f64) -> Vec<(f64, f64)> {
    let (w, h, r) = (half_w - inset, half_h - inset, (radius - inset).max(0.0));
    let corners = [
        ((w - r, -(h - r)), -PI / 2.0),
        ((w - r, h - r), 0.0),
        ((-(w - r), h - r), PI / 2.0),
        ((-(w - r), -(h - r)), PI),
    ];
    let mut points = Vec::with_capacity(4 * (CORNER_STEPS + 1));
    for ((cx, cy), start) in corners {
        for step in 0..=CORNER_STEPS {
            let angle = start + (PI / 2.0) * step as f64 / CORNER_STEPS as f64;
            points.push((cx + r * angle.cos(), cy + r * angle.sin()));
        }
    }
    points
}

fn on_plate(x: f64, y: f64, half_w: f64, half_h: f64, radius: f64) -> bool {
    let (ax, ay) = (x.abs(), y.abs());
    if ax > half_w || ay > half_h {
        return false;
    }
    let (cx, cy) = (half_w - radius, half_h - radius);
    ax <= cx || ay <= cy || (ax - cx).hypot(ay - cy) <= radius
}

pub fn plate_colour() -> Color {
    oklch(0.17, 0.012, 255.0)
}

pub fn face(shape: Shape, frame: &FaceFrame, centre: (f64, f64), alpha: f32) -> Shape {
    if alpha <= 0.0 {
        return shape;
    }
    let place = Placement::new(centre, frame);
    let (half_w, half_h) = frame.plate_half();
    let mut shape = plate(shape, &place, half_w, half_h, alpha);
    shape = grains(shape, &place, frame, half_w, half_h, alpha);
    arcs(shape, &place, frame, alpha)
}

fn plate(mut shape: Shape, place: &Placement, half_w: f64, half_h: f64, alpha: f32) -> Shape {
    let at = |points: Vec<(f64, f64)>, dy: f64| -> Vec<[f32; 2]> {
        points
            .into_iter()
            .map(|(x, y)| {
                let [px, py] = place.at(x, y);
                [px, py + dy as f32]
            })
            .collect()
    };
    for (grow, a) in SHADOW_LAYERS.iter().rev() {
        let points = outline(half_w + grow, half_h + grow, PLATE_RADIUS_PX + grow, 0.0);
        shape = shape.fill(at(points, SHADOW_DROP), Color::BLACK.alpha(a * alpha));
    }
    let body = outline(half_w, half_h, PLATE_RADIUS_PX, 0.0);
    shape = shape.fill(at(body, 0.0), plate_colour().alpha(alpha));
    let ring = outline(half_w, half_h, PLATE_RADIUS_PX, RING_PX / 2.0);
    shape.stroke_with(
        at(ring, 0.0),
        true,
        (RING_PX * place.scale()) as f32,
        LineCap::Butt,
        Color::WHITE.alpha(0.1 * alpha),
    )
}

fn disc(centre: [f32; 2], radius: f32) -> Vec<[f32; 2]> {
    let sides = if radius < 1.5 {
        6
    } else if radius < 4.0 {
        10
    } else {
        16
    };
    (0..sides)
        .map(|i| {
            let angle = std::f32::consts::TAU * i as f32 / sides as f32;
            [
                centre[0] + radius * angle.cos(),
                centre[1] + radius * angle.sin(),
            ]
        })
        .collect()
}

fn grains(
    mut shape: Shape,
    place: &Placement,
    frame: &FaceFrame,
    half_w: f64,
    half_h: f64,
    alpha: f32,
) -> Shape {
    let scale = place.scale();
    for grain in frame.grains.as_chunks::<GRAIN_STRIDE>().0 {
        let a = grain[7];
        if a <= 0.004 {
            continue;
        }
        let (x, y) = (
            f64::from(grain[0]) * place.unit,
            f64::from(grain[1]) * place.unit,
        );
        if !on_plate(x, y, half_w, half_h, PLATE_RADIUS_PX) {
            continue;
        }
        let radius = (f64::from(grain[2]) * place.unit * scale) as f32;
        let channel = |c: f32| srgb_decode((c / a).min(1.0));
        let colour = Color {
            r: channel(grain[4]),
            g: channel(grain[5]),
            b: channel(grain[6]),
            a: a * 0.55 * alpha,
        };
        shape = shape.fill(disc(place.at(x, y), radius), colour);
    }
    shape
}

fn arcs(mut shape: Shape, place: &Placement, frame: &FaceFrame, alpha: f32) -> Shape {
    let Emitting { left, right } = frame.emitting;
    let ink = if frame.dark { 0.97 } else { 0.21 };
    let colour = oklch(
        (0.62 * 0.9 + 0.38 * ink) as f32,
        (0.62 * 0.11) as f32,
        frame.hue as f32,
    );
    let width = (WAVE_WIDTH * place.scale()) as f32;
    for index in 0..6 {
        let side = if index < 3 { -1.0 } else { 1.0 };
        let amount = if side < 0.0 { left } else { right };
        if amount < 0.02 {
            continue;
        }
        let turn = ((index % 3) as f64 + 0.5) / 3.0;
        let along = if frame.still {
            turn
        } else {
            (frame.now / WAVE_PERIOD + turn).rem_euclid(1.0)
        };
        let radius = WAVE_NEAR + (WAVE_FAR - WAVE_NEAR) * along;
        let reach = ((0.3 + 0.85 * amount - along) / 0.2).clamp(0.0, 1.0);
        let opacity = (amount * 1.5).min(1.0) * (PI * along).sin().powf(0.7) * reach;
        if opacity <= 0.0 {
            continue;
        }
        let centre = (side * WAVE_FROM.0, WAVE_FROM.1);
        let points: Vec<[f32; 2]> = (0..=ARC_STEPS)
            .map(|step| {
                let angle = -WAVE_OPEN + 2.0 * WAVE_OPEN * step as f64 / ARC_STEPS as f64;
                place.at(
                    centre.0 + side * radius * angle.cos(),
                    centre.1 + radius * angle.sin(),
                )
            })
            .collect();
        shape = shape.stroke_with(
            points,
            false,
            width,
            LineCap::Round,
            colour.alpha(opacity as f32 * alpha),
        );
    }
    shape
}
