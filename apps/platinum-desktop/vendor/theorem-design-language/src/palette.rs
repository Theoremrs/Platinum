//! Perceptual palette derivation, pins and role origins (DL-003, DL-005).
//!
//! A palette is derived from a canvas and an accent seed in OKLCH, separately
//! for light and dark. Foregrounds are solved against their actual backgrounds
//! for WCAG AA. Status colors keep fixed, independent hues so their meaning
//! survives any accent. Pins override derivation within their scope; an
//! unsatisfiable pin is reported, never silently changed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::color::{contrast_ratio, parse_color, solve_contrast, Oklch, Srgb};
use crate::error::DesignResult;

/// Semantic color roles. Names match Platinum's `ResolvedPalette` fields plus
/// approval and icon layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRole {
    Canvas,
    Panel,
    Elevated,
    TextPrimary,
    TextSecondary,
    Separator,
    ControlBorder,
    Selection,
    Focus,
    ActionAccent,
    ActionAccentFg,
    AttentionFg,
    AttentionBg,
    DangerFg,
    DangerBg,
    SuccessFg,
    SuccessBg,
    ApprovalFg,
    ApprovalBg,
    IconHome,
    IconFolder,
    IconSend,
    IconProfile,
    IconSelection,
}

impl ColorRole {
    pub const ALL: [ColorRole; 24] = [
        ColorRole::Canvas,
        ColorRole::Panel,
        ColorRole::Elevated,
        ColorRole::TextPrimary,
        ColorRole::TextSecondary,
        ColorRole::Separator,
        ColorRole::ControlBorder,
        ColorRole::Selection,
        ColorRole::Focus,
        ColorRole::ActionAccent,
        ColorRole::ActionAccentFg,
        ColorRole::AttentionFg,
        ColorRole::AttentionBg,
        ColorRole::DangerFg,
        ColorRole::DangerBg,
        ColorRole::SuccessFg,
        ColorRole::SuccessBg,
        ColorRole::ApprovalFg,
        ColorRole::ApprovalBg,
        ColorRole::IconHome,
        ColorRole::IconFolder,
        ColorRole::IconSend,
        ColorRole::IconProfile,
        ColorRole::IconSelection,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ColorRole::Canvas => "canvas",
            ColorRole::Panel => "panel",
            ColorRole::Elevated => "elevated",
            ColorRole::TextPrimary => "text_primary",
            ColorRole::TextSecondary => "text_secondary",
            ColorRole::Separator => "separator",
            ColorRole::ControlBorder => "control_border",
            ColorRole::Selection => "selection",
            ColorRole::Focus => "focus",
            ColorRole::ActionAccent => "action_accent",
            ColorRole::ActionAccentFg => "action_accent_fg",
            ColorRole::AttentionFg => "attention_fg",
            ColorRole::AttentionBg => "attention_bg",
            ColorRole::DangerFg => "danger_fg",
            ColorRole::DangerBg => "danger_bg",
            ColorRole::SuccessFg => "success_fg",
            ColorRole::SuccessBg => "success_bg",
            ColorRole::ApprovalFg => "approval_fg",
            ColorRole::ApprovalBg => "approval_bg",
            ColorRole::IconHome => "icon_home",
            ColorRole::IconFolder => "icon_folder",
            ColorRole::IconSend => "icon_send",
            ColorRole::IconProfile => "icon_profile",
            ColorRole::IconSelection => "icon_selection",
        }
    }

    pub fn is_icon(self) -> bool {
        matches!(
            self,
            ColorRole::IconHome
                | ColorRole::IconFolder
                | ColorRole::IconSend
                | ColorRole::IconProfile
                | ColorRole::IconSelection
        )
    }

    /// The role a derived role is computed from, when it is derived from another.
    pub fn derived_from(self) -> Option<ColorRole> {
        Some(match self {
            ColorRole::ActionAccentFg
            | ColorRole::Selection
            | ColorRole::Focus
            | ColorRole::IconHome
            | ColorRole::IconFolder
            | ColorRole::IconSend
            | ColorRole::IconProfile
            | ColorRole::IconSelection => ColorRole::ActionAccent,
            ColorRole::Panel | ColorRole::Elevated | ColorRole::Separator => ColorRole::Canvas,
            ColorRole::TextPrimary | ColorRole::TextSecondary | ColorRole::ControlBorder => {
                ColorRole::Canvas
            }
            _ => return None,
        })
    }

    /// Background the role is read against, for contrast checks.
    pub fn contrast_pair(self) -> Option<(ColorRole, f64)> {
        Some(match self {
            ColorRole::TextPrimary => (ColorRole::Canvas, 4.5),
            ColorRole::TextSecondary => (ColorRole::Canvas, 4.5),
            ColorRole::ActionAccentFg => (ColorRole::ActionAccent, 4.5),
            ColorRole::AttentionFg => (ColorRole::AttentionBg, 4.5),
            ColorRole::DangerFg => (ColorRole::DangerBg, 4.5),
            ColorRole::SuccessFg => (ColorRole::SuccessBg, 4.5),
            ColorRole::ApprovalFg => (ColorRole::ApprovalBg, 4.5),
            ColorRole::Focus => (ColorRole::Canvas, 3.0),
            ColorRole::ControlBorder => (ColorRole::Canvas, 3.0),
            ColorRole::IconHome
            | ColorRole::IconFolder
            | ColorRole::IconSend
            | ColorRole::IconProfile
            | ColorRole::IconSelection => (ColorRole::Canvas, 3.0),
            _ => return None,
        })
    }

    /// Non-color cue that must accompany a status color (DL-005 "color is not
    /// the only signal"); consumers render this glyph/label alongside.
    pub fn status_cue(self) -> Option<&'static str> {
        Some(match self {
            ColorRole::AttentionFg | ColorRole::AttentionBg => "warning-triangle",
            ColorRole::DangerFg | ColorRole::DangerBg => "error-octagon",
            ColorRole::SuccessFg | ColorRole::SuccessBg => "success-check",
            ColorRole::ApprovalFg | ColorRole::ApprovalBg => "approval-shield",
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    Light,
    Dark,
}

/// How icon layers relate to the accent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IconMode {
    /// All icon layers use the accent.
    Unified,
    /// Icon layers spread around the accent hue by a fixed harmonic step.
    #[default]
    Harmonized,
    /// Icon layers keep their own fixed hues.
    Independent,
}

