//! SDF material recipes and their CPU reference renderer (GPU-004).
//!
//! Translated from Makepad's `Sdf2d` and `GaussShadow`
//! (`draw/src/shader/sdf.rs`, <https://github.com/makepad/makepad> at commit
//! 15cf31c3a0f67f762acf7c382b8322554b6415d3, source sha256
//! 6942529cf3f5d198ee9a681e8a6ca75dcab0dbabdb94514257f95eba67e9a183).
//! Makepad is MIT licensed, Copyright (c) 2023 Makepad B.V. `GaussShadow` in
//! that file is itself "ported from
//! <https://madebyevan.com/shaders/fast-rounded-rectangle-shadows/>", CC0.
//!
//! Translated kernels: `viewport_px`, `calc_blur`, `fill_keep_premul`/`fill`,
//! `stroke`, `glow`, `union`, `intersect`, `subtract`, `gloop`, `blend`,
//! `circle`, `box`, `box_all`, `rect`, `GaussShadow::rounded_box_shadow` and
//! `clear`, with GLSL `sign`, `clamp`, `mix` and `step` semantics kept. The
//! pinned source has no continuous (superellipse) box, so none is offered.
//!
//! Original to Platinum: the recipe document (a bounded tree of shapes and
//! paints), its validation, the lowering of the tree to a stack program, the
//! `checker` and `grain` pattern sources, and the interpreter loop that runs
//! the program. The same program runs in `shaders/sdf.metal`; this file is the
//! independent CPU reference the GPU output is compared against.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::governor::{BUDGET, Rejection};

/// A straight-alpha color, each channel in 0..=1.
pub type Rgba = [f32; 4];

/// An SDF material: layers painted in order over a transparent surface.
/// Coordinates are logical points from the surface's top-left corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// Recipe format version; only 1 exists.
    pub version: u32,
    pub layers: Vec<Layer>,
}

/// One painted layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "paint", rename_all = "snake_case", deny_unknown_fields)]
pub enum Layer {
    /// `Sdf2d::fill`, with `Sdf2d::blur` set to `blur` (points).
    Fill {
        shape: Shape,
        color: Rgba,
        #[serde(default)]
        blur: f32,
    },
    /// `Sdf2d::stroke`: a band `width` points either side of the edge.
    Stroke {
        shape: Shape,
        color: Rgba,
        width: f32,
    },
    /// `Sdf2d::glow`: additive light `width` points either side of the edge.
    Glow {
        shape: Shape,
        color: Rgba,
        width: f32,
    },
    /// A fill whose coverage is modulated by a trusted procedural source.
    Pattern {
        shape: Shape,
        color: Rgba,
        source: String,
        cell: f32,
    },
    /// `GaussShadow::rounded_box_shadow` of the box `rect` (x, y, w, h).
    Shadow {
        rect: [f32; 4],
        corner: f32,
        sigma: f32,
        color: Rgba,
    },
    /// `Sdf2d::clear`.
    Clear { color: Rgba },
}

/// A signed distance field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    /// `Sdf2d::circle`.
    Circle {
        x: f32,
        y: f32,
        r: f32,
    },
    /// `Sdf2d::rect`.
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// `Sdf2d::box`: the visual corner radius is `2 r`, clamped to the half size.
    #[serde(rename = "box")]
    RoundedBox {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
    },
    /// `Sdf2d::box_all`: radii left-top, right-top, right-bottom, left-bottom.
    BoxAll {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: [f32; 4],
    },
    Union {
        a: Box<Shape>,
        b: Box<Shape>,
    },
    Intersect {
        a: Box<Shape>,
        b: Box<Shape>,
    },
    /// `b` cut out of `a`.
    Subtract {
        a: Box<Shape>,
        b: Box<Shape>,
    },
    /// `Sdf2d::gloop`: smooth union with blend distance `k`.
    Gloop {
        a: Box<Shape>,
        b: Box<Shape>,
        k: f32,
    },
    /// `Sdf2d::blend`: linear blend of the two fields.
    Blend {
        a: Box<Shape>,
        b: Box<Shape>,
        k: f32,
    },
}

