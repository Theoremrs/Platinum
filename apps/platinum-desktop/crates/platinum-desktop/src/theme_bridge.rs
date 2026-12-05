use gpui_kit::component::theme::{Theme, ThemeMode as KitThemeMode, try_parse_color};
use gpui_kit::{App, SharedString, Window, px};
use platinum_core::appearance::{AppearanceConfig, AppearanceMode, DensityTier};

/// Apply `AppearanceConfig` directly to the live GPUI Kit `Theme` global.
///
/// Updates theme mode, typography scale, density radius, and supported semantic
/// color overrides in place without recreating windows, view entities, composer
/// text/focus, or terminal sessions (`PTD-013`, `PTD-AT-05`).
pub fn apply_appearance_to_theme(
    config: &AppearanceConfig,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let target_mode = match config.mode {
        AppearanceMode::Dark => KitThemeMode::Dark,
        AppearanceMode::Light => KitThemeMode::Light,
        AppearanceMode::System => {
            if let Some(win) = window.as_deref() {
                KitThemeMode::from(win.appearance())
            } else {
                KitThemeMode::Dark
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
        theme.radius = if let Some(radius_px) = config.semantic_overrides.radius_px {
            px(f32::from(radius_px))
        } else {
            match config.density {
                DensityTier::Compact => px(4.0),
                DensityTier::Standard => px(6.0),
                DensityTier::Comfortable => px(8.0),
            }
        };

        if let Some(ref raw) = config.semantic_overrides.background
            && let Ok(color) = try_parse_color(raw)
        {
            theme.colors.background = color;
            theme.colors.sidebar = color;
            theme.colors.title_bar = color;
            theme.colors.popover = color;
        }
        if let Some(ref raw) = config.semantic_overrides.foreground
            && let Ok(color) = try_parse_color(raw)
        {
            theme.colors.foreground = color;
            theme.colors.sidebar_foreground = color;
            theme.colors.popover_foreground = color;
        }
        if let Some(ref raw) = config.semantic_overrides.primary
            && let Ok(color) = try_parse_color(raw)
        {
            theme.colors.primary = color;
            theme.colors.button_primary = color;
        }
        if let Some(ref raw) = config.semantic_overrides.accent
            && let Ok(color) = try_parse_color(raw)
        {
            theme.colors.accent = color;
            theme.colors.secondary = color;
            theme.colors.list_active = color;
        }
        if let Some(ref raw) = config.semantic_overrides.border
            && let Ok(color) = try_parse_color(raw)
        {
            theme.colors.border = color;
            theme.colors.sidebar_border = color;
            theme.colors.title_bar_border = color;
        }
    });
}
