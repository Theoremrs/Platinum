//! Real interactive pan/zoom/drag GPUI `canvas` + `PathBuilder` spatial topology map
//! for **Devices & Runtimes** (`P3-02`, `P3-AT-03`, `P3-AT-04`).
//!
//! Visual and behavioral architecture inspired by T3 Code's Environments Map:
//! - Subtle dot-grid spatial canvas that pans and zooms smoothly with the camera.
//! - Rounded `"This device"` pill anchor on the left; hosts, Agent Edge runtimes,
//!   Fly Machines, Sprites, Durable Objects, and Unknown resources placed cleanly
//!   with quiet, scannable faces.
//! - Endpoint-attached cubic-bezier curves (`PathBuilder`) with route pills
//!   (`This device`, `LAN`, `Tailscale`, `HTTPS`, `SSH`, `↑↓ Full access`, `Runs on`,
//!   `Uses state`, `Requires`) seated along each bezier midpoint.
//! - Full interactive pointer pipeline: drag empty canvas to pan, scroll wheel to
//!   cursor-anchored zoom, click node or edge/pill to inspect, drag any node to
//!   reposition it live (attached curve endpoints & pills follow immediately!).
//! - Camera, zoom, and pinned positions persist independently in `topology_layout.json`
//!   so live observation updates and reconnects never cause layout jumps.

use std::collections::BTreeMap;

use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, Bounds, ContentMask, Context, Corners, Entity, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PathBuilder,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _,
    Styled, Subscription, Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, size,
};
use platinum_core::topology::{
    DurableObjectState, NodeGeometry, ObservationState, ResourceNodeId, RouteVerification,
    RoutedEdgeGeometry, RuntimeNode, RuntimeNodeKind, TopologyEdge, TopologyEdgeKind, WorldPoint,
    compute_routed_edges, compute_spatial_layout, hit_test_edge, hit_test_node,
};

use crate::controller::DesktopController;
use crate::icons::{AppIcon, app_icon, app_icon_name};

#[derive(Clone, Copy)]
struct PaintEdge {
    start: WorldPoint,
    ctrl_a: WorldPoint,
    ctrl_b: WorldPoint,
    end: WorldPoint,
    color: Hsla,
    width: f32,
    dashed: bool,
    bidirectional: bool,
}

#[derive(Debug, Clone)]
enum DragMode {
    Pan {
        last_screen: WorldPoint,
    },
    Node {
        node_id: ResourceNodeId,
        grab_offset_world: WorldPoint,
    },
}

/// Interactive spatial canvas element owning viewport bounds and pointer drag state.
pub struct TopologyCanvasView {
    controller: Entity<DesktopController>,
    canvas_bounds: Option<Bounds<Pixels>>,
    drag: Option<DragMode>,
    did_initial_fit: bool,
    _subscription: Subscription,
}

impl TopologyCanvasView {
    pub fn new(
        controller: Entity<DesktopController>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.observe(&controller, |_, _, cx| cx.notify());
        Self {
            controller,
            canvas_bounds: None,
            drag: None,
            did_initial_fit: false,
            _subscription: sub,
        }
    }

    fn local_point(&self, window_pos: Point<Pixels>) -> WorldPoint {
        if let Some(bounds) = self.canvas_bounds {
            WorldPoint::new(
                f32::from(window_pos.x - bounds.origin.x),
                f32::from(window_pos.y - bounds.origin.y),
            )
        } else {
            WorldPoint::new(f32::from(window_pos.x), f32::from(window_pos.y))
        }
    }

    /// Programmatically pan, zoom, drag, or fit — also exercised directly by headless UI tests.
    pub fn fit_view(&mut self, cx: &mut Context<Self>) {
        let (vw, vh) = self
            .canvas_bounds
            .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
            .unwrap_or((820.0, 520.0));
        self.controller.update(cx, |ctrl, cx| {
            let graph = ctrl.visible_topology_graph();
            let boxes = compute_spatial_layout(&graph, ctrl.topology_layout.state());
            ctrl.topology_layout
                .state_mut()
                .fit_to_bounds(&boxes, vw, vh);
            ctrl.topology_layout.flush();
            cx.notify();
        });
    }

