//! The system display accommodations the GPU specimens honor (GPU-006):
//! reduce transparency, reduce motion and increase contrast, read from
//! `NSWorkspace`, with an explicit override for the Lab and for tests.

use std::sync::Mutex;

use serde::Serialize;

/// Display accommodations that change how specimens render.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DisplaySettings {
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
    pub increase_contrast: bool,
}

static OVERRIDE: Mutex<Option<DisplaySettings>> = Mutex::new(None);

/// Replaces the system settings (`Some`) or returns to them (`None`).
pub fn set_override(settings: Option<DisplaySettings>) {
    *OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = settings;
}

/// The override in force, if any.
pub fn override_settings() -> Option<DisplaySettings> {
    *OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The settings specimens use: the override if set, else the system's.
pub fn effective() -> DisplaySettings {
    override_settings().unwrap_or_else(|| system().unwrap_or_default())
}

/// The system's settings, or `None` where they cannot be read.
#[cfg(target_os = "macos")]
pub fn system() -> Option<DisplaySettings> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    let class = AnyClass::get(c"NSWorkspace")?;
    // SAFETY: `+[NSWorkspace sharedWorkspace]` returns the shared instance,
    // and the three accessibility getters return `BOOL` without side effects.
    unsafe {
        let workspace: *mut AnyObject = msg_send![class, sharedWorkspace];
        let workspace = workspace.as_ref()?;
        Some(DisplaySettings {
            reduce_transparency: msg_send![workspace, accessibilityDisplayShouldReduceTransparency],
            reduce_motion: msg_send![workspace, accessibilityDisplayShouldReduceMotion],
            increase_contrast: msg_send![workspace, accessibilityDisplayShouldIncreaseContrast],
        })
    }
}

/// The system's settings, or `None` where they cannot be read.
#[cfg(not(target_os = "macos"))]
pub fn system() -> Option<DisplaySettings> {
    None
}
