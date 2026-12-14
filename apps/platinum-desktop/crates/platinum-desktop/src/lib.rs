//! Platinum Desktop 1.0 — browser-free native GPUI Kit 0.12.0 workbench for Theorem.

pub mod actions;
pub mod command_palette;
pub mod composer;
pub mod controller;
pub mod design_lab;
pub mod design_paint;
pub mod devices_view;
pub mod files_view;
pub mod git_review_view;
pub mod gpu;
pub mod graph_workbench_view;
pub mod icons;
#[cfg(feature = "ladybird-presence")]
pub mod presence_browser;
pub mod settings_view;
pub mod shared_terminal;
pub mod sidebar;
pub mod stories;
pub mod terminal_view;
pub mod theme_bridge;
pub mod thread_view;
pub mod topology_canvas;
pub mod workbench;

pub use command_palette::CommandPaletteView;
pub use controller::{
    ActiveSurface, DesktopController, DesktopLaunchConfig, LaunchConnection, ReasoningEffort,
    ThemePresetSpec, WorkbenchObservation, builtin_theme_presets, setting_display_name,
};
pub use devices_view::DevicesView;
pub use workbench::WorkbenchView;
