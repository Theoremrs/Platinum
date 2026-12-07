use std::rc::Rc;

use gpui_kit::component::theme::{
    Theme, ThemeConfig, ThemeConfigColors, ThemeMode as KitThemeMode, ThemeRegistry,
    try_parse_color,
};
use gpui_kit::{App, SharedString, Window, px};
use platinum_core::appearance::{AppearanceConfig, ResolvedPalette};

/// Resolve the exact [`ResolvedPalette`] that [`apply_appearance_to_theme`] applies for `config`.
///
/// Match System reads the window's appearance when there is a window, and the app's otherwise
/// (as the kit's own `Theme::sync_system_appearance` does), so a caller without a window, such
/// as Settings, still follows the system.
pub fn resolve_theme_palette(
    config: &AppearanceConfig,
    window: Option<&Window>,
    cx: &App,
) -> ResolvedPalette {
    let appearance = window.map_or_else(|| cx.window_appearance(), Window::appearance);
    config.resolved_palette(KitThemeMode::from(appearance).is_dark())
}

/// Apply `AppearanceConfig` directly to the live GPUI Kit `Theme` global (`P4-02`, `F01`, `F02`).
///
/// The resolved palette becomes a kit theme file, installed through the kit's own
/// `apply_config`. The kit then derives every hover, pressed and tinted state from Platinum's
/// colours with its own rules, instead of keeping the defaults of whichever kit theme was
/// loaded before. Typography and radii are updated in place without recreating windows or
/// losing draft, focus or PTY state.
pub fn apply_appearance_to_theme(
    config: &AppearanceConfig,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let palette = resolve_theme_palette(config, window.as_deref(), cx);
    let density = config.resolved_density();

    let mut theme_file = kit_theme_config(&palette);
    // Syntax colours still follow the kit's default theme for the resolved mode.
    let registry = ThemeRegistry::global(cx);
    let mode_default = if palette.is_dark {
        registry.default_dark_theme()
    } else {
        registry.default_light_theme()
    };
    theme_file.highlight = mode_default.highlight.clone();
    let theme_file = Rc::new(theme_file);

    Theme::update(cx, |theme| {
        theme.apply_config(&theme_file);
        theme.font_size = px(config.font_size_px);
        theme.mono_font_size = px(config.mono_font_size_px);
        if !config.font_family.trim().is_empty() {
            theme.font_family = SharedString::from(config.font_family.clone());
        }
        if !config.mono_font_family.trim().is_empty() {
            theme.mono_font_family = SharedString::from(config.mono_font_family.clone());
        }
        theme.radius = px(f32::from(palette.radius_sm_px).max(density.radius_sm_px));
        theme.radius_lg = px(f32::from(palette.radius_lg_px).max(density.radius_lg_px));
    });

    // Set directly, after the file: a theme file cannot set the kit's base hues (badges read
    // them; the status foregrounds stand in), and the kit clamps a file's selected row to 20%
    // alpha, while Platinum's selection is an opaque surface colour. This is its own update
    // because the kit keeps a token in step with its colour only when the colour changed during
    // the update: written in the same update as the file, a value equal to the one before
    // (re-applying an unchanged theme) would lose to the token the file just derived.
    Theme::update(cx, |theme| {
        for (slot, value) in [
            (&mut theme.colors.yellow, &palette.attention_fg),
            (&mut theme.colors.red, &palette.danger_fg),
            (&mut theme.colors.green, &palette.success_fg),
            (&mut theme.colors.list_active, &palette.selection),
            (&mut theme.colors.table_active, &palette.selection),
        ] {
            if let Ok(colour) = try_parse_color(value) {
                *slot = colour;
            }
        }
    });
}

