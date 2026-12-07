//! Isolated Ladybird browser engine adapter & macOS IOSurface/Metal frame bridge.
//!
//! Intentionally excluded from default `platinum-desktop` builds so Layer 1
//! stays 100% browser-free (`TR-PTL-01`, `TR-PTL-02`).

pub mod driver;
pub mod surface;
#[cfg(target_os = "macos")]
pub mod surface_macos;

pub use driver::{
    AccessibilitySnapshot, BrowserActionResult, BrowserInputEvent, LadybirdConfig,
    LadybirdDriverError, LadybirdSupervisor, LivePageHandle,
};
pub use surface::{GpuCompositeRequest, GpuCompositeResult, ImportedRgbaFrame, SurfaceBridgeError};
#[cfg(target_os = "macos")]
pub use surface_macos::MetalIosurfaceBridge;
