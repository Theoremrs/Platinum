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
use platinum_core::stream::{RunPhase, ThreadRecord};
use platinum_theorem::connection::{AuthState, TransportHealth};

use crate::controller::{ActiveSurface, DesktopController};

/// T3-derived resizable left sidebar owning environment/project selection,
/// thread search, shelves (Pinned / Active / Archived), and bottom utility rail.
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
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads…"));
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
        let active_env = ctrl.active_environment.clone();
        let active_thread = ctrl.active_thread.clone();
        let active_surface = ctrl.active_surface;
        let query = ctrl.sidebar_search.to_lowercase();
        let show_archived = ctrl.show_archived;
        let terminal_open = ctrl.terminal_drawer_open;
        let diff_open = ctrl.diff_panel_open;

        let envs: Vec<_> = ctrl
            .environments
            .values()
            .map(|env| {
                let conn = ctrl.supervisor.get(&env.environment_id).cloned();
                (env.environment_id.clone(), env.label.clone(), conn)
            })
            .collect();

        let repos = ctrl.workspace_repos.clone();

        let mut pinned_threads = Vec::new();
        let mut active_threads = Vec::new();
        let mut archived_threads = Vec::new();

        for thread in ctrl.catalog.all_threads() {
            if let Some(ref env_id) = active_env
                && &thread.key.environment_id != env_id
            {
                continue;
            }
            if !query.is_empty() && !thread.title.to_lowercase().contains(&query) {
                continue;
            }
            if thread.archived {
                archived_threads.push(thread.clone());
            } else if thread.pinned {
                pinned_threads.push(thread.clone());
            } else {
                active_threads.push(thread.clone());
            }
        }

        let controller_new = self.controller.clone();
        let controller_home = self.controller.clone();
        let controller_settings = self.controller.clone();
        let controller_term = self.controller.clone();
        let controller_diff = self.controller.clone();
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
                h_flex()
                    .px_3()
                    .py_2()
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
            )
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Environments"),
                    )
                    .children(envs.into_iter().map(|(env_id, label, conn)| {
                        let is_selected = active_env.as_ref() == Some(&env_id);
                        let ctrl_env = self.controller.clone();
                        let env_for_click = env_id.clone();
                        let (status_label, is_error) = match conn {
                            Some(ref c) => match (&c.auth, &c.transport) {
                                (AuthState::Unauthorized { .. }, _) => ("Re-auth", true),
                                (_, TransportHealth::Connected) => ("Connected", false),
                                (_, TransportHealth::Reconnecting) => ("Reconnecting", false),
                                (_, TransportHealth::Disconnected) => ("Offline", false),
                                (_, TransportHealth::Connecting) => ("Connecting", false),
                            },
                            None => ("Offline", false),
                        };
                        let status_tag = if is_error {
                            Tag::danger().xsmall().child(status_label)
                        } else {
                            Tag::secondary().xsmall().child(status_label)
                        };
                        h_flex()
                            .id(SharedString::from(format!("env-row-{}", env_id.as_str())))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(theme.list_active))
                            .on_click(move |_, _, cx| {
                                let target = env_for_click.clone();
                                ctrl_env.update(cx, |ctrl, cx| {
                                    let _ = ctrl.select_environment(target, cx);
                                });
                            })
                            .child(div().text_xs().truncate().child(label))
                            .child(status_tag)
                    })),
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
                    .gap_2()
                    .when(!repos.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .px_2()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Repositories ({})", repos.len())),
                                )
                                .children(repos.into_iter().map(|repo| {
                                    let ctrl_repo = self.controller.clone();
                                    let rid = repo.repository_id.clone();
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "sidebar-repo-{}",
                                            repo.repository_id.as_str()
                                        )))
                                        .px_2()
                                        .py_1()
                                        .gap_2()
                                        .rounded_md()
                                        .items_center()
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            let rid = rid.clone();
                                            ctrl_repo.update(cx, |ctrl, cx| {
                                                ctrl.selected_repo_id = Some(rid);
                                                ctrl.diff_panel_open = true;
                                                let _ = ctrl.refresh_repo_diffs(cx);
                                            });
                                        })
                                        .child(Icon::new(IconName::GitBranch).xsmall())
                                        .child(div().text_xs().truncate().child(repo.label))
                                })),
                        )
                    })
                    .when(!pinned_threads.is_empty(), |el| {
                        el.child(render_thread_shelf(
                            "Pinned",
                            &pinned_threads,
                            active_thread.as_ref(),
                            &self.controller,
                            cx,
                        ))
                    })
                    .child(render_thread_shelf(
                        "Threads",
                        &active_threads,
                        active_thread.as_ref(),
                        &self.controller,
                        cx,
                    ))
                    .when(show_archived && !archived_threads.is_empty(), |el| {
                        el.child(render_thread_shelf(
                            "Archived",
                            &archived_threads,
                            active_thread.as_ref(),
                            &self.controller,
                            cx,
                        ))
                    }),
            )
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("platinum-nav-home")
                                    .flex_1()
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
                                Button::new("platinum-nav-settings")
                                    .flex_1()
                                    .xsmall()
                                    .icon(IconName::Settings)
                                    .label("Settings")
                                    .when(active_surface == ActiveSurface::Settings, |b| {
                                        b.secondary()
                                    })
                                    .when(active_surface != ActiveSurface::Settings, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        controller_settings.update(cx, |ctrl, cx| {
                                            ctrl.active_surface = ActiveSurface::Settings;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("platinum-nav-terminal")
                                    .flex_1()
                                    .xsmall()
                                    .icon(IconName::SquareTerminal)
                                    .label("Terminal")
                                    .when(terminal_open, |b| b.secondary())
                                    .when(!terminal_open, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        controller_term.update(cx, |ctrl, cx| {
                                            if ctrl.terminal_drawer_open {
                                                let _ = ctrl.detach_terminal_pane(cx);
                                            } else if ctrl.active_terminal.is_some() {
                                                let _ = ctrl.reattach_terminal_pane(cx);
                                            } else {
                                                let cwd = ctrl
                                                    .workspace_repos
                                                    .first()
                                                    .map(|r| r.path.clone())
                                                    .unwrap_or_else(|| {
                                                        ctrl.profile_dir().to_path_buf()
                                                    });
                                                let _ = ctrl.open_terminal(cwd, 24, 80, cx);
                                            }
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-nav-diff")
                                    .flex_1()
                                    .xsmall()
                                    .icon(IconName::FileDiff)
                                    .label("Git")
                                    .when(diff_open, |b| b.secondary())
                                    .when(!diff_open, |b| b.ghost())
                                    .on_click(move |_, _, cx| {
                                        controller_diff.update(cx, |ctrl, cx| {
                                            ctrl.diff_panel_open = !ctrl.diff_panel_open;
                                            if ctrl.diff_panel_open {
                                                let _ = ctrl.refresh_repo_diffs(cx);
                                            } else {
                                                cx.notify();
                                            }
                                        });
                                    }),
                            )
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
                            ),
                    ),
            )
    }
}

