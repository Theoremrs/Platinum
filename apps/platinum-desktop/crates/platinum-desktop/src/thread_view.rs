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
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px, rems,
};
use platinum_core::ids::{EnvironmentId, RequestId, ScopedThreadKey};
use platinum_core::onboarding::{HelperOwnership, IntakeStartingChoice};
use platinum_core::sources::LocalDiscoveryPreview;
use platinum_core::stream::{
    BeliefChangePart, ContextManifestPart, MessagePart, MessageRole, RecordChangeProposalPart,
    RequestDeliveryState, RunPhase, ThreadMessage, UnknownRichPart,
};
use platinum_theorem::auth::AuthFlowState;
use platinum_theorem::chat_client::DecisionChoice;
use platinum_theorem::memory::{BeliefAssessmentView, ForkCompareResponse};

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
                                    .outline()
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
                                        .border_color(theme.border)
                                        .bg(theme.secondary)
                                        .hover(|s| s.bg(theme.list_hover))
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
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
                                        .when_some(
                                            active_phase_indicator(t.run_phase, cx),
                                            |row, indicator| row.child(indicator),
                                        )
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
                                                .when_some(
                                                    active_phase_indicator(t.run_phase, cx),
                                                    |row, indicator| row.child(indicator),
                                                ),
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
        let starting_choice = rec.starting_choice;
        let processing_mode = rec.default_processing_mode;
        let last_preview = ctrl.sources.last_preview.clone();
        let auth_state = ctrl.auth_state.clone();
        let url_input = self.onboard_url_input.clone();
        let ctrl_signin = self.controller.clone();
        let ctrl_cancel = self.controller.clone();
        let ctrl_ready = self.controller.clone();
        let ctrl_finish = self.controller.clone();
        let ctrl_sources = self.controller.clone();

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
                    .child(render_onboarding_sources_section(
                        starting_choice,
                        processing_mode.wire_name(),
                        last_preview,
                        ctrl_sources,
                        cx,
                    ))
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
        let diff_open = ctrl.diff_panel_open;

        // T3-style quiet changed-files summary strip (shown above composer when diffs exist and diff pane is closed).
        let (changed_file_count, total_adds, total_dels) = {
            let mut files = std::collections::BTreeSet::new();
            let mut adds = 0usize;
            let mut dels = 0usize;
            for group in ctrl.repo_diffs.values() {
                for hunk in &group.hunks {
                    files.insert(format!("{}:{}", group.label, hunk.path));
                    for line in hunk
                        .patch
                        .lines()
                        .skip_while(|l| !l.starts_with("@@"))
                        .skip(1)
                    {
                        if line.starts_with('+') {
                            adds += 1;
                        } else if line.starts_with('-') {
                            dels += 1;
                        }
                    }
                }
            }
            (files.len(), adds, dels)
        };

        let active_belief = ctrl.active_belief_explanation.clone();
        let active_fork_cmp = ctrl.active_fork_comparison.clone();
        let ctrl_inspector = self.controller.clone();
        let ctrl_rows = self.controller.clone();
        let ctrl_find_prev = self.controller.clone();
        let ctrl_find_next = self.controller.clone();
        let ctrl_find_close = self.controller.clone();
        let ctrl_jump_latest = self.controller.clone();
        let ctrl_open_diff = self.controller.clone();
        let scroller_latest = self.scroller.clone();
        let msg_count_latest = messages.len();
        let key_retry_send = thread_key.clone();
        let key_for_rows = thread_key;

        v_flex()
            .id("platinum-thread-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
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
            .when(changed_file_count > 0 && !diff_open, |el| {
                el.child(
                    div()
                        .w_full()
                        .px(px(d.page_inset_x_px))
                        .pb_1()
                        .child(
                            h_flex()
                                .w_full()
                                .max_w(rems(48.0))
                                .mx_auto()
                                .px_3()
                                .py_1p5()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .rounded(px(d.radius_lg_px))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.secondary)
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .text_xs()
                                        .child(
                                            div()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child(format!(
                                                    "{changed_file_count} changed {}",
                                                    if changed_file_count == 1 {
                                                        "file"
                                                    } else {
                                                        "files"
                                                    }
                                                )),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_color(theme.success)
                                                .child(format!("+{total_adds}")),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_color(theme.danger)
                                                .child(format!("-{total_dels}")),
                                        ),
                                )
                                .child(
                                    Button::new("platinum-thread-open-diff")
                                        .xsmall()
                                        .outline()
                                        .icon(app_icon_name(AppIcon::Review))
                                        .label("Open diff")
                                        .on_click(move |_, _, cx| {
                                            ctrl_open_diff.update(cx, |ctrl, cx| {
                                                ctrl.diff_panel_open = true;
                                                ctrl.refresh_repo_diffs_async(cx);
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                )
            })
            .when(active_belief.is_some() || active_fork_cmp.is_some(), |el| {
                el.child(render_belief_inspector_panel(
                    active_belief.as_ref(),
                    active_fork_cmp.as_ref(),
                    ctrl_inspector.clone(),
                    cx,
                ))
            })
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

/// Show a calm T3-style dot + label indicator ONLY when a run is actively working,
/// waiting for user input, or failed — never clutter completed/idle rows or stack
/// outlined badge walls.
fn active_phase_indicator(phase: RunPhase, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    let (dot_color, label) = match phase {
        RunPhase::Accepted | RunPhase::ProviderActive | RunPhase::SettlementPending => {
            (theme.info, "Working")
        }
        RunPhase::WaitingForUser => (theme.warning, "Needs input"),
        RunPhase::Failed => (theme.danger, "Failed"),
        RunPhase::Interrupted => (theme.warning, "Interrupted"),
        _ => return None,
    };
    Some(
        h_flex()
            .flex_shrink_0()
            .gap_1p5()
            .items_center()
            .child(div().size(px(6.0)).rounded_full().bg(dot_color))
            .child(div().text_xs().text_color(dot_color).child(label))
            .into_any_element(),
    )
}

fn render_message_row(
    ix: usize,
    message: &ThreadMessage,
    thread_key: &ScopedThreadKey,
    expanded_parts: &std::collections::BTreeSet<String>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_user = message.role == MessageRole::User;

    let id = SharedString::from(format!("msg-{ix}-{}", message.message_id.as_str()));
    let parts_els = message.parts.iter().enumerate().map(|(part_ix, part)| {
        render_message_part(
            ix,
            part_ix,
            part,
            thread_key,
            expanded_parts,
            controller,
            cx,
        )
    });

    if is_user {
        // T3 Code oracle: right-aligned soft rounded user bubble with zero hard border or left rail.
        return div()
            .w_full()
            .pb_4()
            .child(
                h_flex()
                    .w_full()
                    .max_w(rems(48.0))
                    .mx_auto()
                    .justify_end()
                    .child(
                        v_flex()
                            .id(id)
                            .max_w(rems(36.0))
                            .px_4()
                            .py_2p5()
                            .gap_1p5()
                            .rounded_xl()
                            .bg(theme.secondary)
                            .children(parts_els),
                    ),
            )
            .into_any_element();
    }

    div()
        .w_full()
        .pb_5()
        .child(
            v_flex()
                .id(id)
                .w_full()
                .max_w(rems(48.0))
                .mx_auto()
                .px_1()
                .gap_2()
                .children(parts_els),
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

/// How a resolved approval's recorded outcome reads.
fn approval_decision(outcome: &str) -> &str {
    match outcome {
        "approved" | "allow" => "Approved",
        "denied" | "deny" => "Declined",
        other => other,
    }
}

/// Every line a resolved decision's Details disclosure shows, complete: what was asked, how it
/// ended (the answer or decision, or why it expired or was cancelled), and the owner's receipt
/// when there is one. The one-line receipt above it may truncate; these never do.
fn resolved_detail_lines(
    asked: String,
    delivery: &RequestDeliveryState,
    decided: impl FnOnce(&str) -> String,
) -> Vec<String> {
    let mut lines = vec![asked];
    match delivery {
        RequestDeliveryState::Acknowledged {
            outcome,
            receipt_seq,
        } => {
            lines.push(decided(outcome));
            if let Some(seq) = receipt_seq {
                lines.push(format!("Owner receipt seq {seq}"));
            }
        }
        RequestDeliveryState::Expired { reason } => lines.push(format!("Expired: {reason}")),
        RequestDeliveryState::Cancelled { reason } => lines.push(format!("Cancelled: {reason}")),
        _ => {}
    }
    lines
}

/// The Details disclosure of a resolved decision: each line wraps, and is a label whose
/// accessible name is the whole line.
fn render_resolved_details(lines: Vec<String>, radius_px: f32, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .ml_4()
        .px_3()
        .py_2()
        .gap_0p5()
        .rounded(px(radius_px))
        .bg(theme.secondary)
        .text_xs()
        .text_color(theme.muted_foreground)
        .children(lines.into_iter().enumerate().map(|(n, line)| {
            div()
                .id(SharedString::from(format!("decision-detail-{n}")))
                .role(Role::Label)
                .aria_label(line.clone())
                .child(line)
                .test_support()
        }))
}

fn render_message_part(
    msg_ix: usize,
    part_ix: usize,
    part: &MessagePart,
    thread_key: &ScopedThreadKey,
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
            .rounded(px(d.radius_lg_px))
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
                let detail_lines =
                    resolved_detail_lines(format!("Question: {prompt}"), &delivery, |outcome| {
                        format!("Answer: {outcome}")
                    });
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
                        el.child(render_resolved_details(detail_lines, d.radius_sm_px, cx))
                    })
                    .into_any_element();
            }

            let key_q = thread_key.clone();
            let req_q = request_id.clone();
            let ctrl_q = controller.clone();
            let is_submitting = delivery.is_submitting();
            let retry_info = match &delivery {
                RequestDeliveryState::RetryableFailure { error, .. } => Some(error.clone()),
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
                                .child(div().size(px(6.0)).rounded_full().bg(
                                    if retry_info.is_some() {
                                        theme.danger
                                    } else {
                                        theme.primary
                                    },
                                ))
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
                .when_some(retry_info, |el, err| {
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
                                    let (k, r) = (k_retry.clone(), r_retry.clone());
                                    c_retry.update(cx, |ctrl, cx| {
                                        let _ = ctrl.retry_decision(&k, &r, cx);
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
                                    if *submitted_value == opt.option_id
                            );
                            let option_id = opt.option_id.clone();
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
                                format!("{} (Sending…)", opt.name)
                            } else {
                                opt.name.clone()
                            })
                            .on_click(move |_, _, cx| {
                                let (k, r) = (k.clone(), r.clone());
                                let choice = DecisionChoice::Option(option_id.clone());
                                c.update(cx, |ctrl, cx| {
                                    let _ = ctrl.submit_decision(&k, &r, choice, cx);
                                });
                            })
                        })),
                )
                .into_any_element()
        }

        MessagePart::Approval {
            request_id,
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
                        format!("{} · {action_summary}", approval_decision(outcome))
                    }
                    RequestDeliveryState::Expired { reason } => format!("Expired · {reason}"),
                    RequestDeliveryState::Cancelled { reason } => format!("Cancelled · {reason}"),
                    _ => format!("Resolved · {action_summary}"),
                };
                let detail_lines = resolved_detail_lines(
                    format!("Action: {action_summary}"),
                    &delivery,
                    |outcome| format!("Decision: {}", approval_decision(outcome)),
                );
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
                        el.child(render_resolved_details(detail_lines, d.radius_sm_px, cx))
                    })
                    .into_any_element();
            }

            let ctrl_allow = controller.clone();
            let ctrl_deny = controller.clone();
            let key_a = thread_key.clone();
            let key_d = thread_key.clone();
            let req_a: RequestId = request_id.clone();
            let req_d: RequestId = request_id.clone();
            let is_submitting = delivery.is_submitting();
            let retry_info = match &delivery {
                RequestDeliveryState::RetryableFailure { error, .. } => Some(error.clone()),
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
                                .child(div().size(px(6.0)).rounded_full().bg(
                                    if retry_info.is_some() {
                                        theme.danger
                                    } else {
                                        theme.warning
                                    },
                                ))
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
                .when_some(retry_info, |el, err| {
                    let k_retry = key_a.clone();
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
                                    let (k, q) = (k_retry.clone(), q_retry.clone());
                                    c_retry.update(cx, |ctrl, cx| {
                                        let _ = ctrl.retry_decision(&k, &q, cx);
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
                                    let (k, q) = (key_a.clone(), req_a.clone());
                                    ctrl_allow.update(cx, |ctrl, cx| {
                                        let _ =
                                            ctrl.submit_decision(&k, &q, DecisionChoice::Allow, cx);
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
                                    let (k, q) = (key_d.clone(), req_d.clone());
                                    ctrl_deny.update(cx, |ctrl, cx| {
                                        let _ = ctrl.submit_decision(
                                            &k,
                                            &q,
                                            DecisionChoice::Reject,
                                            cx,
                                        );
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

        MessagePart::ContextManifest(manifest) => {
            render_context_manifest_part(manifest, msg_ix, part_ix, cx).into_any_element()
        }

        MessagePart::RecordChangeProposal(proposal) => {
            render_record_change_proposal_part(proposal, msg_ix, part_ix, cx).into_any_element()
        }

        MessagePart::BeliefChange(belief) => {
            render_belief_change_part(belief, msg_ix, part_ix, controller.clone(), cx)
                .into_any_element()
        }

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

fn render_onboarding_sources_section(
    selected: Option<IntakeStartingChoice>,
    processing_mode_label: &str,
    last_preview: Option<LocalDiscoveryPreview>,
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let choices = [
        (
            "platinum-onboard-choice-coding",
            IntakeStartingChoice::CodingHistory,
            "Selected coding tools & sessions only; withholds general life profile.",
        ),
        (
            "platinum-onboard-choice-full",
            IntakeStartingChoice::FullHistory,
            "Selected coding, general chat archives, and personal sources after review.",
        ),
        (
            "platinum-onboard-choice-fresh",
            IntakeStartingChoice::StartFresh,
            "No historical collection now; Sources stays available in Settings.",
        ),
    ];

    v_flex()
        .id("platinum-onboard-sources")
        .test_support()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .text_sm()
                .font_semibold()
                .child("Sources · Choose how to begin"),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "Storage & processing: {processing_mode_label} (local owner store; no silent remote fallback, no automatic machine scan)."
                )),
        )
        .child(h_flex().gap_2().flex_wrap().children(choices.into_iter().map(
            |(id, choice, desc)| {
                let c = controller.clone();
                let is_active = selected == Some(choice);
                Button::new(id)
                    .xsmall()
                    .when(is_active, |b| b.primary())
                    .when(!is_active, |b| b.outline())
                    .label(choice.title())
                    .tooltip(desc)
                    .on_click(move |_, _, cx| {
                        c.update(cx, |ctrl, cx| {
                            let _ = ctrl.choose_onboarding_starting_intake(choice, cx);
                        });
                    })
            },
        )))
        .when_some(last_preview, |el, preview| {
            let root_count = preview.roots.len();
            let warning_count = preview.mixed_content_warnings.len();
            el.child(
                v_flex()
                    .id("platinum-onboard-preview-summary")
                    .test_support()
                    .p_2()
                    .gap_1()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .text_xs()
                    .child(format!(
                        "Local preview: {root_count} opted-in root(s) · Storage: {} · Remote processing: {}",
                        preview.storage_location,
                        if preview.remote_processing_disclosed {
                            "explicitly enabled"
                        } else {
                            "off (local-only)"
                        }
                    ))
                    .when(warning_count > 0, |w| {
                        w.child(
                            div()
                                .text_color(theme.warning)
                                .child(format!(
                                    "{warning_count} mixed personal item(s) flagged for exclusion; general life profile withheld."
                                )),
                        )
                    }),
            )
        })
}

fn render_context_manifest_part(
    manifest: &ContextManifestPart,
    msg_ix: usize,
    part_ix: usize,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let mode_tag = if manifest.incognito {
        "Incognito (empty personal context)".to_string()
    } else if let Some(ref fork_id) = manifest.memory_fork_id {
        format!("Fork: {fork_id}")
    } else {
        format!("{} record(s) admitted", manifest.admitted_record_refs.len())
    };
    h_flex()
        .id(SharedString::from(format!(
            "context-manifest-part-{msg_ix}-{part_ix}"
        )))
        .test_support()
        .px_2()
        .py_1()
        .gap_2()
        .items_center()
        .rounded_sm()
        .bg(theme.secondary)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Tag::secondary().xsmall().child("Context Manifest"))
        .child(div().text_color(theme.foreground).child(mode_tag))
        .when(!manifest.pending_analyses.is_empty(), |el| {
            el.child(div().child(format!(
                "Pending: {}",
                manifest.pending_analyses.join(", ")
            )))
        })
}

fn render_record_change_proposal_part(
    proposal: &RecordChangeProposalPart,
    msg_ix: usize,
    part_ix: usize,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let badge = if proposal.outcome.is_some() {
        "Record Change Outcome"
    } else {
        "Record Change Proposal"
    };
    v_flex()
        .id(SharedString::from(format!(
            "record-change-proposal-part-{msg_ix}-{part_ix}"
        )))
        .test_support()
        .p_2()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(Tag::secondary().xsmall().child(badge))
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(proposal.summary.clone()),
                ),
        )
        .when(!proposal.stale_draft_ids.is_empty(), |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(format!(
                        "Stale draft notice: {} draft(s) need review ({})",
                        proposal.stale_draft_ids.len(),
                        proposal.stale_draft_ids.join(", ")
                    )),
            )
        })
}

fn render_belief_change_part(
    belief: &BeliefChangePart,
    msg_ix: usize,
    part_ix: usize,
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let issue_explain = belief.issue_key.clone();
    let issue_fork = belief.issue_key.clone();
    let ctrl_explain = controller.clone();
    let ctrl_fork = controller;

    v_flex()
        .id(SharedString::from(format!(
            "belief-change-part-{msg_ix}-{part_ix}"
        )))
        .test_support()
        .p_2()
        .gap_1p5()
        .rounded_md()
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
                        .child(Tag::secondary().xsmall().child(belief.category.label()))
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(theme.foreground)
                                .child(belief.summary.clone()),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new(SharedString::from(format!(
                                "belief-explain-{msg_ix}-{part_ix}"
                            )))
                            .xsmall()
                            .outline()
                            .label("Explain belief")
                            .on_click(move |_, _, cx| {
                                let key = issue_explain.clone();
                                ctrl_explain.update(cx, |ctrl, cx| {
                                    let _ = ctrl.inspect_belief(&key, cx);
                                });
                            }),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "belief-try-without-{msg_ix}-{part_ix}"
                            )))
                            .xsmall()
                            .ghost()
                            .label("Try without")
                            .on_click(move |_, _, cx| {
                                let key = issue_fork.clone();
                                ctrl_fork.update(cx, |ctrl, cx| {
                                    let _ = ctrl.try_without_fork(
                                        format!("Without {key}"),
                                        vec![key],
                                        cx,
                                    );
                                });
                            }),
                        ),
                ),
        )
        .when(!belief.stale_draft_ids.is_empty(), |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(format!(
                        "{} unsent draft(s) marked stale ({})",
                        belief.stale_draft_ids.len(),
                        belief.stale_draft_ids.join(", ")
                    )),
            )
        })
}

