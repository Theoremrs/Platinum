use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};
use platinum_core::drafts::DraftAttachment;
use platinum_core::ids::{AccountId, ModelId, ScopedThreadKey};

use crate::controller::{DesktopController, ReasoningEffort};

/// Generous native multiline composer backed by GPUI Kit `TextareaState`.
///
/// Key UX & correctness invariants:
/// - **Real pickers, no cyclers**: Model (with account submenu section) and
///   Reasoning Effort use native GPUI Kit `DropdownMenu` pickers for direct
///   1-click selection.
/// - **Execution-target link**: Clicking the quiet runtime label (e.g. "Local Mac")
///   opens Devices & Runtimes focused on where this thread executes.
/// - **Unambiguous run submit state**: Shows `Send` when idle, or `Stop` (plus
///   explicit `Queue` when follow-up text is typed) during an active run.
/// - **IME composition guard (`PTD-011`, `PTD-AT-08`)** and **Live theme
///   preservation (`PTD-013`, `PTD-AT-05`)**.
pub struct ComposerView {
    controller: Entity<DesktopController>,
    textarea: Entity<TextareaState>,
    synced_thread: Option<ScopedThreadKey>,
    last_synced_text: String,
    _subscriptions: Vec<Subscription>,
}

impl ComposerView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_thread = controller.read(cx).active_thread.clone();
        let textarea = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("Ask anything… (Enter to send, Shift+Enter for newline)")
        });

        let ctrl_for_input = controller.clone();
        let input_sub = cx.subscribe_in(
            &textarea,
            window,
            move |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let text = state.read(cx).value().to_string();
                    let composing = state.read(cx).is_composing();
                    if text == this.last_synced_text && !composing {
                        return;
                    }
                    let Some(target) = this.synced_thread.clone() else {
                        return;
                    };
                    let selection = state.read(cx).selected_range();
                    this.last_synced_text = text.clone();
                    ctrl_for_input.update(cx, |ctrl, _| {
                        if ctrl.active_thread.as_ref() == Some(&target) {
                            ctrl.sync_draft_from_editor(&target, text, selection, composing);
                        }
                    });
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => {
                    if state.read(cx).is_composing() {
                        return;
                    }
                    this.submit_current_draft(window, cx);
                }
                _ => {}
            },
        );

        let ctrl_sub = cx.observe_in(&controller, window, |this, ctrl, window, cx| {
            let active = ctrl.read(cx).active_thread.clone();
            if active != this.synced_thread {
                this.synced_thread = active.clone();
                let next_text = active
                    .as_ref()
                    .and_then(|k| ctrl.read(cx).drafts.draft(k).map(|d| d.text.clone()))
                    .unwrap_or_default();
                this.last_synced_text = next_text.clone();
                this.textarea.update(cx, |ta, cx| {
                    if ta.value().as_str() != next_text {
                        ta.set_value(next_text, window, cx);
                    }
                });
            } else if let Some(ref key) = active {
                let updated = ctrl
                    .read(cx)
                    .drafts
                    .draft(key)
                    .map(|d| d.text.clone())
                    .unwrap_or_default();
                let current = this.textarea.read(cx).value().to_string();
                if updated != this.last_synced_text
                    && updated != current
                    && !this.textarea.read(cx).is_composing()
                {
                    this.last_synced_text = updated.clone();
                    this.textarea.update(cx, |ta, cx| {
                        ta.set_value(updated, window, cx);
                    });
                }
            }
            cx.notify();
        });

        Self {
            controller,
            textarea,
            synced_thread: initial_thread,
            last_synced_text: String::new(),
            _subscriptions: vec![input_sub, ctrl_sub],
        }
    }

    pub fn textarea_state(&self) -> Entity<TextareaState> {
        self.textarea.clone()
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        let handle = self.textarea.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    pub fn submit_current_draft(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.textarea.read(cx).is_composing() {
            return;
        }
        let text = self.textarea.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }

        let Some(target) = self.controller.read(cx).active_thread.clone() else {
            return;
        };

        self.last_synced_text = text.clone();
        let _ = self.controller.update(cx, |ctrl, cx| {
            ctrl.sync_draft_from_editor(&target, text.clone(), 0..text.len(), false);
            ctrl.send_prompt_async(target, Some(text), cx)
        });
        cx.notify();
    }
}

impl Focusable for ComposerView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.textarea.read(cx).focus_handle(cx)
    }
}

