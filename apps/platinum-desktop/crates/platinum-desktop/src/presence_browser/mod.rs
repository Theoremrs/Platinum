//! Opt-in GPUI Kit `0.12.0` Ladybird browser + anchored programmable Theo
//! presence panel (`SPEC-PLATINUM-THEO-LADYBIRD-1.0`, Slices A–D).
//!
//! Compiled ONLY when the `ladybird-presence` feature is enabled so default
//! `platinum-desktop` builds stay 100% browser-free (`TR-PTL-01`, `TR-PTL-02`).

mod controls;
mod detached;
#[cfg(target_os = "macos")]
mod hub_worker;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, RenderImage,
    ScrollDelta, ScrollEvent, StatefulInteractiveElement as _, Styled, Subscription, Window,
    WindowBounds, WindowOptions, prelude::FluentBuilder as _, px, rems, size,
};
use platinum_core::browser::{
    ActionReceipt, BrowserContinuityError, BrowserContinuityRegistry, CoBrowseCoordinator,
    DispatchRefusal, FrameGeneration, FrameTransferTelemetry, PagePresentationRole, ReceiptOutcome,
    TargetDescriptor, TelegraphedIntent,
};
use platinum_core::identity::{
    AgentId, AgentIdentityProjection, BrowserPageId, BrowserPartitionId, BrowserSessionId,
    ContentSelector, FigureExpressionRecord, NavigationGeneration, ObjectRevision, PresentationId,
    ProcessGeneration, ProgramId, ResizeGeneration, ResponsibilityId, ViewGeneration,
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
use platinum_theo::bridge_ipc::{
    BridgeOperationKind, BridgeOperationReceipt, RuneBridgeResponse, RuneCompanionManager,
};
use platinum_theo::runtime::{
    AuthoredOperationRequest, CallbackEnvelope, FormRuntimeError, HostCommand,
};
use platinum_theo::session::TheoParticipantSession;
use platinum_theorem::resources::{
    CanonicalObjectRecord, KeepIngestionReceipt, TheoremOwnerError, TheoremResourceLocation,
    TheoremResourcesClient, TheoremXanaduActor, TheoremXanaduActorKind, TheoremXanaduBody,
    TheoremXanaduCreate, TheoremXanaduTarget, TheoremXanaduVisibility,
};
use serde_json::json;

use crate::controller::DesktopController;
pub use detached::DetachedBrowserWindow;
use detached::DetachedViewportSnapshot;
#[cfg(target_os = "macos")]
use hub_worker::HubWorkerHandle;

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1_000)
}

/// Explicit mounted presentation pipeline for Ladybird frames inside GPUI (`LB-C1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPresentationMode {
    /// Metered CPU readback fallback (`LadybirdSupervisor` + Metal composite + `RenderImage`).
    FallbackCpuRenderImage,
    /// Direct GPUI `surface(CVPixelBuffer)` -> `PaintSurface` scene primitive (`0` CPU / `0` GPU copies).
    DirectGpuiSurface,
}

/// Truthful end-to-end frame copy and resolution telemetry measured across the entire
/// mounted presentation pipeline. Never reports CPU readback as zero-copy.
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