/// Procedural sample sources a recipe may name. Nothing else can be sampled:
/// the kernel has no texture bindings, so other windows, surfaces and files
/// are unreachable by construction, and naming one is rejected.
pub const SAMPLE_SOURCES: &[&str] = &["checker", "grain"];

/// Keys that would carry code into the pipeline. Recipes are data only.
const CODE_KEYS: &[&str] = &[
    "shader",
    "code",
    "source_code",
    "import",
    "include",
    "module",
    "script",
    "url",
    "msl",
    "wgsl",
    "glsl",
    "metal",
    "function",
    "kernel",
    "library",
    "pipeline",
];

/// Interpreter operation codes, shared with `shaders/sdf.metal`.
pub mod op {
    pub const CIRCLE: u32 = 1;
    pub const RECT: u32 = 2;
    pub const BOX: u32 = 3;
    pub const BOX_ALL: u32 = 4;
    pub const UNION: u32 = 10;
    pub const INTERSECT: u32 = 11;
    pub const SUBTRACT: u32 = 12;
    pub const GLOOP: u32 = 13;
    pub const BLEND: u32 = 14;
    pub const FILL: u32 = 20;
    pub const STROKE: u32 = 21;
    pub const GLOW: u32 = 22;
    pub const PATTERN: u32 = 23;
    pub const SHADOW: u32 = 30;
    pub const CLEAR: u32 = 31;
}

/// The distance stack the interpreter keeps per pixel.
pub const STACK_DEPTH: usize = 16;

/// One interpreter operation; 64 bytes, laid out as `SdfOp` in Metal.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SdfOp {
    pub code: u32,
    pub _pad: [u32; 3],
    pub a: [f32; 4],
    pub b: [f32; 4],
    pub c: [f32; 4],
}

/// A validated recipe lowered to the interpreter's program.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledRecipe {
    pub recipe: Recipe,
    pub ops: Vec<SdfOp>,
}

impl CompiledRecipe {
    /// The program as bytes, ready for a Metal buffer.
    pub fn op_bytes(&self) -> &[u8] {
        // SAFETY: `SdfOp` is `repr(C)`, made of `u32` and `f32` only, with no
        // padding between fields, so every byte is initialized.
        unsafe {
            std::slice::from_raw_parts(
                self.ops.as_ptr().cast::<u8>(),
                std::mem::size_of_val(self.ops.as_slice()),
            )
        }
    }
}

/// Parses, bounds-checks and lowers an untrusted recipe document. Every check
/// runs before anything is allocated on the GPU.
pub fn compile_json(document: &str) -> Result<CompiledRecipe, Rejection> {
    if document.len() > BUDGET.max_recipe_bytes {
        return Err(Rejection::RecipeBytes {
            bytes: document.len(),
        });
    }
    let value: Value = serde_json::from_str(document).map_err(|error| Rejection::Malformed {
        message: error.to_string(),
    })?;
    reject_code_keys(&value)?;
    let recipe: Recipe = serde_json::from_value(value).map_err(|error| Rejection::Malformed {
        message: error.to_string(),
    })?;
    compile(recipe)
}

/// Bounds-checks and lowers a recipe.
pub fn compile(recipe: Recipe) -> Result<CompiledRecipe, Rejection> {
    if recipe.version != 1 {
        return Err(Rejection::Malformed {
            message: format!("unsupported recipe version {}", recipe.version),
        });
    }
    if recipe.layers.len() > BUDGET.max_recipe_layers {
        return Err(Rejection::RecipeLayers {
            layers: recipe.layers.len(),
        });
    }
    let mut nodes = 0;
    for layer in &recipe.layers {
        if let Some(shape) = layer.shape() {
            nodes += shape.node_count();
            if nodes > BUDGET.max_recipe_nodes {
                return Err(Rejection::RecipeNodes { nodes });
            }
            let depth = shape.depth();
            if depth > BUDGET.max_recipe_depth {
                return Err(Rejection::RecipeDepth { depth });
            }
        }
    }
    for layer in &recipe.layers {
        layer.validate()?;
    }
    let mut ops = Vec::new();
    for layer in &recipe.layers {
        layer.lower(&mut ops);
    }
    if ops.len() > BUDGET.max_recipe_ops {
        return Err(Rejection::RecipeOps { ops: ops.len() });
    }
    Ok(CompiledRecipe { recipe, ops })
}

