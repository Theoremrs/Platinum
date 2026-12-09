//! Opt-in GPUI Kit `0.12.0` Ladybird browser + anchored programmable Theo
//! presence panel (`SPEC-PLATINUM-THEO-LADYBIRD-1.0`, Slices A–D).
//!
//! Compiled ONLY when the `ladybird-presence` feature is enabled so default
//! `platinum-desktop` builds stay 100% browser-free (`TR-PTL-01`, `TR-PTL-02`).
//!
//! Visual grammar follows GPUI Kit Design Guides & Pass 4 principles:
//! - Subdued surface positioned close to the active target (never a second
//!   full-height control dashboard, zero colored left rails).
//! - All colors come strictly from `cx.theme()` semantic tokens (`danger` for
//!   scoped oxblood decision register, `warning` for subtle gold Keep register).
//! - Zero raw JSON on user-facing routes; receipts render collapsed/expandable.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
#[cfg(target_os = "macos")]
use gpui_kit::surface as gpui_surface;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, Render, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled, StyledImage as _, Window, WindowBounds,
    WindowOptions, div, img, prelude::FluentBuilder as _, px, rems, size,
};
#[cfg(target_os = "macos")]
use gpui_kit::{DevicePixels, SurfaceAlpha, SurfaceMetadata, SurfaceRelease, SurfaceRowOrder};
use platinum_core::browser::{
    ActionReceipt, BrowserContinuityError, BrowserContinuityRegistry, CoBrowseCoordinator,
    CoBrowseMode, DispatchRefusal, FrameGeneration, FrameTransferTelemetry, PagePresentationRole,
    ReceiptOutcome, TargetDescriptor, TelegraphedIntent,
};
use platinum_core::identity::{
    AgentId, AgentIdentityProjection, BrowserPageId, ContentSelector, FigureExpressionRecord,
    ObjectRevision, PresentationId, ProcessGeneration, ProgramId, ResizeGeneration,
    ResponsibilityId, ViewGeneration,
};
use platinum_core::ids::{
    EnvironmentId, ModelId, RequestId, ResourceRef, RunId, TenantId, ThreadId,
};
use platinum_core::theo_presence::{
    AuthoredFormCatalog, DraftAdoptionOutcome, FormControlSpec, FormControlValue, FormRuntimeKind,
    InstrumentProjection, ProgramCapability, SharedDraftCheckpoint,
};
use platinum_core::xanadu::{
    MaintainedResponsibility, ResponsibilityInputBasis, ResponsibilityMethodKind,
    ResponsibilityStatus, XanaduFinding, XanaduPointer, XanaduResolutionStatus,
};
use platinum_ladybird::{
    AccessibilitySnapshot, BrowserInputEvent, GpuCompositeRequest, ImportedRgbaFrame,
    LadybirdConfig, LadybirdDriverError, LadybirdSupervisor,
};
use platinum_theo::bridge_ipc::{RuneBridgeResponse, RuneCompanionManager};
use platinum_theo::runtime::{
    AuthoredOperationRequest, CallbackEnvelope, FormRuntimeError, HostCommand,
};
use platinum_theo::session::{HardwareCapabilityStatus, TheoParticipantSession};
use platinum_theorem::resources::{
    CanonicalObjectRecord, KeepIngestionReceipt, TheoremOwnerError, TheoremResourcesClient,
};
use serde_json::json;

use crate::controller::DesktopController;

/// Explicit mounted presentation pipeline for Ladybird frames inside GPUI (`LB-C1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPresentationMode {
    /// Honest fallback path used on stock unvendored `gpui-pre-apple 0.3.15` (whose
    /// `draw_surfaces` only accepts NV12): imports via `LadybirdSupervisor`, composites on
    /// Apple Metal, reads back BGRA to CPU, and uploads a GPUI `RenderImage` (NOT zero-copy).
    FallbackCpuRenderImage,
    /// Direct GPUI `surface(CVPixelBuffer)` → `PaintSurface` scene primitive (0 CPU readback;
    /// requires the vendored `gpui-pre-apple` `32BGRA` surface patch + `plan_backdrops`).
    /// A new view starts here on macOS when its Metal bridge is available; the readback
    /// above stays the fallback.
    DirectGpuiSurface,
}

/// Truthful end-to-end frame copy and resolution telemetry measured across the entire
/// mounted presentation pipeline (source import + IOSurface upload + Metal composite +
/// readback + GPUI upload). Never reports CPU readback as zero-copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndToEndFrameTelemetry {
    pub mode: BrowserPresentationMode,
    pub zero_copy: bool,
    pub source_width: u32,
    pub source_height: u32,
    pub presented_width: u32,
    pub presented_height: u32,
    pub source_import_cpu_copies: u32,
    pub iosurface_upload_cpu_copies: u32,
    pub metal_composite_gpu_copies: u32,
    pub gpu_readback_cpu_copies: u32,
    pub render_image_upload_copies: u32,
    pub total_cpu_copies: u32,
    pub total_gpu_copies: u32,
    pub bytes_transferred: u64,
    pub generation: FrameGeneration,
}

impl EndToEndFrameTelemetry {
    /// Short honest UI caption distinguishing fallback CPU `RenderImage` from direct `PaintSurface`.
    #[must_use]
    pub fn summary_caption(&self) -> String {
        match self.mode {
            BrowserPresentationMode::FallbackCpuRenderImage => format!(
                "Fallback CPU RenderImage ({}x{} from {}x{}) · {} CPU / {} GPU copies · non-zero-copy",
                self.presented_width,
                self.presented_height,
                self.source_width,
                self.source_height,
                self.total_cpu_copies,
                self.total_gpu_copies,
            ),
            BrowserPresentationMode::DirectGpuiSurface => format!(
                "Direct GPUI PaintSurface ({}x{}) · {} CPU / {} GPU copies · 0 readback",
                self.presented_width,
                self.presented_height,
                self.total_cpu_copies,
                self.total_gpu_copies,
            ),
        }
    }
}

/// Bounded capacity-1 latest-frame mailbox separating off-UI-thread Ladybird capture
/// from GPUI UI rendering so slow producers never stall human input.
#[derive(Default)]
struct LatestFrameMailbox {
    latest: Option<ImportedRgbaFrame>,
    in_flight: bool,
    overwritten_frames: u64,
}

/// Build a GPUI `Surface` element for a leased macOS IOSurface-backed `CVPixelBuffer`.
///
/// Centralizes all direct-surface paint sites (`PresenceBrowserView` docked pane,
/// read-only mirror, and `DetachedBrowserWindow`). Carries both:
/// - `leased.presented_size_px`: exact active page dimensions in device pixels
///   (excluding Ladybird's backing-store resize slack);
/// - `leased.lease_guard`: `Send + Sync` RAII [`platinum_ladybird::SurfaceLeaseGuard`]
///   whose final drop releases the `FrameLeasePool` reader lease AND fires any
///   retired slot's `ladybird-hub` `release_backing_store` callback strictly once.
///
/// The vendored surface (`apps/platinum-desktop/vendor/gpui-pre`, LB-01) draws only
/// the content region, top-down and premultiplied as the hub presents it, and fits
/// that region's shape, so the slack is never drawn and `Contain` keeps the page's
/// aspect ratio. The guard is the surface's release value: every scene that paints
/// this buffer holds a clone, and the renderer keeps one until the GPU finishes the
/// frame that read it, so replacing the UI's lease never frees a buffer still drawn.
#[cfg(target_os = "macos")]
fn build_direct_gpui_surface(
    leased: &platinum_ladybird::LeasedCvPixelBuffer,
    object_fit: ObjectFit,
) -> impl IntoElement {
    let (width, height) = leased.presented_size_px;
    let content = Bounds::new(
        gpui_kit::point(DevicePixels(0), DevicePixels(0)),
        size(DevicePixels(width as i32), DevicePixels(height as i32)),
    );
    let release: SurfaceRelease = leased.lease_guard.clone();
    gpui_surface(leased.pixel_buffer.clone())
        .metadata(SurfaceMetadata {
            row_order: SurfaceRowOrder::TopDown,
            alpha: SurfaceAlpha::Premultiplied,
            content: Some(content),
        })
        .release(release)
        .w_full()
        .h_full()
        .object_fit(object_fit)
}

/// Lock-free-to-GPUI snapshot mirrored into [`DetachedBrowserWindow`] so opening or
/// rendering the detached OS window synchronously during a [`PresenceBrowserView`]
/// update can never trigger GPUI entity re-entrancy.
#[derive(Clone, Default)]
struct DetachedViewportSnapshot {
    page_title: String,
    page_url: String,
    rendered_frame: Option<Arc<RenderImage>>,
    end_to_end_telemetry: Option<EndToEndFrameTelemetry>,
    mode_label: String,
    #[cfg(target_os = "macos")]
    direct_surface: Option<platinum_ladybird::LeasedCvPixelBuffer>,
}

/// Real detached native GPUI window hosting the SAME live Ladybird page without reload
/// (`PTL-AT-11`, `TR-PTL-13`). Shares canonical state with [`PresenceBrowserView`].
pub struct DetachedBrowserWindow {
    parent: Entity<PresenceBrowserView>,
    snapshot: Rc<RefCell<DetachedViewportSnapshot>>,
    focus_handle: FocusHandle,
}

