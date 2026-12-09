//! Projections of a resolved design onto other consumers (DL-012).
//!
//! The web projection targets Theorem UI's existing appearance owner
//! (`src/lib/appearance.ts`, theorem-appearance-v1): a validated custom
//! palette keyed by its CSS tokens plus per-surface materials from its
//! `flat | paper | glass | liquid` vocabulary. Everything the web owner
//! cannot express (corner geometry, elevation, spring motion, gradients,
//! refraction parity) is listed in `unsupported`; nothing claims parity it
//! does not have. Inks are re-solved against every surface the web contrast
//! gate pairs them with, and each adjustment is recorded.
//!
//! The terminal projection maps semantic roles to truecolor and xterm-256
//! colors with attributes and non-color cues; it draws no shapes, shadows or
//! materials and says so.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::color::{contrast_ratio, solve_contrast, Oklch, Srgb};
use crate::geometry::Shape;
use crate::material::{ElevationLevel, Material};
use crate::palette::{ColorRole, ResolvedScheme, Scheme};
use crate::recipe::{ResolvedDesign, Role};

pub const WEB_PROJECTION_SCHEMA: &str = "theorem.design-web-projection/1";
pub const TUI_PROJECTION_SCHEMA: &str = "theorem.design-tui-projection/1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnsupportedEffect {
    pub role: String,
    pub effect: String,
    /// What the consumer does instead.
    pub consumer: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenAdjustment {
    pub scheme: Scheme,
    pub token: String,
    pub from: String,
    pub to: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebCustomPalette {
    pub name: String,
    pub light: BTreeMap<String, String>,
    pub dark: BTreeMap<String, String>,
}

/// Shaped as Theorem UI's `AppearanceOverrides` subset it validates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebOverrides {
    pub palette: String,
    pub custom_palette: WebCustomPalette,
    pub materials: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebProjection {
    pub schema: String,
    pub program_id: String,
    pub overrides: WebOverrides,
    pub unsupported: Vec<UnsupportedEffect>,
    pub adjustments: Vec<TokenAdjustment>,
    /// Tokens that could not reach their contrast target on every paired surface.
    pub unresolved: Vec<TokenAdjustment>,
}

/// Web surfaces read against by inks (mirrors the web owner's readable set).
const READABLE: &[&str] = &[
    "surface-neutral",
    "surface-sidebar",
    "surface-composer",
    "surface-user-message",
    "popover",
    "surface-artifact",
    "surface-hover",
    "surface-selected",
];
const BOUNDARY_SURFACES: &[&str] = &[
    "surface-neutral",
    "surface-sidebar",
    "surface-composer",
    "popover",
    "surface-artifact",
];

fn shift_l(c: Srgb, dl: f64) -> Srgb {
    let o = c.to_oklch();
    Oklch::new((o.l + dl).clamp(0.0, 1.0), o.c, o.h).to_srgb()
}

fn role_color(design: &ResolvedDesign, scheme: Scheme, role: Role) -> Srgb {
    let r = &design.roles[&role];
    design
        .palette_for(role)
        .scheme(scheme)
        .srgb(r.effective_material.base_role())
}

/// The 8-bit color a consumer receives. Contrast is judged on it, as the
/// consumer's own gate judges it, not on the unrounded value.
fn emitted(c: Srgb) -> Srgb {
    Srgb::from_hex(&c.to_hex()).unwrap_or(c)
}

/// Re-solve `start` until it meets `target` against every listed surface,
/// judged on the emitted colors.
fn solve_against(start: Srgb, surfaces: &[Srgb], target: f64) -> (Srgb, bool) {
    let surfaces: Vec<Srgb> = surfaces.iter().map(|s| emitted(*s)).collect();
    let surfaces = surfaces.as_slice();
    let mut c = emitted(start);
    for _ in 0..6 {
        let worst = surfaces
            .iter()
            .copied()
            .min_by(|a, b| contrast_ratio(c, *a).total_cmp(&contrast_ratio(c, *b)));
        let Some(worst) = worst else { return (c, true) };
        if contrast_ratio(c, worst) >= target {
            return (c, true);
        }
        match solve_contrast(c.to_oklch(), worst, target + 0.02) {
            Some(s) => c = emitted(s.to_srgb()),
            None => return (c, false),
        }
    }
    let ok = surfaces.iter().all(|s| contrast_ratio(c, *s) >= target);
    (c, ok)
}

struct SchemeTokens<'a> {
    scheme: Scheme,
    tokens: BTreeMap<String, Srgb>,
    adjustments: &'a mut Vec<TokenAdjustment>,
    unresolved: &'a mut Vec<TokenAdjustment>,
}

