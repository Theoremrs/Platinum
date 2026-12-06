use std::collections::BTreeMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use platinum_core::stream::{RunPhase, ThreadLifecycleState, ThreadRecord, fold_search_text};

use crate::actions::{NewThread, OpenDevices, OpenHome, OpenSettings, ToggleFilesPanel};
use crate::controller::{ActiveSurface, DesktopController};
use crate::icons::{AppIcon, app_icon, app_icon_name};

/// Work-first resizable left sidebar (`P3-01`, `P3-04`):
/// - No redundant brand strip (window identity belongs to the native app/titlebar).
/// - Single primary active-thread highlight in the project tree (Attention shelf renders
///   compact alias pills without creating a competing second selected row).
/// - Settled history remains searchable and toggleable distinctly from Archived threads.
/// - Compact consistent icon utility footer with tooltips, shortcuts, and accessible labels.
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
        let query = ctrl.sidebar_search.trim().to_string();
        let folded_query = fold_search_text(&query);
        let show_archived = ctrl.show_archived;
        let show_settled = ctrl.show_settled;
        let diff_open = ctrl.diff_panel_open;
        let files_open = ctrl.files_panel_open;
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
        let mut settled_threads = Vec::new();
        let mut archived_threads = Vec::new();
        let mut project_threads: BTreeMap<String, Vec<ThreadRecord>> = BTreeMap::new();
        let mut ungrouped_threads = Vec::new();

        for thread in ctrl.catalog.all_threads() {
            // Search includes older/settled history and message body text with diacritic folding (`P3-AT-10`).
            if !folded_query.is_empty() {
                let title_hit = fold_search_text(&thread.title).contains(&folded_query);
                let msg_hit = !thread.find_matches(&query).is_empty();
                if !title_hit && !msg_hit {
                    continue;
                }
            }
            if thread.archived || thread.lifecycle == ThreadLifecycleState::Archived {
                archived_threads.push(thread.clone());
                continue;
            }
            if thread.lifecycle == ThreadLifecycleState::Settled && folded_query.is_empty() {
                settled_threads.push(thread.clone());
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
        let controller_files = self.controller.clone();
        let controller_settings = self.controller.clone();
        let controller_arch_toggle = self.controller.clone();
        let controller_settled_toggle = self.controller.clone();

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
                // Compact top filter + icon-only New Thread / Archive controls (no duplicate brand bar)
                h_flex()
                    .px_2p5()
                    .py_2()
                    .gap_1p5()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search_input).small().cleanable(true)),
                    )
                    .child(
                        Button::new("platinum-toggle-archived")
                            .small()
                            .icon(app_icon_name(AppIcon::Archive))
                            .when(show_archived, |b| b.secondary())
                            .when(!show_archived, |b| b.ghost())
                            .accessibility_label("Toggle archived threads")
                            .tooltip(if show_archived {
                                "Hide archived threads"
                            } else {
                                "Show archived threads"
                            })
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
                            .small()
                            .icon(app_icon_name(AppIcon::NewThread))
                            .accessibility_label("New Thread")
                            .tooltip_with_action("New Thread", &NewThread, None)
                            .on_click(move |_, _window, cx| {
                                controller_new.update(cx, |ctrl, cx| {
                                    if let Err(err) = ctrl.create_thread_async(None, cx) {
                                        ctrl.last_error = Some(err.to_string());
                                        cx.notify();
                                    }
                                });
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("platinum-sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .py_2()
                    .gap_3()
                    .when(!attention_threads.is_empty(), |el| {
                        // Compact alias shelf: never duplicates the primary `list_active` highlight
                        // so only one row in the sidebar reads as selected (`P3-01 #6`, `P3-04 #3`).
                        el.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .px_2()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.muted_foreground)
                                        .child("ACTIVE"),
                                )
                                .child(h_flex().px_1().gap_1().flex_wrap().children(
                                    attention_threads.into_iter().map(|thread| {
                                        let ctrl_sel = self.controller.clone();
                                        let key = thread.key.clone();
                                        let waiting = thread.run_phase == RunPhase::WaitingForUser;
                                        let dot_color =
                                            if waiting { theme.warning } else { theme.info };
                                        Button::new(SharedString::from(format!(
                                            "attention-alias-{}",
                                            thread.key.thread_id.as_str()
                                        )))
                                        .xsmall()
                                        .outline()
                                        .tooltip(format!(
                                            "{} — {}",
                                            thread.title,
                                            if waiting { "Needs input" } else { "Working" }
                                        ))
                                        .on_click(move |_, _, cx| {
                                            let k = key.clone();
                                            ctrl_sel.update(cx, |ctrl, cx| {
                                                ctrl.select_thread(k, cx);
                                            });
                                        })
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .size(px(6.0))
                                                        .rounded_full()
                                                        .bg(dot_color),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .max_w(px(140.0))
                                                        .truncate()
                                                        .child(thread.title),
                                                ),
                                        )
                                    }),
                                )),
                        )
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
                                            .child(app_icon(AppIcon::Folder).xsmall())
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
                                                .icon(app_icon_name(AppIcon::GitBranch))
                                                .label(label)
                                                .when(is_sel, |b| b.secondary())
                                                .when(!is_sel, |b| b.ghost())
                                                .on_click(move |_, _, cx| {
                                                    let rid = rid.clone();
                                                    ctrl_repo.update(cx, |ctrl, cx| {
                                                        ctrl.selected_repo_id = Some(rid);
                                                        ctrl.diff_panel_open = true;
                                                        ctrl.refresh_repo_diffs_async(cx);
                                                        cx.notify();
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
                    .when(!settled_threads.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    Button::new("platinum-toggle-settled")
                                        .w_full()
                                        .justify_start()
                                        .xsmall()
                                        .ghost()
                                        .icon(app_icon_name(if show_settled {
                                            AppIcon::ChevronDown
                                        } else {
                                            AppIcon::ChevronRight
                                        }))
                                        .label(format!("Settled ({})", settled_threads.len()))
                                        .on_click(move |_, _, cx| {
                                            controller_settled_toggle.update(cx, |ctrl, cx| {
                                                ctrl.show_settled = !ctrl.show_settled;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .when(show_settled, |sec| {
                                    sec.children(settled_threads.iter().map(|thread| {
                                        render_thread_row(
                                            thread,
                                            active_thread.as_ref(),
                                            &env_labels,
                                            multi_env,
                                            &self.controller,
                                            cx,
                                        )
                                    }))
                                }),
                        )
                    })
                    .when(!has_projects && ungrouped_threads.is_empty(), |el| {
                        el.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("No threads yet."),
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
                // Compact consistent icon utility footer row (`P3-01 #3`)
                h_flex()
                    .px_2()
                    .py_1p5()
                    .gap_1()
                    .items_center()
                    .justify_around()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        Button::new("platinum-nav-home")
                            .small()
                            .icon(app_icon_name(AppIcon::Home))
                            .accessibility_label("Home")
                            .tooltip_with_action("Home", &OpenHome, None)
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
                        Button::new("platinum-nav-files")
                            .small()
                            .icon(app_icon_name(AppIcon::Files))
                            .accessibility_label("Files & Editor")
                            .tooltip_with_action("Files & Editor", &ToggleFilesPanel, None)
                            .when(files_open, |b| b.secondary())
                            .when(!files_open, |b| b.ghost())
                            .on_click(move |_, _, cx| {
                                controller_files.update(cx, |ctrl, cx| {
                                    ctrl.files_panel_open = !ctrl.files_panel_open;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-nav-devices")
                            .small()
                            .icon(app_icon_name(AppIcon::Devices))
                            .accessibility_label("Devices & Runtimes")
                            .tooltip_with_action(
                                if device_count > 0 {
                                    format!("Devices & Runtimes ({device_count})")
                                } else {
                                    "Devices & Runtimes".to_string()
                                },
                                &OpenDevices,
                                None,
                            )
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
                            .small()
                            .icon(app_icon_name(AppIcon::Settings))
                            .accessibility_label("Settings")
                            .tooltip_with_action("Settings", &OpenSettings, None)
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
    let d = controller.read(cx).appearance.resolved_density();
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

    Button::new(SharedString::from(format!(
        "thread-item-{}-{}",
        thread.key.environment_id.as_str(),
        thread.key.thread_id.as_str()
    )))
    .w_full()
    .h(px(d.row_height_px))
    .px(px(d.row_inset_x_px))
    .rounded(px(d.radius_sm_px))
    .justify_start()
    .when(is_active, |b| b.secondary())
    .when(!is_active, |b| b.ghost())
    .on_click(move |_, _, cx| {
        let key = key_for_select.clone();
        ctrl_select.update(cx, |ctrl, cx| ctrl.select_thread(key, cx));
    })
    .child(
        h_flex()
            .w_full()
            .gap(px(d.control_gap_px))
            .items_center()
            .justify_between()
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
                            .when(thread.pinned, |row| {
                                row.child(app_icon(AppIcon::Pin).xsmall())
                            })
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
            }),
    )
}