    pub fn zoom_step(&mut self, factor: f32, cx: &mut Context<Self>) {
        let anchor = self
            .canvas_bounds
            .map(|b| {
                WorldPoint::new(
                    f32::from(b.size.width) * 0.5,
                    f32::from(b.size.height) * 0.5,
                )
            })
            .unwrap_or_else(|| WorldPoint::new(400.0, 260.0));
        self.controller.update(cx, |ctrl, cx| {
            ctrl.topology_layout.state_mut().zoom_around(anchor, factor);
            ctrl.topology_layout.flush();
            cx.notify();
        });
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let screen_pt = self.local_point(event.position);
        let (graph, layout_state) = {
            let ctrl = self.controller.read(cx);
            (
                ctrl.visible_topology_graph(),
                ctrl.topology_layout.state().clone(),
            )
        };
        let world_pt = layout_state.screen_to_world(screen_pt);
        let boxes = compute_spatial_layout(&graph, &layout_state);
        let routed = compute_routed_edges(&graph, &boxes);

        if let Some(node_id) = hit_test_node(&boxes, world_pt) {
            if let Some(geom) = boxes.get(&node_id) {
                let grab_offset_world = WorldPoint::new(world_pt.x - geom.x, world_pt.y - geom.y);
                self.drag = Some(DragMode::Node {
                    node_id: node_id.clone(),
                    grab_offset_world,
                });
                self.controller.update(cx, |ctrl, cx| {
                    ctrl.selected_edge_id = None;
                    ctrl.selected_resource_id = Some(node_id);
                    cx.notify();
                });
            }
            return;
        }

        if let Some(edge_id) = hit_test_edge(&routed, world_pt, 12.0 / layout_state.zoom.max(0.5)) {
            self.drag = None;
            self.controller.update(cx, |ctrl, cx| {
                ctrl.selected_edge_id = Some(edge_id);
                cx.notify();
            });
            return;
        }

        // Empty canvas drag pans the spatial viewport smoothly.
        self.drag = Some(DragMode::Pan {
            last_screen: screen_pt,
        });
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let screen_pt = self.local_point(event.position);
        match self.drag.clone() {
            Some(DragMode::Pan { last_screen }) => {
                let dx = screen_pt.x - last_screen.x;
                let dy = screen_pt.y - last_screen.y;
                self.drag = Some(DragMode::Pan {
                    last_screen: screen_pt,
                });
                self.controller.update(cx, |ctrl, cx| {
                    ctrl.topology_layout.state_mut().pan_by(dx, dy);
                    cx.notify();
                });
            }
            Some(DragMode::Node {
                node_id,
                grab_offset_world,
            }) => {
                self.controller.update(cx, |ctrl, cx| {
                    let world_pt = ctrl.topology_layout.state().screen_to_world(screen_pt);
                    let next_pos = WorldPoint::new(
                        world_pt.x - grab_offset_world.x,
                        world_pt.y - grab_offset_world.y,
                    );
                    ctrl.topology_layout.pin_node(node_id, next_pos);
                    cx.notify();
                });
            }
            None => {}
        }
    }

    fn on_mouse_up(&mut self, _event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.controller.update(cx, |ctrl, _| {
                ctrl.topology_layout.flush();
            });
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta_y = match event.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y),
            ScrollDelta::Lines(l) => l.y * 18.0,
            ScrollDelta::Pages(p) => p.y * f32::from(_window.viewport_size().height),
        };
        if delta_y.abs() < 0.01 {
            return;
        }
        let anchor = self.local_point(event.position);
        let factor = if delta_y > 0.0 { 1.08 } else { 0.925 };
        self.controller.update(cx, |ctrl, cx| {
            ctrl.topology_layout.state_mut().zoom_around(anchor, factor);
            ctrl.topology_layout.flush();
            cx.notify();
        });
        cx.stop_propagation();
    }
}

