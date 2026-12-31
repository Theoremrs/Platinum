use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px, rems,
};
use platinum_core::ids::EnvironmentId;
use platinum_core::topology::{
    DurableObjectState, FlyVmState, ResourceNodeId, ResourceOperationState, RouteVerification,
    RuntimeNode, RuntimeNodeKind, ServiceHealth, TopologyEdge, TopologyEdgeKind, TopologyScope,
    TopologyViewMode,
};

use crate::controller::DesktopController;
use crate::counted;
use crate::icons::{AppIcon, app_icon_name};
use crate::local_node::NodeState;
use crate::memory_controller::{Confirmation, MemoryAction};
use crate::memory_view::memory_notices;
use crate::topology_canvas::TopologyCanvasView;

/// First-class **Devices & Runtimes** interactive spatial map, accessible list view,
/// and resource/edge inspector (`P3-02`, `P3-03`, `P3-AT-03`..`AT-06`).
pub struct DevicesView {
    controller: Entity<DesktopController>,
    canvas_view: Entity<TopologyCanvasView>,
    search_input: Entity<InputState>,
    add_env_open: bool,
    add_env_label_input: Entity<InputState>,
    add_env_url_input: Entity<InputState>,
    add_env_token_input: Entity<InputState>,
    add_env_error: Option<String>,
    source_origin_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl DevicesView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let canvas_view = cx.new(|cx| TopologyCanvasView::new(controller.clone(), window, cx));
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find a machine or resource…"));
        let add_env_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. Studio Mac mini)"));
        let add_env_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mac-mini.tailnet.ts.net"));
        let add_env_token_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Bearer token (optional)"));

        let source_origin_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Browser site origin (https://…)"));
        let ctrl_search = controller.clone();
        let search_sub = cx.subscribe(&search_input, move |_, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let q = state.read(cx).value().to_string();
                ctrl_search.update(cx, |ctrl, cx| {
                    ctrl.topology_search = q;
                    cx.notify();
                });
            }
        });
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());

        Self {
            controller,
            canvas_view,
            search_input,
            add_env_open: false,
            add_env_label_input,
            add_env_url_input,
            add_env_token_input,
            add_env_error: None,
            source_origin_input,
            _subscriptions: vec![search_sub, ctrl_sub],
        }
    }

    pub fn canvas_view(&self) -> Entity<TopologyCanvasView> {
        self.canvas_view.clone()
    }
}

