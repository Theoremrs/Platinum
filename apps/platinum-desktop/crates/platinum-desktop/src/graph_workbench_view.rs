//! Native GPUI Graph Workbench view (`GWB-MM-001`..`008`, `T01`..`T06`) mounted on the
//! public standalone [`gpui_graph_canvas::GraphCanvasView`].
//!
//! Design commitments from `PLATINUM-MENTAL-MODEL-AMENDMENT-1.0.md` and PR #32 review repairs:
//! - **Single unified surface**: the spatial dot-grid canvas (`#gwb-unified-surface`), floating
//!   quiet context header, interactive nodes/wires, persistent corner minimap (`#gwb-corner-minimap`
//!   with active-node following and double-click expansion), and floating multiline composer
//!   (`#gwb-composer-slot` -> `#platinum-composer`) all share ONE continuous surface with zero
//!   split background shelves or horizontal divider walls, while preserving strict non-overlapping
//!   exclusion bounds (`viewport_bounds.bottom() <= composer_slot_bounds.top()`).
//! - **Public reusable boundary**: Platinum implements [`GraphCanvasHost`] via
//!   [`PlatinumWorkbenchHost`] rather than keeping a private application-only spatial canvas.
//! - **Cold-start usable & truthful**: opens from ordinary idle Platinum without pre-created
//!   canvases, inputs, operations, connections, models, credentials, or triggers; preserves
//!   negative fractional currency signs (`-0.50`) through [`format_cents_plain`]; separates
//!   post-application output (`OutputAfterApplied`) from correlated effect (`EffectVerified`).

use std::collections::BTreeSet;

use gpui_graph_canvas::{ActiveWorkSummary, GraphCanvasHost, GraphCanvasView, HostNodeRenderArgs};
use gpui_graph_workbench::{
    CanvasId, CanvasPoint, CanvasRecord, ConnectionEndpoint, ConnectionTarget, CurrencyCode,
    ExecutionPolicy, ExecutionRunStatus, ObjectId, PlacementId, PlacementTarget, RelationshipKind,
    ResultFreshness, ResultId, StepId, StepReadiness, TypedValue, WorkbenchContextMode,
    WorkbenchOwner, format_cents_plain,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _,
    Styled, Subscription, Window, div, prelude::FluentBuilder as _, rems,
};
use platinum_core::stream::{MessagePart, RunPhase, SteeringStage};

use crate::composer::ComposerView;
use crate::controller::DesktopController;
use crate::icons::{AppIcon, app_icon_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddInputKind {
    NumericList,
    CurrencyScalar,
    TextNote,
}

/// Platinum's adapter implementing the public [`GraphCanvasHost`] boundary for
/// [`GraphCanvasView`].
pub struct PlatinumWorkbenchHost {
    controller: Entity<DesktopController>,
    composer: Entity<ComposerView>,

    new_canvas_title_input: Entity<InputState>,
    add_input_open: bool,
    add_input_kind: AddInputKind,
    selected_currency: CurrencyCode,
    input_label_field: Entity<InputState>,
    input_value_field: Entity<InputState>,

    add_step_open: bool,
    step_search_input: Entity<InputState>,

    editing_object_id: Option<ObjectId>,
    edit_values_input: Entity<InputState>,

    reusing_result_id: Option<ResultId>,
    reuse_budget_input: Entity<InputState>,

    placing_result_id: Option<ResultId>,
    other_canvas_title_input: Entity<InputState>,

    _subscriptions: Vec<Subscription>,
}

/// First-class native GPUI Graph Workbench view mounting the standalone reusable
/// [`GraphCanvasView<PlatinumWorkbenchHost>`].
pub struct GraphWorkbenchView {
    host: Entity<PlatinumWorkbenchHost>,
    canvas_view: Entity<GraphCanvasView<PlatinumWorkbenchHost>>,

    new_canvas_title_input: Entity<InputState>,
    input_label_field: Entity<InputState>,
    input_value_field: Entity<InputState>,
    step_search_input: Entity<InputState>,
    edit_values_input: Entity<InputState>,
    reuse_budget_input: Entity<InputState>,
    other_canvas_title_input: Entity<InputState>,
}

impl GraphWorkbenchView {
    pub fn new(
        controller: Entity<DesktopController>,
        composer: Entity<ComposerView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let new_canvas_title_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Canvas title (optional, e.g. Project estimate)")
        });
        let input_label_field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Label (e.g. Estimate items)"));
        let input_value_field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Numbers separated by commas (e.g. 120, 80, 50)")
        });
        let step_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search steps (total, sum, budget, subtract, convert, manual)…")
        });
        let edit_values_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Amount or comma-separated amounts (e.g. 120, 100, 50 or -0.50)")
        });
        let reuse_budget_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Budget amount (e.g. 300)")
                .default_value("300")
        });
        let other_canvas_title_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Target canvas title (e.g. Summary)")
                .default_value("Summary canvas")
        });

        let host_title = new_canvas_title_input.clone();
        let host_label = input_label_field.clone();
        let host_value = input_value_field.clone();
        let host_search = step_search_input.clone();
        let host_edit = edit_values_input.clone();
        let host_budget = reuse_budget_input.clone();
        let host_other = other_canvas_title_input.clone();

        let host = cx.new(|cx| {
            let search_sub = cx.subscribe(&host_search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());
            PlatinumWorkbenchHost {
                controller,
                composer,
                new_canvas_title_input: host_title,
                add_input_open: false,
                add_input_kind: AddInputKind::NumericList,
                selected_currency: CurrencyCode::usd(),
                input_label_field: host_label,
                input_value_field: host_value,
                add_step_open: false,
                step_search_input: host_search,
                editing_object_id: None,
                edit_values_input: host_edit,
                reusing_result_id: None,
                reuse_budget_input: host_budget,
                placing_result_id: None,
                other_canvas_title_input: host_other,
                _subscriptions: vec![search_sub, ctrl_sub],
            }
        });

        let canvas_view = cx.new(|cx| GraphCanvasView::new(host.clone(), window, cx));

        Self {
            host,
            canvas_view,
            new_canvas_title_input,
            input_label_field,
            input_value_field,
            step_search_input,
            edit_values_input,
            reuse_budget_input,
            other_canvas_title_input,
        }
    }

    pub fn host(&self) -> &Entity<PlatinumWorkbenchHost> {
        &self.host
    }

    pub fn canvas_view(&self) -> &Entity<GraphCanvasView<PlatinumWorkbenchHost>> {
        &self.canvas_view
    }

    pub fn unified_surface_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.canvas_view.read(cx).surface_bounds()
    }

    pub fn canvas_viewport_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.canvas_view.read(cx).viewport_bounds()
    }

    pub fn composer_slot_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.canvas_view.read(cx).bottom_overlay_bounds()
    }

    pub fn new_canvas_title_input(&self) -> Entity<InputState> {
        self.new_canvas_title_input.clone()
    }

    pub fn input_label_field(&self) -> Entity<InputState> {
        self.input_label_field.clone()
    }

    pub fn input_value_field(&self) -> Entity<InputState> {
        self.input_value_field.clone()
    }

    pub fn step_search_input(&self) -> Entity<InputState> {
        self.step_search_input.clone()
    }

    pub fn edit_values_input(&self) -> Entity<InputState> {
        self.edit_values_input.clone()
    }

    pub fn reuse_budget_input(&self) -> Entity<InputState> {
        self.reuse_budget_input.clone()
    }

    pub fn other_canvas_title_input(&self) -> Entity<InputState> {
        self.other_canvas_title_input.clone()
    }
}

impl Render for GraphWorkbenchView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("platinum-graph-workbench")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(self.canvas_view.clone())
            .test_support()
    }
}

impl GraphCanvasHost for PlatinumWorkbenchHost {
    fn owner<'a>(&'a self, cx: &'a App) -> &'a WorkbenchOwner {
        &self.controller.read(cx).workbench
    }

    fn active_canvas_id(&self, cx: &App) -> Option<CanvasId> {
        self.controller.read(cx).active_workbench_canvas.clone()
    }

    fn active_placement_id(&self, cx: &App) -> Option<PlacementId> {
        let ctrl = self.controller.read(cx);
        let cid = ctrl.active_workbench_canvas.as_ref()?;
        let canvas = ctrl.workbench.canvas(cid)?;
        for step_id in ctrl.workbench_pending_runs.keys() {
            if let Some(pl) = canvas.placements.iter().find(|p| {
                matches!(
                    &p.target,
                    PlacementTarget::Step { step_id: s } if s == step_id
                )
            }) {
                return Some(pl.placement_id.clone());
            }
        }
        ctrl.workbench_selected_placement.clone()
    }

    fn selected_placement_id(&self, cx: &App) -> Option<PlacementId> {
        self.controller
            .read(cx)
            .workbench_selected_placement
            .clone()
    }

