use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, rems,
};
use platinum_core::topology::{
    DurableObjectState, FlyVmState, ResourceNodeId, RouteVerification, RuntimeNode,
    RuntimeNodeKind, ServiceHealth, TopologyEdge, TopologyEdgeKind, TopologyScope,
};

use crate::controller::{ActiveSurface, DesktopController};

/// First-class **Devices & Runtimes** map and resource inspector.
///
/// Combines T3 Code's stable-environment / multi-route / peer-link topology
/// model with Theorem's `theorem-apps` resource and graph semantics:
/// - Defaults to **Supporting current work** (showing where the active thread
///   runs, its repositories, dependencies, and what survives window close).
/// - Distinguishes Personal Computers, Agent Edge runtimes (`RunsOn`), Fly
///   Machines (VM lifecycle vs service health), Cloudflare Durable Objects
///   (`Hibernating` as normal calm state, app operations only — no SSH), and
///   Sprite sandboxes.
/// - Selecting a node inspects it only; setting a target for new work or
///   switching transport routes are explicit actions that never silently move
///   existing workloads.
pub struct DevicesView {
    controller: Entity<DesktopController>,
    search_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl DevicesView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter devices, VMs, objects…"));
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
            search_input,
            _subscriptions: vec![search_sub, ctrl_sub],
        }
    }
}

