//! Appearance, versioned semantic theme tokens (v3 with v2 and v1 compatibility migration),
//! real density layout geometry tokens, WCAG contrast verification, preview/cancel/commit,
//! lossless web-CSS import/export (`PTD-013`, `PTD-AT-05`, `P4-02`, `P4-AT-09`..`AT-13`), and
//! design recipes with named revisions, scoped previews, authorized activation, receipts and
//! last-good recovery (SPEC-THEOREM-DESIGN-LAB-1.0 `DL-001`, `DL-010`, `DL-012`; see
//! [`crate::design`]).

use crate::design::{
    ActivationAction, ActivationAuthority, ActivationReceipt, ApplyReceipt, AuthorizedDesign,
    DesignCandidate, DesignLibrary, DesignRecovery, DesignRefusal, DesignSelection, DesignSource,
    DesiredVsEffective, EffectiveDesign, LibraryFile, MAX_RECEIPTS, PreviewScope, Readback,
    corner_radius, dl, projected_roles, resolve_recipe, resolve_revision,
};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Current durable appearance schema version (`v2` adds distinct semantic role tokens, `v3`
/// the design recipe selection).
pub const APPEARANCE_SCHEMA_VERSION: u32 = 3;

/// File name of the design library, kept beside the appearance file.
pub const DESIGN_LIBRARY_FILE: &str = "design-library.json";

/// Light, dark, or system-following appearance preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    Light,
    #[default]
    Dark,
    System,
}

impl AppearanceMode {
    /// Parse a case-insensitive mode name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "system" | "match_system" => Some(Self::System),
            _ => None,
        }
    }

    /// Canonical wire/UI identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }
}

/// Application density tier driving real layout spacing & row geometry (`F01`, `P4-AT-09`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DensityTier {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

impl DensityTier {
    /// Resolve concrete layout geometry tokens without changing font size (`P4-AT-09`).
    #[must_use]
    pub const fn resolved_density(self) -> ResolvedDensity {
        match self {
            Self::Compact => ResolvedDensity {
                tier: Self::Compact,
                row_height_px: 28.0,
                row_inset_x_px: 8.0,
                row_inset_y_px: 4.0,
                control_gap_px: 4.0,
                section_gap_px: 16.0,
                decision_pad_px: 10.0,
                composer_inset_x_px: 10.0,
                composer_inset_y_px: 8.0,
                page_inset_x_px: 14.0,
                radius_sm_px: 5.0,
                radius_lg_px: 8.0,
            },
            Self::Standard => ResolvedDensity {
                tier: Self::Standard,
                row_height_px: 32.0,
                row_inset_x_px: 10.0,
                row_inset_y_px: 6.0,
                control_gap_px: 6.0,
                section_gap_px: 20.0,
                decision_pad_px: 12.0,
                composer_inset_x_px: 12.0,
                composer_inset_y_px: 10.0,
                page_inset_x_px: 18.0,
                radius_sm_px: 5.0,
                radius_lg_px: 8.0,
            },
            Self::Comfortable => ResolvedDensity {
                tier: Self::Comfortable,
                row_height_px: 36.0,
                row_inset_x_px: 12.0,
                row_inset_y_px: 8.0,
                control_gap_px: 8.0,
                section_gap_px: 24.0,
                decision_pad_px: 14.0,
                composer_inset_x_px: 14.0,
                composer_inset_y_px: 12.0,
                page_inset_x_px: 22.0,
                radius_sm_px: 5.0,
                radius_lg_px: 8.0,
            },
        }
    }
}

/// Concrete spacing and row geometry tokens consumed directly by desktop views (`F01`, `P4-AT-09`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedDensity {
    pub tier: DensityTier,
    pub row_height_px: f32,
    pub row_inset_x_px: f32,
    pub row_inset_y_px: f32,
    pub control_gap_px: f32,
    pub section_gap_px: f32,
    pub decision_pad_px: f32,
    pub composer_inset_x_px: f32,
    pub composer_inset_y_px: f32,
    pub page_inset_x_px: f32,
    pub radius_sm_px: f32,
    pub radius_lg_px: f32,
}

/// Versioned semantic color & geometry overrides (`v2` explicit role separation + `v1` compatibility fields).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SemanticTokenOverrides {
    // ---- v2 explicit semantic role overrides (`P4-02`, `F02`) ----
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_primary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_secondary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub separator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_accent_fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger_fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger_bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_sm_px: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_lg_px: Option<u16>,

    // ---- Legacy v1 fields preserved for seamless v1 -> v2 migration (`P4-AT-11`) ----
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_px: Option<u16>,
}

impl SemanticTokenOverrides {
    /// Every colour override by its theme-file key: the v2 roles, then the legacy v1 keys
    /// that commit migrates. One list serves theme import, validation and load.
    fn colors_mut(&mut self) -> [(&'static str, &mut Option<String>); 22] {
        [
            ("canvas", &mut self.canvas),
            ("panel", &mut self.panel),
            ("elevated", &mut self.elevated),
            ("text_primary", &mut self.text_primary),
            ("text_secondary", &mut self.text_secondary),
            ("separator", &mut self.separator),
            ("control_border", &mut self.control_border),
            ("selection", &mut self.selection),
            ("focus", &mut self.focus),
            ("action_accent", &mut self.action_accent),
            ("action_accent_fg", &mut self.action_accent_fg),
            ("attention_fg", &mut self.attention_fg),
            ("attention_bg", &mut self.attention_bg),
            ("danger_fg", &mut self.danger_fg),
            ("danger_bg", &mut self.danger_bg),
            ("success_fg", &mut self.success_fg),
            ("success_bg", &mut self.success_bg),
            ("background", &mut self.background),
            ("foreground", &mut self.foreground),
            ("primary", &mut self.primary),
            ("accent", &mut self.accent),
            ("border", &mut self.border),
        ]
    }

    /// The first override that is not a colour, by key and value as written.
    fn first_invalid_color(&self) -> Option<(&'static str, String)> {
        self.clone()
            .colors_mut()
            .into_iter()
            .find_map(|(key, value)| {
                value
                    .as_deref()
                    .filter(|color| parse_hex_rgb(color).is_none())
                    .map(|color| (key, color.to_string()))
            })
    }

    /// Drop overrides that are not colours. Resolution never rendered them, so a profile
    /// saved before colours were validated keeps the look it had and can be saved again.
    fn drop_invalid_colors(&mut self) {
        for (_, slot) in self.colors_mut() {
            if slot
                .as_deref()
                .is_some_and(|color| parse_hex_rgb(color).is_none())
            {
                *slot = None;
            }
        }
    }

    /// Migrate legacy `v1` coarse token keys into explicit `v2` semantic roles without
    /// misinterpreting legacy `accent` (which was a surface fill) as a high-emphasis `action_accent` (`P4-AT-11`).
    pub fn migrate_legacy_v1(&mut self) {
        if self.canvas.is_none()
            && let Some(bg) = self.background.take()
        {
            self.canvas = Some(bg);
        }
        if self.text_primary.is_none()
            && let Some(fg) = self.foreground.take()
        {
            self.text_primary = Some(fg);
        }
        if self.action_accent.is_none()
            && let Some(primary) = self.primary.take()
        {
            self.action_accent = Some(primary);
        }
        // CRITICAL `P4-AT-11`: In v1, `accent` painted `secondary`/`muted`/`list_active`
        // (surface fill), NOT primary buttons. Preserve it as `elevated` surface fill!
        if self.elevated.is_none()
            && let Some(legacy_surface) = self.accent.take()
        {
            self.elevated = Some(legacy_surface);
        }
        if self.separator.is_none()
            && let Some(border) = self.border.take()
        {
            self.separator = Some(border);
        }
        if self.radius_sm_px.is_none()
            && let Some(radius) = self.radius_px.take()
        {
            self.radius_sm_px = Some(radius);
        }
    }
}

/// Complete, opaque resolved color palette shared by BOTH the live GPUI Kit theme
/// bridge AND Settings theme preview thumbnails (`F02`, `P4-AT-10`, `P4-AT-12`, `P4-AT-13`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPalette {
    pub is_dark: bool,
    pub canvas: String,
    pub panel: String,
    pub elevated: String,
    pub text_primary: String,
    pub text_secondary: String,
    pub separator: String,
    pub control_border: String,
    pub selection: String,
    pub focus: String,
    pub action_accent: String,
    pub action_accent_fg: String,
    pub attention_fg: String,
    pub attention_bg: String,
    pub danger_fg: String,
    pub danger_bg: String,
    pub success_fg: String,
    pub success_bg: String,
    pub radius_sm_px: u16,
    pub radius_lg_px: u16,
}

/// Built-in theme preset definition backed by a single canonical [`ResolvedPalette`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinThemePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub mode: AppearanceMode,
    pub palette: ResolvedPalette,
}

impl BuiltinThemePreset {
    /// Convert this preset into clean `v2` semantic overrides.
    pub fn to_overrides(&self) -> SemanticTokenOverrides {
        let p = &self.palette;
        SemanticTokenOverrides {
            canvas: Some(p.canvas.clone()),
            panel: Some(p.panel.clone()),
            elevated: Some(p.elevated.clone()),
            text_primary: Some(p.text_primary.clone()),
            text_secondary: Some(p.text_secondary.clone()),
            separator: Some(p.separator.clone()),
            control_border: Some(p.control_border.clone()),
            selection: Some(p.selection.clone()),
            focus: Some(p.focus.clone()),
            action_accent: Some(p.action_accent.clone()),
            action_accent_fg: Some(p.action_accent_fg.clone()),
            attention_fg: Some(p.attention_fg.clone()),
            attention_bg: Some(p.attention_bg.clone()),
            danger_fg: Some(p.danger_fg.clone()),
            danger_bg: Some(p.danger_bg.clone()),
            success_fg: Some(p.success_fg.clone()),
            success_bg: Some(p.success_bg.clone()),
            radius_sm_px: Some(p.radius_sm_px),
            radius_lg_px: Some(p.radius_lg_px),
            ..SemanticTokenOverrides::default()
        }
    }
}