/// Seed for palette derivation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaletteSeed {
    /// Light-scheme canvas color.
    pub canvas: String,
    /// Accent color.
    pub accent: String,
    /// Optional dark-scheme canvas; derived from the light canvas hue if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark_canvas: Option<String>,
    #[serde(default)]
    pub icon_mode: IconMode,
    /// Harmonic hue step for `IconMode::Harmonized`, degrees.
    #[serde(default = "default_harmonic_step")]
    pub harmonic_step: f64,
}

fn default_harmonic_step() -> f64 {
    24.0
}

/// An explicit pin: a fixed color for one role in one scheme (or both).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<String>,
}

impl Pin {
    pub fn both(hex: &str) -> Self {
        Self {
            light: Some(hex.into()),
            dark: Some(hex.into()),
        }
    }
    pub fn for_scheme(&self, scheme: Scheme) -> Option<&str> {
        match scheme {
            Scheme::Light => self.light.as_deref(),
            Scheme::Dark => self.dark.as_deref(),
        }
    }
}

/// Where a resolved color came from (DL-009 inspector).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ColorOrigin {
    Seed {
        field: String,
    },
    Derived {
        from: ColorRole,
        rule: String,
    },
    Status {
        hue: f64,
    },
    Pinned {
        scope: String,
    },
    /// Derivation was adjusted to reach contrast against `against`.
    ContrastSolved {
        from: ColorRole,
        against: ColorRole,
        target: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedColor {
    pub hex: String,
    pub origin: ColorOrigin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PaletteDiagnostic {
    /// A pinned foreground cannot reach its contrast target on its background.
    UnsatisfiablePin {
        role: ColorRole,
        scheme: Scheme,
        against: ColorRole,
        ratio: f64,
        target: f64,
        suggestion: String,
    },
    /// No lightness at this hue reaches the target; the best achievable is used.
    ContrastUnreachable {
        role: ColorRole,
        scheme: Scheme,
        ratio: f64,
        target: f64,
    },
    /// The accent sits close to a status hue; status relies on its cue glyph.
    AccentNearStatus {
        status: ColorRole,
        hue_distance: f64,
    },
    InvalidPin {
        role: ColorRole,
        value: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedScheme {
    pub scheme: Scheme,
    pub colors: BTreeMap<ColorRole, ResolvedColor>,
}

impl ResolvedScheme {
    pub fn hex(&self, role: ColorRole) -> &str {
        &self.colors[&role].hex
    }
    pub fn srgb(&self, role: ColorRole) -> Srgb {
        Srgb::from_hex(self.hex(role)).unwrap_or(Srgb::new(0.0, 0.0, 0.0))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedPaletteSet {
    pub light: ResolvedScheme,
    pub dark: ResolvedScheme,
    pub diagnostics: Vec<PaletteDiagnostic>,
}

impl ResolvedPaletteSet {
    pub fn scheme(&self, scheme: Scheme) -> &ResolvedScheme {
        match scheme {
            Scheme::Light => &self.light,
            Scheme::Dark => &self.dark,
        }
    }
}

/// Fixed status hues (OKLCH degrees), independent of the accent.
pub const STATUS_HUES: [(ColorRole, ColorRole, f64); 4] = [
    (ColorRole::AttentionFg, ColorRole::AttentionBg, 75.0),
    (ColorRole::DangerFg, ColorRole::DangerBg, 27.0),
    (ColorRole::SuccessFg, ColorRole::SuccessBg, 150.0),
    (ColorRole::ApprovalFg, ColorRole::ApprovalBg, 300.0),
];

const ICON_ROLES: [ColorRole; 5] = [
    ColorRole::IconHome,
    ColorRole::IconFolder,
    ColorRole::IconSend,
    ColorRole::IconProfile,
    ColorRole::IconSelection,
];

/// Fixed icon hues for `IconMode::Independent`.
const INDEPENDENT_ICON_HUES: [f64; 5] = [250.0, 85.0, 205.0, 320.0, 160.0];

/// Derive both schemes from a seed and apply pins.
pub fn resolve_palette(
    seed: &PaletteSeed,
    pins: &BTreeMap<ColorRole, Pin>,
    pin_scope: &str,
) -> DesignResult<ResolvedPaletteSet> {
    let canvas = parse_color(&seed.canvas)?;
    let accent = parse_color(&seed.accent)?;
    let dark_canvas = match &seed.dark_canvas {
        Some(c) => Some(parse_color(c)?),
        None => None,
    };
    let mut diagnostics = Vec::new();
    let light = resolve_scheme(
        Scheme::Light,
        canvas,
        dark_canvas,
        accent,
        seed,
        pins,
        pin_scope,
        &mut diagnostics,
    );
    let dark = resolve_scheme(
        Scheme::Dark,
        canvas,
        dark_canvas,
        accent,
        seed,
        pins,
        pin_scope,
        &mut diagnostics,
    );
    let accent_lch = accent.to_oklch();
    if accent_lch.c > 0.03 {
        for (fg, _, hue) in STATUS_HUES {
            let d = accent_lch.hue_distance(Oklch::new(0.6, 0.1, hue));
            if d < 20.0 {
                diagnostics.push(PaletteDiagnostic::AccentNearStatus {
                    status: fg,
                    hue_distance: d,
                });
            }
        }
    }
    Ok(ResolvedPaletteSet {
        light,
        dark,
        diagnostics,
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_scheme(
    scheme: Scheme,
    seed_canvas: Srgb,
    seed_dark_canvas: Option<Srgb>,
    seed_accent: Srgb,
    seed: &PaletteSeed,
    pins: &BTreeMap<ColorRole, Pin>,
    pin_scope: &str,
    diagnostics: &mut Vec<PaletteDiagnostic>,
) -> ResolvedScheme {
    let dark = scheme == Scheme::Dark;
    let mut colors: BTreeMap<ColorRole, ResolvedColor> = BTreeMap::new();
    let canvas_lch = seed_canvas.to_oklch();

    // Pinned values first, so derivations read the pinned inputs.
    let mut pinned: BTreeMap<ColorRole, Srgb> = BTreeMap::new();
    for (role, pin) in pins {
        if let Some(text) = pin.for_scheme(scheme) {
            match parse_color(text) {
                Ok(c) => {
                    pinned.insert(*role, c);
                }
                Err(_) => diagnostics.push(PaletteDiagnostic::InvalidPin {
                    role: *role,
                    value: text.to_string(),
                }),
            }
        }
    }
    let put = |role: ColorRole,
               derived: (Srgb, ColorOrigin),
               colors: &mut BTreeMap<ColorRole, ResolvedColor>| {
        let (c, origin) = match pinned.get(&role) {
            Some(p) => (
                *p,
                ColorOrigin::Pinned {
                    scope: pin_scope.to_string(),
                },
            ),
            None => derived,
        };
        colors.insert(
            role,
            ResolvedColor {
                hex: c.to_hex(),
                origin,
            },
        );
    };

    // Canvas.
    let canvas = if dark {
        match seed_dark_canvas {
            Some(c) => (
                c,
                ColorOrigin::Seed {
                    field: "dark_canvas".into(),
                },
            ),
            None => (
                Oklch::new(0.205, canvas_lch.c.min(0.02), canvas_lch.h).to_srgb(),
                ColorOrigin::Derived {
                    from: ColorRole::Canvas,
                    rule: "dark canvas from light canvas hue".into(),
                },
            ),
        }
    } else {
        (
            seed_canvas,
            ColorOrigin::Seed {
                field: "canvas".into(),
            },
        )
    };
    put(ColorRole::Canvas, canvas, &mut colors);
    let canvas_c = Srgb::from_hex(&colors[&ColorRole::Canvas].hex).unwrap();
    let cl = canvas_c.to_oklch();
    let step = |dl: f64, rule: &str| {
        (
            Oklch::new((cl.l + dl).clamp(0.0, 1.0), cl.c, cl.h).to_srgb(),
            ColorOrigin::Derived {
                from: ColorRole::Canvas,
                rule: rule.into(),
            },
        )
    };
    let lift = if dark { 0.045 } else { -0.025 };
    put(
        ColorRole::Panel,
        step(lift, "canvas lightness step"),
        &mut colors,
    );
    put(
        ColorRole::Elevated,
        step(if dark { 0.085 } else { 0.012 }, "canvas raised step"),
        &mut colors,
    );
    put(
        ColorRole::Separator,
        step(if dark { 0.12 } else { -0.09 }, "canvas separator step"),
        &mut colors,
    );

    // Accent.
    let accent_seed = seed_accent.to_oklch();
    let accent = if dark {
        Oklch::new(accent_seed.l.max(0.68), accent_seed.c, accent_seed.h).gamut_map()
    } else {
        Oklch::new(accent_seed.l.min(0.62), accent_seed.c, accent_seed.h).gamut_map()
    };
    put(
        ColorRole::ActionAccent,
        (
            accent.to_srgb(),
            ColorOrigin::Seed {
                field: "accent".into(),
            },
        ),
        &mut colors,
    );
    let accent_c = Srgb::from_hex(&colors[&ColorRole::ActionAccent].hex).unwrap();

    // Contrast-constrained foregrounds on the actual (possibly pinned) backgrounds.
    let solve = |role: ColorRole,
                 start: Oklch,
                 bg_role: ColorRole,
                 bg: Srgb,
                 target: f64,
                 diagnostics: &mut Vec<PaletteDiagnostic>| {
        match solve_contrast(start, bg, target) {
            Some(c) => (
                c.to_srgb(),
                if (c.l - start.l).abs() > 1e-9 {
                    ColorOrigin::ContrastSolved {
                        from: ColorRole::Canvas,
                        against: bg_role,
                        target,
                    }
                } else {
                    ColorOrigin::Derived {
                        from: bg_role,
                        rule: "contrast-safe derivation".into(),
                    }
                },
            ),
            None => {
                let extreme =
                    Oklch::new(if bg.to_oklch().l > 0.5 { 0.0 } else { 1.0 }, 0.0, 0.0).to_srgb();
                diagnostics.push(PaletteDiagnostic::ContrastUnreachable {
                    role,
                    scheme,
                    ratio: contrast_ratio(extreme, bg),
                    target,
                });
                (
                    extreme,
                    ColorOrigin::Derived {
                        from: bg_role,
                        rule: "best achievable".into(),
                    },
                )
            }
        }
    };
    let text_l = if dark { 0.93 } else { 0.24 };
    let t = solve(
        ColorRole::TextPrimary,
        Oklch::new(text_l, cl.c.min(0.015), cl.h),
        ColorRole::Canvas,
        canvas_c,
        7.0,
        diagnostics,
    );
    put(ColorRole::TextPrimary, t, &mut colors);
    let t2 = solve(
        ColorRole::TextSecondary,
        Oklch::new(if dark { 0.74 } else { 0.48 }, cl.c.min(0.02), cl.h),
        ColorRole::Canvas,
        canvas_c,
        4.5,
        diagnostics,
    );
    put(ColorRole::TextSecondary, t2, &mut colors);
    let border = solve(
        ColorRole::ControlBorder,
        Oklch::new(if dark { 0.5 } else { 0.62 }, cl.c.min(0.02), cl.h),
        ColorRole::Canvas,
        canvas_c,
        3.0,
        diagnostics,
    );
    put(ColorRole::ControlBorder, border, &mut colors);
    let afg_start = if accent_c.to_oklch().l > 0.6 {
        Oklch::new(0.18, 0.02, accent.h)
    } else {
        Oklch::new(0.985, 0.01, accent.h)
    };
    let afg = solve(
        ColorRole::ActionAccentFg,
        afg_start,
        ColorRole::ActionAccent,
        accent_c,
        4.5,
        diagnostics,
    );
    put(ColorRole::ActionAccentFg, afg, &mut colors);
    let focus = solve(
        ColorRole::Focus,
        accent,
        ColorRole::Canvas,
        canvas_c,
        3.0,
        diagnostics,
    );
    put(
        ColorRole::Focus,
        (
            focus.0,
            ColorOrigin::Derived {
                from: ColorRole::ActionAccent,
                rule: "accent, contrast >= 3:1 on canvas".into(),
            },
        ),
        &mut colors,
    );
    let selection = Oklch::new(
        if dark { 0.34 } else { 0.9 },
        (accent.c * 0.35).min(0.08),
        accent.h,
    )
    .to_srgb();
    put(
        ColorRole::Selection,
        (
            selection,
            ColorOrigin::Derived {
                from: ColorRole::ActionAccent,
                rule: "accent tint".into(),
            },
        ),
        &mut colors,
    );

    // Status families with fixed hues.
    for (fg_role, bg_role, hue) in STATUS_HUES {
        let bg = Oklch::new(if dark { 0.3 } else { 0.94 }, 0.05, hue).to_srgb();
        put(bg_role, (bg, ColorOrigin::Status { hue }), &mut colors);
        let bg_c = Srgb::from_hex(&colors[&bg_role].hex).unwrap();
        let fg = solve(
            fg_role,
            Oklch::new(if dark { 0.85 } else { 0.42 }, 0.13, hue),
            bg_role,
            bg_c,
            4.5,
            diagnostics,
        );
        put(fg_role, (fg.0, ColorOrigin::Status { hue }), &mut colors);
    }

    // Icon layers.
    let accent_now = accent_c.to_oklch();
    for (i, role) in ICON_ROLES.iter().enumerate() {
        let (hue, rule) = match seed.icon_mode {
            IconMode::Unified => (accent_now.h, "unified with accent".to_string()),
            IconMode::Harmonized => {
                let offset = (i as f64 - 2.0) * seed.harmonic_step;
                (
                    (accent_now.h + offset).rem_euclid(360.0),
                    format!("accent hue {offset:+}deg"),
                )
            }
            IconMode::Independent => (INDEPENDENT_ICON_HUES[i], "independent hue".to_string()),
        };
        let start = Oklch::new(accent_now.l, accent_now.c.max(0.08), hue);
        let (c, _) = solve(*role, start, ColorRole::Canvas, canvas_c, 3.0, diagnostics);
        put(
            *role,
            (
                c,
                ColorOrigin::Derived {
                    from: ColorRole::ActionAccent,
                    rule,
                },
            ),
            &mut colors,
        );
    }

    // Pinned foregrounds that fail their pair are reported, not altered.
    for role in pinned.keys() {
        if let Some((bg_role, target)) = role.contrast_pair() {
            let fg = Srgb::from_hex(&colors[role].hex).unwrap();
            let bg = Srgb::from_hex(&colors[&bg_role].hex).unwrap();
            let ratio = contrast_ratio(fg, bg);
            if ratio < target {
                let suggestion = solve_contrast(fg.to_oklch(), bg, target)
                    .map(|c| format!("nearest passing lightness gives {}", c.to_hex()))
                    .unwrap_or_else(|| {
                        "no lightness at this hue passes; change hue or background".into()
                    });
                diagnostics.push(PaletteDiagnostic::UnsatisfiablePin {
                    role: *role,
                    scheme,
                    against: bg_role,
                    ratio,
                    target,
                    suggestion,
                });
            }
        }
    }

    ResolvedScheme { scheme, colors }
}

/// Every role pair that must meet contrast, with its measured ratio.
pub fn contrast_report(scheme: &ResolvedScheme) -> Vec<(ColorRole, ColorRole, f64, f64)> {
    ColorRole::ALL
        .iter()
        .filter_map(|role| {
            role.contrast_pair().map(|(bg, target)| {
                (
                    *role,
                    bg,
                    contrast_ratio(scheme.srgb(*role), scheme.srgb(bg)),
                    target,
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(accent: &str) -> PaletteSeed {
        PaletteSeed {
            canvas: "#f6f3ec".into(),
            accent: accent.into(),
            dark_canvas: None,
            icon_mode: IconMode::Harmonized,
            harmonic_step: 24.0,
        }
    }

    #[test]
    fn derived_pairs_meet_contrast() {
        let set = resolve_palette(&seed("#7a3b2e"), &BTreeMap::new(), "global").unwrap();
        for scheme in [&set.light, &set.dark] {
            for (fg, bg, ratio, target) in contrast_report(scheme) {
                assert!(
                    ratio >= target - 1e-6,
                    "{fg:?} on {bg:?}: {ratio} < {target}"
                );
            }
        }
    }

    #[test]
    fn pin_survives_accent_change_and_unpin_restores_derivation() {
        let mut pins = BTreeMap::new();
        pins.insert(ColorRole::IconFolder, Pin::both("#c08a1e"));
        let a = resolve_palette(&seed("#2f6fdb"), &pins, "global").unwrap();
        let b = resolve_palette(&seed("#8e3fbf"), &pins, "global").unwrap();
        assert_eq!(a.light.hex(ColorRole::IconFolder), "#c08a1e");
        assert_eq!(b.light.hex(ColorRole::IconFolder), "#c08a1e");
        assert_ne!(
            a.light.hex(ColorRole::IconSend),
            b.light.hex(ColorRole::IconSend)
        );
        let unpinned = resolve_palette(&seed("#8e3fbf"), &BTreeMap::new(), "global").unwrap();
        assert_ne!(unpinned.light.hex(ColorRole::IconFolder), "#c08a1e");
        assert!(matches!(
            unpinned.light.colors[&ColorRole::IconFolder].origin,
            ColorOrigin::Derived {
                from: ColorRole::ActionAccent,
                ..
            }
        ));
    }

    #[test]
    fn unsatisfiable_pin_is_explained() {
        let mut pins = BTreeMap::new();
        pins.insert(ColorRole::TextPrimary, Pin::both("#eeeeee"));
        let set = resolve_palette(&seed("#2f6fdb"), &pins, "global").unwrap();
        assert!(set.diagnostics.iter().any(|d| matches!(
            d,
            PaletteDiagnostic::UnsatisfiablePin {
                role: ColorRole::TextPrimary,
                scheme: Scheme::Light,
                ..
            }
        )));
        assert_eq!(set.light.hex(ColorRole::TextPrimary), "#eeeeee");
    }

    #[test]
    fn status_hues_ignore_accent() {
        let a = resolve_palette(&seed("#2f6fdb"), &BTreeMap::new(), "g").unwrap();
        let b = resolve_palette(&seed("#1f9e4a"), &BTreeMap::new(), "g").unwrap();
        assert_eq!(
            a.light.hex(ColorRole::SuccessFg),
            b.light.hex(ColorRole::SuccessFg)
        );
        assert!(b.diagnostics.iter().any(|d| matches!(
            d,
            PaletteDiagnostic::AccentNearStatus {
                status: ColorRole::SuccessFg,
                ..
            }
        )));
    }
}
