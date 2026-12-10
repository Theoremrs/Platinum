//! Reusable native GPUI spatial graph canvas (`GraphCanvasView<H>`).
//!
//! Architectural highlights:
//! - **Single unified surface**: the subtle camera-transformed spatial dot grid spans 100% of the
//!   workspace surface (`#gwb-unified-surface`), so top controls, spatial nodes, the persistent
//!   corner minimap, and any floating bottom composer/overlay all share ONE continuous surface
//!   with zero divider walls or split-pane background shelves, while preserving strict measured
//!   non-overlapping bounds between `#gwb-spatial-viewport` and `#gwb-composer-slot`.
//! - **Public extensibility**: renders consumer-registered [`NodePresenter`] and [`EdgePresenter`]
//!   implementations with live [`DesignProfile`] switching and inspectable [`ResolutionExplanation`].
//! - **Interactive manipulation**: drag node grip headers (or nudge with keyboard arrow keys) to
//!   relocate cards live, drag empty canvas to pan, scroll wheel or HUD controls to zoom.
//! - **Persistent corner minimap (`#gwb-corner-minimap`)**: shows scaled live node & wire geometry,
//!   active-node highlight, active-node following toggle, compact active-run controls, and
//!   **double-click** (or Expand button) expansion into the full workspace.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_graph_workbench::{
    CanvasId, CanvasLayoutResolver, CanvasPoint, CanvasRecord, ConnectionEndpoint,
    ConnectionTarget, DesignProfile, MAX_ZOOM, MIN_ZOOM, MeasuredCanvasMetrics, MeasuredNodeSize,
    PlacementId, PlacementTarget, ResolutionExplanation, ResolvedCanvasLayout, ViewportTransform,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Bounds, ContentMask, Context, Entity, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PathBuilder, Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, canvas, div, fill, point,
    prelude::FluentBuilder as _, px, size,
};

use crate::host::{ActiveWorkSummary, GraphCanvasHost, HostNodeRenderArgs};
use crate::presenters::{
    EdgePresentationStyle, EdgePresenter, EdgePresenterRegistry, NodePresentationContext,
    NodePresenter, NodePresenterRegistry, render_standalone_default_node,
};

#[derive(Clone)]
struct WirePaintSpec {
    start: CanvasPoint,
    end: CanvasPoint,
    style: EdgePresentationStyle,
}

#[derive(Clone, Copy)]
struct MinimapWireSpec {
    start: (f32, f32),
    end: (f32, f32),
    color: Hsla,
}

#[derive(Debug, Clone)]
enum CanvasDragMode {
    Pan {
        last_screen: (f32, f32),
    },
    Node {
        canvas_id: CanvasId,
        placement_id: PlacementId,
        grab_offset_canvas: (f32, f32),
    },
}

/// Reusable, Platinum-independent native GPUI spatial graph canvas widget.
pub struct GraphCanvasView<H: GraphCanvasHost> {
    host: Entity<H>,
    focus_handle: FocusHandle,
    profile: DesignProfile,
    transform: ViewportTransform,
    follow_active_node: bool,
    show_corner_minimap: bool,
    node_presenters: NodePresenterRegistry,
    edge_presenters: EdgePresenterRegistry,
    measured_nodes: BTreeMap<PlacementId, MeasuredNodeSize>,
    surface_bounds: Option<Bounds<Pixels>>,
    viewport_bounds: Option<Bounds<Pixels>>,
    bottom_overlay_bounds: Option<Bounds<Pixels>>,
    last_layout: Option<ResolvedCanvasLayout>,
    drag: Option<CanvasDragMode>,
    _host_sub: Subscription,
}

