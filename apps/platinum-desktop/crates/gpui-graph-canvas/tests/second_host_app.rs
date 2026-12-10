//! Independent second-host GPUI integration proof (`GWB-MM-T08`, `EXT-010`, `PKG-003`, `DEM-005`).
//!
//! Mounts [`gpui_graph_canvas::GraphCanvasView`] inside a standalone GPUI host entity (`DeltaLabHost`)
//! with ZERO dependency on `platinum-desktop`, `DesktopController`, `ComposerView`, `platinum-core`,
//! or `platinum-theorem`.
//!
//! Verifies:
//! 1. Custom [`ObjectOwner`], [`CanvasStore`], and [`ExecutionOwner`] implementations attached via
//!    [`WorkbenchOwner::with_stores`].
//! 2. Consumer-registered [`OperationExecutor`], [`NodePresenter`], and [`EdgePresenter`].
//! 3. Live [`DesignProfile`] switching (`compact_task` -> `spacious_editorial`) with measured
//!    GPUI bounds feedback and inspectable [`ResolutionExplanation`].
//! 4. Unified single-surface layout (`#gwb-unified-surface`) with non-overlapping floating bottom
//!    steering bar (`viewport_bounds.bottom() <= bottom_overlay_bounds.top()`).
//! 5. Corner minimap (`#gwb-corner-minimap`) active-node following, compact target selection,
//!    **double-click expansion** into the full workspace, steering one named active worker while
//!    its sibling remains untouched, and exposing the resulting canonical artifact on the canvas.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gpui_graph_canvas::{
    ActiveWorkSummary, EdgePresentationStyle, EdgePresenter, GraphCanvasHost, GraphCanvasView,
    NodePresentationContext, NodePresenter,
};
use gpui_graph_workbench::{
    CanvasId, CanvasPoint, CanvasStore, CanvasesState, ConnectionEndpoint, ConnectionTarget,
    DependencyAvailability, ExecutionOwner, ExecutionPolicy, ExecutionRefusal, ExecutionsState,
    GraphConnection, ObjectOwner, ObjectsState, OperationDescriptor, OperationExecutor,
    OperationKindId, OperationRegistry, PlacementId, PlacementTarget, PortId, PortSpec,
    RelationshipKind, TypedValue, ValueType, WorkbenchError, WorkbenchOwner,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _,
    IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestAppContext, Window,
    WindowBounds, WindowOptions, div, point, px, size,
};

const SPECTRUM_TYPE_ID: &str = "delta.telemetry.spectrum";
const FILTER_PEAKS_OP: &str = "delta.telemetry.filter_peaks";

// -----------------------------------------------------------------------------
// 1. Custom Host Storage Owners (proving external storage traits without files)
// -----------------------------------------------------------------------------

#[derive(Default)]
struct AuditedLabObjectOwner {
    state: Mutex<ObjectsState>,
    saves: AtomicUsize,
}

impl ObjectOwner for AuditedLabObjectOwner {
    fn load(&self) -> Result<ObjectsState, WorkbenchError> {
        Ok(self.state.lock().unwrap().clone())
    }
    fn save(&self, candidate: &ObjectsState) -> Result<(), WorkbenchError> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        *self.state.lock().unwrap() = candidate.clone();
        Ok(())
    }
}

#[derive(Default)]
struct AuditedLabCanvasStore {
    state: Mutex<CanvasesState>,
    saves: AtomicUsize,
}

impl CanvasStore for AuditedLabCanvasStore {
    fn load(&self) -> Result<CanvasesState, WorkbenchError> {
        Ok(self.state.lock().unwrap().clone())
    }
    fn save(&self, candidate: &CanvasesState) -> Result<(), WorkbenchError> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        *self.state.lock().unwrap() = candidate.clone();
        Ok(())
    }
}

#[derive(Default)]
struct AuditedLabExecutionOwner {
    state: Mutex<ExecutionsState>,
    saves: AtomicUsize,
}