impl DetachedBrowserWindow {
    fn new(
        parent: Entity<PresenceBrowserView>,
        snapshot: Rc<RefCell<DetachedViewportSnapshot>>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&parent, |_, _, cx| cx.notify()).detach();
        Self {
            parent,
            snapshot,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for DetachedBrowserWindow {
    fn focus_handle(&self, _cx: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DetachedBrowserWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let parent = self.parent.clone();
        let snap = self.snapshot.borrow().clone();
        let title = snap.page_title;
        let url = snap.page_url;
        let frame_img = snap.rendered_frame;
        let telemetry = snap.end_to_end_telemetry;
        let mode_label = snap.mode_label;
        #[cfg(target_os = "macos")]
        let direct_surface = snap.direct_surface;

        v_flex()
            .id("platinum-detached-browser-window")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Detached canonical viewport · {mode_label}")),
                            ),
                    )
                    .child(
                        Button::new("ptl-detached-dock-btn")
                            .xsmall()
                            .outline()
                            .label("Dock Back to Pane")
                            .on_click(move |_, window, cx| {
                                window.remove_window();
                                parent.update(cx, |view, cx| {
                                    view.detached_window = None;
                                    let _ = view.move_page_pane_detached(false, cx);
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(url),
            )
            .child(
                div()
                    .id("ptl-detached-ladybird-viewport")
                    .flex_1()
                    .w_full()
                    .rounded_md()
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .map(|el| {
                        #[cfg(target_os = "macos")]
                        if let Some(leased) = direct_surface {
                            return el
                                .child(build_direct_gpui_surface(&leased, ObjectFit::Contain));
                        }
                        if let Some(rimg) = frame_img {
                            el.child(img(rimg).w_full().h_full().object_fit(ObjectFit::Contain))
                        } else {
                            el.child(
                                div()
                                    .p_3()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Awaiting live Ladybird frame..."),
                            )
                        }
                    }),
            )
            .when_some(telemetry, |root, tel| {
                root.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tel.summary_caption()),
                )
            })
    }
}

/// Live mounted GPUI view uniting:
/// - Real multi-process Ladybird `2026.49.1` viewport + macOS IOSurface/Metal frame import
/// - Watch / Pair / Drive co-browse coordinator + telegraphed intent + human takeover
/// - Pane <-> Real Detached GPUI Window <-> Independent Read-Only Mirror continuity without reload
/// - Anchored Theo continuing participant + newly authored functional instruments
/// - Live opt-in standalone Rune companion lifecycle (`RuneCompanionManager`)
/// - Shared canonical Theorem object + unsaved draft checkpoint + Xanadu findings + responsibilities
pub struct PresenceBrowserView {
    focus_handle: FocusHandle,
    controller: Entity<DesktopController>,
    pub open: bool,
    pub detached: bool,
    pub mirror_open: bool,
    pub presentation_mode: BrowserPresentationMode,
    pub page_url: String,
    pub page_title: String,
    pub a11y_snapshot: Option<AccessibilitySnapshot>,
    pub rendered_frame: Option<Arc<RenderImage>>,
    /// Independent read-only mirror frame composited under its own `gpui-mirror` reader lease.
    pub mirror_frame: Option<Arc<RenderImage>>,
    pub mirror_lease_passes: u64,
    pub last_telemetry: Option<FrameTransferTelemetry>,
    pub end_to_end_telemetry: Option<EndToEndFrameTelemetry>,
    pub browser_crashed: bool,
    pub status_notice: Option<String>,
    pub cobrowse: CoBrowseCoordinator,
    pub continuity: BrowserContinuityRegistry,
    pub identities: AgentIdentityProjection,
    pub theo: TheoParticipantSession,
    pub shared_object: Option<CanonicalObjectRecord>,
    pub unsaved_draft: Option<SharedDraftCheckpoint>,
    pub xanadu_findings: Vec<XanaduFinding>,
    pub responsibilities: Vec<MaintainedResponsibility>,
    pub reduced_motion: bool,
    pub dropped_stale_frames: u64,
    pub hidden_skipped_refreshes: u64,
    pub async_frames_delivered: u64,
    view_generation: ViewGeneration,
    resize_generation: ResizeGeneration,
    process_generation: ProcessGeneration,
    next_frame_seq: Arc<AtomicU64>,
    supervisor: Arc<tokio::sync::Mutex<Option<LadybirdSupervisor>>>,
    frame_mailbox: Arc<StdMutex<LatestFrameMailbox>>,
    detached_snapshot: Rc<RefCell<DetachedViewportSnapshot>>,
    detached_window: Option<AnyWindowHandle>,
    #[cfg(target_os = "macos")]
    metal_bridge: Option<platinum_ladybird::MetalIosurfaceBridge>,
    #[cfg(target_os = "macos")]
    direct_pane_surface: Option<platinum_ladybird::LeasedCvPixelBuffer>,
    #[cfg(target_os = "macos")]
    direct_mirror_surface: Option<platinum_ladybird::LeasedCvPixelBuffer>,
    rune_companion: Option<RuneCompanionManager>,
    resources_client: Option<TheoremResourcesClient>,
    rt: tokio::runtime::Runtime,
}

impl PresenceBrowserView {
    /// Construct the opt-in browser & anchored Theo companion view bound to
    /// the workbench's canonical [`DesktopController`].
    pub fn new(
        controller: Entity<DesktopController>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tenant = TenantId::new("tenant-local");
        let theo_id = AgentId::new("theo-primary");
        let env_id = EnvironmentId::new("local");

        let mut identities = AgentIdentityProjection::default();
        let _ = identities.register_agent(
            tenant.clone(),
            theo_id.clone(),
            "Theo",
            env_id.clone(),
            Some(ModelId::new("theorem-default")),
            1_000,
        );
        let _ = identities.attach_presentation(&theo_id, PresentationId::new("gpui-companion"));

        let page_id = BrowserPageId::new("lb-page-1");
        let cobrowse = CoBrowseCoordinator::new(page_id, PresentationId::new("gpui-pane"), 1_000);
        let theo = TheoParticipantSession::new(
            tenant,
            theo_id,
            env_id,
            AuthoredFormCatalog::in_memory(),
            1_000.0,
            19,
        );

        // The direct surface draws buffers leased through the Metal bridge; without it,
        // or off macOS, the view starts on the metered readback.
        #[cfg(target_os = "macos")]
        let metal_bridge =
            platinum_ladybird::MetalIosurfaceBridge::new(platinum_core::browser::MAX_FRAME_SLOTS)
                .ok();
        #[cfg(target_os = "macos")]
        let presentation_mode = if metal_bridge.is_some() {
            BrowserPresentationMode::DirectGpuiSurface
        } else {
            BrowserPresentationMode::FallbackCpuRenderImage
        };
        #[cfg(not(target_os = "macos"))]
        let presentation_mode = BrowserPresentationMode::FallbackCpuRenderImage;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build presence tokio runtime");

        Self {
            focus_handle: cx.focus_handle(),
            controller,
            open: false,
            detached: false,
            mirror_open: false,
            presentation_mode,
            page_url: String::new(),
            page_title: "No page open".into(),
            a11y_snapshot: None,
            rendered_frame: None,
            mirror_frame: None,
            mirror_lease_passes: 0,
            last_telemetry: None,
            end_to_end_telemetry: None,
            browser_crashed: false,
            status_notice: None,
            cobrowse,
            continuity: BrowserContinuityRegistry::default(),
            identities,
            theo,
            shared_object: None,
            unsaved_draft: None,
            xanadu_findings: Vec::new(),
            responsibilities: Vec::new(),
            reduced_motion: false,
            dropped_stale_frames: 0,
            hidden_skipped_refreshes: 0,
            async_frames_delivered: 0,
            view_generation: ViewGeneration(1),
            resize_generation: ResizeGeneration(1),
            process_generation: ProcessGeneration(1),
            next_frame_seq: Arc::new(AtomicU64::new(1)),
            supervisor: Arc::new(tokio::sync::Mutex::new(None)),
            frame_mailbox: Arc::new(StdMutex::new(LatestFrameMailbox::default())),
            detached_snapshot: Rc::new(RefCell::new(DetachedViewportSnapshot::default())),
            detached_window: None,
            #[cfg(target_os = "macos")]
            metal_bridge,
            #[cfg(target_os = "macos")]
            direct_pane_surface: None,
            #[cfg(target_os = "macos")]
            direct_mirror_surface: None,
            rune_companion: None,
            resources_client: None,
            rt,
        }
    }

    /// Select the mounted presentation mode: `DirectGpuiSurface` (the default on macOS
    /// with a Metal bridge) or the metered `FallbackCpuRenderImage` readback.
    pub fn set_presentation_mode(&mut self, mode: BrowserPresentationMode, cx: &mut Context<Self>) {
        if self.presentation_mode != mode {
            self.release_direct_surface_leases();
            self.presentation_mode = mode;
            cx.notify();
        }
    }

    /// Whether the detached native GPUI window handle is currently mounted.
    #[must_use]
    pub fn has_detached_window(&self) -> bool {
        self.detached_window.is_some()
    }

    /// Borrow the active detached native GPUI window handle (for mounted UI tests).
    #[must_use]
    pub fn detached_window_handle(&self) -> Option<AnyWindowHandle> {
        self.detached_window
    }

    /// Borrow the active direct-surface pane lease (with `presented_size_px` and RAII `SurfaceLeaseGuard`).
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn direct_pane_surface(&self) -> Option<&platinum_ladybird::LeasedCvPixelBuffer> {
        self.direct_pane_surface.as_ref()
    }

    /// Borrow the active direct-surface mirror lease (with `presented_size_px` and RAII `SurfaceLeaseGuard`).
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn direct_mirror_surface(&self) -> Option<&platinum_ladybird::LeasedCvPixelBuffer> {
        self.direct_mirror_surface.as_ref()
    }

    fn release_direct_surface_leases(&mut self) {
        // Drop only the UI thread's `Arc<SurfaceLeaseGuard>` clones; any in-flight GPU
        // command buffers retaining `Surface::release(...)` keep the slot alive until
        // GPU sampling completes, at which point `SurfaceLeaseGuard::drop` releases both
        // the `FrameLeasePool` reader lease and any retired producer backing store once.
        #[cfg(target_os = "macos")]
        {
            self.direct_pane_surface = None;
            self.direct_mirror_surface = None;
        }
        self.sync_detached_snapshot();
    }

    fn is_visible(&self) -> bool {
        self.open || self.detached_window.is_some()
    }

    fn sync_detached_snapshot(&self) {
        let mut snap = self.detached_snapshot.borrow_mut();
        snap.page_title = self.page_title.clone();
        snap.page_url = self.page_url.clone();
        snap.rendered_frame = self.rendered_frame.clone();
        snap.end_to_end_telemetry = self.end_to_end_telemetry.clone();
        snap.mode_label = self.cobrowse.mode.user_label().to_string();
        #[cfg(target_os = "macos")]
        {
            snap.direct_surface = self.direct_pane_surface.clone();
        }
    }

    /// Bind this panel to a live canonical Theorem HTTP owner.
    pub fn bind_theorem_owner(
        &mut self,
        base_url: impl Into<String>,
        bearer_token: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.resources_client = Some(TheoremResourcesClient::new(base_url, bearer_token));
        cx.notify();
    }

    /// Toggle panel visibility without terminating the live Ladybird page,
    /// ongoing Theo activities, or unsaved drafts (`TR-PTL-13`, `TR-PTL-20`).
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        if !open {
            self.theo.companion.hide();
        } else {
            self.theo.companion.show(Default::default());
        }
        cx.notify();
    }

    /// Launch or reuse real multi-process Ladybird `2026.49.1`, navigate to `url`,
    /// import its real rendered frame through macOS `IOSurface` + Apple Metal GPU,
    /// and mount it inside this GPUI view (`PTL-AT-04`, `PTL-AT-18`).
    pub fn open_live_ladybird_page(
        &mut self,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), LadybirdDriverError> {
        let sup_arc = self.supervisor.clone();
        let (nav, page) = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            if guard.is_none() {
                let launched = LadybirdSupervisor::launch(LadybirdConfig::default()).await?;
                *guard = Some(launched);
            }
            let sup = guard.as_mut().expect("supervisor initialized above");
            let nav = sup.navigate(url).await?;
            let page = sup.page().expect("live page").clone();
            Ok::<_, LadybirdDriverError>((nav, page))
        })?;