impl<H: GraphCanvasHost> GraphCanvasView<H> {
    pub fn new(host: Entity<H>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&host, |_, _, cx| cx.notify());
        Self {
            host,
            focus_handle: cx.focus_handle(),
            profile: DesignProfile::compact_task(),
            transform: ViewportTransform::default(),
            follow_active_node: false,
            show_corner_minimap: true,
            node_presenters: NodePresenterRegistry::new(),
            edge_presenters: EdgePresenterRegistry::new(),
            measured_nodes: BTreeMap::new(),
            surface_bounds: None,
            viewport_bounds: None,
            bottom_overlay_bounds: None,
            last_layout: None,
            drag: None,
            _host_sub: sub,
        }
    }

    pub fn host(&self) -> &Entity<H> {
        &self.host
    }

    pub fn design_profile(&self) -> &DesignProfile {
        &self.profile
    }

    pub fn set_design_profile(&mut self, profile: DesignProfile, cx: &mut Context<Self>) {
        self.profile = profile;
        cx.notify();
    }

    pub fn cycle_design_profile(&mut self, cx: &mut Context<Self>) {
        let next = match self.profile.profile_id.as_str() {
            "compact_task" => DesignProfile::spacious_editorial(),
            "spacious_editorial" => DesignProfile::dense_topology(),
            _ => DesignProfile::compact_task(),
        };
        self.profile = next;
        cx.notify();
    }

    pub fn register_node_presenter(
        &mut self,
        presenter: Arc<dyn NodePresenter>,
        cx: &mut Context<Self>,
    ) {
        self.node_presenters.register(presenter);
        cx.notify();
    }

    pub fn register_edge_presenter(
        &mut self,
        presenter: Arc<dyn EdgePresenter>,
        cx: &mut Context<Self>,
    ) {
        self.edge_presenters.register(presenter);
        cx.notify();
    }

    pub fn transform(&self) -> ViewportTransform {
        self.transform
    }

    pub fn set_transform(&mut self, transform: ViewportTransform, cx: &mut Context<Self>) {
        self.transform = ViewportTransform::new(transform.pan_x, transform.pan_y, transform.zoom);
        self.follow_active_node = false;
        cx.notify();
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        self.transform.pan_by(dx, dy);
        self.follow_active_node = false;
        cx.notify();
    }

    pub fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        let next_zoom = (self.transform.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let (cx_px, cy_px) = self
            .viewport_bounds
            .map(|b| {
                (
                    f32::from(b.size.width) * 0.5,
                    f32::from(b.size.height) * 0.5,
                )
            })
            .unwrap_or((480.0, 280.0));
        self.zoom_around_local_point((cx_px, cy_px), next_zoom);
        cx.notify();
    }

    pub fn reset_transform(&mut self, cx: &mut Context<Self>) {
        self.transform = ViewportTransform::default();
        cx.notify();
    }

    pub fn follow_active_node(&self) -> bool {
        self.follow_active_node
    }

    pub fn set_follow_active_node(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow_active_node = follow;
        cx.notify();
    }

    pub fn set_show_corner_minimap(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_corner_minimap = show;
        cx.notify();
    }

    pub fn surface_bounds(&self) -> Option<Bounds<Pixels>> {
        self.surface_bounds
    }

    pub fn viewport_bounds(&self) -> Option<Bounds<Pixels>> {
        self.viewport_bounds
    }

    pub fn bottom_overlay_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bottom_overlay_bounds
    }

    pub fn last_resolved_layout(&self) -> Option<&ResolvedCanvasLayout> {
        self.last_layout.as_ref()
    }

    pub fn last_resolution_explanation(&self) -> Option<&ResolutionExplanation> {
        self.last_layout.as_ref().map(|l| &l.explanation)
    }

    pub fn current_metrics(&self) -> MeasuredCanvasMetrics {
        let (vw, vh) = self
            .viewport_bounds
            .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
            .unwrap_or((1280.0, 720.0));
        let overlay_h = self
            .bottom_overlay_bounds
            .map(|b| f32::from(b.size.height))
            .unwrap_or(0.0);
        MeasuredCanvasMetrics {
            viewport_width: vw,
            viewport_height: vh,
            bottom_overlay_height: overlay_h,
            transform: self.transform,
            measured_nodes: self.measured_nodes.clone(),
        }
    }

    fn zoom_around_local_point(&mut self, local_pt: (f32, f32), next_zoom: f32) {
        let old_zoom = self.transform.zoom.max(MIN_ZOOM);
        let clamped = next_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let world_x = (local_pt.0 - self.transform.pan_x) / old_zoom;
        let world_y = (local_pt.1 - self.transform.pan_y) / old_zoom;
        self.transform.zoom = clamped;
        self.transform.pan_x = local_pt.0 - world_x * clamped;
        self.transform.pan_y = local_pt.1 - world_y * clamped;
    }

    fn local_viewport_point(&self, window_pos: Point<Pixels>) -> (f32, f32) {
        if let Some(b) = self.viewport_bounds {
            (
                f32::from(window_pos.x - b.origin.x),
                f32::from(window_pos.y - b.origin.y),
            )
        } else {
            (f32::from(window_pos.x), f32::from(window_pos.y))
        }
    }

    fn screen_to_canvas(&self, local_pt: (f32, f32)) -> CanvasPoint {
        let z = self.transform.zoom.max(MIN_ZOOM);
        CanvasPoint::new(
            (local_pt.0 - self.transform.pan_x) / z,
            (local_pt.1 - self.transform.pan_y) / z,
        )
    }

    fn on_viewport_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let local = self.local_viewport_point(event.position);
        self.drag = Some(CanvasDragMode::Pan { last_screen: local });
    }

    fn on_viewport_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let local = self.local_viewport_point(event.position);
        match self.drag.clone() {
            Some(CanvasDragMode::Pan { last_screen }) => {
                let dx = local.0 - last_screen.0;
                let dy = local.1 - last_screen.1;
                self.drag = Some(CanvasDragMode::Pan { last_screen: local });
                self.transform.pan_by(dx, dy);
                self.follow_active_node = false;
                cx.notify();
            }
            Some(CanvasDragMode::Node {
                canvas_id,
                placement_id,
                grab_offset_canvas,
            }) => {
                let world = self.screen_to_canvas(local);
                let next = CanvasPoint::new(
                    (world.x - grab_offset_canvas.0).max(8.0),
                    (world.y - grab_offset_canvas.1).max(8.0),
                );
                self.follow_active_node = false;
                self.host.update(cx, |host, cx| {
                    host.move_placement(&canvas_id, &placement_id, next, cx);
                });
                cx.notify();
            }
            None => {}
        }
    }

    fn on_viewport_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.drag = None;
    }

    fn on_viewport_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(l) => (l.x * 20.0, l.y * 20.0),
        };
        if dx.abs() < 0.01 && dy.abs() < 0.01 {
            return;
        }
        if event.modifiers.control || event.modifiers.platform {
            let anchor = self.local_viewport_point(event.position);
            let factor = if dy > 0.0 { 1.08 } else { 0.925 };
            let next_zoom = (self.transform.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
            self.zoom_around_local_point(anchor, next_zoom);
        } else {
            self.transform.pan_by(dx, dy);
        }
        self.follow_active_node = false;
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let step = if event.keystroke.modifiers.shift {
            48.0_f32
        } else {
            16.0_f32
        };
        let delta = match event.keystroke.key.as_str() {
            "left" => Some((-step, 0.0)),
            "right" => Some((step, 0.0)),
            "up" => Some((0.0, -step)),
            "down" => Some((0.0, step)),
            _ => None,
        };
        let Some((dx, dy)) = delta else {
            return;
        };
        let (Some(cid), Some(pid), current_pos) = ({
            let h = self.host.read(cx);
            let cid = h.active_canvas_id(cx);
            let pid = h.selected_placement_id(cx);
            let pos = cid
                .as_ref()
                .and_then(|c| h.owner(cx).canvas(c))
                .and_then(|rec| {
                    pid.as_ref().and_then(|target| {
                        rec.placements
                            .iter()
                            .find(|p| &p.placement_id == target)
                            .map(|p| p.position)
                    })
                });
            (cid, pid, pos)
        }) else {
            return;
        };
        if let Some(pos) = current_pos {
            let next = CanvasPoint::new((pos.x + dx).max(8.0), (pos.y + dy).max(8.0));
            self.follow_active_node = false;
            self.host.update(cx, |host, cx| {
                host.move_placement(&cid, &pid, next, cx);
            });
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn render_corner_minimap(
        &self,
        canvas_opt: Option<&CanvasRecord>,
        layout_opt: Option<&ResolvedCanvasLayout>,
        active_works: &[ActiveWorkSummary],
        collapsed_mode: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let mw = self.profile.minimap_width_px;
        let mh = self.profile.minimap_height_px;
        let follow = self.follow_active_node;

        let minimap_nodes = layout_opt
            .map(|l| l.minimap_nodes.clone())
            .unwrap_or_default();
        let viewport_box = layout_opt.map(|l| l.minimap_viewport_rect);

        let mut mini_wires: Vec<MinimapWireSpec> = Vec::new();
        if let (Some(canvas_rec), Some(layout)) = (canvas_opt, layout_opt) {
            let node_centers: BTreeMap<String, (f32, f32)> = layout
                .minimap_nodes
                .iter()
                .map(|mn| {
                    (
                        mn.placement_id.as_str().to_string(),
                        (
                            mn.rect.x + mn.rect.width * 0.5,
                            mn.rect.y + mn.rect.height * 0.5,
                        ),
                    )
                })
                .collect();

            let mut obj_to_pl = BTreeMap::new();
            let mut step_to_pl = BTreeMap::new();
            let mut res_to_pl = BTreeMap::new();
            for pl in &canvas_rec.placements {
                match &pl.target {
                    PlacementTarget::Object { object_id } => {
                        obj_to_pl.insert(
                            object_id.as_str().to_string(),
                            pl.placement_id.as_str().to_string(),
                        );
                    }
                    PlacementTarget::Step { step_id } => {
                        step_to_pl.insert(
                            step_id.as_str().to_string(),
                            pl.placement_id.as_str().to_string(),
                        );
                    }
                    PlacementTarget::Result { result_id } => {
                        res_to_pl.insert(
                            result_id.as_str().to_string(),
                            pl.placement_id.as_str().to_string(),
                        );
                    }
                    PlacementTarget::Machine { .. } | PlacementTarget::ActiveRun { .. } => {}
                }
            }

            let host_ref = self.host.read(cx);
            for conn in &canvas_rec.connections {
                let s_pid = match &conn.from {
                    ConnectionEndpoint::ObjectOutput { object_id } => {
                        obj_to_pl.get(object_id.as_str()).cloned()
                    }
                    ConnectionEndpoint::StepOutput { step_id, .. } => {
                        step_to_pl.get(step_id.as_str()).cloned()
                    }
                    ConnectionEndpoint::ResultOutput { result_id } => {
                        res_to_pl.get(result_id.as_str()).cloned().or_else(|| {
                            host_ref
                                .owner(cx)
                                .result(result_id)
                                .and_then(|r| step_to_pl.get(r.producer_step_id.as_str()).cloned())
                        })
                    }
                    ConnectionEndpoint::MachineNode { .. }
                    | ConnectionEndpoint::ActiveRunNode { .. } => None,
                };
                let e_pid = match &conn.to {
                    ConnectionTarget::StepInput { step_id, .. }
                    | ConnectionTarget::StepSchedule { step_id } => {
                        step_to_pl.get(step_id.as_str()).cloned()
                    }
                    ConnectionTarget::Container { placement_id } => {
                        Some(placement_id.as_str().to_string())
                    }
                    ConnectionTarget::WorkAssignment { .. } => None,
                };
                if let (Some(sp), Some(ep)) = (s_pid, e_pid)
                    && let (Some(&s_pt), Some(&e_pt)) =
                        (node_centers.get(&sp), node_centers.get(&ep))
                {
                    let style = self
                        .edge_presenters
                        .resolve_style(conn, host_ref.owner(cx), cx);
                    mini_wires.push(MinimapWireSpec {
                        start: s_pt,
                        end: e_pt,
                        color: style.stroke_color,
                    });
                }
            }
        }

        let primary_col = theme.primary;
        let info_col = theme.info;
        let muted_col = theme.muted_foreground;
        let card_fill = theme.secondary;
        let host_dbl = self.host.clone();
        let host_toggle = self.host.clone();
        let this_follow = cx.entity();

        v_flex()
            .id("gwb-corner-minimap")
            .w(px(if collapsed_mode { mw.max(296.0) } else { mw }))
            .p_2()
            .gap_1p5()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover.opacity(0.95))
            .shadow_md()
            .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                cx.stop_propagation();
                if ev.click_count >= 2 {
                    host_dbl.update(cx, |h, cx| {
                        h.set_minimap_collapsed(false, cx);
                    });
                }
            })
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child(if collapsed_mode {
                                "MINIMAP · 2× CLICK TO EXPAND"
                            } else {
                                "MINIMAP"
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .child(
                                Button::new("gwb-minimap-follow-active")
                                    .xsmall()
                                    .when(follow, |b| b.primary())
                                    .when(!follow, |b| b.ghost())
                                    .label(if follow { "Following" } else { "Follow" })
                                    .on_click(move |_, _, cx| {
                                        this_follow.update(cx, |v, cx| {
                                            v.set_follow_active_node(!follow, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("gwb-minimap-toggle-expand")
                                    .xsmall()
                                    .outline()
                                    .label(if collapsed_mode { "Expand" } else { "Compact" })
                                    .on_click(move |_, _, cx| {
                                        host_toggle.update(cx, |h, cx| {
                                            h.set_minimap_collapsed(!collapsed_mode, cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .id("gwb-corner-minimap-radar")
                    .relative()
                    .w_full()
                    .h(px(mh))
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |bounds, _, _| bounds,
                            move |_, bounds, window, _| {
                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    for w in &mini_wires {
                                        let mut b = PathBuilder::stroke(px(1.4));
                                        b.move_to(point(
                                            bounds.origin.x + px(w.start.0),
                                            bounds.origin.y + px(w.start.1),
                                        ));
                                        b.line_to(point(
                                            bounds.origin.x + px(w.end.0),
                                            bounds.origin.y + px(w.end.1),
                                        ));
                                        if let Ok(path) = b.build() {
                                            window.paint_path(path, w.color.opacity(0.85));
                                        }
                                    }
                                    for node in &minimap_nodes {
                                        let node_bounds = Bounds::new(
                                            point(
                                                bounds.origin.x + px(node.rect.x),
                                                bounds.origin.y + px(node.rect.y),
                                            ),
                                            size(px(node.rect.width), px(node.rect.height)),
                                        );
                                        let col = if node.is_active { info_col } else { card_fill };
                                        window.paint_quad(fill(node_bounds, col));
                                        let mut border_path =
                                            PathBuilder::stroke(px(if node.is_active {
                                                1.8
                                            } else {
                                                1.0
                                            }));
                                        let p0 = node_bounds.origin;
                                        let p1 = point(
                                            node_bounds.origin.x + node_bounds.size.width,
                                            node_bounds.origin.y,
                                        );
                                        let p2 = point(
                                            node_bounds.origin.x + node_bounds.size.width,
                                            node_bounds.origin.y + node_bounds.size.height,
                                        );
                                        let p3 = point(
                                            node_bounds.origin.x,
                                            node_bounds.origin.y + node_bounds.size.height,
                                        );
                                        border_path.move_to(p0);
                                        border_path.line_to(p1);
                                        border_path.line_to(p2);
                                        border_path.line_to(p3);
                                        border_path.close();
                                        if let Ok(p) = border_path.build() {
                                            window.paint_path(
                                                p,
                                                if node.is_active {
                                                    info_col
                                                } else {
                                                    muted_col.opacity(0.65)
                                                },
                                            );
                                        }
                                    }
                                    if let Some(vp) = viewport_box {
                                        let mut vp_path = PathBuilder::stroke(px(1.2));
                                        let x0 = bounds.origin.x + px(vp.x);
                                        let y0 = bounds.origin.y + px(vp.y);
                                        let x1 = x0 + px(vp.width);
                                        let y1 = y0 + px(vp.height);
                                        vp_path.move_to(point(x0, y0));
                                        vp_path.line_to(point(x1, y0));
                                        vp_path.line_to(point(x1, y1));
                                        vp_path.line_to(point(x0, y1));
                                        vp_path.close();
                                        if let Ok(p) = vp_path.build() {
                                            window.paint_path(p, primary_col.opacity(0.75));
                                        }
                                    }
                                });
                            },
                        )
                        .size_full(),
                    )
                    .test_support(),
            )
            .when(!active_works.is_empty(), |col| {
                col.children(active_works.iter().take(2).map(|w| {
                    let wid_steer = w.work_id.clone();
                    let wid_stop = w.work_id.clone();
                    let h_steer = self.host.clone();
                    let h_stop = self.host.clone();
                    h_flex()
                        .id(SharedString::from(format!(
                            "gwb-minimap-work-{}",
                            w.work_id
                        )))
                        .px_1p5()
                        .py_1()
                        .rounded_sm()
                        .bg(theme.secondary)
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .truncate()
                                .child(format!("{} · {}", w.title, w.status_label)),
                        )
                        .child(
                            h_flex()
                                .gap_0p5()
                                .flex_shrink_0()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "gwb-minimap-steer-{}",
                                        w.work_id
                                    )))
                                    .xsmall()
                                    .when(w.is_selected_target, |b| b.primary())
                                    .when(!w.is_selected_target, |b| b.outline())
                                    .label(if w.is_selected_target {
                                        "Target"
                                    } else {
                                        "Steer"
                                    })
                                    .on_click(
                                        move |_, _, cx| {
                                            let id = wid_steer.clone();
                                            h_steer.update(cx, |h, cx| {
                                                h.select_active_work_target(&id, cx);
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "gwb-minimap-stop-{}",
                                        w.work_id
                                    )))
                                    .xsmall()
                                    .ghost()
                                    .label("Stop")
                                    .on_click(
                                        move |_, _, cx| {
                                            let id = wid_stop.clone();
                                            h_stop.update(cx, |h, cx| {
                                                h.stop_active_work(&id, cx);
                                            });
                                        },
                                    ),
                                ),
                        )
                        .test_support()
                }))
            })
            .test_support()
            .into_any_element()
    }

    fn render_spatial_body(
        &mut self,
        canvas_rec: &CanvasRecord,
        active_works: &[ActiveWorkSummary],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(alt) = self
            .host
            .update(cx, |h, cx| h.render_alternate_mode(canvas_rec, window, cx))
        {
            return alt;
        }

        if canvas_rec.placements.is_empty() {
            if let Some(empty) = self
                .host
                .update(cx, |h, cx| h.render_empty_canvas(canvas_rec, window, cx))
            {
                return empty;
            }
            return v_flex()
                .id("gwb-empty-canvas")
                .flex_1()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Empty canvas — add an input or step to begin.")
                .test_support()
                .into_any_element();
        }

        let active_pid = self.host.read(cx).active_placement_id(cx);
        let selected_pid = self.host.read(cx).selected_placement_id(cx);
        let mut metrics = self.current_metrics();
        let mut resolved =
            CanvasLayoutResolver::resolve(canvas_rec, &self.profile, &metrics, active_pid.as_ref());
        if self.follow_active_node
            && let Some(ref apid) = active_pid
            && let Some(followed) =
                CanvasLayoutResolver::follow_active_node_transform(&resolved, apid, &metrics)
        {
            self.transform = followed;
            metrics.transform = followed;
            resolved = CanvasLayoutResolver::resolve(
                canvas_rec,
                &self.profile,
                &metrics,
                active_pid.as_ref(),
            );
        }
        self.last_layout = Some(resolved.clone());

        // Map placed targets to resolved world rectangles so wires connect smoothly at any zoom/drag.
        let mut obj_rect = BTreeMap::new();
        let mut step_rect = BTreeMap::new();
        let mut res_rect = BTreeMap::new();
        for pl in &canvas_rec.placements {
            let Some(&rect) = resolved.node_rects.get(&pl.placement_id) else {
                continue;
            };
            match &pl.target {
                PlacementTarget::Object { object_id } => {
                    obj_rect.insert(object_id.as_str().to_string(), rect);
                }
                PlacementTarget::Step { step_id } => {
                    step_rect.insert(step_id.as_str().to_string(), rect);
                }
                PlacementTarget::Result { result_id } => {
                    res_rect.insert(result_id.as_str().to_string(), rect);
                }
                PlacementTarget::Machine { .. } | PlacementTarget::ActiveRun { .. } => {}
            }
        }

        let mut wires: Vec<WirePaintSpec> = Vec::new();
        let mut wire_pills: Vec<(String, CanvasPoint, String)> = Vec::new();
        {
            let host_ref = self.host.read(cx);
            let owner = host_ref.owner(cx);
            let anchor_y = resolved.port_anchor_y_px;
            for conn in &canvas_rec.connections {
                let start = match &conn.from {
                    ConnectionEndpoint::ObjectOutput { object_id } => obj_rect
                        .get(object_id.as_str())
                        .map(|r| CanvasPoint::new(r.right(), r.y + anchor_y)),
                    ConnectionEndpoint::StepOutput { step_id, .. } => step_rect
                        .get(step_id.as_str())
                        .map(|r| CanvasPoint::new(r.right(), r.y + anchor_y)),
                    ConnectionEndpoint::ResultOutput { result_id } => res_rect
                        .get(result_id.as_str())
                        .copied()
                        .or_else(|| {
                            owner.result(result_id).and_then(|res| {
                                step_rect.get(res.producer_step_id.as_str()).copied()
                            })
                        })
                        .map(|r| CanvasPoint::new(r.right(), r.y + anchor_y)),
                    ConnectionEndpoint::MachineNode { .. }
                    | ConnectionEndpoint::ActiveRunNode { .. } => None,
                };
                let end = match &conn.to {
                    ConnectionTarget::StepInput { step_id, .. }
                    | ConnectionTarget::StepSchedule { step_id } => step_rect
                        .get(step_id.as_str())
                        .map(|r| CanvasPoint::new(r.x, r.y + anchor_y)),
                    ConnectionTarget::Container { placement_id } => resolved
                        .node_rects
                        .get(placement_id)
                        .map(|r| CanvasPoint::new(r.x, r.y + anchor_y)),
                    ConnectionTarget::WorkAssignment { .. } => None,
                };
                if let (Some(s), Some(e)) = (start, end) {
                    let style = self.edge_presenters.resolve_style(conn, owner, cx);
                    let mid = CanvasPoint::new((s.x + e.x) * 0.5, (s.y + e.y) * 0.5);
                    wire_pills.push((
                        conn.connection_id.as_str().to_string(),
                        self.transform.canvas_to_screen(mid),
                        style.badge_label.clone(),
                    ));
                    wires.push(WirePaintSpec {
                        start: self.transform.canvas_to_screen(s),
                        end: self.transform.canvas_to_screen(e),
                        style,
                    });
                }
            }
        }

        let mut node_elements: Vec<AnyElement> = Vec::with_capacity(canvas_rec.placements.len());
        for pl in &canvas_rec.placements {
            let rect = resolved
                .node_rects
                .get(&pl.placement_id)
                .copied()
                .unwrap_or_default();
            let screen_pt = self
                .transform
                .canvas_to_screen(CanvasPoint::new(rect.x, rect.y));
            let scaled_w = (resolved.card_width_px * self.transform.zoom).max(150.0);
            let is_sel = selected_pid.as_ref() == Some(&pl.placement_id);
            let is_act = active_pid.as_ref() == Some(&pl.placement_id);

            let card_body = {
                let custom = {
                    let host_ref = self.host.read(cx);
                    self.node_presenters
                        .find_matching(&pl.target, host_ref.owner(cx))
                        .cloned()
                };
                if let Some(presenter) = custom {
                    let host_ref = self.host.read(cx);
                    let nctx = NodePresentationContext {
                        canvas: canvas_rec,
                        placement: pl,
                        owner: host_ref.owner(cx),
                        layout: &resolved,
                        detail_level: resolved.detail_level,
                        is_selected: is_sel,
                        is_active: is_act,
                    };
                    presenter.render(&nctx, window, cx)
                } else {
                    let host_rendered = self.host.update(cx, |h, cx| {
                        let args = HostNodeRenderArgs {
                            canvas: canvas_rec,
                            placement: pl,
                            layout: &resolved,
                            detail_level: resolved.detail_level,
                            is_selected: is_sel,
                            is_active: is_act,
                        };
                        h.render_host_node(&args, window, cx)
                    });
                    match host_rendered {
                        Some(el) => el,
                        None => {
                            let host_ref = self.host.read(cx);
                            let nctx = NodePresentationContext {
                                canvas: canvas_rec,
                                placement: pl,
                                owner: host_ref.owner(cx),
                                layout: &resolved,
                                detail_level: resolved.detail_level,
                                is_selected: is_sel,
                                is_active: is_act,
                            };
                            render_standalone_default_node(&nctx, cx)
                        }
                    }
                }
            };

            let pid_measure = pl.placement_id.clone();
            let pid_drag = pl.placement_id.clone();
            let cid_drag = canvas_rec.canvas_id.clone();
            let rect_pos = (rect.x, rect.y);
            let zoom_for_measure = self.transform.zoom.max(MIN_ZOOM);
            let this_measure = cx.entity();
            let this_drag = cx.entity();
            let host_sel = self.host.clone();
            let focus_for_drag = self.focus_handle.clone();
            let grip_color = cx.theme().muted_foreground.opacity(0.45);

            node_elements.push(
                div()
                    .id(SharedString::from(format!(
                        "gwb-node-frame-{}",
                        pl.placement_id.as_str()
                    )))
                    .absolute()
                    .left(px(screen_pt.x))
                    .top(px(screen_pt.y))
                    .w(px(scaled_w))
                    .on_prepaint(move |bounds, _, cx| {
                        let unscaled = MeasuredNodeSize {
                            width: f32::from(bounds.size.width) / zoom_for_measure,
                            height: f32::from(bounds.size.height) / zoom_for_measure,
                        };
                        this_measure.update(cx, |v, _| {
                            v.measured_nodes.insert(pid_measure.clone(), unscaled);
                        });
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        // Prevent node clicks from starting a background viewport pan.
                        cx.stop_propagation();
                    })
                    .child(
                        // Subtle top drag handle for interactive pointer relocation
                        div()
                            .id(SharedString::from(format!(
                                "gwb-node-drag-{}",
                                pl.placement_id.as_str()
                            )))
                            .w_full()
                            .h(px(10.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_grab()
                            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                cx.stop_propagation();
                                window.focus(&focus_for_drag, cx);
                                let pid_s = pid_drag.clone();
                                host_sel.update(cx, |h, cx| {
                                    h.select_placement(Some(pid_s), cx);
                                });
                                let cid_c = cid_drag.clone();
                                let pid_c = pid_drag.clone();
                                this_drag.update(cx, |v, _| {
                                    let local = v.local_viewport_point(ev.position);
                                    let world = v.screen_to_canvas(local);
                                    v.drag = Some(CanvasDragMode::Node {
                                        canvas_id: cid_c,
                                        placement_id: pid_c,
                                        grab_offset_canvas: (
                                            world.x - rect_pos.0,
                                            world.y - rect_pos.1,
                                        ),
                                    });
                                });
                            })
                            .child(div().w(px(28.0)).h(px(3.0)).rounded_full().bg(grip_color))
                            .test_support(),
                    )
                    .child(card_body)
                    .test_support()
                    .into_any_element(),
            );
        }

        let theme = cx.theme();
        let border_col = theme.border;
        let popover_bg = theme.popover;
        let muted_fg = theme.muted_foreground;
        let zoom_pct = (self.transform.zoom * 100.0).round() as i32;
        let profile_label = self.profile.label.clone();

        let this_zout = cx.entity();
        let this_zreset = cx.entity();
        let this_zin = cx.entity();
        let this_prof = cx.entity();

        let minimap_overlay = self.show_corner_minimap.then(|| {
            self.render_corner_minimap(Some(canvas_rec), Some(&resolved), active_works, false, cx)
        });

        div()
            .id("gwb-plan-canvas-scroll")
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_viewport_mouse_down))
            .on_mouse_move(cx.listener(Self::on_viewport_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_viewport_mouse_up))
            .on_scroll(cx.listener(Self::on_viewport_scroll))
            // Layer 1: GPU-painted cubic-bezier wires (dot grid lives on the unified outer surface!)
            .child(
                canvas(
                    move |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            for wire in &wires {
                                paint_styled_bezier_wire(bounds, wire, window);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            // Layer 2: Semantic relationship pills along wire midpoints
            .children(wire_pills.into_iter().map(|(cid, mid, label)| {
                let aria = label.clone();
                div()
                    .id(SharedString::from(format!("gwb-wire-label-{cid}")))
                    .aria_label(aria)
                    .absolute()
                    .left(px((mid.x - 48.0).max(4.0)))
                    .top(px((mid.y - 11.0).max(4.0)))
                    .px_1p5()
                    .py_0p5()
                    .rounded_full()
                    .border_1()
                    .border_color(border_col)
                    .bg(popover_bg)
                    .text_xs()
                    .text_color(muted_fg)
                    .child(label)
                    .test_support()
            }))
            // Layer 3: Interactive draggable & measurable placed nodes
            .children(node_elements)
            // Layer 4: Quiet floating zoom & design-profile HUD pill (top-right)
            .child(
                h_flex()
                    .id("gwb-canvas-hud")
                    .absolute()
                    .top_3()
                    .right_4()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .border_color(border_col)
                    .bg(popover_bg.opacity(0.92))
                    .shadow_sm()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("gwb-zoom-out")
                            .xsmall()
                            .ghost()
                            .label("−")
                            .on_click(move |_, _, cx| {
                                this_zout.update(cx, |v, cx| v.zoom_by(0.85, cx));
                            }),
                    )
                    .child(
                        Button::new("gwb-zoom-reset")
                            .xsmall()
                            .ghost()
                            .label(format!("{zoom_pct}%"))
                            .on_click(move |_, _, cx| {
                                this_zreset.update(cx, |v, cx| v.reset_transform(cx));
                            }),
                    )
                    .child(
                        Button::new("gwb-zoom-in")
                            .xsmall()
                            .ghost()
                            .label("+")
                            .on_click(move |_, _, cx| {
                                this_zin.update(cx, |v, cx| v.zoom_by(1.18, cx));
                            }),
                    )
                    .child(
                        Button::new("gwb-cycle-design-profile")
                            .xsmall()
                            .outline()
                            .label(format!("Profile: {profile_label}"))
                            .on_click(move |_, _, cx| {
                                this_prof.update(cx, |v, cx| v.cycle_design_profile(cx));
                            }),
                    )
                    .test_support(),
            )
            // Layer 5: Persistent corner minimap anchored bottom-right above composer exclusion zone
            .when_some(minimap_overlay, |el, mini| {
                el.child(div().absolute().bottom_2().right_2().child(mini))
            })
            .test_support()
            .into_any_element()
    }
}

impl<H: GraphCanvasHost> Render for GraphCanvasView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (active_cid, collapsed, active_works) = {
            let h = self.host.read(cx);
            (
                h.active_canvas_id(cx),
                h.is_minimap_collapsed(cx),
                h.active_work_summaries(cx),
            )
        };
        let canvas_rec = active_cid
            .as_ref()
            .and_then(|cid| self.host.read(cx).owner(cx).canvas(cid).cloned());

        let top_chrome = if collapsed {
            None
        } else {
            self.host
                .update(cx, |h, cx| h.render_top_chrome(window, cx))
        };

        let viewport_content: AnyElement = if collapsed {
            let resolved_for_mini = canvas_rec.as_ref().map(|rec| {
                let apid = self.host.read(cx).active_placement_id(cx);
                let metrics = self.current_metrics();
                let res =
                    CanvasLayoutResolver::resolve(rec, &self.profile, &metrics, apid.as_ref());
                self.last_layout = Some(res.clone());
                res
            });
            let mini = self.render_corner_minimap(
                canvas_rec.as_ref(),
                resolved_for_mini.as_ref(),
                &active_works,
                true,
                cx,
            );
            let host_overview = self
                .host
                .update(cx, |h, cx| h.render_collapsed_overview(window, cx));
            h_flex()
                .id("gwb-compact-scroll")
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .p_4()
                .gap_4()
                .items_start()
                .when_some(host_overview, |row, ov| {
                    row.child(div().flex_1().min_w_0().child(ov))
                })
                .child(div().flex_shrink_0().child(mini))
                .test_support()
                .into_any_element()
        } else if let Some(ref rec) = canvas_rec {
            self.render_spatial_body(rec, &active_works, window, cx)
        } else if let Some(landing) = self.host.update(cx, |h, cx| h.render_landing(window, cx)) {
            landing
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(Tag::secondary().child("No canvas selected"))
                .into_any_element()
        };

        let bottom_overlay = self
            .host
            .update(cx, |h, cx| h.render_bottom_overlay(window, cx));

        let theme = cx.theme();
        let bg_col = theme.background;
        let fg_col = theme.foreground;
        let dot_color = theme.muted_foreground.opacity(0.18);
        let grid_spacing = (self.profile.grid_spacing_px * self.transform.zoom).clamp(12.0, 56.0);
        let grid_offset_x = self.transform.pan_x.rem_euclid(grid_spacing);
        let grid_offset_y = self.transform.pan_y.rem_euclid(grid_spacing);

        let this_surface_b = cx.entity();
        let this_vp_b = cx.entity();
        let this_overlay_b = cx.entity();

        div()
            .id("gwb-unified-surface")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(bg_col)
            .text_color(fg_col)
            .overflow_hidden()
            .on_prepaint(move |bounds, _, cx| {
                this_surface_b.update(cx, |v, _| {
                    v.surface_bounds = Some(bounds);
                });
            })
            // Layer 0: ONE continuous spatial dot-grid surface spanning behind canvas AND floating composer!
            .child(
                canvas(
                    move |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            paint_transformed_dot_grid(
                                bounds,
                                grid_spacing,
                                (grid_offset_x, grid_offset_y),
                                dot_color,
                                window,
                            );
                        });
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            // Layer 1: Unified surface flex column (no divider wall, no separate composer background shelf!)
            .child(
                v_flex()
                    .relative()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .when_some(top_chrome, |col, top| col.child(top))
                    .child(
                        div()
                            .id("gwb-spatial-viewport")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .on_prepaint(move |bounds, _, cx| {
                                this_vp_b.update(cx, |v, _| {
                                    v.viewport_bounds = Some(bounds);
                                });
                            })
                            .child(viewport_content)
                            .test_support(),
                    )
                    .when_some(bottom_overlay, |col, overlay| {
                        // Transparent dock sitting directly on the unified canvas surface (NO border_t_1 wall!)
                        col.child(
                            div()
                                .id("gwb-composer-slot")
                                .flex_shrink_0()
                                .w_full()
                                .on_prepaint(move |bounds, _, cx| {
                                    this_overlay_b.update(cx, |v, _| {
                                        v.bottom_overlay_bounds = Some(bounds);
                                    });
                                })
                                .child(overlay)
                                .test_support(),
                        )
                    }),
            )
            .test_support()
    }
}

