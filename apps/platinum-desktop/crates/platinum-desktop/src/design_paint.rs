//! Native projection of resolved design roles onto GPUI paint (SPEC-THEOREM-DESIGN-LAB-1.0
//! `DL-004`, `DL-006`, section 7.1).
//!
//! One adapter from the renderer-neutral design language to GPUI's rendering: colors from
//! resolved palette roles, fills from materials, box shadows from resolved elevation, and
//! filled paths from exact shape outlines. Glass goes through the renderer's backdrop
//! primitive with the design's own blur, refraction and edge light, clipped to the same
//! outline the fill and stroke use, and resolves to its named fallback through
//! [`crate::gpu::glass`] when the renderer cannot sample. Nothing here allocates a texture
//! or a custom pass per surface.
//!
//! Colors here are data: they come from a resolved design, not from the kit theme, so a
//! Design Lab specimen can show a candidate without changing the running workbench. This
//! is the documented exception to "tokens before values" in the GPUI Kit design guides.

use std::sync::Arc;

use dl::geometry::{Point as DlPoint, Shape, Size as DlSize};
use dl::material::{Material, ResolvedElevation, Shadow};
use dl::palette::{ColorRole, ResolvedScheme, Scheme};
use dl::recipe::{ResolvedRole, SlotOrigin};
use dl::{ResolvedDesign, Role};
use gpui_kit::component::theme::try_parse_color;
use gpui_kit::{
    BackdropMaterial, Background, Bounds, BoxShadow, Hsla, IntoElement, PathBuilder, Pixels, Point,
    Size, Styled as _, Window, canvas, hsla, linear_color_stop, linear_gradient, point, px,
};
use platinum_core::design::{corner_radius, dl};

use crate::gpu::glass::{
    self, Fallback, FallbackReason, GlassEnvironment, GlassMaterial, GlassPaint, Resolved,
};

/// Shadow opacity is defined against a light ground. Dark grounds need more black to show
/// the same separation; this is Platinum's projection rule, not part of the recipe.
pub const DARK_SHADOW_FACTOR: f32 = 1.8;

/// A palette color as GPUI color. An unparsable hex (never produced by the resolver) is
/// drawn as transparent rather than guessed.
#[must_use]
pub fn color(hex: &str) -> Hsla {
    try_parse_color(hex).unwrap_or_else(|_| hsla(0.0, 0.0, 0.0, 0.0))
}

/// The color of one palette role.
#[must_use]
pub fn role_color(scheme: &ResolvedScheme, role: ColorRole) -> Hsla {
    color(scheme.hex(role))
}

/// The plain fill for a material in one scheme: what an element can use as its own
/// background. Paper paints its base color (its grain is a named degradation, see
/// [`describe_material`]); glass paints its tint here, and samples the scene only through
/// [`RoleSurface::paint`].
#[must_use]
pub fn material_fill(material: &Material, scheme: &ResolvedScheme) -> Background {
    match material {
        Material::Pigment { role } | Material::Paper { role, .. } => {
            role_color(scheme, *role).into()
        }
        Material::Gradient { from, to } => linear_gradient(
            180.0,
            linear_color_stop(role_color(scheme, *from), 0.0),
            linear_color_stop(role_color(scheme, *to), 1.0),
        ),
        Material::Frost { role, opacity } => {
            role_color(scheme, *role).opacity(*opacity as f32).into()
        }
        Material::Glass {
            tint, tint_opacity, ..
        } => role_color(scheme, *tint)
            .opacity(*tint_opacity as f32)
            .into(),
    }
}

/// The contact and ambient shadows of a resolved elevation, ambient first so the sharper
/// contact shadow paints on top.
#[must_use]
pub fn shadows(elevation: &ResolvedElevation, dark: bool) -> Vec<BoxShadow> {
    let factor = if dark { DARK_SHADOW_FACTOR } else { 1.0 };
    [elevation.ambient, elevation.contact]
        .into_iter()
        .flatten()
        .map(|s| box_shadow(&s, factor))
        .collect()
}