impl Render for DevicesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let scope = ctrl.topology_scope;
        let query = ctrl.topology_search.to_lowercase();
        let active_env = ctrl.active_environment.clone();
        let active_thread_title = ctrl.active_thread_record().map(|t| t.title.clone());
        let selected_id = ctrl.selected_resource_id.clone();
        let show_tech = ctrl.topology_show_technical;

        let visible_graph = match scope {
            TopologyScope::SupportingCurrentWork => {
                ctrl.topology.supporting_work(active_env.as_ref())
            }
            TopologyScope::AllResources => ctrl.topology.clone(),
        };

        let filtered_nodes: Vec<RuntimeNode> = visible_graph
            .nodes
            .iter()
            .filter(|n| {
                query.is_empty()
                    || n.label.to_lowercase().contains(&query)
                    || n.subtitle.to_lowercase().contains(&query)
                    || n.kind.category_label().to_lowercase().contains(&query)
            })
            .cloned()
            .collect();

        let visible_edges = visible_graph.edges;
        let selected_node = selected_id
            .as_ref()
            .and_then(|id| ctrl.topology.node(id))
            .or_else(|| filtered_nodes.first())
            .cloned();

        // Partition nodes into readable topological tiers:
        // 1. Personal computers (Your device & paired hosts)
        // 2. Execution runtimes & VMs (Agent Edge, Fly Machines, Sprites)
        // 3. State & application services (Cloudflare Durable Objects)
        let mut device_tier = Vec::new();
        let mut compute_tier = Vec::new();
        let mut state_tier = Vec::new();
        for node in &filtered_nodes {
            match node.kind {
                RuntimeNodeKind::PersonalComputer { .. } => device_tier.push(node.clone()),
                RuntimeNodeKind::CloudflareDurableObject { .. } => state_tier.push(node.clone()),
                _ => compute_tier.push(node.clone()),
            }
        }

        let ctrl_scope_work = self.controller.clone();
        let ctrl_scope_all = self.controller.clone();
        let ctrl_back = self.controller.clone();

        v_flex()
            .id("platinum-devices-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                // Top bar: title, scope toggle, search, back
                h_flex()
                    .px_4()
                    .py_2p5()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2p5()
                            .items_center()
                            .child(Icon::new(IconName::Server).small())
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .child("Devices & Runtimes"),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("platinum-topo-scope-work")
                                            .xsmall()
                                            .label("Supporting current work")
                                            .when(scope == TopologyScope::SupportingCurrentWork, |b| {
                                                b.primary()
                                            })
                                            .when(scope != TopologyScope::SupportingCurrentWork, |b| {
                                                b.outline()
                                            })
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
                                                b.primary()
                                            })
                                            .when(scope != TopologyScope::AllResources, |b| {
                                                b.outline()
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
                            .child(div().w(rems(14.0)).child(Input::new(&self.search_input).small()))
                            .child(
                                Button::new("platinum-devices-back")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::X)
                                    .label("Done")
                                    .on_click(move |_, _, cx| {
                                        ctrl_back.update(cx, |ctrl, cx| {
                                            ctrl.active_surface = if ctrl.active_thread.is_some() {
                                                ActiveSurface::Thread
                                            } else {
                                                ActiveSurface::Home
                                            };
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                // Split workspace: Left graphical map tiers + Right resource inspector
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        v_flex()
                            .id("platinum-devices-map")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_5()
                            .gap_5()
                            .when_some(active_thread_title, |el, title| {
                                el.when(scope == TopologyScope::SupportingCurrentWork, |box_el| {
                                    box_el.child(
                                        h_flex()
                                            .px_3p5()
                                            .py_2p5()
                                            .rounded_lg()
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.secondary)
                                            .justify_between()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                v_flex()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_semibold()
                                                            .child(format!(
                                                                "Supporting thread: {title}"
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child("Selecting a node inspects its routes and state without moving active work."),
                                                    ),
                                            )
                                            .child(
                                                Tag::secondary()
                                                    .xsmall()
                                                    .child(format!(
                                                        "{} resources",
                                                        filtered_nodes.len()
                                                    )),
                                            ),
                                    )
                                })
                            })
                            .when(!device_tier.is_empty(), |el| {
                                el.child(render_tier_section(
                                    "DEVICES & HOSTS",
                                    &device_tier,
                                    selected_node.as_ref().map(|n| &n.id),
                                    &self.controller,
                                    cx,
                                ))
                            })
                            .when(!compute_tier.is_empty(), |el| {
                                el.child(render_tier_section(
                                    "RUNTIMES, MACHINES & SANDBOXES",
                                    &compute_tier,
                                    selected_node.as_ref().map(|n| &n.id),
                                    &self.controller,
                                    cx,
                                ))
                            })
                            .when(!state_tier.is_empty(), |el| {
                                el.child(render_tier_section(
                                    "STATEFUL OBJECTS & SERVICES",
                                    &state_tier,
                                    selected_node.as_ref().map(|n| &n.id),
                                    &self.controller,
                                    cx,
                                ))
                            })
                            .when(!visible_edges.is_empty(), |el| {
                                el.child(render_relationships_section(
                                    &visible_edges,
                                    &ctrl.topology.nodes,
                                    cx,
                                ))
                            }),
                    )
                    .when_some(selected_node, |el, node| {
                        el.child(render_node_inspector(
                            &node,
                            active_env.as_ref(),
                            show_tech,
                            &self.controller,
                            cx,
                        ))
                    }),
            )
    }
}

fn node_icon(kind: &RuntimeNodeKind) -> IconName {
    match kind {
        RuntimeNodeKind::PersonalComputer { .. } => IconName::Laptop,
        RuntimeNodeKind::AgentEdge { .. } => IconName::Cpu,
        RuntimeNodeKind::FlyMachine { .. } => IconName::Server,
        RuntimeNodeKind::CloudflareDurableObject { .. } => IconName::Database,
        RuntimeNodeKind::SpriteEnvironment { .. } => IconName::Box,
    }
}

fn render_tier_section(
    heading: &str,
    nodes: &[RuntimeNode],
    selected_id: Option<&ResourceNodeId>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(theme.muted_foreground)
                .child(heading.to_string()),
        )
        .child(
            h_flex()
                .gap_3()
                .flex_wrap()
                .children(nodes.iter().map(|node| {
                    let is_selected = selected_id == Some(&node.id);
                    let nid = node.id.clone();
                    let ctrl_sel = controller.clone();
                    let status_tag = node_status_pill(node);

                    v_flex()
                        .id(SharedString::from(format!(
                            "topo-node-{}",
                            node.id.as_str()
                        )))
                        .w(rems(18.5))
                        .p_3p5()
                        .gap_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(if is_selected {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .bg(theme.secondary)
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            let target = nid.clone();
                            ctrl_sel.update(cx, |ctrl, cx| ctrl.select_topology_node(target, cx));
                        })
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .gap_1p5()
                                        .items_center()
                                        .child(Icon::new(node_icon(&node.kind)).small())
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_semibold()
                                                .truncate()
                                                .child(node.label.clone()),
                                        ),
                                )
                                .child(status_tag),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(node.subtitle.clone()),
                        )
                        .child(
                            h_flex().justify_between().items_center().gap_2().child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(node.observation.freshness_label()),
                            ),
                        )
                        .when(!node.attached_repos.is_empty(), |card| {
                            card.child(
                                h_flex().gap_1().flex_wrap().children(
                                    node.attached_repos
                                        .iter()
                                        .map(|repo| Tag::secondary().xsmall().child(repo.clone())),
                                ),
                            )
                        })
                })),
        )
}