fn reject_code_keys(value: &Value) -> Result<(), Rejection> {
    // Iterative, so a hostile document cannot exhaust the stack here.
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if CODE_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
                        return Err(Rejection::CodeImport { field: key.clone() });
                    }
                    pending.push(child);
                }
            }
            Value::Array(items) => pending.extend(items),
            _ => {}
        }
    }
    Ok(())
}

impl Layer {
    fn shape(&self) -> Option<&Shape> {
        match self {
            Self::Fill { shape, .. }
            | Self::Stroke { shape, .. }
            | Self::Glow { shape, .. }
            | Self::Pattern { shape, .. } => Some(shape),
            Self::Shadow { .. } | Self::Clear { .. } => None,
        }
    }

    fn validate(&self) -> Result<(), Rejection> {
        if let Some(shape) = self.shape() {
            shape.validate()?;
        }
        match self {
            Self::Fill { color, blur, .. } => {
                check_color(color)?;
                check_range("blur", *blur, 0.0, BUDGET.max_blur as f32)
            }
            Self::Stroke { color, width, .. } | Self::Glow { color, width, .. } => {
                check_color(color)?;
                check_range("width", *width, 0.0, 256.0)
            }
            Self::Pattern {
                color,
                source,
                cell,
                ..
            } => {
                check_color(color)?;
                check_range("cell", *cell, 1.0, 256.0)?;
                if !SAMPLE_SOURCES.contains(&source.as_str()) {
                    return Err(Rejection::UnauthorizedSample {
                        source: source.clone(),
                    });
                }
                Ok(())
            }
            Self::Shadow {
                rect,
                corner,
                sigma,
                color,
            } => {
                check_color(color)?;
                check_coordinate("rect.x", rect[0])?;
                check_coordinate("rect.y", rect[1])?;
                check_range("rect.w", rect[2], 0.0, 8192.0)?;
                check_range("rect.h", rect[3], 0.0, 8192.0)?;
                check_range("corner", *corner, 0.0, 4096.0)?;
                check_range("sigma", *sigma, 0.5, BUDGET.max_blur as f32)
            }
            Self::Clear { color } => check_color(color),
        }
    }

    fn lower(&self, ops: &mut Vec<SdfOp>) {
        let program = |code, a, b, c| SdfOp {
            code,
            _pad: [0; 3],
            a,
            b,
            c,
        };
        match self {
            Self::Fill { shape, color, blur } => {
                shape.lower(ops);
                ops.push(program(op::FILL, *color, [*blur, 0., 0., 0.], [0.; 4]));
            }
            Self::Stroke {
                shape,
                color,
                width,
            } => {
                shape.lower(ops);
                ops.push(program(op::STROKE, *color, [*width, 0., 0., 0.], [0.; 4]));
            }
            Self::Glow {
                shape,
                color,
                width,
            } => {
                shape.lower(ops);
                ops.push(program(op::GLOW, *color, [*width, 0., 0., 0.], [0.; 4]));
            }
            Self::Pattern {
                shape,
                color,
                source,
                cell,
            } => {
                shape.lower(ops);
                let source = SAMPLE_SOURCES
                    .iter()
                    .position(|known| known == source)
                    .unwrap_or_default() as f32;
                ops.push(program(
                    op::PATTERN,
                    *color,
                    [source, *cell, 0., 0.],
                    [0.; 4],
                ));
            }
            Self::Shadow {
                rect,
                corner,
                sigma,
                color,
            } => ops.push(program(
                op::SHADOW,
                *rect,
                [*corner, *sigma, 0., 0.],
                *color,
            )),
            Self::Clear { color } => ops.push(program(op::CLEAR, *color, [0.; 4], [0.; 4])),
        }
    }
}