fn box_shadow(shadow: &Shadow, factor: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(
            0.0,
            0.0,
            0.0,
            (shadow.opacity as f32 * factor).clamp(0.0, 1.0),
        ),
        offset: point(px(shadow.offset_x as f32), px(shadow.offset_y as f32)),
        blur_radius: px(shadow.blur as f32),
        spread_radius: px(shadow.spread as f32),
        inset: shadow.inset,
    }
}

/// Fill the exact outline of `shape` within `bounds`. Returns false when the shape has no
/// outline (a boolean shape) or is degenerate at this size, so the caller can fall back to
/// its rounded box.
pub fn paint_shape(
    shape: &Shape,
    bounds: Bounds<Pixels>,
    fill: impl Into<Background>,
    window: &mut Window,
) -> bool {
    match outline_path(shape, bounds, PathBuilder::fill()) {
        Some(path) => {
            window.paint_path(path, fill);
            true
        }
        None => false,
    }
}

/// Stroke the same outline [`paint_shape`] fills, so fill, stroke and hit testing share
/// one shape definition (`DL-004`). Returns false when there is no outline to stroke.
pub fn stroke_shape(
    shape: &Shape,
    bounds: Bounds<Pixels>,
    width: Pixels,
    color: Hsla,
    window: &mut Window,
) -> bool {
    match outline_path(shape, bounds, PathBuilder::stroke(width)) {
        Some(path) => {
            window.paint_path(path, color);
            true
        }
        None => false,
    }
}

fn outline_path(
    shape: &Shape,
    bounds: Bounds<Pixels>,
    mut builder: PathBuilder,
) -> Option<gpui_kit::Path> {
    let size = DlSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height));
    let outline = shape.outline(size).ok()?;
    if outline.degenerate || outline.points.len() < 3 {
        return None;
    }
    let to_window = |p: &DlPoint| {
        point(
            bounds.origin.x + px(p.x as f32),
            bounds.origin.y + px(p.y as f32),
        )
    };
    builder.move_to(to_window(&outline.points[0]));
    for p in &outline.points[1..] {
        builder.line_to(to_window(p));
    }
    builder.close();
    builder.build().ok()
}

/// True when `local` (relative to the shape's top-left corner) is on the shape, within
/// `hit_slop` logical pixels outside its edge.
#[must_use]
pub fn shape_contains(
    shape: &Shape,
    width: f32,
    height: f32,
    local: (f32, f32),
    hit_slop: f32,
) -> bool {
    let size = DlSize::new(f64::from(width), f64::from(height));
    shape
        .field(size)
        .map(|field| {
            field.contains(
                DlPoint::new(f64::from(local.0), f64::from(local.1)),
                f64::from(hit_slop),
            )
        })
        .unwrap_or(false)
}

/// Glass a role draws through the renderer's backdrop primitive, with the design's own
/// optical parameters (`DL-006`, `GPU-005`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoleGlass {
    /// The design's blur, refraction and edge light as the renderer's refractive material.
    pub material: GlassMaterial,
    /// The tint at full opacity.
    pub tint: Hsla,
    /// The tint opacity the design asks for; contrast can only raise it.
    pub tint_opacity: f32,
    /// The opacity of the design's named fallback (frost) when the renderer cannot sample.
    pub fallback_opacity: f32,
}

impl RoleGlass {
    /// The glass in `material`, or `None` for any other material.
    #[must_use]
    pub fn from_material(material: &Material, scheme: &ResolvedScheme) -> Option<Self> {
        let Material::Glass {
            tint,
            tint_opacity,
            blur,
            refraction,
            edge_light,
        } = material
        else {
            return None;
        };
        let fallback_opacity = match material.fallback() {
            Material::Frost { opacity, .. } => opacity as f32,
            _ => 1.0,
        };
        Some(Self {
            // The design's rim reaches twice the refraction in from the edge (its CPU
            // reference does the same), so the bezel follows the refraction.
            material: GlassMaterial::RefractiveGlass {
                blur: *blur as f32,
                refraction: *refraction as f32,
                bezel: (*refraction as f32 * 2.0).max(1.0),
                edge_light: *edge_light as f32,
            },
            tint: role_color(scheme, *tint).alpha(1.0),
            tint_opacity: *tint_opacity as f32,
            fallback_opacity,
        })
    }
}