/// Return all built-in Platinum Desktop theme presets, including the Pass 4 warm-neutral +
/// modest-violet dark/light pair (`Platinum Slate` / `Platinum Paper`) alongside existing presets.
pub fn builtin_theme_presets() -> Vec<BuiltinThemePreset> {
    vec![
        BuiltinThemePreset {
            id: "Platinum Slate",
            label: "Platinum Slate",
            mode: AppearanceMode::Dark,
            palette: ResolvedPalette {
                is_dark: true,
                canvas: "#111114".into(),
                panel: "#16161A".into(),
                elevated: "#1D1D22".into(),
                text_primary: "#EDEDEF".into(),
                text_secondary: "#9A9AA6".into(),
                separator: "#27272E".into(),
                control_border: "#686875".into(),
                selection: "#25252E".into(),
                focus: "#B8A5F0".into(),
                action_accent: "#B8A5F0".into(),
                action_accent_fg: "#111114".into(),
                attention_fg: "#D8B56A".into(),
                attention_bg: "#2A2418".into(),
                danger_fg: "#F28B82".into(),
                danger_bg: "#2E1B1D".into(),
                success_fg: "#7AD1A0".into(),
                success_bg: "#172B21".into(),
                radius_sm_px: 6,
                radius_lg_px: 10,
            },
        },
        BuiltinThemePreset {
            id: "Platinum Paper",
            label: "Platinum Paper",
            mode: AppearanceMode::Light,
            palette: ResolvedPalette {
                is_dark: false,
                canvas: "#F6F3EE".into(),
                panel: "#FEFDFC".into(),
                elevated: "#FFFFFF".into(),
                text_primary: "#28252D".into(),
                text_secondary: "#655D6B".into(),
                separator: "#DDD7CE".into(),
                control_border: "#817886".into(),
                selection: "#EAE4F2".into(),
                focus: "#695383".into(),
                action_accent: "#695383".into(),
                action_accent_fg: "#FFFFFF".into(),
                attention_fg: "#806018".into(),
                attention_bg: "#F7EFE0".into(),
                danger_fg: "#A63434".into(),
                danger_bg: "#F9E8E8".into(),
                success_fg: "#1E6B47".into(),
                success_bg: "#E6F3EC".into(),
                radius_sm_px: 5,
                radius_lg_px: 8,
            },
        },
        BuiltinThemePreset {
            id: "Asciinema",
            label: "Asciinema",
            mode: AppearanceMode::Dark,
            palette: ResolvedPalette {
                is_dark: true,
                canvas: "#111214".into(),
                panel: "#16181C".into(),
                elevated: "#1F2228".into(),
                text_primary: "#F0F2F5".into(),
                text_secondary: "#9FA6B2".into(),
                separator: "#2B2F37".into(),
                control_border: "#6C7280".into(),
                selection: "#2A2F3A".into(),
                focus: "#D6DCE8".into(),
                action_accent: "#E8ECF2".into(),
                action_accent_fg: "#111214".into(),
                attention_fg: "#E0B45A".into(),
                attention_bg: "#2D2618".into(),
                danger_fg: "#F28B82".into(),
                danger_bg: "#311E1F".into(),
                success_fg: "#76CF9E".into(),
                success_bg: "#1A2C23".into(),
                radius_sm_px: 5,
                radius_lg_px: 8,
            },
        },
        BuiltinThemePreset {
            id: "Tokyo Dusk",
            label: "Tokyo Dusk",
            mode: AppearanceMode::Dark,
            palette: ResolvedPalette {
                is_dark: true,
                canvas: "#161925".into(),
                panel: "#1B1F2E".into(),
                elevated: "#24293B".into(),
                text_primary: "#E5E9F0".into(),
                text_secondary: "#9CA6C2".into(),
                separator: "#2F3549".into(),
                control_border: "#6F799A".into(),
                selection: "#2C334C".into(),
                focus: "#89B0FA".into(),
                action_accent: "#89B0FA".into(),
                action_accent_fg: "#141824".into(),
                attention_fg: "#E0AF68".into(),
                attention_bg: "#2D271C".into(),
                danger_fg: "#F7768E".into(),
                danger_bg: "#321E26".into(),
                success_fg: "#73DACA".into(),
                success_bg: "#1A2E2E".into(),
                radius_sm_px: 5,
                radius_lg_px: 8,
            },
        },
        BuiltinThemePreset {
            id: "GitHub Sharp",
            label: "GitHub Sharp",
            mode: AppearanceMode::Light,
            palette: ResolvedPalette {
                is_dark: false,
                canvas: "#FFFFFF".into(),
                panel: "#F6F8FA".into(),
                elevated: "#EEF2F6".into(),
                text_primary: "#1F2328".into(),
                text_secondary: "#59636E".into(),
                separator: "#DCE2E9".into(),
                control_border: "#78828E".into(),
                selection: "#E6EEF8".into(),
                focus: "#1F2328".into(),
                action_accent: "#1F2328".into(),
                action_accent_fg: "#FFFFFF".into(),
                attention_fg: "#8A5B00".into(),
                attention_bg: "#FFF5DB".into(),
                danger_fg: "#B52A2A".into(),
                danger_bg: "#FDECEC".into(),
                success_fg: "#1A6B37".into(),
                success_bg: "#E6F5EC".into(),
                radius_sm_px: 5,
                radius_lg_px: 8,
            },
        },
        BuiltinThemePreset {
            id: "Paper Warm",
            label: "Paper Warm",
            mode: AppearanceMode::Light,
            palette: ResolvedPalette {
                is_dark: false,
                canvas: "#F8F6F1".into(),
                panel: "#F1EDE4".into(),
                elevated: "#FAF8F4".into(),
                text_primary: "#1F2328".into(),
                text_secondary: "#5D5952".into(),
                separator: "#D8D3C8".into(),
                control_border: "#7F796E".into(),
                selection: "#E4E8F2".into(),
                focus: "#2558B8".into(),
                action_accent: "#2558B8".into(),
                action_accent_fg: "#FFFFFF".into(),
                attention_fg: "#82590F".into(),
                attention_bg: "#F6EDD9".into(),
                danger_fg: "#AA3232".into(),
                danger_bg: "#F8E7E7".into(),
                success_fg: "#1E6942".into(),
                success_bg: "#E5F2EB".into(),
                radius_sm_px: 5,
                radius_lg_px: 8,
            },
        },
    ]
}

/// Parse `#RRGGBB` (or `#RGB`) into `(r, g, b)` bytes.
pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let trimmed = hex.trim();
    // Read byte by byte: a multi-byte character is several bytes, none of them a digit,
    // so it fails instead of being sliced.
    match *trimmed.strip_prefix('#').unwrap_or(trimmed).as_bytes() {
        [r1, r2, g1, g2, b1, b2] => rgb_from_digit_pairs([(r1, r2), (g1, g2), (b1, b2)]),
        // `#RGB` doubles each digit: `#abc` is `#aabbcc`.
        [r, g, b] => rgb_from_digit_pairs([(r, r), (g, g), (b, b)]),
        _ => None,
    }
}

/// Each channel from two hexadecimal digits, high digit first.
fn rgb_from_digit_pairs(pairs: [(u8, u8); 3]) -> Option<(u8, u8, u8)> {
    let [r, g, b] = pairs.map(|(high, low)| Some((hex_digit(high)? << 4) | hex_digit(low)?));
    Some((r?, g?, b?))
}

/// `to_digit(16)` accepts only ASCII hexadecimal, so a sign is not a digit.
fn hex_digit(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|digit| digit as u8)
}