impl Shape {
    fn children(&self) -> Option<(&Shape, &Shape)> {
        match self {
            Self::Union { a, b }
            | Self::Intersect { a, b }
            | Self::Subtract { a, b }
            | Self::Gloop { a, b, .. }
            | Self::Blend { a, b, .. } => Some((a, b)),
            _ => None,
        }
    }

    /// Shape nodes in this tree.
    pub fn node_count(&self) -> usize {
        1 + self
            .children()
            .map_or(0, |(a, b)| a.node_count() + b.node_count())
    }

    /// Height of this tree; a primitive is 1.
    pub fn depth(&self) -> usize {
        1 + self.children().map_or(0, |(a, b)| a.depth().max(b.depth()))
    }

    fn validate(&self) -> Result<(), Rejection> {
        match self {
            Self::Circle { x, y, r } => {
                check_coordinate("x", *x)?;
                check_coordinate("y", *y)?;
                check_range("r", *r, 0.0, 4096.0)
            }
            Self::Rect { x, y, w, h } => {
                check_coordinate("x", *x)?;
                check_coordinate("y", *y)?;
                check_range("w", *w, 0.0, 8192.0)?;
                check_range("h", *h, 0.0, 8192.0)
            }
            Self::RoundedBox { x, y, w, h, r } => {
                check_coordinate("x", *x)?;
                check_coordinate("y", *y)?;
                check_range("w", *w, 0.0, 8192.0)?;
                check_range("h", *h, 0.0, 8192.0)?;
                check_range("r", *r, 0.0, 4096.0)
            }
            Self::BoxAll { x, y, w, h, radii } => {
                check_coordinate("x", *x)?;
                check_coordinate("y", *y)?;
                check_range("w", *w, 0.0, 8192.0)?;
                check_range("h", *h, 0.0, 8192.0)?;
                for radius in radii {
                    check_range("radii", *radius, 0.0, 4096.0)?;
                }
                Ok(())
            }
            Self::Union { a, b } | Self::Intersect { a, b } | Self::Subtract { a, b } => {
                a.validate()?;
                b.validate()
            }
            Self::Gloop { a, b, k } => {
                check_range("k", *k, 0.001, 256.0)?;
                a.validate()?;
                b.validate()
            }
            Self::Blend { a, b, k } => {
                check_range("k", *k, 0.0, 1.0)?;
                a.validate()?;
                b.validate()
            }
        }
    }

    fn lower(&self, ops: &mut Vec<SdfOp>) {
        let program = |code, a, b| SdfOp {
            code,
            _pad: [0; 3],
            a,
            b,
            c: [0.; 4],
        };
        match self {
            Self::Circle { x, y, r } => ops.push(program(op::CIRCLE, [*x, *y, *r, 0.], [0.; 4])),
            Self::Rect { x, y, w, h } => ops.push(program(op::RECT, [*x, *y, *w, *h], [0.; 4])),
            Self::RoundedBox { x, y, w, h, r } => {
                ops.push(program(op::BOX, [*x, *y, *w, *h], [*r, 0., 0., 0.]))
            }
            Self::BoxAll { x, y, w, h, radii } => {
                ops.push(program(op::BOX_ALL, [*x, *y, *w, *h], *radii))
            }
            Self::Union { a, b } => lower_pair(ops, a, b, program(op::UNION, [0.; 4], [0.; 4])),
            Self::Intersect { a, b } => {
                lower_pair(ops, a, b, program(op::INTERSECT, [0.; 4], [0.; 4]))
            }
            Self::Subtract { a, b } => {
                lower_pair(ops, a, b, program(op::SUBTRACT, [0.; 4], [0.; 4]))
            }
            Self::Gloop { a, b, k } => {
                lower_pair(ops, a, b, program(op::GLOOP, [*k, 0., 0., 0.], [0.; 4]))
            }
            Self::Blend { a, b, k } => {
                lower_pair(ops, a, b, program(op::BLEND, [*k, 0., 0., 0.], [0.; 4]))
            }
        }
    }
}

fn lower_pair(ops: &mut Vec<SdfOp>, a: &Shape, b: &Shape, combine: SdfOp) {
    a.lower(ops);
    b.lower(ops);
    ops.push(combine);
}