/// The renderer's bound on outline points, re-exported for callers and tests.
pub const MAX_BACKDROP_OUTLINE_POINTS: usize = BackdropMaterial::MAX_OUTLINE_POINTS;

/// The exact outline of `shape` at `bounds`, in window coordinates, for a backdrop
/// material. `None` for a boolean or degenerate shape.
#[must_use]
pub fn backdrop_outline(shape: &Shape, bounds: Bounds<Pixels>) -> Option<Arc<[Point<f32>]>> {
    let size = DlSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height));
    let outline = shape.outline(size).ok()?;
    if outline.degenerate || outline.points.len() < 3 {
        return None;
    }
    Some(outline_in_window(&outline.points, bounds.origin))
}

/// `points` moved to `origin`. The design language samples a primitive outline with at
/// most 192 points, under the renderer's limit, so they normally pass unchanged; a longer
/// outline keeps every k-th point (the deviation this introduces is measured in this
/// module's tests).
fn outline_in_window(points: &[DlPoint], origin: Point<Pixels>) -> Arc<[Point<f32>]> {
    let stride = points.len().div_ceil(MAX_BACKDROP_OUTLINE_POINTS).max(1);
    let (x, y) = (f32::from(origin.x), f32::from(origin.y));
    points
        .iter()
        .step_by(stride)
        .map(|p| point(x + p.x as f32, y + p.y as f32))
        .collect()
}

/// What a resolved role's material draws, in words, so a person can see the effective
/// capability per role without reading pixels. Requested and effective differ when the
/// resolver projected the material (reduced transparency, a missing renderer capability).
#[must_use]
pub fn describe_material(role: &ResolvedRole) -> String {
    let effective = describe(&role.effective_material);
    match &role.material_origin {
        SlotOrigin::Fallback { reason, .. } if role.material != role.effective_material => {
            format!(
                "{} requested; drawn as {effective}, because {reason}",
                capitalized(role.material.kind_name())
            )
        }
        _ => capitalized(&effective),
    }
}