fn render_thread_shelf(
    title: &str,
    threads: &[ThreadRecord],
    active_thread: Option<&platinum_core::ids::ScopedThreadKey>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_1()
        .child(
            div()
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("{title} ({})", threads.len())),
        )
        .when(threads.is_empty(), |el| {
            el.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No threads yet"),
            )
        })
        .children(threads.iter().map(|thread| {
            let is_active = active_thread == Some(&thread.key);
            let key_for_select = thread.key.clone();
            let ctrl_select = controller.clone();
            let phase_badge = match thread.run_phase {
                RunPhase::Accepted | RunPhase::ProviderActive | RunPhase::SettlementPending => {
                    Some("Working")
                }
                RunPhase::WaitingForUser => Some("Needs input"),
                RunPhase::Failed => Some("Failed"),
                _ => None,
            };

            h_flex()
                .id(SharedString::from(format!(
                    "thread-item-{}-{}",
                    thread.key.environment_id.as_str(),
                    thread.key.thread_id.as_str()
                )))
                .px_2()
                .py_1()
                .min_h(rems(1.75))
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
                    h_flex()
                        .min_w_0()
                        .flex_1()
                        .gap_1()
                        .items_center()
                        .child(Icon::new(IconName::MessageSquare).xsmall())
                        .child(div().text_xs().truncate().child(thread.title.clone())),
                )
                .when_some(phase_badge, |el, badge| {
                    el.child(Tag::info().xsmall().child(badge))
                })
        }))
}