impl Render for DevicesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let scope = ctrl.topology_scope;
        let view_mode = ctrl.topology_layout.state().view_mode;
        let active_env = ctrl.active_environment.clone();
        let selected_id = ctrl.selected_resource_id.clone();
        let selected_edge_id = ctrl.selected_edge_id.clone();
        let show_tech = ctrl.topology_show_technical;
        let visible_graph = ctrl.visible_topology_graph();
        let filtered_nodes = visible_graph.nodes;
        let visible_edges = visible_graph.edges;

        let selected_edge = selected_edge_id
            .as_ref()
            .and_then(|eid| visible_edges.iter().find(|e| &e.id == eid))
            .cloned();
        let selected_node = selected_id
            .as_ref()
            .and_then(|id| ctrl.topology.node(id))
            .or_else(|| filtered_nodes.first())
            .cloned();

        let ctrl_map_mode = self.controller.clone();
        let ctrl_list_mode = self.controller.clone();
        let ctrl_scope_work = self.controller.clone();
        let ctrl_scope_all = self.controller.clone();
        let this_add_toggle = cx.entity();
        let this_add_submit = cx.entity();
        let ctrl_add_connect = self.controller.clone();
        let ctrl_add_oauth = self.controller.clone();
        let label_in = self.add_env_label_input.clone();
        let url_in = self.add_env_url_input.clone();
        let tok_in = self.add_env_token_input.clone();
        let url_in_oauth = self.add_env_url_input.clone();
        let label_in_oauth = self.add_env_label_input.clone();
        let add_open = self.add_env_open;
        let add_error = self.add_env_error.clone();
        let connecting_count = ctrl.connecting_environments.len();

        v_flex()
            .id("platinum-devices-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                // Compact contextual toolbar: Map/List toggle, Scope filter, Search, + Add environment
                // (Top page title "Devices & Runtimes" already lives once in TitleBar!)
                h_flex()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                // Segmented Map | List toggle over the same projection (`P3-02 #4`)
                                h_flex()
                                    .p_0p5()
                                    .gap_0p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.secondary)
                                    .child(
                                        Button::new("platinum-topo-mode-map")
                                            .xsmall()
                                            .icon(app_icon_name(AppIcon::MapView))
                                            .label("Map")
                                            .when(view_mode == TopologyViewMode::Map, |b| {
                                                b.primary()
                                            })
                                            .when(view_mode != TopologyViewMode::Map, |b| b.ghost())
                                            .on_click(move |_, _, cx| {
                                                ctrl_map_mode.update(cx, |ctrl, cx| {
                                                    ctrl.set_topology_view_mode(
                                                        TopologyViewMode::Map,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("platinum-topo-mode-list")
                                            .xsmall()
                                            .icon(app_icon_name(AppIcon::ListView))
                                            .label("List")
                                            .when(view_mode == TopologyViewMode::List, |b| {
                                                b.primary()
                                            })
                                            .when(view_mode != TopologyViewMode::List, |b| {
                                                b.ghost()
                                            })
                                            .on_click(move |_, _, cx| {
                                                ctrl_list_mode.update(cx, |ctrl, cx| {
                                                    ctrl.set_topology_view_mode(
                                                        TopologyViewMode::List,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("platinum-topo-scope-work")
                                            .xsmall()
                                            .label("Supporting current work")
                                            .when(
                                                scope == TopologyScope::SupportingCurrentWork,
                                                |b| b.secondary(),
                                            )
                                            .when(
                                                scope != TopologyScope::SupportingCurrentWork,
                                                |b| b.ghost(),
                                            )
                                            .on_click(move |_, _, cx| {
                                                ctrl_scope_work.update(cx, |ctrl, cx| {
                                                    ctrl.set_topology_scope(
                                                        TopologyScope::SupportingCurrentWork,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("platinum-topo-scope-all")
                                            .xsmall()
                                            .label("All resources")
                                            .when(scope == TopologyScope::AllResources, |b| {
                                                b.secondary()
                                            })
                                            .when(scope != TopologyScope::AllResources, |b| {
                                                b.ghost()
                                            })
                                            .on_click(move |_, _, cx| {
                                                ctrl_scope_all.update(cx, |ctrl, cx| {
                                                    ctrl.set_topology_scope(
                                                        TopologyScope::AllResources,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .when(connecting_count > 0, |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Connecting ({connecting_count})…")),
                                )
                            })
                            .child(
                                div()
                                    .w(rems(13.5))
                                    .child(Input::new(&self.search_input).small()),
                            )
                            .child(
                                Button::new("platinum-topo-add-env")
                                    .xsmall()
                                    .when(add_open, |b| b.secondary())
                                    .when(!add_open, |b| b.outline())
                                    .icon(app_icon_name(AppIcon::Plus))
                                    .label("Add environment")
                                    .on_click(move |_, _, cx| {
                                        this_add_toggle.update(cx, |v, cx| {
                                            v.add_env_open = !v.add_env_open;
                                            v.add_env_error = None;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            .children(render_this_computer(
                &self.controller,
                &self.source_origin_input,
                cx,
            ))
            .when(add_open, |el| {
                el.child(
                    v_flex()
                        .px_4()
                        .py_3()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .w(rems(12.0))
                                        .child(Input::new(&self.add_env_label_input).small()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(rems(14.0))
                                        .child(Input::new(&self.add_env_url_input).small()),
                                )
                                .child(
                                    div()
                                        .w(rems(12.0))
                                        .child(Input::new(&self.add_env_token_input).small()),
                                )
                                .child(
                                    Button::new("platinum-topo-add-connect")
                                        .primary()
                                        .xsmall()
                                        .label("Connect")
                                        .on_click(move |_, _, cx| {
                                            let label =
                                                label_in.read(cx).value().trim().to_string();
                                            let url = url_in.read(cx).value().trim().to_string();
                                            let tok = tok_in.read(cx).value().trim().to_string();
                                            if url.is_empty() {
                                                this_add_submit.update(cx, |v, cx| {
                                                    v.add_env_error = Some(
                                                        "Enter a Theorem environment URL.".into(),
                                                    );
                                                    cx.notify();
                                                });
                                                return;
                                            }
                                            let env_label =
                                                if label.is_empty() { url.clone() } else { label };
                                            let env_id = EnvironmentId::new(format!(
                                                "env-{}",
                                                env_label
                                                    .to_ascii_lowercase()
                                                    .chars()
                                                    .map(|c| if c.is_ascii_alphanumeric() {
                                                        c
                                                    } else {
                                                        '-'
                                                    })
                                                    .collect::<String>()
                                            ));
                                            ctrl_add_connect.update(cx, |ctrl, cx| {
                                                ctrl.connect_environment_async(
                                                    env_id,
                                                    env_label,
                                                    url,
                                                    (!tok.is_empty()).then_some(tok),
                                                    false,
                                                    cx,
                                                );
                                            });
                                            this_add_submit.update(cx, |v, cx| {
                                                v.add_env_open = false;
                                                v.add_env_error = None;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("platinum-topo-add-device-auth")
                                        .outline()
                                        .xsmall()
                                        .label("Sign in (Device Flow)")
                                        .on_click(move |_, _, cx| {
                                            let url =
                                                url_in_oauth.read(cx).value().trim().to_string();
                                            let label =
                                                label_in_oauth.read(cx).value().trim().to_string();
                                            if !url.is_empty() {
                                                let env_label = if label.is_empty() {
                                                    "Remote Theorem".to_string()
                                                } else {
                                                    label
                                                };
                                                let env_id = EnvironmentId::new(format!(
                                                    "remote-{}",
                                                    std::time::SystemTime::now()
                                                        .duration_since(std::time::UNIX_EPOCH)
                                                        .map_or(0, |d| d.as_millis())
                                                ));
                                                ctrl_add_oauth.update(cx, |ctrl, cx| {
                                                    ctrl.start_device_auth_flow(
                                                        env_id, env_label, url, cx,
                                                    );
                                                });
                                            }
                                        }),
                                ),
                        )
                        .when_some(add_error, |box_el, err| {
                            box_el.child(Alert::error("platinum-topo-add-err", err))
                        }),
                )
            })
            .child(
                // Split workspace: Left spatial Map canvas (or accessible List) + Right Node/Edge Inspector
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .p_3()
                            .child(match view_mode {
                                TopologyViewMode::Map => {
                                    self.canvas_view.clone().into_any_element()
                                }
                                TopologyViewMode::List => render_accessible_list(
                                    &filtered_nodes,
                                    &visible_edges,
                                    selected_id.as_ref(),
                                    selected_edge_id.as_deref(),
                                    active_env.as_ref(),
                                    &self.controller,
                                    cx,
                                )
                                .into_any_element(),
                            }),
                    )
                    .child(render_inspector(
                        selected_edge.as_ref(),
                        selected_node.as_ref(),
                        &ctrl.topology,
                        active_env.as_ref(),
                        show_tech,
                        &self.controller,
                        cx,
                    )),
            )
    }
}

fn render_accessible_list(
    nodes: &[RuntimeNode],
    edges: &[TopologyEdge],
    selected_node_id: Option<&ResourceNodeId>,
    selected_edge_id: Option<&str>,
    active_env: Option<&EnvironmentId>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let d = controller.read(cx).appearance.resolved_density();
    v_flex()
        .id("platinum-devices-list")
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .gap(px(d.control_gap_px))
        .child(
            div()
                .pb_1()
                .text_xs()
                .font_semibold()
                .text_color(theme.muted_foreground)
                .child(format!("RESOURCES ({})", nodes.len())),
        )
        .children(nodes.iter().map(|node| {
            let is_sel = selected_node_id == Some(&node.id) && selected_edge_id.is_none();
            let is_active = active_env.is_some() && node.environment_id.as_ref() == active_env;
            let nid = node.id.clone();
            let c = controller.clone();
            h_flex()
                .id(SharedString::from(format!(
                    "topo-list-node-{}",
                    node.id.as_str()
                )))
                .w_full()
                .min_h(px(d.row_height_px))
                .px(px(d.row_inset_x_px))
                .py(px(d.row_inset_y_px))
                .rounded(px(d.radius_sm_px))
                .border_b_1()
                .border_color(theme.border)
                .when(is_sel, |row| row.bg(theme.list_active))
                .hover(|s| s.bg(theme.list_hover))
                .justify_between()
                .items_center()
                .gap_2()
                .on_click(move |_, _, cx| {
                    let id = nid.clone();
                    c.update(cx, |ctrl, cx| ctrl.select_topology_node(id, cx));
                })
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .gap_0p5()
                        .child(div().text_xs().font_semibold().child(node.label.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "{} · {}",
                                    node.kind.category_label(),
                                    node.observation.short_label()
                                )),
                        ),
                )
                .when(is_active, |row| {
                    row.child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.primary)
                            .child("Default target"),
                    )
                })
        }))
        .when(!edges.is_empty(), |el| {
            el.child(
                div()
                    .pt(px(d.section_gap_px * 0.6))
                    .pb_1()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(format!("ROUTES & LINKS ({})", edges.len())),
            )
            .children(edges.iter().map(|edge| {
                let is_sel = selected_edge_id == Some(edge.id.as_str());
                let eid = edge.id.clone();
                let c = controller.clone();
                let from_label = nodes
                    .iter()
                    .find(|n| n.id == edge.from)
                    .map(|n| n.label.clone())
                    .unwrap_or_else(|| edge.from.as_str().to_string());
                let to_label = nodes
                    .iter()
                    .find(|n| n.id == edge.to)
                    .map(|n| n.label.clone())
                    .unwrap_or_else(|| edge.to.as_str().to_string());
                h_flex()
                    .id(SharedString::from(format!("topo-list-edge-{}", edge.id)))
                    .w_full()
                    .min_h(px(d.row_height_px))
                    .px(px(d.row_inset_x_px))
                    .py(px(d.row_inset_y_px))
                    .rounded(px(d.radius_sm_px))
                    .border_b_1()
                    .border_color(theme.border)
                    .when(is_sel, |row| row.bg(theme.list_active))
                    .hover(|s| s.bg(theme.list_hover))
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_click(move |_, _, cx| {
                        let id = eid.clone();
                        c.update(cx, |ctrl, cx| ctrl.select_topology_edge(Some(id), cx));
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .child(format!("{from_label} → {to_label}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(edge.kind.short_label()),
                    )
            }))
        })
}

#[allow(clippy::too_many_arguments)]
fn render_inspector(
    selected_edge: Option<&TopologyEdge>,
    selected_node: Option<&RuntimeNode>,
    graph: &platinum_core::topology::TopologyGraph,
    active_env: Option<&EnvironmentId>,
    show_tech: bool,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

    if let Some(edge) = selected_edge {
        let from_label = graph
            .node(&edge.from)
            .map(|n| n.label.clone())
            .unwrap_or_else(|| edge.from.as_str().to_string());
        let to_label = graph
            .node(&edge.to)
            .map(|n| n.label.clone())
            .unwrap_or_else(|| edge.to.as_str().to_string());
        let ctrl_clear = controller.clone();
        let ctrl_switch = controller.clone();
        let to_id = edge.to.clone();
        let route_action = match &edge.kind {
            TopologyEdgeKind::ClientRoute {
                route_id,
                verification,
                ..
            } if !matches!(verification, RouteVerification::InUse) => Some(route_id.clone()),
            _ => None,
        };
        let route_endpoint = match &edge.kind {
            TopologyEdgeKind::ClientRoute { route_id, .. } => graph
                .node(&edge.to)
                .and_then(|n| n.routes.iter().find(|r| &r.route_id == route_id))
                .map(|r| r.endpoint.clone()),
            _ => None,
        };

        return v_flex()
            .id("platinum-devices-inspector")
            .w(rems(22.0))
            .min_w(rems(18.0))
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .p_4()
            .gap_3p5()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_sm().font_semibold().child("Connection"))
                    .child(
                        Button::new("platinum-topo-edge-clear")
                            .xsmall()
                            .ghost()
                            .icon(app_icon_name(AppIcon::Close))
                            .accessibility_label("Close connection inspector")
                            .on_click(move |_, _, cx| {
                                ctrl_clear.update(cx, |ctrl, cx| {
                                    ctrl.select_topology_edge(None, cx);
                                });
                            }),
                    ),
            )
            .child(
                v_flex()
                    .p_3()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .child(format!("{from_label} → {to_label}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(edge.kind.short_label()),
                    )
                    .when_some(route_endpoint, |col, ep| {
                        col.child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(ep),
                        )
                    }),
            )
            .when_some(route_action, |col, rid| {
                col.child(
                    Button::new("platinum-topo-edge-use-route")
                        .primary()
                        .xsmall()
                        .label("Switch to this route")
                        .on_click(move |_, _, cx| {
                            ctrl_switch.update(cx, |ctrl, cx| {
                                ctrl.switch_node_route(&to_id, &rid, cx);
                            });
                        }),
                )
            })
            .into_any_element();
    }

    let Some(node) = selected_node else {
        return v_flex()
            .id("platinum-devices-inspector")
            .w(rems(22.0))
            .min_w(rems(18.0))
            .border_l_1()
            .border_color(theme.border)
            .p_4()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Select a node or connection on the map."),
            )
            .into_any_element();
    };

    let is_active_target = active_env.is_some() && node.environment_id.as_ref() == active_env;
    let node_id = node.id.clone();
    let ctrl_tech = controller.clone();

    v_flex()
        .id("platinum-devices-inspector")
        .w(rems(22.0))
        .min_w(rems(18.0))
        .h_full()
        .min_h_0()
        .overflow_y_scroll()
        .border_l_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .p_4()
        .gap_3p5()
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(div().text_sm().font_semibold().child(node.label.clone()))
                        .child(Tag::secondary().xsmall().child(node.kind.category_label())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(node.observation.freshness_label()),
                ),
        )
        .child(
            div()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if node.kind.continues_after_window_close() {
                    "Work here continues if this window closes."
                } else {
                    "Local to this desktop window."
                }),
        )
        .when_some(node.environment_id.clone(), |el, eid| {
            let c_use = controller.clone();
            el.child(if is_active_target {
                Tag::info()
                    .outline()
                    .xsmall()
                    .child("Selected target for new threads")
                    .into_any_element()
            } else {
                Button::new("platinum-topo-use-for-new")
                    .primary()
                    .xsmall()
                    .label("Use for new threads")
                    .on_click(move |_, _, cx| {
                        let env = eid.clone();
                        c_use.update(cx, |ctrl, cx| {
                            ctrl.select_environment_for_new_work(env, cx);
                        });
                    })
                    .into_any_element()
            })
        })
        .child(render_kind_section(node, &node_id, controller, cx))
        .when(!node.routes.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("ROUTES"),
                    )
                    .children(node.routes.iter().map(|route| {
                        let c_route = controller.clone();
                        let nid = node_id.clone();
                        let rid = route.route_id.clone();
                        let is_in_use = matches!(route.verification, RouteVerification::InUse);
                        h_flex()
                            .px_2p5()
                            .py_1p5()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .child(div().text_xs().font_medium().child(route.label.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(route.verification.label()),
                                    ),
                            )
                            .when(!is_in_use, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "route-use-{}",
                                        route.route_id
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .label("Use")
                                    .on_click(
                                        move |_, _, cx| {
                                            c_route.update(cx, |ctrl, cx| {
                                                ctrl.switch_node_route(&nid, &rid, cx);
                                            });
                                        },
                                    ),
                                )
                            })
                    })),
            )
        })
        .when(!node.attached_repos.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("ATTACHED REPOSITORIES"),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .children(node.attached_repos.iter().map(|repo| {
                                Tag::secondary()
                                    .xsmall()
                                    .child(SharedString::from(repo.clone()))
                            })),
                    ),
            )
        })
        .when(!node.technical_details.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        Button::new("platinum-topo-toggle-tech")
                            .ghost()
                            .xsmall()
                            .icon(app_icon_name(if show_tech {
                                AppIcon::ChevronDown
                            } else {
                                AppIcon::ChevronRight
                            }))
                            .label("Technical details")
                            .on_click(move |_, _, cx| {
                                ctrl_tech.update(cx, |ctrl, cx| {
                                    ctrl.topology_show_technical = !ctrl.topology_show_technical;
                                    cx.notify();
                                });
                            }),
                    )
                    .when(show_tech, |col| {
                        col.child(
                            v_flex()
                                .p_2p5()
                                .gap_1()
                                .rounded_md()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border)
                                .children(node.technical_details.iter().map(|(k, v)| {
                                    h_flex()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(k.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(theme.mono_font_family.clone())
                                                .child(v.clone()),
                                        )
                                })),
                        )
                    }),
            )
        })
        .into_any_element()
}

fn render_kind_section(
    node: &RuntimeNode,
    node_id: &ResourceNodeId,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    match &node.kind {
        RuntimeNodeKind::PersonalComputer {
            os,
            active_sessions,
            capabilities,
            ..
        } => v_flex()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{os} · {}",
                        counted(*active_sessions, "active session")
                    )),
            )
            .child(
                h_flex().gap_1().flex_wrap().children(
                    capabilities
                        .iter()
                        .map(|c| Tag::secondary().xsmall().child(c.clone())),
                ),
            )
            .into_any_element(),
        RuntimeNodeKind::AgentEdge {
            version,
            advertised_capabilities,
            active_threads,
            ..
        } => v_flex()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Agent Edge {version} · {}",
                        counted(active_threads.len(), "thread")
                    )),
            )
            .child(
                h_flex().gap_1().flex_wrap().children(
                    advertised_capabilities
                        .iter()
                        .map(|c| Tag::secondary().xsmall().child(c.clone())),
                ),
            )
            .into_any_element(),
        RuntimeNodeKind::FlyMachine {
            app,
            region,
            size_label,
            vm_state,
            service_health,
            ..
        } => {
            let c_start = controller.clone();
            let c_stop = controller.clone();
            let id_start = node_id.clone();
            let id_stop = node_id.clone();
            let adapter_configured = controller.read(cx).cloud_adapter.is_configured();
            let op_state = node.operation_state.clone();
            let desired = node.desired_state_label.clone();
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{app} · {region} · {size_label}")),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .flex_wrap()
                        .child(Tag::secondary().xsmall().child(vm_state.label()))
                        .child(
                            if *service_health == ServiceHealth::Healthy {
                                Tag::success().outline()
                            } else {
                                Tag::warning().outline()
                            }
                            .xsmall()
                            .child(service_health.label()),
                        )
                        .when_some(desired, |row, d| {
                            row.child(
                                Tag::info()
                                    .outline()
                                    .xsmall()
                                    .child(format!("Desired: {d}")),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("platinum-fly-start")
                                .outline()
                                .xsmall()
                                .label("Start VM")
                                .on_click(move |_, _, cx| {
                                    let nid = id_start.clone();
                                    c_start.update(cx, |ctrl, cx| {
                                        ctrl.set_fly_vm_state(&nid, FlyVmState::Started, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("platinum-fly-stop")
                                .ghost()
                                .xsmall()
                                .label("Stop VM")
                                .on_click(move |_, _, cx| {
                                    let nid = id_stop.clone();
                                    c_stop.update(cx, |ctrl, cx| {
                                        ctrl.set_fly_vm_state(&nid, FlyVmState::Stopped, cx);
                                    });
                                }),
                        ),
                )
                .when(
                    !adapter_configured && matches!(op_state, ResourceOperationState::Idle),
                    |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Control unavailable: no Fly adapter configured."),
                        )
                    },
                )
                .when_some(render_operation_status(&op_state, cx), |col, el| {
                    col.child(el)
                })
                .into_any_element()
        }
        RuntimeNodeKind::CloudflareDurableObject {
            worker_app,
            namespace,
            object_name,
            activity_state,
            app_operations,
            recorded_activity,
        } => {
            let c_op = controller.clone();
            let id_op = node_id.clone();
            let adapter_configured = controller.read(cx).cloud_adapter.is_configured();
            let op_state = node.operation_state.clone();
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{worker_app} / {namespace} / {object_name}")),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            if *activity_state == DurableObjectState::Awake {
                                Tag::success().outline()
                            } else {
                                Tag::secondary()
                            }
                            .xsmall()
                            .child(activity_state.label()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(recorded_activity.clone()),
                        ),
                )
                .child(h_flex().gap_1p5().flex_wrap().children(
                    app_operations.iter().enumerate().map(|(ix, op)| {
                        let c = c_op.clone();
                        let nid = id_op.clone();
                        Button::new(SharedString::from(format!("cf-do-op-{ix}")))
                            .outline()
                            .xsmall()
                            .label(op.clone())
                            .on_click(move |_, _, cx| {
                                c.update(cx, |ctrl, cx| ctrl.inspect_durable_object(&nid, cx));
                            })
                    }),
                ))
                .when(
                    !adapter_configured && matches!(op_state, ResourceOperationState::Idle),
                    |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Inspection unavailable: no Cloudflare adapter configured."),
                        )
                    },
                )
                .when_some(render_operation_status(&op_state, cx), |col, el| {
                    col.child(el)
                })
                .into_any_element()
        }
        RuntimeNodeKind::SpriteEnvironment {
            image,
            sessions,
            checkpoint_label,
            ..
        } => v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{image} · {}", counted(*sessions, "session"))),
            )
            .when_some(checkpoint_label.clone(), |col, cp| {
                col.child(Tag::secondary().xsmall().child(format!("Checkpoint: {cp}")))
            })
            .into_any_element(),
        RuntimeNodeKind::Unknown {
            kind_name,
            raw_metadata,
        } => v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .child(format!("Unrecognized resource kind: {kind_name}")),
            )
            .children(raw_metadata.iter().map(|(k, v)| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{k}: {v}"))
            }))
            .into_any_element(),
    }
}

