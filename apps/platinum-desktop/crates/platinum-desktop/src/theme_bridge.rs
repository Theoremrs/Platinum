use gpui_kit::component::theme::{Theme, ThemeMode as KitThemeMode, try_parse_color};
use gpui_kit::{App, SharedString, Window, px};
use platinum_core::appearance::{AppearanceConfig, AppearanceMode, ResolvedPalette};

/// Resolve the exact [`ResolvedPalette`] that [`apply_appearance_to_theme`] applies for `config`.
pub fn resolve_theme_palette(
    config: &AppearanceConfig,
    window: Option<&Window>,
) -> ResolvedPalette {
    let system_is_dark = window
        .map(|win| KitThemeMode::from(win.appearance()) == KitThemeMode::Dark)
        .unwrap_or(true);
    config.resolved_palette(system_is_dark)
}

/// Apply `AppearanceConfig` directly to the live GPUI Kit `Theme` global (`P4-02`, `F01`, `F02`).
///
/// Maps every resolved semantic role cleanly to its distinct GPUI Kit `ThemeColor` slot without
/// collapsing `canvas`, `panel`, `elevated`, `selection`, or `action_accent` onto one color,
/// and updates typography/radii in place without recreating windows or losing draft/focus/PTY state.
pub fn apply_appearance_to_theme(
    config: &AppearanceConfig,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let system_is_dark = window
        .as_deref()
        .map(|win| KitThemeMode::from(win.appearance()) == KitThemeMode::Dark)
        .unwrap_or(true);
    let palette = config.resolved_palette(system_is_dark);
    let density = config.resolved_density();

    let target_mode = match config.mode {
        AppearanceMode::Dark => KitThemeMode::Dark,
        AppearanceMode::Light => KitThemeMode::Light,
        AppearanceMode::System => {
            if system_is_dark {
                KitThemeMode::Dark
            } else {
                KitThemeMode::Light
            }
        }
    };

    Theme::change(target_mode, window, cx);

    Theme::update(cx, |theme| {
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

        // 1. Distinct Neutral Surfaces (`canvas != panel != elevated`, `P4-AT-10`)
        if let Ok(canvas) = try_parse_color(&palette.canvas) {
            theme.colors.background = canvas;
            theme.colors.list = canvas;
            theme.colors.table = canvas;
        }
        if let Ok(panel) = try_parse_color(&palette.panel) {
            theme.colors.sidebar = panel;
            theme.colors.title_bar = panel;
            theme.colors.tab_bar = panel;
            theme.colors.status_bar = panel;
            theme.colors.group_box = panel;
        }
        if let Ok(elevated) = try_parse_color(&palette.elevated) {
            theme.colors.popover = elevated;
            theme.colors.secondary = elevated;
            theme.colors.muted = elevated;
            theme.colors.tab_active = elevated;
            theme.colors.button_secondary = elevated;
            theme.colors.button = elevated;
        }

        // 2. Selection & Row Emphasis (kept distinct from primary action accent)
        if let Ok(selection) = try_parse_color(&palette.selection) {
            theme.colors.list_active = selection;
            theme.colors.sidebar_accent = selection;
            theme.colors.accent = selection;
            theme.colors.table_active = selection;
            theme.colors.list_hover = selection;
            theme.colors.table_hover = selection;
        }

        // 3. Text Hierarchy (`>= 4.5:1` across canvas/panel/elevated, `P4-AT-13`)
        if let Ok(fg) = try_parse_color(&palette.text_primary) {
            theme.colors.foreground = fg;
            theme.colors.sidebar_foreground = fg;
            theme.colors.popover_foreground = fg;
            theme.colors.secondary_foreground = fg;
            theme.colors.group_box_foreground = fg;
            theme.colors.sidebar_accent_foreground = fg;
            theme.colors.accent_foreground = fg;
            theme.colors.tab_active_foreground = fg;
            theme.colors.button_foreground = fg;
            theme.colors.button_secondary_foreground = fg;
        }
        if let Ok(fg_sec) = try_parse_color(&palette.text_secondary) {
            theme.colors.muted_foreground = fg_sec;
            theme.colors.tab_foreground = fg_sec;
            theme.colors.description_list_label_foreground = fg_sec;
            theme.colors.table_head_foreground = fg_sec;
        }

        // 4. Structural Hairlines vs Interactive Control Borders (`>= 3.0:1`, `P4-AT-13`)
        if let Ok(sep) = try_parse_color(&palette.separator) {
            theme.colors.border = sep;
            theme.colors.sidebar_border = sep;
            theme.colors.title_bar_border = sep;
            theme.colors.status_bar_border = sep;
            theme.colors.table_row_border = sep;
            theme.colors.window_border = sep;
        }
        if let Ok(ctrl_border) = try_parse_color(&palette.control_border) {
            theme.colors.input = ctrl_border;
            theme.colors.list_active_border = ctrl_border;
            theme.colors.table_active_border = ctrl_border;
        }

        // 5. Primary Action Accent & Focus Ring
        if let Ok(action) = try_parse_color(&palette.action_accent) {
            theme.colors.primary = action;
            theme.colors.button_primary = action;
            theme.colors.sidebar_primary = action;
            theme.colors.link = action;
            theme.colors.progress_bar = action;
            theme.colors.caret = action;
        }
        if let Ok(action_fg) = try_parse_color(&palette.action_accent_fg) {
            theme.colors.primary_foreground = action_fg;
            theme.colors.button_primary_foreground = action_fg;
            theme.colors.sidebar_primary_foreground = action_fg;
        }
        if let Ok(focus) = try_parse_color(&palette.focus) {
            theme.colors.ring = focus;
            theme.colors.drag_border = focus;
        }

        // 6. Semantic Status Roles (darker contrast-verified Light foregrounds, `P4-AT-13`)
        if let Ok(warn) = try_parse_color(&palette.attention_fg) {
            theme.colors.warning = warn;
            theme.colors.yellow = warn;
        }
        if let Ok(danger) = try_parse_color(&palette.danger_fg) {
            theme.colors.danger = danger;
            theme.colors.red = danger;
        }
        if let Ok(success) = try_parse_color(&palette.success_fg) {
            theme.colors.success = success;
            theme.colors.green = success;
        }
    });
}