impl Render for ComposerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let active_thread = ctrl.active_thread.clone();
        let is_streaming = ctrl.active_thread_record().is_some_and(|t| {
            matches!(
                t.run_phase,
                platinum_core::stream::RunPhase::Accepted
                    | platinum_core::stream::RunPhase::ProviderActive
                    | platinum_core::stream::RunPhase::SettlementPending
            )
        });
        let has_draft_text = !self.textarea.read(cx).value().trim().is_empty();
        let voice_active = ctrl.active_voice_capture_id.is_some();
        let attachments = active_thread
            .as_ref()
            .and_then(|k| ctrl.drafts.draft(k))
            .map(|d| d.attachments.clone())
            .unwrap_or_default();

        let active_env_id = active_thread
            .as_ref()
            .map(|k| k.environment_id.clone())
            .or_else(|| ctrl.active_environment.clone());

        let (
            model_label,
            available_models,
            effort,
            selected_account,
            available_accounts,
            env_label,
        ) = active_env_id
            .as_ref()
            .and_then(|env_id| ctrl.environments.get(env_id))
            .map(|env| {
                (
                    env.selected_model.as_str().to_string(),
                    env.available_models.clone(),
                    env.reasoning_effort,
                    env.selected_account.clone(),
                    env.available_accounts.clone(),
                    env.label.clone(),
                )
            })
            .unwrap_or_else(|| {
                (
                    "theorem-default".to_string(),
                    vec![ModelId::new("theorem-default")],
                    ReasoningEffort::Medium,
                    AccountId::new("local"),
                    vec![AccountId::new("local")],
                    "This Mac".to_string(),
                )
            });

        let ctrl_model = self.controller.clone();
        let ctrl_effort = self.controller.clone();
        let ctrl_runtime = self.controller.clone();
        let ctrl_attach = self.controller.clone();
        let ctrl_voice = self.controller.clone();
        let ctrl_stop = self.controller.clone();
        let thread_for_attach = active_thread.clone();
        let thread_for_voice = active_thread;
        let env_for_runtime = active_env_id;
        let active_repo_name = ctrl
            .selected_repo_id
            .as_ref()
            .and_then(|rid| {
                ctrl.workspace_repos
                    .iter()
                    .find(|r| &r.repository_id == rid)
            })
            .map(|r| r.label.clone());

        let current_model_cmp = model_label.clone();

        div()
            .id("platinum-composer")
            .w_full()
            .px_4()
            .pb_3()
            .pt_1()
            .bg(theme.background)
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(48.0))
                    .mx_auto()
                    .px_3p5()
                    .py_3()
                    .gap_2()
                    .rounded_xl()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .when(!attachments.is_empty(), |el| {
                        el.child(h_flex().gap_1p5().flex_wrap().children(
                            attachments.into_iter().map(|att| {
                                Tag::secondary()
                                    .xsmall()
                                    .child(SharedString::from(att.file_name))
                            }),
                        ))
                    })
                    .child(
                        Textarea::new(&self.textarea)
                            .appearance(false)
                            .bordered(false)
                            .aria_label("Prompt composer"),
                    )
                    .child(
                        h_flex()
                            .pt_1p5()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                // Deliberate left controls: Model picker (w/ account inside),
                                // Effort picker, Execution-target link, Attach
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        Button::new("platinum-composer-model")
                                            .ghost()
                                            .xsmall()
                                            .label(model_label)
                                            .icon(IconName::ChevronDown)
                                            .dropdown_menu_with_anchor(
                                                Anchor::BottomLeft,
                                                move |mut menu, _, _| {
                                                    menu = menu.label("Model");
                                                    for m in &available_models {
                                                        let is_sel =
                                                            m.as_str() == current_model_cmp;
                                                        let chosen = m.clone();
                                                        let c = ctrl_model.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(
                                                                m.as_str().to_string(),
                                                            )
                                                            .checked(is_sel)
                                                            .on_click(move |_, _, cx| {
                                                                let chosen = chosen.clone();
                                                                c.update(cx, |ctrl, cx| {
                                                                    ctrl.select_active_model(
                                                                        chosen, cx,
                                                                    );
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    menu = menu.separator().label("Account");
                                                    for acct in &available_accounts {
                                                        let is_sel = acct == &selected_account;
                                                        let chosen = acct.clone();
                                                        let c = ctrl_model.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(
                                                                acct.as_str().to_string(),
                                                            )
                                                            .checked(is_sel)
                                                            .on_click(move |_, _, cx| {
                                                                let chosen = chosen.clone();
                                                                c.update(cx, |ctrl, cx| {
                                                                    ctrl.select_active_account(
                                                                        chosen, cx,
                                                                    );
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    menu
                                                },
                                            ),
                                    )
                                    .child(
                                        Button::new("platinum-composer-effort")
                                            .ghost()
                                            .xsmall()
                                            .label(effort.label())
                                            .icon(IconName::ChevronDown)
                                            .dropdown_menu_with_anchor(
                                                Anchor::BottomLeft,
                                                move |mut menu, _, _| {
                                                    menu = menu.label("Reasoning effort");
                                                    for tier in [
                                                        ReasoningEffort::Low,
                                                        ReasoningEffort::Medium,
                                                        ReasoningEffort::High,
                                                    ] {
                                                        let c = ctrl_effort.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(tier.label())
                                                                .checked(tier == effort)
                                                                .on_click(move |_, _, cx| {
                                                                    c.update(cx, |ctrl, cx| {
                                                                        ctrl.select_reasoning_effort(
                                                                            tier, cx,
                                                                        );
                                                                    });
                                                                }),
                                                        );
                                                    }
                                                    menu
                                                },
                                            ),
                                    )
                                    .child(
                                        Button::new("platinum-composer-runtime")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Server)
                                            .label(env_label)
                                            .on_click(move |_, _, cx| {
                                                let eid = env_for_runtime.clone();
                                                ctrl_runtime.update(cx, |ctrl, cx| {
                                                    ctrl.open_devices_for_environment(
                                                        eid.as_ref(),
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("platinum-composer-attach")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Paperclip)
                                            .on_click(move |_, _, cx| {
                                                if let Some(ref key) = thread_for_attach {
                                                    let k = key.clone();
                                                    let name = active_repo_name
                                                        .clone()
                                                        .unwrap_or_else(|| "workspace".to_string());
                                                    ctrl_attach.update(cx, |ctrl, cx| {
                                                        ctrl.add_draft_attachment(
                                                            &k,
                                                            DraftAttachment {
                                                                attachment_id: format!(
                                                                    "ctx-{name}"
                                                                ),
                                                                file_name: format!("{name}/diff"),
                                                                mime_type: "text/x-diff"
                                                                    .to_string(),
                                                                size_bytes: 1024,
                                                            },
                                                            cx,
                                                        );
                                                    });
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                // Deliberate right controls: Voice + single clear run/submit state
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Button::new("platinum-voice-btn")
                                            .xsmall()
                                            .icon(IconName::Mic)
                                            .when(voice_active, |b| b.danger().label("Cancel"))
                                            .when(!voice_active, |b| b.ghost())
                                            .on_click(move |_, _, cx| {
                                                let target = thread_for_voice.clone();
                                                ctrl_voice.update(cx, |ctrl, cx| {
                                                    if ctrl.active_voice_capture_id.is_some() {
                                                        ctrl.cancel_voice_capture(cx);
                                                    } else if let Some(key) = target {
                                                        ctrl.start_voice_capture(&key, cx);
                                                    }
                                                });
                                            }),
                                    )
                                    .when(is_streaming && has_draft_text, |el| {
                                        el.child(
                                            Button::new("platinum-queue-btn")
                                                .outline()
                                                .xsmall()
                                                .label("Queue")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.submit_current_draft(window, cx);
                                                })),
                                        )
                                    })
                                    .when(is_streaming, |el| {
                                        el.child(
                                            Button::new("platinum-stop-btn")
                                                .danger()
                                                .xsmall()
                                                .icon(IconName::Square)
                                                .label("Stop")
                                                .on_click(move |_, _, cx| {
                                                    ctrl_stop.update(cx, |ctrl, cx| {
                                                        let _ = ctrl.cancel_active_run(cx);
                                                    });
                                                }),
                                        )
                                    })
                                    .when(!is_streaming, |el| {
                                        el.child(
                                            Button::new("platinum-send-btn")
                                                .primary()
                                                .xsmall()
                                                .icon(IconName::Send)
                                                .label("Send")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.submit_current_draft(window, cx);
                                                })),
                                        )
                                    }),
                            ),
                    ),
            )
    }
}