fn render_operation_status(
    state: &ResourceOperationState,
    cx: &App,
) -> Option<gpui_kit::AnyElement> {
    let theme = cx.theme();
    match state {
        ResourceOperationState::Idle => None,
        ResourceOperationState::Requested {
            operation,
            desired_label,
        } => Some(
            div()
                .text_xs()
                .text_color(theme.primary)
                .child(format!("{operation} requested (desired: {desired_label})…"))
                .into_any_element(),
        ),
        ResourceOperationState::Unavailable { operation, reason } => Some(
            div()
                .text_xs()
                .text_color(theme.warning)
                .child(format!("{operation} unavailable: {reason}"))
                .into_any_element(),
        ),
        ResourceOperationState::Failed { operation, error } => Some(
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(format!("{operation} failed: {error}"))
                .into_any_element(),
        ),
    }
}

/// This computer's node: its real state, what waits while it is stopped, and the
/// controls for the job that runs it.
fn render_this_computer(
    controller: &Entity<DesktopController>,
    source_origin_input: &Entity<InputState>,
    cx: &App,
) -> Option<AnyElement> {
    let ctrl = controller.read(cx);
    let node = ctrl.memory.node.as_ref()?;
    let theme = cx.theme();
    let sources = &ctrl.memory.sources;
    let last_sync = sources
        .all_sources()
        .filter_map(|source| source.last_success_at.as_deref())
        .max()
        .map_or("never".to_string(), |at| at.chars().take(10).collect());
    let kept_current = sources
        .all_sources()
        .filter(|source| source.keep_up_to_date)
        .count();
    let state = match node.state {
        NodeState::Running => "Running",
        NodeState::Stopped => "Stopped",
        NodeState::Unreachable => "Cannot be reached",
    };
    let button =
        |id: &'static str, label: &'static str| Button::new(id).xsmall().outline().label(label);
    let stop = controller.clone();
    let start = controller.clone();
    let check = controller.clone();
    Some(
        v_flex()
            .id("platinum-devices-this-computer")
            .test_support()
            .px_4()
            .py_2()
            .gap_1p5()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .child(format!("Theorem on this Mac · {state}")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Last source sync: {last_sync}")),
            )
            .when(node.state != NodeState::Running, |el| {
                el.child(div().text_xs().child(format!(
                    "Waiting until it runs again: {} kept up to date. \
                     Nothing is sent anywhere else in the meantime.",
                    counted(kept_current, "source")
                )))
            })
            .when(node.job.is_none(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Platinum can't find the job that runs this node, so it can't stop or start it here."),
                )
            })
            .children(memory_notices(controller, cx))
            .when(node.state == NodeState::Running, |panel| {
                panel.children(source_pairing_controls(controller, source_origin_input, cx))
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(node.job.is_some() && node.state == NodeState::Running, |row| {
                        row.child(button("platinum-node-stop", "Stop…").on_click(
                            move |_, _, cx| {
                                stop.update(cx, |ctrl, cx| {
                                    ctrl.ask_memory(
                                        Confirmation {
                                            about: None,
                                            title: "Stop this computer's node?".into(),
                                            detail: "Imports and syncing wait until you start it. Other apps on this computer that use it lose it too.".into(),
                                            choices: vec![("Stop".into(), MemoryAction::StopNode)],
                                        },
                                        cx,
                                    );
                                });
                            },
                        ))
                    })
                    .when(node.job.is_some() && node.state != NodeState::Running, |row| {
                        row.child(button("platinum-node-start", "Start").on_click(
                            move |_, _, cx| {
                                start.update(cx, |ctrl, cx| {
                                    ctrl.run_memory(MemoryAction::StartNode, cx);
                                });
                            },
                        ))
                    })
                    .child(button("platinum-node-check", "Check again").on_click(
                        move |_, _, cx| {
                            check.update(cx, |ctrl, cx| {
                                ctrl.run_memory(MemoryAction::CheckNode, cx);
                            });
                        },
                    )),
            )
            .into_any_element(),
    )
}

