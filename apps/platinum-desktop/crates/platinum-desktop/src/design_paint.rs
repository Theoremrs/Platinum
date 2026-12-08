//! Native projection of resolved design roles onto GPUI paint (SPEC-THEOREM-DESIGN-LAB-1.0
//! `DL-004`, `DL-006`, section 7.1).
//!
//! One adapter from the renderer-neutral design language to GPUI's ordinary rendering:
//! colors from resolved palette roles, fills from materials, box shadows from resolved
//! elevation, and filled paths from exact shape outlines. Nothing here allocates a texture
//! or a custom pass; glass and particles belong to [`crate::gpu`] when it is present.
//!
//! Colors here are data: they come from a resolved design, not from the kit theme, so a
//! Design Lab specimen can show a candidate without changing the running workbench. This
//! is the documented exception to "tokens before values" in the GPUI Kit design guides.

use dl::geometry::{Point as DlPoint, Shape, Size as DlSize};
use dl::material::{Material, ResolvedElevation, Shadow};
use dl::palette::{ColorRole, ResolvedScheme, Scheme};
use dl::{ResolvedDesign, Role};
use gpui_kit::component::theme::try_parse_color;
use gpui_kit::{
    Background, Bounds, BoxShadow, Hsla, IntoElement, PathBuilder, Pixels, Styled as _, Window,
    canvas, hsla, linear_color_stop, linear_gradient, point, px,
};
use platinum_core::design::{corner_radius, dl};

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

/// The fill for a material in one scheme. Paper's grain and glass's backdrop sampling are
/// not drawn here: paper paints its base color and glass paints its tint, which is also
/// what each one falls back to.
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

/// One role's resolved surface: its outline, fill, edge and shadows. The Design Lab's
/// specimens and the workbench's own surfaces (composer, navigation) paint a role through
/// this one projection, so an accepted revision looks the same in both.
#[derive(Clone)]
pub struct RoleSurface {
    pub shape: Shape,
    /// The outline's corner radius in logical pixels, for the element's own rounding and
    /// shadow. Zero for shapes without one.
    pub radius: f32,
    pub fill: Background,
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

    /// A layer that fills and strokes the exact outline at the element's bounds. Make it the
    /// first child of a `relative()` element so the element's content paints above it. A
    /// shape with no outline at that size falls back to a rounded box.
    pub fn layer(&self) -> impl IntoElement {
        let shape = self.shape.clone();
        let (fill, edge, radius) = (self.fill, self.edge, self.radius);
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if !paint_shape(&shape, bounds, fill, window) {
                    let short_side = f32::from(bounds.size.width.min(bounds.size.height));
                    window.paint_quad(
                        gpui_kit::fill(bounds, fill).corner_radii(px(radius.min(short_side / 2.0))),
                    );
                }
                stroke_shape(&shape, bounds, px(1.0), edge, window);
            },
        )
        .absolute()
        .inset_0()
    }
}