fn node_status_pill(node: &RuntimeNode) -> Tag {
    match &node.kind {
        RuntimeNodeKind::CloudflareDurableObject { activity_state, .. } => match activity_state {
            DurableObjectState::Awake => Tag::success().outline().xsmall().child("Awake"),
            // Hibernating is a normal calm state — NEVER red "offline"!
            DurableObjectState::Hibernating => Tag::secondary().xsmall().child("Hibernating"),
        },
        RuntimeNodeKind::FlyMachine {
            vm_state,
            service_health,
            ..
        } => match (vm_state, service_health) {
            (FlyVmState::Started, ServiceHealth::Healthy) => {
                Tag::success().outline().xsmall().child("Running")
            }
            (FlyVmState::Started, ServiceHealth::Initializing) => {
                Tag::info().outline().xsmall().child("Initializing")
            }
            (FlyVmState::Started, ServiceHealth::Unavailable) => {
                Tag::warning().outline().xsmall().child("Service down")
            }
            (FlyVmState::Starting, _) => Tag::info().outline().xsmall().child("Starting"),
            (FlyVmState::Stopped, _) => Tag::secondary().xsmall().child("Stopped"),
            (FlyVmState::Suspended, _) => Tag::secondary().xsmall().child("Suspended"),
        },
        _ => {
            if node.observation.short_label() == "Connected" {
                Tag::success().outline().xsmall().child("Connected")
            } else {
                Tag::secondary()
                    .xsmall()
                    .child(node.observation.short_label())
            }
        }
    }
}

fn render_relationships_section(
    edges: &[TopologyEdge],
    all_nodes: &[RuntimeNode],
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let label_for = |id: &ResourceNodeId| -> String {
        all_nodes
            .iter()
            .find(|n| &n.id == id)
            .map(|n| n.label.clone())
            .unwrap_or_else(|| id.as_str().to_string())
    };

    v_flex()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(theme.muted_foreground)
                .child("ROUTES & DEPENDENCIES"),
        )
        .child(
            v_flex()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .children(edges.iter().enumerate().map(|(ix, edge)| {
                    let badge = match &edge.kind {
                        TopologyEdgeKind::ClientRoute { verification, .. } => match verification {
                            RouteVerification::InUse => Tag::success()
                                .outline()
                                .xsmall()
                                .child(edge.kind.short_label()),
                            RouteVerification::RecentlyVerified { .. } => Tag::info()
                                .outline()
                                .xsmall()
                                .child(edge.kind.short_label()),
                            RouteVerification::SavedUnverified => {
                                Tag::secondary().xsmall().child(edge.kind.short_label())
                            }
                            RouteVerification::Refused { .. } => Tag::danger()
                                .outline()
                                .xsmall()
                                .child(edge.kind.short_label()),
                        },
                        TopologyEdgeKind::PeerLink { healthy, .. } => {
                            if *healthy {
                                Tag::info()
                                    .outline()
                                    .xsmall()
                                    .child(edge.kind.short_label())
                            } else {
                                Tag::warning()
                                    .outline()
                                    .xsmall()
                                    .child(edge.kind.short_label())
                            }
                        }
                        TopologyEdgeKind::RunsOn
                        | TopologyEdgeKind::UsesState
                        | TopologyEdgeKind::Requires => {
                            Tag::secondary().xsmall().child(edge.kind.short_label())
                        }
                    };
                    h_flex()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .when(ix > 0, |row| row.border_t_1().border_color(theme.border))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .text_xs()
                                .child(div().font_medium().child(label_for(&edge.from)))
                                .child(div().text_color(theme.muted_foreground).child("→"))
                                .child(div().font_medium().child(label_for(&edge.to))),
                        )
                        .child(badge)
                })),
        )
}