impl ExecutionOwner for AuditedLabExecutionOwner {
    fn load(&self) -> Result<ExecutionsState, WorkbenchError> {
        Ok(self.state.lock().unwrap().clone())
    }
    fn save(&self, candidate: &ExecutionsState) -> Result<(), WorkbenchError> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        *self.state.lock().unwrap() = candidate.clone();
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// 2. Consumer Domain Operation + Custom NodePresenter & EdgePresenter
// -----------------------------------------------------------------------------

struct FilterPeaksOp {
    threshold_db: Arc<Mutex<i64>>,
}

impl OperationExecutor for FilterPeaksOp {
    fn descriptor(&self) -> OperationDescriptor {
        let ty = ValueType::Custom {
            type_id: SPECTRUM_TYPE_ID.into(),
            label: "Spectrum trace".into(),
        };
        OperationDescriptor {
            kind_id: OperationKindId::new(FILTER_PEAKS_OP),
            title: "Filter spectrum peaks".into(),
            search_aliases: vec!["spectrum".into(), "peaks".into(), "filter".into()],
            purpose: "Extract frequency peaks above the active dB threshold.".into(),
            action_label: "Run peak filter".into(),
            inputs: vec![PortSpec {
                port_id: PortId::new("trace"),
                label: "Input trace".into(),
                value_type: ty.clone(),
                required: true,
                relationship: RelationshipKind::UsesResult,
            }],
            outputs: vec![PortSpec {
                port_id: PortId::new("peaks"),
                label: "Filtered peaks".into(),
                value_type: ty,
                required: true,
                relationship: RelationshipKind::UsesResult,
            }],
            policy: ExecutionPolicy::DeterministicLocal {
                target_label: "Delta Lab DSP worker".into(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        let Some(TypedValue::Custom {
            type_id, payload, ..
        }) = inputs.get(&PortId::new("trace"))
        else {
            return Err(ExecutionRefusal::new(
                "missing_trace",
                "Missing spectrum trace",
                "Connect a spectrum trace",
            ));
        };
        if type_id != SPECTRUM_TYPE_ID {
            return Err(ExecutionRefusal::new(
                "wrong_type",
                "Expected spectrum trace",
                "Connect a spectrum trace",
            ));
        }
        let samples: Vec<i64> = payload
            .get("samples_db")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_i64()).collect())
            .unwrap_or_default();
        let threshold = *self.threshold_db.lock().unwrap();
        let kept: Vec<i64> = samples.into_iter().filter(|&s| s >= threshold).collect();
        let preview = format!("Peaks >= {threshold} dB: {kept:?}");
        Ok(TypedValue::Custom {
            type_id: SPECTRUM_TYPE_ID.into(),
            label: "Spectrum trace".into(),
            preview,
            payload: serde_json::json!({
                "threshold_db": threshold,
                "kept_db": kept,
            }),
        })
    }
}

struct SpectrumNodePresenter;

impl NodePresenter for SpectrumNodePresenter {
    fn id(&self) -> &str {
        "delta.spectrum.node"
    }

    fn matches(&self, target: &PlacementTarget, owner: &WorkbenchOwner) -> bool {
        match target {
            PlacementTarget::Object { object_id } => owner.object(object_id).is_some_and(|o| {
                matches!(
                    &o.value,
                    TypedValue::Custom { type_id, .. } if type_id == SPECTRUM_TYPE_ID
                )
            }),
            PlacementTarget::Result { result_id } => owner.result(result_id).is_some_and(|r| {
                matches!(
                    &r.value,
                    TypedValue::Custom { type_id, .. } if type_id == SPECTRUM_TYPE_ID
                )
            }),
            _ => false,
        }
    }

    fn render(&self, ctx: &NodePresentationContext<'_>, _window: &Window, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let (elem_id, heading, preview) = match &ctx.placement.target {
            PlacementTarget::Object { object_id } => {
                let obj = ctx.owner.object(object_id).unwrap();
                (
                    format!("delta-spectrum-node-{}", object_id.as_str()),
                    obj.title.clone(),
                    obj.value.summary_text(),
                )
            }
            PlacementTarget::Result { result_id } => {
                let res = ctx.owner.result(result_id).unwrap();
                (
                    format!("delta-spectrum-result-{}", result_id.as_str()),
                    "Correlated Spectrum Artifact".to_string(),
                    res.value.summary_text(),
                )
            }
            _ => unreachable!(),
        };
        v_flex()
            .id(SharedString::from(elem_id))
            .aria_label(preview.clone())
            .p_3()
            .gap_1p5()
            .rounded_lg()
            .border_1()
            .border_color(theme.success)
            .bg(theme.background)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().font_semibold().child(heading))
                    .child(Tag::success().xsmall().child("DSP Custom")),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.secondary)
                    .text_xs()
                    .child(preview),
            )
            .test_support()
            .into_any_element()
    }
}

