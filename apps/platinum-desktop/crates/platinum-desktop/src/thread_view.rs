use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _,
};
use platinum_core::ids::{RequestId, RunId, ScopedThreadKey};
use platinum_core::onboarding::HelperOwnership;
use platinum_core::stream::{MessagePart, MessageRole, RunPhase, ThreadMessage};

use crate::composer::ComposerView;
use crate::controller::{ActiveSurface, DesktopController};

/// Center workspace view switching cleanly between Home, Onboarding, and the
/// active Thread transcript + Composer (`MessageScroller` + `TextView`).
pub struct ThreadWorkspaceView {
    controller: Entity<DesktopController>,
    composer: Entity<ComposerView>,
    scroller: Entity<MessageScrollerState>,
    last_message_count: usize,
    _subscription: Subscription,
}

impl ThreadWorkspaceView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| ComposerView::new(controller.clone(), window, cx));
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));

        let subscription = cx.observe(&controller, |this, ctrl, cx| {
            let count = ctrl
                .read(cx)
                .active_thread_record()
                .map_or(0, |t| t.messages.len());
            if count != this.last_message_count {
                this.last_message_count = count;
                this.scroller.update(cx, |state, cx| {
                    state.reset(count, cx);
                });
            }
            cx.notify();
        });

        Self {
            controller,
            composer,
            scroller,
            last_message_count: 0,
            _subscription: subscription,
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
            ActiveSurface::Settings => div().into_any_element(),
        }
    }
}

impl ThreadWorkspaceView {
    fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let env_count = ctrl.environments.len();
        let thread_count = ctrl.catalog.all_threads().count();
        let repo_count = ctrl.workspace_repos.len();
        let onboarding_done = ctrl.onboarding.record().completed;
        let unknown_panels = ctrl.unknown_panels();
        let last_error = ctrl.last_error.clone();

        let ctrl_new = self.controller.clone();
        let ctrl_settings = self.controller.clone();
        let ctrl_onboard = self.controller.clone();
        let ctrl_term = self.controller.clone();