fn format_hex_rgb(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Shift an sRGB color slightly lighter (`delta > 0`) or darker (`delta < 0`) so
/// custom themes specifying only `canvas` still keep `canvas`, `panel`, and `elevated` distinct (`F02`).
fn shift_hex_luminance(hex: &str, delta: i16) -> Option<String> {
    let (r, g, b) = parse_hex_rgb(hex)?;
    let clamp = |c: u8| -> u8 { (i16::from(c) + delta).clamp(0, 255) as u8 };
    Some(format_hex_rgb(clamp(r), clamp(g), clamp(b)))
}

fn srgb_channel_linear(c: u8) -> f32 {
    let v = f32::from(c) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Compute WCAG 2.1 relative luminance for `#RRGGBB`.
pub fn relative_luminance_hex(hex: &str) -> Option<f32> {
    let (r, g, b) = parse_hex_rgb(hex)?;
    Some(
        0.2126 * srgb_channel_linear(r)
            + 0.7152 * srgb_channel_linear(g)
            + 0.0722 * srgb_channel_linear(b),
    )
}

/// Compute WCAG 2.1 contrast ratio (`1.0..=21.0`) between two opaque `#RRGGBB` colors (`P4-AT-13`).
pub fn contrast_ratio_hex(fg: &str, bg: &str) -> Option<f32> {
    let l1 = relative_luminance_hex(fg)?;
    let l2 = relative_luminance_hex(bg)?;
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    Some((hi + 0.05) / (lo + 0.05))
}

/// Choose `#18171B` or `#FFFFFF` depending on whichever yields higher WCAG contrast on `bg_hex`.
fn accessible_on_color(bg_hex: &str) -> String {
    let dark_fg = "#18171B";
    let light_fg = "#FFFFFF";
    let c_dark = contrast_ratio_hex(dark_fg, bg_hex).unwrap_or(0.0);
    let c_light = contrast_ratio_hex(light_fg, bg_hex).unwrap_or(0.0);
    if c_dark >= c_light {
        dark_fg.to_string()
    } else {
        light_fg.to_string()
    }
}

/// Resolve an [`AppearanceConfig`] into one complete, non-collapsing [`ResolvedPalette`].
///
/// Used identically by both the live GPUI Kit theme bridge and Settings theme preview thumbnails (`P4-AT-12`).
/// Builtin themes that are one design in a light and a dark variant.
const PAIRED_PRESETS: [(&str, &str); 2] = [
    ("Platinum Slate", "Platinum Paper"),
    ("Tokyo Dusk", "Paper Warm"),
];
const DEFAULT_DARK_PRESET: &str = "Asciinema";
const DEFAULT_LIGHT_PRESET: &str = "GitHub Sharp";

/// The builtin theme to show for `name` on one side (dark or light): the named theme when it
/// is already that side, otherwise its paired variant, otherwise that side's default.
pub fn builtin_preset_for_side(name: &str, is_dark: bool) -> &'static str {
    let presets = builtin_theme_presets();
    if let Some(named) = presets.iter().find(|p| p.id.eq_ignore_ascii_case(name))
        && named.palette.is_dark == is_dark
    {
        return named.id;
    }
    PAIRED_PRESETS
        .iter()
        .find_map(|&(dark, light)| {
            if is_dark && light.eq_ignore_ascii_case(name) {
                Some(dark)
            } else if !is_dark && dark.eq_ignore_ascii_case(name) {
                Some(light)
            } else {
                None
            }
        })
        .unwrap_or(if is_dark {
            DEFAULT_DARK_PRESET
        } else {
            DEFAULT_LIGHT_PRESET
        })
}

pub fn resolve_palette(config: &AppearanceConfig, system_is_dark: bool) -> ResolvedPalette {
    let is_dark = match config.mode {
        AppearanceMode::Dark => true,
        AppearanceMode::Light => false,
        AppearanceMode::System => system_is_dark,
    };

    // A resolved design recipe is the palette's whole source; theme overrides do not mix in.
    if let Some(design) = config.effective_design() {
        return palette_from_design(design, is_dark);
    }

    let shown = builtin_preset_for_side(&config.theme_name, is_dark);
    let mut base = builtin_theme_presets()
        .into_iter()
        .find(|p| p.id == shown)
        .expect("builtin_preset_for_side names a builtin preset")
        .palette;

    let mut ov = config.semantic_overrides.clone();
    ov.migrate_legacy_v1();

    let custom_canvas = ov.canvas.clone().filter(|s| parse_hex_rgb(s).is_some());
    if let Some(ref c) = custom_canvas {
        base.canvas = c.clone();
        // If custom canvas was supplied without explicit panel/elevated, step them cleanly
        // so canvas, panel, and elevated NEVER collapse to the exact same color (`F02`, `P4-AT-10`).
        if ov.panel.is_none()
            && let Some(stepped) = shift_hex_luminance(c, if is_dark { 8 } else { -7 })
        {
            base.panel = stepped;
        }
        if ov.elevated.is_none()
            && let Some(stepped) = shift_hex_luminance(c, if is_dark { 16 } else { -14 })
        {
            base.elevated = stepped;
        }
    }
    if let Some(p) = ov.panel.filter(|s| parse_hex_rgb(s).is_some()) {
        base.panel = p;
    }
    if let Some(e) = ov.elevated.filter(|s| parse_hex_rgb(s).is_some()) {
        base.elevated = e;
    }
    if let Some(fg) = ov.text_primary.filter(|s| parse_hex_rgb(s).is_some()) {
        base.text_primary = fg;
    }
    if let Some(fg2) = ov.text_secondary.filter(|s| parse_hex_rgb(s).is_some()) {
        base.text_secondary = fg2;
    }
    if let Some(sep) = ov.separator.filter(|s| parse_hex_rgb(s).is_some()) {
        base.separator = sep;
    }
    if let Some(cb) = ov.control_border.filter(|s| parse_hex_rgb(s).is_some()) {
        base.control_border = cb;
    }
    if let Some(sel) = ov.selection.filter(|s| parse_hex_rgb(s).is_some()) {
        base.selection = sel;
    }
    if let Some(acc) = ov.action_accent.filter(|s| parse_hex_rgb(s).is_some()) {
        base.action_accent = acc.clone();
        if ov.focus.is_none() {
            base.focus = acc.clone();
        }
        if ov.action_accent_fg.is_none() {
            base.action_accent_fg = accessible_on_color(&acc);
        }
    }
    if let Some(focus) = ov.focus.filter(|s| parse_hex_rgb(s).is_some()) {
        base.focus = focus;
    }
    if let Some(afg) = ov.action_accent_fg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.action_accent_fg = afg;
    }
    if let Some(v) = ov.attention_fg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.attention_fg = v;
    }
    if let Some(v) = ov.attention_bg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.attention_bg = v;
    }
    if let Some(v) = ov.danger_fg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.danger_fg = v;
    }
    if let Some(v) = ov.danger_bg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.danger_bg = v;
    }
    if let Some(v) = ov.success_fg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.success_fg = v;
    }
    if let Some(v) = ov.success_bg.filter(|s| parse_hex_rgb(s).is_some()) {
        base.success_bg = v;
    }
    if let Some(r_sm) = ov.radius_sm_px {
        base.radius_sm_px = r_sm.clamp(2, 16);
    }
    if let Some(r_lg) = ov.radius_lg_px {
        base.radius_lg_px = r_lg.clamp(4, 24);
    }

    // Guarantee canvas, panel, and elevated stay distinct even if a custom theme collided two roles.
    if base.panel.eq_ignore_ascii_case(&base.canvas)
        && let Some(stepped) = shift_hex_luminance(&base.canvas, if is_dark { 8 } else { -7 })
    {
        base.panel = stepped;
    }
    if (base.elevated.eq_ignore_ascii_case(&base.canvas)
        || base.elevated.eq_ignore_ascii_case(&base.panel))
        && let Some(stepped) = shift_hex_luminance(&base.panel, if is_dark { 8 } else { -7 })
    {
        base.elevated = stepped;
    }

    base
}

/// The workbench palette of a resolved design on one side. Corner radii come from the
/// toolbar control shape (small) and the composer surface shape (large).
#[must_use]
pub fn palette_from_design(design: &EffectiveDesign, is_dark: bool) -> ResolvedPalette {
    use dl::Role;
    use dl::palette::{ColorRole as C, Scheme};
    let scheme = design
        .resolved
        .palette
        .scheme(if is_dark { Scheme::Dark } else { Scheme::Light });
    let hex = |role: C| scheme.hex(role).to_ascii_uppercase();
    let radius = |role: Role, min: u16, max: u16, fallback: u16| {
        design
            .resolved
            .roles
            .get(&role)
            .and_then(|r| corner_radius(&r.shape))
            .filter(|r| r.is_finite())
            .map_or(fallback, |r| {
                // In range by the clamp, so the cast cannot truncate.
                r.round().clamp(f64::from(min), f64::from(max)) as u16
            })
    };
    ResolvedPalette {
        is_dark,
        canvas: hex(C::Canvas),
        panel: hex(C::Panel),
        elevated: hex(C::Elevated),
        text_primary: hex(C::TextPrimary),
        text_secondary: hex(C::TextSecondary),
        separator: hex(C::Separator),
        control_border: hex(C::ControlBorder),
        selection: hex(C::Selection),
        focus: hex(C::Focus),
        action_accent: hex(C::ActionAccent),
        action_accent_fg: hex(C::ActionAccentFg),
        attention_fg: hex(C::AttentionFg),
        attention_bg: hex(C::AttentionBg),
        danger_fg: hex(C::DangerFg),
        danger_bg: hex(C::DangerBg),
        success_fg: hex(C::SuccessFg),
        success_bg: hex(C::SuccessBg),
        radius_sm_px: radius(Role::Toolbar, 2, 16, 6),
        radius_lg_px: radius(Role::Composer, 4, 24, 10),
    }
}

fn default_terminal_font_family() -> String {
    "Menlo".to_string()
}

fn default_terminal_font_size_px() -> f32 {
    12.5
}