struct SpectrumEdgePresenter;

impl EdgePresenter for SpectrumEdgePresenter {
    fn id(&self) -> &str {
        "delta.spectrum.edge"
    }

    fn style(
        &self,
        connection: &GraphConnection,
        owner: &WorkbenchOwner,
        cx: &App,
    ) -> Option<EdgePresentationStyle> {
        let is_spectrum = match &connection.from {
            ConnectionEndpoint::ObjectOutput { object_id } => {
                owner.object(object_id).is_some_and(|o| {
                    matches!(
                        &o.value,
                        TypedValue::Custom { type_id, .. } if type_id == SPECTRUM_TYPE_ID
                    )
                })
            }
            _ => false,
        };
        is_spectrum.then(|| EdgePresentationStyle {
            stroke_color: cx.theme().success,
            stroke_width_px: 2.6,
            curvature: 0.5,
            dashed: true,
            badge_label: "Streams spectrum".to_string(),
        })
    }
}

// -----------------------------------------------------------------------------
// 3. Independent Second GPUI Host Application (`DeltaLabHost`)
// -----------------------------------------------------------------------------

#[derive(Clone)]
struct LabWorkerRun {
    work_id: String,
    title: String,
    linked_placement: Option<PlacementId>,
    steered_instructions: Vec<String>,
    stopped: bool,
}

struct DeltaLabHost {
    owner: WorkbenchOwner,
    canvas_id: CanvasId,
    filter_step_id: gpui_graph_workbench::StepId,
    filter_placement_id: PlacementId,
    selected_placement: Option<PlacementId>,
    collapsed: bool,
    threshold_db: Arc<Mutex<i64>>,
    workers: Vec<LabWorkerRun>,
    steering_target: Option<String>,
}

impl DeltaLabHost {
    fn apply_steering_instruction(&mut self, instruction: &str, cx: &mut Context<Self>) {
        let Some(target_id) = self.steering_target.clone() else {
            return;
        };
        let Some(worker) = self
            .workers
            .iter_mut()
            .find(|w| w.work_id == target_id && !w.stopped)
        else {
            return;
        };
        worker.steered_instructions.push(instruction.to_string());
        if target_id == "worker-alpha" {
            *self.threshold_db.lock().unwrap() = 80;
            let (_, res) = self
                .owner
                .execute_step_now(&self.canvas_id, &self.filter_step_id)
                .expect("execute steered DSP step");
            let _ = self.owner.place_result_on_canvas(
                &self.canvas_id,
                &res.result_id,
                CanvasPoint::new(760.0, 40.0),
            );
        }
        cx.notify();
    }
}