fn check_color(color: &Rgba) -> Result<(), Rejection> {
    for channel in color {
        check_range("color", *channel, 0.0, 1.0)?;
    }
    Ok(())
}

fn check_coordinate(name: &'static str, value: f32) -> Result<(), Rejection> {
    check_range(name, value, -8192.0, 8192.0)
}

fn check_range(name: &'static str, value: f32, min: f32, max: f32) -> Result<(), Rejection> {
    if value.is_finite() && value >= min && value <= max {
        Ok(())
    } else {
        Err(Rejection::Parameter { name, value })
    }
}

// --- CPU reference ---------------------------------------------------------
//
// GLSL/MSL semantics: `sign(0) == 0`, `clamp(x, lo, hi) == min(max(x, lo), hi)`,
// `mix(x, y, a) == x + (y - x) * a`, `step(edge, x) == (x < edge ? 0 : 1)`.

fn sign(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

fn clamp(x: f32, lo: f32, hi: f32) -> f32 {
    x.max(lo).min(hi)
}

fn mix(x: f32, y: f32, a: f32) -> f32 {
    x + (y - x) * a
}

fn step(edge: f32, x: f32) -> f32 {
    if x < edge { 0.0 } else { 1.0 }
}

fn length(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

/// The per-pixel state of `Sdf2d` this program uses, initialized as
/// `Sdf2d::viewport_px(pos, px)`: edge 0.5, `aa = px`, `scale_factor = 1`.
struct Sdf2d {
    pos: [f32; 2],
    result: [f32; 4],
    blur: f32,
    aa: f32,
    edge: f32,
    scale_factor: f32,
}

impl Sdf2d {
    fn viewport_px(pos: [f32; 2], px: f32) -> Self {
        Self {
            pos,
            result: [0.0; 4],
            blur: 0.00001,
            aa: px,
            edge: 0.5,
            scale_factor: 1.0,
        }
    }

    fn calc_blur(&self, w: f32) -> f32 {
        let wa = clamp(self.edge - w * self.aa, 0.0, 1.0);
        let mut wb = 1.0;
        if self.blur > 0.001 {
            wb = clamp(-w / self.blur, 0.0, 1.0);
        }
        wa * wb
    }

    fn over(&mut self, source: [f32; 4], f: f32) {
        for i in 0..4 {
            self.result[i] = source[i] * f + self.result[i] * (1.0 - source[3] * f);
        }
    }

    fn fill(&mut self, shape: f32, color: Rgba, blur: f32) {
        self.blur = if blur > 0.0 { blur } else { 0.00001 };
        let f = self.calc_blur(shape);
        self.over(premul(color), f);
        self.blur = 0.00001;
    }

    fn stroke(&mut self, shape: f32, color: Rgba, width: f32) {
        let f = self.calc_blur(shape.abs() - width / self.scale_factor);
        self.over(premul(color), f);
    }

    fn glow(&mut self, shape: f32, color: Rgba, width: f32) {
        let f = self.calc_blur(shape.abs() - width / self.scale_factor);
        let source = premul(color);
        for i in 0..3 {
            self.result[i] += source[i] * f;
        }
    }

    fn clear(&mut self, color: Rgba) {
        for i in 0..3 {
            self.result[i] = color[i] * color[3] + self.result[i] * (1.0 - color[3]);
        }
        self.result[3] = color[3];
    }

    fn circle(&self, x: f32, y: f32, r: f32) -> f32 {
        let c = [self.pos[0] - x, self.pos[1] - y];
        let len = (c[0] * c[0] + c[1] * c[1]).sqrt();
        (len - r) / self.scale_factor
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> f32 {
        let s = [w * 0.5, h * 0.5];
        let d = [
            (x - self.pos[0] + s[0]).abs() - s[0],
            (y - self.pos[1] + s[1]).abs() - s[1],
        ];
        let dm = [d[0].min(0.0), d[1].min(0.0)];
        dm[0].max(dm[1]) + length(d[0].max(0.0), d[1].max(0.0))
    }

    fn rounded_box(&self, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
        let p = [self.pos[0] - x, self.pos[1] - y];
        let size = [0.5 * w, 0.5 * h];
        let k = (2.0 * r).min(size[0].min(size[1]));
        let q = [
            (p[0] - size[0]).abs() - (size[0] - k),
            (p[1] - size[1]).abs() - (size[1] - k),
        ];
        let bp = [q[0].max(0.0), q[1].max(0.0)];
        (q[0].max(q[1]).min(0.0) + length(bp[0], bp[1]) - k) / self.scale_factor
    }

    fn box_all(&self, x: f32, y: f32, w: f32, h: f32, radii: [f32; 4]) -> f32 {
        let size = [0.5 * w, 0.5 * h];
        let p_r = [self.pos[0] - x, self.pos[1] - y];
        let p = [
            (p_r[0] - size[0]).abs() - size[0],
            (p_r[1] - size[1]).abs() - size[1],
        ];
        let corner = |radius: f32| {
            let k = (2.0 * radius).min(size[0].min(size[1]));
            let q = [p[0] + k, p[1] + k];
            q[0].max(q[1]).min(0.0) + length(q[0].max(0.0), q[1].max(0.0)) - k
        };
        let [d_lt, d_rt, d_rb, d_lb] = radii.map(corner);
        let below = step(0.5 * h, p_r[1]);
        mix(
            mix(d_lt, d_lb, below),
            mix(d_rt, d_rb, below),
            step(0.5 * w, p_r[0]),
        ) / self.scale_factor
    }
}

fn premul(color: Rgba) -> [f32; 4] {
    [
        color[0] * color[3],
        color[1] * color[3],
        color[2] * color[3],
        color[3],
    ]
}

// GaussShadow, ported by Makepad from madebyevan.com (CC0).
fn gaussian(x: f32, sigma: f32) -> f32 {
    let pi = std::f32::consts::PI;
    (-(x * x) / (2.0 * sigma * sigma)).exp() / ((2.0 * pi).sqrt() * sigma)
}

fn erf(x0: f32) -> f32 {
    let s = sign(x0);
    let a = x0.abs();
    let mut x1 = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    x1 *= x1;
    s - s / (x1 * x1)
}

fn rounded_box_shadow_x(x: f32, y: f32, sigma: f32, corner: f32, half_size: [f32; 2]) -> f32 {
    let delta = (half_size[1] - corner - y.abs()).min(0.0);
    let curved = half_size[0] - corner + (corner * corner - delta * delta).max(0.0).sqrt();
    let scale = 0.5f32.sqrt() / sigma;
    let integral_x = 0.5 + 0.5 * erf((x - curved) * scale);
    let integral_y = 0.5 + 0.5 * erf((x + curved) * scale);
    integral_y - integral_x
}

fn rounded_box_shadow(
    lower: [f32; 2],
    upper: [f32; 2],
    point: [f32; 2],
    sigma: f32,
    corner: f32,
) -> f32 {
    let center = [(lower[0] + upper[0]) * 0.5, (lower[1] + upper[1]) * 0.5];
    let half_size = [(upper[0] - lower[0]) * 0.5, (upper[1] - lower[1]) * 0.5];
    let point = [point[0] - center[0], point[1] - center[1]];
    let low = point[1] - half_size[1];
    let high = point[1] + half_size[1];
    let start = clamp(-3.0 * sigma, low, high);
    let end = clamp(3.0 * sigma, low, high);
    let step = (end - start) / 4.0;
    let mut y = start + step * 0.5;
    let mut value = 0.0;
    for _ in 0..4 {
        value += rounded_box_shadow_x(point[0], point[1] - y, sigma, corner, half_size)
            * gaussian(y, sigma)
            * step;
        y += step;
    }
    value
}

fn pattern(source: u32, cell: f32, pos: [f32; 2], px: f32) -> f32 {
    match source {
        // checker
        0 => {
            let ix = (pos[0] / cell).floor();
            let iy = (pos[1] / cell).floor();
            if (ix + iy).rem_euclid(2.0) < 0.5 {
                1.0
            } else {
                0.0
            }
        }
        // grain: a hash per `cell` device pixels, 24-bit exact in f32
        _ => {
            let ix = (pos[0] * px / cell).floor().max(0.0) as u32;
            let iy = (pos[1] * px / cell).floor().max(0.0) as u32;
            let h = hash(ix.wrapping_add(hash(iy)));
            (h >> 8) as f32 * (1.0 / 16_777_216.0)
        }
    }
}

/// An integer hash (lowbias32), identical in `shaders/sdf.metal`.
pub fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// Runs the compiled program for one pixel whose centre is `pos` (points),
/// at `px` device pixels per point. Returns premultiplied RGBA.
pub fn shade(compiled: &CompiledRecipe, pos: [f32; 2], px: f32) -> [f32; 4] {
    let mut sdf = Sdf2d::viewport_px(pos, px);
    let mut stack = [0.0f32; STACK_DEPTH];
    let mut top = 0usize;
    for op in &compiled.ops {
        let [a0, a1, a2, a3] = op.a;
        match op.code {
            op::CIRCLE => {
                stack[top] = sdf.circle(a0, a1, a2);
                top += 1;
            }
            op::RECT => {
                stack[top] = sdf.rect(a0, a1, a2, a3);
                top += 1;
            }
            op::BOX => {
                stack[top] = sdf.rounded_box(a0, a1, a2, a3, op.b[0]);
                top += 1;
            }
            op::BOX_ALL => {
                stack[top] = sdf.box_all(a0, a1, a2, a3, op.b);
                top += 1;
            }
            op::UNION | op::INTERSECT | op::SUBTRACT | op::GLOOP | op::BLEND => {
                // `old_shape` is the first operand, `dist` the second.
                let dist = stack[top - 1];
                let old_shape = stack[top - 2];
                top -= 1;
                stack[top - 1] = match op.code {
                    op::UNION => dist.min(old_shape),
                    op::INTERSECT => dist.max(old_shape),
                    op::SUBTRACT => (-dist).max(old_shape),
                    op::GLOOP => {
                        let k = a0;
                        let h = clamp(0.5 + 0.5 * (old_shape - dist) / k, 0.0, 1.0);
                        mix(old_shape, dist, h) - k * h * (1.0 - h)
                    }
                    _ => mix(old_shape, dist, a0),
                };
            }
            op::FILL => {
                top -= 1;
                sdf.fill(stack[top], op.a, op.b[0]);
            }
            op::STROKE => {
                top -= 1;
                sdf.stroke(stack[top], op.a, op.b[0]);
            }
            op::GLOW => {
                top -= 1;
                sdf.glow(stack[top], op.a, op.b[0]);
            }
            op::PATTERN => {
                top -= 1;
                let f = sdf.calc_blur(stack[top]) * pattern(op.b[0] as u32, op.b[1], pos, px);
                sdf.over(premul(op.a), f);
            }
            op::SHADOW => {
                let lower = [a0, a1];
                let upper = [a0 + a2, a1 + a3];
                let mask = rounded_box_shadow(lower, upper, pos, op.b[1], op.b[0]);
                sdf.over(premul(op.c), mask);
            }
            op::CLEAR => sdf.clear(op.a),
            _ => {}
        }
    }
    sdf.result
}

/// Renders the program into premultiplied RGBA8 at `width` x `height` device
/// pixels and `scale` device pixels per point, quantized as the GPU's
/// `BGRA8Unorm` target stores it.
pub fn render(compiled: &CompiledRecipe, width: u32, height: u32, scale: f32) -> Vec<[u8; 4]> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height {
        for x in 0..width {
            let pos = [(x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale];
            pixels.push(shade(compiled, pos, scale).map(quantize));
        }
    }
    pixels
}

/// `unorm8` conversion: clamp, scale, round to nearest.
pub fn quantize(value: f32) -> u8 {
    (clamp(value, 0.0, 1.0) * 255.0).round() as u8
}

/// Composites premultiplied `source` over opaque `background`, as GPUI's
/// premultiplied surface pipeline does (`One, OneMinusSourceAlpha`).
pub fn composite_over(source: [u8; 4], background: [u8; 3]) -> [u8; 3] {
    let alpha = source[3] as f32 / 255.0;
    [0, 1, 2]
        .map(|i| quantize(source[i] as f32 / 255.0 + background[i] as f32 / 255.0 * (1.0 - alpha)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECIMEN: &str = r#"{
        "version": 1,
        "layers": [
            {"paint": "shadow", "rect": [12, 14, 80, 48], "corner": 8, "sigma": 6, "color": [0, 0, 0, 0.35]},
            {"paint": "fill", "shape": {"kind": "gloop", "k": 10,
                "a": {"kind": "box", "x": 10, "y": 10, "w": 80, "h": 48, "r": 6},
                "b": {"kind": "circle", "x": 90, "y": 30, "r": 18}},
             "color": [0.2, 0.4, 0.9, 1]},
            {"paint": "glow", "shape": {"kind": "circle", "x": 90, "y": 30, "r": 18}, "color": [1, 1, 1, 0.5], "width": 1.5}
        ]
    }"#;

    #[test]
    fn compiles_and_shades_inside_and_outside() {
        let compiled = compile_json(SPECIMEN).expect("valid recipe");
        assert_eq!(compiled.ops.len(), 7);
        let inside = shade(&compiled, [40.0, 30.0], 2.0);
        assert!(inside[3] > 0.99, "{inside:?}");
        let outside = shade(&compiled, [200.0, 200.0], 2.0);
        assert!(outside[3] < 0.01, "{outside:?}");
    }

    #[test]
    fn rejects_code_imports_unknown_fields_and_unauthorized_samples() {
        let with_shader = r#"{"version":1,"layers":[],"shader":"fragment float4 f(){}"}"#;
        assert!(matches!(
            compile_json(with_shader),
            Err(Rejection::CodeImport { field }) if field == "shader"
        ));
        let nested_import =
            r#"{"version":1,"layers":[{"paint":"clear","color":[0,0,0,1],"import":"x.metal"}]}"#;
        assert!(matches!(
            compile_json(nested_import),
            Err(Rejection::CodeImport { .. })
        ));
        let unknown = r#"{"version":1,"layers":[{"paint":"clear","color":[0,0,0,1],"extra":1}]}"#;
        assert!(matches!(
            compile_json(unknown),
            Err(Rejection::Malformed { .. })
        ));
        let sample = r#"{"version":1,"layers":[{"paint":"pattern","shape":{"kind":"circle","x":1,"y":1,"r":1},"color":[1,1,1,1],"source":"window:2/surface","cell":4}]}"#;
        assert!(matches!(
            compile_json(sample),
            Err(Rejection::UnauthorizedSample { .. })
        ));
    }

    #[test]
    fn rejects_deep_and_large_graphs_before_lowering() {
        let mut shape = Shape::Circle {
            x: 0.,
            y: 0.,
            r: 1.,
        };
        for _ in 0..BUDGET.max_recipe_depth {
            shape = Shape::Union {
                a: Box::new(shape),
                b: Box::new(Shape::Circle {
                    x: 0.,
                    y: 0.,
                    r: 1.,
                }),
            };
        }
        let deep = Recipe {
            version: 1,
            layers: vec![Layer::Fill {
                shape,
                color: [1.; 4],
                blur: 0.,
            }],
        };
        assert!(matches!(compile(deep), Err(Rejection::RecipeDepth { .. })));
        let wide = Recipe {
            version: 1,
            layers: (0..BUDGET.max_recipe_layers + 1)
                .map(|_| Layer::Clear { color: [0.; 4] })
                .collect(),
        };
        assert!(matches!(compile(wide), Err(Rejection::RecipeLayers { .. })));
        let huge = format!(
            "{{\"version\":1,\"layers\":[],\"pad\":\"{}\"}}",
            "x".repeat(BUDGET.max_recipe_bytes)
        );
        assert!(matches!(
            compile_json(&huge),
            Err(Rejection::RecipeBytes { .. })
        ));
    }

    #[test]
    fn glsl_sign_of_zero_is_zero() {
        assert_eq!(sign(0.0), 0.0);
        assert_eq!(erf(0.0), 0.0);
    }
}