/// Durable appearance configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AppearanceConfig {
    pub schema_version: u32,
    pub mode: AppearanceMode,
    pub theme_name: String,
    pub font_family: String,
    pub font_size_px: f32,
    pub mono_font_family: String,
    pub mono_font_size_px: f32,
    #[serde(default = "default_terminal_font_family")]
    pub terminal_font_family: String,
    #[serde(default = "default_terminal_font_size_px")]
    pub terminal_font_size_px: f32,
    pub density: DensityTier,
    pub reduced_motion: bool,
    #[serde(default)]
    pub semantic_overrides: SemanticTokenOverrides,
    /// Unsupported web/T3 CSS fields preserved verbatim for round-trip export (`PTD-013`).
    #[serde(default)]
    pub preserved_web_payload: Map<String, Value>,
    /// Design recipe selection: active revision, last-good and receipts (`DL-001`, `DL-010`).
    /// Only [`AppearanceStore`]'s design operations change it.
    #[serde(default, skip_serializing_if = "DesignSelection::is_empty")]
    pub design: DesignSelection,
    /// The resolved design the store attached for painting. Never persisted.
    #[serde(skip)]
    effective_design: Option<Arc<EffectiveDesign>>,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            schema_version: APPEARANCE_SCHEMA_VERSION,
            mode: AppearanceMode::Dark,
            theme_name: "Asciinema".to_string(),
            font_family: ".SystemUIFont".to_string(),
            font_size_px: 14.0,
            mono_font_family: "Menlo".to_string(),
            mono_font_size_px: 13.0,
            terminal_font_family: default_terminal_font_family(),
            terminal_font_size_px: default_terminal_font_size_px(),
            density: DensityTier::Standard,
            reduced_motion: false,
            semantic_overrides: SemanticTokenOverrides::default(),
            preserved_web_payload: Map::new(),
            design: DesignSelection::default(),
            effective_design: None,
        }
    }
}

impl AppearanceConfig {
    /// The resolved design this config paints with, if the store attached one.
    #[must_use]
    pub fn effective_design(&self) -> Option<&EffectiveDesign> {
        self.effective_design.as_deref()
    }

    /// Migrate any legacy appearance record safely to the current schema (`P4-AT-11`,
    /// `DL-AT-01`). `v3` only adds the design selection, which defaults to empty.
    pub fn migrate_to_current(&mut self) {
        self.semantic_overrides.migrate_legacy_v1();
        if self.schema_version < APPEARANCE_SCHEMA_VERSION {
            self.schema_version = APPEARANCE_SCHEMA_VERSION;
        }
    }

    /// Resolve concrete layout density geometry tokens for this config (`P4-AT-09`).
    #[must_use]
    pub const fn resolved_density(&self) -> ResolvedDensity {
        self.density.resolved_density()
    }

    /// Resolve the full non-collapsing semantic palette for this config (`P4-AT-10`, `P4-AT-12`).
    #[must_use]
    pub fn resolved_palette(&self, system_is_dark: bool) -> ResolvedPalette {
        resolve_palette(self, system_is_dark)
    }
}

/// Errors produced when importing, validating, or saving appearance configs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppearanceError {
    #[error("invalid theme JSON: {0}")]
    InvalidJson(String),
    #[error("theme payload must be a JSON object with a non-empty `name`")]
    InvalidSchema,
    #[error("invalid font size `{0}` (must be between 10 and 32)")]
    InvalidFontSize(String),
    #[error("invalid colour `{value}` for `{field}` (expected #RRGGBB or #RGB)")]
    InvalidColor { field: &'static str, value: String },
    #[error("appearance persistence I/O failed: {0}")]
    Io(String),
}

/// Outcome of importing a theme file, reporting both rendered semantic tokens
/// and preserved unsupported web/CSS fields (`PTD-013`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeImportOutcome {
    pub applied_theme_name: String,
    pub rendered_semantic_keys: Vec<String>,
    pub preserved_unsupported_keys: Vec<String>,
}

/// Preview / cancel / commit controller around a durable [`AppearanceConfig`], and the one
/// owner of design recipe revisions and activation (`DL-001`, `DL-010`).
#[derive(Debug, Clone)]
pub struct AppearanceStore {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    committed: AppearanceConfig,
    preview: Option<AppearanceConfig>,
    library: LibraryFile,
    design_options: dl::ResolveOptions,
    candidate: Option<DesignCandidate>,
    /// The preview is the candidate's workbench preview, not a theme preview.
    design_preview: bool,
    recovery: Option<DesignRecovery>,
}