struct EdgeVisual {
    geom: RoutedEdgeGeometry,
    color: Hsla,
    width: f32,
    dashed: bool,
    selected: bool,
}

impl Render for TopologyCanvasView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let graph = ctrl.visible_topology_graph();
        let layout_state = ctrl.topology_layout.state().clone();
        let selected_node_id = ctrl.selected_resource_id.clone();
        let selected_edge_id = ctrl.selected_edge_id.clone();
        let active_env_id = ctrl.active_environment.clone();

        let boxes = compute_spatial_layout(&graph, &layout_state);
        let routed_edges = compute_routed_edges(&graph, &boxes);

        // Compute per-node outgoing link count for quiet node subtitle (like T3's `1 link out`).
        let mut link_counts: BTreeMap<ResourceNodeId, usize> = BTreeMap::new();
        for edge in &graph.edges {
            *link_counts.entry(edge.from.clone()).or_insert(0) += 1;
        }

        // Resolve visual styling for every routed edge (`In use` emerald, `Standby` neutral,
        // `Offline`/`Unverified` dashed, `Refused` danger, `PeerLink` bold neutral/accent).
        let edge_by_id: BTreeMap<&str, &TopologyEdge> =
            graph.edges.iter().map(|e| (e.id.as_str(), e)).collect();

        let edge_visuals: Vec<EdgeVisual> = routed_edges
            .iter()
            .map(|geom| {
                let is_sel = selected_edge_id.as_deref() == Some(geom.edge_id.as_str());
                let (color, width, dashed) = match edge_by_id
                    .get(geom.edge_id.as_str())
                    .map(|e| &e.kind)
                {
                    Some(TopologyEdgeKind::ClientRoute {
                        verification: RouteVerification::InUse,
                        ..
                    }) => (theme.success, 2.2, false),
                    Some(TopologyEdgeKind::ClientRoute {
                        verification: RouteVerification::RecentlyVerified { .. },
                        ..
                    }) => (theme.muted_foreground.opacity(0.65), 1.6, false),
                    Some(TopologyEdgeKind::ClientRoute {
                        verification: RouteVerification::SavedUnverified,
                        ..
                    }) => (theme.muted_foreground.opacity(0.45), 1.4, true),
                    Some(TopologyEdgeKind::ClientRoute {
                        verification: RouteVerification::Refused { .. },
                        ..
                    }) => (theme.danger, 1.8, true),
                    Some(TopologyEdgeKind::PeerLink { healthy: true, .. }) => {
                        (theme.foreground.opacity(0.75), 1.9, false)
                    }
                    Some(TopologyEdgeKind::PeerLink { healthy: false, .. }) => {
                        (theme.warning, 1.9, true)
                    }
                    Some(TopologyEdgeKind::RunsOn) => (theme.info.opacity(0.8), 1.6, false),
                    Some(TopologyEdgeKind::UsesState) => (theme.primary.opacity(0.7), 1.5, true),
                    Some(TopologyEdgeKind::Requires) => {
                        (theme.muted_foreground.opacity(0.7), 1.5, false)
                    }
                    None => (theme.border, 1.4, false),
                };
                EdgeVisual {
                    geom: geom.clone(),
                    color: if is_sel { theme.primary } else { color },
                    width: if is_sel { width + 1.0 } else { width },
                    dashed,
                    selected: is_sel,
                }
            })
            .collect();

        let dot_color = theme.muted_foreground.opacity(0.22);
        let canvas_bg = theme.sidebar;
        let zoom_pct = (layout_state.zoom * 100.0).round() as u32;
        let machine_count = graph.nodes.len();
        let edge_count = graph.edges.len();

        let this_entity = cx.entity();
        let this_for_fit = cx.entity();
        let this_zoom_in = cx.entity();
        let this_zoom_out = cx.entity();
        let this_fit_btn = cx.entity();
        let layout_for_paint = layout_state.clone();
        let edges_for_paint: Vec<PaintEdge> = edge_visuals
            .iter()
            .map(|ev| PaintEdge {
                start: ev.geom.start,
                ctrl_a: ev.geom.ctrl_a,
                ctrl_b: ev.geom.ctrl_b,
                end: ev.geom.end,
                color: ev.color,
                width: ev.width,
                dashed: ev.dashed,
                bidirectional: ev.geom.bidirectional,
            })
            .collect();

        let zoom = layout_state.zoom;
        let node_cards: Vec<(RuntimeNode, NodeGeometry, usize)> = graph
            .nodes
            .iter()
            .filter_map(|n| {
                let g = boxes.get(&n.id).copied()?;
                let lc = link_counts.get(&n.id).copied().unwrap_or(0);
                Some((n.clone(), g, lc))
            })
            .collect();

        // Declutter midpoint pills (`P4-03`): show transport routes & peer links (plus any
        // currently selected structural edge), stagger colliding pills, and keep pills clear of node cards!
        let node_screen_rects: Vec<(f32, f32, f32, f32)> = node_cards
            .iter()
            .map(|(_, geom, _)| {
                let o = layout_state.world_to_screen(WorldPoint::new(geom.x, geom.y));
                (o.x, o.y, geom.width * zoom, geom.height * zoom)
            })
            .collect();
        let mut placed_pills: Vec<(WorldPoint, f32)> = Vec::new();
        let edge_pills: Vec<(String, WorldPoint, f32, String, Hsla, bool)> = edge_visuals
            .iter()
            .filter(|ev| {
                ev.selected
                    || matches!(
                        edge_by_id.get(ev.geom.edge_id.as_str()).map(|e| &e.kind),
                        Some(
                            TopologyEdgeKind::ClientRoute { .. }
                                | TopologyEdgeKind::PeerLink { .. }
                        )
                    )
            })
            .map(|ev| {
                let label = ev.geom.pill_label.clone();
                let pill_w = (label.chars().count() as f32 * 6.8 + 22.0).clamp(58.0, 160.0);
                let mut pt = layout_state.world_to_screen(ev.geom.midpoint);
                for _ in 0..8 {
                    let hits_pill = placed_pills.iter().any(|(p, pw)| {
                        (p.x - pt.x).abs() < (pw + pill_w) * 0.5 + 4.0 && (p.y - pt.y).abs() < 26.0
                    });
                    if hits_pill {
                        pt.y += 26.0;
                        continue;
                    }
                    // If a pill's right edge encroaches on a node card, nudge it cleanly left of the node.
                    if let Some(&(nx, _, nw, _)) =
                        node_screen_rects.iter().find(|&&(nx, ny, nw, nh)| {
                            let px_l = pt.x - pill_w * 0.5;
                            let px_r = pt.x + pill_w * 0.5;
                            let py_t = pt.y - 11.0;
                            let py_b = pt.y + 11.0;
                            px_r > nx - 6.0
                                && px_l < nx + nw + 6.0
                                && py_b > ny - 4.0
                                && py_t < ny + nh + 4.0
                        })
                    {
                        let candidate_x = nx - pill_w * 0.5 - 10.0;
                        if (pt.x - candidate_x).abs() < nw {
                            pt.x = candidate_x;
                        } else {
                            pt.y += 26.0;
                        }
                        continue;
                    }
                    break;
                }
                placed_pills.push((pt, pill_w));
                (
                    ev.geom.edge_id.clone(),
                    pt,
                    pill_w,
                    label,
                    ev.color,
                    ev.selected,
                )
            })
            .collect();

        v_flex()
            .id("platinum-topology-canvas-shell")
            .size_full()
            .min_w_0()
            .min_h_0()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(canvas_bg)
            .overflow_hidden()
            .child(
                // Interactive pan / zoom / drag spatial viewport
                div()
                    .id("platinum-topology-viewport")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .cursor_grab()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_scroll(cx.listener(Self::on_scroll_wheel))
                    .on_prepaint(move |bounds, _window, cx| {
                        let needs_fit = {
                            let view = this_entity.read(cx);
                            !view.did_initial_fit
                                && f32::from(bounds.size.width) > 120.0
                                && f32::from(bounds.size.height) > 120.0
                        };
                        this_entity.update(cx, |v, _| {
                            v.canvas_bounds = Some(bounds);
                            if needs_fit {
                                v.did_initial_fit = true;
                            }
                        });
                        if needs_fit {
                            this_for_fit.update(cx, |v, cx| {
                                let has_pins = !v
                                    .controller
                                    .read(cx)
                                    .topology_layout
                                    .state()
                                    .pinned_positions
                                    .is_empty();
                                if !has_pins {
                                    v.fit_view(cx);
                                }
                            });
                        }
                    })
                    // Layer 1: GPU-painted dot grid + cubic-bezier routed edges + arrowheads
                    .child(
                        canvas(
                            move |bounds, _, _| bounds,
                            move |_, bounds, window, _| {
                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    paint_dot_grid(bounds, &layout_for_paint, dot_color, window);
                                    for edge in &edges_for_paint {
                                        let p0 = to_win_pt(
                                            bounds,
                                            layout_for_paint.world_to_screen(edge.start),
                                        );
                                        let p1 = to_win_pt(
                                            bounds,
                                            layout_for_paint.world_to_screen(edge.ctrl_a),
                                        );
                                        let p2 = to_win_pt(
                                            bounds,
                                            layout_for_paint.world_to_screen(edge.ctrl_b),
                                        );
                                        let p3 = to_win_pt(
                                            bounds,
                                            layout_for_paint.world_to_screen(edge.end),
                                        );

                                        let mut builder = PathBuilder::stroke(px(edge.width));
                                        if edge.dashed {
                                            builder = builder.dash_array(&[px(5.0), px(4.0)]);
                                        }
                                        builder.move_to(p0);
                                        builder.cubic_bezier_to(p3, p1, p2);
                                        if let Ok(path) = builder.build() {
                                            window.paint_path(path, edge.color);
                                        }

                                        // Directional endpoint arrowheads (both ends for bidirectional peer links).
                                        paint_arrowhead(p2, p3, edge.color, window);
                                        if edge.bidirectional {
                                            paint_arrowhead(p1, p0, edge.color, window);
                                        }
                                    }
                                });
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    // Layer 2: Clickable route / edge midpoint pills (`This device`, `LAN`, `Tailscale`, `↑↓ Full access`)
                    .children(edge_pills.into_iter().map(
                        |(edge_id, screen_mid, pill_w, label, border_tint, is_sel)| {
                            let c_sel = self.controller.clone();
                            let eid_click = edge_id.clone();
                            div()
                                .id(SharedString::from(format!("topo-edge-pill-{edge_id}")))
                                .absolute()
                                .left(px(screen_mid.x - pill_w * 0.5))
                                .top(px(screen_mid.y - 11.0))
                                .w(px(pill_w))
                                .h(px(22.0))
                                .rounded_full()
                                .border_1()
                                .border_color(if is_sel {
                                    theme.primary
                                } else {
                                    border_tint.opacity(0.6)
                                })
                                .bg(theme.background)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, _, cx| {
                                    let eid = eid_click.clone();
                                    c_sel.update(cx, |ctrl, cx| {
                                        ctrl.selected_edge_id = Some(eid);
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(if is_sel {
                                            theme.primary
                                        } else {
                                            theme.foreground
                                        })
                                        .truncate()
                                        .child(label),
                                )
                        },
                    ))
                    // Layer 3: Interactive spatial node cards positioned at exact projected `(x, y)`
                    .children(node_cards.into_iter().map(|(node, geom, link_count)| {
                        let screen_origin =
                            layout_state.world_to_screen(WorldPoint::new(geom.x, geom.y));
                        let is_selected = selected_node_id.as_ref() == Some(&node.id)
                            && selected_edge_id.is_none();
                        let is_active_env = active_env_id.is_some()
                            && node.environment_id.as_ref() == active_env_id.as_ref();
                        render_spatial_node(
                            &node,
                            screen_origin,
                            geom.width * zoom,
                            geom.height * zoom,
                            geom.is_client_pill,
                            link_count,
                            is_selected,
                            is_active_env,
                            cx,
                        )
                    })),
            )
            .child(
                // Bottom legend + zoom/fit bar matching Travis's T3 Environments Map reference
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .flex_wrap()
                            .child(legend_entry(theme.success, false, "In use", cx))
                            .child(legend_entry(
                                theme.muted_foreground.opacity(0.65),
                                false,
                                "Standby",
                                cx,
                            ))
                            .child(legend_entry(
                                theme.muted_foreground.opacity(0.45),
                                true,
                                "Offline",
                                cx,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("▸ Link"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("↔ Two-way"),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "· {machine_count} {}, {edge_count} {}",
                                    if machine_count == 1 {
                                        "resource"
                                    } else {
                                        "resources"
                                    },
                                    if edge_count == 1 { "link" } else { "links" }
                                ),
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary)
                            .px_1()
                            .child(
                                Button::new("platinum-topo-zoom-out")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Minus))
                                    .accessibility_label("Zoom out map")
                                    .tooltip("Zoom out")
                                    .on_click(move |_, _, cx| {
                                        this_zoom_out.update(cx, |v, cx| v.zoom_step(0.85, cx));
                                    }),
                            )
                            .child(
                                div()
                                    .px_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{zoom_pct}%")),
                            )
                            .child(
                                Button::new("platinum-topo-zoom-in")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Plus))
                                    .accessibility_label("Zoom in map")
                                    .tooltip("Zoom in")
                                    .on_click(move |_, _, cx| {
                                        this_zoom_in.update(cx, |v, cx| v.zoom_step(1.18, cx));
                                    }),
                            )
                            .child(
                                Button::new("platinum-topo-fit")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::FitView))
                                    .accessibility_label("Fit map to view")
                                    .tooltip("Fit to view")
                                    .on_click(move |_, _, cx| {
                                        this_fit_btn.update(cx, |v, cx| v.fit_view(cx));
                                    }),
                            ),
                    ),
            )
    }
}

