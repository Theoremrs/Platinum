use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use platinum_core::ids::ScopedThreadKey;

use crate::controller::DesktopController;

/// Native multiline composer backed by GPUI Kit `TextareaState`.
///
/// Key invariants enforced directly in the live view:
/// - **IME composition guard (`PTD-011`, `PTD-AT-08`)**: pressing `Enter` while
///   `TextareaState::is_composing()` is true NEVER submits the message.
/// - **Live theme preservation (`PTD-013`, `PTD-AT-05`)**: the `TextareaState`
///   entity persists across `Theme::change` / `Theme::update`, retaining draft
///   text, selection range, and keyboard focus.
/// - **Voice routing (`PTD-011`, `PTD-P05`)**: dictation captures the thread key
///   at capture start so late callbacks route strictly to the originating draft.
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
                .placeholder("Message Theorem… (Enter to send, Shift+Enter for newline)")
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
                    // IME composition guard: Enter while composing MUST NOT send.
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
            } else if let Some(ref key) = active
                && let Some(draft) = ctrl.read(cx).drafts.draft(key)
            {
                let current = this.textarea.read(cx).value().to_string();
                if draft.text != current && !this.textarea.read(cx).is_composing() {
                    let updated = draft.text.clone();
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

    pub fn submit_current_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

        let sent = self.controller.update(cx, |ctrl, cx| {
            ctrl.sync_draft_from_editor(&target, text.clone(), 0..text.len(), false);
            ctrl.send_prompt_for_thread(&target, Some(text), cx)
        });

        if sent.is_ok() {
            self.textarea.update(cx, |ta, cx| {
                ta.set_value(String::new(), window, cx);
            });
        }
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

        let (model_label, account_label) = ctrl
            .active_environment
            .as_ref()
            .and_then(|env_id| ctrl.environments.get(env_id))
            .map(|env| {
                (
                    env.selected_model.as_str().to_string(),
                    env.selected_account.as_str().to_string(),
                )
            })
            .unwrap_or_else(|| ("theorem-default".to_string(), "disconnected".to_string()));

        let ctrl_voice = self.controller.clone();
        let ctrl_stop = self.controller.clone();
        let thread_for_voice = active_thread;

        v_flex()
            .id("platinum-composer")
            .w_full()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .when(!attachments.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .children(attachments.into_iter().map(|att| {
                            Tag::secondary()
                                .xsmall()
                                .child(SharedString::from(att.file_name))
                        })),
                )
            })
            .child(
                Textarea::new(&self.textarea)
                    .bordered(true)
                    .aria_label("Prompt composer"),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Tag::secondary()
                                    .xsmall()
                                    .child(SharedString::from(model_label)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(account_label),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("platinum-voice-btn")
                                    .xsmall()
                                    .icon(IconName::Mic)
                                    .label(if voice_active {
                                        "Cancel voice"
                                    } else {
                                        "Voice"
                                    })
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
            )
    }
}