fn describe(material: &Material) -> String {
    match material {
        Material::Pigment { .. } => "pigment: an opaque fill".into(),
        Material::Gradient { .. } => "gradient: a two-stop fill".into(),
        Material::Frost { opacity, .. } => format!(
            "frost: a tint at {:.0}% over the scene, sampling nothing",
            opacity * 100.0
        ),
        Material::Paper { grain, .. } => {
            format!("paper: its base color only; grain {grain:.2} is not drawn natively")
        }
        Material::Glass {
            blur,
            refraction,
            edge_light,
            ..
        } => format!(
            "glass: samples the scene behind it (blur {blur:.0}, refraction {refraction:.0}, edge light {edge_light:.2})"
        ),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// One role's resolved surface: its outline, fill, edge and shadows. The Design Lab's
/// specimens and the workbench's own surfaces (composer, navigation) paint a role through
/// this one projection, so an accepted revision looks the same in both.
#[derive(Clone)]
pub struct RoleSurface {
    pub shape: Shape,
    /// The outline's corner radius in logical pixels, for the element's own rounding and
    /// shadow. Zero for shapes without one.
    pub radius: f32,
    /// The material's plain fill (see [`material_fill`]).
    pub fill: Background,
    /// Glass to sample through the renderer, when the effective material is glass.
    pub glass: Option<RoleGlass>,
    /// The effective material in words ([`describe_material`]).
    pub material_status: String,
    pub edge: Hsla,
    pub text: Hsla,
    pub shadows: Vec<BoxShadow>,
    scheme: ResolvedScheme,
}

impl RoleSurface {
    /// `role` as `design` resolves it in the light or dark scheme, or `None` when the design
    /// does not style that role.
    #[must_use]
    pub fn resolve(design: &ResolvedDesign, role: Role, dark: bool) -> Option<Self> {
        let resolved = design.roles.get(&role)?;
        let scheme =
            design
                .palette_for(role)
                .scheme(if dark { Scheme::Dark } else { Scheme::Light });
        Some(Self {
            shape: resolved.shape.clone(),
            radius: corner_radius(&resolved.shape).unwrap_or(0.0) as f32,
            fill: material_fill(&resolved.effective_material, scheme),
            glass: RoleGlass::from_material(&resolved.effective_material, scheme),
            material_status: describe_material(resolved),
            edge: role_color(scheme, ColorRole::Separator),
            text: role_color(scheme, ColorRole::TextPrimary),
            shadows: shadows(&resolved.elevation, dark),
            scheme: scheme.clone(),
        })
    }

    /// The same surface with its edge in `role`'s color: a control such as the composer
    /// draws its edge in `ControlBorder`, a region in `Separator` (the default).
    #[must_use]
    pub fn edge_role(mut self, role: ColorRole) -> Self {
        self.edge = role_color(&self.scheme, role);
        self
    }

    /// The same surface docked against the window frame: a plain rectangle, as a region
    /// such as the sidebar draws it (its corners meet the frame).
    #[must_use]
    pub fn docked(mut self) -> Self {
        self.shape = Shape::Rect;
        self.radius = 0.0;
        self
    }

    /// How the glass resolves for a surface of `size` in `environment`, or `None` when the
    /// surface is not glass. Painting makes the same decision.
    #[must_use]
    pub fn glass_resolution(
        &self,
        environment: &GlassEnvironment,
        size: Size<Pixels>,
    ) -> Option<Resolved> {
        let glass = self.glass?;
        if !self.has_outline(size) {
            return Some(Resolved::Fallback {
                fallback: Fallback::FrostedTint,
                reason: FallbackReason::NoOutline,
            });
        }
        Some(glass::resolve(glass.material, environment, size))
    }

    /// The effective material in words, including how glass resolves at `size` in
    /// `environment` (a renderer that cannot sample, a user override, a size over the
    /// renderer's limit).
    #[must_use]
    pub fn status(&self, environment: &GlassEnvironment, size: Size<Pixels>) -> String {
        match self.glass_resolution(environment, size) {
            Some(resolved @ Resolved::Fallback { .. }) => {
                format!("{}. {}", self.material_status, resolved.status())
            }
            _ => self.material_status.clone(),
        }
    }

    fn has_outline(&self, size: Size<Pixels>) -> bool {
        let size = DlSize::new(f64::from(size.width), f64::from(size.height));
        self.shape
            .outline(size)
            .is_ok_and(|outline| !outline.degenerate && outline.points.len() >= 3)
    }

    /// Paints the material on the exact outline at `bounds`: an ordinary fill, or glass
    /// through the renderer's backdrop primitive (or its named fallback) clipped to that
    /// outline. A shape with no outline at that size falls back to a rounded box.
    pub fn paint_material(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let fill = match self.glass {
            None => self.fill,
            Some(glass) => {
                let environment = GlassEnvironment::current(window);
                let resolved = self.glass_resolution(&environment, bounds.size).unwrap_or(
                    Resolved::Fallback {
                        fallback: Fallback::FrostedTint,
                        reason: FallbackReason::NoOutline,
                    },
                );
                let paint = GlassPaint::with_alphas(
                    resolved,
                    glass.tint,
                    self.text,
                    glass.tint_opacity,
                    glass.fallback_opacity,
                );
                let tint = paint.tint.alpha(paint.tint_alpha);
                if let Resolved::Material { material } = resolved {
                    window.paint_backdrop(
                        bounds,
                        BackdropMaterial {
                            outline: backdrop_outline(&self.shape, bounds),
                            ..material.backdrop(self.radius, tint)
                        },
                    );
                    return;
                }
                tint.into()
            }
        };
        if !paint_shape(&self.shape, bounds, fill, window) {
            let short_side = f32::from(bounds.size.width.min(bounds.size.height));
            window.paint_quad(
                gpui_kit::fill(bounds, fill).corner_radii(px(self.radius.min(short_side / 2.0))),
            );
        }
    }

    /// [`Self::paint_material`], then the edge on the same outline.
    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        self.paint_material(bounds, window);
        stroke_shape(&self.shape, bounds, px(1.0), self.edge, window);
    }

    /// A layer that paints the surface (material and edge) at the element's bounds. Make it
    /// the first child of a `relative()` element so the element's content paints above it.
    pub fn layer(&self) -> impl IntoElement {
        let surface = self.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| surface.paint(bounds, window),
        )
        .absolute()
        .inset_0()
    }

    /// A layer that paints only the material, for a region that draws its own edges.
    pub fn material_layer(&self) -> impl IntoElement {
        let surface = self.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| surface.paint_material(bounds, window),
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;

    /// The distance from `p` to the closed polygon's nearest edge.
    fn distance_to_outline(p: (f32, f32), outline: &[Point<f32>]) -> f32 {
        let mut best = f32::MAX;
        for (i, a) in outline.iter().enumerate() {
            let b = outline[(i + 1) % outline.len()];
            let (ex, ey) = (b.x - a.x, b.y - a.y);
            let len2 = ex * ex + ey * ey;
            let t = if len2 == 0.0 {
                0.0
            } else {
                (((p.0 - a.x) * ex + (p.1 - a.y) * ey) / len2).clamp(0.0, 1.0)
            };
            let (dx, dy) = (p.0 - (a.x + ex * t), p.1 - (a.y + ey * t));
            best = best.min((dx * dx + dy * dy).sqrt());
        }
        best
    }

    /// The outline handed to the renderer is the shape's own, moved into window
    /// coordinates and within the renderer's point limit.
    #[test]
    fn backdrop_outline_is_the_shape_moved_into_the_window() {
        let shapes = [
            Shape::ContinuousRect {
                radius: 14.0,
                smoothing: 0.6,
            },
            Shape::RoundedRect { radius: 20.0 },
            Shape::Superellipse { exponent: 4.0 },
            Shape::TruncatedSuperellipse {
                radius: 24.0,
                exponent: 5.0,
            },
            Shape::Circle,
            Shape::Capsule,
        ];
        let origin = (30.0_f32, 50.0_f32);
        for shape in &shapes {
            for (w, h) in [(400.0_f32, 140.0_f32), (1400.0, 900.0)] {
                let bounds = Bounds::new(point(px(origin.0), px(origin.1)), size(px(w), px(h)));
                let full = shape
                    .outline(DlSize::new(f64::from(w), f64::from(h)))
                    .expect("a primitive shape has an outline");
                let sent = backdrop_outline(shape, bounds).expect("a primitive shape has one");
                assert!(
                    sent.len() <= MAX_BACKDROP_OUTLINE_POINTS,
                    "{} at {w}x{h}: {} points",
                    shape.kind_name(),
                    sent.len()
                );
                let moved: Vec<Point<f32>> = full
                    .points
                    .iter()
                    .map(|p| point(origin.0 + p.x as f32, origin.1 + p.y as f32))
                    .collect();
                assert_eq!(&*sent, moved.as_slice(), "{} at {w}x{h}", shape.kind_name());
            }
        }
    }

    /// An outline longer than the renderer accepts is decimated to the limit and stays
    /// within half a logical pixel of the original.
    #[test]
    fn a_long_outline_is_decimated_within_half_a_pixel() {
        let (cx, cy, r) = (900.0_f64, 700.0_f64, 700.0_f64);
        let dense: Vec<DlPoint> = (0..1000)
            .map(|i| {
                let t = std::f64::consts::TAU * f64::from(i) / 1000.0;
                DlPoint::new(cx + r * t.cos(), cy + r * t.sin())
            })
            .collect();
        let origin = point(px(30.0), px(50.0));
        let sent = outline_in_window(&dense, origin);
        assert!(
            (3..=MAX_BACKDROP_OUTLINE_POINTS).contains(&sent.len()),
            "{} points",
            sent.len()
        );
        // Positive control: points really were dropped.
        assert!(sent.len() < dense.len());
        let worst = dense
            .iter()
            .map(|p| distance_to_outline((30.0 + p.x as f32, 50.0 + p.y as f32), &sent))
            .fold(0.0_f32, f32::max);
        assert!(
            worst <= 0.5,
            "decimated outline is {worst} px from the original"
        );
    }

    /// A boolean shape has no single outline to clip a sample to; its glass falls back.
    #[test]
    fn boolean_shape_sends_no_outline() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(80.0)));
        let union = Shape::Union {
            a: Box::new(Shape::Circle),
            b: Box::new(Shape::Rect),
        };
        assert!(backdrop_outline(&union, bounds).is_none());
        // Positive control: the same bounds give a primitive shape an outline.
        assert!(backdrop_outline(&Shape::Rect, bounds).is_some());
    }
}
