use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};
use platinum_core::drafts::DraftAttachment;
use platinum_core::ids::ScopedThreadKey;

use crate::controller::DesktopController;

/// Native T3-derived multiline composer backed by GPUI Kit `TextareaState`.
///
/// Key invariants enforced directly in the live view:
/// - **IME composition guard (`PTD-011`, `PTD-AT-08`)**: pressing `Enter` while
///   `TextareaState::is_composing()` is true NEVER submits the message.
/// - **Live theme preservation (`PTD-013`, `PTD-AT-05`)**: the `TextareaState`
///   entity persists across `Theme::change` / `Theme::update`, retaining draft
///   text, selection range, and keyboard focus.
/// - **Voice routing (`PTD-011`, `PTD-P05`)**: dictation captures the thread key
///   at capture start so late callbacks route strictly to the originating draft.
/// - **Interactive selectors (`PTD-011`, `PTD-014`)**: live model picker,
///   reasoning effort cycler, active account indicator, and context attachments.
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
                .placeholder("Ask Theorem anything… (Enter to send, Shift+Enter for newline)")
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
        let is_running = ctrl
            .active_thread_record()
            .is_some_and(|t| t.run_phase.is_active());
        let voice_active = ctrl.active_voice_capture_id.is_some();
        let attachments = active_thread
            .as_ref()
            .and_then(|k| ctrl.drafts.draft(k))
            .map(|d| d.attachments.clone())
            .unwrap_or_default();

        let (model_label, effort_label, account_label) = ctrl
            .active_environment
            .as_ref()
            .and_then(|env_id| ctrl.environments.get(env_id))
            .map(|env| {
                (
                    env.selected_model.as_str().to_string(),
                    env.reasoning_effort.label().to_string(),
                    env.selected_account.as_str().to_string(),
                )
            })
            .unwrap_or_else(|| {
                (
                    "theorem-default".to_string(),
                    "Medium".to_string(),
                    "disconnected".to_string(),
                )
            });

        let ctrl_model = self.controller.clone();
        let ctrl_effort = self.controller.clone();
        let ctrl_account = self.controller.clone();
        let ctrl_attach = self.controller.clone();
        let ctrl_voice = self.controller.clone();
        let ctrl_stop = self.controller.clone();
        let thread_for_attach = active_thread.clone();
        let thread_for_voice = active_thread;
        let active_repo_name = ctrl
            .selected_repo_id
            .as_ref()
            .and_then(|rid| {
                ctrl.workspace_repos
                    .iter()
                    .find(|r| &r.repository_id == rid)
            })
            .map(|r| r.label.clone());

        div()
            .id("platinum-composer")
            .w_full()
            .px_4()
            .pb_3()
            .pt_2()
            .bg(theme.background)
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(52.0))
                    .mx_auto()
                    .p_3()
                    .gap_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .when(!attachments.is_empty(), |el| {
                        el.child(h_flex().gap_1p5().flex_wrap().children(
                            attachments.into_iter().map(|att| {
                                Tag::secondary().xsmall().child(SharedString::from(format!(
                                    "{} ({} B)",
                                    att.file_name, att.size_bytes
                                )))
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
                            .pt_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        Button::new("platinum-composer-model")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Cpu)
                                            .label(model_label)
                                            .on_click(move |_, _, cx| {
                                                ctrl_model.update(cx, |ctrl, cx| {
                                                    ctrl.cycle_active_model(cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("platinum-composer-effort")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::SlidersHorizontal)
                                            .label(effort_label)
                                            .on_click(move |_, _, cx| {
                                                ctrl_effort.update(cx, |ctrl, cx| {
                                                    ctrl.cycle_reasoning_effort(cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("platinum-composer-account")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Shield)
                                            .label(account_label)
                                            .on_click(move |_, _, cx| {
                                                ctrl_account.update(cx, |ctrl, cx| {
                                                    ctrl.cycle_active_account(cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("platinum-composer-attach")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Paperclip)
                                            .label("Context")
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
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Button::new("platinum-voice-btn")
                                            .xsmall()
                                            .icon(IconName::Mic)
                                            .label(if voice_active { "Cancel" } else { "Voice" })
                                            .when(voice_active, |b| b.danger())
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
                                    .when(is_running, |el| {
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
                                    .child(Kbd::label("↵"))
                                    .child(
                                        Button::new("platinum-send-btn")
                                            .primary()
                                            .xsmall()
                                            .icon(IconName::Send)
                                            .label("Send")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_current_draft(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}