impl SchemeTokens<'_> {
    fn put(&mut self, token: &str, c: Srgb) {
        self.tokens.insert(token.into(), c.clamped());
    }
    fn get(&self, token: &str) -> Srgb {
        self.tokens[token]
    }
    fn ink(&mut self, token: &str, start: Srgb, surfaces: &[&str], target: f64) {
        let bgs: Vec<Srgb> = surfaces.iter().map(|s| self.get(s)).collect();
        let (c, ok) = solve_against(start, &bgs, target);
        let rec = TokenAdjustment {
            scheme: self.scheme,
            token: token.into(),
            from: start.to_hex(),
            to: c.to_hex(),
            reason: format!("{target}:1 against {}", surfaces.join(", ")),
        };
        if !ok {
            self.unresolved.push(rec);
        } else if rec.from != rec.to {
            self.adjustments.push(rec);
        }
        self.put(token, c);
    }
}

fn web_scheme(
    design: &ResolvedDesign,
    scheme: Scheme,
    adjustments: &mut Vec<TokenAdjustment>,
    unresolved: &mut Vec<TokenAdjustment>,
) -> BTreeMap<String, String> {
    let pal: &ResolvedScheme = design.palette.scheme(scheme);
    let c = |r: ColorRole| pal.srgb(r);
    let dark = scheme == Scheme::Dark;
    let step = if dark { 0.035 } else { -0.035 };
    let mut t = SchemeTokens {
        scheme,
        tokens: BTreeMap::new(),
        adjustments,
        unresolved,
    };
    // Surfaces.
    t.put(
        "surface-neutral",
        role_color(design, scheme, Role::WorkspaceGround),
    );
    t.put(
        "surface-sidebar",
        role_color(design, scheme, Role::Navigation),
    );
    t.put(
        "surface-composer",
        role_color(design, scheme, Role::Composer),
    );
    t.put("popover", role_color(design, scheme, Role::Popover));
    t.put("surface-user-message", c(ColorRole::Panel));
    t.put(
        "surface-artifact",
        role_color(design, scheme, Role::Artifact),
    );
    t.put("surface-hover", shift_l(c(ColorRole::Canvas), step));
    t.put("surface-selected", c(ColorRole::Selection));
    t.put("error-container", c(ColorRole::DangerBg));
    t.put("teal-container", c(ColorRole::SuccessBg));
    t.put("ochre-container", c(ColorRole::AttentionBg));
    t.put("action-container", c(ColorRole::ApprovalBg));
    let insight_fill = Oklch::new(if dark { 0.3 } else { 0.94 }, 0.05, 85.0).to_srgb();
    t.put("insight-container", insight_fill);
    t.put("line-separator", c(ColorRole::Separator));
    // Accent family.
    let accent = c(ColorRole::ActionAccent);
    t.put("redwood", accent);
    // Hover and pressed step away from the text they carry, so a state never
    // brings the fill closer to it: darker under light text, lighter under dark.
    let on_accent = c(ColorRole::ActionAccentFg);
    let (on_base, _) = solve_against(on_accent, &[accent], 4.5);
    let away = if on_base.relative_luminance() > accent.relative_luminance() {
        -1.0
    } else {
        1.0
    };
    t.put("redwood-hover", shift_l(accent, away * 0.04));
    t.put("redwood-pressed", shift_l(accent, away * 0.08));
    t.ink(
        "on-redwood",
        on_accent,
        &["redwood", "redwood-hover", "redwood-pressed"],
        4.5,
    );
    // Inks on readable surfaces.
    t.ink("ink", c(ColorRole::TextPrimary), READABLE, 4.5);
    t.ink("ink-muted", c(ColorRole::TextSecondary), READABLE, 4.5);
    t.ink("redwood-ink", accent, READABLE, 4.5);
    t.ink("attention-ink", c(ColorRole::AttentionFg), READABLE, 4.5);
    t.ink(
        "line-control",
        c(ColorRole::ControlBorder),
        BOUNDARY_SURFACES,
        3.0,
    );
    t.ink("focus", c(ColorRole::Focus), BOUNDARY_SURFACES, 3.0);
    // Status pairs.
    t.ink(
        "error-ink",
        c(ColorRole::DangerFg),
        &["error-container"],
        4.5,
    );
    t.put("error-solid", c(ColorRole::DangerFg));
    let on_error_start = if dark {
        Srgb::new(0.06, 0.06, 0.07)
    } else {
        Srgb::new(1.0, 1.0, 1.0)
    };
    t.ink("on-error", on_error_start, &["error-solid"], 4.5);
    t.ink(
        "teal-ink",
        c(ColorRole::SuccessFg),
        &["teal-container"],
        4.5,
    );
    t.ink(
        "ochre-ink",
        c(ColorRole::AttentionFg),
        &["ochre-container"],
        4.5,
    );
    let mut action_surfaces = vec!["action-container"];
    action_surfaces.extend_from_slice(READABLE);
    t.ink(
        "action-ink",
        c(ColorRole::ApprovalFg),
        &action_surfaces,
        4.5,
    );
    let mut insight_surfaces = vec!["insight-container"];
    insight_surfaces.extend_from_slice(READABLE);
    t.ink(
        "insight-ink",
        Oklch::new(if dark { 0.8 } else { 0.5 }, 0.12, 85.0).to_srgb(),
        &insight_surfaces,
        4.5,
    );
    // Categorical series from the icon family (graphics: 3:1).
    for (i, role) in [
        ColorRole::IconHome,
        ColorRole::IconFolder,
        ColorRole::IconSend,
        ColorRole::IconProfile,
        ColorRole::IconSelection,
    ]
    .into_iter()
    .enumerate()
    {
        t.ink(&format!("series-{}", i + 1), c(role), READABLE, 3.0);
    }
    t.tokens.into_iter().map(|(k, v)| (k, v.to_hex())).collect()
}