impl GraphCanvasHost for DeltaLabHost {
    fn owner<'a>(&'a self, _cx: &'a App) -> &'a WorkbenchOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _cx: &App) -> Option<CanvasId> {
        Some(self.canvas_id.clone())
    }

    fn active_placement_id(&self, _cx: &App) -> Option<PlacementId> {
        Some(self.filter_placement_id.clone())
    }

    fn selected_placement_id(&self, _cx: &App) -> Option<PlacementId> {
        self.selected_placement.clone()
    }

    fn select_placement(&mut self, placement_id: Option<PlacementId>, cx: &mut Context<Self>) {
        self.selected_placement = placement_id;
        cx.notify();
    }

    fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    ) {
        let _ = self.owner.move_placement(canvas_id, placement_id, position);
        cx.notify();
    }

    fn is_minimap_collapsed(&self, _cx: &App) -> bool {
        self.collapsed
    }

    fn set_minimap_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.collapsed = collapsed;
        cx.notify();
    }

    fn active_work_summaries(&self, _cx: &App) -> Vec<ActiveWorkSummary> {
        self.workers
            .iter()
            .filter(|w| !w.stopped)
            .map(|w| ActiveWorkSummary {
                work_id: w.work_id.clone(),
                title: w.title.clone(),
                status_label: if w.steered_instructions.is_empty() {
                    "Running".to_string()
                } else {
                    "Effect verified".to_string()
                },
                linked_placement: w.linked_placement.clone(),
                is_selected_target: self.steering_target.as_deref() == Some(w.work_id.as_str()),
                latest_stage_badge: None,
                output_preview: None,
            })
            .collect()
    }

    fn select_active_work_target(&mut self, work_id: &str, cx: &mut Context<Self>) {
        self.steering_target = Some(work_id.to_string());
        cx.notify();
    }

    fn stop_active_work(&mut self, work_id: &str, cx: &mut Context<Self>) {
        if let Some(w) = self.workers.iter_mut().find(|w| w.work_id == work_id) {
            w.stopped = true;
        }
        cx.notify();
    }

    fn render_bottom_overlay(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let target_label = self
            .steering_target
            .clone()
            .unwrap_or_else(|| "none".to_string());
        Some(
            div()
                .w_full()
                .px_6()
                .pb_3()
                .pt_1()
                .child(
                    h_flex()
                        .id("delta-lab-unified-composer")
                        .px_4()
                        .py_2p5()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .id("delta-lab-target-indicator")
                                .aria_label(format!("Target: {target_label}"))
                                .text_xs()
                                .child(format!("Delta Lab Steering Target: {target_label}"))
                                .test_support(),
                        ),
                )
                .into_any_element(),
        )
    }
}

struct SecondHostRootView {
    host: Entity<DeltaLabHost>,
    canvas: Entity<GraphCanvasView<DeltaLabHost>>,
}

impl Render for SecondHostRootView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let host_steer = self.host.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().font_semibold().child("Delta Lab Host"))
                    .child(
                        Button::new("delta-lab-send-steer")
                            .primary()
                            .xsmall()
                            .label("Apply 80 dB threshold to target")
                            .on_click(move |_, _, cx| {
                                host_steer.update(cx, |h, cx| {
                                    h.apply_steering_instruction("Set threshold to 80 dB", cx);
                                });
                            }),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.canvas.clone()))
    }
}