        self.page_url = nav.url.clone();
        self.page_title = nav.title.clone();
        self.browser_crashed = false;
        self.process_generation = page.process_generation;
        self.theo.anchored_page_id = Some(page.page_id.clone());
        self.cobrowse.page_id = page.page_id.clone();
        self.cobrowse.current_nav_gen = nav.navigation_generation;
        self.cobrowse.current_process_gen = page.process_generation;

        self.continuity.register_page(
            page.session_id,
            page.page_id,
            page.partition_id,
            &nav.url,
            &nav.title,
            PresentationId::new("gpui-pane"),
            (1024, 700),
        );
        self.open = true;
        self.refresh_live_frame_locked()?;
        self.sync_rune_companion_if_connected();
        cx.notify();
        Ok(())
    }

    /// Queue an asynchronous off-UI-thread frame capture into the bounded capacity-1
    /// latest-frame mailbox. Performs ZERO work when both docked pane and detached
    /// window are hidden (`hidden_skipped_refreshes += 1`), and coalesces overlapping
    /// requests so a slow producer never stalls the UI thread or human input.
    pub fn request_async_frame_refresh(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_visible() || self.browser_crashed {
            self.hidden_skipped_refreshes = self.hidden_skipped_refreshes.saturating_add(1);
            return false;
        }
        {
            let mut mb = self.frame_mailbox.lock().unwrap_or_else(|e| e.into_inner());
            if mb.in_flight {
                return false;
            }
            mb.in_flight = true;
        }

        let sup_arc = self.supervisor.clone();
        let mailbox = self.frame_mailbox.clone();
        let seq_gen = self.next_frame_seq.clone();
        let expected_view = self.view_generation;
        let expected_proc = self.process_generation;
        let expected_resize = self.resize_generation;
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();

        self.rt.spawn(async move {
            let captured = {
                let mut guard = sup_arc.lock().await;
                if let Some(sup) = guard.as_mut() {
                    sup.capture_rendered_frame().await.ok()
                } else {
                    None
                }
            };
            if let Some(mut frame) = captured {
                frame.descriptor.generation = FrameGeneration {
                    view_generation: expected_view,
                    process_generation: expected_proc,
                    resize_generation: expected_resize,
                    frame_seq: seq_gen.fetch_add(1, Ordering::AcqRel),
                };
                let mut mb = mailbox.lock().unwrap_or_else(|e| e.into_inner());
                if mb.latest.is_some() {
                    mb.overwritten_frames = mb.overwritten_frames.saturating_add(1);
                }
                mb.latest = Some(frame);
                mb.in_flight = false;
            } else {
                let mut mb = mailbox.lock().unwrap_or_else(|e| e.into_inner());
                mb.in_flight = false;
            }
            let _ = done_tx.send(());
        });

        cx.spawn(async move |this, cx| {
            let _ = done_rx.await;
            let _ = this.update(cx, |view, cx| {
                if view.drain_frame_mailbox() {
                    view.async_frames_delivered = view.async_frames_delivered.saturating_add(1);
                    cx.notify();
                }
            });
        })
        .detach();
        true
    }

    /// Enqueue a synthetic or externally-captured frame into the bounded mailbox
    /// (for verifying stale generation refusal & bounded overwrite in mounted UI tests).
    pub fn enqueue_mailbox_frame(&mut self, frame: ImportedRgbaFrame) {
        let mut mb = self.frame_mailbox.lock().unwrap_or_else(|e| e.into_inner());
        if mb.latest.is_some() {
            mb.overwritten_frames = mb.overwritten_frames.saturating_add(1);
        }
        mb.latest = Some(frame);
    }

    /// Number of unconsumed frames overwritten in the bounded capacity-1 mailbox.
    #[must_use]
    pub fn mailbox_overwritten_frames(&self) -> u64 {
        self.frame_mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .overwritten_frames
    }

    /// Consume the latest frame from the bounded mailbox if visible and generation-fresh;
    /// stale `(view, process, resize)` generations are refused and counted.
    pub fn drain_frame_mailbox(&mut self) -> bool {
        let frame = {
            let mut mb = self.frame_mailbox.lock().unwrap_or_else(|e| e.into_inner());
            mb.latest.take()
        };
        let Some(imported) = frame else {
            return false;
        };
        if !self.is_visible() {
            self.hidden_skipped_refreshes = self.hidden_skipped_refreshes.saturating_add(1);
            return false;
        }
        let g = imported.descriptor.generation;
        if g.view_generation < self.view_generation
            || g.process_generation < self.process_generation
            || g.resize_generation < self.resize_generation
        {
            self.dropped_stale_frames = self.dropped_stale_frames.saturating_add(1);
            return false;
        }
        self.present_imported_frame(imported)
    }

    /// Synchronously capture and present a live frame (used by deterministic witnesses).
    pub fn refresh_live_frame(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), LadybirdDriverError> {
        self.refresh_live_frame_locked()?;
        cx.notify();
        Ok(())
    }

    fn refresh_live_frame_locked(&mut self) -> Result<(), LadybirdDriverError> {
        if !self.is_visible() {
            self.hidden_skipped_refreshes = self.hidden_skipped_refreshes.saturating_add(1);
            return Ok(());
        }
        let sup_arc = self.supervisor.clone();
        let mut imported = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            let sup = guard.as_mut().ok_or_else(|| {
                LadybirdDriverError::ProcessCrashed("Ladybird supervisor not started".into())
            })?;
            sup.capture_rendered_frame().await
        })?;
        imported.descriptor.generation = FrameGeneration {
            view_generation: self.view_generation,
            process_generation: self.process_generation,
            resize_generation: self.resize_generation,
            frame_seq: self.next_frame_seq.fetch_add(1, Ordering::AcqRel),
        };
        let _ = self.present_imported_frame(imported);
        Ok(())
    }

    /// Present an imported frame using either `DirectGpuiSurface` (`surface(CVPixelBuffer)`)
    /// or `FallbackCpuRenderImage` (`MetalIosurfaceBridge` + honest readback telemetry),
    /// updating independent mirror reader leases when `mirror_open` is active.
    fn present_imported_frame(&mut self, imported: ImportedRgbaFrame) -> bool {
        let source_w = imported.descriptor.physical_width;
        let source_h = imported.descriptor.physical_height;
        let source_cpu = imported.descriptor.telemetry.cpu_copies;
        let source_bytes = imported.descriptor.telemetry.bytes_transferred;
        let generation = imported.descriptor.generation;
        let mode = self.presentation_mode;

        let canonical_reader = if self.detached {
            PresentationId::new("gpui-detached")
        } else {
            PresentationId::new("gpui-pane")
        };

        #[cfg(target_os = "macos")]
        if mode == BrowserPresentationMode::DirectGpuiSurface
            && let Some(bridge) = self.metal_bridge.as_mut()
            && bridge
                .publish_bgra_frame(imported.descriptor.clone(), &imported.bgra_pixels)
                .is_ok()
            && let Ok(pane_leased) = bridge.acquire_leased_cv_pixel_buffer(canonical_reader.clone())
        {
            let mirror_leased = if self.mirror_open {
                bridge
                    .acquire_leased_cv_pixel_buffer(PresentationId::new("gpui-mirror"))
                    .ok()
            } else {
                None
            };
            // Replacing the UI's `LeasedCvPixelBuffer` drops only the UI thread's clone of
            // `Arc<SurfaceLeaseGuard>`; in-flight GPU command buffers retain their clone via
            // `Surface::release(...)` until Metal finishes reading the previous frame!
            self.direct_pane_surface = Some(pane_leased);
            if mirror_leased.is_some() {
                self.mirror_lease_passes = self.mirror_lease_passes.saturating_add(1);
            }
            self.direct_mirror_surface = mirror_leased;

            let total_cpu = source_cpu.saturating_add(1); // WebDriver decode + IOSurface upload
            let e2e = EndToEndFrameTelemetry {
                mode: BrowserPresentationMode::DirectGpuiSurface,
                zero_copy: total_cpu == 0,
                source_width: source_w,
                source_height: source_h,
                presented_width: source_w,
                presented_height: source_h,
                source_import_cpu_copies: source_cpu,
                iosurface_upload_cpu_copies: 1,
                metal_composite_gpu_copies: 0,
                gpu_readback_cpu_copies: 0,
                render_image_upload_copies: 0,
                total_cpu_copies: total_cpu,
                total_gpu_copies: 0,
                bytes_transferred: source_bytes,
                generation,
            };
            self.last_telemetry = Some(FrameTransferTelemetry {
                cpu_copies: e2e.total_cpu_copies,
                gpu_copies: e2e.total_gpu_copies,
                bytes_transferred: e2e.bytes_transferred,
                decode_us: imported.descriptor.telemetry.decode_us,
            });
            self.end_to_end_telemetry = Some(e2e);
            self.sync_detached_snapshot();
            return true;
        }

        // Honest FallbackCpuRenderImage path (accounts for EVERY downstream copy).
        let mut iosurface_upload_cpu = 0u32;
        let mut metal_composite_gpu = 0u32;
        let mut gpu_readback_cpu = 0u32;
        let mut mirror_bgra: Option<(u32, u32, Vec<u8>)> = None;

        #[cfg(target_os = "macos")]
        let bgra_for_gpui: Option<(u32, u32, Vec<u8>)> =
            if let Some(bridge) = self.metal_bridge.as_mut() {
                let w = source_w.min(640);
                let h = source_h.min(360);
                if bridge
                    .publish_bgra_frame(imported.descriptor.clone(), &imported.bgra_pixels)
                    .is_ok()
                {
                    iosurface_upload_cpu = 1;
                    // Acquire independent mirror reader lease when mirror is open so pane + mirror
                    // never fake lease sharing with a single RenderImage toggle!
                    if self.mirror_open
                        && let Ok(mirror_out) = bridge.composite_leased_frame_on_gpu(
                            PresentationId::new("gpui-mirror"),
                            GpuCompositeRequest {
                                target_width: w.min(320),
                                target_height: h.min(180),
                                corner_radius_px: 6.0,
                                background_rgba: [0.09, 0.11, 0.14, 1.0],
                            },
                        )
                    {
                        self.mirror_lease_passes = self.mirror_lease_passes.saturating_add(1);
                        mirror_bgra = Some((
                            mirror_out.width,
                            mirror_out.height,
                            mirror_out.readback_bgra,
                        ));
                    }
                    if let Ok(gpu_out) = bridge.composite_leased_frame_on_gpu(
                        canonical_reader,
                        GpuCompositeRequest {
                            target_width: w,
                            target_height: h,
                            corner_radius_px: 8.0,
                            background_rgba: [0.09, 0.11, 0.14, 1.0],
                        },
                    ) {
                        metal_composite_gpu = 1;
                        gpu_readback_cpu = 1;
                        Some((gpu_out.width, gpu_out.height, gpu_out.readback_bgra))
                    } else {
                        Some((source_w, source_h, imported.bgra_pixels))
                    }
                } else {
                    Some((source_w, source_h, imported.bgra_pixels))
                }
            } else {
                Some((source_w, source_h, imported.bgra_pixels))
            };

        #[cfg(not(target_os = "macos"))]
        let bgra_for_gpui = Some((source_w, source_h, imported.bgra_pixels));

        if let Some((mw, mh, mpixels)) = mirror_bgra
            && let Some(mbuf) = image::RgbaImage::from_raw(mw, mh, mpixels)
        {
            self.mirror_frame = Some(Arc::new(RenderImage::new([image::Frame::new(mbuf)])));
        }

        if let Some((w, h, pixels)) = bgra_for_gpui
            && let Some(buf) = image::RgbaImage::from_raw(w, h, pixels)
        {
            let byte_count = (w as u64) * (h as u64) * 4;
            let render_img = RenderImage::new([image::Frame::new(buf)]);
            self.rendered_frame = Some(Arc::new(render_img));

            // Record truthful end-to-end telemetry AFTER downstream readback & RenderImage wrap!
            let render_upload_gpu = 1u32;
            let total_cpu = source_cpu
                .saturating_add(iosurface_upload_cpu)
                .saturating_add(gpu_readback_cpu);
            let total_gpu = metal_composite_gpu.saturating_add(render_upload_gpu);
            let e2e = EndToEndFrameTelemetry {
                mode: BrowserPresentationMode::FallbackCpuRenderImage,
                zero_copy: false,
                source_width: source_w,
                source_height: source_h,
                presented_width: w,
                presented_height: h,
                source_import_cpu_copies: source_cpu,
                iosurface_upload_cpu_copies: iosurface_upload_cpu,
                metal_composite_gpu_copies: metal_composite_gpu,
                gpu_readback_cpu_copies: gpu_readback_cpu,
                render_image_upload_copies: render_upload_gpu,
                total_cpu_copies: total_cpu,
                total_gpu_copies: total_gpu,
                bytes_transferred: source_bytes.saturating_add(byte_count),
                generation,
            };
            self.last_telemetry = Some(FrameTransferTelemetry {
                cpu_copies: e2e.total_cpu_copies,
                gpu_copies: e2e.total_gpu_copies,
                bytes_transferred: e2e.bytes_transferred,
                decode_us: imported.descriptor.telemetry.decode_us,
            });
            self.end_to_end_telemetry = Some(e2e);
            self.sync_detached_snapshot();
            return true;
        }
        false
    }

    /// Publish a true zero-copy [`platinum_ladybird::PresentedHubFrame`] directly from
    /// `ladybird-hub` into `MetalIosurfaceBridge` and mount its [`platinum_ladybird::LeasedCvPixelBuffer`]
    /// (`presented_size_px` excluding resize slack + `Send + Sync` RAII `SurfaceLeaseGuard`)
    /// with **0 CPU copies and 0 GPU copies** (`LB-C1`, `GPU-AT-03`).
    #[cfg(target_os = "macos")]
    pub fn present_zero_copy_hub_frame(
        &mut self,
        presented: platinum_ladybird::PresentedHubFrame,
        cx: &mut Context<Self>,
    ) -> Result<bool, platinum_ladybird::SurfaceBridgeError> {
        use platinum_core::browser::{
            AlphaMode, ColorSpace, FrameOrientation, FrameSurfaceDescriptor, PixelFormat,
            ProducerState,
        };

        let Some(bridge) = self.metal_bridge.as_mut() else {
            return Err(platinum_ladybird::SurfaceBridgeError::NativeGpu(
                "MetalIosurfaceBridge unavailable".into(),
            ));
        };
        let generation = FrameGeneration {
            view_generation: self.view_generation,
            process_generation: self.process_generation,
            resize_generation: self.resize_generation,
            frame_seq: self.next_frame_seq.fetch_add(1, Ordering::AcqRel),
        };
        let presented_w = presented.width;
        let presented_h = presented.height;
        let descriptor = FrameSurfaceDescriptor {
            page_id: self.cobrowse.page_id.clone(),
            format: PixelFormat::Bgra8Premultiplied,
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            physical_width: presented_w,
            physical_height: presented_h,
            device_scale: presented.device_pixel_ratio as f32,
            generation,
            producer_state: ProducerState::Ready,
            telemetry: FrameTransferTelemetry {
                cpu_copies: 0,
                gpu_copies: 0,
                bytes_transferred: 0,
                decode_us: 0,
            },
        };
        let _slot = bridge.publish_zero_copy_hub_frame(descriptor, presented)?;
        let canonical_reader = if self.detached {
            PresentationId::new("gpui-detached")
        } else {
            PresentationId::new("gpui-pane")
        };
        let pane_leased = bridge.acquire_leased_cv_pixel_buffer(canonical_reader)?;
        let mirror_leased = if self.mirror_open {
            bridge
                .acquire_leased_cv_pixel_buffer(PresentationId::new("gpui-mirror"))
                .ok()
        } else {
            None
        };
        self.presentation_mode = BrowserPresentationMode::DirectGpuiSurface;
        self.direct_pane_surface = Some(pane_leased);
        if mirror_leased.is_some() {
            self.mirror_lease_passes = self.mirror_lease_passes.saturating_add(1);
        }
        self.direct_mirror_surface = mirror_leased;
        let e2e = EndToEndFrameTelemetry {
            mode: BrowserPresentationMode::DirectGpuiSurface,
            zero_copy: true,
            source_width: presented_w,
            source_height: presented_h,
            presented_width: presented_w,
            presented_height: presented_h,
            source_import_cpu_copies: 0,
            iosurface_upload_cpu_copies: 0,
            metal_composite_gpu_copies: 0,
            gpu_readback_cpu_copies: 0,
            render_image_upload_copies: 0,
            total_cpu_copies: 0,
            total_gpu_copies: 0,
            bytes_transferred: 0,
            generation,
        };
        self.last_telemetry = Some(FrameTransferTelemetry {
            cpu_copies: 0,
            gpu_copies: 0,
            bytes_transferred: 0,
            decode_us: 0,
        });
        self.end_to_end_telemetry = Some(e2e);
        self.sync_detached_snapshot();
        cx.notify();
        Ok(true)
    }

    /// Query W3C accessibility from live Ladybird (`TR-PTL-10`).
    pub fn inspect_accessibility(
        &mut self,
        css: &str,
        cx: &mut Context<Self>,
    ) -> Result<AccessibilitySnapshot, LadybirdDriverError> {
        let sup_arc = self.supervisor.clone();
        let snap = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            let sup = guard.as_mut().ok_or_else(|| {
                LadybirdDriverError::ProcessCrashed("Ladybird not running".into())
            })?;
            sup.query_accessibility(css).await
        })?;
        self.a11y_snapshot = Some(snap.clone());
        cx.notify();
        Ok(snap)
    }

    /// Forward human input to live Ladybird, immediately claiming the human
    /// `InputLease` and advancing `ControlGeneration` (`TR-PTL-11`).
    pub fn send_human_input(
        &mut self,
        event: BrowserInputEvent,
        cx: &mut Context<Self>,
    ) -> Result<String, LadybirdDriverError> {
        let pres = if self.detached {
            PresentationId::new("gpui-detached")
        } else {
            PresentationId::new("gpui-pane")
        };
        self.cobrowse.human_input_interrupt(pres, 2_000);
        let sup_arc = self.supervisor.clone();
        let out = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            let sup = guard.as_mut().ok_or_else(|| {
                LadybirdDriverError::ProcessCrashed("Ladybird not running".into())
            })?;
            sup.send_input(event).await
        })?;
        let _ = self.request_async_frame_refresh(cx);
        cx.notify();
        Ok(out)
    }

    /// Execute a telegraphed, fence-revalidated safe agent action on Ladybird (`PTL-AT-05`).
    pub fn agent_observe_telegraph_and_click(
        &mut self,
        css: &str,
        summary: &str,
        requires_approval: bool,
        cx: &mut Context<Self>,
    ) -> Result<ActionReceipt, DispatchRefusal> {
        let fence = self.cobrowse.observe_fresh();
        let intent_id = RequestId::new(format!("lb-act-{}", self.cobrowse.receipts.len() + 1));
        let intent = TelegraphedIntent {
            intent_id: intent_id.clone(),
            agent_id: self.theo.agent_id.clone(),
            page_id: self.cobrowse.page_id.clone(),
            target: TargetDescriptor {
                target_id: css.to_string(),
                role: self
                    .a11y_snapshot
                    .as_ref()
                    .map_or_else(|| "button".into(), |s| s.role.clone()),
                label: self
                    .a11y_snapshot
                    .as_ref()
                    .map_or_else(|| summary.into(), |s| s.label.clone()),
                selector: ContentSelector::DomSelector {
                    css: css.to_string(),
                    text_offset: None,
                },
                bounding_box: None,
            },
            present_tense_summary: summary.to_string(),
            requires_approval,
            fence,
            created_at_ms: 2_100,
        };
        self.cobrowse.telegraph_intent(intent);
        self.cobrowse.begin_agent_dispatch(&intent_id, 2_110)?;

        let sup_arc = self.supervisor.clone();
        let click_res = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            if let Some(sup) = guard.as_mut() {
                Some(
                    sup.send_input(BrowserInputEvent::ClickSelector {
                        css: css.to_string(),
                    })
                    .await,
                )
            } else {
                None
            }
        });
        let outcome = match click_res {
            Some(Ok(_)) => {
                let _ = self.request_async_frame_refresh(cx);
                (ReceiptOutcome::Succeeded, format!("Completed: {summary}"))
            }
            Some(Err(err)) => (ReceiptOutcome::Failed, err.to_string()),
            None => (
                ReceiptOutcome::Failed,
                "Ladybird session unavailable".into(),
            ),
        };

        let receipt = self
            .cobrowse
            .finish_in_flight_effect(&intent_id, outcome.0, outcome.1, None, 2_120)
            .expect("in-flight effect settled");
        cx.notify();
        Ok(receipt)
    }

    /// Execute a JS probe against the live Ladybird page (used for continuity verification).
    pub fn eval_live_page_js(&mut self, script: &str) -> Result<String, LadybirdDriverError> {
        let sup_arc = self.supervisor.clone();
        self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            let sup = guard.as_mut().ok_or_else(|| {
                LadybirdDriverError::ProcessCrashed("Ladybird not running".into())
            })?;
            sup.execute_js(script, vec![]).await
        })
    }

    /// Capture live Ladybird selection + provenance and ingest into canonical
    /// Theorem `/api/resources/v1/keep` (`PTL-AT-06`). Refuses to fake success on
    /// denial (403) or disconnect!
    pub fn keep_selection_to_theorem(
        &mut self,
        fallback_css: &str,
        cx: &mut Context<Self>,
    ) -> Result<KeepIngestionReceipt, TheoremOwnerError> {
        let sup_arc = self.supervisor.clone();
        let provenance = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            let sup = guard.as_mut().ok_or_else(|| {
                TheoremOwnerError::Disconnected("No live Ladybird page to capture".into())
            })?;
            sup.capture_keep_provenance(fallback_css, 3_000)
                .await
                .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))
        })?;

        let Some(client) = self.resources_client.clone() else {
            return Err(TheoremOwnerError::Disconnected(
                "No canonical Theorem owner configured".into(),
            ));
        };

        match self
            .rt
            .block_on(client.keep_browser_provenance(&provenance))
        {
            Ok(receipt) => {
                self.shared_object = Some(receipt.object.clone());
                self.theo
                    .bound_resources
                    .push(receipt.object.resource_ref.clone());
                self.cobrowse.push_receipt(ActionReceipt {
                    receipt_id: receipt.receipt_id.clone(),
                    summary: format!("Kept \"{}\"", receipt.object.title),
                    detail: format!(
                        "Canonical resource {} (rev {}) verified on Theorem owner.",
                        receipt.object.resource_ref,
                        receipt.object.revision.value()
                    ),
                    outcome: ReceiptOutcome::Succeeded,
                    resource_ref: Some(receipt.object.resource_ref.clone()),
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: 3_010,
                });
                self.status_notice = Some(format!(
                    "Kept to canonical resource {}",
                    receipt.object.resource_ref
                ));
                self.sync_rune_companion_if_connected();
                cx.notify();
                Ok(receipt)
            }
            Err(err) => {
                let outcome = match err {
                    TheoremOwnerError::Forbidden(_) | TheoremOwnerError::Unauthorized => {
                        ReceiptOutcome::Denied
                    }
                    _ => ReceiptOutcome::Uncertain,
                };
                self.cobrowse.push_receipt(ActionReceipt {
                    receipt_id: RequestId::new("keep-failed"),
                    summary: "Keep did not complete".into(),
                    detail: err.to_string(),
                    outcome,
                    resource_ref: None,
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: 3_010,
                });
                self.status_notice = Some(format!("Keep refused/failed: {err}"));
                cx.notify();
                Err(err)
            }
        }
    }

    /// Author or hot-revise a functional Theo instrument at runtime without rebuild (`PTL-AT-07`).
    pub fn load_authored_form(
        &mut self,
        program_id: ProgramId,
        source: &str,
        capabilities: BTreeSet<ProgramCapability>,
        bound_resources: Vec<ResourceRef>,
        cx: &mut Context<Self>,
    ) -> Result<InstrumentProjection, FormRuntimeError> {
        let proj = self.theo.forms.author_or_revise(
            program_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Loaded runtime functional instrument",
            source,
            capabilities,
            bound_resources,
            4_000,
        )?;
        self.theo.active_form_id = Some(program_id);
        self.sync_rune_companion_if_connected();
        cx.notify();
        Ok(proj)
    }

    /// Manipulate a control on the currently active authored functional instrument
    /// and execute any resulting capability-gated Theorem owner operation (`PTL-AT-07`, `PTL-AT-12`).
    pub fn apply_authored_control(
        &mut self,
        program_id: ProgramId,
        control_id: &str,
        value: FormControlValue,
        cx: &mut Context<Self>,
    ) -> Result<(InstrumentProjection, Vec<HostCommand>), FormRuntimeError> {
        let current = self
            .theo
            .forms
            .projection(&program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(program_id.clone()))?;
        let (proj, cmds) = self.theo.forms.dispatch_control(CallbackEnvelope {
            program_id,
            revision: current.revision,
            runtime_id: current.runtime_id,
            epoch: current.epoch,
            control_id: control_id.to_string(),
            value,
            at_ms: 4_100.0,
        })?;

        for cmd in &cmds {
            if let HostCommand::InvokeOwner(op) = cmd {
                self.execute_authored_owner_operation(op);
            }
        }
        cx.notify();
        Ok((proj, cmds))
    }

    fn execute_authored_owner_operation(&mut self, op: &AuthoredOperationRequest) {
        let Some(client) = self.resources_client.clone() else {
            return;
        };
        match op {
            AuthoredOperationRequest::UpdateBoundObject {
                request_id,
                summary,
                body,
                parameters,
                ..
            } => {
                if let Some(obj) = self.shared_object.clone() {
                    match self.rt.block_on(client.update_object(
                        &obj.object_id,
                        obj.revision,
                        body,
                        parameters.clone(),
                    )) {
                        Ok(updated) => {
                            self.shared_object = Some(updated.clone());
                            self.cobrowse.push_receipt(ActionReceipt {
                                receipt_id: request_id.clone(),
                                summary: summary.clone(),
                                detail: format!(
                                    "Saved canonical object {} at revision {}.",
                                    updated.resource_ref,
                                    updated.revision.value()
                                ),
                                outcome: ReceiptOutcome::Succeeded,
                                resource_ref: Some(updated.resource_ref),
                                atomic_effect_completed_after_takeover: false,
                                expanded: false,
                                recorded_at_ms: 4_200,
                            });
                        }
                        Err(err) => {
                            self.cobrowse.push_receipt(ActionReceipt {
                                receipt_id: request_id.clone(),
                                summary: "Object save failed".into(),
                                detail: err.to_string(),
                                outcome: ReceiptOutcome::Failed,
                                resource_ref: Some(obj.resource_ref),
                                atomic_effect_completed_after_takeover: false,
                                expanded: false,
                                recorded_at_ms: 4_200,
                            });
                        }
                    }
                }
            }
            AuthoredOperationRequest::PostXanaduFinding {
                request_id,
                resource_ref,
                body,
            } => {
                let finding = XanaduFinding {
                    annotation_id: format!("ann-{}", self.xanadu_findings.len() + 1),
                    thread_id: ThreadId::new("thread-active"),
                    author_agent: self.theo.agent_id.clone(),
                    author_label: "Theo".into(),
                    pointer: XanaduPointer {
                        pointer_id: format!("ptr-{}", self.xanadu_findings.len() + 1),
                        resource_ref: resource_ref.clone(),
                        pinned_revision: self
                            .shared_object
                            .as_ref()
                            .map_or(ObjectRevision(1), |o| o.revision),
                        selector: ContentSelector::TextQuote {
                            exact: body.chars().take(60).collect(),
                            prefix: None,
                            suffix: None,
                        },
                        page_id: Some(self.cobrowse.page_id.clone()),
                        page_generation: Some(self.cobrowse.current_nav_gen),
                        resolution_status: XanaduResolutionStatus::Resolved,
                        excerpt: body.chars().take(80).collect(),
                    },
                    body: body.clone(),
                    placement: "margin".into(),
                    created_at_ms: 4_250,
                };
                if let Ok(saved) = self.rt.block_on(client.post_xanadu_finding(&finding)) {
                    self.xanadu_findings.push(saved);
                    self.cobrowse.push_receipt(ActionReceipt {
                        receipt_id: request_id.clone(),
                        summary: "Posted Xanadu finding".into(),
                        detail: "Attributed finding attached in margin without locking composer."
                            .into(),
                        outcome: ReceiptOutcome::Succeeded,
                        resource_ref: Some(resource_ref.clone()),
                        atomic_effect_completed_after_takeover: false,
                        expanded: false,
                        recorded_at_ms: 4_250,
                    });
                }
            }
            AuthoredOperationRequest::RequestResponsibility {
                request_id,
                subject_resource,
                title,
            } => {
                let rev = self
                    .shared_object
                    .as_ref()
                    .map_or(ObjectRevision(1), |o| o.revision);
                let resp = MaintainedResponsibility {
                    responsibility_id: ResponsibilityId::new(format!(
                        "resp-{}",
                        self.responsibilities.len() + 1
                    )),
                    agent_id: self.theo.agent_id.clone(),
                    subject_resource: subject_resource.clone(),
                    title: title.clone(),
                    lifecycle_generation: 1,
                    status: ResponsibilityStatus::Current,
                    current_revision: ObjectRevision(1),
                    watched_sources: BTreeMap::from([(subject_resource.clone(), rev)]),
                    last_receipt: None,
                };
                if let Ok(created) = self.rt.block_on(client.create_responsibility(&resp)) {
                    self.theo.quiet.accept_responsibility(
                        created.responsibility_id.as_str(),
                        self.theo.agent_id.clone(),
                        title.clone(),
                    );
                    self.responsibilities.push(created);
                    self.cobrowse.push_receipt(ActionReceipt {
                        receipt_id: request_id.clone(),
                        summary: format!("Responsibility active: {title}"),
                        detail: "Canonical maintained responsibility registered on Theorem owner."
                            .into(),
                        outcome: ReceiptOutcome::Succeeded,
                        resource_ref: Some(subject_resource.clone()),
                        atomic_effect_completed_after_takeover: false,
                        expanded: false,
                        recorded_at_ms: 4_300,
                    });
                }
            }
            AuthoredOperationRequest::ObservePage { .. } => {}
        }
    }

    /// Move the SAME live Ladybird page between docked pane and a REAL detached native
    /// GPUI window (`DetachedBrowserWindow`) without reloading or losing DOM/JS/form state
    /// (`PTL-AT-11`, `TR-PTL-13`).
    pub fn move_page_pane_detached(
        &mut self,
        detached: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), BrowserContinuityError> {
        let page_id = self.cobrowse.page_id.clone();
        let (target_pres, target_role) = if detached {
            (
                PresentationId::new("gpui-detached"),
                PagePresentationRole::CanonicalDetached,
            )
        } else {
            (
                PresentationId::new("gpui-pane"),
                PagePresentationRole::CanonicalPane,
            )
        };
        self.continuity
            .move_canonical_presentation(&page_id, target_pres, target_role)?;
        self.detached = detached;
        self.view_generation = ViewGeneration(self.view_generation.0.saturating_add(1));
        self.sync_detached_snapshot();

        if detached {
            if self.detached_window.is_none() {
                let parent = cx.entity();
                let parent_close = parent.clone();
                let snapshot = self.detached_snapshot.clone();
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(680.0)),
                    ))),
                    ..Default::default()
                };
                if let Ok((handle, _view)) =
                    gpui_kit::open_window(options, cx, move |window, cx| {
                        let close_parent = parent_close.clone();
                        window.on_window_should_close(cx, move |_window, cx| {
                            close_parent.update(cx, |view, cx| {
                                view.detached_window = None;
                                if view.detached {
                                    let _ = view.move_page_pane_detached(false, cx);
                                }
                            });
                            true
                        });
                        cx.new(|cx| {
                            DetachedBrowserWindow::new(parent.clone(), snapshot.clone(), cx)
                        })
                    })
                {
                    self.detached_window = Some(handle);
                }
            }
        } else if let Some(handle) = self.detached_window.take() {
            let _ = cx.update_window(handle, |_, window, _| {
                window.remove_window();
            });
        }
        cx.notify();
        Ok(())
    }

    /// Attach or detach a read-only visual mirror sharing the same live page (`PTL-AT-11`).
    /// Opening attaches `"gpui-mirror"` in [`BrowserContinuityRegistry`] and runs an
    /// independent mirror reader lease pass; closing cleanly calls `detach_mirror`,
    /// releases any active direct mirror surface lease, and clears `mirror_frame`.
    pub fn toggle_read_only_mirror(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), BrowserContinuityError> {
        let page_id = self.cobrowse.page_id.clone();
        let mirror_id = PresentationId::new("gpui-mirror");
        if !self.mirror_open {
            self.continuity.attach_mirror(&page_id, mirror_id)?;
            self.mirror_open = true;
            // Acquire an independent mirror reader lease immediately when a live page is active.
            let _ = self.refresh_live_frame_locked();
        } else {
            let _ = self.continuity.detach_mirror(&page_id, &mirror_id)?;
            self.mirror_open = false;
            self.mirror_frame = None;
            #[cfg(target_os = "macos")]
            {
                // Drop UI thread's mirror `Arc<SurfaceLeaseGuard>` clone; any in-flight GPU
                // command buffer releases the reader lease when sampling completes.
                self.direct_mirror_surface = None;
            }
        }
        cx.notify();
        Ok(())
    }

    /// Checkpoint an unsaved local object draft so collapse/reopen/restart retains it explicitly (`PTL-AT-12`).
    pub fn checkpoint_unsaved_draft(&mut self, body: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(obj) = &self.shared_object {
            self.unsaved_draft = Some(SharedDraftCheckpoint {
                resource_ref: obj.resource_ref.clone(),
                base_revision: obj.revision,
                presentation_id: PresentationId::new("gpui-companion"),
                unsaved_body: body.into(),
                updated_at_ms: 5_000,
            });
            cx.notify();
        }
    }

    /// Explicitly adopt the retained unsaved draft onto the canonical Theorem object (`PTL-AT-12`).
    pub fn adopt_unsaved_draft(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<DraftAdoptionOutcome, TheoremOwnerError> {
        let Some(draft) = self.unsaved_draft.clone() else {
            return Err(TheoremOwnerError::NotFound("no unsaved draft".into()));
        };
        let Some(obj) = self.shared_object.clone() else {
            return Err(TheoremOwnerError::NotFound("no bound object".into()));
        };
        let Some(client) = self.resources_client.clone() else {
            return Err(TheoremOwnerError::Disconnected("no Theorem owner".into()));
        };
        let latest = self.rt.block_on(client.get_object(&obj.object_id))?;
        let outcome = draft.evaluate_adoption(latest.revision);
        if let DraftAdoptionOutcome::ReadyToPublish {
            expected_revision,
            body,
            ..
        } = &outcome
        {
            let saved = self.rt.block_on(client.update_object(
                &obj.object_id,
                *expected_revision,
                body,
                json!({ "adopted_from_checkpoint": true }),
            ))?;
            self.shared_object = Some(saved);
            self.unsaved_draft = None;
        }
        cx.notify();
        Ok(outcome)
    }

    /// Refresh canonical responsibilities & shared object directly from Theorem owner
    /// (surfaces updates published while all views were closed — `PTL-AT-16`, `PTL-AT-18`).
    pub fn sync_from_canonical_owner(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), TheoremOwnerError> {
        let Some(client) = self.resources_client.clone() else {
            return Ok(());
        };
        if let Some(obj) = self.shared_object.clone() {
            self.shared_object = Some(self.rt.block_on(client.get_object(&obj.object_id))?);
        }
        self.responsibilities = self.rt.block_on(client.list_responsibilities())?;
        self.xanadu_findings = self
            .rt
            .block_on(client.list_xanadu_findings(&ThreadId::new("thread-active")))?;
        cx.notify();
        Ok(())
    }

    /// Persist accepted figure expression on canonical Theorem owner independent of model (`PTL-AT-13`).
    pub fn persist_expression_and_rebind_model(
        &mut self,
        expr: FigureExpressionRecord,
        new_model: ModelId,
        cx: &mut Context<Self>,
    ) -> Result<FigureExpressionRecord, TheoremOwnerError> {
        let Some(client) = self.resources_client.clone() else {
            return Err(TheoremOwnerError::Disconnected("no Theorem owner".into()));
        };
        let saved = self.rt.block_on(client.put_figure_expression(&expr))?;
        let _ = self.identities.apply_accepted_expression(saved.clone());
        let _ = self.identities.rebind_model(&self.theo.agent_id, new_model);
        cx.notify();
        Ok(saved)
    }

    /// Trigger real `SIGKILL` crash on live Ladybird child process for crash isolation tests (`PTL-AT-14`).
    pub fn simulate_browser_crash(&mut self, cx: &mut Context<Self>) {
        let sup_arc = self.supervisor.clone();
        self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            if let Some(sup) = guard.as_mut() {
                let _ = sup.force_kill_for_crash_test();
            }
        });
        self.release_direct_surface_leases();
        self.browser_crashed = true;
        self.sync_detached_snapshot();
        self.process_generation = ProcessGeneration(self.process_generation.0.saturating_add(1));
        let _ = self.continuity.mark_crashed(&self.cobrowse.page_id);
        self.cobrowse.on_process_restart();
        self.status_notice = Some(
            "Ladybird process terminated unexpectedly; workspace, Theorem objects, and drafts preserved."
                .into(),
        );
        cx.notify();
    }

    /// Relaunch Ladybird cleanly after a crash (`PTL-AT-14`).
    pub fn relaunch_browser(&mut self, cx: &mut Context<Self>) -> Result<(), LadybirdDriverError> {
        let sup_arc = self.supervisor.clone();
        let url_to_restore = self.page_url.clone();
        let relaunched_gen = self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            if let Some(sup) = guard.as_mut() {
                let relaunched = sup.relaunch().await?;
                if !url_to_restore.is_empty() {
                    let _ = sup.navigate(&url_to_restore).await?;
                }
                Ok::<_, LadybirdDriverError>(Some(relaunched.process_generation))
            } else {
                Ok(None)
            }
        })?;
        if let Some(proc_gen) = relaunched_gen {
            self.process_generation = proc_gen;
            self.cobrowse.current_process_gen = proc_gen;
            let _ = self.continuity.mark_relaunched(&self.cobrowse.page_id);
            self.browser_crashed = false;
            if !self.page_url.is_empty() {
                let _ = self.refresh_live_frame_locked();
            }
            self.status_notice = Some("Ladybird relaunched cleanly.".into());
            cx.notify();
        }
        Ok(())
    }

    /// Connect this mounted GPUI `PresenceBrowserView` to an opt-in standalone native
    /// `apps/theo-rune` companion process over a private `0700` authenticated Unix socket,
    /// sharing the exact canonical [`TheoParticipantSession`] identity without creating a
    /// second agent session (`TR-PTL-26`, `TR-PTL-27`).
    #[cfg(unix)]
    pub fn connect_standalone_rune_companion(
        &mut self,
        binary_path: Option<PathBuf>,
        runtime_root: &Path,
        daemon_mode: bool,
        cx: &mut Context<Self>,
    ) -> std::io::Result<RuneBridgeResponse> {
        let bin = binary_path
            .or_else(RuneCompanionManager::discover_binary)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Standalone theo-rune binary not found (build apps/theo-rune or set PLATINUM_THEO_RUNE_BIN)",
                )
            })?;
        if let Some(mut existing) = self.rune_companion.take() {
            existing.disconnect();
        }
        let mut mgr =
            RuneCompanionManager::launch_for_session(bin, runtime_root, daemon_mode, &self.theo)?;
        let state = mgr.query_state()?;
        self.rune_companion = Some(mgr);
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
        Ok(state)
    }

    /// Synchronize canonical Theo session state onto the connected standalone Rune
    /// companion whenever bound resources, active forms, or anchored pages change.
    pub fn sync_rune_companion_if_connected(&mut self) {
        #[cfg(unix)]
        if let Some(mgr) = self.rune_companion.as_mut()
            && mgr.is_connected()
        {
            let _ = mgr.sync_session(&self.theo);
        }
    }

    /// Push a validated, revision- and epoch-fenced `rune-psychoscript` hot reload to the
    /// live standalone Rune companion process. Preserves last-good revision on rejection.
    #[cfg(unix)]
    pub fn hot_reload_rune_companion(
        &mut self,
        program_id: &ProgramId,
        declared_capabilities: Vec<String>,
        source_js: &str,
        cx: &mut Context<Self>,
    ) -> std::io::Result<RuneBridgeResponse> {
        let mgr = self.rune_companion.as_mut().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Standalone Rune companion is not connected",
            )
        })?;
        let resp =
            mgr.hot_reload_instrument(&self.theo, program_id, declared_capabilities, source_js)?;
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
        Ok(resp)
    }

    /// Simulate an unexpected `SIGKILL` crash on the standalone Rune companion (for tests).
    pub fn simulate_rune_companion_crash(&mut self, cx: &mut Context<Self>) {
        if let Some(mgr) = self.rune_companion.as_mut() {
            mgr.simulate_crash_for_test();
        }
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
    }

    /// Detect a crashed standalone Rune companion, cleanly respawn it, and re-sync canonical
    /// session state under an advancing monotonic epoch without duplicating agent identity.
    #[cfg(unix)]
    pub fn recover_rune_companion_after_crash(
        &mut self,
        cx: &mut Context<Self>,
    ) -> std::io::Result<bool> {
        let mgr = self.rune_companion.as_mut().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Standalone Rune companion is not configured",
            )
        })?;
        let reconnected = mgr.ensure_alive_or_reconnect(&self.theo)?;
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
        Ok(reconnected)
    }

    /// Gracefully disconnect and shut down the standalone Rune companion process.
    pub fn disconnect_rune_companion(&mut self, cx: &mut Context<Self>) {
        #[cfg(unix)]
        if let Some(mut mgr) = self.rune_companion.take() {
            mgr.disconnect();
        }
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
    }

    /// Whether a live standalone Rune companion process is currently connected & acknowledged.
    #[must_use]
    pub fn rune_companion_connected(&self) -> bool {
        self.rune_companion
            .as_ref()
            .is_some_and(RuneCompanionManager::is_connected)
    }

    /// Connected standalone Rune companion PID, if alive.
    #[must_use]
    pub fn rune_companion_pid(&self) -> Option<u32> {
        self.rune_companion
            .as_ref()
            .and_then(RuneCompanionManager::connected_pid)
    }

    /// Last revision confirmed `Applied` by the standalone Rune companion VM.
    #[must_use]
    pub fn rune_companion_revision(&self) -> Option<u64> {
        self.rune_companion
            .as_ref()
            .map(RuneCompanionManager::installed_revision)
    }

    /// Current monotonic bridge epoch of the standalone Rune companion.
    #[must_use]
    pub fn rune_companion_epoch(&self) -> Option<u64> {
        self.rune_companion
            .as_ref()
            .map(RuneCompanionManager::epoch)
    }

    /// Honest single-line UI status label for the standalone Rune companion.
    #[must_use]
    pub fn rune_companion_status_label(&self) -> String {
        match self.rune_companion.as_ref() {
            Some(mgr) if mgr.is_connected() => format!(
                "Rune companion: connected (pid {}, rev {}, epoch {})",
                mgr.connected_pid().unwrap_or(0),
                mgr.installed_revision(),
                mgr.epoch(),
            ),
            Some(mgr) => format!(
                "Rune companion: disconnected ({})",
                mgr.last_error().unwrap_or("process exited")
            ),
            None => "Rune companion: disconnected".into(),
        }
    }

    /// Helper to exercise a closed-view source change & deterministic publication
    /// against the real Theorem HTTP owner (used by `PTL-AT-18` witness).
    pub fn simulate_closed_view_source_update(
        &mut self,
        resp_id: &ResponsibilityId,
        source_ref: &ResourceRef,
        new_rev: ObjectRevision,
        summary: &str,
    ) -> Result<(), TheoremOwnerError> {
        let Some(client) = self.resources_client.clone() else {
            return Err(TheoremOwnerError::Disconnected("no Theorem owner".into()));
        };
        let _ = self
            .rt
            .block_on(client.notify_responsibility_source_changed(resp_id, source_ref, new_rev))?;
        let basis = ResponsibilityInputBasis {
            watched_sources: BTreeMap::from([(source_ref.clone(), new_rev)]),
            responsibility_generation: 1,
            method_kind: ResponsibilityMethodKind::Deterministic,
            method_version: "dep-diff-v1".into(),
        };
        let _ = self.rt.block_on(client.publish_responsibility_update(
            resp_id,
            &RequestId::new(format!("pub-{}", new_rev.value())),
            &basis,
            summary,
        ))?;
        Ok(())
    }

    /// Access active controller for cross-view coordination.
    #[must_use]
    pub fn workbench_controller(&self) -> Entity<DesktopController> {
        self.controller.clone()
    }
}

