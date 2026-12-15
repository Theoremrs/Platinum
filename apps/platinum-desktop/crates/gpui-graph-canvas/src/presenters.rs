//! Public consumer node and edge presentation contracts (`NodePresenter`, `EdgePresenter`)
//! and standalone default GPUI renderers (`EXT-010`, `PKG-003`, `GWB-MM-T08`).

use std::sync::Arc;

use gpui_graph_workbench::{
    CanvasPlacement, CanvasRecord, GraphConnection, PlacementTarget, RelationshipKind,
    ResolvedCanvasLayout, ResultFreshness, SemanticDetailLevel, StepReadiness, WorkbenchOwner,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, Styled as _, Window, div, prelude::FluentBuilder as _,
};

/// Read-only context supplied to a [`NodePresenter`] when rendering a placed node on a canvas.
pub struct NodePresentationContext<'a> {
    pub canvas: &'a CanvasRecord,
    pub placement: &'a CanvasPlacement,
    pub owner: &'a WorkbenchOwner,
    pub layout: &'a ResolvedCanvasLayout,
    pub detail_level: SemanticDetailLevel,
    pub is_selected: bool,
    pub is_active: bool,
}

/// Public extension trait allowing external GPUI consumers to supply native node card views
/// for custom value types, custom operation kinds, or domain entities without editing core.
pub trait NodePresenter: Send + Sync {
    fn id(&self) -> &str;

    fn matches(&self, target: &PlacementTarget, owner: &WorkbenchOwner) -> bool;

    fn render(&self, ctx: &NodePresentationContext<'_>, window: &Window, cx: &App) -> AnyElement;
}

/// Ordered registry of consumer-supplied [`NodePresenter`]s.
#[derive(Clone, Default)]
pub struct NodePresenterRegistry {
    presenters: Vec<Arc<dyn NodePresenter>>,
}

impl NodePresenterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a consumer [`NodePresenter`]. Later registrations take precedence over earlier ones.
    pub fn register(&mut self, presenter: Arc<dyn NodePresenter>) {
        self.presenters.retain(|p| p.id() != presenter.id());
        self.presenters.push(presenter);
    }

    pub fn len(&self) -> usize {
        self.presenters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.presenters.is_empty()
    }

    pub fn find_matching(
        &self,
        target: &PlacementTarget,
        owner: &WorkbenchOwner,
    ) -> Option<&Arc<dyn NodePresenter>> {
        self.presenters
            .iter()
            .rev()
            .find(|p| p.matches(target, owner))
    }
}

/// Visual wire and relationship-pill styling returned by an [`EdgePresenter`].
#[derive(Debug, Clone)]
pub struct EdgePresentationStyle {
    pub stroke_color: Hsla,
    pub stroke_width_px: f32,
    pub curvature: f32,
    pub dashed: bool,
    pub badge_label: String,
}

/// Public extension trait allowing external GPUI consumers to customize wire geometry,
/// dash patterns, colors, and semantic relationship badges.
pub trait EdgePresenter: Send + Sync {
    fn id(&self) -> &str;

    fn style(
        &self,
        connection: &GraphConnection,
        owner: &WorkbenchOwner,
        cx: &App,
    ) -> Option<EdgePresentationStyle>;
}

/// Ordered registry of consumer-supplied [`EdgePresenter`]s with built-in semantic defaults.
#[derive(Clone, Default)]
pub struct EdgePresenterRegistry {
    presenters: Vec<Arc<dyn EdgePresenter>>,
}

impl EdgePresenterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, presenter: Arc<dyn EdgePresenter>) {
        self.presenters.retain(|p| p.id() != presenter.id());
        self.presenters.push(presenter);
    }

    pub fn resolve_style(
        &self,
        connection: &GraphConnection,
        owner: &WorkbenchOwner,
        cx: &App,
    ) -> EdgePresentationStyle {
        for presenter in self.presenters.iter().rev() {
            if let Some(style) = presenter.style(connection, owner, cx) {
                return style;
            }
        }
        default_edge_style(connection, cx)
    }
}

/// Semantic default edge style distinguishing data use, scheduling order, assignment, and containment.
pub fn default_edge_style(connection: &GraphConnection, cx: &App) -> EdgePresentationStyle {
    let theme = cx.theme();
    let (stroke_color, dashed) = match connection.relationship {
        RelationshipKind::UsesResult => (theme.primary, false),
        RelationshipKind::MustFinishBefore => (theme.info, true),
        RelationshipKind::AssignedTo => (theme.success, false),
        RelationshipKind::Contains => (theme.muted_foreground, true),
    };
    EdgePresentationStyle {
        stroke_color,
        stroke_width_px: 2.0,
        curvature: 0.45,
        dashed,
        badge_label: connection.relationship.human_label().to_string(),
    }
}