fn render_belief_inspector_panel(
    belief: Option<&BeliefAssessmentView>,
    fork_cmp: Option<&ForkCompareResponse>,
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let ctrl_close = controller.clone();
    v_flex()
        .id("platinum-belief-inspector")
        .test_support()
        .mx_4()
        .my_2()
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.primary)
        .bg(theme.secondary)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("Belief Inspector · What I think / Why / Try without"),
                )
                .child(
                    Button::new("platinum-belief-inspector-close")
                        .xsmall()
                        .ghost()
                        .label("Close")
                        .on_click(move |_, _, cx| {
                            ctrl_close.update(cx, |ctrl, cx| {
                                ctrl.close_belief_inspector(cx);
                            });
                        }),
                ),
        )
        .when_some(belief.cloned(), |el, b| {
            el.child(
                v_flex()
                    .gap_0p5()
                    .text_xs()
                    .child(format!(
                        "What I think: {} = {} ({})",
                        b.predicate, b.display_value, b.epistemic_badge
                    ))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "Why: {} · {} independent source(s) · Last changed {}",
                                b.strength.summary,
                                b.strength.independent_sources,
                                b.dates.last_changed_at
                            )),
                    ),
            )
        })
        .when_some(fork_cmp.cloned(), |el, cmp| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Try without ({}, {}): {} lost support, {} retained independent support, {} stable.",
                        cmp.fork_id,
                        cmp.isolation_mode,
                        cmp.lost_all_support.len(),
                        cmp.retained_independent_support.len(),
                        cmp.stable_count
                    )),
            )
        })
}
