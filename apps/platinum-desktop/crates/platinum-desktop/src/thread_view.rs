use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, px, rems,
};
use platinum_core::ids::{EnvironmentId, RequestId, RunId, ScopedThreadKey};
use platinum_core::onboarding::HelperOwnership;
use platinum_core::stream::{
    MessagePart, MessageRole, RequestDeliveryState, RunPhase, ThreadLifecycleState, ThreadMessage,
    UnknownRichPart,
};
use platinum_theorem::auth::AuthFlowState;

use crate::composer::ComposerView;
use crate::controller::{ActiveSurface, DesktopController};
use crate::icons::{AppIcon, app_icon_name};

/// Center workspace view switching cleanly between Home, Onboarding, and the
/// active Thread transcript + Composer (`MessageScroller` + `TextView`).
///
/// Visual hierarchy principles:
/// - Response prose lives directly on the canvas with ordinary editorial typography.
/// - Routine completed activity (reasoning, tools, commands, file edits) collapses
///   into compact single-line disclosures to keep attention on the work.
/// - Pending decisions (`Question`, `Approval`) receive distinct interactive framing.
/// - Unavailable future components stay local as calm placeholders with on-demand Details.
pub struct ThreadWorkspaceView {
    controller: Entity<DesktopController>,
    composer: Entity<ComposerView>,
    scroller: Entity<MessageScrollerState>,
    find_input: Entity<InputState>,
    onboard_url_input: Entity<InputState>,
    last_message_count: usize,
    _subscriptions: Vec<Subscription>,
}

impl ThreadWorkspaceView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| ComposerView::new(controller.clone(), window, cx));
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in thread…"));
        let onboard_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://api.theorem.rs or http://127.0.0.1:8390")
                .default_value("http://127.0.0.1:8390")
        });

        let ctrl_find = controller.clone();
        let find_sub = cx.subscribe(&find_input, move |_, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                ctrl_find.update(cx, |ctrl, cx| ctrl.set_thread_find_query(q, cx));
            }
        });

        let subscription = cx.observe(&controller, |this, ctrl, cx| {
            let count = ctrl
                .read(cx)
                .active_thread_record()
                .map_or(0, |t| t.messages.len());
            let scroll_locked = ctrl.read(cx).thread_scroll_locked;
            if count != this.last_message_count {
                this.last_message_count = count;
                if !scroll_locked {
                    this.scroller.update(cx, |state, cx| {
                        state.reset(count, cx);
                    });
                }
            }
            cx.notify();
        });

        Self {
            controller,
            composer,
            scroller,
            find_input,
            onboard_url_input,
            last_message_count: 0,
            _subscriptions: vec![find_sub, subscription],
        }
    }

    pub fn composer(&self) -> Entity<ComposerView> {
        self.composer.clone()
    }
}

impl Render for ThreadWorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = self.controller.read(cx).active_surface;
        match surface {
            ActiveSurface::Home => self.render_home(cx).into_any_element(),
            ActiveSurface::Onboarding => self.render_onboarding(cx).into_any_element(),
            ActiveSurface::Thread => self.render_thread(cx).into_any_element(),
            ActiveSurface::Devices | ActiveSurface::Settings => div().into_any_element(),
        }
    }
}

impl ThreadWorkspaceView {
    fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let d = ctrl.appearance.resolved_density();
        let onboarding_done = ctrl.onboarding.record().completed;
        let last_error = ctrl.last_error.clone();

        let attention_threads: Vec<_> = ctrl
            .catalog
            .all_threads()
            .filter(|t| {
                !t.archived && (t.run_phase.is_active() || t.run_phase == RunPhase::WaitingForUser)
            })
            .take(4)
            .cloned()
            .collect();

        let recent_threads: Vec<_> = ctrl
            .catalog
            .all_threads()
            .filter(|t| !t.archived)
            .take(6)
            .cloned()
            .collect();