/// Standalone built-in GPUI node card renderer used whenever neither a consumer [`NodePresenter`]
/// nor `GraphCanvasHost::render_host_node` overrides a placement.
pub fn render_standalone_default_node(ctx: &NodePresentationContext<'_>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let compact = ctx.detail_level == SemanticDetailLevel::CompactSummary;
    let border = if ctx.is_active {
        theme.info
    } else if ctx.is_selected {
        theme.primary
    } else {
        theme.border
    };

    match &ctx.placement.target {
        PlacementTarget::Object { object_id } => {
            let (title, type_label, summary) = match ctx.owner.object(object_id) {
                Some(obj) => (
                    obj.title.clone(),
                    obj.value.value_type().human_label().to_string(),
                    obj.value.summary_text(),
                ),
                None => (
                    "Missing input".to_string(),
                    "Unavailable".to_string(),
                    object_id.as_str().to_string(),
                ),
            };
            v_flex()
                .id(SharedString::from(format!(
                    "gwb-standalone-obj-{}",
                    object_id.as_str()
                )))
                .p_3()
                .gap_1p5()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(theme.background)
                .shadow_sm()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(div().text_xs().font_semibold().truncate().child(title))
                        .child(
                            Tag::secondary()
                                .xsmall()
                                .child(SharedString::from(type_label)),
                        ),
                )
                .when(!compact, |el| {
                    el.child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .child(summary),
                    )
                })
                .test_support()
                .into_any_element()
        }
        PlacementTarget::Step { step_id } => {
            let title = ctx
                .owner
                .step(step_id)
                .map(|s| s.title.clone())
                .unwrap_or_else(|| step_id.as_str().to_string());
            let readiness = ctx.owner.step_readiness(&ctx.canvas.canvas_id, step_id);
            let badge = match readiness {
                StepReadiness::Ready { .. } => Tag::success().xsmall().child("Ready"),
                StepReadiness::Blocked { .. } => Tag::warning().xsmall().child("Blocked"),
                StepReadiness::ManualOnly { .. } => Tag::secondary().xsmall().child("Manual"),
                StepReadiness::Unsupported { .. } => Tag::danger().xsmall().child("Unsupported"),
            };
            let latest = ctx.owner.latest_result_for_step(step_id);
            v_flex()
                .id(SharedString::from(format!(
                    "gwb-standalone-step-{}",
                    step_id.as_str()
                )))
                .p_3()
                .gap_1p5()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(theme.background)
                .shadow_sm()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(div().text_xs().font_semibold().truncate().child(title))
                        .child(badge),
                )
                .when(!compact, |el| {
                    el.when_some(latest, |el, res| {
                        let fresh = ctx
                            .owner
                            .result_freshness(&res.result_id, Some(&ctx.canvas.canvas_id));
                        let tag = if matches!(fresh, ResultFreshness::Stale { .. }) {
                            "Earlier inputs"
                        } else {
                            "Current"
                        };
                        el.child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(theme.secondary)
                                .text_xs()
                                .child(res.value.summary_text())
                                .child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(tag.to_string()),
                                ),
                        )
                    })
                })
                .test_support()
                .into_any_element()
        }
        PlacementTarget::Result { result_id } => {
            let summary = ctx
                .owner
                .result(result_id)
                .map(|r| r.value.summary_text())
                .unwrap_or_else(|| result_id.as_str().to_string());
            v_flex()
                .id(SharedString::from(format!(
                    "gwb-standalone-res-{}",
                    result_id.as_str()
                )))
                .p_3()
                .gap_1p5()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(theme.background)
                .shadow_sm()
                .child(div().text_xs().font_semibold().child("Saved result"))
                .when(!compact, |el| {
                    el.child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .child(summary),
                    )
                })
                .test_support()
                .into_any_element()
        }
        PlacementTarget::Machine { resource_id, label } => v_flex()
            .id(SharedString::from(format!(
                "gwb-standalone-machine-{resource_id}"
            )))
            .p_3()
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(theme.background)
            .shadow_sm()
            .child(div().text_xs().font_semibold().child(label.clone()))
            .when(!compact, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Computer: {resource_id}")),
                )
            })
            .test_support()
            .into_any_element(),
        PlacementTarget::ActiveRun {
            run_id,
            thread_title,
        } => v_flex()
            .id(SharedString::from(format!("gwb-standalone-run-{run_id}")))
            .p_3()
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(if ctx.is_active { theme.info } else { border })
            .bg(theme.background)
            .shadow_sm()
            .child(div().text_xs().font_semibold().child(thread_title.clone()))
            .when(!compact, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Active run: {run_id}")),
                )
            })
            .test_support()
            .into_any_element(),
    }
}
