//! Platinum Desktop 1.0 — browser-free native GPUI Kit 0.12.0 workbench for Theorem.

pub mod actions;
pub mod command_palette;
pub mod composer;
pub mod controller;
pub mod devices_view;
pub mod files_view;
pub mod git_review_view;
pub mod icons;
pub mod incognito_controller;
pub mod local_node;
pub mod memory_controller;
pub mod memory_view;
pub mod settings_view;
pub mod sidebar;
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