impl Drop for PresenceBrowserView {
    fn drop(&mut self) {
        self.release_direct_surface_leases();
    }
}

impl Focusable for PresenceBrowserView {
    fn focus_handle(&self, _cx: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PresenceBrowserView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mode = self.cobrowse.mode;
        let control_gen = self.cobrowse.lease.control_generation.value();
        let active_telegraph = self.cobrowse.active_telegraph.clone();
        let receipts: Vec<ActionReceipt> = self
            .cobrowse
            .receipts
            .iter()
            .rev()
            .take(4)
            .cloned()
            .collect();
        let active_form = self
            .theo
            .active_form_id
            .as_ref()
            .and_then(|id| self.theo.forms.projection(id));
        let primary_activity = self.theo.primary_activity();
        let audio_active = self.theo.audio.active;
        let capture_active = self.theo.capture.active;
        let detached = self.detached;
        let mirror_open = self.mirror_open;
        let crashed = self.browser_crashed;
        let frame_img = self.rendered_frame.clone();
        let mirror_img = self.mirror_frame.clone();
        let mirror_passes = self.mirror_lease_passes;
        let e2e_caption = self
            .end_to_end_telemetry
            .as_ref()
            .map(EndToEndFrameTelemetry::summary_caption);
        #[cfg(target_os = "macos")]
        let direct_pane_leased = self.direct_pane_surface.clone();
        #[cfg(target_os = "macos")]
        let direct_mirror_leased = self.direct_mirror_surface.clone();
        let rune_status = self.rune_companion_status_label();
        let shared_object = self.shared_object.clone();
        let unsaved_draft = self.unsaved_draft.clone();
        let findings = self.xanadu_findings.clone();
        let responsibilities = self.responsibilities.clone();

        v_flex()
            .id("platinum-ladybird-presence-panel")
            .track_focus(&self.focus_handle)
            .w(rems(28.0))
            .min_w(rems(22.0))
            .h_full()
            .overflow_y_scroll()
            .bg(theme.background)
            .border_l_1()
            .border_color(theme.border)
            .p_3()
            .gap_3()
            // Top browser + co-browse bar (Watch / Pair / Drive + Gold Keep + Pane/Detached/Mirror)
            .child(
                v_flex()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(self.page_title.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.secondary)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(if detached { "Detached" } else { "Pane" }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("ptl-detach-btn")
                                            .xsmall()
                                            .ghost()
                                            .label(if detached { "Dock" } else { "Detach" })
                                            .accessibility_label(
                                                "Move live page between pane and detached view",
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let _ = this
                                                    .move_page_pane_detached(!this.detached, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("ptl-mirror-btn")
                                            .xsmall()
                                            .when(mirror_open, |b| b.secondary())
                                            .when(!mirror_open, |b| b.ghost())
                                            .label("Mirror")
                                            .accessibility_label("Toggle read-only mirror")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let _ = this.toggle_read_only_mirror(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("ptl-close-panel-btn")
                                            .xsmall()
                                            .ghost()
                                            .icon(IconName::Close)
                                            .accessibility_label("Collapse browser and Theo panel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_open(false, cx);
                                            })),
                                    ),
                            ),
                    )
                    // Watch / Pair / Drive segmented controls + Gold Keep button
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_1p5()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("ptl-cobrowse-watch")
                                            .xsmall()
                                            .when(mode == CoBrowseMode::AgentDrive, |b| {
                                                b.secondary()
                                            })
                                            .when(mode != CoBrowseMode::AgentDrive, |b| b.ghost())
                                            .label("Watch")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cobrowse.set_mode(
                                                    CoBrowseMode::AgentDrive,
                                                    Some((
                                                        this.theo.agent_id.clone(),
                                                        Some(RunId::new("run-live")),
                                                    )),
                                                    PresentationId::new("gpui-pane"),
                                                    2_500,
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ptl-cobrowse-pair")
                                            .xsmall()
                                            .when(mode == CoBrowseMode::Pair, |b| b.secondary())
                                            .when(mode != CoBrowseMode::Pair, |b| b.ghost())
                                            .label("Pair")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cobrowse.set_mode(
                                                    CoBrowseMode::Pair,
                                                    Some((
                                                        this.theo.agent_id.clone(),
                                                        Some(RunId::new("run-live")),
                                                    )),
                                                    PresentationId::new("gpui-pane"),
                                                    2_500,
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ptl-cobrowse-drive")
                                            .xsmall()
                                            .when(mode == CoBrowseMode::HumanDrive, |b| {
                                                b.secondary()
                                            })
                                            .when(mode != CoBrowseMode::HumanDrive, |b| b.ghost())
                                            .label("Drive")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cobrowse.human_input_interrupt(
                                                    PresentationId::new("gpui-pane"),
                                                    2_500,
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!("gen {control_gen}")),
                                    ),
                            )
                            // Gold Keep register (subtle semantic warning accent, no loud chrome)
                            .child(
                                Button::new("ptl-keep-btn")
                                    .xsmall()
                                    .warning()
                                    .label("Keep")
                                    .accessibility_label("Keep selected passage into Theorem")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = this.keep_selection_to_theorem("#passage", cx);
                                    })),
                            ),
                    ),
            )
            // Real Ladybird viewport (or crash recovery notice)
            .child(
                v_flex()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if crashed { theme.danger } else { theme.border })
                    .bg(theme.secondary)
                    .p_2()
                    .when(crashed, |box_el| {
                        box_el.child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.danger)
                                        .child("Ladybird stopped. Workspace & drafts preserved."),
                                )
                                .child(
                                    Button::new("ptl-relaunch-btn")
                                        .xsmall()
                                        .danger()
                                        .label("Relaunch")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let _ = this.relaunch_browser(cx);
                                        })),
                                ),
                        )
                    })
                    .when(!crashed, |box_el| {
                        box_el
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(if self.page_url.is_empty() {
                                        "Ready for Ladybird page".to_string()
                                    } else {
                                        self.page_url.clone()
                                    }),
                            )
                            .when(detached, |el| {
                                el.child(
                                    div()
                                        .id("ptl-ladybird-detached-placeholder")
                                        .w_full()
                                        .p_3()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(theme.border)
                                        .bg(theme.background)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(
                                            "Live page moved to detached native window (single canonical viewport owner)",
                                        ),
                                )
                            })
                            .when(!detached, |el| {
                                #[cfg(target_os = "macos")]
                                if let Some(leased) = direct_pane_leased.clone() {
                                    return el.child(
                                        div()
                                            .id("ptl-ladybird-viewport")
                                            .w_full()
                                            .h(px(176.0))
                                            .rounded_sm()
                                            .overflow_hidden()
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(build_direct_gpui_surface(
                                                &leased,
                                                ObjectFit::Contain,
                                            )),
                                    );
                                }
                                el.when_some(frame_img.clone(), |inner, rimg| {
                                    inner.child(
                                        div()
                                            .id("ptl-ladybird-viewport")
                                            .w_full()
                                            .h(px(176.0))
                                            .rounded_sm()
                                            .overflow_hidden()
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(
                                                img(rimg)
                                                    .w_full()
                                                    .h_full()
                                                    .object_fit(ObjectFit::Contain),
                                            ),
                                    )
                                })
                            })
                            .when_some(e2e_caption, |el, caption| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(caption),
                                )
                            })
                    })
                    // Read-only mirror strip (independent gpui-mirror reader lease, zero resize authority)
                    .when(mirror_open, |box_el| {
                        box_el.child(
                            v_flex()
                                .mt_1()
                                .pt_1()
                                .border_t_1()
                                .border_color(theme.border)
                                .gap_1()
                                .child(div().text_xs().text_color(theme.muted_foreground).child(
                                    format!(
                                        "Read-only mirror (independent gpui-mirror lease · {mirror_passes} passes, resize disabled)"
                                    ),
                                ))
                                .map(|el| {
                                    #[cfg(target_os = "macos")]
                                    if let Some(leased) = direct_mirror_leased.clone() {
                                        return el.child(
                                            div()
                                                .id("ptl-ladybird-mirror")
                                                .w_full()
                                                .h(px(72.0))
                                                .rounded_sm()
                                                .overflow_hidden()
                                                .border_1()
                                                .border_color(theme.border)
                                                .child(build_direct_gpui_surface(
                                                    &leased,
                                                    ObjectFit::Contain,
                                                )),
                                        );
                                    }
                                    el.when_some(mirror_img, |inner, rimg| {
                                        inner.child(
                                            div()
                                                .id("ptl-ladybird-mirror")
                                                .w_full()
                                                .h(px(72.0))
                                                .rounded_sm()
                                                .overflow_hidden()
                                                .border_1()
                                                .border_color(theme.border)
                                                .child(
                                                    img(rimg)
                                                        .w_full()
                                                        .h_full()
                                                        .object_fit(ObjectFit::Contain),
                                                ),
                                        )
                                    })
                                }),
                        )
                    }),
            )
            // Scoped oxblood decision register for pending telegraphed intent
            .when_some(active_telegraph, |root, intent| {
                let intent_id_ok = intent.intent_id.clone();
                let intent_id_deny = intent.intent_id.clone();
                root.child(
                    v_flex()
                        .gap_1p5()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.danger)
                        .bg(theme.secondary)
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.foreground)
                                .child(format!(
                                    "Theo intends: {} ({})",
                                    intent.present_tense_summary, intent.target.label
                                )),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .when(intent.requires_approval, |row| {
                                    row.child(
                                        Button::new("ptl-approve-intent")
                                            .xsmall()
                                            .danger()
                                            .label("Approve")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.cobrowse.decide_approval(
                                                    intent_id_ok.clone(),
                                                    true,
                                                    2_600,
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ptl-decline-intent")
                                            .xsmall()
                                            .ghost()
                                            .label("Decline")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.cobrowse.decide_approval(
                                                    intent_id_deny.clone(),
                                                    false,
                                                    2_600,
                                                );
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("ptl-takeover-btn")
                                        .xsmall()
                                        .outline()
                                        .label("Take Over")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cobrowse.human_input_interrupt(
                                                PresentationId::new("gpui-pane"),
                                                2_650,
                                            );
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            // Anchored Theo continuing participant + overlapping activities + dynamic authored form
            .child(
                v_flex()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(format!("Theo · {}", self.theo.agent_id)),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                match primary_activity {
                                    Some((act, form)) => format!("{form} ({act})"),
                                    None => format!("{:?}", self.theo.quiet.posture),
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("ptl-rune-companion-status")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(rune_status),
                    )
                    .when(audio_active || capture_active, |box_el| {
                        box_el.child(
                            h_flex()
                                .gap_1p5()
                                .when(audio_active, |r| {
                                    r.child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.background)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(match self.theo.audio.capability {
                                                HardwareCapabilityStatus::Unmetered { .. } => {
                                                    "Boombox active (unmetered)"
                                                }
                                                _ => "Boombox active",
                                            }),
                                    )
                                })
                                .when(capture_active, |r| {
                                    r.child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.background)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Capture active"),
                                    )
                                }),
                        )
                    })
                    // Dynamically rendered authored functional form (absent from any compiled enum!)
                    .when_some(active_form, |box_el, proj| {
                        let pid = proj.program_id.clone();
                        box_el.child(
                            v_flex()
                                .pt_1()
                                .border_t_1()
                                .border_color(theme.border)
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child(proj.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("rev {}", proj.revision.value())),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(proj.subtitle.clone()),
                                )
                                .children(proj.controls.into_iter().map(|ctrl| {
                                    match ctrl {
                                        FormControlSpec::Select {
                                            control_id,
                                            label,
                                            selected,
                                            ..
                                        } => div()
                                            .id(SharedString::from(format!(
                                                "ptl-form-ctrl-{control_id}"
                                            )))
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!("{label}: {selected}"))
                                            .into_any_element(),
                                        FormControlSpec::Slider {
                                            control_id,
                                            label,
                                            value,
                                            ..
                                        } => div()
                                            .id(SharedString::from(format!(
                                                "ptl-form-ctrl-{control_id}"
                                            )))
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!("{label}: {value:.2}"))
                                            .into_any_element(),
                                        FormControlSpec::TextNote {
                                            control_id,
                                            label,
                                            text,
                                        } => v_flex()
                                            .id(SharedString::from(format!(
                                                "ptl-form-ctrl-{control_id}"
                                            )))
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(label),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.foreground)
                                                    .child(text),
                                            )
                                            .into_any_element(),
                                        FormControlSpec::Toggle {
                                            control_id,
                                            label,
                                            value,
                                        } => div()
                                            .id(SharedString::from(format!(
                                                "ptl-form-ctrl-{control_id}"
                                            )))
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!(
                                                "{label}: {}",
                                                if value { "On" } else { "Off" }
                                            ))
                                            .into_any_element(),
                                        FormControlSpec::ActionButton {
                                            control_id, label, ..
                                        } => {
                                            let pid_click = pid.clone();
                                            let cid_click = control_id.clone();
                                            Button::new(SharedString::from(format!(
                                                "ptl-form-btn-{control_id}"
                                            )))
                                            .xsmall()
                                            .outline()
                                            .label(label)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = this.apply_authored_control(
                                                    pid_click.clone(),
                                                    &cid_click,
                                                    FormControlValue::Trigger,
                                                    cx,
                                                );
                                            }))
                                            .into_any_element()
                                        }
                                    }
                                })),
                        )
                    }),
            )
            // Canonical shared Theorem object + explicit unsaved draft recovery
            .when_some(shared_object, |root, obj| {
                root.child(
                    v_flex()
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .child(format!("Shared Object · {}", obj.title)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("rev {}", obj.revision.value())),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(obj.body),
                        )
                        .when_some(unsaved_draft, |el, draft| {
                            el.child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .pt_1()
                                    .child(div().text_xs().text_color(theme.warning).child(
                                        format!(
                                            "Unsaved draft (base rev {})",
                                            draft.base_revision.value()
                                        ),
                                    ))
                                    .child(
                                        Button::new("ptl-adopt-draft-btn")
                                            .xsmall()
                                            .outline()
                                            .label("Adopt Draft")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let _ = this.adopt_unsaved_draft(cx);
                                            })),
                                    ),
                            )
                        }),
                )
            })
            // Xanadu concurrent margin findings
            .when(!findings.is_empty(), |root| {
                root.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.muted_foreground)
                                .child("Xanadu Findings"),
                        )
                        .children(findings.into_iter().map(|f| {
                            v_flex()
                                .id(SharedString::from(format!(
                                    "ptl-finding-{}",
                                    f.annotation_id
                                )))
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .child(format!(
                                            "{} · {:?} (rev {})",
                                            f.author_label,
                                            f.pointer.resolution_status,
                                            f.pointer.pinned_revision.value()
                                        )),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(f.body),
                                )
                        })),
                )
            })
            // Canonical Maintained Responsibilities
            .when(!responsibilities.is_empty(), |root| {
                root.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.muted_foreground)
                                .child("Maintained Responsibilities"),
                        )
                        .children(responsibilities.into_iter().map(|r| {
                            let summary = r
                                .last_receipt
                                .as_ref()
                                .map(|rcpt| rcpt.summary.clone())
                                .unwrap_or_else(|| "Watching bound sources".into());
                            v_flex()
                                .id(SharedString::from(format!(
                                    "ptl-resp-{}",
                                    r.responsibility_id.as_str()
                                )))
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child(r.title),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .border_1()
                                                .border_color(theme.border)
                                                .bg(theme.secondary)
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{:?}", r.status)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(summary),
                                )
                        })),
                )
            })
            // Collapsed / expandable human-readable receipts (ZERO raw JSON!)
            .when(!receipts.is_empty(), |root| {
                root.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.muted_foreground)
                                .child("Receipts"),
                        )
                        .children(receipts.into_iter().map(|r| {
                            let rid = r.receipt_id.clone();
                            v_flex()
                                .id(SharedString::from(format!("ptl-receipt-{}", r.receipt_id)))
                                .p_1p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(theme.border)
                                .gap_0p5()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ptl-receipt-toggle-{}",
                                        r.receipt_id
                                    )))
                                    .xsmall()
                                    .ghost()
                                    .justify_start()
                                    .label(format!("{} · {:?}", r.summary, r.outcome))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.cobrowse.toggle_receipt_expanded(&rid);
                                        cx.notify();
                                    })),
                                )
                                .when(r.expanded, |box_el| {
                                    box_el.child(
                                        div()
                                            .px_2()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(r.detail),
                                    )
                                })
                        })),
                )
            })
    }
}