fn render_node_inspector(
    node: &RuntimeNode,
    active_env: Option<&platinum_core::ids::EnvironmentId>,
    show_tech: bool,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let ctrl_tech = controller.clone();
    let ctrl_use = controller.clone();
    let ctrl_fly_start = controller.clone();
    let ctrl_fly_stop = controller.clone();
    let ctrl_do_inspect = controller.clone();
    let node_id_fly_start = node.id.clone();
    let node_id_fly_stop = node.id.clone();
    let node_id_do = node.id.clone();
    let env_for_new = node.environment_id.clone();
    let is_default_target = env_for_new.is_some() && env_for_new.as_ref() == active_env;
    let survives_close = node.kind.continues_after_window_close();

    v_flex()
        .id("platinum-devices-inspector")
        .w(rems(24.0))
        .min_w(rems(20.0))
        .h_full()
        .min_h_0()
        .overflow_y_scroll()
        .p_4()
        .gap_4()
        .border_l_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(Icon::new(node_icon(&node.kind)).small())
                                .child(div().text_sm().font_semibold().child(node.label.clone())),
                        )
                        .child(node_status_pill(node)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} · {}",
                            node.kind.category_label(),
                            node.observation.freshness_label()
                        )),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    if survives_close {
                        "Continues running when this window closes."
                    } else {
                        "Local to this window session."
                    },
                )),
        )
        .when_some(env_for_new, |el, eid| {
            el.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        Button::new("platinum-topo-use-for-new")
                            .w_full()
                            .xsmall()
                            .when(is_default_target, |b| b.secondary())
                            .when(!is_default_target, |b| b.primary())
                            .label(if is_default_target {
                                "Default target for new threads"
                            } else {
                                "Use for new threads"
                            })
                            .on_click(move |_, _, cx| {
                                let target = eid.clone();
                                ctrl_use.update(cx, |ctrl, cx| {
                                    ctrl.select_environment_for_new_work(target, cx);
                                });
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Existing threads stay on their current runtime."),
                    ),
            )
        })
        .child(match &node.kind {
            RuntimeNodeKind::PersonalComputer {
                os,
                local_projects,
                active_sessions,
                capabilities,
                ..
            } => v_flex()
                .gap_2()
                .child(inspector_kv("System", os.clone(), cx))
                .child(inspector_kv(
                    "Active sessions",
                    format!("{active_sessions} terminal"),
                    cx,
                ))
                .when(!local_projects.is_empty(), |col| {
                    col.child(inspector_kv("Projects", local_projects.join(", "), cx))
                })
                .child(inspector_chips("Capabilities", capabilities, cx))
                .into_any_element(),

            RuntimeNodeKind::AgentEdge {
                version,
                advertised_capabilities,
                active_threads,
                ..
            } => v_flex()
                .gap_2()
                .child(inspector_kv("Runtime", version.clone(), cx))
                .child(inspector_kv(
                    "Active threads",
                    if active_threads.is_empty() {
                        "None".to_string()
                    } else {
                        active_threads.join(", ")
                    },
                    cx,
                ))
                .child(inspector_chips("Capabilities", advertised_capabilities, cx))
                .into_any_element(),

            RuntimeNodeKind::FlyMachine {
                app,
                region,
                size_label,
                vm_state,
                service_health,
                ..
            } => v_flex()
                .gap_2()
                .child(inspector_kv("App", app.clone(), cx))
                .child(inspector_kv("Region", region.clone(), cx))
                .child(inspector_kv("Resources", size_label.clone(), cx))
                .child(inspector_kv(
                    "VM lifecycle",
                    vm_state.label().to_string(),
                    cx,
                ))
                .child(inspector_kv(
                    "Theorem service",
                    service_health.label().to_string(),
                    cx,
                ))
                .child(
                    h_flex()
                        .pt_1()
                        .gap_1p5()
                        .child(
                            Button::new("platinum-fly-start")
                                .xsmall()
                                .primary()
                                .label("Start VM")
                                .on_click(move |_, _, cx| {
                                    let nid = node_id_fly_start.clone();
                                    ctrl_fly_start.update(cx, |ctrl, cx| {
                                        ctrl.set_fly_vm_state(&nid, FlyVmState::Started, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("platinum-fly-stop")
                                .xsmall()
                                .outline()
                                .label("Stop VM")
                                .on_click(move |_, _, cx| {
                                    let nid = node_id_fly_stop.clone();
                                    ctrl_fly_stop.update(cx, |ctrl, cx| {
                                        ctrl.set_fly_vm_state(&nid, FlyVmState::Stopped, cx);
                                    });
                                }),
                        ),
                )
                .into_any_element(),

            RuntimeNodeKind::CloudflareDurableObject {
                worker_app,
                namespace,
                object_name,
                activity_state,
                app_operations,
                recorded_activity,
            } => v_flex()
                .gap_2()
                .child(inspector_kv("Worker app", worker_app.clone(), cx))
                .child(inspector_kv("Namespace", namespace.clone(), cx))
                .child(inspector_kv("Object", object_name.clone(), cx))
                .child(inspector_kv(
                    "Lifecycle",
                    activity_state.label().to_string(),
                    cx,
                ))
                .child(inspector_kv(
                    "Recorded activity",
                    recorded_activity.clone(),
                    cx,
                ))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    "Durable Objects wake on demand; hibernating is normal and not polled awake.",
                ))
                .child(h_flex().pt_1().gap_1p5().flex_wrap().children(
                    app_operations.iter().enumerate().map(|(ix, op)| {
                        let c = ctrl_do_inspect.clone();
                        let nid = node_id_do.clone();
                        Button::new(SharedString::from(format!("cf-do-op-{ix}")))
                            .xsmall()
                            .outline()
                            .label(op.clone())
                            .on_click(move |_, _, cx| {
                                let target = nid.clone();
                                c.update(cx, |ctrl, cx| {
                                    ctrl.inspect_durable_object(&target, cx);
                                });
                            })
                    }),
                ))
                .into_any_element(),

            RuntimeNodeKind::SpriteEnvironment {
                image,
                sessions,
                checkpoint_label,
                ..
            } => v_flex()
                .gap_2()
                .child(inspector_kv("Image", image.clone(), cx))
                .child(inspector_kv("Sessions", format!("{sessions}"), cx))
                .when_some(checkpoint_label.as_ref(), |col, cp| {
                    col.child(inspector_kv("Checkpoint", cp.clone(), cx))
                })
                .into_any_element(),
        })
        .when(!node.routes.is_empty(), |el| {
            let nid_route = node.id.clone();
            el.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("CONNECTION ROUTES"),
                    )
                    .children(node.routes.iter().map(|route| {
                        let is_in_use = matches!(route.verification, RouteVerification::InUse);
                        let c_sw = controller.clone();
                        let nid = nid_route.clone();
                        let rid = route.route_id.clone();
                        h_flex()
                            .px_2p5()
                            .py_2()
                            .rounded_md()
                            .border_1()
                            .border_color(if is_in_use {
                                theme.primary
                            } else {
                                theme.border
                            })
                            .bg(theme.background)
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                v_flex()
                                    .min_w_0()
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
                                        "topo-route-{}",
                                        route.route_id
                                    )))
                                    .xsmall()
                                    .outline()
                                    .label("Use")
                                    .on_click(
                                        move |_, _, cx| {
                                            let (n, r) = (nid.clone(), rid.clone());
                                            c_sw.update(cx, |ctrl, cx| {
                                                ctrl.switch_node_route(&n, &r, cx);
                                            });
                                        },
                                    ),
                                )
                            })
                    })),
            )
        })
        .when(!node.technical_details.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_1p5()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("platinum-topo-tech-toggle")
                            .ghost()
                            .xsmall()
                            .icon(if show_tech {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label("Technical details")
                            .on_click(move |_, _, cx| {
                                ctrl_tech.update(cx, |ctrl, cx| {
                                    ctrl.topology_show_technical = !ctrl.topology_show_technical;
                                    cx.notify();
                                });
                            }),
                    )
                    .when(show_tech, |col| {
                        col.children(
                            node.technical_details
                                .iter()
                                .map(|(k, v)| inspector_kv(k, v.clone(), cx)),
                        )
                    }),
            )
        })
}

fn inspector_kv(key: &str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_0p5()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(key.to_string()),
        )
        .child(div().text_xs().font_medium().child(value))
}

fn inspector_chips(label: &str, items: &[String], cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label.to_string()),
        )
        .child(
            h_flex().gap_1().flex_wrap().children(
                items
                    .iter()
                    .map(|i| Tag::secondary().xsmall().child(i.clone())),
            ),
        )
}