    fn select_placement(&mut self, placement_id: Option<PlacementId>, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.workbench_selected_placement = placement_id;
            cx.notify();
        });
    }

    fn move_placement(
        &mut self,
        _canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |ctrl, cx| {
            let _ = ctrl.move_workbench_placement(placement_id, position, cx);
        });
    }

    fn is_minimap_collapsed(&self, cx: &App) -> bool {
        self.controller.read(cx).workbench_compact_mode
    }

    fn set_minimap_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.set_workbench_compact_mode(collapsed, cx);
        });
    }

    fn active_work_summaries(&self, cx: &App) -> Vec<ActiveWorkSummary> {
        let ctrl = self.controller.read(cx);
        let target_run = ctrl
            .workbench_steering_target
            .as_ref()
            .map(|(_, rid)| rid.clone());
        ctrl.active_agent_runs()
            .into_iter()
            .map(|(tkey, run_id, title, env_label, phase)| {
                let phase_label = match phase {
                    RunPhase::Accepted => "Accepted",
                    RunPhase::ProviderActive => "Running",
                    RunPhase::WaitingForUser => "Needs input",
                    RunPhase::SettlementPending => "Finishing",
                    _ => "Active",
                };
                let latest_stage_badge = ctrl.catalog.thread(&tkey).and_then(|t| {
                    t.steering_records
                        .iter()
                        .rev()
                        .find(|r| r.target_run_id == run_id)
                        .map(|r| short_steering_stage_badge(&r.stage))
                });
                ActiveWorkSummary {
                    work_id: run_id.as_str().to_string(),
                    title,
                    status_label: format!("{phase_label} · {env_label}"),
                    linked_placement: None,
                    is_selected_target: target_run.as_ref() == Some(&run_id),
                    latest_stage_badge,
                    output_preview: None,
                }
            })
            .collect()
    }

    fn select_active_work_target(&mut self, work_id: &str, cx: &mut Context<Self>) {
        let found = self
            .controller
            .read(cx)
            .active_agent_runs()
            .into_iter()
            .find(|(_, rid, ..)| rid.as_str() == work_id)
            .map(|(k, r, ..)| (k, r));
        if let Some((tkey, run_id)) = found {
            self.controller.update(cx, |ctrl, cx| {
                ctrl.select_workbench_steering_target(tkey, run_id, cx);
            });
        }
    }

    fn stop_active_work(&mut self, work_id: &str, cx: &mut Context<Self>) {
        let found = self
            .controller
            .read(cx)
            .active_agent_runs()
            .into_iter()
            .find(|(_, rid, ..)| rid.as_str() == work_id)
            .map(|(k, r, ..)| (k, r));
        if let Some((tkey, run_id)) = found {
            self.controller.update(cx, |ctrl, cx| {
                let _ = ctrl.stop_specific_run_async(tkey, run_id, cx);
            });
        }
    }

    fn render_top_chrome(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let cid = self.controller.read(cx).active_workbench_canvas.clone()?;
        Some(self.render_canvas_top_chrome(&cid, cx))
    }

    fn render_landing(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(self.render_home(cx).into_any_element())
    }

    fn render_empty_canvas(
        &mut self,
        _canvas: &CanvasRecord,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let border_col = theme.border;
        let popover_bg = theme.popover.opacity(0.94);
        let theme_muted = theme.muted_foreground;
        let v_in = cx.entity();
        let v_step = cx.entity();
        Some(
            v_flex()
                .id("gwb-empty-canvas")
                .size_full()
                .min_h_0()
                .items_center()
                .justify_center()
                .p_6()
                .child(
                    v_flex()
                        .max_w(rems(30.0))
                        .p_5()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(border_col)
                        .bg(popover_bg)
                        .shadow_sm()
                        .child(
                            div()
                                .text_base()
                                .font_semibold()
                                .child("Empty saved canvas"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme_muted)
                                .child(
                                    "Add an input (such as a numeric list) and a step (such as Total), then connect them and run when you are ready.",
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("gwb-empty-add-input")
                                        .primary()
                                        .small()
                                        .icon(app_icon_name(AppIcon::Plus))
                                        .label("Add input")
                                        .on_click(move |_, _, cx| {
                                            v_in.update(cx, |v, cx| {
                                                v.add_input_open = true;
                                                v.add_step_open = false;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("gwb-empty-add-step")
                                        .outline()
                                        .small()
                                        .icon(app_icon_name(AppIcon::Sparkles))
                                        .label("Add step")
                                        .on_click(move |_, _, cx| {
                                            v_step.update(cx, |v, cx| {
                                                v.add_step_open = true;
                                                v.add_input_open = false;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                )
                .test_support()
                .into_any_element(),
        )
    }

    fn render_alternate_mode(
        &mut self,
        canvas: &CanvasRecord,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match self.controller.read(cx).workbench_context_mode {
            WorkbenchContextMode::Plan => None,
            WorkbenchContextMode::Operate => Some(
                v_flex()
                    .id("gwb-operate-panel")
                    .size_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .gap_3()
                    .child(self.render_active_runs_overview(false, cx))
                    .test_support()
                    .into_any_element(),
            ),
            WorkbenchContextMode::History => Some(
                self.render_history_panel(&canvas.canvas_id, cx)
                    .into_any_element(),
            ),
        }
    }

    fn render_collapsed_overview(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(
            self.render_active_runs_overview(true, cx)
                .into_any_element(),
        )
    }

    fn render_host_node(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match &args.placement.target {
            PlacementTarget::Object { object_id } => Some(
                self.render_object_card(args.placement.placement_id.clone(), object_id, cx)
                    .into_any_element(),
            ),
            PlacementTarget::Step { step_id } => {
                let (pending_source, available_sources) = {
                    let ctrl = self.controller.read(cx);
                    (
                        ctrl.workbench_pending_connect_source.clone(),
                        collect_canvas_sources(args.canvas, &ctrl.workbench),
                    )
                };
                Some(
                    self.render_step_card(
                        &args.canvas.canvas_id,
                        args.placement.placement_id.clone(),
                        step_id,
                        pending_source.as_ref(),
                        &available_sources,
                        cx,
                    )
                    .into_any_element(),
                )
            }
            PlacementTarget::Result { result_id } => Some(
                self.render_result_card(
                    &args.canvas.canvas_id,
                    args.placement.placement_id.clone(),
                    result_id,
                    cx,
                )
                .into_any_element(),
            ),
            PlacementTarget::Machine { .. } | PlacementTarget::ActiveRun { .. } => None,
        }
    }

    fn render_bottom_overlay(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(self.composer.clone().into_any_element())
    }
}

impl PlatinumWorkbenchHost {
    fn submit_new_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_label = self.input_label_field.read(cx).value().trim().to_string();
        let raw_val = self.input_value_field.read(cx).value().trim().to_string();
        let currency = self.selected_currency.clone();
        let res = match self.add_input_kind {
            AddInputKind::NumericList => {
                let title = if raw_label.is_empty() {
                    "Estimate items".to_string()
                } else {
                    raw_label
                };
                self.controller.update(cx, |ctrl, cx| {
                    ctrl.add_workbench_numeric_list(title, &raw_val, currency, cx)
                })
            }
            AddInputKind::CurrencyScalar => {
                let title = if raw_label.is_empty() {
                    "Budget".to_string()
                } else {
                    raw_label
                };
                self.controller.update(cx, |ctrl, cx| {
                    ctrl.add_workbench_currency_amount(title, &raw_val, currency, cx)
                })
            }
            AddInputKind::TextNote => {
                let title = if raw_label.is_empty() {
                    "Project note".to_string()
                } else {
                    raw_label
                };
                self.controller.update(cx, |ctrl, cx| {
                    ctrl.add_workbench_text_note(title, raw_val, cx)
                })
            }
        };
        if res.is_ok() {
            self.input_label_field
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.input_value_field
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.add_input_open = false;
            cx.notify();
        }
    }

    fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (canvases, has_active_runs, last_error, last_notice) = {
            let ctrl = self.controller.read(cx);
            (
                ctrl.workbench
                    .list_canvases()
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                !ctrl.active_agent_runs().is_empty(),
                ctrl.last_error.clone(),
                ctrl.last_notice.clone(),
            )
        };
        let active_runs_section = has_active_runs.then(|| {
            self.render_active_runs_overview(false, cx)
                .into_any_element()
        });
        let theme = cx.theme();

        let ctrl_create = self.controller.clone();
        let title_in = self.new_canvas_title_input.clone();

        v_flex()
            .id("gwb-home")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .gap_4()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .flex_wrap()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xl().font_semibold().child("Graph Workbench"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        "Arrange inputs, connect steps, and inspect results on one continuous workspace. Creating or opening a canvas never runs work automatically.",
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .w(rems(16.0))
                                    .child(Input::new(&self.new_canvas_title_input).small()),
                            )
                            .child(
                                Button::new("gwb-new-canvas")
                                    .primary()
                                    .small()
                                    .icon(app_icon_name(AppIcon::Plus))
                                    .label("New canvas")
                                    .on_click(move |_, window, cx| {
                                        let title = title_in.read(cx).value().to_string();
                                        let created = ctrl_create.update(cx, |ctrl, cx| {
                                            ctrl.create_workbench_canvas(title, None, cx)
                                        });
                                        if created.is_ok() {
                                            title_in.update(cx, |s, cx| {
                                                s.set_value(String::new(), window, cx);
                                            });
                                        }
                                    }),
                            ),
                    ),
            )
            .when_some(last_error, |el, err| {
                el.child(Alert::error("gwb-home-error", err))
            })
            .when_some(last_notice, |el, note| {
                el.child(
                    div()
                        .id("gwb-home-notice")
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover.opacity(0.92))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note)
                        .test_support(),
                )
            })
            .when_some(active_runs_section, |el, sec| el.child(sec))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("SAVED CANVASES"),
                    )
                    .when(canvases.is_empty(), |col| {
                        col.child(
                            v_flex()
                                .id("gwb-home-empty")
                                .p_5()
                                .gap_2()
                                .rounded_lg()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.popover.opacity(0.92))
                                .shadow_sm()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .child("No saved canvases yet"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(
                                            "Click New canvas to start a saved work area. No model, credentials, program, or trigger is required.",
                                        ),
                                )
                                .test_support(),
                        )
                    })
                    .children(canvases.into_iter().map(|canvas_rec| {
                        let cid = canvas_rec.canvas_id.clone();
                        let ctrl_open = self.controller.clone();
                        let item_count = canvas_rec.placements.len();
                        let conn_count = canvas_rec.connections.len();
                        let space_label = canvas_rec
                            .space_id
                            .as_ref()
                            .map(|s| format!("Space: {}", s.as_str()))
                            .unwrap_or_else(|| "Free canvas".to_string());
                        h_flex()
                            .id(SharedString::from(format!(
                                "gwb-saved-canvas-{}",
                                canvas_rec.canvas_id.as_str()
                            )))
                            .px_4()
                            .py_3()
                            .rounded_lg()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover.opacity(0.92))
                            .shadow_sm()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_medium()
                                            .child(canvas_rec.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "{space_label} · {item_count} item(s) · {conn_count} connection(s) · Reopening reads saved work without running"
                                            )),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "gwb-open-canvas-{}",
                                    canvas_rec.canvas_id.as_str()
                                )))
                                .outline()
                                .xsmall()
                                .label("Open")
                                .on_click(move |_, _, cx| {
                                    let id = cid.clone();
                                    ctrl_open.update(cx, |ctrl, cx| {
                                        ctrl.open_workbench_canvas(id, cx);
                                    });
                                }),
                            )
                            .test_support()
                    })),
            )
            .test_support()
    }

    fn render_active_runs_overview(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let active_runs = ctrl.active_agent_runs();
        let targeted_run_id = ctrl
            .workbench_steering_target
            .as_ref()
            .map(|(_, rid)| rid.clone());
        let active_canvas_summary = ctrl
            .active_workbench_canvas
            .as_ref()
            .and_then(|cid| ctrl.workbench.canvas(cid))
            .map(|c| (c.title.clone(), c.placements.len(), c.connections.len()));
        let ctrl_expand = self.controller.clone();

        v_flex()
            .id(if compact {
                "gwb-compact-overview"
            } else {
                "gwb-active-runs-strip"
            })
            .p_3p5()
            .gap_2p5()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover.opacity(0.94))
            .shadow_sm()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.muted_foreground)
                                    .child(if compact {
                                        "COMPACT ACTIVE-WORK OVERVIEW"
                                    } else {
                                        "ACTIVE AGENT RUNS"
                                    }),
                            )
                            .when_some(
                                active_canvas_summary.filter(|_| compact),
                                |row, (t, n, e)| {
                                    row.child(Tag::secondary().xsmall().child(SharedString::from(
                                        format!("Canvas: {t} ({n} items, {e} links)"),
                                    )))
                                },
                            ),
                    )
                    .when(compact, |row| {
                        row.child(
                            Button::new("gwb-compact-expand")
                                .primary()
                                .xsmall()
                                .icon(app_icon_name(AppIcon::Expand))
                                .label("Expand workbench")
                                .on_click(move |_, _, cx| {
                                    ctrl_expand.update(cx, |ctrl, cx| {
                                        ctrl.set_workbench_compact_mode(false, cx);
                                    });
                                }),
                        )
                    }),
            )
            .when(active_runs.is_empty(), |col| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No active agent runs. Your saved canvases and local calculations remain available."),
                )
            })
            .children(active_runs.into_iter().map(
                |(tkey, run_id, title, env_label, phase)| {
                    let is_target = targeted_run_id.as_ref() == Some(&run_id);
                    let thread_rec = ctrl.catalog.thread(&tkey);
                    let preview = thread_rec
                        .and_then(|t| t.messages.last())
                        .map(|m| {
                            m.parts
                                .iter()
                                .filter_map(MessagePart::as_text)
                                .collect::<Vec<_>>()
                                .join("")
                        })
                        .unwrap_or_default();
                    let steering_records = thread_rec
                        .map(|t| {
                            t.steering_records
                                .iter()
                                .filter(|r| r.target_run_id == run_id)
                                .cloned()
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();

                    let c_steer = self.controller.clone();
                    let c_stop = self.controller.clone();
                    let k_steer = tkey.clone();
                    let r_steer = run_id.clone();
                    let k_stop = tkey.clone();
                    let r_stop = run_id.clone();

                    let phase_label = match phase {
                        RunPhase::Accepted => "Accepted",
                        RunPhase::ProviderActive => "Running",
                        RunPhase::WaitingForUser => "Needs input",
                        RunPhase::SettlementPending => "Finishing",
                        _ => "Active",
                    };

                    v_flex()
                        .id(SharedString::from(format!(
                            "gwb-run-card-{}",
                            run_id.as_str()
                        )))
                        .p_3()
                        .gap_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(if is_target {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .bg(theme.background)
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .flex_wrap()
                                        .child(div().text_sm().font_medium().child(title))
                                        .child(Tag::info().xsmall().child(SharedString::from(
                                            run_id.as_str().to_string(),
                                        )))
                                        .child(Tag::secondary().xsmall().child(SharedString::from(
                                            format!("{phase_label} · {env_label}"),
                                        ))),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{}-{}",
                                                if compact {
                                                    "gwb-compact-steer"
                                                } else {
                                                    "gwb-operate-steer"
                                                },
                                                run_id.as_str()
                                            )))
                                            .xsmall()
                                            .when(is_target, |b| b.primary())
                                            .when(!is_target, |b| b.outline())
                                            .label(if is_target {
                                                "Steering target"
                                            } else {
                                                "Steer this run"
                                            })
                                            .on_click(move |_, _, cx| {
                                                let k = k_steer.clone();
                                                let r = r_steer.clone();
                                                c_steer.update(cx, |ctrl, cx| {
                                                    ctrl.select_workbench_steering_target(k, r, cx);
                                                });
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{}-{}",
                                                if compact {
                                                    "gwb-compact-stop"
                                                } else {
                                                    "gwb-operate-stop"
                                                },
                                                run_id.as_str()
                                            )))
                                            .xsmall()
                                            .ghost()
                                            .icon(app_icon_name(AppIcon::Stop))
                                            .label("Stop")
                                            .tooltip(format!(
                                                "Stop only run {} (sibling runs continue)",
                                                run_id.as_str()
                                            ))
                                            .on_click(move |_, _, cx| {
                                                let k = k_stop.clone();
                                                let r = r_stop.clone();
                                                c_stop.update(cx, |ctrl, cx| {
                                                    let _ = ctrl.stop_specific_run_async(k, r, cx);
                                                });
                                            }),
                                        ),
                                ),
                        )
                        .when(!preview.is_empty(), |card| {
                            card.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "gwb-run-output-{}",
                                        run_id.as_str()
                                    )))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(preview)
                                    .test_support(),
                            )
                        })
                        .when(!steering_records.is_empty(), |card| {
                            card.child(
                                v_flex()
                                    .gap_1()
                                    .pt_1()
                                    .children(steering_records.into_iter().map(|rec| {
                                        let stage_label = match &rec.stage {
                                            SteeringStage::PendingDelivery => {
                                                "Sending steering request (pending delivery)"
                                                    .to_string()
                                            }
                                            SteeringStage::DeliveryUncertain {
                                                error,
                                                attempt_count,
                                            } => format!(
                                                "Delivery uncertain (attempt #{attempt_count}): {error}"
                                            ),
                                            SteeringStage::AcceptedQueued { .. } => {
                                                "Accepted & queued for next checkpoint (not yet applied)"
                                                    .to_string()
                                            }
                                            SteeringStage::Applied { .. } => {
                                                "Applied to running turn (awaiting changed output)"
                                                    .to_string()
                                            }
                                            SteeringStage::OutputAfterApplied {
                                                post_delivery_preview,
                                                ..
                                            } => format!(
                                                "New output after instruction: {post_delivery_preview}"
                                            ),
                                            SteeringStage::EffectVerified {
                                                correlation_ref,
                                                effect_summary,
                                                ..
                                            } => format!(
                                                "Verified effect ({correlation_ref}): {effect_summary}"
                                            ),
                                            SteeringStage::Rejected { code, detail } => {
                                                format!("Rejected ({code}): {detail}")
                                            }
                                            SteeringStage::UndeliveredOnRunEnd { .. } => {
                                                "Run ended before queued instruction applied"
                                                    .to_string()
                                            }
                                        };
                                        h_flex()
                                            .id(SharedString::from(format!(
                                                "gwb-steer-record-{}",
                                                rec.idempotency_key
                                            )))
                                            .gap_1p5()
                                            .items_center()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_medium()
                                                    .child(format!("“{}”", rec.text)),
                                            )
                                            .child(
                                                Tag::secondary()
                                                    .xsmall()
                                                    .child(SharedString::from(stage_label)),
                                            )
                                            .test_support()
                                    })),
                            )
                        })
                        .test_support()
                },
            ))
            .test_support()
    }

    fn render_canvas_top_chrome(&self, canvas_id: &CanvasId, cx: &mut Context<Self>) -> AnyElement {
        let (
            canvas_rec,
            mode,
            pending_source_label,
            conn_refusal,
            exec_refusal,
            last_error,
            last_notice,
        ) = {
            let ctrl = self.controller.read(cx);
            let Some(canvas_rec) = ctrl.workbench.canvas(canvas_id).cloned() else {
                return div()
                    .p_4()
                    .child(Alert::error(
                        "gwb-missing-canvas",
                        "This saved canvas could not be read from the owner store.",
                    ))
                    .into_any_element();
            };
            let pending_source_label = ctrl
                .workbench_pending_connect_source
                .as_ref()
                .map(|src| describe_endpoint(src, &ctrl.workbench));
            (
                canvas_rec,
                ctrl.workbench_context_mode,
                pending_source_label,
                ctrl.workbench_last_connection_refusal.clone(),
                ctrl.workbench_last_execution_refusal.clone(),
                ctrl.last_error.clone(),
                ctrl.last_notice.clone(),
            )
        };

        let add_input_drawer = self
            .add_input_open
            .then(|| self.render_add_input_drawer(cx).into_any_element());
        let add_step_drawer = self
            .add_step_open
            .then(|| self.render_add_step_drawer(cx).into_any_element());

        let theme = cx.theme();
        let this_in_toggle = cx.entity();
        let this_step_toggle = cx.entity();
        let ctrl_plan = self.controller.clone();
        let ctrl_operate = self.controller.clone();
        let ctrl_history = self.controller.clone();
        let ctrl_compact = self.controller.clone();
        let ctrl_close = self.controller.clone();
        let ctrl_cancel_conn = self.controller.clone();

        let space_badge = canvas_rec
            .space_id
            .as_ref()
            .map(|s| format!("Space: {}", s.as_str()))
            .unwrap_or_else(|| "Free canvas".to_string());

        v_flex()
            .id("gwb-canvas-view")
            .w_full()
            .flex_shrink_0()
            .child(
                // Quiet contextual header floating on the unified canvas surface
                h_flex()
                    .id("gwb-context-bar")
                    .px_4()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .bg(theme.background.opacity(0.86))
                    .border_b_1()
                    .border_color(theme.border.opacity(0.55))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .id("gwb-canvas-title")
                                    .text_sm()
                                    .font_semibold()
                                    .child(canvas_rec.title.clone())
                                    .test_support(),
                            )
                            .child(Tag::secondary().xsmall().child(SharedString::from(space_badge)))
                            .child(
                                Button::new("gwb-add-input-toggle")
                                    .xsmall()
                                    .when(self.add_input_open, |b| b.secondary())
                                    .when(!self.add_input_open, |b| b.outline())
                                    .icon(app_icon_name(AppIcon::Plus))
                                    .label("Add input")
                                    .on_click(move |_, _, cx| {
                                        this_in_toggle.update(cx, |v, cx| {
                                            v.add_input_open = !v.add_input_open;
                                            if v.add_input_open {
                                                v.add_step_open = false;
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("gwb-add-step-toggle")
                                    .xsmall()
                                    .when(self.add_step_open, |b| b.secondary())
                                    .when(!self.add_step_open, |b| b.outline())
                                    .icon(app_icon_name(AppIcon::Sparkles))
                                    .label("Add step")
                                    .on_click(move |_, _, cx| {
                                        this_step_toggle.update(cx, |v, cx| {
                                            v.add_step_open = !v.add_step_open;
                                            if v.add_step_open {
                                                v.add_input_open = false;
                                            }
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .p_0p5()
                            .gap_0p5()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover.opacity(0.92))
                            .child(
                                Button::new("gwb-mode-plan")
                                    .xsmall()
                                    .label("Plan")
                                    .when(mode == WorkbenchContextMode::Plan, |b| b.primary())
                                    .when(mode != WorkbenchContextMode::Plan, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        ctrl_plan.update(cx, |ctrl, cx| {
                                            ctrl.set_workbench_context_mode(
                                                WorkbenchContextMode::Plan,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("gwb-mode-operate")
                                    .xsmall()
                                    .label("Operate")
                                    .when(mode == WorkbenchContextMode::Operate, |b| b.primary())
                                    .when(mode != WorkbenchContextMode::Operate, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        ctrl_operate.update(cx, |ctrl, cx| {
                                            ctrl.set_workbench_context_mode(
                                                WorkbenchContextMode::Operate,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("gwb-mode-history")
                                    .xsmall()
                                    .label("History")
                                    .when(mode == WorkbenchContextMode::History, |b| b.primary())
                                    .when(mode != WorkbenchContextMode::History, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        ctrl_history.update(cx, |ctrl, cx| {
                                            ctrl.set_workbench_context_mode(
                                                WorkbenchContextMode::History,
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new("gwb-toggle-compact")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Collapse))
                                    .label("Compact")
                                    .tooltip("Collapse to compact active-work & minimap overview (preserves draft and active runs)")
                                    .on_click(move |_, _, cx| {
                                        ctrl_compact.update(cx, |ctrl, cx| {
                                            ctrl.set_workbench_compact_mode(true, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("gwb-close-canvas")
                                    .xsmall()
                                    .outline()
                                    .icon(app_icon_name(AppIcon::Close))
                                    .label("Close canvas")
                                    .tooltip("Close this canvas view only — saved work and running tasks continue")
                                    .on_click(move |_, _, cx| {
                                        ctrl_close.update(cx, |ctrl, cx| {
                                            ctrl.close_workbench_canvas(cx);
                                        });
                                    }),
                            ),
                    )
                    .test_support(),
            )
            .when_some(add_input_drawer, |el, drawer| el.child(drawer))
            .when_some(add_step_drawer, |el, drawer| el.child(drawer))
            .when_some(conn_refusal, |el, refusal| {
                let c_clear = self.controller.clone();
                el.child(
                    div()
                        .id("gwb-connection-refusal")
                        .px_4()
                        .pt_2()
                        .child(
                            Alert::error(
                                "gwb-connection-refusal-alert",
                                format!("{} {}", refusal.reason, refusal.remedy),
                            )
                            .title("Incompatible connection refused — your work was kept")
                            .on_close(move |_, _, cx| {
                                c_clear.update(cx, |ctrl, cx| {
                                    ctrl.workbench_last_connection_refusal = None;
                                    cx.notify();
                                });
                            }),
                        )
                        .test_support(),
                )
            })
            .when_some(exec_refusal, |el, refusal| {
                let c_clear = self.controller.clone();
                el.child(
                    div()
                        .id("gwb-execution-refusal")
                        .px_4()
                        .pt_2()
                        .child(
                            Alert::warning(
                                "gwb-execution-refusal-alert",
                                format!("{} {}", refusal.reason, refusal.remedy),
                            )
                            .title("Calculation cannot run yet")
                            .on_close(move |_, _, cx| {
                                c_clear.update(cx, |ctrl, cx| {
                                    ctrl.workbench_last_execution_refusal = None;
                                    cx.notify();
                                });
                            }),
                        )
                        .test_support(),
                )
            })
            .when_some(last_error, |el, err| {
                el.child(
                    div()
                        .px_4()
                        .pt_2()
                        .child(Alert::error("gwb-canvas-error", err)),
                )
            })
            .when_some(last_notice, |el, note| {
                el.child(
                    div()
                        .id("gwb-canvas-notice")
                        .px_4()
                        .pt_1p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note)
                        .test_support(),
                )
            })
            .when_some(pending_source_label, |el, src_label| {
                el.child(
                    h_flex()
                        .id("gwb-connect-hint")
                        .px_4()
                        .py_1p5()
                        .bg(theme.popover.opacity(0.92))
                        .border_b_1()
                        .border_color(theme.border)
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_xs().child(format!(
                            "Connecting from \"{src_label}\" — click any named input port on a step (relationship: Uses this result)."
                        )))
                        .child(
                            Button::new("gwb-cancel-connect")
                                .xsmall()
                                .ghost()
                                .label("Cancel")
                                .on_click(move |_, _, cx| {
                                    ctrl_cancel_conn.update(cx, |ctrl, cx| {
                                        ctrl.select_workbench_connect_source(None, cx);
                                    });
                                }),
                        )
                        .test_support(),
                )
            })
            .test_support()
            .into_any_element()
    }

    fn render_add_input_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let kind = self.add_input_kind;
        let cur = self.selected_currency.clone();
        let v_list = cx.entity();
        let v_scalar = cx.entity();
        let v_text = cx.entity();
        let v_usd = cx.entity();
        let v_eur = cx.entity();
        let v_gbp = cx.entity();
        let v_submit = cx.entity();
        let v_cancel = cx.entity();

        v_flex()
            .id("gwb-add-input-panel")
            .px_4()
            .py_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.popover.opacity(0.95))
            .shadow_sm()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Button::new("gwb-input-kind-list")
                            .xsmall()
                            .when(kind == AddInputKind::NumericList, |b| b.primary())
                            .when(kind != AddInputKind::NumericList, |b| b.ghost())
                            .label("Numeric list")
                            .on_click(move |_, _, cx| {
                                v_list.update(cx, |v, cx| {
                                    v.add_input_kind = AddInputKind::NumericList;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("gwb-input-kind-scalar")
                            .xsmall()
                            .when(kind == AddInputKind::CurrencyScalar, |b| b.primary())
                            .when(kind != AddInputKind::CurrencyScalar, |b| b.ghost())
                            .label("Single amount")
                            .on_click(move |_, _, cx| {
                                v_scalar.update(cx, |v, cx| {
                                    v.add_input_kind = AddInputKind::CurrencyScalar;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("gwb-input-kind-text")
                            .xsmall()
                            .when(kind == AddInputKind::TextNote, |b| b.primary())
                            .when(kind != AddInputKind::TextNote, |b| b.ghost())
                            .label("Text note")
                            .on_click(move |_, _, cx| {
                                v_text.update(cx, |v, cx| {
                                    v.add_input_kind = AddInputKind::TextNote;
                                    cx.notify();
                                });
                            }),
                    )
                    .when(kind != AddInputKind::TextNote, |row| {
                        row.child(
                            h_flex()
                                .pl_2()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Unit:"),
                                )
                                .child(
                                    Button::new("gwb-currency-USD")
                                        .xsmall()
                                        .when(cur.as_str() == "USD", |b| b.secondary())
                                        .when(cur.as_str() != "USD", |b| b.ghost())
                                        .label("USD")
                                        .on_click(move |_, _, cx| {
                                            v_usd.update(cx, |v, cx| {
                                                v.selected_currency = CurrencyCode::usd();
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("gwb-currency-EUR")
                                        .xsmall()
                                        .when(cur.as_str() == "EUR", |b| b.secondary())
                                        .when(cur.as_str() != "EUR", |b| b.ghost())
                                        .label("EUR")
                                        .on_click(move |_, _, cx| {
                                            v_eur.update(cx, |v, cx| {
                                                v.selected_currency =
                                                    CurrencyCode::try_new("EUR").expect("EUR");
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("gwb-currency-GBP")
                                        .xsmall()
                                        .when(cur.as_str() == "GBP", |b| b.secondary())
                                        .when(cur.as_str() != "GBP", |b| b.ghost())
                                        .label("GBP")
                                        .on_click(move |_, _, cx| {
                                            v_gbp.update(cx, |v, cx| {
                                                v.selected_currency =
                                                    CurrencyCode::try_new("GBP").expect("GBP");
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        div()
                            .w(rems(12.0))
                            .child(Input::new(&self.input_label_field).small()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(rems(16.0))
                            .child(Input::new(&self.input_value_field).small()),
                    )
                    .child(
                        Button::new("gwb-confirm-add-input")
                            .primary()
                            .xsmall()
                            .label(match kind {
                                AddInputKind::NumericList => "Add numeric list",
                                AddInputKind::CurrencyScalar => "Add amount",
                                AddInputKind::TextNote => "Add text note",
                            })
                            .on_click(move |_, window, cx| {
                                v_submit.update(cx, |v, cx| v.submit_new_input(window, cx));
                            }),
                    )
                    .child(
                        Button::new("gwb-cancel-add-input")
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .on_click(move |_, _, cx| {
                                v_cancel.update(cx, |v, cx| {
                                    v.add_input_open = false;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .test_support()
    }

    fn render_add_step_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let query = self.step_search_input.read(cx).value().to_string();
        let ops = self.controller.read(cx).workbench.search_operations(&query);
        let v_cancel = cx.entity();

        v_flex()
            .id("gwb-add-step-panel")
            .px_4()
            .py_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.popover.opacity(0.95))
            .shadow_sm()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.step_search_input).small()),
                    )
                    .child(
                        Button::new("gwb-cancel-add-step")
                            .ghost()
                            .xsmall()
                            .label("Close")
                            .on_click(move |_, _, cx| {
                                v_cancel.update(cx, |v, cx| {
                                    v.add_step_open = false;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(ops.into_iter().map(|op| {
                        let ctrl_add = self.controller.clone();
                        let view_close = cx.entity();
                        let kind_id = op.kind_id.clone();
                        let inputs_desc = if op.inputs.is_empty() {
                            "No inputs required".to_string()
                        } else {
                            op.inputs
                                .iter()
                                .map(|p| format!("{}: {}", p.label, p.value_type.human_label()))
                                .collect::<Vec<_>>()
                                .join(" · ")
                        };
                        let outputs_desc = if op.outputs.is_empty() {
                            "No automated output".to_string()
                        } else {
                            op.outputs
                                .iter()
                                .map(|p| format!("{}: {}", p.label, p.value_type.human_label()))
                                .collect::<Vec<_>>()
                                .join(" · ")
                        };
                        let policy_label = match &op.policy {
                            ExecutionPolicy::DeterministicLocal { target_label } => {
                                target_label.clone()
                            }
                            ExecutionPolicy::ManualOnly { note } => note.clone(),
                            ExecutionPolicy::ExternalProvider { provider_label, .. } => {
                                format!("External provider: {provider_label}")
                            }
                            ExecutionPolicy::Unsupported { reason, .. } => {
                                format!("Unsupported: {reason}")
                            }
                        };
                        v_flex()
                            .id(SharedString::from(format!(
                                "gwb-op-option-{}",
                                op.kind_id.as_str()
                            )))
                            .w(rems(19.0))
                            .p_2p5()
                            .gap_1()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(div().text_xs().font_semibold().child(op.title.clone()))
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "gwb-add-op-{}",
                                            op.kind_id.as_str()
                                        )))
                                        .primary()
                                        .xsmall()
                                        .label("Add")
                                        .on_click(
                                            move |_, _, cx| {
                                                let k = kind_id.clone();
                                                let added = ctrl_add.update(cx, |ctrl, cx| {
                                                    ctrl.add_workbench_step(&k, None, cx)
                                                });
                                                if added.is_ok() {
                                                    view_close.update(cx, |v, cx| {
                                                        v.add_step_open = false;
                                                        cx.notify();
                                                    });
                                                }
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(op.purpose),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("Accepts: {inputs_desc} → Produces: {outputs_desc}"),
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(policy_label),
                            )
                            .test_support()
                    })),
            )
            .test_support()
    }

    fn render_object_card(
        &self,
        placement_id: PlacementId,
        object_id: &ObjectId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let Some(obj) = ctrl.workbench.object(object_id).cloned() else {
            return div()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_xs()
                .child("Missing saved input")
                .into_any_element();
        };
        let is_editing = self.editing_object_id.as_ref() == Some(object_id);
        let is_connect_src = ctrl.workbench_pending_connect_source.as_ref()
            == Some(&ConnectionEndpoint::ObjectOutput {
                object_id: object_id.clone(),
            });
        // Defect #8 fix: always format through `format_cents_plain` so negative fractional
        // amounts like `-0.50` (`-50` cents) retain their `-` sign when opened for editing!
        let editable_currency_kind = match &obj.value {
            TypedValue::CurrencyList { values_cents, .. } => Some((
                true,
                values_cents
                    .iter()
                    .copied()
                    .map(format_cents_plain)
                    .collect::<Vec<_>>()
                    .join(", "),
            )),
            TypedValue::CurrencyScalar(amount) => Some((false, format_cents_plain(amount.cents))),
            _ => None,
        };
        let is_list_edit = editable_currency_kind.as_ref().is_some_and(|(l, _)| *l);

        let oid_conn = object_id.clone();
        let oid_edit = object_id.clone();
        let oid_save = object_id.clone();
        let pid_rm = placement_id.clone();
        let ctrl_conn = self.controller.clone();
        let ctrl_save = self.controller.clone();
        let ctrl_rm = self.controller.clone();
        let v_edit = cx.entity();
        let v_save = cx.entity();
        let v_cancel = cx.entity();
        let edit_in = self.edit_values_input.clone();

        v_flex()
            .id(SharedString::from(format!(
                "gwb-card-obj-{}",
                object_id.as_str()
            )))
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(if is_connect_src {
                theme.primary
            } else {
                theme.border
            })
            .bg(theme.popover.opacity(0.96))
            .shadow_sm()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .truncate()
                            .child(obj.title.clone()),
                    )
                    .child(Tag::secondary().xsmall().child(SharedString::from(
                        obj.value.value_type().human_label().to_string(),
                    ))),
            )
            .when(!is_editing, |card| {
                let preview = obj.value.summary_text();
                card.child(
                    div()
                        .id(SharedString::from(format!(
                            "gwb-obj-preview-{}",
                            object_id.as_str()
                        )))
                        .aria_label(preview.clone())
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .bg(theme.secondary)
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .child(preview)
                        .test_support(),
                )
            })
            .when(is_editing, |card| {
                let edit_in_save = edit_in.clone();
                card.child(
                    v_flex()
                        .gap_1p5()
                        .child(Input::new(&self.edit_values_input).xsmall())
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("gwb-save-obj-edit")
                                        .primary()
                                        .xsmall()
                                        .label("Save edit")
                                        .on_click(move |_, _, cx| {
                                            let raw = edit_in_save.read(cx).value().to_string();
                                            let oid = oid_save.clone();
                                            let ok = ctrl_save
                                                .update(cx, |ctrl, cx| {
                                                    if is_list_edit {
                                                        ctrl.update_workbench_numeric_list(
                                                            &oid, &raw, cx,
                                                        )
                                                    } else {
                                                        ctrl.update_workbench_currency_amount(
                                                            &oid, &raw, cx,
                                                        )
                                                    }
                                                })
                                                .is_ok();
                                            if ok {
                                                v_save.update(cx, |v, cx| {
                                                    v.editing_object_id = None;
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("gwb-cancel-obj-edit")
                                        .ghost()
                                        .xsmall()
                                        .label("Cancel")
                                        .on_click(move |_, _, cx| {
                                            v_cancel.update(cx, |v, cx| {
                                                v.editing_object_id = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .child(
                        Button::new(SharedString::from(format!(
                            "gwb-port-out-obj-{}",
                            object_id.as_str()
                        )))
                        .xsmall()
                        .when(is_connect_src, |b| b.primary())
                        .when(!is_connect_src, |b| b.outline())
                        .icon(app_icon_name(AppIcon::Link))
                        .label(if is_connect_src {
                            "Selected output"
                        } else {
                            "Connect output"
                        })
                        .on_click(move |_, _, cx| {
                            let endpoint = if is_connect_src {
                                None
                            } else {
                                Some(ConnectionEndpoint::ObjectOutput {
                                    object_id: oid_conn.clone(),
                                })
                            };
                            ctrl_conn.update(cx, |ctrl, cx| {
                                ctrl.select_workbench_connect_source(endpoint, cx);
                            });
                        }),
                    )
                    .when_some(
                        editable_currency_kind.filter(|_| !is_editing),
                        |row, (_, init)| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "gwb-edit-obj-{}",
                                    oid_edit.as_str()
                                )))
                                .xsmall()
                                .ghost()
                                .label("Edit values")
                                .on_click(
                                    move |_, window, cx| {
                                        let oid = oid_edit.clone();
                                        let init = init.clone();
                                        v_edit.update(cx, |v, cx| {
                                            v.editing_object_id = Some(oid);
                                            v.edit_values_input.update(cx, |s, cx| {
                                                s.set_value(init, window, cx);
                                            });
                                            cx.notify();
                                        });
                                    },
                                ),
                            )
                        },
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "gwb-remove-placement-{}",
                            placement_id.as_str()
                        )))
                        .xsmall()
                        .ghost()
                        .label("Remove from this canvas")
                        .tooltip(
                            "Removes this card from this canvas only; saved input stays available",
                        )
                        .on_click(move |_, _, cx| {
                            let pid = pid_rm.clone();
                            ctrl_rm.update(cx, |ctrl, cx| {
                                let _ = ctrl.remove_workbench_placement(&pid, cx);
                            });
                        }),
                    ),
            )
            .test_support()
            .into_any_element()
    }

    fn render_step_card(
        &self,
        canvas_id: &CanvasId,
        placement_id: PlacementId,
        step_id: &StepId,
        pending_source: Option<&ConnectionEndpoint>,
        available_sources: &[(String, String, ConnectionEndpoint)],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let Some(step) = ctrl.workbench.step(step_id).cloned() else {
            return div().into_any_element();
        };
        let Some(desc) = ctrl.workbench.registry().descriptor(&step.kind_id) else {
            return div().into_any_element();
        };
        let readiness = ctrl.workbench.step_readiness(canvas_id, step_id);
        let is_ready = matches!(readiness, StepReadiness::Ready { .. });
        let readiness_blockers = match &readiness {
            StepReadiness::Blocked { blockers } => blockers.clone(),
            _ => Vec::new(),
        };
        let is_pending = ctrl.workbench_pending_runs.contains_key(step_id);
        let latest_result = ctrl.workbench.latest_result_for_step(step_id).cloned();
        let freshness = latest_result.as_ref().map(|r| {
            ctrl.workbench
                .result_freshness(&r.result_id, Some(canvas_id))
        });
        let canvas_conns = ctrl
            .workbench
            .canvas(canvas_id)
            .map(|c| c.connections.clone())
            .unwrap_or_default();

        let target_label = match &desc.policy {
            ExecutionPolicy::DeterministicLocal { target_label } => target_label.clone(),
            ExecutionPolicy::ManualOnly { note } => note.clone(),
            ExecutionPolicy::ExternalProvider { provider_label, .. } => {
                format!("Provider: {provider_label}")
            }
            ExecutionPolicy::Unsupported { reason, .. } => format!("Unsupported: {reason}"),
        };

        let ctrl_run = self.controller.clone();
        let ctrl_rm = self.controller.clone();
        let sid_run = step_id.clone();
        let pid_rm = placement_id.clone();

        v_flex()
            .id(SharedString::from(format!(
                "gwb-card-step-{}",
                step_id.as_str()
            )))
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(if is_pending {
                theme.info
            } else if is_ready {
                theme.border
            } else {
                theme.warning.opacity(0.6)
            })
            .bg(theme.popover.opacity(0.96))
            .shadow_sm()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(div().text_xs().font_semibold().child(step.title))
                    .child(Tag::info().xsmall().child("Step")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(desc.purpose.clone()),
            )
            // Named input ports with BOTH pointer click-to-connect and keyboard-accessible connect buttons
            .children(desc.inputs.iter().map(|port| {
                let connected_label = canvas_conns
                    .iter()
                    .find(|c| {
                        c.relationship == RelationshipKind::UsesResult
                            && matches!(
                                &c.to,
                                ConnectionTarget::StepInput { step_id: s, port_id: p }
                                    if s == step_id && p == &port.port_id
                            )
                    })
                    .map(|c| describe_endpoint(&c.from, &ctrl.workbench));

                let c_connect = self.controller.clone();
                let sid = step_id.clone();
                let pid = port.port_id.clone();
                let p_src = pending_source.cloned();

                v_flex()
                    .p_2()
                    .gap_1()
                    .rounded_md()
                    .bg(theme.secondary)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(div().text_xs().font_medium().child(format!(
                                "{} ({})",
                                port.label,
                                port.value_type.human_label()
                            )))
                            .when_some(p_src, |row, src| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "gwb-port-in-{}-{}",
                                        sid.as_str(),
                                        pid.as_str()
                                    )))
                                    .primary()
                                    .xsmall()
                                    .label("Connect here")
                                    .on_click(move |_, _, cx| {
                                        let src = src.clone();
                                        let target = ConnectionTarget::StepInput {
                                            step_id: sid.clone(),
                                            port_id: pid.clone(),
                                        };
                                        c_connect.update(cx, |ctrl, cx| {
                                            let _ = ctrl.connect_workbench_endpoints(
                                                RelationshipKind::UsesResult,
                                                src,
                                                target,
                                                cx,
                                            );
                                        });
                                    }),
                                )
                            }),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        match connected_label.as_ref() {
                            Some(src_name) => format!("Uses this result: {src_name}"),
                            None => "Not connected yet".to_string(),
                        },
                    ))
                    .when(
                        connected_label.is_none()
                            && pending_source.is_none()
                            && !available_sources.is_empty(),
                        |col| {
                            let sid_k = step_id.clone();
                            let pid_k = port.port_id.clone();
                            col.child(h_flex().gap_1().flex_wrap().children(
                                available_sources.iter().map(|(src_id, src_label, ep)| {
                                    let c_kbd = self.controller.clone();
                                    let ep_c = ep.clone();
                                    let s_c = sid_k.clone();
                                    let p_c = pid_k.clone();
                                    Button::new(SharedString::from(format!(
                                        "gwb-kbd-connect-{}-{}-{}",
                                        s_c.as_str(),
                                        p_c.as_str(),
                                        src_id
                                    )))
                                    .xsmall()
                                    .ghost()
                                    .label(format!("Use {src_label}"))
                                    .on_click(move |_, _, cx| {
                                        let ep_c = ep_c.clone();
                                        let target = ConnectionTarget::StepInput {
                                            step_id: s_c.clone(),
                                            port_id: p_c.clone(),
                                        };
                                        c_kbd.update(cx, |ctrl, cx| {
                                            let _ = ctrl.connect_workbench_endpoints(
                                                RelationshipKind::UsesResult,
                                                ep_c,
                                                target,
                                                cx,
                                            );
                                        });
                                    })
                                }),
                            ))
                        },
                    )
            }))
            // Required dependencies & direct availability toggle / restore remedy (`GWB-MM-T02`)
            .when(!desc.required_dependencies.is_empty(), |card| {
                card.children(desc.required_dependencies.iter().map(|dep| {
                    let avail = ctrl.workbench.dependencies().is_available(&dep.dependency_id);
                    let c_dep = self.controller.clone();
                    let dep_id = dep.dependency_id.clone();
                    h_flex()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if avail { theme.border } else { theme.warning })
                        .bg(theme.secondary)
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(if avail {
                                    theme.muted_foreground
                                } else {
                                    theme.foreground
                                })
                                .child(if avail {
                                    format!("Dependency: {} (ready)", dep.label)
                                } else {
                                    format!("Missing dependency: {}", dep.label)
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "{}-{}",
                                if avail {
                                    "gwb-unload-dep"
                                } else {
                                    "gwb-restore-dep"
                                },
                                dep.dependency_id.as_str()
                            )))
                            .flex_shrink_0()
                            .xsmall()
                            .when(!avail, |b| b.primary())
                            .when(avail, |b| b.ghost())
                            .label(if avail { "Unload" } else { "Restore" })
                            .on_click(move |_, _, cx| {
                                let d = dep_id.clone();
                                c_dep.update(cx, |ctrl, cx| {
                                    ctrl.set_workbench_dependency_available(d, !avail, cx);
                                });
                            }),
                        )
                }))
            })
            // Local readiness blockers near the affected action (`GWB-MM-005`)
            .when(!readiness_blockers.is_empty(), |card| {
                card.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "gwb-step-blocker-{}",
                            step_id.as_str()
                        )))
                        .p_2()
                        .gap_0p5()
                        .rounded_md()
                        .bg(theme.warning.opacity(0.12))
                        .border_1()
                        .border_color(theme.warning.opacity(0.45))
                        .children(
                            readiness_blockers.iter().map(|b| {
                                div().text_xs().child(format!("{} {}", b.message, b.remedy))
                            }),
                        )
                        .test_support(),
                )
            })
            // Scoped action button + target/timing summary
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(target_label),
                    )
                    .when(is_pending, |row| {
                        row.child(
                            div()
                                .id(SharedString::from(format!(
                                    "gwb-step-pending-{}",
                                    step_id.as_str()
                                )))
                                .child(Tag::info().xsmall().child("Pending…"))
                                .test_support(),
                        )
                    })
                    .when(
                        !is_pending
                            && matches!(desc.policy, ExecutionPolicy::DeterministicLocal { .. }),
                        |row| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "gwb-run-step-{}",
                                    step_id.as_str()
                                )))
                                .xsmall()
                                .when(is_ready, |b| b.primary())
                                .when(!is_ready, |b| b.outline())
                                .label(desc.action_label.clone())
                                .on_click(move |_, _, cx| {
                                    let sid = sid_run.clone();
                                    ctrl_run.update(cx, |ctrl, cx| {
                                        let _ = ctrl.run_workbench_step(&sid, cx);
                                    });
                                }),
                            )
                        },
                    ),
            )
            // Latest saved result + stale indicator + canonical reuse & cross-canvas placement
            .when_some(latest_result, |card, res| {
                let is_stale = matches!(freshness, Some(ResultFreshness::Stale { .. }));
                let stale_reason = match &freshness {
                    Some(ResultFreshness::Stale { reasons }) => Some(reasons.join(" ")),
                    _ => None,
                };
                let basis_summary = res
                    .input_basis
                    .iter()
                    .map(|b| format!("{} = {}", b.source_label, b.value_summary))
                    .collect::<Vec<_>>()
                    .join("; ");
                let rid = res.result_id.clone();
                let rid_reuse_toggle = rid.clone();
                let rid_reuse_confirm = rid.clone();
                let rid_place_toggle = rid.clone();
                let rid_place_confirm = rid.clone();
                let is_reusing = self.reusing_result_id.as_ref() == Some(&rid);
                let is_placing = self.placing_result_id.as_ref() == Some(&rid);
                let is_currency = matches!(res.value, TypedValue::CurrencyScalar(_));

                let v_reuse_toggle = cx.entity();
                let v_reuse_confirm = cx.entity();
                let v_place_toggle = cx.entity();
                let v_place_confirm = cx.entity();
                let ctrl_reuse = self.controller.clone();
                let ctrl_place = self.controller.clone();
                let budget_in = self.reuse_budget_input.clone();
                let other_canvas_in = self.other_canvas_title_input.clone();

                card.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "gwb-result-box-{}",
                            rid.as_str()
                        )))
                        .p_2()
                        .gap_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(if is_stale {
                            theme.warning
                        } else {
                            theme.success.opacity(0.6)
                        })
                        .bg(theme.secondary)
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child({
                                    let val_str = res.value.summary_text();
                                    div()
                                        .id(SharedString::from(format!(
                                            "gwb-result-value-{}",
                                            rid.as_str()
                                        )))
                                        .aria_label(val_str.clone())
                                        .text_sm()
                                        .font_semibold()
                                        .font_family(theme.mono_font_family.clone())
                                        .child(val_str)
                                        .test_support()
                                })
                                .child(if is_stale {
                                    div()
                                        .id(SharedString::from(format!(
                                            "gwb-result-stale-{}",
                                            rid.as_str()
                                        )))
                                        .child(
                                            Tag::warning()
                                                .xsmall()
                                                .child("Based on earlier inputs"),
                                        )
                                        .test_support()
                                } else {
                                    div()
                                        .id(SharedString::from(format!(
                                            "gwb-result-current-{}",
                                            rid.as_str()
                                        )))
                                        .child(Tag::success().xsmall().child("Current result"))
                                        .test_support()
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("From: {basis_summary}")),
                        )
                        .when_some(stale_reason, |box_el, reason| {
                            box_el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.warning)
                                    .child(format!("{reason} Click Run calculation to update.")),
                            )
                        })
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .when(is_currency, |row| {
                                    row.child(
                                        Button::new(SharedString::from(format!(
                                            "gwb-reuse-result-{}",
                                            rid.as_str()
                                        )))
                                        .xsmall()
                                        .outline()
                                        .label("Use result")
                                        .tooltip("Reuse this saved result reference in a budget subtraction")
                                        .on_click(move |_, _, cx| {
                                            let r = rid_reuse_toggle.clone();
                                            v_reuse_toggle.update(cx, |v, cx| {
                                                v.reusing_result_id =
                                                    if v.reusing_result_id.as_ref() == Some(&r) {
                                                        None
                                                    } else {
                                                        Some(r)
                                                    };
                                                v.placing_result_id = None;
                                                cx.notify();
                                            });
                                        }),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "gwb-place-other-{}",
                                        rid.as_str()
                                    )))
                                    .xsmall()
                                    .ghost()
                                    .label("Place on another canvas")
                                    .tooltip("Place a reference to this saved result on another canvas without rerunning")
                                    .on_click(move |_, _, cx| {
                                        let r = rid_place_toggle.clone();
                                        v_place_toggle.update(cx, |v, cx| {
                                            v.placing_result_id =
                                                if v.placing_result_id.as_ref() == Some(&r) {
                                                    None
                                                } else {
                                                    Some(r)
                                                };
                                            v.reusing_result_id = None;
                                            cx.notify();
                                        });
                                    }),
                                ),
                        )
                        .when(is_reusing, |box_el| {
                            let budget_in_c = budget_in.clone();
                            box_el.child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .child(Input::new(&self.reuse_budget_input).xsmall()),
                                    )
                                    .child(
                                        Button::new("gwb-confirm-reuse-budget")
                                            .primary()
                                            .xsmall()
                                            .label("Subtract from budget")
                                            .on_click(move |_, _, cx| {
                                                let raw = budget_in_c.read(cx).value().to_string();
                                                let r = rid_reuse_confirm.clone();
                                                let ok = ctrl_reuse
                                                    .update(cx, |ctrl, cx| {
                                                        ctrl.reuse_workbench_result_in_budget_subtraction(
                                                            &r, &raw, cx,
                                                        )
                                                    })
                                                    .is_ok();
                                                if ok {
                                                    v_reuse_confirm.update(cx, |v, cx| {
                                                        v.reusing_result_id = None;
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    ),
                            )
                        })
                        .when(is_placing, |box_el| {
                            let other_in_c = other_canvas_in.clone();
                            box_el.child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div().flex_1().child(
                                            Input::new(&self.other_canvas_title_input).xsmall(),
                                        ),
                                    )
                                    .child(
                                        Button::new("gwb-confirm-place-other")
                                            .primary()
                                            .xsmall()
                                            .label("Place reference")
                                            .on_click(move |_, _, cx| {
                                                let title =
                                                    other_in_c.read(cx).value().trim().to_string();
                                                let r = rid_place_confirm.clone();
                                                let ok = ctrl_place.update(cx, |ctrl, cx| {
                                                    let target_cid = ctrl
                                                        .workbench
                                                        .list_canvases()
                                                        .iter()
                                                        .find(|c| {
                                                            Some(&c.canvas_id)
                                                                != ctrl
                                                                    .active_workbench_canvas
                                                                    .as_ref()
                                                                && (title.is_empty()
                                                                    || c.title == title)
                                                        })
                                                        .map(|c| c.canvas_id.clone());
                                                    let cid = match target_cid {
                                                        Some(existing) => existing,
                                                        None => ctrl
                                                            .workbench
                                                            .create_canvas(
                                                                if title.is_empty() {
                                                                    "Summary canvas".to_string()
                                                                } else {
                                                                    title
                                                                },
                                                                None,
                                                            )
                                                            .map(|c| c.canvas_id)
                                                            .ok()?,
                                                    };
                                                    ctrl.place_workbench_result_on_canvas(
                                                        &cid, &r, cx,
                                                    )
                                                    .ok()
                                                });
                                                if ok.is_some() {
                                                    v_place_confirm.update(cx, |v, cx| {
                                                        v.placing_result_id = None;
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    ),
                            )
                        })
                        .test_support(),
                )
            })
            .child(
                h_flex().justify_end().child(
                    Button::new(SharedString::from(format!(
                        "gwb-remove-placement-{}",
                        placement_id.as_str()
                    )))
                    .xsmall()
                    .ghost()
                    .label("Remove from this canvas")
                    .on_click(move |_, _, cx| {
                        let pid = pid_rm.clone();
                        ctrl_rm.update(cx, |ctrl, cx| {
                            let _ = ctrl.remove_workbench_placement(&pid, cx);
                        });
                    }),
                ),
            )
            .test_support()
            .into_any_element()
    }

    fn render_result_card(
        &self,
        canvas_id: &CanvasId,
        placement_id: PlacementId,
        result_id: &ResultId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let Some(res) = ctrl.workbench.result(result_id).cloned() else {
            return div().into_any_element();
        };
        let freshness = ctrl.workbench.result_freshness(result_id, Some(canvas_id));
        let is_stale = matches!(freshness, ResultFreshness::Stale { .. });
        let is_connect_src = ctrl.workbench_pending_connect_source.as_ref()
            == Some(&ConnectionEndpoint::ResultOutput {
                result_id: result_id.clone(),
            });
        let ctrl_conn = self.controller.clone();
        let ctrl_rm = self.controller.clone();
        let rid_conn = result_id.clone();
        let pid_rm = placement_id.clone();

        v_flex()
            .id(SharedString::from(format!(
                "gwb-card-res-{}",
                result_id.as_str()
            )))
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(if is_connect_src {
                theme.primary
            } else {
                theme.border
            })
            .bg(theme.popover.opacity(0.96))
            .shadow_sm()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(div().text_xs().font_semibold().child("Saved result reference"))
                    .child(if is_stale {
                        Tag::warning().xsmall().child("Earlier inputs")
                    } else {
                        Tag::success().xsmall().child("Current")
                    }),
            )
            .child(
                div()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .bg(theme.secondary)
                    .text_sm()
                    .font_semibold()
                    .font_family(theme.mono_font_family.clone())
                    .child(res.value.summary_text()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Reference to canonical saved output (viewing does not rerun producer)."),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new(SharedString::from(format!(
                            "gwb-port-out-res-{}",
                            result_id.as_str()
                        )))
                        .xsmall()
                        .outline()
                        .icon(app_icon_name(AppIcon::Link))
                        .label("Connect output")
                        .on_click(move |_, _, cx| {
                            let ep = if is_connect_src {
                                None
                            } else {
                                Some(ConnectionEndpoint::ResultOutput {
                                    result_id: rid_conn.clone(),
                                })
                            };
                            ctrl_conn.update(cx, |ctrl, cx| {
                                ctrl.select_workbench_connect_source(ep, cx);
                            });
                        }),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "gwb-remove-placement-{}",
                            placement_id.as_str()
                        )))
                        .xsmall()
                        .ghost()
                        .label("Remove from this canvas")
                        .tooltip("Removes this reference placement only; the canonical saved result survives")
                        .on_click(move |_, _, cx| {
                            let pid = pid_rm.clone();
                            ctrl_rm.update(cx, |ctrl, cx| {
                                let _ = ctrl.remove_workbench_placement(&pid, cx);
                            });
                        }),
                    ),
            )
            .test_support()
            .into_any_element()
    }

    fn render_history_panel(
        &self,
        canvas_id: &CanvasId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let canvas_steps: BTreeSet<StepId> = ctrl
            .workbench
            .canvas(canvas_id)
            .map(|c| {
                c.placements
                    .iter()
                    .filter_map(|p| match &p.target {
                        PlacementTarget::Step { step_id } => Some(step_id.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut runs: Vec<_> = ctrl
            .workbench
            .all_runs()
            .into_iter()
            .filter(|r| canvas_steps.contains(&r.step_id))
            .cloned()
            .collect();
        runs.sort_by_key(|a| std::cmp::Reverse(a.dispatch_seq));

        v_flex()
            .id("gwb-history-panel")
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_2p5()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        "Historical execution ledger for this canvas. Inspecting saved results never dispatches a new run.",
                    ),
            )
            .when(runs.is_empty(), |col| {
                col.child(
                    div()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover.opacity(0.92))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No calculations have been run on this canvas yet."),
                )
            })
            .children(runs.into_iter().map(|run| {
                let step_title = ctrl
                    .workbench
                    .step(&run.step_id)
                    .map(|s| s.title.clone())
                    .unwrap_or_else(|| run.step_id.as_str().to_string());
                let status_label = run.status.label();
                let result_preview = match &run.status {
                    ExecutionRunStatus::Completed { result_id } => ctrl
                        .workbench
                        .result(result_id)
                        .map(|r| r.value.summary_text())
                        .unwrap_or_else(|| "—".to_string()),
                    _ => "—".to_string(),
                };
                let basis = run
                    .input_basis
                    .iter()
                    .map(|b| format!("{} = {}", b.source_label, b.value_summary))
                    .collect::<Vec<_>>()
                    .join("; ");

                h_flex()
                    .id(SharedString::from(format!(
                        "gwb-history-run-{}",
                        run.run_id.as_str()
                    )))
                    .px_3p5()
                    .py_2p5()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover.opacity(0.94))
                    .shadow_sm()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(div().text_xs().font_semibold().child(step_title))
                                    .child(Tag::secondary().xsmall().child(status_label))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!("Dispatch #{}", run.dispatch_seq)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Inputs: {basis}")),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .font_family(theme.mono_font_family.clone())
                            .child(result_preview),
                    )
                    .test_support()
            }))
            .test_support()
    }
}

fn short_steering_stage_badge(stage: &SteeringStage) -> String {
    match stage {
        SteeringStage::PendingDelivery => "Sending".to_string(),
        SteeringStage::DeliveryUncertain { .. } => "Uncertain".to_string(),
        SteeringStage::AcceptedQueued { .. } => "Queued".to_string(),
        SteeringStage::Applied { .. } => "Applied".to_string(),
        SteeringStage::OutputAfterApplied { .. } => "Output after".to_string(),
        SteeringStage::EffectVerified { .. } => "Verified".to_string(),
        SteeringStage::Rejected { .. } => "Rejected".to_string(),
        SteeringStage::UndeliveredOnRunEnd { .. } => "Ended".to_string(),
    }
}

fn collect_canvas_sources(
    canvas: &CanvasRecord,
    owner: &WorkbenchOwner,
) -> Vec<(String, String, ConnectionEndpoint)> {
    let mut out = Vec::new();
    for pl in &canvas.placements {
        match &pl.target {
            PlacementTarget::Object { object_id } => {
                if let Some(obj) = owner.object(object_id) {
                    out.push((
                        object_id.as_str().to_string(),
                        obj.title.clone(),
                        ConnectionEndpoint::ObjectOutput {
                            object_id: object_id.clone(),
                        },
                    ));
                }
            }
            PlacementTarget::Result { result_id } => {
                if let Some(res) = owner.result(result_id) {
                    out.push((
                        result_id.as_str().to_string(),
                        format!("Result {}", res.value.summary_text()),
                        ConnectionEndpoint::ResultOutput {
                            result_id: result_id.clone(),
                        },
                    ));
                }
            }
            PlacementTarget::Step { step_id } => {
                if let Some(res) = owner.latest_result_for_step(step_id) {
                    out.push((
                        res.result_id.as_str().to_string(),
                        format!("Result {}", res.value.summary_text()),
                        ConnectionEndpoint::ResultOutput {
                            result_id: res.result_id.clone(),
                        },
                    ));
                }
            }
            PlacementTarget::Machine { .. } | PlacementTarget::ActiveRun { .. } => {}
        }
    }
    out
}

fn describe_endpoint(ep: &ConnectionEndpoint, owner: &WorkbenchOwner) -> String {
    match ep {
        ConnectionEndpoint::ObjectOutput { object_id } => owner
            .object(object_id)
            .map(|o| format!("{} ({})", o.title, o.value.summary_text()))
            .unwrap_or_else(|| object_id.as_str().to_string()),
        ConnectionEndpoint::StepOutput { step_id, port_id } => owner
            .step(step_id)
            .map(|s| format!("{}.{}", s.title, port_id.as_str()))
            .unwrap_or_else(|| step_id.as_str().to_string()),
        ConnectionEndpoint::ResultOutput { result_id } => owner
            .result(result_id)
            .map(|r| format!("{} result ({})", r.producer_title, r.value.summary_text()))
            .unwrap_or_else(|| "Saved result".to_string()),
        ConnectionEndpoint::MachineNode { resource_id } => format!("Computer {resource_id}"),
        ConnectionEndpoint::ActiveRunNode { run_id } => format!("Active run {run_id}"),
    }
}