impl Default for AppearanceStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl AppearanceStore {
    /// Create an in-memory appearance store with defaults.
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            quarantined: None,
            committed: AppearanceConfig::default(),
            preview: None,
            library: LibraryFile::default(),
            design_options: dl::ResolveOptions::default(),
            candidate: None,
            design_preview: false,
            recovery: None,
        }
    }

    /// Open or initialize a disk-backed appearance store, automatically migrating v1 configs to v2 (`P4-AT-11`).
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (mut committed, quarantined) = load_or_quarantine::<AppearanceConfig>(&path);
        committed.semantic_overrides.drop_invalid_colors();
        committed.migrate_to_current();
        let library = LibraryFile::open(&path.with_file_name(DESIGN_LIBRARY_FILE));
        let mut store = Self {
            storage_path: Some(path),
            quarantined,
            committed,
            preview: None,
            library,
            design_options: dl::ResolveOptions::default(),
            candidate: None,
            design_preview: false,
            recovery: None,
        };
        store.reattach();
        store
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Return the currently effective appearance (active preview if present, else committed).
    pub fn active(&self) -> &AppearanceConfig {
        self.preview.as_ref().unwrap_or(&self.committed)
    }

    /// Return the active resolved density layout geometry (`P4-AT-09`).
    pub fn resolved_density(&self) -> ResolvedDensity {
        self.active().resolved_density()
    }

    /// Return the active resolved semantic palette (`P4-AT-10`, `P4-AT-12`).
    pub fn resolved_palette(&self, system_is_dark: bool) -> ResolvedPalette {
        self.active().resolved_palette(system_is_dark)
    }

    /// Return the last durably committed appearance.
    pub fn committed(&self) -> &AppearanceConfig {
        &self.committed
    }

    /// Return whether an uncommitted preview is currently active.
    pub fn is_previewing(&self) -> bool {
        self.preview.is_some()
    }

    /// Begin or update an uncommitted preview without touching disk.
    pub fn begin_preview(
        &mut self,
        mut candidate: AppearanceConfig,
    ) -> Result<(), AppearanceError> {
        candidate.migrate_to_current();
        validate_config(&candidate)?;
        // A theme preview names its own design selection: clearing `design.active` previews
        // the theme path even while a design is active.
        let _ = self.attach(&mut candidate);
        self.end_design_workbench_preview();
        self.preview = Some(candidate);
        Ok(())
    }

    /// Discard any active preview, reverting to the committed appearance.
    pub fn cancel_preview(&mut self) {
        self.end_design_workbench_preview();
        self.preview = None;
    }

    /// Commit the current preview (or an explicit config) durably to disk. The design
    /// selection is not taken from `next`: only the design operations below change it.
    pub fn commit(&mut self, mut next: AppearanceConfig) -> Result<(), AppearanceError> {
        next.migrate_to_current();
        validate_config(&next)?;
        next.design = self.committed.design.clone();
        self.write_config(&next)?;
        self.recovery = self.attach(&mut next);
        self.committed = next;
        self.end_design_workbench_preview();
        self.preview = None;
        Ok(())
    }

    /// Commit the currently active preview, if one exists.
    pub fn commit_preview(&mut self) -> Result<(), AppearanceError> {
        if let Some(candidate) = self.preview.take() {
            self.commit(candidate)?;
        }
        Ok(())
    }

    /// Select mode and theme name immediately and persist durably.
    pub fn select_theme(
        &mut self,
        mode: AppearanceMode,
        theme_name: impl Into<String>,
    ) -> Result<(), AppearanceError> {
        let mut next = self.committed.clone();
        next.mode = mode;
        next.theme_name = theme_name.into();
        self.commit(next)
    }

    /// Reset appearance to built-in defaults and persist.
    pub fn reset_to_defaults(&mut self) -> Result<(), AppearanceError> {
        self.commit(AppearanceConfig::default())
    }

    /// Import a theme JSON payload (supporting v2 semantic tokens, legacy v1 tokens,
    /// and T3/web JSON with CSS fields preserved losslessly).
    pub fn import_theme_json(
        &mut self,
        raw_json: &str,
    ) -> Result<ThemeImportOutcome, AppearanceError> {
        let parsed: Value = serde_json::from_str(raw_json)
            .map_err(|err| AppearanceError::InvalidJson(err.to_string()))?;
        let obj = parsed.as_object().ok_or(AppearanceError::InvalidSchema)?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or(AppearanceError::InvalidSchema)?
            .to_string();

        let mut next = self.committed.clone();
        next.theme_name = name.clone();
        if let Some(mode) = obj
            .get("appearance")
            .or_else(|| obj.get("mode"))
            .and_then(Value::as_str)
            .and_then(AppearanceMode::parse)
        {
            next.mode = mode;
        }

        let mut rendered_semantic_keys = Vec::new();
        let mut preserved_unsupported_keys = Vec::new();
        let mut preserved_map = Map::new();

        if let Some(colors) = obj.get("colors").and_then(Value::as_object) {
            let mut overrides = SemanticTokenOverrides::default();
            for (k, v) in colors {
                let slot = overrides
                    .colors_mut()
                    .into_iter()
                    .find(|(key, _)| *key == k.as_str());
                match (slot, v.as_str()) {
                    (Some((field, slot)), Some(val)) => {
                        if parse_hex_rgb(val).is_none() {
                            return Err(AppearanceError::InvalidColor {
                                field,
                                value: val.to_string(),
                            });
                        }
                        *slot = Some(val.to_string());
                        rendered_semantic_keys.push(k.clone());
                    }
                    _ => {
                        preserved_unsupported_keys.push(format!("colors.{k}"));
                        preserved_map.insert(format!("colors.{k}"), v.clone());
                    }
                }
            }
            overrides.migrate_legacy_v1();
            next.semantic_overrides = overrides;
        }

        for (k, v) in obj {
            if matches!(k.as_str(), "name" | "appearance" | "mode" | "colors") {
                continue;
            }
            preserved_unsupported_keys.push(k.clone());
            preserved_map.insert(k.clone(), v.clone());
        }

        next.preserved_web_payload = preserved_map;
        self.commit(next)?;

        Ok(ThemeImportOutcome {
            applied_theme_name: name,
            rendered_semantic_keys,
            preserved_unsupported_keys,
        })
    }

    /// Export the current appearance including both supported semantic tokens and
    /// any preserved unsupported web/CSS payload without data loss.
    pub fn export_theme_json(&self) -> Result<String, AppearanceError> {
        let cfg = self.active();
        let mut root = Map::new();
        root.insert("name".into(), Value::String(cfg.theme_name.clone()));
        root.insert(
            "appearance".into(),
            Value::String(cfg.mode.as_str().to_string()),
        );

        let ov = &cfg.semantic_overrides;
        let mut colors = Map::new();
        for (k, opt) in [
            ("canvas", &ov.canvas),
            ("panel", &ov.panel),
            ("elevated", &ov.elevated),
            ("text_primary", &ov.text_primary),
            ("text_secondary", &ov.text_secondary),
            ("separator", &ov.separator),
            ("control_border", &ov.control_border),
            ("selection", &ov.selection),
            ("focus", &ov.focus),
            ("action_accent", &ov.action_accent),
            ("action_accent_fg", &ov.action_accent_fg),
            ("attention_fg", &ov.attention_fg),
            ("attention_bg", &ov.attention_bg),
            ("danger_fg", &ov.danger_fg),
            ("danger_bg", &ov.danger_bg),
            ("success_fg", &ov.success_fg),
            ("success_bg", &ov.success_bg),
        ] {
            if let Some(val) = opt {
                colors.insert(k.into(), Value::String(val.clone()));
            }
        }

        for (k, v) in &cfg.preserved_web_payload {
            if let Some(color_key) = k.strip_prefix("colors.") {
                colors.insert(color_key.to_string(), v.clone());
            } else {
                root.insert(k.clone(), v.clone());
            }
        }
        if !colors.is_empty() {
            root.insert("colors".into(), Value::Object(colors));
        }

        serde_json::to_string_pretty(&Value::Object(root))
            .map_err(|err| AppearanceError::InvalidJson(err.to_string()))
    }

    fn write_config(&self, config: &AppearanceConfig) -> Result<(), AppearanceError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(config)
            .map_err(|err| AppearanceError::Io(err.to_string()))?;
        atomic_write(path, &bytes).map_err(|err| AppearanceError::Io(err.to_string()))
    }

    // ---- Design recipes (SPEC-THEOREM-DESIGN-LAB-1.0) ----

    /// Published revisions and saved patterns.
    pub fn design_library(&self) -> &DesignLibrary {
        &self.library.library
    }

    /// The damaged design library file this store could not read at open, if any.
    pub fn design_library_quarantined(&self) -> Option<&QuarantinedFile> {
        self.library.quarantined.as_ref()
    }

    /// The committed design selection.
    pub fn design_selection(&self) -> &DesignSelection {
        &self.committed.design
    }

    /// Activation and restore receipts, oldest first.
    pub fn design_receipts(&self) -> &[ActivationReceipt] {
        &self.committed.design.receipts
    }

    /// The design the workbench paints now (a workbench candidate, the active revision, or
    /// the last-good revision), or `None` on the built-in theme path.
    pub fn effective_design(&self) -> Option<&EffectiveDesign> {
        self.active().effective_design()
    }

    /// The design the committed appearance paints, ignoring any preview.
    pub fn committed_design(&self) -> Option<&EffectiveDesign> {
        self.committed.effective_design()
    }

    /// The staged candidate, if any.
    pub fn design_candidate(&self) -> Option<&DesignCandidate> {
        self.candidate.as_ref()
    }

    /// Set when the active revision failed to resolve at load or commit.
    pub fn design_recovery(&self) -> Option<&DesignRecovery> {
        self.recovery.as_ref()
    }

    /// The host environment designs resolve against.
    pub fn design_options(&self) -> &dl::ResolveOptions {
        &self.design_options
    }

    /// Update host capabilities (for example `backdrop`) and the reduced-transparency
    /// setting, and re-resolve what is shown.
    pub fn set_design_environment(
        &mut self,
        capabilities: BTreeSet<String>,
        reduced_transparency: bool,
    ) {
        if self.design_options.capabilities == capabilities
            && self.design_options.reduced_transparency == reduced_transparency
        {
            return;
        }
        self.design_options.capabilities = capabilities;
        self.design_options.reduced_transparency = reduced_transparency;
        if let Some(candidate) = self.candidate.take() {
            let scope = candidate.scope;
            match resolve_recipe(&candidate.design.recipe, &self.design_options) {
                Ok(resolved) => {
                    let mut next = candidate;
                    next.design.resolved = resolved;
                    self.candidate = Some(next);
                }
                Err(_) if scope == PreviewScope::Workbench => {
                    self.design_preview = false;
                    self.preview = None;
                }
                Err(_) => {}
            }
        }
        self.reattach();
    }

    /// Validate and resolve `recipe`, then stage it as the candidate in `scope`. A recipe
    /// that does not compile is refused and the previous candidate and preview stay as they
    /// were. Nothing is saved and nothing becomes active.
    pub fn stage_design(
        &mut self,
        name: &str,
        recipe: dl::Recipe,
        scope: PreviewScope,
    ) -> Result<&DesignCandidate, DesignRefusal> {
        let resolved = resolve_recipe(&recipe, &self.design_options)?;
        let design = EffectiveDesign {
            revision: None,
            name: name.to_string(),
            source: DesignSource::Candidate,
            recipe,
            resolved,
        };
        match scope {
            PreviewScope::Workbench => {
                let mut preview = self.committed.clone();
                preview.effective_design = Some(Arc::new(design.clone()));
                self.preview = Some(preview);
                self.design_preview = true;
            }
            PreviewScope::Specimen => {
                if self.design_preview {
                    self.preview = None;
                    self.design_preview = false;
                }
            }
        }
        Ok(self.candidate.insert(DesignCandidate {
            scope,
            base: self.committed.design.active.clone(),
            design,
        }))
    }

    /// Drop the candidate and its workbench preview. The committed appearance is unchanged.
    pub fn cancel_design_preview(&mut self) {
        self.candidate = None;
        if self.design_preview {
            self.preview = None;
            self.design_preview = false;
        }
    }

    /// Publish `recipe` as an immutable named revision. It must compile. It does not become
    /// active (`PL-008`).
    pub fn publish_design(
        &mut self,
        name: &str,
        recipe: dl::Recipe,
        parent: Option<String>,
    ) -> Result<dl::bundle::Revision, DesignRefusal> {
        if name.trim().is_empty() {
            return Err(DesignRefusal::Invalid("a revision needs a name".into()));
        }
        if let Some(parent) = &parent
            && self.library.library.revision(parent).is_none()
        {
            return Err(DesignRefusal::UnknownRevision(parent.clone()));
        }
        let revision = dl::bundle::Revision::new(name, recipe, parent, &dl::Limits::default())
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
        resolve_revision(&revision, &self.design_options)?;
        if self.library.library.revisions.contains_key(&revision.id) {
            return Ok(revision);
        }
        let mut next = self.library.library.clone();
        next.revisions.insert(revision.id.clone(), revision.clone());
        next.history.push(revision.id.clone());
        self.library.replace(next)?;
        Ok(revision)
    }

    /// Save a pattern in the library, keyed by its content id.
    pub fn save_pattern(&mut self, pattern: dl::pattern::Pattern) -> Result<String, DesignRefusal> {
        pattern
            .validate(&dl::Limits::default())
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
        let id = pattern
            .content_id()
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
        if !self.library.library.patterns.contains_key(&id) {
            let mut next = self.library.library.clone();
            next.patterns.insert(id.clone(), pattern);
            self.library.replace(next)?;
        }
        Ok(id)
    }

    /// Make a published revision active. `expected_base` must name the revision active now
    /// (`None` for the built-in theme path); a different one is refused as stale. The revision
    /// is checked and resolved first, and the selection and its receipt are written in one
    /// atomic write; on any refusal nothing changes and no receipt exists.
    pub fn activate_design(
        &mut self,
        revision: &str,
        expected_base: Option<&str>,
        authority: ActivationAuthority,
    ) -> Result<ActivationReceipt, DesignRefusal> {
        self.change_selection(
            Some(revision),
            expected_base,
            authority,
            ActivationAction::Activate,
        )
    }

    /// Return to a published revision, or to the built-in theme path with `None`. Works
    /// whatever the active design is, including one that no longer resolves.
    pub fn restore_design(
        &mut self,
        target: Option<&str>,
        expected_base: Option<&str>,
        authority: ActivationAuthority,
    ) -> Result<ActivationReceipt, DesignRefusal> {
        self.change_selection(target, expected_base, authority, ActivationAction::Restore)
    }

    /// Pin the revision recovery falls back to (`None` pins the built-in theme path), or
    /// `unpin` to let activation move it.
    pub fn pin_last_good(
        &mut self,
        revision: Option<&str>,
        pinned: bool,
    ) -> Result<(), DesignRefusal> {
        if let Some(id) = revision {
            let rev = self
                .library
                .library
                .revision(id)
                .ok_or_else(|| DesignRefusal::UnknownRevision(id.to_string()))?;
            resolve_revision(rev, &self.design_options)?;
        }
        let mut next = self.committed.clone();
        next.design.last_good = revision.map(str::to_string);
        next.design.last_good_pinned = pinned;
        self.write_config(&next)
            .map_err(|e| DesignRefusal::Io(e.to_string()))?;
        self.committed = next;
        self.reattach();
        Ok(())
    }

    /// Export a revision as a portable bundle with the saved patterns it applied (`DL-012`).
    pub fn export_design(&self, revision: &str) -> Result<Vec<u8>, DesignRefusal> {
        let rev = self
            .library
            .library
            .revision(revision)
            .ok_or_else(|| DesignRefusal::UnknownRevision(revision.to_string()))?;
        let patterns = self.library.library.patterns_for(&rev.recipe);
        dl::bundle::export_bundle(&rev.recipe, &patterns, &dl::Limits::default())
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))
    }

    /// Import a bundle: check size, schema, hash, limits and capabilities, keep unsupported
    /// data opaque, and publish it as a new revision named `name` (or the recipe's name).
    /// The import does not become active.
    pub fn import_design(
        &mut self,
        bytes: &[u8],
        name: Option<&str>,
    ) -> Result<(dl::bundle::Revision, dl::bundle::ImportReport), DesignRefusal> {
        let report = dl::bundle::import_bundle(
            bytes,
            &dl::Limits::default(),
            &self.design_options.capabilities,
        )
        .map_err(|e| DesignRefusal::Import(e.to_string()))?;
        let name = name
            .map(str::to_string)
            .unwrap_or_else(|| report.recipe.name.clone());
        let revision =
            dl::bundle::Revision::new(&name, report.recipe.clone(), None, &dl::Limits::default())
                .map_err(|e| DesignRefusal::Import(e.to_string()))?;
        resolve_revision(&revision, &self.design_options)
            .map_err(|e| DesignRefusal::Import(e.to_string()))?;
        let mut next = self.library.library.clone();
        for pattern in &report.patterns {
            let id = pattern
                .content_id()
                .map_err(|e| DesignRefusal::Import(e.to_string()))?;
            next.patterns.entry(id).or_insert_with(|| pattern.clone());
        }
        if !next.revisions.contains_key(&revision.id) {
            next.revisions.insert(revision.id.clone(), revision.clone());
            next.history.push(revision.id.clone());
        }
        self.library.replace(next)?;
        Ok((revision, report))
    }

    // ---- Shared designs (closeout step 3): the service authorizes, this store applies ----

    /// Compare the design a shared scope selected with what the workbench paints when no
    /// preview is open. The desired design is resolved on this host to name the roles it
    /// would draw differently.
    pub fn desired_vs_effective(
        &self,
        desired: &AuthorizedDesign,
    ) -> Result<DesiredVsEffective, DesignRefusal> {
        desired.check()?;
        let resolved = resolve_recipe(&desired.recipe, &self.design_options)?;
        let effective_program = self
            .committed_design()
            .map(|design| design.resolved.program_id.clone());
        Ok(DesiredVsEffective {
            applied: effective_program.as_deref() == Some(desired.program_id.as_str()),
            desired_program: desired.program_id.clone(),
            effective_program,
            projected: projected_roles(&resolved),
        })
    }

    /// Preview a shared scope's authorized design on the workbench. The program is checked
    /// against the selection first. Nothing is saved and nothing becomes active.
    pub fn stage_authorized(
        &mut self,
        desired: &AuthorizedDesign,
    ) -> Result<&DesignCandidate, DesignRefusal> {
        desired.check()?;
        self.stage_design(
            &desired.recipe.name,
            desired.recipe.clone(),
            PreviewScope::Workbench,
        )
    }

    /// Commit a shared scope's authorized design as the active design, then read the
    /// stored appearance back. The program is checked against the selection, the base is
    /// checked before anything is written, the revision is kept in the local library under
    /// the program's own id, and the selection and its receipt (authority: the service's
    /// receipt and approver) land in one atomic write. A refusal changes nothing. Once the
    /// write succeeds the receipt is returned; whether storage read back as written is in
    /// `read_back_as_written`, never a refusal.
    pub fn apply_authorized(
        &mut self,
        desired: &AuthorizedDesign,
        expected_base: Option<&str>,
    ) -> Result<ApplyReceipt, DesignRefusal> {
        desired.check()?;
        let current = self.committed.design.active.clone();
        if expected_base != current.as_deref() {
            return Err(DesignRefusal::StaleBase {
                expected: expected_base.map(str::to_string),
                current,
            });
        }
        let revision = self.publish_design(&desired.recipe.name, desired.recipe.clone(), None)?;
        let local = self.activate_design(&revision.id, expected_base, desired.authority())?;
        let readback = self.read_back();
        let read_back_as_written = readback.active.as_deref() == Some(revision.id.as_str())
            && readback.program_id.as_deref() == Some(desired.program_id.as_str())
            && readback.last_receipt.as_ref() == Some(&local);
        let projected = self
            .committed_design()
            .map(|design| projected_roles(&design.resolved))
            .unwrap_or_default();
        Ok(ApplyReceipt {
            local,
            revision: revision.id,
            scope: desired.scope.clone(),
            service_revision: desired.revision_id.clone(),
            service_receipt: desired.receipt_id.clone(),
            program_id: desired.program_id.clone(),
            readback,
            read_back_as_written,
            projected,
        })
    }

    /// The active revision, its program and the newest receipt, read from the stored files
    /// (memory for an in-memory store). A file that cannot be read is named in `error`.
    fn read_back(&self) -> Readback {
        let Some(path) = &self.storage_path else {
            let active = self.committed.design.active.clone();
            return Readback {
                persisted: false,
                program_id: active
                    .as_deref()
                    .and_then(|id| self.library.library.revision(id))
                    .map(|rev| rev.program_id.clone()),
                active,
                last_receipt: self.committed.design.receipts.last().cloned(),
                error: None,
            };
        };
        let stored = || -> Result<(AppearanceConfig, DesignLibrary), String> {
            let read = |path: &Path| {
                std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))
            };
            let config = serde_json::from_slice(&read(path)?)
                .map_err(|e| format!("reading the appearance: {e}"))?;
            let library = serde_json::from_slice(&read(&path.with_file_name(DESIGN_LIBRARY_FILE))?)
                .map_err(|e| format!("reading the design library: {e}"))?;
            Ok((config, library))
        };
        match stored() {
            Ok((config, library)) => {
                let active = config.design.active.clone();
                Readback {
                    persisted: true,
                    program_id: active
                        .as_deref()
                        .and_then(|id| library.revision(id))
                        .map(|rev| rev.program_id.clone()),
                    active,
                    last_receipt: config.design.receipts.last().cloned(),
                    error: None,
                }
            }
            Err(error) => Readback {
                persisted: true,
                active: None,
                program_id: None,
                last_receipt: None,
                error: Some(error),
            },
        }
    }

    fn change_selection(
        &mut self,
        target: Option<&str>,
        expected_base: Option<&str>,
        authority: ActivationAuthority,
        action: ActivationAction,
    ) -> Result<ActivationReceipt, DesignRefusal> {
        authority.check()?;
        let current = self.committed.design.active.clone();
        if expected_base != current.as_deref() {
            return Err(DesignRefusal::StaleBase {
                expected: expected_base.map(str::to_string),
                current,
            });
        }
        let (name, program_id) = match target {
            Some(id) => {
                let rev = self
                    .library
                    .library
                    .revision(id)
                    .ok_or_else(|| DesignRefusal::UnknownRevision(id.to_string()))?;
                resolve_revision(rev, &self.design_options)?;
                (Some(rev.name.clone()), Some(rev.program_id.clone()))
            }
            None => (None, None),
        };

        let mut next = self.committed.clone();
        let selection = &mut next.design;
        // The outgoing design becomes the fallback unless the person pinned one, or it is the
        // revision that already failed to load.
        let outgoing_failed = self
            .recovery
            .as_ref()
            .is_some_and(|r| Some(&r.failed) == current.as_ref());
        if !selection.last_good_pinned && !outgoing_failed && current.as_deref() != target {
            selection.last_good = current.clone();
        }
        selection.active = target.map(str::to_string);
        let receipt = ActivationReceipt {
            sequence: selection.receipts.last().map_or(1, |r| r.sequence + 1),
            action,
            revision: target.map(str::to_string),
            name,
            program_id,
            base: current,
            authority,
        };
        selection.receipts.push(receipt.clone());
        let overflow = selection.receipts.len().saturating_sub(MAX_RECEIPTS);
        selection.receipts.drain(..overflow);

        self.write_config(&next)
            .map_err(|e| DesignRefusal::Io(e.to_string()))?;
        self.recovery = self.attach(&mut next);
        self.committed = next;
        self.candidate = None;
        if self.design_preview {
            self.preview = None;
            self.design_preview = false;
        }
        Ok(receipt)
    }

    /// A workbench candidate preview ends; the candidate stays staged for the specimens.
    fn end_design_workbench_preview(&mut self) {
        if self.design_preview {
            self.design_preview = false;
            if let Some(candidate) = &mut self.candidate {
                candidate.scope = PreviewScope::Specimen;
            }
        }
    }

    /// Re-resolve the committed design and any theme preview.
    fn reattach(&mut self) {
        let mut committed = std::mem::take(&mut self.committed);
        self.recovery = self.attach(&mut committed);
        self.committed = committed;
        if self.design_preview {
            if let Some(candidate) = &self.candidate {
                let mut preview = self.committed.clone();
                preview.effective_design = Some(Arc::new(candidate.design.clone()));
                self.preview = Some(preview);
            }
        } else if let Some(mut preview) = self.preview.take() {
            let _ = self.attach(&mut preview);
            self.preview = Some(preview);
        }
    }

    /// Attach the resolved design named by `config.design`, falling back to its last-good
    /// revision and then to the built-in theme path. Returns the recovery when it fell back.
    fn attach(&self, config: &mut AppearanceConfig) -> Option<DesignRecovery> {
        config.effective_design = None;
        let failed = config.design.active.clone()?;
        let reason = match self.library_design(&failed, DesignSource::Active) {
            Ok(design) => {
                config.effective_design = Some(Arc::new(design));
                return None;
            }
            Err(refusal) => refusal.to_string(),
        };
        let fallback = config
            .design
            .last_good
            .clone()
            .filter(|id| *id != failed)
            .and_then(|id| {
                self.library_design(&id, DesignSource::LastGood)
                    .ok()
                    .map(|design| (id, design))
            });
        let showing = fallback.as_ref().map(|(id, _)| id.clone());
        config.effective_design = fallback.map(|(_, design)| Arc::new(design));
        Some(DesignRecovery {
            failed,
            reason,
            showing,
        })
    }

    fn library_design(
        &self,
        id: &str,
        source: DesignSource,
    ) -> Result<EffectiveDesign, DesignRefusal> {
        let rev = self
            .library
            .library
            .revision(id)
            .ok_or_else(|| DesignRefusal::UnknownRevision(id.to_string()))?;
        let resolved = resolve_revision(rev, &self.design_options)?;
        Ok(EffectiveDesign {
            revision: Some(id.to_string()),
            name: rev.name.clone(),
            source,
            recipe: rev.recipe.clone(),
            resolved,
        })
    }
}

