use std::collections::BTreeMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _,
};
use platinum_core::stream::{RunPhase, ThreadRecord};

use crate::controller::{ActiveSurface, DesktopController};

/// Work-first resizable left sidebar organized around the work the user recognizes:
/// - Cross-project "Needs Attention / Working" shelf
/// - Projects containing their multi-repository roots and associated threads
/// - Quiet execution-location metadata on threads (instead of an environment inventory wall)
/// - Focused bottom rail: Home, Devices & Runtimes, Settings (Terminal & Git live in TitleBar)
pub struct SidebarView {
    controller: Entity<DesktopController>,
    search_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl SidebarView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter threads…"));
        let ctrl_for_search = controller.clone();
        let search_sub = cx.subscribe(&search_input, move |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value().to_string();
                ctrl_for_search.update(cx, |ctrl, cx| {
                    ctrl.sidebar_search = query;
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

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let active_thread = ctrl.active_thread.clone();
        let active_surface = ctrl.active_surface;
        let query = ctrl.sidebar_search.to_lowercase();
        let show_archived = ctrl.show_archived;
        let diff_open = ctrl.diff_panel_open;
        let multi_env = ctrl.environments.len() > 1;

        let env_labels: BTreeMap<String, String> = ctrl
            .environments
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.label.clone()))
            .collect();

        let repos_with_counts: Vec<_> = ctrl
            .workspace_repos
            .iter()
            .map(|r| {
                let hunk_count = ctrl
                    .repo_diffs
                    .get(&r.repository_id)
                    .map_or(0, |g| g.hunks.len());
                (r.clone(), hunk_count)
            })
            .collect();

        let mut attention_threads = Vec::new();
        let mut archived_threads = Vec::new();
        let mut project_threads: BTreeMap<String, Vec<ThreadRecord>> = BTreeMap::new();
        let mut ungrouped_threads = Vec::new();

        for thread in ctrl.catalog.all_threads() {
            if !query.is_empty() && !thread.title.to_lowercase().contains(&query) {
                continue;
            }
            if thread.archived {
                archived_threads.push(thread.clone());
                continue;
            }
            if thread.run_phase.is_active() || thread.run_phase == RunPhase::WaitingForUser {
                attention_threads.push(thread.clone());
            }
            if ctrl.catalog.project(&thread.project_id).is_some() {
                project_threads
                    .entry(thread.project_id.as_str().to_string())
                    .or_default()
                    .push(thread.clone());
            } else {
                ungrouped_threads.push(thread.clone());
            }
        }

        let projects: Vec<_> = ctrl.catalog.projects().cloned().collect();
        let has_projects = !projects.is_empty();
        let device_count = ctrl.topology.nodes.len();

        let controller_new = self.controller.clone();
        let controller_home = self.controller.clone();
        let controller_devices = self.controller.clone();
        let controller_settings = self.controller.clone();
        let controller_arch_toggle = self.controller.clone();

        v_flex()
            .id("platinum-sidebar")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .text_color(theme.sidebar_foreground)
            .child(
                // Clean brand header with single primary "+ New" thread trigger
                h_flex()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::Sparkles).small())
                            .child(div().text_sm().font_semibold().child("Platinum")),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new("platinum-toggle-archived")
                                    .xsmall()
                                    .icon(IconName::Archive)
                                    .when(show_archived, |b| b.secondary())
                                    .when(!show_archived, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        controller_arch_toggle.update(cx, |ctrl, cx| {
                                            ctrl.show_archived = !ctrl.show_archived;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-new-thread")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New")
                                    .on_click(move |_, _window, cx| {
                                        controller_new.update(cx, |ctrl, cx| {
                                            if let Err(err) = ctrl.create_thread(None, cx) {
                                                ctrl.last_error = Some(err.to_string());
                                                cx.notify();
                                            }
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .child(Input::new(&self.search_input).small().cleanable(true)),
            )
            .child(
                v_flex()
                    .id("platinum-sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .py_1()
                    .gap_3p5()
                    .when(!attention_threads.is_empty(), |el| {
                        el.child(render_thread_shelf(
                            "WORKING & ATTENTION",
                            &attention_threads,
                            active_thread.as_ref(),
                            &env_labels,
                            multi_env,
                            &self.controller,
                            cx,
                        ))
                    })
                    .when(has_projects, |el| {
                        el.children(projects.into_iter().map(|proj| {
                            let threads = project_threads
                                .remove(proj.project_id.as_str())
                                .unwrap_or_default();
                            let proj_repos: Vec<_> = if proj.repositories.is_empty() {
                                if proj.environment_id.as_str() == "local" {
                                    repos_with_counts.clone()
                                } else {
                                    Vec::new()
                                }
                            } else {
                                proj.repositories
                                    .iter()
                                    .map(|r| {
                                        let h = ctrl
                                            .repo_diffs
                                            .get(&r.repository_id)
                                            .map_or(0, |g| g.hunks.len());
                                        (r.clone(), h)
                                    })
                                    .collect()
                            };

                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex().px_2().items_center().justify_between().child(
                                        h_flex()
                                            .min_w_0()
                                            .gap_1p5()
                                            .items_center()
                                            .child(Icon::new(IconName::Folder).xsmall())
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(proj.title),
                                            ),
                                    ),
                                )
                                .when(!proj_repos.is_empty(), |sec| {
                                    sec.child(
                                        h_flex().px_2().pb_0p5().gap_1().flex_wrap().children(
                                            proj_repos.into_iter().map(|(repo, hunk_count)| {
                                                let ctrl_repo = self.controller.clone();
                                                let rid = repo.repository_id.clone();
                                                let is_sel = ctrl.selected_repo_id.as_ref()
                                                    == Some(&repo.repository_id)
                                                    && diff_open;
                                                let label = if hunk_count > 0 {
                                                    format!("{} · {hunk_count}", repo.label)
                                                } else {
                                                    repo.label.clone()
                                                };
                                                Button::new(SharedString::from(format!(
                                                    "sidebar-repo-{}",
                                                    repo.repository_id.as_str()
                                                )))
                                                .xsmall()
                                                .icon(IconName::GitBranch)
                                                .label(label)
                                                .when(is_sel, |b| b.secondary())
                                                .when(!is_sel, |b| b.ghost())
                                                .on_click(move |_, _, cx| {
                                                    let rid = rid.clone();
                                                    ctrl_repo.update(cx, |ctrl, cx| {
                                                        ctrl.selected_repo_id = Some(rid);
                                                        ctrl.diff_panel_open = true;
                                                        let _ = ctrl.refresh_repo_diffs(cx);
                                                    });
                                                })
                                            }),
                                        ),
                                    )
                                })
                                .children(threads.iter().map(|thread| {
                                    render_thread_row(
                                        thread,
                                        active_thread.as_ref(),
                                        &env_labels,
                                        multi_env,
                                        &self.controller,
                                        cx,
                                    )
                                }))
                        }))
                    })
                    .when(!ungrouped_threads.is_empty(), |el| {
                        el.child(render_thread_shelf(
                            "THREADS",
                            &ungrouped_threads,
                            active_thread.as_ref(),
                            &env_labels,
                            multi_env,
                            &self.controller,
                            cx,
                        ))
                    })
                    .when(!has_projects && ungrouped_threads.is_empty(), |el| {
                        el.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("No threads yet. Start one with New."),
                        )
                    })
                    .when(show_archived && !archived_threads.is_empty(), |el| {
                        el.child(render_thread_shelf(
                            "ARCHIVED",
                            &archived_threads,
                            active_thread.as_ref(),
                            &env_labels,
                            multi_env,
                            &self.controller,
                            cx,
                        ))
                    }),
            )
            .child(
                // Focused bottom navigation: Home, Devices & Runtimes, Settings
                v_flex()
                    .p_2()
                    .gap_0p5()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        Button::new("platinum-nav-home")
                            .w_full()
                            .justify_start()
                            .xsmall()
                            .icon(IconName::House)
                            .label("Home")
                            .when(active_surface == ActiveSurface::Home, |b| b.secondary())
                            .when(active_surface != ActiveSurface::Home, |b| b.ghost())
                            .on_click(move |_, _, cx| {
                                controller_home.update(cx, |ctrl, cx| {
                                    ctrl.active_surface = ActiveSurface::Home;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-nav-devices")
                            .w_full()
                            .justify_start()
                            .xsmall()
                            .icon(IconName::Server)
                            .label(if device_count > 0 {
                                format!("Devices & Runtimes ({device_count})")
                            } else {
                                "Devices & Runtimes".to_string()
                            })
                            .when(active_surface == ActiveSurface::Devices, |b| b.secondary())
                            .when(active_surface != ActiveSurface::Devices, |b| b.ghost())
                            .on_click(move |_, _, cx| {
                                controller_devices.update(cx, |ctrl, cx| {
                                    ctrl.open_devices_for_environment(None, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-nav-settings")
                            .w_full()
                            .justify_start()
                            .xsmall()
                            .icon(IconName::Settings)
                            .label("Settings")
                            .when(active_surface == ActiveSurface::Settings, |b| b.secondary())
                            .when(active_surface != ActiveSurface::Settings, |b| b.ghost())
                            .on_click(move |_, _, cx| {
                                controller_settings.update(cx, |ctrl, cx| {
                                    ctrl.active_surface = ActiveSurface::Settings;
                                    cx.notify();
                                });
                            }),
                    ),
            )
    }
}

fn render_thread_shelf(
    title: &str,
    threads: &[ThreadRecord],
    active_thread: Option<&platinum_core::ids::ScopedThreadKey>,
    env_labels: &BTreeMap<String, String>,
    show_env_meta: bool,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_0p5()
        .child(
            div()
                .px_2()
                .pb_0p5()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(title.to_string()),
        )
        .children(threads.iter().map(|thread| {
            render_thread_row(
                thread,
                active_thread,
                env_labels,
                show_env_meta,
                controller,
                cx,
            )
        }))
}

fn render_thread_row(
    thread: &ThreadRecord,
    active_thread: Option<&platinum_core::ids::ScopedThreadKey>,
    env_labels: &BTreeMap<String, String>,
    show_env_meta: bool,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let is_active = active_thread == Some(&thread.key);
    let key_for_select = thread.key.clone();
    let ctrl_select = controller.clone();
    let env_name = env_labels
        .get(thread.key.environment_id.as_str())
        .cloned()
        .unwrap_or_else(|| thread.key.environment_id.as_str().to_string());

    let phase_badge = match thread.run_phase {
        RunPhase::Accepted | RunPhase::ProviderActive | RunPhase::SettlementPending => {
            Some(("Working", false, false))
        }
        RunPhase::WaitingForUser => Some(("Input", true, false)),
        RunPhase::Failed => Some(("Failed", false, true)),
        _ => None,
    };

    h_flex()
        .id(SharedString::from(format!(
            "thread-item-{}-{}",
            thread.key.environment_id.as_str(),
            thread.key.thread_id.as_str()
        )))
        .px_2()
        .py_1p5()
        .gap_2()
        .rounded_md()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .when(is_active, |el| el.bg(theme.list_active))
        .on_click(move |_, _, cx| {
            let key = key_for_select.clone();
            ctrl_select.update(cx, |ctrl, cx| ctrl.select_thread(key, cx));
        })
        .child(
            v_flex()
                .min_w_0()
                .flex_1()
                .gap_0p5()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(if thread.pinned {
                                IconName::Pin
                            } else {
                                IconName::MessageSquare
                            })
                            .xsmall(),
                        )
                        .child(
                            div()
                                .text_xs()
                                .when(is_active, |d| d.font_medium())
                                .truncate()
                                .child(thread.title.clone()),
                        ),
                )
                .when(show_env_meta, |col| {
                    col.child(
                        div()
                            .pl_4()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(env_name),
                    )
                }),
        )
        .when_some(phase_badge, |el, (badge, warn, danger)| {
            el.child(if danger {
                Tag::danger().outline().xsmall().child(badge)
            } else if warn {
                Tag::warning().outline().xsmall().child(badge)
            } else {
                Tag::info().outline().xsmall().child(badge)
            })
        })
}