#[gpui_kit::test]
fn second_independent_gpui_host_mounts_canvas_custom_presenters_profiles_minimap_double_click_and_steers_artifact(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });

    let obj_store = Arc::new(AuditedLabObjectOwner::default());
    let canvas_store = Arc::new(AuditedLabCanvasStore::default());
    let exec_store = Arc::new(AuditedLabExecutionOwner::default());

    struct ObjAdapter(Arc<AuditedLabObjectOwner>);
    impl ObjectOwner for ObjAdapter {
        fn load(&self) -> Result<ObjectsState, WorkbenchError> {
            self.0.load()
        }
        fn save(&self, c: &ObjectsState) -> Result<(), WorkbenchError> {
            self.0.save(c)
        }
    }
    struct CanvasAdapter(Arc<AuditedLabCanvasStore>);
    impl CanvasStore for CanvasAdapter {
        fn load(&self) -> Result<CanvasesState, WorkbenchError> {
            self.0.load()
        }
        fn save(&self, c: &CanvasesState) -> Result<(), WorkbenchError> {
            self.0.save(c)
        }
    }
    struct ExecAdapter(Arc<AuditedLabExecutionOwner>);
    impl ExecutionOwner for ExecAdapter {
        fn load(&self) -> Result<ExecutionsState, WorkbenchError> {
            self.0.load()
        }
        fn save(&self, c: &ExecutionsState) -> Result<(), WorkbenchError> {
            self.0.save(c)
        }
    }

    let threshold = Arc::new(Mutex::new(60_i64));
    let mut reg = OperationRegistry::new();
    reg.register(Arc::new(FilterPeaksOp {
        threshold_db: Arc::clone(&threshold),
    }));

    let mut owner = WorkbenchOwner::with_stores(
        Box::new(ObjAdapter(Arc::clone(&obj_store))),
        Box::new(CanvasAdapter(Arc::clone(&canvas_store))),
        Box::new(ExecAdapter(Arc::clone(&exec_store))),
        reg,
        DependencyAvailability::new(),
    )
    .expect("construct custom-store owner");

    let canvas_rec = owner.create_canvas("RF Spectrum Pipeline", None).unwrap();
    let (trace_obj, trace_pl) = owner
        .add_object_to_canvas(
            &canvas_rec.canvas_id,
            "Antenna A Trace",
            TypedValue::Custom {
                type_id: SPECTRUM_TYPE_ID.into(),
                label: "Spectrum trace".into(),
                preview: "Samples: [52, 74, 91, 84] dB".into(),
                payload: serde_json::json!({ "samples_db": [52, 74, 91, 84] }),
            },
            CanvasPoint::new(28.0, 32.0),
        )
        .unwrap();
    let (filter_step, filter_pl) = owner
        .add_step_to_canvas(
            &canvas_rec.canvas_id,
            &OperationKindId::new(FILTER_PEAKS_OP),
            None,
            CanvasPoint::new(380.0, 32.0),
        )
        .unwrap();
    let conn = owner
        .connect(
            &canvas_rec.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: trace_obj.object_id.clone(),
            },
            ConnectionTarget::StepInput {
                step_id: filter_step.step_id.clone(),
                port_id: PortId::new("trace"),
            },
        )
        .unwrap();

    let (win_handle, root_view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1200.0), px(760.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                let host = cx.new(|_| DeltaLabHost {
                    owner,
                    canvas_id: canvas_rec.canvas_id.clone(),
                    filter_step_id: filter_step.step_id.clone(),
                    filter_placement_id: filter_pl.clone(),
                    selected_placement: Some(trace_pl.clone()),
                    collapsed: true, // Start in corner minimap collapsed mode!
                    threshold_db: threshold,
                    workers: vec![
                        LabWorkerRun {
                            work_id: "worker-alpha".into(),
                            title: "DSP Peak Worker Alpha".into(),
                            linked_placement: Some(filter_pl),
                            steered_instructions: Vec::new(),
                            stopped: false,
                        },
                        LabWorkerRun {
                            work_id: "worker-beta".into(),
                            title: "Background Calibration Beta".into(),
                            linked_placement: None,
                            steered_instructions: Vec::new(),
                            stopped: false,
                        },
                    ],
                    steering_target: None,
                });
                let canvas = cx.new(|cx| {
                    let mut view = GraphCanvasView::new(host.clone(), window, cx);
                    view.register_node_presenter(Arc::new(SpectrumNodePresenter), cx);
                    view.register_edge_presenter(Arc::new(SpectrumEdgePresenter), cx);
                    view
                });
                cx.new(|_| SecondHostRootView { host, canvas })
            },
        )
        .expect("open independent second host window")
    });

    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. Starts in corner minimap collapsed mode with unified surface & bottom overlay.
        assert!(window.try_find("gwb-unified-surface").is_some());
        assert!(window.try_find("gwb-corner-minimap").is_some());

        // Enable active-node following and choose `worker-alpha` directly from the corner minimap.
        window.click("gwb-minimap-follow-active", cx);
        window.click("gwb-minimap-steer-worker-alpha", cx);
        window.render_frame(cx);
        let target_label = window
            .find("delta-lab-target-indicator")
            .label()
            .unwrap_or_default()
            .to_string();
        assert!(target_label.contains("worker-alpha"));

        // 2. Double-click the corner minimap to expand into the full spatial workspace!
        let minimap_bounds = window.find("gwb-corner-minimap").bounds();
        let center = point(
            minimap_bounds.origin.x + px(24.0),
            minimap_bounds.origin.y + px(14.0),
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            }),
            cx,
        );
        window.render_frame(cx);

        let canvas_entity = root_view.read(cx).canvas.clone();
        let host_entity = root_view.read(cx).host.clone();
        assert!(
            !host_entity.read(cx).collapsed,
            "double-clicking corner minimap must expand workspace"
        );

        // 3. Consumer custom NodePresenter and EdgePresenter rendered on the full canvas!
        let custom_node_id = SharedString::from(format!(
            "delta-spectrum-node-{}",
            trace_obj.object_id.as_str()
        ));
        assert!(
            window.try_find(custom_node_id).is_some(),
            "consumer NodePresenter must render custom spectrum card"
        );
        let custom_edge_id =
            SharedString::from(format!("gwb-wire-label-{}", conn.connection_id.as_str()));
        let edge_label = window
            .find(custom_edge_id)
            .label()
            .unwrap_or_default()
            .to_string();
        assert_eq!(
            edge_label, "Streams spectrum",
            "consumer EdgePresenter must supply custom relationship pill"
        );

        // 4. Verify non-overlapping viewport vs bottom overlay on ONE unified surface,
        //    then switch DesignProfile (`compact_task` -> `spacious_editorial`) and check explanation!
        let vp_b = canvas_entity
            .read(cx)
            .viewport_bounds()
            .expect("viewport bounds");
        let ov_b = canvas_entity
            .read(cx)
            .bottom_overlay_bounds()
            .expect("overlay bounds");
        assert!(
            vp_b.bottom() <= ov_b.top() + px(0.5),
            "interactive canvas viewport ({vp_b:?}) must never be occluded by floating overlay ({ov_b:?})"
        );

        let exp_before = canvas_entity
            .read(cx)
            .last_resolution_explanation()
            .expect("resolution explanation")
            .clone();
        assert_eq!(exp_before.profile_id, "compact_task");
        assert!((exp_before.card_width_px - 232.0).abs() < 0.5);

        window.click("gwb-cycle-design-profile", cx);
        window.render_frame(cx);
        let exp_after = canvas_entity
            .read(cx)
            .last_resolution_explanation()
            .expect("updated resolution explanation")
            .clone();
        assert_eq!(exp_after.profile_id, "spacious_editorial");
        assert!(exp_after.card_width_px > exp_before.card_width_px);

        // 5. Steer `worker-alpha` -> produces correlated spectrum artifact on canvas while
        //    sibling `worker-beta` remains untouched!
        window.click("delta-lab-send-steer", cx);
        window.render_frame(cx);

        let results = host_entity.read(cx).owner.all_results();
        assert_eq!(results.len(), 1);
        let artifact_id = results[0].result_id.clone();
        assert_eq!(
            results[0].value.summary_text(),
            "Peaks >= 80 dB: [91, 84]"
        );
        let artifact_elem =
            SharedString::from(format!("delta-spectrum-result-{}", artifact_id.as_str()));
        assert!(
            window.try_find(artifact_elem).is_some(),
            "steered work's resulting artifact must render through consumer NodePresenter on canvas"
        );
        assert!(
            host_entity.read(cx).workers[1]
                .steered_instructions
                .is_empty(),
            "sibling worker-beta must remain untouched"
        );

        // 6. Keyboard relocation: focus unified surface and nudge selected node right with ArrowRight.
        let before_pos = host_entity
            .read(cx)
            .owner
            .canvas(&host_entity.read(cx).canvas_id)
            .unwrap()
            .placements[0]
            .position;
        canvas_entity.update(cx, |v, cx| v.set_follow_active_node(false, cx));
        let drag_grip = SharedString::from(format!(
            "gwb-node-drag-{}",
            host_entity
                .read(cx)
                .selected_placement
                .as_ref()
                .unwrap()
                .as_str()
        ));
        let grip_bounds = window.find(drag_grip).bounds();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(grip_bounds.origin.x + px(4.0), grip_bounds.origin.y + px(4.0)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_keystroke(Keystroke::parse("right").unwrap(), cx);
        window.render_frame(cx);
        let after_pos = host_entity
            .read(cx)
            .owner
            .canvas(&host_entity.read(cx).canvas_id)
            .unwrap()
            .placements[0]
            .position;
        assert!(
            after_pos.x > before_pos.x,
            "keyboard ArrowRight must relocate selected card via custom CanvasStore ({before_pos:?} -> {after_pos:?})"
        );
    })
    .expect("run second host assertions");

    assert!(obj_store.saves.load(Ordering::SeqCst) >= 1);
    assert!(canvas_store.saves.load(Ordering::SeqCst) >= 4);
    assert!(exec_store.saves.load(Ordering::SeqCst) >= 2);

    cx.update_window(win_handle, |_, window, _| window.remove_window())
        .expect("close second host window");
    drop(root_view);
    cx.run_until_parked();
}
