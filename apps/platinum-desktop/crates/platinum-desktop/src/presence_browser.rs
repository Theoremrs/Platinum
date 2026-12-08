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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Render, RenderImage, SharedString, StatefulInteractiveElement as _, Styled,
    StyledImage as _, Window, div, img, prelude::FluentBuilder as _, px, rems,
};
use platinum_core::browser::{
    ActionReceipt, BrowserContinuityError, BrowserContinuityRegistry, CoBrowseCoordinator,
    CoBrowseMode, DispatchRefusal, FrameTransferTelemetry, PagePresentationRole, ReceiptOutcome,
    TargetDescriptor, TelegraphedIntent,
};
use platinum_core::identity::{
    AgentId, AgentIdentityProjection, BrowserPageId, ContentSelector, FigureExpressionRecord,
    ObjectRevision, PresentationId, ProgramId, ResponsibilityId,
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
    AccessibilitySnapshot, BrowserInputEvent, GpuCompositeRequest, LadybirdConfig,
    LadybirdDriverError, LadybirdSupervisor,
};
use platinum_theo::runtime::{
    AuthoredOperationRequest, CallbackEnvelope, FormRuntimeError, HostCommand,
};
use platinum_theo::session::{HardwareCapabilityStatus, TheoParticipantSession};
use platinum_theorem::resources::{
    CanonicalObjectRecord, KeepIngestionReceipt, TheoremOwnerError, TheoremResourcesClient,
};
use serde_json::json;

use crate::controller::DesktopController;

/// Live mounted GPUI view uniting:
/// - Real multi-process Ladybird `2026.49.1` viewport + macOS IOSurface/Metal frame import
/// - Watch / Pair / Drive co-browse coordinator + telegraphed intent + human takeover
/// - Pane <-> Detached <-> Read-Only Mirror continuity without reload
/// - Anchored Theo continuing participant + newly authored functional instruments
/// - Shared canonical Theorem object + unsaved draft checkpoint + Xanadu findings + responsibilities
pub struct PresenceBrowserView {
    focus_handle: FocusHandle,
    controller: Entity<DesktopController>,
    pub open: bool,
    pub detached: bool,
    pub mirror_open: bool,
    pub page_url: String,
    pub page_title: String,
    pub a11y_snapshot: Option<AccessibilitySnapshot>,
    pub rendered_frame: Option<Arc<RenderImage>>,
    pub last_telemetry: Option<FrameTransferTelemetry>,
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
    supervisor: Option<LadybirdSupervisor>,
    #[cfg(target_os = "macos")]
    metal_bridge: Option<platinum_ladybird::MetalIosurfaceBridge>,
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
            page_url: String::new(),
            page_title: "No page open".into(),
            a11y_snapshot: None,
            rendered_frame: None,
            last_telemetry: None,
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
            supervisor: None,
            #[cfg(target_os = "macos")]
            metal_bridge: platinum_ladybird::MetalIosurfaceBridge::new(3).ok(),
            resources_client: None,
            rt,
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
        if self.supervisor.is_none() {
            let sup = self
                .rt
                .block_on(LadybirdSupervisor::launch(LadybirdConfig::default()))?;
            self.supervisor = Some(sup);
        }
        let sup = self
            .supervisor
            .as_mut()
            .expect("supervisor initialized above");
        let nav = self.rt.block_on(sup.navigate(url))?;
        let page = sup.page().expect("live page").clone();