        v_flex()
            .id("platinum-home")
            .size_full()
            .min_w_0()
            .min_h_0()
            .p_6()
            .gap_4()
            .overflow_y_scroll()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xl().font_semibold().child("Platinum Desktop"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Browser-free native Theorem workbench on GPUI Kit 0.12.0"),
                    ),
            )
            .when_some(last_error, |el, err| {
                el.child(Alert::error("platinum-home-error", err).title("Connection notice"))
            })
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("platinum-home-new-thread")
                            .primary()
                            .icon(IconName::Plus)
                            .label("New thread")
                            .on_click(move |_, _, cx| {
                                ctrl_new.update(cx, |ctrl, cx| {
                                    if let Err(err) = ctrl.create_thread(None, cx) {
                                        ctrl.last_error = Some(err.to_string());
                                        cx.notify();
                                    }
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-home-open-settings")
                            .outline()
                            .icon(IconName::Settings)
                            .label("Settings & Appearance")
                            .on_click(move |_, _, cx| {
                                ctrl_settings.update(cx, |ctrl, cx| {
                                    ctrl.active_surface = ActiveSurface::Settings;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-home-open-terminal")
                            .outline()
                            .icon(IconName::SquareTerminal)
                            .label("Open Terminal")
                            .on_click(move |_, _, cx| {
                                ctrl_term.update(cx, |ctrl, cx| {
                                    if ctrl.active_terminal.is_some() {
                                        let _ = ctrl.reattach_terminal_pane(cx);
                                    } else {
                                        let cwd = ctrl
                                            .workspace_repos
                                            .first()
                                            .map(|r| r.path.clone())
                                            .unwrap_or_else(|| ctrl.profile_dir().to_path_buf());
                                        let _ = ctrl.open_terminal(cwd, 24, 80, cx);
                                    }
                                });
                            }),
                    )
                    .when(!onboarding_done, |el| {
                        el.child(
                            Button::new("platinum-home-resume-onboarding")
                                .outline()
                                .icon(IconName::Sparkles)
                                .label("Resume setup")
                                .on_click(move |_, _, cx| {
                                    ctrl_onboard.update(cx, |ctrl, cx| {
                                        ctrl.active_surface = ActiveSurface::Onboarding;
                                        cx.notify();
                                    });
                                }),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(summary_card("Environments", format!("{env_count} connected"), cx))
                    .child(summary_card("Threads", format!("{thread_count} loaded"), cx))
                    .child(summary_card("Repositories", format!("{repo_count} tracked"), cx))
                    .child(summary_card(
                        "Setup",
                        if onboarding_done {
                            "Complete".to_string()
                        } else {
                            "Pending".to_string()
                        },
                        cx,
                    )),
            )
            .when(!unknown_panels.is_empty(), |el| {
                el.child(
                    v_flex()
                        .id("platinum-unknown-panels")
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .child("Unavailable Preserved Panels"),
                        )
                        .children(unknown_panels.into_iter().map(|panel| {
                            let unavailable = ctrl.panels.is_panel_unavailable(&panel.id);
                            v_flex()
                                .p_3()
                                .gap_1()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.secondary)
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .child(format!("{} ({})", panel.id, panel.kind)),
                                        )
                                        .child(if unavailable {
                                            Tag::warning().xsmall().child("Unavailable")
                                        } else {
                                            Tag::success().xsmall().child("Provider active")
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "Revision {} preserved verbatim until panel provider returns.",
                                            panel.revision
                                        )),
                                )
                        })),
                )
            })
    }

    fn render_onboarding(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let rec = ctrl.onboarding.record();
        let step = rec.current_step;
        let ownership = rec.server_ownership;
        let ctrl_ready = self.controller.clone();
        let ctrl_finish = self.controller.clone();

        v_flex()
            .id("platinum-onboarding")
            .size_full()
            .p_6()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .text_xl()
                    .font_semibold()
                    .child("Set up Platinum Desktop"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Current step: {step:?} • Helper ownership: {ownership:?}"
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("platinum-onboard-provider-ready")
                            .outline()
                            .label("Verify Theorem provider")
                            .on_click(move |_, _, cx| {
                                ctrl_ready.update(cx, |ctrl, cx| {
                                    let _ = ctrl.onboarding.mark_provider_ready();
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("platinum-onboard-complete")
                            .primary()
                            .icon(IconName::Check)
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
            )
    }

    fn render_thread(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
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
        let last_error = ctrl.last_error.clone();
        let last_notice = ctrl.last_notice.clone();
        let unknown_panels = ctrl.unknown_panels();

        let ctrl_pin = self.controller.clone();
        let ctrl_arch = self.controller.clone();
        let ctrl_export = self.controller.clone();
        let ctrl_approve = self.controller.clone();
        let key_pin = thread_key.clone();
        let key_arch = thread_key.clone();
        let key_export = thread_key.clone();
        let key_for_rows = thread_key;

        v_flex()
            .id("platinum-thread-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .truncate()
                                    .child(thread.title.clone()),
                            )
                            .child(phase_tag(thread.run_phase)),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("platinum-thread-pin")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Pin)
                                    .label(if thread.pinned { "Unpin" } else { "Pin" })
                                    .on_click(move |_, _, cx| {
                                        let key = key_pin.clone();
                                        ctrl_pin.update(cx, |ctrl, cx| {
                                            ctrl.toggle_thread_pinned(&key, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-thread-archive")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Archive)
                                    .label(if thread.archived { "Unarchive" } else { "Archive" })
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
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Download)
                                    .label("Export")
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
                                                ctrl.last_notice =
                                                    Some(format!("Exported to {}", path.display()));
                                            }
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            .when_some(last_error, |el, err| {
                el.child(
                    div()
                        .px_4()
                        .pt_2()
                        .child(Alert::error("platinum-thread-error", err)),
                )
            })
            .when_some(last_notice, |el, note| {
                el.child(
                    div()
                        .px_4()
                        .pt_2()
                        .child(Alert::info("platinum-thread-notice", note)),
                )
            })
            .when(!unknown_panels.is_empty(), |el| {
                el.child(div().px_4().pt_2().child(Alert::warning(
                    "platinum-unknown-panel-banner",
                    format!(
                        "{} preserved panel(s) require an unavailable provider and remain preserved.",
                        unknown_panels.len()
                    ),
                )))
            })
            .child(
                div().flex_1().min_h_0().px_4().py_2().child(
                    MessageScroller::new(
                        "platinum-thread-messages",
                        self.scroller.clone(),
                        move |ix, _window, cx| {
                            let Some(message) = messages.get(ix) else {
                                return div().into_any_element();
                            };
                            render_message_card(
                                ix,
                                message,
                                &key_for_rows,
                                active_run_id.as_ref(),
                                &ctrl_approve,
                                cx,
                            )
                        },
                    ),
                ),
            )
            .child(self.composer.clone())
            .into_any_element()
    }
}

fn summary_card(label: &str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .p_3()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label.to_string()),
        )
        .child(div().text_sm().font_semibold().child(value))
}

fn phase_tag(phase: RunPhase) -> Tag {
    match phase {
        RunPhase::Idle => Tag::secondary().xsmall().child("Idle"),
        RunPhase::Accepted => Tag::info().xsmall().child("Accepted"),
        RunPhase::ProviderActive => Tag::info().xsmall().child("Streaming"),
        RunPhase::WaitingForUser => Tag::warning().xsmall().child("Waiting for user"),
        RunPhase::ProviderFinished => Tag::info().xsmall().child("Settling"),
        RunPhase::SettlementPending => Tag::info().xsmall().child("Settlement pending"),
        RunPhase::Completed => Tag::success().xsmall().child("Completed"),
        RunPhase::Cancelled => Tag::secondary().xsmall().child("Cancelled"),
        RunPhase::Interrupted => Tag::warning().xsmall().child("Interrupted"),
        RunPhase::Failed => Tag::danger().xsmall().child("Failed"),
        RunPhase::UnknownOutcome => Tag::warning().xsmall().child("Unknown outcome"),
    }
}

fn render_message_card(
    ix: usize,
    message: &ThreadMessage,
    thread_key: &ScopedThreadKey,
    active_run_id: Option<&RunId>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (role_label, is_user) = match message.role {
        MessageRole::User => ("You", true),
        MessageRole::Assistant => ("Theorem", false),
        MessageRole::System => ("System", false),
    };

    v_flex()
        .id(SharedString::from(format!(
            "msg-{ix}-{}",
            message.message_id.as_str()
        )))
        .w_full()
        .mb_3()
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .when(is_user, |el| el.bg(theme.secondary))
        .when(!is_user, |el| el.bg(theme.background))
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Icon::new(if is_user {
                                IconName::MessageSquare
                            } else {
                                IconName::Bot
                            })
                            .xsmall(),
                        )
                        .child(div().text_xs().font_semibold().child(role_label)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(message.message_id.as_str().to_string()),
                ),
        )
        .children(message.parts.iter().enumerate().map(|(part_ix, part)| {
            render_message_part(ix, part_ix, part, thread_key, active_run_id, controller, cx)
        }))
        .into_any_element()
}

fn render_message_part(
    msg_ix: usize,
    part_ix: usize,
    part: &MessagePart,
    thread_key: &ScopedThreadKey,
    active_run_id: Option<&RunId>,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    match part {
        MessagePart::Text { text, .. } => TextView::markdown(
            SharedString::from(format!("md-{msg_ix}-{part_ix}")),
            text.clone(),
        )
        .into_any_element(),
        MessagePart::Reasoning { summary, text, .. } => v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .bg(theme.muted)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(format!("Reasoning: {summary}")),
            )
            .child(div().text_xs().child(text.clone()))
            .into_any_element(),
        MessagePart::ToolActivity {
            tool_name,
            status,
            detail,
            ..
        } => v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .child(format!("Tool: {tool_name}")),
                    )
                    .child(Tag::info().xsmall().child(status.clone())),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail.clone()),
            )
            .into_any_element(),
        MessagePart::CommandActivity {
            command,
            exit_code,
            output_preview,
            ..
        } => v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xs().font_semibold().child(command.clone()))
                    .when_some(*exit_code, |el, code| {
                        el.child(Tag::secondary().xsmall().child(format!("exit {code}")))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .child(output_preview.clone()),
            )
            .into_any_element(),
        MessagePart::FileActivity { path, summary, .. } => h_flex()
            .p_2()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(Icon::new(IconName::FileCode).xsmall())
            .child(div().text_xs().font_medium().child(path.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary.clone()),
            )
            .into_any_element(),
        MessagePart::Plan { title, steps, .. } => v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(div().text_xs().font_semibold().child(title.clone()))
            .children(
                steps
                    .iter()
                    .map(|step| div().text_xs().child(format!("• {step}"))),
            )
            .into_any_element(),
        MessagePart::Question {
            prompt,
            options,
            answered,
            ..
        } => v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.info)
            .child(div().text_xs().font_semibold().child(prompt.clone()))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(options.iter().map(|opt| Tag::secondary().xsmall().child(opt.clone()))),
            )
            .when_some(answered.as_ref(), |el, ans| {
                el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("Answered: {ans}")))
            })
            .into_any_element(),
        MessagePart::Approval {
            request_id,
            action_summary,
            status,
            ..
        } => {
            let ctrl_allow = controller.clone();
            let ctrl_deny = controller.clone();
            let key_a = thread_key.clone();
            let key_d = thread_key.clone();
            let run_a = active_run_id
                .cloned()
                .unwrap_or_else(|| RunId::new("run-unknown"));
            let run_d = run_a.clone();
            let req_a: RequestId = request_id.clone();
            let req_d: RequestId = request_id.clone();
            v_flex()
                .p_2()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(theme.warning)
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().text_xs().font_semibold().child("Approval required"))
                        .child(Tag::warning().xsmall().child(status.clone())),
                )
                .child(div().text_xs().child(action_summary.clone()))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!(
                                "approve-{msg_ix}-{part_ix}"
                            )))
                            .primary()
                            .xsmall()
                            .label("Approve")
                            .on_click(move |_, _, cx| {
                                let (k, r, q) = (key_a.clone(), run_a.clone(), req_a.clone());
                                ctrl_allow.update(cx, |ctrl, cx| {
                                    let _ = ctrl.respond_to_approval(&k, &r, &q, "allow", cx);
                                });
                            }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("deny-{msg_ix}-{part_ix}")))
                                .danger()
                                .xsmall()
                                .label("Deny")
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
        } => v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xs().font_semibold().child(format!("Subagent: {agent_name}")))
                    .child(Tag::secondary().xsmall().child(status.clone())),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(summary.clone()))
            .into_any_element(),
        MessagePart::Attachment {
            name,
            mime_type,
            resource_ref,
            ..
        } => h_flex()
            .p_2()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .items_center()
            .child(Tag::secondary().xsmall().child(mime_type.clone()))
            .child(div().text_xs().child(name.clone()))
            .when_some(resource_ref.as_ref(), |el, res| {
                el.child(Tag::info().xsmall().child(res.as_str().to_string()))
            })
            .into_any_element(),
        MessagePart::ErrorNotice { code, message, .. } => {
            Alert::error(SharedString::from(format!("err-{msg_ix}-{part_ix}")), message.clone())
                .title(code.clone())
                .into_any_element()
        }
        // Unsupported / future rich part preserved losslessly and labeled honestly (`PTD-009`, `PTD-AT-15`).
        MessagePart::Unknown(unknown) => v_flex()
            .id(SharedString::from(format!("unknown-part-{msg_ix}-{part_ix}")))
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .bg(theme.muted)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .child(format!("Unsupported rich part: {}", unknown.kind)),
                    )
                    .child(Tag::warning().xsmall().child("Preserved raw")),
            )
            .when_some(unknown.resource_ref.as_ref(), |el, res| {
                el.child(Tag::info().xsmall().child(res.clone()))
            })
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("This part type is not rendered in Layer 1; its payload is preserved verbatim for reload and export."),
            )
            .into_any_element(),
    }
}