fn paint_transformed_dot_grid(
    bounds: Bounds<Pixels>,
    spacing: f32,
    offset: (f32, f32),
    dot_color: Hsla,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let step = spacing.max(10.0);
    let mut y = offset.1;
    while y < h {
        let mut x = offset.0;
        while x < w {
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                    size(px(1.7), px(1.7)),
                ),
                dot_color,
            ));
            x += step;
        }
        y += step;
    }
}

fn paint_styled_bezier_wire(bounds: Bounds<Pixels>, wire: &WirePaintSpec, window: &mut Window) {
    let p0 = point(
        bounds.origin.x + px(wire.start.x),
        bounds.origin.y + px(wire.start.y),
    );
    let p3 = point(
        bounds.origin.x + px(wire.end.x),
        bounds.origin.y + px(wire.end.y),
    );
    let dx = (wire.end.x - wire.start.x).abs().max(48.0) * wire.style.curvature.clamp(0.15, 0.85);
    let p1 = point(p0.x + px(dx), p0.y);
    let p2 = point(p3.x - px(dx), p3.y);

    let mut builder = PathBuilder::stroke(px(wire.style.stroke_width_px.max(1.0)));
    if wire.style.dashed {
        builder = builder.dash_array(&[px(6.0), px(4.0)]);
    }
    builder.move_to(p0);
    builder.cubic_bezier_to(p3, p1, p2);
    if let Ok(path) = builder.build() {
        window.paint_path(path, wire.style.stroke_color);
    }

    let ax = f32::from(p3.x);
    let ay = f32::from(p3.y);
    let mut arrow = PathBuilder::fill();
    arrow.move_to(Point::new(px(ax), px(ay)));
    arrow.line_to(Point::new(px(ax - 7.0), px(ay - 4.0)));
    arrow.line_to(Point::new(px(ax - 7.0), px(ay + 4.0)));
    arrow.close();
    if let Ok(path) = arrow.build() {
        window.paint_path(path, wire.style.stroke_color);
    }
}