/// Live mounted GPUI view uniting:
/// - Unified zero-copy macOS `LadybirdHubClient` (`DirectGpuiSurface`) + metered `LadybirdSupervisor` fallback
/// - Watch / Pair / Drive co-browse coordinator + telegraphed intent + human takeover
/// - Pane <-> Real Detached GPUI Window <-> Independent Read-Only Mirror continuity without reload
/// - Anchored Theo continuing participant + interactive authored functional instruments + approval gate
/// - Live opt-in standalone Rune companion lifecycle & `@platinum/host` operation round-trips
/// - Shared canonical Theorem object + unsaved draft checkpoint + Xanadu findings + responsibilities
pub struct PresenceBrowserView {
    focus_handle: FocusHandle,
    pub(super) viewport_focus: FocusHandle,
    controller: Entity<DesktopController>,
    pub(super) url_input: Entity<InputState>,
    pub(super) text_note_inputs: BTreeMap<(ProgramId, String), (Entity<InputState>, Subscription)>,
    suppress_note_input_sync: bool,
    _url_subscription: Subscription,
    pub open: bool,
    pub detached: bool,
    pub mirror_open: bool,
    pub presentation_mode: BrowserPresentationMode,
    pub page_url: String,
    pub page_title: String,
    pub a11y_snapshot: Option<AccessibilitySnapshot>,
    pub rendered_frame: Option<Arc<RenderImage>>,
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
    pending_form_approval: Option<(ProgramId, AuthoredOperationRequest)>,
    view_generation: ViewGeneration,
    resize_generation: ResizeGeneration,
    process_generation: ProcessGeneration,
    next_frame_seq: Arc<AtomicU64>,
    next_id_seq: AtomicU64,
    supervisor: Arc<tokio::sync::Mutex<Option<LadybirdSupervisor>>>,
    #[cfg(target_os = "macos")]
    hub_worker: Option<HubWorkerHandle>,
    frame_mailbox: Arc<StdMutex<LatestFrameMailbox>>,
    detached_snapshot: Rc<RefCell<DetachedViewportSnapshot>>,
    pub(super) detached_window: Option<AnyWindowHandle>,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let now_ms = now_unix_ms();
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
            now_ms,
        );
        let _ = identities.attach_presentation(&theo_id, PresentationId::new("gpui-companion"));

        let page_id = BrowserPageId::new("lb-page-1");
        let cobrowse = CoBrowseCoordinator::new(page_id, PresentationId::new("gpui-pane"), now_ms);
        let theo = TheoParticipantSession::new(
            tenant,
            theo_id,
            env_id,
            AuthoredFormCatalog::in_memory(),
            now_ms as f64,
            19,
        );

        let url_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("https://… (enter HTTP/HTTPS URL)"));
        let url_sub = cx.subscribe_in(
            &url_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let url = state.read(cx).value().to_string();
                    this.spawn_navigate_from_ui(url, cx);
                }
            },
        );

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
            viewport_focus: cx.focus_handle(),
            controller,
            url_input,
            text_note_inputs: BTreeMap::new(),
            suppress_note_input_sync: false,
            _url_subscription: url_sub,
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
            pending_form_approval: None,
            view_generation: ViewGeneration(1),
            resize_generation: ResizeGeneration(1),
            process_generation: ProcessGeneration(1),
            next_frame_seq: Arc::new(AtomicU64::new(1)),
            next_id_seq: AtomicU64::new(1),
            supervisor: Arc::new(tokio::sync::Mutex::new(None)),
            #[cfg(target_os = "macos")]
            hub_worker: None,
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

    fn alloc_seq(&self) -> u64 {
        self.next_id_seq.fetch_add(1, Ordering::AcqRel)
    }

    pub(super) fn active_controller_thread_id(&self, cx: &gpui_kit::App) -> ThreadId {
        self.controller
            .read(cx)
            .active_thread_record()
            .map(|t| t.key.thread_id.clone())
            .unwrap_or_else(|| ThreadId::new("thread-active"))
    }

    pub(super) fn active_controller_run_id(&self, cx: &gpui_kit::App) -> Option<RunId> {
        self.controller
            .read(cx)
            .active_thread_record()
            .and_then(|t| t.active_run_id.clone())
    }

    #[cfg(target_os = "macos")]
    fn ensure_hub_worker(&mut self) -> HubWorkerHandle {
        if let Some(ref w) = self.hub_worker {
            return w.clone();
        }
        let w = HubWorkerHandle::spawn();
        self.hub_worker = Some(w.clone());
        w
    }

    #[cfg(target_os = "macos")]
    fn using_zero_copy_hub(&self) -> bool {
        self.presentation_mode == BrowserPresentationMode::DirectGpuiSurface
            && self.metal_bridge.is_some()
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

    /// Borrow any currently pending `requires_approval: true` authored-form operation.
    #[must_use]
    pub fn pending_form_approval(&self) -> Option<&(ProgramId, AuthoredOperationRequest)> {
        self.pending_form_approval.as_ref()
    }

    /// Borrow the active direct-surface pane lease (`presented_size_px` + RAII `SurfaceLeaseGuard`).
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn direct_pane_surface(&self) -> Option<&platinum_ladybird::LeasedCvPixelBuffer> {
        self.direct_pane_surface.as_ref()
    }

    /// Borrow the active direct-surface mirror lease (`presented_size_px` + RAII `SurfaceLeaseGuard`).
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn direct_mirror_surface(&self) -> Option<&platinum_ladybird::LeasedCvPixelBuffer> {
        self.direct_mirror_surface.as_ref()
    }

    fn release_direct_surface_leases(&mut self) {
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

    /// Attach a CSRF token to the configured Theorem owner client.
    pub fn bind_theorem_owner_with_csrf(
        &mut self,
        base_url: impl Into<String>,
        bearer_token: impl Into<String>,
        csrf_token: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.resources_client =
            Some(TheoremResourcesClient::new(base_url, bearer_token).with_csrf_token(csrf_token));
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

    /// Dismiss the topmost transient state or collapse the panel on `Escape`.
    pub fn dismiss_on_escape(&mut self, cx: &mut Context<Self>) {
        if self.pending_form_approval.is_some() {
            self.decide_pending_form_approval(false, cx);
            return;
        }
        if let Some(intent) = self.cobrowse.active_telegraph.clone()
            && intent.requires_approval
        {
            self.cobrowse
                .decide_approval(intent.intent_id, false, now_unix_ms());
            cx.notify();
            return;
        }
        self.set_open(false, cx);
    }

    /// Launch or reuse real multi-process Ladybird `2026.49.1` and navigate to `url`.
    ///
    /// - In `DirectGpuiSurface` mode on macOS (the default): navigates directly on
    ///   `LadybirdHubClient` via the dedicated off-UI worker thread and mounts its Mach
    ///   `IOSurface` with **0 CPU copies and 0 GPU copies** (`LB-C1`, `GPU-AT-03`).
    /// - In `FallbackCpuRenderImage` mode: navigates via `LadybirdSupervisor` and records
    ///   truthful non-zero-copy CPU readback telemetry (`PTL-AT-18`).
    pub fn open_live_ladybird_page(
        &mut self,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), LadybirdDriverError> {
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            let worker = self.ensure_hub_worker();
            let outcome = worker.open_url(url, 832, 348, 2.0)?;
            let nav_gen = NavigationGeneration(outcome.load_count.max(1));
            self.page_url = outcome.url.clone();
            self.page_title = outcome.title.clone();
            self.browser_crashed = false;
            self.theo.anchored_page_id = Some(outcome.page_id.clone());
            self.cobrowse.page_id = outcome.page_id.clone();
            self.cobrowse.current_nav_gen = nav_gen;
            self.cobrowse.current_process_gen = self.process_generation;
            self.continuity.register_page(
                BrowserSessionId::new("lb-hub-session"),
                outcome.page_id,
                BrowserPartitionId::new("profile-default"),
                &outcome.url,
                &outcome.title,
                PresentationId::new(if self.detached {
                    "gpui-detached"
                } else {
                    "gpui-pane"
                }),
                (832, 348),
            );
            self.open = true;
            let _ = self
                .present_zero_copy_hub_frame(outcome.frame, cx)
                .map_err(|e| LadybirdDriverError::FrameDecode(e.to_string()))?;
            self.sync_rune_companion_if_connected();
            cx.notify();
            return Ok(());
        }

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

    /// Non-blocking UI navigation dispatcher used by the interactive URL bar (`CON-001`, `UI-001`).
    pub(super) fn spawn_navigate_from_ui(&mut self, raw_url: String, cx: &mut Context<Self>) {
        let trimmed = raw_url.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let normalized = if trimmed.contains("://") {
            trimmed
        } else {
            format!("https://{trimmed}")
        };
        if !platinum_core::browser::is_allowed_browser_http_url(&normalized) {
            self.status_notice = Some(format!(
                "Navigation refused: unsupported URL `{normalized}`"
            ));
            cx.notify();
            return;
        }
        self.status_notice = Some(format!("Loading {normalized}…"));
        cx.notify();

        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            let worker = self.ensure_hub_worker();
            let expected_proc = self.process_generation;
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(worker.open_url(&normalized, 832, 348, 2.0));
            });
            cx.spawn(async move |this, cx| {
                if let Ok(result) = rx.await {
                    let _ = this.update(cx, |view, cx| {
                        if view.process_generation != expected_proc {
                            return;
                        }
                        match result {
                            Ok(outcome) => {
                                view.page_url = outcome.url.clone();
                                view.page_title = outcome.title.clone();
                                view.browser_crashed = false;
                                view.theo.anchored_page_id = Some(outcome.page_id.clone());
                                view.cobrowse.page_id = outcome.page_id.clone();
                                view.cobrowse.current_nav_gen =
                                    NavigationGeneration(outcome.load_count.max(1));
                                view.continuity.register_page(
                                    BrowserSessionId::new("lb-hub-session"),
                                    outcome.page_id,
                                    BrowserPartitionId::new("profile-default"),
                                    &outcome.url,
                                    &outcome.title,
                                    PresentationId::new(if view.detached {
                                        "gpui-detached"
                                    } else {
                                        "gpui-pane"
                                    }),
                                    (832, 348),
                                );
                                let _ = view.present_zero_copy_hub_frame(outcome.frame, cx);
                                view.status_notice = None;
                                view.sync_rune_companion_if_connected();
                                cx.notify();
                            }
                            Err(err) => {
                                view.status_notice = Some(format!("Navigation failed: {err}"));
                                cx.notify();
                            }
                        }
                    });
                }
            })
            .detach();
            return;
        }

        let sup_arc = self.supervisor.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let res = async {
                let mut guard = sup_arc.lock().await;
                if guard.is_none() {
                    *guard = Some(LadybirdSupervisor::launch(LadybirdConfig::default()).await?);
                }
                let sup = guard.as_mut().expect("supervisor");
                let nav = sup.navigate(&normalized).await?;
                let page = sup.page().expect("page").clone();
                let frame = sup.capture_rendered_frame().await?;
                Ok::<_, LadybirdDriverError>((nav, page, frame))
            }
            .await;
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = rx.await {
                let _ = this.update(cx, |view, cx| match result {
                    Ok((nav, page, mut frame)) => {
                        view.page_url = nav.url.clone();
                        view.page_title = nav.title.clone();
                        view.browser_crashed = false;
                        view.process_generation = page.process_generation;
                        view.theo.anchored_page_id = Some(page.page_id.clone());
                        view.cobrowse.page_id = page.page_id.clone();
                        view.cobrowse.current_nav_gen = nav.navigation_generation;
                        view.cobrowse.current_process_gen = page.process_generation;
                        frame.descriptor.generation = FrameGeneration {
                            view_generation: view.view_generation,
                            process_generation: view.process_generation,
                            resize_generation: view.resize_generation,
                            frame_seq: view.next_frame_seq.fetch_add(1, Ordering::AcqRel),
                        };
                        let _ = view.present_imported_frame(frame);
                        view.status_notice = None;
                        view.sync_rune_companion_if_connected();
                        cx.notify();
                    }
                    Err(err) => {
                        view.status_notice = Some(format!("Navigation failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn spawn_reload_from_ui(&mut self, cx: &mut Context<Self>) {
        if self.page_url.trim().is_empty() {
            return;
        }
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(worker) = self.hub_worker.clone()
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(worker.reload());
            });
            cx.spawn(async move |this, cx| {
                if let Ok(Ok(Some(frame))) = rx.await {
                    let _ = this.update(cx, |view, cx| {
                        let _ = view.present_zero_copy_hub_frame(frame, cx);
                    });
                }
            })
            .detach();
            return;
        }
        let url = self.page_url.clone();
        self.spawn_navigate_from_ui(url, cx);
    }

    /// Forward human mouse down/up inside `#ptl-ladybird-viewport` or `#ptl-detached-ladybird-viewport`.
    pub(super) fn forward_viewport_mouse_button(
        &mut self,
        pressed: bool,
        local_pos: (f32, f32),
        viewport_logical: (f32, f32),
        from_detached: bool,
        cx: &mut Context<Self>,
    ) {
        let pres = PresentationId::new(if from_detached {
            "gpui-detached"
        } else {
            "gpui-pane"
        });
        if pressed {
            self.cobrowse.human_input_interrupt(pres, now_unix_ms());
        }
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(ref worker) = self.hub_worker
        {
            let (dev_w, dev_h) = self
                .direct_pane_surface
                .as_ref()
                .map_or((832, 348), |l| l.presented_size_px);
            let rx = (local_pos.0 / viewport_logical.0.max(1.0)).clamp(0.0, 1.0);
            let ry = (local_pos.1 / viewport_logical.1.max(1.0)).clamp(0.0, 1.0);
            let x_px = (rx * dev_w as f32).round() as i32;
            let y_px = (ry * dev_h as f32).round() as i32;
            worker.send_raw_mouse_button(
                if pressed {
                    platinum_ladybird::HubMouseEventKind::Down
                } else {
                    platinum_ladybird::HubMouseEventKind::Up
                },
                x_px,
                y_px,
                platinum_ladybird::HubMouseButton::Primary,
            );
            if !pressed {
                self.schedule_hub_frame_poll(cx);
            }
            cx.notify();
        }
    }

    /// Forward human scroll wheel events inside the Ladybird viewport off-thread.
    pub(super) fn forward_viewport_scroll(
        &mut self,
        event: &ScrollEvent,
        viewport_logical: (f32, f32),
        from_detached: bool,
        cx: &mut Context<Self>,
    ) {
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(p) => (f64::from(f32::from(p.x)), f64::from(f32::from(p.y))),
            ScrollDelta::Lines(l) => (f64::from(l.x * 24.0), f64::from(l.y * 24.0)),
        };
        if dx.abs() < 0.01 && dy.abs() < 0.01 {
            return;
        }
        let pres = PresentationId::new(if from_detached {
            "gpui-detached"
        } else {
            "gpui-pane"
        });
        self.cobrowse.human_input_interrupt(pres, now_unix_ms());
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(ref worker) = self.hub_worker
        {
            let (dev_w, dev_h) = self
                .direct_pane_surface
                .as_ref()
                .map_or((832, 348), |l| l.presented_size_px);
            let rx = (f32::from(event.position.x) / viewport_logical.0.max(1.0)).clamp(0.0, 1.0);
            let ry = (f32::from(event.position.y) / viewport_logical.1.max(1.0)).clamp(0.0, 1.0);
            worker.send_raw_wheel(
                (rx * dev_w as f32).round() as i32,
                (ry * dev_h as f32).round() as i32,
                -dx,
                -dy,
            );
            self.schedule_hub_frame_poll(cx);
            cx.notify();
        }
    }

    /// Forward human keyboard / character input inside the Ladybird viewport off-thread.
    pub(super) fn forward_viewport_key_down(
        &mut self,
        event: &KeyDownEvent,
        from_detached: bool,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && !from_detached {
            self.dismiss_on_escape(cx);
            return;
        }
        let pres = PresentationId::new(if from_detached {
            "gpui-detached"
        } else {
            "gpui-pane"
        });
        self.cobrowse.human_input_interrupt(pres, now_unix_ms());
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(ref worker) = self.hub_worker
        {
            let insert_text = event.keystroke.key_char.clone().or_else(|| {
                (event.keystroke.key.chars().count() == 1
                    && !event.keystroke.modifiers.platform
                    && !event.keystroke.modifiers.control)
                    .then(|| event.keystroke.key.clone())
            });
            let code_point = insert_text
                .as_deref()
                .and_then(|s| s.chars().next())
                .map_or(0, u32::from);
            worker.send_raw_key(true, 0, 0, code_point, insert_text);
            self.schedule_hub_frame_poll(cx);
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    fn schedule_hub_frame_poll(&self, cx: &mut Context<Self>) {
        let Some(worker) = self.hub_worker.clone() else {
            return;
        };
        let expected_proc = self.process_generation;
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(worker.poll_next_frame(80));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some((frame, meta)))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    if view.process_generation != expected_proc || !view.is_visible() {
                        return;
                    }
                    if !meta.title.trim().is_empty() {
                        view.page_title = meta.title;
                    }
                    if !meta.url.trim().is_empty() {
                        view.page_url = meta.url;
                    }
                    if view.present_zero_copy_hub_frame(frame, cx).is_ok() {
                        view.async_frames_delivered = view.async_frames_delivered.saturating_add(1);
                    }
                });
            }
        })
        .detach();
    }

    /// Queue an asynchronous off-UI-thread frame capture into the bounded capacity-1
    /// latest-frame mailbox.
    pub fn request_async_frame_refresh(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_visible() || self.browser_crashed {
            self.hidden_skipped_refreshes = self.hidden_skipped_refreshes.saturating_add(1);
            return false;
        }
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            if self.hub_worker.is_some() {
                self.schedule_hub_frame_poll(cx);
                return true;
            }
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

    /// Enqueue a synthetic or externally-captured frame into the bounded mailbox.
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

    /// Consume the latest frame from the bounded mailbox if visible and generation-fresh.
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
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            if let Some(ref worker) = self.hub_worker
                && let Some((frame, _)) = worker.poll_next_frame(50)?
            {
                let _ = self
                    .present_zero_copy_hub_frame(frame, cx)
                    .map_err(|e| LadybirdDriverError::FrameDecode(e.to_string()))?;
            }
            cx.notify();
            return Ok(());
        }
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
            self.direct_pane_surface = Some(pane_leased);
            if mirror_leased.is_some() {
                self.mirror_lease_passes = self.mirror_lease_passes.saturating_add(1);
            }
            self.direct_mirror_surface = mirror_leased;

            let total_cpu = source_cpu.saturating_add(1);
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
    /// `ladybird-hub` into `MetalIosurfaceBridge` (`0` CPU copies / `0` GPU copies).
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

    /// Query accessibility metadata from live Ladybird (`TR-PTL-10`).
    pub fn inspect_accessibility(
        &mut self,
        css: &str,
        cx: &mut Context<Self>,
    ) -> Result<AccessibilitySnapshot, LadybirdDriverError> {
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(ref worker) = self.hub_worker
        {
            let snap = worker.query_accessibility(css)?;
            self.a11y_snapshot = Some(snap.clone());
            cx.notify();
            return Ok(snap);
        }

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
        self.cobrowse.human_input_interrupt(pres, now_unix_ms());

        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(ref worker) = self.hub_worker
        {
            let (out, maybe_frame) = worker.send_input(event)?;
            if let Some(frame) = maybe_frame {
                let _ = self.present_zero_copy_hub_frame(frame, cx);
            } else {
                self.schedule_hub_frame_poll(cx);
            }
            cx.notify();
            return Ok(out);
        }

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
        let now_ms = now_unix_ms();
        let fence = self.cobrowse.observe_fresh();
        let intent_id = RequestId::new(format!("lb-act-{}", self.alloc_seq()));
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
            created_at_ms: now_ms,
        };
        self.cobrowse.telegraph_intent(intent);
        self.cobrowse
            .begin_agent_dispatch(&intent_id, now_ms.saturating_add(1))?;

        self.execute_dispatched_click_sync(&intent_id, css, summary, cx)
    }

    fn execute_dispatched_click_sync(
        &mut self,
        intent_id: &RequestId,
        css: &str,
        summary: &str,
        cx: &mut Context<Self>,
    ) -> Result<ActionReceipt, DispatchRefusal> {
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(ref worker) = self.hub_worker
        {
            let res = worker.send_input(BrowserInputEvent::ClickSelector {
                css: css.to_string(),
            });
            let outcome = match res {
                Ok((_, maybe_frame)) => {
                    if let Some(frame) = maybe_frame {
                        let _ = self.present_zero_copy_hub_frame(frame, cx);
                    } else {
                        self.schedule_hub_frame_poll(cx);
                    }
                    (ReceiptOutcome::Succeeded, format!("Completed: {summary}"))
                }
                Err(err) => (ReceiptOutcome::Failed, err.to_string()),
            };
            let receipt = self
                .cobrowse
                .finish_in_flight_effect(intent_id, outcome.0, outcome.1, None, now_unix_ms())
                .expect("in-flight effect settled");
            cx.notify();
            return Ok(receipt);
        }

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
            .finish_in_flight_effect(intent_id, outcome.0, outcome.1, None, now_unix_ms())
            .expect("in-flight effect settled");
        cx.notify();
        Ok(receipt)
    }

    pub(super) fn approve_and_spawn_telegraphed_intent(
        &mut self,
        intent_id: RequestId,
        cx: &mut Context<Self>,
    ) {
        let maybe_intent = self.cobrowse.active_telegraph.clone();
        let now_ms = now_unix_ms();
        let _ = self
            .cobrowse
            .decide_approval(intent_id.clone(), true, now_ms);
        let Some(intent) = maybe_intent.filter(|i| i.intent_id == intent_id) else {
            cx.notify();
            return;
        };
        // Re-telegraph with approved intent_id so begin_agent_dispatch sees the approval!
        let css = intent.target.target_id.clone();
        let summary = intent.present_tense_summary.clone();
        self.cobrowse.telegraph_intent(intent);
        if self
            .cobrowse
            .begin_agent_dispatch(&intent_id, now_ms.saturating_add(1))
            .is_err()
        {
            cx.notify();
            return;
        }

        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub()
            && let Some(worker) = self.hub_worker.clone()
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(worker.send_input(BrowserInputEvent::ClickSelector { css }));
            });
            cx.spawn(async move |this, cx| {
                if let Ok(res) = rx.await {
                    let _ = this.update(cx, |view, cx| {
                        let outcome = match res {
                            Ok((_, maybe_frame)) => {
                                if let Some(f) = maybe_frame {
                                    let _ = view.present_zero_copy_hub_frame(f, cx);
                                }
                                (ReceiptOutcome::Succeeded, format!("Completed: {summary}"))
                            }
                            Err(e) => (ReceiptOutcome::Failed, e.to_string()),
                        };
                        let _ = view.cobrowse.finish_in_flight_effect(
                            &intent_id,
                            outcome.0,
                            outcome.1,
                            None,
                            now_unix_ms(),
                        );
                        cx.notify();
                    });
                }
            })
            .detach();
            return;
        }

        let sup_arc = self.supervisor.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let mut guard = sup_arc.lock().await;
            let out = if let Some(sup) = guard.as_mut() {
                Some(
                    sup.send_input(BrowserInputEvent::ClickSelector { css })
                        .await,
                )
            } else {
                None
            };
            let _ = tx.send(out);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    let outcome = match res {
                        Some(Ok(_)) => {
                            let _ = view.request_async_frame_refresh(cx);
                            (ReceiptOutcome::Succeeded, format!("Completed: {summary}"))
                        }
                        Some(Err(e)) => (ReceiptOutcome::Failed, e.to_string()),
                        None => (
                            ReceiptOutcome::Failed,
                            "Ladybird session unavailable".into(),
                        ),
                    };
                    let _ = view.cobrowse.finish_in_flight_effect(
                        &intent_id,
                        outcome.0,
                        outcome.1,
                        None,
                        now_unix_ms(),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Execute a JS probe against the live Ladybird WebDriver supervisor (used in `FallbackCpuRenderImage` tests).
    ///
    /// The zero-copy Hub path has no script channel: `ladybird-hub`'s IPC (2026.49.1
    /// through 2026.50.2) offers none, and driving it through WebDriver would change
    /// what the page sees (`navigator.webdriver`). There this is refused, naming why,
    /// rather than reported as a crashed supervisor; read page state through
    /// [`Self::inspect_accessibility`] instead.
    pub fn eval_live_page_js(&mut self, script: &str) -> Result<String, LadybirdDriverError> {
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            return Err(LadybirdDriverError::WebDriverProtocol {
                status: 501,
                body: "script evaluation is not available on the zero-copy Hub path; \
                       read the page through its accessibility tree"
                    .into(),
            });
        }
        let sup_arc = self.supervisor.clone();
        self.rt.block_on(async {
            let mut guard = sup_arc.lock().await;
            let sup = guard.as_mut().ok_or_else(|| {
                LadybirdDriverError::ProcessCrashed("Ladybird supervisor not running".into())
            })?;
            sup.execute_js(script, vec![]).await
        })
    }

    /// Capture live Ladybird selection + provenance and ingest into canonical
    /// Theorem `/api/resources/v1/keep` (`PTL-AT-06`).
    pub fn keep_selection_to_theorem(
        &mut self,
        fallback_css: &str,
        cx: &mut Context<Self>,
    ) -> Result<KeepIngestionReceipt, TheoremOwnerError> {
        let now_ms = now_unix_ms();
        let provenance = {
            #[cfg(target_os = "macos")]
            if self.using_zero_copy_hub()
                && let Some(ref worker) = self.hub_worker
            {
                worker
                    .capture_keep_provenance(
                        BrowserSessionId::new("lb-hub-session"),
                        self.cobrowse.page_id.clone(),
                        BrowserPartitionId::new("profile-default"),
                        self.cobrowse.current_nav_gen,
                        fallback_css,
                        now_ms,
                    )
                    .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?
            } else {
                let sup_arc = self.supervisor.clone();
                self.rt.block_on(async {
                    let mut guard = sup_arc.lock().await;
                    let sup = guard.as_mut().ok_or_else(|| {
                        TheoremOwnerError::Disconnected("No live Ladybird page to capture".into())
                    })?;
                    sup.capture_keep_provenance(fallback_css, now_ms)
                        .await
                        .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))
                })?
            }
            #[cfg(not(target_os = "macos"))]
            {
                let sup_arc = self.supervisor.clone();
                self.rt.block_on(async {
                    let mut guard = sup_arc.lock().await;
                    let sup = guard.as_mut().ok_or_else(|| {
                        TheoremOwnerError::Disconnected("No live Ladybird page to capture".into())
                    })?;
                    sup.capture_keep_provenance(fallback_css, now_ms)
                        .await
                        .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))
                })?
            }
        };

        let Some(client) = self.resources_client.clone() else {
            return Err(TheoremOwnerError::Disconnected(
                "No canonical Theorem owner configured".into(),
            ));
        };

        let res = self.rt.block_on(async {
            let receipt = client.keep_browser_provenance(&provenance).await?;
            // Reconcile against Theorem origin/main `theorem.resource-ref/1` batch resolver.
            let loc = TheoremResourceLocation::live(receipt.object.typed_ref.clone());
            let _ = client.resolve_locations(std::slice::from_ref(&loc)).await;
            Ok::<_, TheoremOwnerError>(receipt)
        });
        self.apply_keep_outcome(res, cx)
    }

    pub(super) fn spawn_keep_from_ui(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.resources_client.clone() else {
            self.status_notice = Some("Keep refused: no canonical Theorem owner configured".into());
            cx.notify();
            return;
        };
        let now_ms = now_unix_ms();
        let page_id = self.cobrowse.page_id.clone();
        let nav_gen = self.cobrowse.current_nav_gen;
        let sup_arc = self.supervisor.clone();
        #[cfg(target_os = "macos")]
        let hub_worker = if self.using_zero_copy_hub() {
            self.hub_worker.clone()
        } else {
            None
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let prov_res: Result<_, TheoremOwnerError> = {
                #[cfg(target_os = "macos")]
                if let Some(worker) = hub_worker {
                    tokio::task::spawn_blocking(move || {
                        worker
                            .capture_keep_provenance(
                                BrowserSessionId::new("lb-hub-session"),
                                page_id,
                                BrowserPartitionId::new("profile-default"),
                                nav_gen,
                                "",
                                now_ms,
                            )
                            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))
                    })
                    .await
                    .unwrap_or_else(|e| Err(TheoremOwnerError::Disconnected(e.to_string())))
                } else {
                    let mut guard = sup_arc.lock().await;
                    match guard.as_mut() {
                        Some(sup) => sup
                            .capture_keep_provenance("", now_ms)
                            .await
                            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string())),
                        None => Err(TheoremOwnerError::Disconnected(
                            "No live Ladybird page to capture".into(),
                        )),
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = (page_id, nav_gen);
                    let mut guard = sup_arc.lock().await;
                    match guard.as_mut() {
                        Some(sup) => sup
                            .capture_keep_provenance("", now_ms)
                            .await
                            .map_err(|e| TheoremOwnerError::Disconnected(e.to_string())),
                        None => Err(TheoremOwnerError::Disconnected(
                            "No live Ladybird page to capture".into(),
                        )),
                    }
                }
            };
            let res = match prov_res {
                Ok(prov) => {
                    let rcpt = client.keep_browser_provenance(&prov).await;
                    if let Ok(ref ok_rcpt) = rcpt {
                        let loc = TheoremResourceLocation::live(ok_rcpt.object.typed_ref.clone());
                        let _ = client.resolve_locations(std::slice::from_ref(&loc)).await;
                    }
                    rcpt
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    let _ = view.apply_keep_outcome(res, cx);
                });
            }
        })
        .detach();
    }

    fn apply_keep_outcome(
        &mut self,
        res: Result<KeepIngestionReceipt, TheoremOwnerError>,
        cx: &mut Context<Self>,
    ) -> Result<KeepIngestionReceipt, TheoremOwnerError> {
        let now_ms = now_unix_ms();
        match res {
            Ok(receipt) => {
                self.shared_object = Some(receipt.object.clone());
                if !self
                    .theo
                    .bound_resources
                    .contains(&receipt.object.resource_ref)
                {
                    self.theo
                        .bound_resources
                        .push(receipt.object.resource_ref.clone());
                }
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
                    recorded_at_ms: now_ms,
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
                    receipt_id: RequestId::new(format!("keep-failed-{}", self.alloc_seq())),
                    summary: "Keep did not complete".into(),
                    detail: err.to_string(),
                    outcome,
                    resource_ref: None,
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: now_ms,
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
            now_unix_ms(),
        )?;
        self.theo.active_form_id = Some(program_id);
        self.sync_rune_companion_if_connected();
        cx.notify();
        Ok(proj)
    }

    /// Manipulate a control on the currently active authored functional instrument.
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
            program_id: program_id.clone(),
            revision: current.revision,
            runtime_id: current.runtime_id,
            epoch: current.epoch,
            control_id: control_id.to_string(),
            value,
            at_ms: now_unix_ms() as f64,
        })?;

        for cmd in &cmds {
            match cmd {
                HostCommand::InvokeOwner(op) => {
                    self.execute_authored_owner_operation(op, cx);
                }
                HostCommand::RequireApproval(op) => {
                    self.pending_form_approval = Some((program_id.clone(), op.clone()));
                    self.status_notice =
                        Some("Approval required before Theorem owner mutation.".into());
                }
                HostCommand::FaceNotice { .. } | HostCommand::Refused { .. } => {}
            }
        }
        cx.notify();
        Ok((proj, cmds))
    }

    /// Non-blocking UI control dispatcher used by interactive GPUI form widgets.
    pub(super) fn dispatch_authored_control_from_ui(
        &mut self,
        program_id: ProgramId,
        control_id: &str,
        value: FormControlValue,
        cx: &mut Context<Self>,
    ) -> Result<(), FormRuntimeError> {
        let current = self
            .theo
            .forms
            .projection(&program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(program_id.clone()))?;
        let (_, cmds) = self.theo.forms.dispatch_control(CallbackEnvelope {
            program_id: program_id.clone(),
            revision: current.revision,
            runtime_id: current.runtime_id,
            epoch: current.epoch,
            control_id: control_id.to_string(),
            value,
            at_ms: now_unix_ms() as f64,
        })?;

        for cmd in cmds {
            match cmd {
                HostCommand::InvokeOwner(op) => {
                    self.spawn_authored_owner_operation(op, cx);
                }
                HostCommand::RequireApproval(op) => {
                    self.pending_form_approval = Some((program_id.clone(), op));
                    self.status_notice =
                        Some("Approval required before Theorem owner mutation.".into());
                }
                HostCommand::Refused { reason } => {
                    self.status_notice = Some(format!("Form action refused: {reason}"));
                }
                HostCommand::FaceNotice { .. } => {}
            }
        }
        cx.notify();
        Ok(())
    }

    /// Approve or decline a pending `requires_approval: true` authored-form operation.
    pub fn decide_pending_form_approval(&mut self, approved: bool, cx: &mut Context<Self>) {
        let Some((program_id, req)) = self.pending_form_approval.take() else {
            return;
        };
        if !approved {
            self.status_notice = Some("Declined pending form operation.".into());
            cx.notify();
            return;
        }
        match self.theo.forms.approve_pending_operation(&program_id, req) {
            Ok(HostCommand::InvokeOwner(op)) => {
                self.execute_authored_owner_operation(&op, cx);
                self.status_notice = Some("Approved and executed form operation.".into());
            }
            Ok(_) => {}
            Err(err) => {
                self.status_notice = Some(format!("Approval failed validation: {err}"));
            }
        }
        cx.notify();
    }

    pub(super) fn decide_pending_form_approval_async(
        &mut self,
        approved: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((program_id, req)) = self.pending_form_approval.take() else {
            return;
        };
        if !approved {
            self.status_notice = Some("Declined pending form operation.".into());
            cx.notify();
            return;
        }
        match self.theo.forms.approve_pending_operation(&program_id, req) {
            Ok(HostCommand::InvokeOwner(op)) => {
                self.spawn_authored_owner_operation(op, cx);
            }
            Ok(_) => {}
            Err(err) => {
                self.status_notice = Some(format!("Approval failed validation: {err}"));
            }
        }
        cx.notify();
    }

    fn spawn_authored_owner_operation(
        &mut self,
        op: AuthoredOperationRequest,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.resources_client.clone() else {
            self.status_notice = Some("No canonical Theorem owner configured.".into());
            cx.notify();
            return;
        };
        let thread_id = self.active_controller_thread_id(cx);
        let agent_id = self.theo.agent_id.clone();
        let page_id = self.cobrowse.page_id.clone();
        let nav_gen = self.cobrowse.current_nav_gen;
        let current_obj = self.shared_object.clone();
        let seq = self.alloc_seq();
        let (tx, rx) = tokio::sync::oneshot::channel();

        self.rt.spawn(async move {
            let outcome = run_owner_operation_async(
                &client,
                &op,
                current_obj,
                thread_id,
                agent_id,
                page_id,
                nav_gen,
                seq,
            )
            .await;
            let _ = tx.send((op, outcome));
        });
        cx.spawn(async move |this, cx| {
            if let Ok((op, outcome)) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.apply_owner_operation_outcome(&op, outcome);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn execute_authored_owner_operation(
        &mut self,
        op: &AuthoredOperationRequest,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.resources_client.clone() else {
            return;
        };
        let thread_id = self.active_controller_thread_id(cx);
        let agent_id = self.theo.agent_id.clone();
        let page_id = self.cobrowse.page_id.clone();
        let nav_gen = self.cobrowse.current_nav_gen;
        let current_obj = self.shared_object.clone();
        let seq = self.alloc_seq();
        let outcome = self.rt.block_on(run_owner_operation_async(
            &client,
            op,
            current_obj,
            thread_id,
            agent_id,
            page_id,
            nav_gen,
            seq,
        ));
        self.apply_owner_operation_outcome(op, outcome);
    }

    fn apply_owner_operation_outcome(
        &mut self,
        op: &AuthoredOperationRequest,
        outcome: OwnerOpOutcome,
    ) -> BridgeOperationReceipt {
        let now_ms = now_unix_ms();
        let epoch = self.rune_companion_epoch().unwrap_or(1);
        match outcome {
            OwnerOpOutcome::ObjectUpdated {
                request_id,
                summary,
                updated,
            } => {
                let rref = updated.resource_ref.clone();
                let detail = format!(
                    "Saved canonical object {} at revision {}.",
                    rref,
                    updated.revision.value()
                );
                self.shared_object = Some(updated);
                self.cobrowse.push_receipt(ActionReceipt {
                    receipt_id: request_id.clone(),
                    summary: summary.clone(),
                    detail: detail.clone(),
                    outcome: ReceiptOutcome::Succeeded,
                    resource_ref: Some(rref.clone()),
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: now_ms,
                });
                BridgeOperationReceipt {
                    request_id: request_id.to_string(),
                    outcome: "applied".into(),
                    summary,
                    detail,
                    resource_ref: Some(rref.to_string()),
                    epoch,
                }
            }
            OwnerOpOutcome::FindingPosted {
                request_id,
                resource_ref,
                finding,
            } => {
                self.xanadu_findings.push(finding);
                let detail =
                    "Attributed finding attached in margin without locking composer.".to_string();
                self.cobrowse.push_receipt(ActionReceipt {
                    receipt_id: request_id.clone(),
                    summary: "Posted Xanadu finding".into(),
                    detail: detail.clone(),
                    outcome: ReceiptOutcome::Succeeded,
                    resource_ref: Some(resource_ref.clone()),
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: now_ms,
                });
                BridgeOperationReceipt {
                    request_id: request_id.to_string(),
                    outcome: "applied".into(),
                    summary: "Posted Xanadu finding".into(),
                    detail,
                    resource_ref: Some(resource_ref.to_string()),
                    epoch,
                }
            }
            OwnerOpOutcome::ResponsibilityCreated {
                request_id,
                subject_resource,
                created,
            } => {
                let title = created.title.clone();
                self.theo.quiet.accept_responsibility(
                    created.responsibility_id.as_str(),
                    self.theo.agent_id.clone(),
                    title.clone(),
                );
                self.responsibilities.push(created);
                let summary = format!("Responsibility active: {title}");
                let detail =
                    "Canonical maintained responsibility registered on Theorem owner.".to_string();
                self.cobrowse.push_receipt(ActionReceipt {
                    receipt_id: request_id.clone(),
                    summary: summary.clone(),
                    detail: detail.clone(),
                    outcome: ReceiptOutcome::Succeeded,
                    resource_ref: Some(subject_resource.clone()),
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: now_ms,
                });
                BridgeOperationReceipt {
                    request_id: request_id.to_string(),
                    outcome: "applied".into(),
                    summary,
                    detail,
                    resource_ref: Some(subject_resource.to_string()),
                    epoch,
                }
            }
            OwnerOpOutcome::Failed {
                request_id,
                summary,
                detail,
                resource_ref,
            } => {
                self.status_notice = Some(format!("{summary}: {detail}"));
                self.cobrowse.push_receipt(ActionReceipt {
                    receipt_id: request_id.clone(),
                    summary: summary.clone(),
                    detail: detail.clone(),
                    outcome: ReceiptOutcome::Failed,
                    resource_ref: resource_ref.clone(),
                    atomic_effect_completed_after_takeover: false,
                    expanded: false,
                    recorded_at_ms: now_ms,
                });
                BridgeOperationReceipt {
                    request_id: request_id.to_string(),
                    outcome: "failed".into(),
                    summary,
                    detail,
                    resource_ref: resource_ref.map(|r| r.to_string()),
                    epoch,
                }
            }
            OwnerOpOutcome::Noop => {
                let req_id = match op {
                    AuthoredOperationRequest::UpdateBoundObject { request_id, .. }
                    | AuthoredOperationRequest::PostXanaduFinding { request_id, .. }
                    | AuthoredOperationRequest::RequestResponsibility { request_id, .. }
                    | AuthoredOperationRequest::ObservePage { request_id, .. } => {
                        request_id.to_string()
                    }
                };
                BridgeOperationReceipt {
                    request_id: req_id,
                    outcome: "ignored".into(),
                    summary: "No-op".into(),
                    detail: String::new(),
                    resource_ref: None,
                    epoch,
                }
            }
        }
    }

    /// Move the SAME live Ladybird page between docked pane and a REAL detached native
    /// GPUI window (`DetachedBrowserWindow`) without reloading (`PTL-AT-11`).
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
    pub fn toggle_read_only_mirror(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), BrowserContinuityError> {
        let page_id = self.cobrowse.page_id.clone();
        let mirror_id = PresentationId::new("gpui-mirror");
        if !self.mirror_open {
            self.continuity.attach_mirror(&page_id, mirror_id.clone())?;
            self.mirror_open = true;
            #[cfg(target_os = "macos")]
            if self.using_zero_copy_hub() {
                if let Some(bridge) = self.metal_bridge.as_mut()
                    && let Ok(mirror_leased) = bridge.acquire_leased_cv_pixel_buffer(mirror_id)
                {
                    self.mirror_lease_passes = self.mirror_lease_passes.saturating_add(1);
                    self.direct_mirror_surface = Some(mirror_leased);
                }
            } else {
                let _ = self.refresh_live_frame_locked();
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = self.refresh_live_frame_locked();
            }
        } else {
            let _ = self.continuity.detach_mirror(&page_id, &mirror_id)?;
            self.mirror_open = false;
            self.mirror_frame = None;
            #[cfg(target_os = "macos")]
            {
                self.direct_mirror_surface = None;
            }
        }
        cx.notify();
        Ok(())
    }

    /// Checkpoint an unsaved local object draft (`PTL-AT-12`).
    pub fn checkpoint_unsaved_draft(&mut self, body: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(obj) = &self.shared_object {
            self.unsaved_draft = Some(SharedDraftCheckpoint {
                resource_ref: obj.resource_ref.clone(),
                base_revision: obj.revision,
                presentation_id: PresentationId::new("gpui-companion"),
                unsaved_body: body.into(),
                updated_at_ms: now_unix_ms(),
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

    pub(super) fn spawn_adopt_draft_from_ui(&mut self, cx: &mut Context<Self>) {
        let (Some(draft), Some(obj), Some(client)) = (
            self.unsaved_draft.clone(),
            self.shared_object.clone(),
            self.resources_client.clone(),
        ) else {
            return;
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let res = async {
                let latest = client.get_object(&obj.object_id).await?;
                let outcome = draft.evaluate_adoption(latest.revision);
                let saved = if let DraftAdoptionOutcome::ReadyToPublish {
                    expected_revision,
                    body,
                    ..
                } = &outcome
                {
                    Some(
                        client
                            .update_object(
                                &obj.object_id,
                                *expected_revision,
                                body,
                                json!({ "adopted_from_checkpoint": true }),
                            )
                            .await?,
                    )
                } else {
                    None
                };
                Ok::<_, TheoremOwnerError>((outcome, saved))
            }
            .await;
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    match res {
                        Ok((_, Some(saved))) => {
                            view.shared_object = Some(saved);
                            view.unsaved_draft = None;
                            view.status_notice = Some("Adopted unsaved draft.".into());
                        }
                        Ok((_, None)) => {
                            view.status_notice = Some(
                                "Draft conflicts with newer canonical revision; preserved draft."
                                    .into(),
                            );
                        }
                        Err(err) => {
                            view.status_notice = Some(format!("Draft adoption failed: {err}"));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Refresh canonical responsibilities & shared object directly from Theorem owner (`PTL-AT-16`).
    pub fn sync_from_canonical_owner(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), TheoremOwnerError> {
        let Some(client) = self.resources_client.clone() else {
            return Ok(());
        };
        let thread_id = self.active_controller_thread_id(cx);
        if let Some(obj) = self.shared_object.clone() {
            self.shared_object = Some(self.rt.block_on(client.get_object(&obj.object_id))?);
        }
        self.responsibilities = self.rt.block_on(client.list_responsibilities())?;
        self.xanadu_findings = self.rt.block_on(client.list_xanadu_findings(&thread_id))?;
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

    /// Trigger real `SIGKILL` crash on live Ladybird child process (`PTL-AT-14`).
    pub fn simulate_browser_crash(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(ref worker) = self.hub_worker {
            worker.force_kill();
        }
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
        let url_to_restore = self.page_url.clone();
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            let worker = self.ensure_hub_worker();
            let maybe_open = worker.relaunch(&url_to_restore, 832, 348, 2.0)?;
            let next_proc = ProcessGeneration(self.process_generation.0.saturating_add(1));
            self.process_generation = next_proc;
            self.cobrowse.current_process_gen = next_proc;
            let _ = self.continuity.mark_relaunched(&self.cobrowse.page_id);
            self.browser_crashed = false;
            if let Some(outcome) = maybe_open {
                let _ = self
                    .present_zero_copy_hub_frame(outcome.frame, cx)
                    .map_err(|e| LadybirdDriverError::FrameDecode(e.to_string()))?;
            }
            self.status_notice = Some("Ladybird relaunched cleanly.".into());
            cx.notify();
            return Ok(());
        }

        let sup_arc = self.supervisor.clone();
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

    pub(super) fn spawn_relaunch_from_ui(&mut self, cx: &mut Context<Self>) {
        let url_to_restore = self.page_url.clone();
        #[cfg(target_os = "macos")]
        if self.using_zero_copy_hub() {
            let worker = self.ensure_hub_worker();
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(worker.relaunch(&url_to_restore, 832, 348, 2.0));
            });
            cx.spawn(async move |this, cx| {
                if let Ok(res) = rx.await {
                    let _ = this.update(cx, |view, cx| match res {
                        Ok(maybe_open) => {
                            let next_proc =
                                ProcessGeneration(view.process_generation.0.saturating_add(1));
                            view.process_generation = next_proc;
                            view.cobrowse.current_process_gen = next_proc;
                            let _ = view.continuity.mark_relaunched(&view.cobrowse.page_id);
                            view.browser_crashed = false;
                            if let Some(outcome) = maybe_open {
                                let _ = view.present_zero_copy_hub_frame(outcome.frame, cx);
                            }
                            view.status_notice = Some("Ladybird relaunched cleanly.".into());
                            cx.notify();
                        }
                        Err(err) => {
                            view.status_notice = Some(format!("Relaunch failed: {err}"));
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
            return;
        }

        let sup_arc = self.supervisor.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let res = async {
                let mut guard = sup_arc.lock().await;
                if let Some(sup) = guard.as_mut() {
                    let relaunched = sup.relaunch().await?;
                    let frame = if !url_to_restore.is_empty() {
                        let _ = sup.navigate(&url_to_restore).await?;
                        sup.capture_rendered_frame().await.ok()
                    } else {
                        None
                    };
                    Ok::<_, LadybirdDriverError>(Some((relaunched.process_generation, frame)))
                } else {
                    Ok(None)
                }
            }
            .await;
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some((proc_gen, maybe_frame)))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.process_generation = proc_gen;
                    view.cobrowse.current_process_gen = proc_gen;
                    let _ = view.continuity.mark_relaunched(&view.cobrowse.page_id);
                    view.browser_crashed = false;
                    if let Some(mut f) = maybe_frame {
                        f.descriptor.generation = FrameGeneration {
                            view_generation: view.view_generation,
                            process_generation: view.process_generation,
                            resize_generation: view.resize_generation,
                            frame_seq: view.next_frame_seq.fetch_add(1, Ordering::AcqRel),
                        };
                        let _ = view.present_imported_frame(f);
                    }
                    view.status_notice = Some("Ladybird relaunched cleanly.".into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Connect this mounted GPUI `PresenceBrowserView` to an opt-in standalone native
    /// `apps/theo-rune` companion process (`TR-PTL-26`, `TR-PTL-27`).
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

    /// Synchronize canonical Theo session state onto the connected standalone Rune companion.
    pub fn sync_rune_companion_if_connected(&mut self) {
        #[cfg(unix)]
        if let Some(mgr) = self.rune_companion.as_mut()
            && mgr.is_connected()
        {
            let _ = mgr.sync_session(&self.theo);
        }
    }

    /// Push a validated, revision- and epoch-fenced `rune-psychoscript` hot reload.
    #[cfg(unix)]
    pub fn hot_reload_rune_companion(
        &mut self,
        program_id: &ProgramId,
        declared_capabilities: Vec<String>,
        source_js: &str,
        cx: &mut Context<Self>,
    ) -> std::io::Result<RuneBridgeResponse> {
        let normalized_caps: Vec<String> = declared_capabilities
            .into_iter()
            .map(|c| match c.as_str() {
                "ReadBoundResource" => "read_bound_resource".into(),
                "UpdateBoundObject" => "update_bound_object".into(),
                "PostXanaduFinding" => "post_xanadu_finding".into(),
                "RequestResponsibility" => "request_responsibility".into(),
                "ObservePage" => "observe_page".into(),
                "ReadSignal" => "read_signal".into(),
                "InvokeAudio" => "invoke_audio".into(),
                "InvokeCapture" => "invoke_capture".into(),
                _ => c,
            })
            .collect();
        let mgr = self.rune_companion.as_mut().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Standalone Rune companion is not connected",
            )
        })?;
        let resp = mgr.hot_reload_instrument(&self.theo, program_id, normalized_caps, source_js)?;
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
        Ok(resp)
    }

    /// Drain pending `@platinum/host` Theorem owner operations queued by the standalone
    /// `apps/theo-rune` companion, execute them against `TheoremResourcesClient`, and
    /// deliver authoritative `BridgeOperationReceipt`s back to `apps/theo-rune`.
    #[cfg(unix)]
    pub fn pump_rune_companion_operations(
        &mut self,
        cx: &mut Context<Self>,
    ) -> std::io::Result<usize> {
        let ops = {
            let Some(ref mgr) = self.rune_companion else {
                return Ok(0);
            };
            if !mgr.is_connected() {
                return Ok(0);
            }
            mgr.drain_pending_operations()?
        };
        if ops.is_empty() {
            return Ok(0);
        }

        let Some(client) = self.resources_client.clone() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "No canonical Theorem owner configured for Rune operation execution",
            ));
        };

        let count = ops.len();
        for op in ops {
            let authored_req = match op.operation {
                BridgeOperationKind::UpdateBoundObject => {
                    AuthoredOperationRequest::UpdateBoundObject {
                        request_id: RequestId::new(op.request_id.clone()),
                        resource_ref: ResourceRef::new(op.resource_ref.clone()),
                        summary: op.summary.clone(),
                        body: op.body.clone(),
                        parameters: json!({ "source": "theo-rune" }),
                    }
                }
                BridgeOperationKind::PostXanaduFinding => {
                    AuthoredOperationRequest::PostXanaduFinding {
                        request_id: RequestId::new(op.request_id.clone()),
                        resource_ref: ResourceRef::new(op.resource_ref.clone()),
                        body: op.body.clone(),
                    }
                }
                BridgeOperationKind::RequestResponsibility => {
                    AuthoredOperationRequest::RequestResponsibility {
                        request_id: RequestId::new(op.request_id.clone()),
                        subject_resource: ResourceRef::new(op.resource_ref.clone()),
                        title: op.summary.clone(),
                    }
                }
            };
            let thread_id = self.active_controller_thread_id(cx);
            let agent_id = self.theo.agent_id.clone();
            let page_id = self.cobrowse.page_id.clone();
            let nav_gen = self.cobrowse.current_nav_gen;
            let current_obj = self.shared_object.clone();
            let seq = self.alloc_seq();
            let outcome = self.rt.block_on(run_owner_operation_async(
                &client,
                &authored_req,
                current_obj,
                thread_id,
                agent_id,
                page_id,
                nav_gen,
                seq,
            ));
            let mut receipt = self.apply_owner_operation_outcome(&authored_req, outcome);
            receipt.epoch = op.epoch.max(1);
            if let Some(ref mgr) = self.rune_companion {
                let _ = mgr.deliver_operation_receipt(receipt);
            }
        }
        cx.notify();
        Ok(count)
    }

    /// Simulate an unexpected `SIGKILL` crash on the standalone Rune companion.
    pub fn simulate_rune_companion_crash(&mut self, cx: &mut Context<Self>) {
        if let Some(mgr) = self.rune_companion.as_mut() {
            mgr.simulate_crash_for_test();
        }
        self.status_notice = Some(self.rune_companion_status_label());
        cx.notify();
    }

    /// Detect a crashed standalone Rune companion, cleanly respawn it, and re-sync canonical state.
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

    #[must_use]
    pub fn rune_companion_connected(&self) -> bool {
        self.rune_companion
            .as_ref()
            .is_some_and(RuneCompanionManager::is_connected)
    }

    #[must_use]
    pub fn rune_companion_pid(&self) -> Option<u32> {
        self.rune_companion
            .as_ref()
            .and_then(RuneCompanionManager::connected_pid)
    }

    #[must_use]
    pub fn rune_companion_revision(&self) -> Option<u64> {
        self.rune_companion
            .as_ref()
            .map(RuneCompanionManager::installed_revision)
    }

    #[must_use]
    pub fn rune_companion_epoch(&self) -> Option<u64> {
        self.rune_companion
            .as_ref()
            .map(RuneCompanionManager::epoch)
    }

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

    /// Helper to exercise a closed-view source change & deterministic publication.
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
            &RequestId::new(format!("pub-{}-{}", new_rev.value(), self.alloc_seq())),
            &basis,
            summary,
        ))?;
        Ok(())
    }

    #[must_use]
    pub fn workbench_controller(&self) -> Entity<DesktopController> {
        self.controller.clone()
    }

    fn sync_form_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.page_url.is_empty() && self.url_input.read(cx).value().is_empty() {
            self.url_input
                .update(cx, |s, cx| s.set_value(self.page_url.clone(), window, cx));
        }

        let Some(active_id) = self.theo.active_form_id.clone() else {
            return;
        };
        let Some(proj) = self.theo.forms.projection(&active_id) else {
            return;
        };
        for ctrl in proj.controls {
            if let FormControlSpec::TextNote {
                control_id, text, ..
            } = ctrl
            {
                let key = (active_id.clone(), control_id.clone());
                if let Some((entity, _)) = self.text_note_inputs.get(&key) {
                    if entity.read(cx).value().as_ref() != text.as_str() {
                        self.suppress_note_input_sync = true;
                        entity.update(cx, |s, cx| s.set_value(text, window, cx));
                        self.suppress_note_input_sync = false;
                    }
                } else {
                    let initial = text;
                    let input_entity = cx.new(|cx| InputState::new(window, cx));
                    self.suppress_note_input_sync = true;
                    input_entity.update(cx, |s, cx| s.set_value(initial, window, cx));
                    self.suppress_note_input_sync = false;

                    let pid_sub = active_id.clone();
                    let cid_sub = control_id;
                    let sub = cx.subscribe_in(
                        &input_entity,
                        window,
                        move |this, state, event: &InputEvent, _window, cx| {
                            if matches!(event, InputEvent::Change) && !this.suppress_note_input_sync
                            {
                                let next_val = state.read(cx).value().to_string();
                                let _ = this.dispatch_authored_control_from_ui(
                                    pid_sub.clone(),
                                    &cid_sub,
                                    FormControlValue::Text(next_val),
                                    cx,
                                );
                            }
                        },
                    );
                    self.text_note_inputs.insert(key, (input_entity, sub));
                }
            }
        }
    }
}

enum OwnerOpOutcome {
    ObjectUpdated {
        request_id: RequestId,
        summary: String,
        updated: CanonicalObjectRecord,
    },
    FindingPosted {
        request_id: RequestId,
        resource_ref: ResourceRef,
        finding: XanaduFinding,
    },
    ResponsibilityCreated {
        request_id: RequestId,
        subject_resource: ResourceRef,
        created: MaintainedResponsibility,
    },
    Failed {
        request_id: RequestId,
        summary: String,
        detail: String,
        resource_ref: Option<ResourceRef>,
    },
    Noop,
}

#[allow(clippy::too_many_arguments)]
async fn run_owner_operation_async(
    client: &TheoremResourcesClient,
    op: &AuthoredOperationRequest,
    current_obj: Option<CanonicalObjectRecord>,
    thread_id: ThreadId,
    agent_id: AgentId,
    page_id: BrowserPageId,
    nav_gen: NavigationGeneration,
    seq: u64,
) -> OwnerOpOutcome {
    let now_ms = now_unix_ms();
    match op {
        AuthoredOperationRequest::UpdateBoundObject {
            request_id,
            resource_ref,
            summary,
            body,
            parameters,
        } => {
            let Some(obj) = current_obj else {
                return OwnerOpOutcome::Failed {
                    request_id: request_id.clone(),
                    summary: "Object save failed".into(),
                    detail: "No canonical object loaded in workspace".into(),
                    resource_ref: Some(resource_ref.clone()),
                };
            };
            match client
                .update_object(&obj.object_id, obj.revision, body, parameters.clone())
                .await
            {
                Ok(updated) => OwnerOpOutcome::ObjectUpdated {
                    request_id: request_id.clone(),
                    summary: summary.clone(),
                    updated,
                },
                Err(err) => OwnerOpOutcome::Failed {
                    request_id: request_id.clone(),
                    summary: "Object save failed".into(),
                    detail: err.to_string(),
                    resource_ref: Some(obj.resource_ref),
                },
            }
        }
        AuthoredOperationRequest::PostXanaduFinding {
            request_id,
            resource_ref,
            body,
        } => {
            if let Some(ref obj) = current_obj {
                let create = TheoremXanaduCreate {
                    author: TheoremXanaduActor {
                        principal_id: agent_id.to_string(),
                        kind: TheoremXanaduActorKind::Agent,
                        display_name: Some("Theo".into()),
                        run_id: None,
                    },
                    motivation: "assessing".into(),
                    bodies: vec![TheoremXanaduBody::Textual {
                        text: body.clone(),
                        format: Some("text/plain".into()),
                    }],
                    targets: vec![TheoremXanaduTarget {
                        location: TheoremResourceLocation::live(obj.typed_ref.clone()),
                        selector: None,
                        source_state: None,
                    }],
                    visibility: TheoremXanaduVisibility::Tenant,
                };
                let _ = client
                    .create_xanadu_annotation(request_id.as_str(), &create)
                    .await;
            }

            let pinned_rev = current_obj
                .as_ref()
                .map_or(ObjectRevision(1), |o| o.revision);
            let finding = XanaduFinding {
                annotation_id: format!("ann-{seq}"),
                thread_id,
                author_agent: agent_id,
                author_label: "Theo".into(),
                pointer: XanaduPointer {
                    pointer_id: format!("ptr-{seq}"),
                    resource_ref: resource_ref.clone(),
                    pinned_revision: pinned_rev,
                    selector: ContentSelector::TextQuote {
                        exact: body.chars().take(60).collect(),
                        prefix: None,
                        suffix: None,
                    },
                    page_id: Some(page_id),
                    page_generation: Some(nav_gen),
                    resolution_status: XanaduResolutionStatus::Resolved,
                    excerpt: body.chars().take(80).collect(),
                },
                body: body.clone(),
                placement: "margin".into(),
                created_at_ms: now_ms,
            };
            match client.post_xanadu_finding(&finding).await {
                Ok(saved) => OwnerOpOutcome::FindingPosted {
                    request_id: request_id.clone(),
                    resource_ref: resource_ref.clone(),
                    finding: saved,
                },
                Err(err) => OwnerOpOutcome::Failed {
                    request_id: request_id.clone(),
                    summary: "Finding post failed".into(),
                    detail: err.to_string(),
                    resource_ref: Some(resource_ref.clone()),
                },
            }
        }
        AuthoredOperationRequest::RequestResponsibility {
            request_id,
            subject_resource,
            title,
        } => {
            let rev = current_obj
                .as_ref()
                .map_or(ObjectRevision(1), |o| o.revision);
            let resp = MaintainedResponsibility {
                responsibility_id: ResponsibilityId::new(format!("resp-{seq}")),
                agent_id,
                subject_resource: subject_resource.clone(),
                title: title.clone(),
                lifecycle_generation: 1,
                status: ResponsibilityStatus::Current,
                current_revision: ObjectRevision(1),
                watched_sources: BTreeMap::from([(subject_resource.clone(), rev)]),
                last_receipt: None,
            };
            match client.create_responsibility(&resp).await {
                Ok(created) => OwnerOpOutcome::ResponsibilityCreated {
                    request_id: request_id.clone(),
                    subject_resource: subject_resource.clone(),
                    created,
                },
                Err(err) => OwnerOpOutcome::Failed {
                    request_id: request_id.clone(),
                    summary: "Responsibility registration failed".into(),
                    detail: err.to_string(),
                    resource_ref: Some(subject_resource.clone()),
                },
            }
        }
        AuthoredOperationRequest::ObservePage { .. } => OwnerOpOutcome::Noop,
    }
}

impl Drop for PresenceBrowserView {
    fn drop(&mut self) {
        self.release_direct_surface_leases();
        #[cfg(target_os = "macos")]
        if let Some(ref worker) = self.hub_worker {
            worker.shutdown();
        }
    }
}

impl Focusable for PresenceBrowserView {
    fn focus_handle(&self, _cx: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PresenceBrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_form_inputs(window, cx);

        let theme = cx.theme().clone();
        let active_telegraph = self.cobrowse.active_telegraph.clone();
        let pending_form_approval = self.pending_form_approval.clone();
        let status_notice = self.status_notice.clone();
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
        let shared_object = self.shared_object.clone();
        let unsaved_draft = self.unsaved_draft.clone();
        let findings = self.xanadu_findings.clone();
        let responsibilities = self.responsibilities.clone();

        v_flex()
            .id("platinum-ladybird-presence-panel")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    this.dismiss_on_escape(cx);
                }
            }))
            .w(rems(28.0))
            .min_w(rems(22.0))
            .h_full()
            .overflow_y_scroll()
            .bg(theme.background)
            .border_l_1()
            .border_color(theme.border)
            .p_3()
            .gap_3()
            .child(self.render_header_and_cobrowse_bar(cx))
            .child(self.render_url_bar(cx))
            .when_some(status_notice, |root, notice| {
                root.child(self.render_status_notice(&notice, cx))
            })
            .child(self.render_viewport_card(cx))
            .when_some(active_telegraph, |root, intent| {
                root.child(self.render_telegraphed_intent_card(intent, cx))
            })
            .when_some(pending_form_approval, |root, (pid, req)| {
                root.child(self.render_pending_form_approval_card(&pid, &req, cx))
            })
            .child(self.render_theo_and_authored_form(active_form, cx))
            .when_some(shared_object, |root, obj| {
                root.child(self.render_shared_object_card(obj, unsaved_draft, cx))
            })
            .when(!findings.is_empty(), |root| {
                root.child(self.render_findings_section(findings, cx))
            })
            .when(!responsibilities.is_empty(), |root| {
                root.child(self.render_responsibilities_section(responsibilities, cx))
            })
            .when(!receipts.is_empty(), |root| {
                root.child(self.render_receipts_section(receipts, cx))
            })
    }
}