fn source_pairing_controls(
    controller: &Entity<DesktopController>,
    origin_input: &Entity<InputState>,
    cx: &App,
) -> Option<impl IntoElement> {
    let ctrl = controller.read(cx);
    let target = ctrl.source_pairing_target()?;
    let list_action = MemoryAction::ListSourcePairings {
        target: target.clone(),
    };
    let busy = ctrl.memory.is_busy(&list_action);
    let pending_code = ctrl
        .pending_source_pairing_code()
        .map(|(address, id)| (address.to_owned(), id));
    let create = controller.clone();
    let create_target = target.clone();
    let copy = controller.clone();
    let copy_target = target.clone();
    let list = controller.clone();
    let input = origin_input.clone();

    Some(
        v_flex()
            .gap_1p5()
            .child(div().text_xs().child(
                "Pair browser Sources. The site you enter can preview, sync and manage local Sources, including removal.",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(origin_input).xsmall())
                    .child(
                        Button::new("platinum-source-pair-code")
                            .xsmall()
                            .outline()
                            .disabled(busy)
                            .label("Create Sources code")
                            .on_click(move |_, _, cx| {
                                let origin = input.read(cx).value().trim().to_string();
                                create.update(cx, |ctrl, cx| {
                                    ctrl.run_memory(
                                        MemoryAction::IssueSourcePairing {
                                            target: create_target.clone(),
                                            origin,
                                        },
                                        cx,
                                    );
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-source-pair-list")
                            .xsmall()
                            .outline()
                            .disabled(busy)
                            .label("Check paired browsers")
                            .on_click(move |_, _, cx| {
                                list.update(cx, |ctrl, cx| {
                                    ctrl.run_memory(list_action.clone(), cx);
                                });
                            }),
                    ),
            )
            .when_some(pending_code, |panel, (address, id)| {
                panel.child(
                    h_flex()
                        .gap_2()
                        .child(div().text_xs().child(address))
                        .child(
                            Button::new("platinum-source-pair-copy")
                                .xsmall()
                                .outline()
                                .label("Copy single-use code")
                                .on_click(move |_, _, cx| {
                                    let code = copy.update(cx, |ctrl, cx| {
                                        ctrl.take_source_pairing_code(&copy_target, id, cx)
                                    });
                                    if let Some(code) = code {
                                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(code));
                                    }
                                }),
                        ),
                )
            })
            .children(ctrl.source_pairings().iter().cloned().map(|pairing| {
                let controller = controller.clone();
                let id = SharedString::from(format!("platinum-source-pair-revoke-{}", pairing.id));
                let action = MemoryAction::RevokeSourcePairing {
                    target: target.clone(),
                    id: pairing.id,
                };
                h_flex().gap_2().child(div().text_xs().child(pairing.origin)).child(
                    Button::new(id)
                        .xsmall()
                        .outline()
                        .disabled(busy)
                        .label("Disconnect")
                        .on_click(move |_, _, cx| {
                            controller.update(cx, |ctrl, cx| ctrl.run_memory(action.clone(), cx));
                        }),
                )
            })),
    )
}