        self.page_url = nav.url.clone();
        self.page_title = nav.title.clone();
        self.browser_crashed = false;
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
        self.refresh_live_frame_locked()?;
        self.open = true;
        cx.notify();
        Ok(())
    }

    /// Refresh the live rendered frame from Ladybird through real macOS `IOSurface`
    /// + Apple Metal GPU into a GPUI `RenderImage` (`TR-PTL-07`).
    pub fn refresh_live_frame(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), LadybirdDriverError> {
        self.refresh_live_frame_locked()?;
        cx.notify();
        Ok(())
    }

    fn refresh_live_frame_locked(&mut self) -> Result<(), LadybirdDriverError> {
        let Some(sup) = self.supervisor.as_mut() else {
            return Err(LadybirdDriverError::ProcessCrashed(
                "Ladybird supervisor not started".into(),
            ));
        };
        let imported = self.rt.block_on(sup.capture_rendered_frame())?;
        self.last_telemetry = Some(imported.descriptor.telemetry);

        #[cfg(target_os = "macos")]
        let bgra_for_gpui: Option<(u32, u32, Vec<u8>)> =
            if let Some(bridge) = self.metal_bridge.as_mut() {
                // Publish into real macOS IOSurface + CVPixelBuffer and composite on real Apple Metal GPU!
                let w = imported.descriptor.physical_width.min(640);
                let h = imported.descriptor.physical_height.min(360);
                if bridge
                    .publish_bgra_frame(imported.descriptor.clone(), &imported.bgra_pixels)
                    .is_ok()
                {
                    let reader_id = if self.detached {
                        PresentationId::new("gpui-detached")
                    } else {
                        PresentationId::new("gpui-pane")
                    };
                    if let Ok(gpu_out) = bridge.composite_leased_frame_on_gpu(
                        reader_id,
                        GpuCompositeRequest {
                            target_width: w,
                            target_height: h,
                            corner_radius_px: 8.0,
                            background_rgba: [0.09, 0.11, 0.14, 1.0],
                        },
                    ) {
                        Some((gpu_out.width, gpu_out.height, gpu_out.readback_bgra))
                    } else {
                        Some((
                            imported.descriptor.physical_width,
                            imported.descriptor.physical_height,
                            imported.bgra_pixels,
                        ))
                    }
                } else {
                    Some((
                        imported.descriptor.physical_width,
                        imported.descriptor.physical_height,
                        imported.bgra_pixels,
                    ))
                }
            } else {
                Some((
                    imported.descriptor.physical_width,
                    imported.descriptor.physical_height,
                    imported.bgra_pixels,
                ))
            };

        #[cfg(not(target_os = "macos"))]
        let bgra_for_gpui = Some((
            imported.descriptor.physical_width,
            imported.descriptor.physical_height,
            imported.bgra_pixels,
        ));

        if let Some((w, h, pixels)) = bgra_for_gpui
            && let Some(buf) = image::RgbaImage::from_raw(w, h, pixels)
        {
            let render_img = RenderImage::new([image::Frame::new(buf)]);
            self.rendered_frame = Some(Arc::new(render_img));
        }
        Ok(())
    }

    /// Query W3C accessibility from live Ladybird (`TR-PTL-10`).
    pub fn inspect_accessibility(
        &mut self,
        css: &str,
        cx: &mut Context<Self>,
    ) -> Result<AccessibilitySnapshot, LadybirdDriverError> {
        let sup = self
            .supervisor
            .as_mut()
            .ok_or_else(|| LadybirdDriverError::ProcessCrashed("Ladybird not running".into()))?;
        let snap = self.rt.block_on(sup.query_accessibility(css))?;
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
        let sup = self
            .supervisor
            .as_mut()
            .ok_or_else(|| LadybirdDriverError::ProcessCrashed("Ladybird not running".into()))?;
        let out = self.rt.block_on(sup.send_input(event))?;
        let _ = self.refresh_live_frame_locked();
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

        let outcome = if let Some(sup) = self.supervisor.as_mut() {
            match self
                .rt
                .block_on(sup.send_input(BrowserInputEvent::ClickSelector {
                    css: css.to_string(),
                })) {
                Ok(_) => {
                    let _ = self.refresh_live_frame_locked();
                    (ReceiptOutcome::Succeeded, format!("Completed: {summary}"))
                }
                Err(err) => (ReceiptOutcome::Failed, err.to_string()),
            }
        } else {
            (
                ReceiptOutcome::Failed,
                "Ladybird session unavailable".into(),
            )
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
        let sup = self
            .supervisor
            .as_mut()
            .ok_or_else(|| LadybirdDriverError::ProcessCrashed("Ladybird not running".into()))?;
        self.rt.block_on(sup.execute_js(script, vec![]))
    }

    /// Capture live Ladybird selection + provenance and ingest into canonical
    /// Theorem `/api/resources/v1/keep` (`PTL-AT-06`). Refuses to fake success on
    /// denial (403) or disconnect!
    pub fn keep_selection_to_theorem(
        &mut self,
        fallback_css: &str,
        cx: &mut Context<Self>,
    ) -> Result<KeepIngestionReceipt, TheoremOwnerError> {
        let provenance = if let Some(sup) = self.supervisor.as_mut() {
            self.rt
                .block_on(sup.capture_keep_provenance(fallback_css, 3_000))
                .map_err(|e| TheoremOwnerError::Disconnected(e.to_string()))?
        } else {
            return Err(TheoremOwnerError::Disconnected(
                "No live Ladybird page to capture".into(),
            ));
        };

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

    /// Move the SAME live Ladybird page between docked pane and detached presentation
    /// without reloading or losing DOM/JS/form state (`PTL-AT-11`).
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
        cx.notify();
        Ok(())
    }

    /// Attach or detach a read-only visual mirror sharing the same live page (`PTL-AT-11`).
    pub fn toggle_read_only_mirror(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), BrowserContinuityError> {
        let page_id = self.cobrowse.page_id.clone();
        if !self.mirror_open {
            self.continuity
                .attach_mirror(&page_id, PresentationId::new("gpui-mirror"))?;
            self.mirror_open = true;
        } else {
            self.mirror_open = false;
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
        if let Some(sup) = self.supervisor.as_mut() {
            let _ = sup.force_kill_for_crash_test();
        }
        self.browser_crashed = true;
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
        if let Some(sup) = self.supervisor.as_mut() {
            let relaunched = self.rt.block_on(sup.relaunch())?;
            self.cobrowse.current_process_gen = relaunched.process_generation;
            let _ = self.continuity.mark_relaunched(&self.cobrowse.page_id);
            if !self.page_url.is_empty() {
                let url = self.page_url.clone();
                let _ = self.rt.block_on(sup.navigate(&url))?;
                let _ = self.refresh_live_frame_locked();
            }
            self.browser_crashed = false;
            self.status_notice = Some("Ladybird relaunched cleanly.".into());
            cx.notify();
        }
        Ok(())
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
                            .when_some(frame_img.clone(), |el, rimg| {
                                el.child(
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
                            .when_some(self.last_telemetry, |el, tel| {
                                el.child(div().text_xs().text_color(theme.muted_foreground).child(
                                    format!(
                                        "IOSurface BGRA · {} CPU copy · {} GPU copy · {} KiB",
                                        tel.cpu_copies,
                                        tel.gpu_copies,
                                        tel.bytes_transferred / 1024
                                    ),
                                ))
                            })
                    })
                    // Read-only mirror strip (shares frame, zero resize authority)
                    .when(mirror_open, |box_el| {
                        box_el.child(
                            v_flex()
                                .mt_1()
                                .pt_1()
                                .border_t_1()
                                .border_color(theme.border)
                                .gap_1()
                                .child(div().text_xs().text_color(theme.muted_foreground).child(
                                    "Read-only mirror (shared frame lease, resize disabled)",
                                ))
                                .when_some(frame_img, |el, rimg| {
                                    el.child(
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