fn validate_config(cfg: &AppearanceConfig) -> Result<(), AppearanceError> {
    if let Some((field, value)) = cfg.semantic_overrides.first_invalid_color() {
        return Err(AppearanceError::InvalidColor { field, value });
    }
    if !(10.0..=32.0).contains(&cfg.font_size_px) {
        return Err(AppearanceError::InvalidFontSize(
            cfg.font_size_px.to_string(),
        ));
    }
    if !(10.0..=32.0).contains(&cfg.mono_font_size_px) {
        return Err(AppearanceError::InvalidFontSize(
            cfg.mono_font_size_px.to_string(),
        ));
    }
    if !(10.0..=32.0).contains(&cfg.terminal_font_size_px) {
        return Err(AppearanceError::InvalidFontSize(
            cfg.terminal_font_size_px.to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn import_preserves_unsupported_css_without_claiming_it_rendered() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("appearance.json");
        let mut store = AppearanceStore::open(&path);

        let raw = r##"{
            "name": "acceptance-dark",
            "appearance": "dark",
            "colors": {
                "background": "#101214",
                "foreground": "#f0f2f4",
                "custom-gradient-stop": "linear-gradient(90deg, red, blue)"
            },
            "css": ".t3-sidebar { backdrop-filter: blur(18px); }"
        }"##;

        let outcome = store.import_theme_json(raw).expect("import valid theme");
        assert_eq!(outcome.applied_theme_name, "acceptance-dark");
        assert!(
            outcome
                .rendered_semantic_keys
                .contains(&"background".to_string())
        );
        assert!(
            outcome
                .preserved_unsupported_keys
                .contains(&"css".to_string())
        );
        assert!(
            outcome
                .preserved_unsupported_keys
                .contains(&"colors.custom-gradient-stop".to_string())
        );

        let reopened = AppearanceStore::open(&path);
        assert_eq!(reopened.active().theme_name, "acceptance-dark");
        let exported: Value =
            serde_json::from_str(&reopened.export_theme_json().expect("export")).expect("json");
        assert_eq!(
            exported["css"].as_str(),
            Some(".t3-sidebar { backdrop-filter: blur(18px); }")
        );
        assert_eq!(
            exported["colors"]["custom-gradient-stop"].as_str(),
            Some("linear-gradient(90deg, red, blue)")
        );
    }

    #[test]
    fn invalid_import_and_preview_cancel_retain_prior_usable_theme() {
        let mut store = AppearanceStore::new_in_memory();
        store
            .select_theme(AppearanceMode::Dark, "Asciinema")
            .expect("select");
        assert!(store.import_theme_json("{not json").is_err());
        assert_eq!(store.active().theme_name, "Asciinema");

        let mut preview = store.committed().clone();
        preview.theme_name = "Temporary".to_string();
        store.begin_preview(preview).expect("preview");
        assert_eq!(store.active().theme_name, "Temporary");

        store.cancel_preview();
        assert_eq!(store.active().theme_name, "Asciinema");
    }

    #[test]
    fn p4_at_09_density_tiers_yield_strictly_ordered_geometry_tokens() {
        let c = DensityTier::Compact.resolved_density();
        let s = DensityTier::Standard.resolved_density();
        let f = DensityTier::Comfortable.resolved_density();

        assert!(c.row_height_px < s.row_height_px && s.row_height_px < f.row_height_px);
        assert!(c.row_inset_x_px < s.row_inset_x_px && s.row_inset_x_px < f.row_inset_x_px);
        assert!(c.control_gap_px < s.control_gap_px && s.control_gap_px < f.control_gap_px);
        assert!(c.section_gap_px < s.section_gap_px && s.section_gap_px < f.section_gap_px);
        assert!(c.decision_pad_px < s.decision_pad_px && s.decision_pad_px < f.decision_pad_px);
        assert!(
            c.composer_inset_x_px < s.composer_inset_x_px
                && s.composer_inset_x_px < f.composer_inset_x_px
        );
    }

    /// Each builtin theme belongs to one side. A side asks for the named theme when it is
    /// already that side, otherwise its paired theme, otherwise that side's default.
    #[test]
    fn a_side_shows_the_named_theme_its_pair_or_the_side_default() {
        for (name, is_dark, expected) in [
            ("Platinum Slate", true, "Platinum Slate"),
            ("Platinum Slate", false, "Platinum Paper"),
            ("Platinum Paper", false, "Platinum Paper"),
            ("Platinum Paper", true, "Platinum Slate"),
            ("Tokyo Dusk", true, "Tokyo Dusk"),
            ("Tokyo Dusk", false, "Paper Warm"),
            ("Paper Warm", true, "Tokyo Dusk"),
            ("Asciinema", true, "Asciinema"),
            ("Asciinema", false, "GitHub Sharp"),
            ("GitHub Sharp", false, "GitHub Sharp"),
            ("GitHub Sharp", true, "Asciinema"),
            ("My Imported Theme", false, "GitHub Sharp"),
            ("My Imported Theme", true, "Asciinema"),
        ] {
            assert_eq!(
                builtin_preset_for_side(name, is_dark),
                expected,
                "{name} on the {} side",
                if is_dark { "dark" } else { "light" }
            );
        }
        // Whatever is named, the theme shown is on the side asked for.
        let presets = builtin_theme_presets();
        for name in presets.iter().map(|p| p.id).chain(["My Imported Theme"]) {
            for is_dark in [true, false] {
                let shown = builtin_preset_for_side(name, is_dark);
                let side = presets.iter().find(|p| p.id == shown).expect("builtin");
                assert_eq!(side.palette.is_dark, is_dark, "{name} -> {shown}");
            }
        }
    }

    /// Match System resolves the system side first, then shows the named theme for that side:
    /// a dark theme never paints a light system with dark colours labelled light.
    #[test]
    fn match_system_shows_the_named_themes_counterpart_for_the_system_side() {
        let presets = builtin_theme_presets();
        let preset = |id: &str| {
            presets
                .iter()
                .find(|p| p.id == id)
                .expect("builtin preset")
                .palette
                .clone()
        };
        for (name, system_is_dark, expected) in [
            ("Platinum Slate", false, "Platinum Paper"),
            ("Platinum Slate", true, "Platinum Slate"),
            ("Platinum Paper", true, "Platinum Slate"),
            ("Asciinema", false, "GitHub Sharp"),
        ] {
            let config = AppearanceConfig {
                mode: AppearanceMode::System,
                theme_name: name.to_string(),
                semantic_overrides: SemanticTokenOverrides::default(),
                ..AppearanceConfig::default()
            };
            assert_eq!(
                config.resolved_palette(system_is_dark),
                preset(expected),
                "{name} under a {} system",
                if system_is_dark { "dark" } else { "light" }
            );
        }
    }

    /// Static token relationships only: rest-state text on each surface token. Rendered
    /// hover, pressed, focused and disabled colours are not measured here.
    #[test]
    fn p4_at_10_13_all_builtin_themes_keep_distinct_surfaces_and_meet_wcag_contrast() {
        for preset in builtin_theme_presets() {
            let p = &preset.palette;
            // Distinct surface roles (`F02`, `P4-AT-10`)
            assert_ne!(
                p.canvas.to_ascii_lowercase(),
                p.panel.to_ascii_lowercase(),
                "{}: canvas and panel must differ",
                preset.id
            );
            assert_ne!(
                p.panel.to_ascii_lowercase(),
                p.elevated.to_ascii_lowercase(),
                "{}: panel and elevated must differ",
                preset.id
            );
            assert_ne!(
                p.canvas.to_ascii_lowercase(),
                p.elevated.to_ascii_lowercase(),
                "{}: canvas and elevated must differ",
                preset.id
            );

            // WCAG 4.5:1 for primary & secondary text across canvas/panel/elevated (`P4-AT-13`)
            for (surface_name, bg) in [
                ("canvas", &p.canvas),
                ("panel", &p.panel),
                ("elevated", &p.elevated),
            ] {
                let c_primary = contrast_ratio_hex(&p.text_primary, bg).expect("ratio");
                assert!(
                    c_primary >= 4.5,
                    "{}: text_primary on {surface_name} contrast {c_primary:.2} < 4.5",
                    preset.id
                );
                let c_secondary = contrast_ratio_hex(&p.text_secondary, bg).expect("ratio");
                assert!(
                    c_secondary >= 4.5,
                    "{}: text_secondary on {surface_name} contrast {c_secondary:.2} < 4.5",
                    preset.id
                );
            }

            // Primary action button foreground vs background >= 4.5:1
            let c_btn = contrast_ratio_hex(&p.action_accent_fg, &p.action_accent).expect("btn");
            assert!(
                c_btn >= 4.5,
                "{}: action_accent_fg on action_accent contrast {c_btn:.2} < 4.5",
                preset.id
            );

            // Semantic status foregrounds on canvas, and on their own status background (the
            // rest colour of the matching status button), >= 4.5:1
            for (role, fg, bg) in [
                ("attention", &p.attention_fg, &p.attention_bg),
                ("danger", &p.danger_fg, &p.danger_bg),
                ("success", &p.success_fg, &p.success_bg),
            ] {
                let cr = contrast_ratio_hex(fg, &p.canvas).expect("status ratio");
                assert!(
                    cr >= 4.5,
                    "{}: {role}_fg on canvas contrast {cr:.2} < 4.5",
                    preset.id
                );
                let on_own = contrast_ratio_hex(fg, bg).expect("status button ratio");
                assert!(
                    on_own >= 4.5,
                    "{}: {role}_fg on {role}_bg contrast {on_own:.2} < 4.5",
                    preset.id
                );
            }

            // Control borders & focus ring >= 3.0:1 against canvas & panel (`P4-AT-13`)
            let c_border_canvas =
                contrast_ratio_hex(&p.control_border, &p.canvas).expect("border canvas");
            let c_border_panel =
                contrast_ratio_hex(&p.control_border, &p.panel).expect("border panel");
            assert!(
                c_border_canvas >= 3.0 && c_border_panel >= 3.0,
                "{}: control_border contrast ({c_border_canvas:.2}, {c_border_panel:.2}) < 3.0",
                preset.id
            );
            let c_focus = contrast_ratio_hex(&p.focus, &p.canvas).expect("focus");
            assert!(
                c_focus >= 3.0,
                "{}: focus contrast {c_focus:.2} < 3.0",
                preset.id
            );
        }
    }

    #[test]
    fn p4_at_11_v1_saved_theme_migrates_without_misinterpreting_legacy_accent_as_primary() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("appearance.json");
        // Saved v1 file where `accent` was a dark surface fill (`#24283b`) and `primary` was `#7aa2f7`.
        let v1_json = r##"{
            "schema_version": 1,
            "mode": "dark",
            "theme_name": "Legacy Tokyo Custom",
            "font_family": ".SystemUIFont",
            "font_size_px": 14.0,
            "mono_font_family": "Menlo",
            "mono_font_size_px": 13.0,
            "density": "standard",
            "reduced_motion": false,
            "semantic_overrides": {
                "background": "#161925",
                "foreground": "#e5e9f0",
                "primary": "#7aa2f7",
                "accent": "#24283b",
                "border": "#2f3549",
                "radius_px": 6
            },
            "preserved_web_payload": {
                "css": ".legacy-bar { opacity: 0.9; }"
            }
        }"##;
        fs::write(&path, v1_json).expect("write v1");

        let store = AppearanceStore::open(&path);
        let cfg = store.active();
        assert_eq!(cfg.schema_version, APPEARANCE_SCHEMA_VERSION);
        assert_eq!(cfg.theme_name, "Legacy Tokyo Custom");
        assert_eq!(cfg.semantic_overrides.canvas.as_deref(), Some("#161925"));
        assert_eq!(
            cfg.semantic_overrides.action_accent.as_deref(),
            Some("#7aa2f7")
        );
        assert_eq!(
            cfg.semantic_overrides.elevated.as_deref(),
            Some("#24283b"),
            "legacy v1 `accent` surface fill must migrate to `elevated`, never overwriting `action_accent`"
        );
        assert_eq!(
            cfg.preserved_web_payload.get("css").and_then(Value::as_str),
            Some(".legacy-bar { opacity: 0.9; }")
        );

        let palette = store.resolved_palette(true);
        assert_ne!(palette.canvas, palette.panel);
        assert_ne!(palette.panel, palette.elevated);
        assert_eq!(palette.action_accent, "#7aa2f7");
        assert_eq!(palette.elevated, "#24283b");
    }

    #[test]
    fn a_colour_parses_only_from_ascii_hexadecimal() {
        assert_eq!(parse_hex_rgb("#A1B2C3"), Some((0xA1, 0xB2, 0xC3)));
        assert_eq!(parse_hex_rgb(" abc "), Some((0xAA, 0xBB, 0xCC)));
        // Three bytes, one character: must not be sliced as three hex digits.
        assert_eq!(parse_hex_rgb("€"), None);
        assert_eq!(parse_hex_rgb("#€€"), None);
        // `from_str_radix` accepts a sign; a colour does not.
        assert_eq!(parse_hex_rgb("+1+2+3"), None);
        assert_eq!(parse_hex_rgb("#12345G"), None);
        assert_eq!(parse_hex_rgb("#1234"), None);
    }

    #[test]
    fn every_digit_of_a_colour_is_read_and_must_be_hexadecimal() {
        assert_eq!(parse_hex_rgb("0f8"), Some((0x00, 0xFF, 0x88)));
        assert_eq!(parse_hex_rgb("#fedcba"), Some((0xFE, 0xDC, 0xBA)));
        for valid in ["#123456", "#123"] {
            for position in 1..valid.len() {
                let mut digits = valid.to_string();
                digits.replace_range(position..=position, "g");
                assert_eq!(parse_hex_rgb(&digits), None, "{digits}");
            }
        }
    }

    #[test]
    fn a_theme_with_an_invalid_colour_is_refused_and_the_last_valid_appearance_stays() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("appearance.json");
        let mut store = AppearanceStore::open(&path);
        store
            .import_theme_json(r##"{"name":"Good","colors":{"canvas":"#202020"}}"##)
            .expect("valid import");
        let good = store.committed().clone();

        for bad in [
            r#"{"name":"Bad","colors":{"canvas":"€"}}"#,
            r##"{"name":"Bad","colors":{"panel":"#12345G"}}"##,
            r#"{"name":"Bad","colors":{"background":"+1+2+3"}}"#,
        ] {
            let err = store
                .import_theme_json(bad)
                .expect_err("invalid colour refused");
            assert!(
                matches!(err, AppearanceError::InvalidColor { .. }),
                "{bad}: {err}"
            );
            assert_eq!(
                store.committed(),
                &good,
                "{bad}: committed appearance unchanged"
            );
        }

        // The refusal names the key as the theme file wrote it, before legacy migration.
        let err = store
            .import_theme_json(r#"{"name":"Bad","colors":{"background":"zz"}}"#)
            .expect_err("legacy key refused");
        assert!(
            matches!(
                err,
                AppearanceError::InvalidColor {
                    field: "background",
                    ..
                }
            ),
            "{err}"
        );

        // Every commit path validates, not only import.
        let mut direct = good.clone();
        direct.semantic_overrides.focus = Some("#GGGGGG".into());
        assert!(matches!(
            store.commit(direct),
            Err(AppearanceError::InvalidColor { field: "focus", .. })
        ));
        assert_eq!(store.committed(), &good);

        let reopened = AppearanceStore::open(&path);
        assert_eq!(
            reopened.committed(),
            &good,
            "nothing invalid reached the disk"
        );
        assert_eq!(reopened.resolved_palette(true).canvas, "#202020");
    }

    #[test]
    fn a_saved_invalid_colour_is_dropped_on_load_and_later_commits_still_save() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("appearance.json");
        let saved = AppearanceConfig {
            theme_name: "Saved".into(),
            font_size_px: 15.0,
            semantic_overrides: SemanticTokenOverrides {
                canvas: Some("€".into()),
                panel: Some("#303030".into()),
                ..SemanticTokenOverrides::default()
            },
            ..AppearanceConfig::default()
        };
        fs::write(&path, serde_json::to_vec(&saved).expect("json")).expect("write");

        let mut store = AppearanceStore::open(&path);
        let cfg = store.committed();
        assert_eq!(
            cfg.semantic_overrides.canvas, None,
            "never rendered, so dropped"
        );
        assert_eq!(cfg.semantic_overrides.panel.as_deref(), Some("#303030"));
        assert_eq!(cfg.font_size_px, 15.0);
        assert_eq!(store.resolved_palette(true).panel, "#303030");

        let mut next = store.committed().clone();
        next.font_size_px = 16.0;
        store.commit(next).expect("a later commit is not blocked");
        let reopened = AppearanceStore::open(&path);
        assert_eq!(reopened.committed().font_size_px, 16.0);
    }
}
