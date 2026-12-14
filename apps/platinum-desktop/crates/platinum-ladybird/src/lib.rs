//! Isolated Ladybird browser engine adapter & native shared-surface bridges
//! (macOS `IOSurface`/Metal and Linux `DMA-BUF`/`memfd`).
//!
//! Intentionally excluded from default `platinum-desktop` builds so Layer 1
//! stays 100% browser-free (`TR-PTL-01`, `TR-PTL-02`).

pub mod driver;
#[cfg(target_os = "macos")]
pub mod hub_macos;
pub mod surface;
#[cfg(target_os = "linux")]
pub mod surface_linux;
#[cfg(target_os = "macos")]
pub mod surface_macos;

pub use driver::{
    AccessibilitySnapshot, BrowserActionResult, BrowserInputEvent, LadybirdConfig,
    LadybirdDriverError, LadybirdSupervisor, LivePageHandle,
};
#[cfg(target_os = "macos")]
pub use hub_macos::{
    HubAccessibilityNode, HubBackingStoreLease, HubKeyEventKind, HubMouseButton, HubMouseEventKind,
    HubReleaseStats, HubViewMetadata, LadybirdHubClient, PresentedHubFrame,
};
pub use surface::{
    DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DRM_FORMAT_NV12,
    DRM_FORMAT_XRGB8888, GpuCompositeRequest, GpuCompositeResult, ImportedRgbaFrame,
    LinuxDmaBufDescriptor, LinuxDmaBufPlane, LinuxShmDescriptor, LinuxSurfaceImportCoordinator,
    LinuxSurfaceTransport, SurfaceBridgeError, ensure_linux_shared_surface_supported,
    ensure_macos_iosurface_supported,
};
#[cfg(target_os = "linux")]
pub use surface_linux::{
    LinuxDmaBufHandle, LinuxMemfdBacking, LinuxNativeBacking, LinuxSharedSurfaceBridge,
};
#[cfg(target_os = "macos")]
pub use surface_macos::{
    CvPixelBufferHandle, IosurfaceBacking, LeasedCvPixelBuffer, MetalIosurfaceBridge,
    SurfaceLeaseGuard,
};