fn to_win_pt(bounds: Bounds<Pixels>, local: WorldPoint) -> Point<Pixels> {
    point(bounds.origin.x + px(local.x), bounds.origin.y + px(local.y))
}

fn paint_dot_grid(
    bounds: Bounds<Pixels>,
    layout: &platinum_core::topology::TopologyLayoutState,
    dot_color: Hsla,
    window: &mut Window,
) {
    let step = (24.0 * layout.zoom).clamp(12.0, 48.0);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let ox = ((layout.camera_x % step) + step) % step;
    let oy = ((layout.camera_y % step) + step) % step;
    let mut y = oy;
    while y < h {
        let mut x = ox;
        while x < w {
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                        size(px(2.0), px(2.0)),
                    ),
                    dot_color,
                )
                .corner_radii(Corners::all(px(1.0))),
            );
            x += step;
        }
        y += step;
    }
}

fn paint_arrowhead(from: Point<Pixels>, tip: Point<Pixels>, color: Hsla, window: &mut Window) {
    let dx = f32::from(tip.x - from.x);
    let dy = f32::from(tip.y - from.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let arrow_len = 7.5_f32;
    let half_w = 3.8_f32;
    let base_x = f32::from(tip.x) - ux * arrow_len;
    let base_y = f32::from(tip.y) - uy * arrow_len;
    let left = point(px(base_x - uy * half_w), px(base_y + ux * half_w));
    let right = point(px(base_x + uy * half_w), px(base_y - ux * half_w));

    let mut path = PathBuilder::fill();
    path.move_to(tip);
    path.line_to(left);
    path.line_to(right);
    path.close();
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

fn legend_entry(color: Hsla, dashed: bool, label: &str, cx: &App) -> impl IntoElement {
    h_flex()
        .gap_1p5()
        .items_center()
        .child(if dashed {
            div()
                .text_xs()
                .text_color(color)
                .child("---")
                .into_any_element()
        } else {
            div()
                .w(px(14.0))
                .h(px(2.0))
                .rounded_full()
                .bg(color)
                .into_any_element()
        })
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.to_string()),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_spatial_node(
    node: &RuntimeNode,
    screen_origin: WorldPoint,
    width: f32,
    height: f32,
    is_client_pill: bool,
    link_count: usize,
    is_selected: bool,
    is_active_env: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let role_icon = match &node.kind {
        RuntimeNodeKind::PersonalComputer { .. } => AppIcon::Laptop,
        RuntimeNodeKind::AgentEdge { .. } => AppIcon::Server,
        RuntimeNodeKind::FlyMachine { .. } => AppIcon::Cloud,
        RuntimeNodeKind::CloudflareDurableObject { .. } => AppIcon::Database,
        RuntimeNodeKind::SpriteEnvironment { .. } => AppIcon::Box,
        RuntimeNodeKind::Unknown { .. } => AppIcon::Info,
    };

    let status_dot_color = if node.kind.is_degraded() {
        theme.danger
    } else if matches!(
        node.kind,
        RuntimeNodeKind::CloudflareDurableObject {
            activity_state: DurableObjectState::Hibernating,
            ..
        }
    ) {
        theme.muted_foreground
    } else if matches!(node.observation, ObservationState::LiveConnected { .. }) {
        theme.success
    } else if matches!(
        node.observation,
        ObservationState::RecordedObservation { .. }
    ) {
        theme.info
    } else {
        theme.muted_foreground.opacity(0.6)
    };

    let quiet_sub = if is_client_pill {
        None
    } else if link_count > 0 {
        Some(format!(
            "{} · {} {}",
            node.observation.short_label(),
            link_count,
            if link_count == 1 {
                "link out"
            } else {
                "links out"
            }
        ))
    } else {
        Some(format!(
            "{} · {}",
            node.kind.category_label(),
            node.observation.short_label()
        ))
    };

    let border_col = if is_selected {
        theme.primary
    } else if is_active_env {
        theme.success.opacity(0.7)
    } else {
        theme.border
    };

    div()
        .id(SharedString::from(format!(
            "topo-spatial-node-{}",
            node.id.as_str()
        )))
        .absolute()
        .left(px(screen_origin.x))
        .top(px(screen_origin.y))
        .w(px(width.max(108.0)))
        .h(px(height.max(36.0)))
        .px_3()
        .py_2()
        .when(is_client_pill, |d| d.rounded_full())
        .when(!is_client_pill, |d| d.rounded_xl())
        .border_1()
        .border_color(border_col)
        .bg(theme.background)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_grab()
        .child(
            h_flex()
                .min_w_0()
                .flex_1()
                .gap_2()
                .items_center()
                .child(app_icon(role_icon).small())
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(theme.foreground)
                                .truncate()
                                .child(node.label.clone()),
                        )
                        .when_some(quiet_sub, |col, sub| {
                            col.child(
                                h_flex()
                                    .min_w_0()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(px(6.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(status_dot_color),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(sub),
                                    ),
                            )
                        }),
                ),
        )
}