fn web_material(m: &Material) -> (&'static str, Option<String>) {
    match m {
        Material::Pigment { .. } => ("flat", None),
        Material::Paper { .. } => ("paper", None),
        Material::Gradient { .. } => ("flat", Some("gradient material: web paints the top stop flat".into())),
        Material::Frost { .. } => ("glass", None),
        Material::Glass { .. } => (
            "liquid",
            Some("refractive glass: web liquid glass is an approximation; no parity with the native backdrop pass is claimed".into()),
        ),
    }
}

/// Project onto Theorem UI's appearance owner.
pub fn web(design: &ResolvedDesign, name: &str) -> WebProjection {
    let mut adjustments = Vec::new();
    let mut unresolved = Vec::new();
    let light = web_scheme(design, Scheme::Light, &mut adjustments, &mut unresolved);
    let dark = web_scheme(design, Scheme::Dark, &mut adjustments, &mut unresolved);
    let mut materials = BTreeMap::new();
    let mut unsupported = Vec::new();
    for (web_role, role) in [
        ("canvas", Role::WorkspaceGround),
        ("navigation", Role::Navigation),
        ("composer", Role::Composer),
        ("popover", Role::Popover),
        ("artifact", Role::Artifact),
        ("status", Role::Status),
    ] {
        let r = &design.roles[&role];
        let (m, note) = web_material(&r.material);
        materials.insert(web_role.to_string(), m.to_string());
        if let Some(reason) = note {
            unsupported.push(UnsupportedEffect {
                role: role.as_str().into(),
                effect: r.material.kind_name().into(),
                consumer: format!("material `{m}`"),
                reason,
            });
        }
    }
    for role in Role::ALL {
        let r = &design.roles[&role];
        if !matches!(r.shape, Shape::Rect) {
            unsupported.push(UnsupportedEffect {
                role: role.as_str().into(),
                effect: format!("shape {}", r.shape.kind_name()),
                consumer: "web component radii".into(),
                reason: "the web appearance owner has no per-role geometry; corners keep the web defaults".into(),
            });
        }
        if r.elevation.level != ElevationLevel::Ground {
            unsupported.push(UnsupportedEffect {
                role: role.as_str().into(),
                effect: format!("elevation {:?}", r.elevation.level).to_lowercase(),
                consumer: "web shadows".into(),
                reason: "derived contact/ambient shadows are not projected; the web keeps its own shadow tokens".into(),
            });
        }
    }
    unsupported.push(UnsupportedEffect {
        role: "*".into(),
        effect: "spring motion parameters".into(),
        consumer: "web motion preference".into(),
        reason: "the web owner honors reduced/standard motion only".into(),
    });
    if !design.role_palettes.is_empty() {
        unsupported.push(UnsupportedEffect {
            role: design
                .role_palettes
                .keys()
                .map(|r| r.as_str())
                .collect::<Vec<_>>()
                .join(","),
            effect: "role-scoped color pins".into(),
            consumer: "global custom palette".into(),
            reason: "web palettes are global; role-scoped pins are not projected".into(),
        });
    }
    WebProjection {
        schema: WEB_PROJECTION_SCHEMA.into(),
        program_id: design.program_id.clone(),
        overrides: WebOverrides {
            palette: "custom".into(),
            custom_palette: WebCustomPalette {
                name: name.chars().take(60).collect(),
                light,
                dark,
            },
            materials,
        },
        unsupported,
        adjustments,
        unresolved,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuiStyle {
    pub fg: String,
    pub bg: Option<String>,
    pub fg_256: u8,
    pub bg_256: Option<u8>,
    pub bold: bool,
    pub underline: bool,
    /// Non-color cue a terminal renders beside status text.
    pub cue: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuiProjection {
    pub schema: String,
    pub program_id: String,
    pub light: BTreeMap<String, TuiStyle>,
    pub dark: BTreeMap<String, TuiStyle>,
    pub unsupported: Vec<UnsupportedEffect>,
}

/// The xterm 256-color palette.
fn xterm(index: u8) -> Srgb {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 0, 0),
        (0, 205, 0),
        (205, 205, 0),
        (0, 0, 238),
        (205, 0, 205),
        (0, 205, 205),
        (229, 229, 229),
        (127, 127, 127),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (92, 92, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    let (r, g, b) = match index {
        0..=15 => BASE[index as usize],
        16..=231 => {
            let i = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        _ => {
            let v = 8 + (index - 232) * 10;
            (v, v, v)
        }
    };
    Srgb::new(
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    )
}

/// Nearest xterm-256 index by OKLab distance (16..=255; the first 16 vary by terminal).
pub fn nearest_256(c: Srgb) -> u8 {
    let target = c.to_oklab();
    (16u8..=255)
        .min_by(|a, b| {
            target
                .delta_e(xterm(*a).to_oklab())
                .total_cmp(&target.delta_e(xterm(*b).to_oklab()))
        })
        .expect("non-empty range")
}

fn tui_scheme(design: &ResolvedDesign, scheme: Scheme) -> BTreeMap<String, TuiStyle> {
    let pal = design.palette.scheme(scheme);
    let mut out = BTreeMap::new();
    let mut put =
        |name: &str, fg: ColorRole, bg: Option<ColorRole>, bold: bool, underline: bool| {
            let f = pal.srgb(fg);
            let b = bg.map(|b| pal.srgb(b));
            out.insert(
                name.to_string(),
                TuiStyle {
                    fg: f.to_hex(),
                    bg: b.map(|b| b.to_hex()),
                    fg_256: nearest_256(f),
                    bg_256: b.map(nearest_256),
                    bold,
                    underline,
                    cue: fg.status_cue().map(str::to_string),
                },
            );
        };
    put(
        "text",
        ColorRole::TextPrimary,
        Some(ColorRole::Canvas),
        false,
        false,
    );
    put("metadata", ColorRole::TextSecondary, None, false, false);
    put("accent", ColorRole::ActionAccent, None, true, false);
    put("link", ColorRole::ActionAccent, None, false, true);
    put(
        "selection",
        ColorRole::TextPrimary,
        Some(ColorRole::Selection),
        false,
        false,
    );
    put("focus", ColorRole::Focus, None, true, true);
    put("separator", ColorRole::Separator, None, false, false);
    put(
        "warning",
        ColorRole::AttentionFg,
        Some(ColorRole::AttentionBg),
        true,
        false,
    );
    put(
        "error",
        ColorRole::DangerFg,
        Some(ColorRole::DangerBg),
        true,
        false,
    );
    put(
        "success",
        ColorRole::SuccessFg,
        Some(ColorRole::SuccessBg),
        true,
        false,
    );
    put(
        "approval",
        ColorRole::ApprovalFg,
        Some(ColorRole::ApprovalBg),
        true,
        true,
    );
    out
}

/// Project onto a terminal (TUI/Rune) consumer contract.
pub fn tui(design: &ResolvedDesign) -> TuiProjection {
    let unsupported = ["shape", "material", "elevation", "motion"]
        .into_iter()
        .map(|effect| UnsupportedEffect {
            role: "*".into(),
            effect: effect.into(),
            consumer: "terminal cells".into(),
            reason: "terminals render text cells; this is never drawn or simulated".into(),
        })
        .collect();
    TuiProjection {
        schema: TUI_PROJECTION_SCHEMA.into(),
        program_id: design.program_id.clone(),
        light: tui_scheme(design, Scheme::Light),
        dark: tui_scheme(design, Scheme::Dark),
        unsupported,
    }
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
    fn web_inks_meet_their_pairs() {
        let d = calm();
        let p = web(&d, "Calm");
        assert!(p.unresolved.is_empty(), "{:?}", p.unresolved);
        for scheme in [
            &p.overrides.custom_palette.light,
            &p.overrides.custom_palette.dark,
        ] {
            let get = |t: &str| Srgb::from_hex(&scheme[t]).unwrap();
            for s in READABLE {
                assert!(contrast_ratio(get("ink"), get(s)) >= 4.5, "ink on {s}");
                assert!(
                    contrast_ratio(get("redwood-ink"), get(s)) >= 4.5,
                    "link on {s}"
                );
            }
            assert!(contrast_ratio(get("on-redwood"), get("redwood")) >= 4.5);
            assert!(contrast_ratio(get("error-ink"), get("error-container")) >= 4.5);
        }
        assert!(p
            .unsupported
            .iter()
            .any(|u| u.role == "composer" && u.effect.starts_with("shape")));
        assert!(p
            .unsupported
            .iter()
            .any(|u| u.role == "composer" && u.effect.starts_with("elevation")));
    }

    /// The tokens Theorem UI's custom palette accepts: the values of `COLOR_ROLES`
    /// in its `src/lib/appearance-policy.ts` (main 90b21a3b). It refuses any other key.
    const WEB_TOKENS: [&str; 36] = [
        "surface-neutral",
        "surface-sidebar",
        "surface-composer",
        "surface-user-message",
        "popover",
        "surface-artifact",
        "error-container",
        "surface-hover",
        "surface-selected",
        "ink",
        "ink-muted",
        "attention-ink",
        "redwood-ink",
        "line-separator",
        "line-control",
        "redwood",
        "redwood-hover",
        "redwood-pressed",
        "on-redwood",
        "focus",
        "error-ink",
        "error-solid",
        "on-error",
        "teal-ink",
        "teal-container",
        "ochre-ink",
        "ochre-container",
        "action-ink",
        "action-container",
        "insight-ink",
        "insight-container",
        "series-1",
        "series-2",
        "series-3",
        "series-4",
        "series-5",
    ];

    /// Theorem UI's contrast gate (`COLOR_PAIRS`, same file and revision) as token
    /// pairs: the web refuses a custom palette when any of these misses its minimum.
    fn web_gate() -> Vec<(&'static str, &'static str, f64)> {
        let readable = [
            "surface-neutral",
            "surface-sidebar",
            "surface-composer",
            "surface-user-message",
            "popover",
            "surface-artifact",
            "surface-hover",
            "surface-selected",
        ];
        let mut pairs = Vec::new();
        for bg in readable {
            for fg in [
                "ink",
                "ink-muted",
                "redwood-ink",
                "attention-ink",
                "action-ink",
                "insight-ink",
            ] {
                pairs.push((fg, bg, 4.5));
            }
            for fg in ["series-1", "series-2", "series-3", "series-4", "series-5"] {
                pairs.push((fg, bg, 3.0));
            }
        }
        pairs.push(("ink-muted", "surface-composer", 4.5));
        for bg in ["redwood", "redwood-hover", "redwood-pressed"] {
            pairs.push(("on-redwood", bg, 4.5));
        }
        for (fg, bg) in [
            ("on-error", "error-solid"),
            ("error-ink", "error-container"),
            ("teal-ink", "teal-container"),
            ("ochre-ink", "ochre-container"),
            ("action-ink", "action-container"),
            ("insight-ink", "insight-container"),
        ] {
            pairs.push((fg, bg, 4.5));
        }
        for bg in [
            "surface-neutral",
            "surface-sidebar",
            "surface-composer",
            "popover",
            "surface-artifact",
        ] {
            pairs.push(("focus", bg, 3.0));
            pairs.push(("line-control", bg, 3.0));
        }
        pairs
    }

    /// Every pair the web gate checks, judged as the web judges it: on the emitted
    /// 8-bit colors. Returns the failures.
    fn gate_failures(p: &WebProjection) -> Vec<String> {
        let mut failures = Vec::new();
        for (name, scheme) in [
            ("light", &p.overrides.custom_palette.light),
            ("dark", &p.overrides.custom_palette.dark),
        ] {
            let get = |t: &str| Srgb::from_hex(&scheme[t]).unwrap();
            for (fg, bg, min) in web_gate() {
                let ratio = contrast_ratio(get(fg), get(bg));
                if ratio < min {
                    failures.push(format!(
                        "{name}: {fg} on {bg} is {ratio:.3}:1, needs {min}:1"
                    ));
                }
            }
        }
        failures
    }

    fn with_accent(accent: &str) -> Recipe {
        let mut recipe = Recipe::calm();
        recipe
            .graph
            .get_mut("palette")
            .unwrap()
            .params
            .insert("accent".into(), crate::graph::ParamValue::text(accent));
        recipe
    }

    /// The projection is a palette the web owner accepts: only its tokens, and
    /// every pair of its contrast gate met, across accents a person can choose.
    #[test]
    fn web_palette_passes_the_web_owners_gate_across_accents() {
        let mut checked = 0;
        let mut failures = Vec::new();
        for hue in (0..360).step_by(15) {
            for (l, c) in [(0.45, 0.12), (0.6, 0.15), (0.75, 0.1)] {
                let accent = Oklch::new(l, c, f64::from(hue)).to_hex();
                for recipe in [with_accent(&accent), {
                    // Refractive glass on the composer, as the Lab's material control sets it.
                    let mut r = with_accent(&accent);
                    let node = r.graph.get_mut("surface.material").unwrap();
                    node.op = "material.glass".into();
                    node.params.clear();
                    node.params
                        .insert("tint".into(), crate::graph::ParamValue::text("elevated"));
                    r
                }] {
                    let design = recipe
                        .resolve(&ResolveOptions::default(), &Limits::default())
                        .unwrap();
                    let p = web(&design, "Sweep");
                    for scheme in [
                        &p.overrides.custom_palette.light,
                        &p.overrides.custom_palette.dark,
                    ] {
                        let keys: Vec<&str> = scheme.keys().map(String::as_str).collect();
                        let mut expected = WEB_TOKENS.to_vec();
                        expected.sort_unstable();
                        assert_eq!(keys, expected, "only the web owner's tokens");
                    }
                    failures.extend(p.unresolved.iter().map(|u| {
                        format!(
                            "{accent}: {:?} {} unresolved ({})",
                            u.scheme, u.token, u.reason
                        )
                    }));
                    failures.extend(
                        gate_failures(&p)
                            .into_iter()
                            .map(|f| format!("{accent}: {f}")),
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 24 * 3 * 2);
        assert!(
            failures.is_empty(),
            "{} gate failures:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Positive control: the gate check sees a failure when one is there.
    #[test]
    fn the_gate_check_catches_a_failing_pair() {
        let mut p = web(&calm(), "Calm");
        let selected = p.overrides.custom_palette.light["surface-selected"].clone();
        p.overrides
            .custom_palette
            .light
            .insert("insight-ink".into(), selected);
        assert!(gate_failures(&p)
            .iter()
            .any(|f| f.starts_with("light: insight-ink on")));
    }

    #[test]
    fn tui_reports_what_it_does_not_draw() {
        let t = tui(&calm());
        assert_eq!(t.unsupported.len(), 4);
        assert_eq!(t.light["error"].cue.as_deref(), Some("error-octagon"));
        assert!(t.light["text"].fg_256 >= 16);
    }

    #[test]
    fn nearest_256_is_exact_on_cube_colors() {
        assert_eq!(nearest_256(Srgb::new(1.0, 0.0, 0.0)), 196);
        assert_eq!(nearest_256(xterm(244)), 244);
    }
}