/// The kit theme file for a resolved palette: each Platinum role on its distinct kit slots,
/// without collapsing `canvas`, `panel`, `elevated`, `selection` or `action_accent` onto one
/// colour. Hover and pressed slots are left for the kit to derive from these.
fn kit_theme_config(p: &ResolvedPalette) -> ThemeConfig {
    let mut c = ThemeConfigColors::default();
    let hex = |value: &str| Some(SharedString::from(value.to_string()));

    // 1. Distinct neutral surfaces (`canvas != panel != elevated`, `P4-AT-10`).
    c.background = hex(&p.canvas);
    c.list = hex(&p.canvas);
    c.table = hex(&p.canvas);
    c.sidebar = hex(&p.panel);
    c.title_bar = hex(&p.panel);
    c.tab_bar = hex(&p.panel);
    c.status_bar = hex(&p.panel);
    c.group_box = hex(&p.panel);
    c.popover = hex(&p.elevated);
    c.secondary = hex(&p.elevated);
    c.muted = hex(&p.elevated);
    c.tab_active = hex(&p.elevated);
    c.button = hex(&p.elevated);

    // 2. Selection and row emphasis, kept distinct from the primary action accent. Row hover
    // derives from `accent`, so it stays distinguishable from the selected row. The selected
    // row itself is set after the file is applied (see `apply_appearance_to_theme`).
    c.sidebar_accent = hex(&p.selection);
    c.accent = hex(&p.selection);

    // 3. Text hierarchy (`>= 4.5:1` across canvas/panel/elevated, `P4-AT-13`).
    c.foreground = hex(&p.text_primary);
    c.sidebar_foreground = hex(&p.text_primary);
    c.popover_foreground = hex(&p.text_primary);
    c.secondary_foreground = hex(&p.text_primary);
    c.group_box_foreground = hex(&p.text_primary);
    c.sidebar_accent_foreground = hex(&p.text_primary);
    c.accent_foreground = hex(&p.text_primary);
    c.tab_active_foreground = hex(&p.text_primary);
    c.button_foreground = hex(&p.text_primary);
    c.muted_foreground = hex(&p.text_secondary);
    c.tab_foreground = hex(&p.text_secondary);
    c.description_list_label_foreground = hex(&p.text_secondary);
    c.table_head_foreground = hex(&p.text_secondary);

    // 4. Structural hairlines vs interactive control borders (`>= 3.0:1`, `P4-AT-13`).
    c.border = hex(&p.separator);
    c.sidebar_border = hex(&p.separator);
    c.title_bar_border = hex(&p.separator);
    c.status_bar_border = hex(&p.separator);
    c.table_row_border = hex(&p.separator);
    c.window_border = hex(&p.separator);
    c.input = hex(&p.control_border);
    c.list_active_border = hex(&p.control_border);
    c.table_active_border = hex(&p.control_border);

    // 5. Primary action accent and focus ring.
    c.primary = hex(&p.action_accent);
    c.sidebar_primary = hex(&p.action_accent);
    c.link = hex(&p.action_accent);
    c.progress_bar = hex(&p.action_accent);
    c.caret = hex(&p.action_accent);
    c.primary_foreground = hex(&p.action_accent_fg);
    c.sidebar_primary_foreground = hex(&p.action_accent_fg);
    c.ring = hex(&p.focus);
    c.drag_border = hex(&p.focus);

    // 6. Semantic status roles: contrast-verified foregrounds, and tinted status buttons that
    // rest on the matching status background (`P4-AT-13`).
    c.warning = hex(&p.attention_fg);
    c.button_warning = hex(&p.attention_bg);
    c.danger = hex(&p.danger_fg);
    c.button_danger = hex(&p.danger_bg);
    c.success = hex(&p.success_fg);
    c.button_success = hex(&p.success_bg);

    let mut theme_file = ThemeConfig::default();
    theme_file.name = SharedString::from("Platinum");
    theme_file.mode = if p.is_dark {
        KitThemeMode::Dark
    } else {
        KitThemeMode::Light
    };
    theme_file.colors = c;
    theme_file
}