        let projects: Vec<_> = ctrl
            .catalog
            .projects()
            .map(|p| {
                let is_pinned = ctrl.pinned_projects.contains(&p.project_id);
                let thread_count = ctrl
                    .catalog
                    .all_threads()
                    .filter(|t| t.project_id == p.project_id && !t.archived)
                    .count();
                let env_label = ctrl
                    .environments
                    .get(&p.environment_id)
                    .map(|e| e.label.clone())
                    .unwrap_or_else(|| p.environment_id.as_str().to_string());
                let repo_names: Vec<String> = if p.repositories.is_empty() {
                    if p.environment_id.as_str() == "local" {
                        ctrl.workspace_repos
                            .iter()
                            .map(|r| r.label.clone())
                            .collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    p.repositories.iter().map(|r| r.label.clone()).collect()
                };
                (p.clone(), is_pinned, thread_count, env_label, repo_names)
            })
            .collect();

        let device_summaries: Vec<_> = ctrl
            .topology
            .nodes
            .iter()
            .take(4)
            .map(|n| {
                (
                    n.id.clone(),
                    n.label.clone(),
                    n.kind.category_label(),
                    n.observation.short_label(),
                    n.kind.is_degraded(),
                )
            })
            .collect();

        let env_labels: std::collections::BTreeMap<String, String> = ctrl
            .environments
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.label.clone()))
            .collect();

        let ctrl_new = self.controller.clone();
        let ctrl_devices = self.controller.clone();
        let ctrl_onboard = self.controller.clone();

        v_flex()
            .id("platinum-home")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(50.0))
                    .mx_auto()
                    .px(px(d.page_inset_x_px + 6.0))
                    .py(px(d.section_gap_px + 8.0))
                    .gap(px(d.section_gap_px))
                    .child(
                        // Calm work-first header: no redundant Settings trigger or helper prose
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_semibold()
                                    .child("Welcome back"),
                            )
                            .child(
                                Button::new("platinum-home-new-thread")
                                    .primary()
                                    .small()
                                    .icon(app_icon_name(AppIcon::NewThread))
                                    .label("New thread")
                                    .on_click(move |_, _, cx| {
                                        ctrl_new.update(cx, |ctrl, cx| {
                                            if let Err(err) = ctrl.create_thread_async(None, cx) {
                                                ctrl.last_error = Some(err.to_string());
                                                cx.notify();
                                            }
                                        });
                                    }),
                            ),
                    )
                    .when_some(last_error, |el, err| {
                        el.child(Alert::error("platinum-home-error", err))
                    })
                    .when(!onboarding_done, |el| {
                        el.child(
                            h_flex()
                                .px_4()
                                .py_3()
                                .rounded_lg()
                                .bg(theme.secondary)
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
                                                .child("Finish workspace setup"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("Confirm your default runtime and account preferences."),
                                        ),
                                )
                                .child(
                                    Button::new("platinum-home-resume-onboarding")
                                        .outline()
                                        .xsmall()
                                        .label("Resume setup")
                                        .on_click(move |_, _, cx| {
                                            ctrl_onboard.update(cx, |ctrl, cx| {
                                                ctrl.active_surface = ActiveSurface::Onboarding;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                    })
                    .when(!attention_threads.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_2()
                                .child(section_heading("NEEDS ATTENTION & ONGOING", cx))
                                .children(attention_threads.into_iter().map(|t| {
                                    let key = t.key.clone();
                                    let ctrl_open = self.controller.clone();
                                    let env_name = env_labels
                                        .get(t.key.environment_id.as_str())
                                        .cloned()
                                        .unwrap_or_else(|| t.key.environment_id.as_str().to_string());
                                    let needs_input = t.run_phase == RunPhase::WaitingForUser;
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "home-attn-{}",
                                            t.key.thread_id.as_str()
                                        )))
                                        .px_3p5()
                                        .py_2p5()
                                        .rounded_lg()
                                        .border_1()
                                        .border_color(if needs_input {
                                            theme.warning
                                        } else {
                                            theme.border
                                        })
                                        .bg(theme.secondary)
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            let k = key.clone();
                                            ctrl_open.update(cx, |ctrl, cx| {
                                                ctrl.select_thread(k, cx);
                                            });
                                        })
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .flex_1()
                                                .gap_2p5()
                                                .items_center()
                                                .child(
                                                    Icon::new(if needs_input {
                                                        IconName::CircleAlert
                                                    } else {
                                                        IconName::Activity
                                                    })
                                                    .small(),
                                                )
                                                .child(
                                                    v_flex()
                                                        .min_w_0()
                                                        .gap_0p5()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_medium()
                                                                .truncate()
                                                                .child(t.title),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(format!(
                                                                    "Running on {env_name}"
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .when_some(active_phase_tag(t.run_phase), |row, tag| {
                                            row.child(tag)
                                        })
                                })),
                        )
                    })
                    .when(!projects.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_2()
                                .child(section_heading("PROJECTS", cx))
                                .child(
                                    h_flex().gap_3().flex_wrap().children(projects.into_iter().map(
                                        |(proj, is_pinned, count, env_name, repos)| {
                                            let ctrl_pin = self.controller.clone();
                                            let pid_pin = proj.project_id.clone();
                                            let repo_line = if repos.is_empty() {
                                                env_name
                                            } else {
                                                format!("{} · {}", repos.join(", "), env_name)
                                            };
                                            v_flex()
                                                .min_w(rems(15.0))
                                                .flex_1()
                                                .p_3p5()
                                                .gap_2()
                                                .rounded_lg()
                                                .border_1()
                                                .border_color(theme.border)
                                                .bg(theme.secondary)
                                                .child(
                                                    h_flex()
                                                        .justify_between()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            h_flex()
                                                                .gap_1p5()
                                                                .items_center()
                                                                .child(
                                                                    Icon::new(IconName::Folder)
                                                                        .xsmall(),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_sm()
                                                                        .font_semibold()
                                                                        .child(proj.title),
                                                                ),
                                                        )
                                                        .child(
                                                            Button::new(SharedString::from(format!(
                                                                "home-pin-proj-{}",
                                                                proj.project_id.as_str()
                                                            )))
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::Pin)
                                                            .on_click(move |_, _, cx| {
                                                                let p = pid_pin.clone();
                                                                ctrl_pin.update(cx, |ctrl, cx| {
                                                                    ctrl.toggle_project_pinned(
                                                                        &p, cx,
                                                                    );
                                                                });
                                                            }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(repo_line),
                                                )
                                                .child(
                                                    h_flex()
                                                        .justify_between()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(format!(
                                                                    "{count} {}",
                                                                    if count == 1 {
                                                                        "thread"
                                                                    } else {
                                                                        "threads"
                                                                    }
                                                                )),
                                                        )
                                                        .when(is_pinned, |row| {
                                                            row.child(
                                                                Tag::secondary()
                                                                    .xsmall()
                                                                    .child("Pinned"),
                                                            )
                                                        }),
                                                )
                                        },
                                    )),
                                ),
                        )
                    })
                    .when(!recent_threads.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_1()
                                .child(section_heading("RECENT THREADS", cx))
                                .children(recent_threads.into_iter().map(|t| {
                                    let key = t.key.clone();
                                    let ctrl_open = self.controller.clone();
                                    let env_name = env_labels
                                        .get(t.key.environment_id.as_str())
                                        .cloned()
                                        .unwrap_or_else(|| t.key.environment_id.as_str().to_string());
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "home-recent-{}",
                                            t.key.thread_id.as_str()
                                        )))
                                        .min_h(px(d.row_height_px))
                                        .px(px(d.row_inset_x_px))
                                        .py(px(d.row_inset_y_px))
                                        .border_b_1()
                                        .border_color(theme.border)
                                        .items_center()
                                        .justify_between()
                                        .gap(px(d.control_gap_px + 4.0))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.list_hover))
                                        .on_click(move |_, _, cx| {
                                            let k = key.clone();
                                            ctrl_open.update(cx, |ctrl, cx| {
                                                ctrl.select_thread(k, cx);
                                            });
                                        })
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .flex_1()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    Icon::new(if t.pinned {
                                                        IconName::Pin
                                                    } else {
                                                        IconName::MessageSquare
                                                    })
                                                    .xsmall(),
                                                )
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .truncate()
                                                        .child(t.title),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .flex_shrink_0()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(env_name),
                                                )
                                                .when_some(active_phase_tag(t.run_phase), |row, tag| {
                                                    row.child(tag)
                                                }),
                                        )
                                })),
                        )
                    })
                    .when(!device_summaries.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(section_heading("DEVICES & RUNTIMES", cx))
                                        .child(
                                            Button::new("platinum-home-open-devices")
                                                .ghost()
                                                .xsmall()
                                                .label("Open map")
                                                .on_click(move |_, _, cx| {
                                                    ctrl_devices.update(cx, |ctrl, cx| {
                                                        ctrl.open_devices_for_environment(None, cx);
                                                    });
                                                }),
                                        ),
                                )
                                .child(v_flex().children(
                                    device_summaries.into_iter().map(
                                        |(nid, label, cat, status, degraded)| {
                                            let ctrl_sel = self.controller.clone();
                                            let node_id = nid.clone();
                                            h_flex()
                                                .id(SharedString::from(format!(
                                                    "home-dev-{}",
                                                    nid.as_str()
                                                )))
                                                .min_h(px(d.row_height_px))
                                                .px(px(d.row_inset_x_px))
                                                .py(px(d.row_inset_y_px))
                                                .gap(px(d.control_gap_px + 4.0))
                                                .border_b_1()
                                                .border_color(theme.border)
                                                .items_center()
                                                .justify_between()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.list_hover))
                                                .on_click(move |_, _, cx| {
                                                    let target = node_id.clone();
                                                    ctrl_sel.update(cx, |ctrl, cx| {
                                                        ctrl.selected_resource_id = Some(target);
                                                        ctrl.active_surface = ActiveSurface::Devices;
                                                        cx.notify();
                                                    });
                                                })
                                                .child(
                                                    h_flex()
                                                        .min_w_0()
                                                        .gap_2()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_medium()
                                                                .child(label),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(format!("{cat} · {status}")),
                                                        ),
                                                )
                                                .when(degraded, |row| {
                                                    row.child(
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .text_color(theme.warning)
                                                            .child("Attention"),
                                                    )
                                                })
                                        },
                                    ),
                                )),
                        )
                    }),
            )
    }

    fn render_onboarding(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let d = ctrl.appearance.resolved_density();
        let rec = ctrl.onboarding.record();
        let step = rec.current_step;
        let auth_state = ctrl.auth_state.clone();
        let url_input = self.onboard_url_input.clone();
        let ctrl_signin = self.controller.clone();
        let ctrl_cancel = self.controller.clone();
        let ctrl_ready = self.controller.clone();
        let ctrl_finish = self.controller.clone();

        v_flex()
            .id("platinum-onboarding")
            .size_full()
            .p(px(d.page_inset_x_px + 6.0))
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(40.0))
                    .mx_auto()
                    .p_6()
                    .gap_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(div().text_xl().font_semibold().child("Connect Theorem"))
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child("Theorem server URL"),
                            )
                            .child(Input::new(&self.onboard_url_input).small()),
                    )
                    .child(match auth_state {
                        AuthFlowState::Idle => div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("Step: {step:?}"))
                            .into_any_element(),
                        AuthFlowState::RequestingCode { origin, .. } => div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("Requesting sign-in code from {origin}…"))
                            .into_any_element(),
                        AuthFlowState::AwaitingApproval {
                            user_code,
                            verification_uri,
                            ..
                        } => v_flex()
                            .p_3()
                            .gap_1()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.primary)
                            .bg(theme.background)
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .child(format!("Verification code: {user_code}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Approve at {verification_uri}")),
                            )
                            .into_any_element(),
                        AuthFlowState::Completed {
                            account_id, tenant, ..
                        } => Alert::success(
                            "platinum-onboard-auth-ok",
                            format!("Signed in as {} ({tenant})", account_id.as_str()),
                        )
                        .into_any_element(),
                        AuthFlowState::Cancelled { .. } => {
                            Alert::warning("platinum-onboard-auth-cancel", "Sign-in cancelled.")
                                .into_any_element()
                        }
                        AuthFlowState::Expired { .. } => Alert::warning(
                            "platinum-onboard-auth-expired",
                            "Sign-in code expired. Start a fresh sign-in.",
                        )
                        .into_any_element(),
                        AuthFlowState::Failed { message, .. } => {
                            Alert::error("platinum-onboard-auth-err", message).into_any_element()
                        }
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("platinum-onboard-device-signin")
                                    .primary()
                                    .small()
                                    .label("Sign in with Theorem")
                                    .on_click(move |_, _, cx| {
                                        let url = url_input.read(cx).value().trim().to_string();
                                        let origin = if url.is_empty() {
                                            "http://127.0.0.1:8390".to_string()
                                        } else {
                                            url
                                        };
                                        ctrl_signin.update(cx, |ctrl, cx| {
                                            ctrl.start_device_auth_flow(
                                                EnvironmentId::new("local"),
                                                "Local Theorem",
                                                origin,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-onboard-cancel-signin")
                                    .ghost()
                                    .small()
                                    .label("Cancel sign-in")
                                    .on_click(move |_, _, cx| {
                                        ctrl_cancel.update(cx, |ctrl, cx| {
                                            ctrl.cancel_device_auth_flow(cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-onboard-provider-ready")
                                    .outline()
                                    .small()
                                    .label("Verify connection")
                                    .on_click(move |_, _, cx| {
                                        ctrl_ready.update(cx, |ctrl, cx| {
                                            let _ = ctrl.onboarding.mark_provider_ready();
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-onboard-complete")
                                    .outline()
                                    .small()
                                    .icon(app_icon_name(AppIcon::Check))
                                    .label("Complete setup")
                                    .on_click(move |_, _, cx| {
                                        ctrl_finish.update(cx, |ctrl, cx| {
                                            let _ = ctrl.configure_onboarding_helper(
                                                HelperOwnership::AttachedExisting,
                                                true,
                                                cx,
                                            );
                                            let _ = ctrl.complete_onboarding(cx);
                                        });
                                    }),
                            ),
                    ),
            )
    }

    fn render_thread(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let d = ctrl.appearance.resolved_density();
        let Some(thread) = ctrl.active_thread_record().cloned() else {
            return v_flex()
                .size_full()
                .p_6()
                .child(div().text_sm().child("Select or create a thread to begin."))
                .into_any_element();
        };

        let messages = thread.messages.clone();
        let thread_key = thread.key.clone();
        let active_run_id = thread.active_run_id.clone();
        let uncertain_pending_send = thread.run_phase == RunPhase::UnknownOutcome
            && ctrl.connections.pending_send(&thread_key).is_some();
        let last_error = ctrl.last_error.clone();
        let last_notice = ctrl.last_notice.clone();
        let expanded_parts = ctrl.expanded_parts.clone();
        let find_open = ctrl.thread_find_open;
        let find_matches = if find_open {
            ctrl.active_thread_find_matches()
        } else {
            Vec::new()
        };
        let find_ix = ctrl.thread_find_match_ix;
        let scroll_locked = ctrl.thread_scroll_locked;
        let is_settled = thread.lifecycle == ThreadLifecycleState::Settled;

        let ctrl_pin = self.controller.clone();
        let ctrl_settle = self.controller.clone();
        let ctrl_arch = self.controller.clone();
        let ctrl_export = self.controller.clone();
        let ctrl_rows = self.controller.clone();
        let ctrl_find_prev = self.controller.clone();
        let ctrl_find_next = self.controller.clone();
        let ctrl_find_close = self.controller.clone();
        let ctrl_jump_latest = self.controller.clone();
        let scroller_latest = self.scroller.clone();
        let msg_count_latest = messages.len();
        let key_pin = thread_key.clone();
        let key_settle = thread_key.clone();
        let key_arch = thread_key.clone();
        let key_export = thread_key.clone();
        let key_retry_send = thread_key.clone();
        let key_for_rows = thread_key;

        v_flex()
            .id("platinum-thread-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                // Compact contextual action strip (title/breadcrumb now live once in TitleBar)
                h_flex()
                    .px_4()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .when_some(active_phase_tag(thread.run_phase), |row, tag| {
                                row.child(tag)
                            })
                            .when(is_settled, |row| {
                                row.child(Tag::secondary().xsmall().child("Settled"))
                            })
                            .when(thread.archived, |row| {
                                row.child(Tag::warning().outline().xsmall().child("Archived"))
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .child(
                                Button::new("platinum-thread-settle")
                                    .xsmall()
                                    .ghost()
                                    .label(if is_settled { "Reactivate" } else { "Settle" })
                                    .tooltip(if is_settled {
                                        "Move back to active threads"
                                    } else {
                                        "Settle completed thread (stays searchable)"
                                    })
                                    .on_click(move |_, _, cx| {
                                        let key = key_settle.clone();
                                        let next = !is_settled;
                                        ctrl_settle.update(cx, |ctrl, cx| {
                                            let _ = ctrl.set_thread_settled(&key, next, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-thread-pin")
                                    .small()
                                    .when(thread.pinned, |b| b.secondary())
                                    .when(!thread.pinned, |b| b.ghost())
                                    .icon(app_icon_name(AppIcon::Pin))
                                    .accessibility_label(if thread.pinned {
                                        "Unpin thread"
                                    } else {
                                        "Pin thread"
                                    })
                                    .tooltip(if thread.pinned {
                                        "Unpin thread"
                                    } else {
                                        "Pin thread"
                                    })
                                    .on_click(move |_, _, cx| {
                                        let key = key_pin.clone();
                                        ctrl_pin.update(cx, |ctrl, cx| {
                                            ctrl.toggle_thread_pinned(&key, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-thread-archive")
                                    .small()
                                    .when(thread.archived, |b| b.secondary())
                                    .when(!thread.archived, |b| b.ghost())
                                    .icon(app_icon_name(AppIcon::Archive))
                                    .accessibility_label(if thread.archived {
                                        "Restore thread"
                                    } else {
                                        "Archive thread"
                                    })
                                    .tooltip(if thread.archived {
                                        "Restore thread"
                                    } else {
                                        "Archive thread"
                                    })
                                    .on_click(move |_, _, cx| {
                                        let key = key_arch.clone();
                                        let next = !thread.archived;
                                        ctrl_arch.update(cx, |ctrl, cx| {
                                            let _ = ctrl.set_thread_archived(&key, next, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-thread-export")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Download)
                                    .accessibility_label("Export thread JSON")
                                    .tooltip("Export lossless thread JSON")
                                    .on_click(move |_, _, cx| {
                                        let key = key_export.clone();
                                        ctrl_export.update(cx, |ctrl, cx| {
                                            let path = ctrl.profile_dir().join(format!(
                                                "export-{}.json",
                                                key.thread_id.as_str()
                                            ));
                                            if let Err(err) = ctrl.export_thread(&key, &path) {
                                                ctrl.last_error = Some(err.to_string());
                                            } else {
                                                ctrl.last_notice = Some(format!(
                                                    "Exported thread to {}",
                                                    path.display()
                                                ));
                                            }
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            .when(find_open, |el| {
                let match_summary = if find_matches.is_empty() {
                    "0 matches".to_string()
                } else {
                    format!(
                        "{} / {}",
                        find_ix.min(find_matches.len() - 1) + 1,
                        find_matches.len()
                    )
                };
                let current_excerpt = find_matches
                    .get(find_ix)
                    .map(|m| format!("Message #{}: {}", m.message_ix + 1, m.excerpt));
                el.child(
                    h_flex()
                        .id("platinum-thread-find-bar")
                        .px_4()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .child(
                            div()
                                .w(rems(16.0))
                                .child(Input::new(&self.find_input).small()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(match_summary),
                        )
                        .child(
                            Button::new("platinum-find-prev")
                                .xsmall()
                                .ghost()
                                .label("Prev")
                                .on_click(move |_, _, cx| {
                                    ctrl_find_prev
                                        .update(cx, |ctrl, cx| ctrl.step_thread_find(-1, cx));
                                }),
                        )
                        .child(
                            Button::new("platinum-find-next")
                                .xsmall()
                                .ghost()
                                .label("Next")
                                .on_click(move |_, _, cx| {
                                    ctrl_find_next
                                        .update(cx, |ctrl, cx| ctrl.step_thread_find(1, cx));
                                }),
                        )
                        .when_some(current_excerpt, |row, ex| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(ex),
                            )
                        })
                        .child(
                            Button::new("platinum-find-close")
                                .xsmall()
                                .ghost()
                                .icon(app_icon_name(AppIcon::Close))
                                .accessibility_label("Close find bar")
                                .on_click(move |_, _, cx| {
                                    ctrl_find_close
                                        .update(cx, |ctrl, cx| ctrl.toggle_thread_find(cx));
                                }),
                        ),
                )
            })
            .when(uncertain_pending_send, |el| {
                let ctrl_retry = self.controller.clone();
                let key = key_retry_send.clone();
                el.child(
                    h_flex()
                        .id("platinum-uncertain-send-bar")
                        .px(px(d.page_inset_x_px))
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.warning)
                        .bg(theme.sidebar)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child("Send outcome uncertain — previous request may already be running. Retrying reuses the same request key safely."),
                        )
                        .child(
                            Button::new("platinum-retry-uncertain-send")
                                .xsmall()
                                .primary()
                                .label("Retry safely")
                                .on_click(move |_, _, cx| {
                                    let k = key.clone();
                                    ctrl_retry.update(cx, |ctrl, cx| {
                                        if let Err(err) = ctrl.retry_pending_send_async(&k, cx) {
                                            ctrl.last_error = Some(err.to_string());
                                            cx.notify();
                                        }
                                    });
                                }),
                        ),
                )
            })
            .when_some(last_error, |el, err| {
                el.child(
                    div()
                        .px_4()
                        .pt_2()
                        .child(Alert::error("platinum-thread-error", err)),
                )
            })
            .when_some(last_notice, |el, note| {
                let ctrl_dismiss = self.controller.clone();
                el.child(
                    h_flex()
                        .id("platinum-thread-notice")
                        .px(px(d.page_inset_x_px))
                        .py_1()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(note),
                        )
                        .child(
                            Button::new("platinum-thread-notice-dismiss")
                                .xsmall()
                                .ghost()
                                .icon(app_icon_name(AppIcon::Close))
                                .accessibility_label("Dismiss notice")
                                .on_click(move |_, _, cx| {
                                    ctrl_dismiss.update(cx, |ctrl, cx| {
                                        ctrl.last_notice = None;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
            })
            .child(
                // Centered editorial transcript (`MessageScroller`) + scroll-lock "Jump to latest"
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .px(px(d.page_inset_x_px))
                    .py(px(d.control_gap_px))
                    .child(MessageScroller::new(
                        "platinum-thread-messages",
                        self.scroller.clone(),
                        move |ix, _window, cx| {
                            let Some(message) = messages.get(ix) else {
                                return div().into_any_element();
                            };
                            render_message_row(
                                ix,
                                message,
                                &key_for_rows,
                                active_run_id.as_ref(),
                                &expanded_parts,
                                &ctrl_rows,
                                cx,
                            )
                        },
                    ))
                    .when(scroll_locked, |wrap| {
                        wrap.child(
                            div().absolute().bottom_3().right_6().child(
                                Button::new("platinum-jump-latest")
                                    .secondary()
                                    .xsmall()
                                    .label("Jump to latest")
                                    .on_click(move |_, _, cx| {
                                        ctrl_jump_latest.update(cx, |ctrl, cx| {
                                            ctrl.thread_scroll_locked = false;
                                            cx.notify();
                                        });
                                        scroller_latest.update(cx, |s, cx| {
                                            s.reset(msg_count_latest, cx);
                                        });
                                    }),
                            ),
                        )
                    }),
            )
            .child(self.composer.clone())
            .into_any_element()
    }
}

fn section_heading(label: &str, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(label.to_string())
}

/// Show a status badge ONLY when a run is actively working, waiting for user input,
/// or failed — never clutter completed/idle conversations with green badges.
fn active_phase_tag(phase: RunPhase) -> Option<Tag> {
    match phase {
        RunPhase::Accepted | RunPhase::ProviderActive | RunPhase::SettlementPending => {
            Some(Tag::info().outline().xsmall().child("Working"))
        }
        RunPhase::WaitingForUser => Some(Tag::warning().outline().xsmall().child("Needs input")),
        RunPhase::Failed => Some(Tag::danger().outline().xsmall().child("Failed")),
        RunPhase::Interrupted => Some(Tag::warning().outline().xsmall().child("Interrupted")),
        _ => None,
    }
}

fn render_message_row(
    ix: usize,
    message: &ThreadMessage,
    thread_key: &ScopedThreadKey,
    active_run_id: Option<&RunId>,
    expanded_parts: &std::collections::BTreeSet<String>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_user = message.role == MessageRole::User;

    div()
        .w_full()
        .pb_4()
        .child(
            v_flex()
                .id(SharedString::from(format!(
                    "msg-{ix}-{}",
                    message.message_id.as_str()
                )))
                .w_full()
                .max_w(rems(48.0))
                .mx_auto()
                .gap_2()
                .when(is_user, |el| {
                    el.px_4().py_3().rounded_xl().bg(theme.secondary)
                })
                .when(!is_user, |el| el.px_1())
                .children(message.parts.iter().enumerate().map(|(part_ix, part)| {
                    render_message_part(
                        ix,
                        part_ix,
                        part,
                        thread_key,
                        active_run_id,
                        expanded_parts,
                        controller,
                        cx,
                    )
                })),
        )
        .into_any_element()
}

/// Produce a calm, human-facing placeholder title and object label for unknown
/// rich message parts (moving protocol/schema metadata behind the Details toggle).
fn human_unknown_part_summary(unknown: &UnknownRichPart) -> (String, Option<String>) {
    let title = if unknown.kind.contains("scene") {
        "Scene preview unavailable".to_string()
    } else if unknown.kind.contains("cad") {
        "3D model preview unavailable".to_string()
    } else {
        let leaf = unknown
            .kind
            .rsplit('.')
            .next()
            .unwrap_or(&unknown.kind)
            .replace(['-', '_'], " ");
        format!("Preview unavailable ({leaf})")
    };

    let object_name = unknown
        .payload
        .get("scene")
        .or_else(|| unknown.payload.get("name"))
        .or_else(|| unknown.payload.get("title"))
        .or_else(|| unknown.payload.get("path"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .or_else(|| {
            unknown
                .resource_ref
                .as_ref()
                .and_then(|r| r.rsplit(':').next())
                .map(ToString::to_string)
        });

    (title, object_name)
}

#[allow(clippy::too_many_arguments)]
fn render_message_part(
    msg_ix: usize,
    part_ix: usize,
    part: &MessagePart,
    thread_key: &ScopedThreadKey,
    active_run_id: Option<&RunId>,
    expanded_parts: &std::collections::BTreeSet<String>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let d = controller.read(cx).appearance.resolved_density();
    let part_key = format!("part-{msg_ix}-{part_ix}");
    let is_expanded = expanded_parts.contains(&part_key);

    match part {
        // Primary response prose: plain, readable Markdown directly on the canvas
        MessagePart::Text { text, .. } => TextView::markdown(
            SharedString::from(format!("md-{msg_ix}-{part_ix}")),
            text.clone(),
        )
        .into_any_element(),

        // Routine completed activity: compact single-line expandable disclosure rows
        MessagePart::Reasoning { summary, text, .. } => {
            let ctrl_toggle = controller.clone();
            let toggle_key = part_key;
            v_flex()
                .gap_1()
                .child(
                    h_flex().child(
                        Button::new(SharedString::from(format!(
                            "reasoning-hdr-{msg_ix}-{part_ix}"
                        )))
                        .ghost()
                        .xsmall()
                        .icon(if is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label(format!("Thought · {summary}"))
                        .on_click(move |_, _, cx| {
                            let k = toggle_key.clone();
                            ctrl_toggle.update(cx, |ctrl, cx| ctrl.toggle_part_expanded(&k, cx));
                        }),
                    ),
                )
                .when(is_expanded, |el| {
                    el.child(
                        div()
                            .ml_4()
                            .px_3()
                            .py_2()
                            .rounded(px(d.radius_sm_px))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(text.clone()),
                    )
                })
                .into_any_element()
        }

        MessagePart::ToolActivity {
            tool_name,
            status,
            detail,
            ..
        } => {
            let ctrl_toggle = controller.clone();
            let toggle_key = part_key;
            v_flex()
                .gap_1()
                .child(
                    h_flex().items_center().gap_1p5().child(
                        Button::new(SharedString::from(format!("tool-hdr-{msg_ix}-{part_ix}")))
                            .ghost()
                            .xsmall()
                            .icon(if is_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label(format!("{tool_name} · {status}"))
                            .on_click(move |_, _, cx| {
                                let k = toggle_key.clone();
                                ctrl_toggle
                                    .update(cx, |ctrl, cx| ctrl.toggle_part_expanded(&k, cx));
                            }),
                    ),
                )
                .when(is_expanded, |el| {
                    el.child(
                        div()
                            .ml_4()
                            .px_3()
                            .py_2()
                            .rounded(px(d.radius_sm_px))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(detail.clone()),
                    )
                })
                .into_any_element()
        }

        MessagePart::CommandActivity {
            command,
            exit_code,
            output_preview,
            ..
        } => {
            let ctrl_toggle = controller.clone();
            let toggle_key = part_key;
            let failed = exit_code.is_some_and(|c| c != 0);
            let show_output = is_expanded || failed;
            let status_suffix = match exit_code {
                Some(0) => "passed".to_string(),
                Some(code) => format!("exit {code}"),
                None => "running".to_string(),
            };
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Button::new(SharedString::from(format!("cmd-hdr-{msg_ix}-{part_ix}")))
                                .ghost()
                                .xsmall()
                                .icon(if show_output {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .label(format!("Ran `{command}` · {status_suffix}"))
                                .on_click(move |_, _, cx| {
                                    let k = toggle_key.clone();
                                    ctrl_toggle
                                        .update(cx, |ctrl, cx| ctrl.toggle_part_expanded(&k, cx));
                                }),
                        )
                        .when(failed, |row| {
                            row.child(Tag::danger().outline().xsmall().child("Failed"))
                        }),
                )
                .when(show_output, |el| {
                    el.child(
                        div()
                            .ml_3()
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary)
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .child(output_preview.clone()),
                    )
                })
                .into_any_element()
        }

        MessagePart::FileActivity { path, summary, .. } => h_flex()
            .px_2()
            .py_0p5()
            .gap_1p5()
            .items_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(IconName::FileCode).xsmall())
            .child(
                div()
                    .font_medium()
                    .text_color(theme.foreground)
                    .child(path.clone()),
            )
            .child(div().child("·"))
            .child(div().truncate().child(summary.clone()))
            .into_any_element(),

        MessagePart::Plan { title, steps, .. } => v_flex()
            .my_1()
            .px_3()
            .py_2p5()
            .gap_1()
            .rounded(px(d.radius_md_px))
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(title.clone()),
            )
            .children(steps.iter().enumerate().map(|(ix, step)| {
                div()
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(format!("{}. {step}", ix + 1))
            }))
            .into_any_element(),

        // Interactive decision blocks (`P4-01`, `P4-03`, `F03`, `P4-AT-05`):
        // - Resolved (`Acknowledged` / `Expired` / `Cancelled`) collapses into a calm one-line
        //   disclosure receipt with NO active submit controls; clicking Details expands full record.
        // - Unresolved (`Pending` / `Submitting` / `RetryableFailure`) stays one calm surface with
        //   a subtle leading indicator, clear delivery state, and explicit retry on failure.
        MessagePart::Question {
            request_id,
            prompt,
            options,
            ..
        } => {
            let delivery = part
                .effective_delivery()
                .unwrap_or(RequestDeliveryState::Pending);
            if delivery.is_resolved() {
                let ctrl_toggle = controller.clone();
                let toggle_key = part_key;
                let summary_text = match &delivery {
                    RequestDeliveryState::Acknowledged { outcome, .. } => {
                        format!("Selected: {outcome}")
                    }
                    RequestDeliveryState::Expired { reason } => format!("Expired · {reason}"),
                    RequestDeliveryState::Cancelled { reason } => format!("Cancelled · {reason}"),
                    _ => "Resolved".to_string(),
                };
                let seq_detail = match &delivery {
                    RequestDeliveryState::Acknowledged {
                        receipt_seq: Some(seq),
                        ..
                    } => Some(format!("Owner receipt seq {seq}")),
                    _ => None,
                };
                return v_flex()
                    .id(SharedString::from(format!("q-receipt-{msg_ix}-{part_ix}")))
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .py_0p5()
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Icon::new(app_icon_name(AppIcon::Check))
                                            .xsmall()
                                            .text_color(theme.muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(summary_text),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "q-receipt-details-{msg_ix}-{part_ix}"
                                )))
                                .ghost()
                                .xsmall()
                                .icon(if is_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .label(if is_expanded { "Hide" } else { "Details" })
                                .on_click(move |_, _, cx| {
                                    let k = toggle_key.clone();
                                    ctrl_toggle
                                        .update(cx, |ctrl, cx| ctrl.toggle_part_expanded(&k, cx));
                                }),
                            ),
                    )
                    .when(is_expanded, |el| {
                        el.child(
                            v_flex()
                                .ml_4()
                                .px_3()
                                .py_2()
                                .gap_0p5()
                                .rounded(px(d.radius_sm_px))
                                .bg(theme.secondary)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("Question: {prompt}"))
                                .when_some(seq_detail, |col, s| col.child(s)),
                        )
                    })
                    .into_any_element();
            }

            let key_q = thread_key.clone();
            let req_q = request_id.clone();
            let ctrl_q = controller.clone();
            let is_submitting = delivery.is_submitting();
            let retry_info = match &delivery {
                RequestDeliveryState::RetryableFailure {
                    attempted_value,
                    error,
                    ..
                } => Some((attempted_value.clone(), error.clone())),
                _ => None,
            };
            let state_label = match &delivery {
                RequestDeliveryState::Submitting { .. } => "Sending…",
                RequestDeliveryState::RetryableFailure { .. } => "Delivery failed",
                _ => "Input needed",
            };
            v_flex()
                .id(SharedString::from(format!("q-pending-{msg_ix}-{part_ix}")))
                .my_1()
                .p(px(d.decision_pad_px))
                .gap(px(d.control_gap_px))
                .rounded(px(d.radius_lg_px))
                .border_1()
                .border_color(if retry_info.is_some() {
                    theme.danger.opacity(0.6)
                } else {
                    theme.border
                })
                .bg(theme.secondary)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(div().text_sm().font_semibold().child(prompt.clone()))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(if retry_info.is_some() {
                                            theme.danger
                                        } else {
                                            theme.primary
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(if retry_info.is_some() {
                                            theme.danger
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child(state_label),
                                ),
                        ),
                )
                .when_some(retry_info, |el, (attempted, err)| {
                    let k_retry = key_q.clone();
                    let r_retry = req_q.clone();
                    let c_retry = ctrl_q.clone();
                    el.child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child(err),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "q-retry-{msg_ix}-{part_ix}"
                                )))
                                .xsmall()
                                .outline()
                                .label("Retry")
                                .on_click(move |_, _, cx| {
                                    let (k, r, a) =
                                        (k_retry.clone(), r_retry.clone(), attempted.clone());
                                    c_retry.update(cx, |ctrl, cx| {
                                        ctrl.answer_question(&k, &r, &a, cx)
                                    });
                                }),
                            ),
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .children(options.iter().enumerate().map(|(opt_ix, opt)| {
                            let is_inflight_choice = matches!(
                                &delivery,
                                RequestDeliveryState::Submitting { submitted_value, .. }
                                    if submitted_value == opt
                            );
                            let opt_str = opt.clone();
                            let k = key_q.clone();
                            let r = req_q.clone();
                            let c = ctrl_q.clone();
                            Button::new(SharedString::from(format!(
                                "q-opt-{msg_ix}-{part_ix}-{opt_ix}"
                            )))
                            .small()
                            .when(is_inflight_choice, |b| b.primary())
                            .when(!is_inflight_choice, |b| b.outline())
                            .disabled(is_submitting)
                            .label(if is_inflight_choice {
                                format!("{opt} (Sending…)")
                            } else {
                                opt.clone()
                            })
                            .on_click(move |_, _, cx| {
                                let (k, r, o) = (k.clone(), r.clone(), opt_str.clone());
                                c.update(cx, |ctrl, cx| ctrl.answer_question(&k, &r, &o, cx));
                            })
                        })),
                )
                .into_any_element()
        }

        MessagePart::Approval {
            request_id,
            run_id: part_run_id,
            action_summary,
            ..
        } => {
            let delivery = part
                .effective_delivery()
                .unwrap_or(RequestDeliveryState::Pending);
            if delivery.is_resolved() {
                let ctrl_toggle = controller.clone();
                let toggle_key = part_key;
                let summary_text = match &delivery {
                    RequestDeliveryState::Acknowledged { outcome, .. } => {
                        let label = if outcome == "approved" || outcome == "allow" {
                            "Approved"
                        } else if outcome == "denied" || outcome == "deny" {
                            "Declined"
                        } else {
                            outcome.as_str()
                        };
                        format!("{label} · {action_summary}")
                    }
                    RequestDeliveryState::Expired { reason } => format!("Expired · {reason}"),
                    RequestDeliveryState::Cancelled { reason } => format!("Cancelled · {reason}"),
                    _ => format!("Resolved · {action_summary}"),
                };
                let seq_detail = match &delivery {
                    RequestDeliveryState::Acknowledged {
                        receipt_seq: Some(seq),
                        ..
                    } => Some(format!("Owner receipt seq {seq}")),
                    _ => None,
                };
                return v_flex()
                    .id(SharedString::from(format!(
                        "approval-receipt-{msg_ix}-{part_ix}"
                    )))
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .py_0p5()
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Icon::new(app_icon_name(AppIcon::Check))
                                            .xsmall()
                                            .text_color(theme.muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(summary_text),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "approval-receipt-details-{msg_ix}-{part_ix}"
                                )))
                                .ghost()
                                .xsmall()
                                .icon(if is_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .label(if is_expanded { "Hide" } else { "Details" })
                                .on_click(move |_, _, cx| {
                                    let k = toggle_key.clone();
                                    ctrl_toggle
                                        .update(cx, |ctrl, cx| ctrl.toggle_part_expanded(&k, cx));
                                }),
                            ),
                    )
                    .when(is_expanded, |el| {
                        el.child(
                            v_flex()
                                .ml_4()
                                .px_3()
                                .py_2()
                                .gap_0p5()
                                .rounded(px(d.radius_sm_px))
                                .bg(theme.secondary)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("Action: {action_summary}"))
                                .when_some(seq_detail, |col, s| col.child(s)),
                        )
                    })
                    .into_any_element();
            }

            let ctrl_allow = controller.clone();
            let ctrl_deny = controller.clone();
            let key_a = thread_key.clone();
            let key_d = thread_key.clone();
            let run_a = part_run_id
                .clone()
                .or_else(|| active_run_id.cloned())
                .unwrap_or_else(|| RunId::new(""));
            let run_d = run_a.clone();
            let req_a: RequestId = request_id.clone();
            let req_d: RequestId = request_id.clone();
            let is_submitting = delivery.is_submitting();
            let retry_info = match &delivery {
                RequestDeliveryState::RetryableFailure {
                    attempted_value,
                    error,
                    ..
                } => Some((attempted_value.clone(), error.clone())),
                _ => None,
            };
            let state_label = match &delivery {
                RequestDeliveryState::Submitting { .. } => "Sending…",
                RequestDeliveryState::RetryableFailure { .. } => "Not confirmed",
                _ => "Action required",
            };
            v_flex()
                .id(SharedString::from(format!(
                    "approval-pending-{msg_ix}-{part_ix}"
                )))
                .my_1()
                .p(px(d.decision_pad_px))
                .gap(px(d.control_gap_px))
                .rounded(px(d.radius_lg_px))
                .border_1()
                .border_color(if retry_info.is_some() {
                    theme.danger.opacity(0.6)
                } else {
                    theme.border
                })
                .bg(theme.secondary)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(div().text_sm().font_semibold().child("Approval requested"))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(if retry_info.is_some() {
                                            theme.danger
                                        } else {
                                            theme.warning
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(if retry_info.is_some() {
                                            theme.danger
                                        } else {
                                            theme.warning
                                        })
                                        .child(state_label),
                                ),
                        ),
                )
                .child(div().text_sm().child(action_summary.clone()))
                .when_some(retry_info, |el, (attempted, err)| {
                    let k_retry = key_a.clone();
                    let r_retry = run_a.clone();
                    let q_retry = req_a.clone();
                    let c_retry = controller.clone();
                    el.child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child(err),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "approval-retry-{msg_ix}-{part_ix}"
                                )))
                                .xsmall()
                                .outline()
                                .label("Retry")
                                .on_click(move |_, _, cx| {
                                    let (k, r, q, dec) = (
                                        k_retry.clone(),
                                        r_retry.clone(),
                                        q_retry.clone(),
                                        attempted.clone(),
                                    );
                                    c_retry.update(cx, |ctrl, cx| {
                                        let _ = ctrl.respond_to_approval(&k, &r, &q, &dec, cx);
                                    });
                                }),
                            ),
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!("approve-{msg_ix}-{part_ix}")))
                                .primary()
                                .small()
                                .disabled(is_submitting)
                                .label(if is_submitting {
                                    "Sending…"
                                } else {
                                    "Approve"
                                })
                                .on_click(move |_, _, cx| {
                                    let (k, r, q) = (key_a.clone(), run_a.clone(), req_a.clone());
                                    ctrl_allow.update(cx, |ctrl, cx| {
                                        let _ = ctrl.respond_to_approval(&k, &r, &q, "allow", cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("deny-{msg_ix}-{part_ix}")))
                                .outline()
                                .small()
                                .disabled(is_submitting)
                                .label("Decline")
                                .on_click(move |_, _, cx| {
                                    let (k, r, q) = (key_d.clone(), run_d.clone(), req_d.clone());
                                    ctrl_deny.update(cx, |ctrl, cx| {
                                        let _ = ctrl.respond_to_approval(&k, &r, &q, "deny", cx);
                                    });
                                }),
                        ),
                )
                .into_any_element()
        }

        MessagePart::SubagentActivity {
            agent_name,
            status,
            summary,
            ..
        } => h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .items_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(IconName::Bot).xsmall())
            .child(
                div()
                    .font_medium()
                    .text_color(theme.foreground)
                    .child(format!("{agent_name} · {status}")),
            )
            .child(div().truncate().child(summary.clone()))
            .into_any_element(),

        MessagePart::Attachment {
            name, mime_type, ..
        } => h_flex()
            .gap_1p5()
            .items_center()
            .child(
                Tag::secondary()
                    .xsmall()
                    .child(format!("{name} ({mime_type})")),
            )
            .into_any_element(),

        MessagePart::ErrorNotice { code, message, .. } => Alert::error(
            SharedString::from(format!("err-{msg_ix}-{part_ix}")),
            message.clone(),
        )
        .title(code.clone())
        .into_any_element(),

        // Quiet single-line placeholder for unavailable future components (Details on demand, `F03`)
        MessagePart::Unknown(unknown) => {
            let ctrl_raw = controller.clone();
            let toggle_key = part_key;
            let (human_title, obj_name) = human_unknown_part_summary(unknown);
            let raw_pretty = serde_json::to_string_pretty(&unknown.payload).unwrap_or_default();
            let label = match obj_name {
                Some(name) => format!("{human_title} · {name}"),
                None => human_title,
            };
            v_flex()
                .id(SharedString::from(format!(
                    "unknown-part-{msg_ix}-{part_ix}"
                )))
                .py_1()
                .gap_1()
                .border_b_1()
                .border_color(theme.border)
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
                                .child(
                                    Icon::new(IconName::Box)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(label),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "unknown-inspect-{msg_ix}-{part_ix}"
                            )))
                            .ghost()
                            .xsmall()
                            .label(if is_expanded { "Hide" } else { "Details" })
                            .on_click(move |_, _, cx| {
                                let k = toggle_key.clone();
                                ctrl_raw.update(cx, |ctrl, cx| ctrl.toggle_part_expanded(&k, cx));
                            }),
                        ),
                )
                .when(is_expanded, |el| {
                    el.child(
                        v_flex()
                            .ml_4()
                            .px_3()
                            .py_2()
                            .gap_1()
                            .rounded(px(d.radius_sm_px))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "Type: {} (v{})",
                                unknown.kind, unknown.schema_version
                            ))
                            .when_some(unknown.resource_ref.as_ref(), |box_el, res| {
                                box_el.child(format!("Resource: {res}"))
                            })
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.foreground)
                                    .child(raw_pretty),
                            ),
                    )
                })
                .into_any_element()
        }
    }
}
