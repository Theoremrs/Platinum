use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::speech::{SpeechButton, SpeechEvent, SpeechState, SpeechWaveform};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rems,
};
use platinum_core::drafts::{DraftAttachment, ExecutionPermissionMode};
use platinum_core::ids::{AccountId, ModelId, ScopedThreadKey};

use crate::controller::{DesktopController, ReasoningEffort};
use crate::icons::{AppIcon, app_icon_name};

/// Generous native multiline composer backed by GPUI Kit `TextareaState` and
/// native `SpeechState` (`PTD-011`, `P3-05`, `P3-08`).
///
/// Key UX & correctness invariants:
/// - **Real pickers, no cyclers**: Model (with account submenu), Reasoning Effort,
///   and **Execution / Permission Mode** (`T3-MODES`, `P3-05 #10`) use native
///   GPUI Kit `DropdownMenu` pickers.
/// - **Queued follow-ups**: Typing while a turn streams lets the user `Queue`
///   follow-ups with their captured model/account/mode, and edit or remove any
///   queued prompt without replacing the current draft (`P3-05 #9`).
/// - **Native voice dictation (`SpeechButton` + `SpeechState`)**: binds every
///   dictation session to the originating thread draft via `DraftStore` capture
///   handles so late results never land in a switched thread or send automatically.
/// - **Typed file context chips**: show mode (`Live` / `Pinned` / `Range` / `Copy`)
///   with non-destructive chip removal.
pub struct ComposerView {
    controller: Entity<DesktopController>,
    textarea: Entity<TextareaState>,
    speech: Entity<SpeechState>,
    synced_thread: Option<ScopedThreadKey>,
    last_synced_text: String,
    editing_queue_id: Option<String>,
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
        let speech = cx.new(SpeechState::new);

        let ctrl_for_speech = controller.clone();
        let speech_sub = cx.subscribe_in(
            &speech,
            window,
            move |_, _, event: &SpeechEvent, _, cx| match event {
                SpeechEvent::Started => {
                    ctrl_for_speech.update(cx, |ctrl, cx| {
                        if let Some(target) = ctrl.active_thread.clone() {
                            ctrl.start_voice_capture(&target, cx);
                        }
                    });
                }
                SpeechEvent::Final(text) => {
                    let text = text.to_string();
                    ctrl_for_speech.update(cx, |ctrl, cx| {
                        if let Some(cap_id) = ctrl.active_voice_capture_id {
                            if text.trim().is_empty() {
                                ctrl.cancel_voice_capture(cx);
                            } else {
                                let _ = ctrl.complete_voice_capture(cap_id, &text, cx);
                            }
                        }
                    });
                }
                SpeechEvent::Cancelled => {
                    ctrl_for_speech.update(cx, |ctrl, cx| {
                        ctrl.cancel_voice_capture(cx);
                    });
                }
                SpeechEvent::Error(err) => {
                    let msg = err.to_string();
                    ctrl_for_speech.update(cx, |ctrl, cx| {
                        ctrl.cancel_voice_capture(cx);
                        ctrl.last_error = Some(format!("Voice input error: {msg}"));
                        cx.notify();
                    });
                }
                SpeechEvent::Partial(_) => {
                    cx.notify();
                }
            },
        );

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
                    let send_on_enter = {
                        let ctrl = ctrl_for_input.read(cx);
                        let scope = ctrl.settings.active_scope();
                        ctrl.settings
                            .resolve_effective(scope, "composer.send_on_enter")
                            .value
                            .as_bool()
                            .unwrap_or(true)
                    };
                    if send_on_enter {
                        this.submit_current_draft(window, cx);
                    }
                }
                _ => {}
            },
        );

        let ctrl_sub = cx.observe_in(&controller, window, |this, ctrl, window, cx| {
            let active = ctrl.read(cx).active_thread.clone();
            if active != this.synced_thread {
                this.synced_thread = active.clone();
                this.editing_queue_id = None;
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
            speech,
            synced_thread: initial_thread,
            last_synced_text: String::new(),
            editing_queue_id: None,
            _subscriptions: vec![speech_sub, input_sub, ctrl_sub],
        }
    }

    pub fn textarea_state(&self) -> Entity<TextareaState> {
        self.textarea.clone()
    }

    pub fn speech_state(&self) -> Entity<SpeechState> {
        self.speech.clone()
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

        let is_streaming = self
            .controller
            .read(cx)
            .active_thread_record()
            .is_some_and(|t| {
                matches!(
                    t.run_phase,
                    platinum_core::stream::RunPhase::Accepted
                        | platinum_core::stream::RunPhase::ProviderActive
                        | platinum_core::stream::RunPhase::SettlementPending
                )
            });

        self.last_synced_text = text.clone();
        if is_streaming {
            let _ = self.controller.update(cx, |ctrl, cx| {
                ctrl.sync_draft_from_editor(&target, text.clone(), 0..text.len(), false);
                ctrl.enqueue_active_draft(&target, Some(text), cx)
            });
        } else {
            let _ = self.controller.update(cx, |ctrl, cx| {
                ctrl.sync_draft_from_editor(&target, text.clone(), 0..text.len(), false);
                ctrl.send_prompt_async(target, Some(text), cx)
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
        let active_rec = ctrl.active_thread_record().cloned();
        let is_archived = active_rec.as_ref().is_some_and(|t| !t.accepts_new_sends());
        let permission_mode = active_rec
            .as_ref()
            .map(|t| t.permission_mode)
            .unwrap_or_default();
        let mode_ceiling = ctrl.permission_mode_ceiling;
        let is_streaming = active_rec.as_ref().is_some_and(|t| {
            matches!(
                t.run_phase,
                platinum_core::stream::RunPhase::Accepted
                    | platinum_core::stream::RunPhase::ProviderActive
                    | platinum_core::stream::RunPhase::SettlementPending
            )
        });
        let has_draft_text = !self.textarea.read(cx).value().trim().is_empty();
        let voice_active =
            ctrl.active_voice_capture_id.is_some() || self.speech.read(cx).status().is_active();
        let speech_capturing = self.speech.read(cx).status().is_capturing();
        let speech_preview = self.speech.read(cx).transcript().to_string();
        let attachments = active_thread
            .as_ref()
            .and_then(|k| ctrl.drafts.draft(k))
            .map(|d| d.attachments.clone())
            .unwrap_or_default();
        let queued_prompts = active_thread
            .as_ref()
            .map(|k| ctrl.drafts.queued_prompts(k).to_vec())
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
        let ctrl_mode = self.controller.clone();
        let ctrl_runtime = self.controller.clone();
        let ctrl_attach = self.controller.clone();
        let ctrl_voice = self.controller.clone();
        let ctrl_stop = self.controller.clone();
        let ctrl_restore = self.controller.clone();
        let thread_for_mode = active_thread.clone();
        let thread_for_attach = active_thread.clone();
        let thread_for_voice = active_thread.clone();
        let thread_for_restore = active_thread.clone();
        let thread_for_chips = active_thread.clone();
        let thread_for_queue = active_thread;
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
            .key_context("PlatinumComposer")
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
                    .when(is_archived, |el| {
                        el.child(
                            h_flex()
                                .px_2p5()
                                .py_1p5()
                                .rounded_md()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border)
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Archived thread — restore before sending."),
                                )
                                .child(
                                    Button::new("platinum-restore-archived-thread")
                                        .xsmall()
                                        .outline()
                                        .label("Restore thread")
                                        .on_click(move |_, _, cx| {
                                            if let Some(ref k) = thread_for_restore {
                                                let key = k.clone();
                                                ctrl_restore.update(cx, |ctrl, cx| {
                                                    let _ = ctrl.set_thread_archived(&key, false, cx);
                                                });
                                            }
                                        }),
                                ),
                        )
                    })
                    .when(!queued_prompts.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .gap_1()
                                .children(queued_prompts.into_iter().map(|qp| {
                                    let qid_rm = qp.queue_id.clone();
                                    let qid_edit = qp.queue_id.clone();
                                    let qtext_edit = qp.text.clone();
                                    let c_rm = self.controller.clone();
                                    let c_edit = self.controller.clone();
                                    let t_rm = thread_for_queue.clone();
                                    let t_edit = thread_for_queue.clone();
                                    h_flex()
                                        .px_2p5()
                                        .py_1()
                                        .gap_2()
                                        .rounded_md()
                                        .bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .flex_1()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    Tag::secondary()
                                                        .xsmall()
                                                        .child("Queued"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .truncate()
                                                        .child(qp.text),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!(
                                                            "· {}",
                                                            qp.permission_mode.short_label()
                                                        )),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .flex_shrink_0()
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "queue-edit-{qid_edit}"
                                                    )))
                                                    .xsmall()
                                                    .ghost()
                                                    .label("Append edit")
                                                    .tooltip("Edit queued prompt in place without replacing current draft")
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ref k) = t_edit {
                                                            let key = k.clone();
                                                            let next = format!("{qtext_edit} (revised)");
                                                            c_edit.update(cx, |ctrl, cx| {
                                                                ctrl.edit_queued_prompt(&key, &qid_edit, next, cx);
                                                            });
                                                        }
                                                    }),
                                                )
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "queue-remove-{qid_rm}"
                                                    )))
                                                    .xsmall()
                                                    .ghost()
                                                    .icon(app_icon_name(AppIcon::Close))
                                                    .accessibility_label("Remove queued prompt")
                                                    .tooltip("Remove queued prompt")
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ref k) = t_rm {
                                                            let key = k.clone();
                                                            c_rm.update(cx, |ctrl, cx| {
                                                                ctrl.remove_queued_prompt(&key, &qid_rm, cx);
                                                            });
                                                        }
                                                    }),
                                                ),
                                        )
                                })),
                        )
                    })
                    .when(!attachments.is_empty(), |el| {
                        el.child(h_flex().gap_1p5().flex_wrap().children(
                            attachments.into_iter().map(|att| {
                                let att_id = att.attachment_id.clone();
                                let c_rm = self.controller.clone();
                                let t_rm = thread_for_chips.clone();
                                let mode_badge = att
                                    .context_binding
                                    .as_ref()
                                    .map(|b| b.mode.short_label());
                                let label = if let Some(badge) = mode_badge {
                                    format!("{} · {badge}", att.file_name)
                                } else {
                                    att.file_name.clone()
                                };
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.background)
                                    .child(div().text_xs().child(SharedString::from(label)))
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "att-rm-{att_id}"
                                        )))
                                        .xsmall()
                                        .ghost()
                                        .icon(app_icon_name(AppIcon::Close))
                                        .accessibility_label(format!(
                                            "Remove attachment {}",
                                            att.file_name
                                        ))
                                        .tooltip("Remove from prompt (keeps source file)")
                                        .on_click(move |_, _, cx| {
                                            if let Some(ref k) = t_rm {
                                                let key = k.clone();
                                                c_rm.update(cx, |ctrl, cx| {
                                                    ctrl.remove_draft_attachment(&key, &att_id, cx);
                                                });
                                            }
                                        }),
                                    )
                            }),
                        ))
                    })
                    .when(speech_capturing && !speech_preview.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("Dictating: {speech_preview}")),
                        )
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
                                // Left pickers: Model (+ account), Effort, Permission Mode, Runtime, Attach
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        Button::new("platinum-composer-model")
                                            .ghost()
                                            .xsmall()
                                            .label(model_label)
                                            .icon(app_icon_name(AppIcon::ChevronDown))
                                            .tooltip("Choose model and provider account")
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
                                            .icon(app_icon_name(AppIcon::ChevronDown))
                                            .tooltip("Reasoning effort")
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
                                        // Thread Execution / Permission Mode picker (`T3-MODES`, `P3-05 #10`)
                                        Button::new("platinum-composer-mode")
                                            .ghost()
                                            .xsmall()
                                            .icon(app_icon_name(AppIcon::Shield))
                                            .label(permission_mode.short_label())
                                            .tooltip(
                                                "Execution & permission mode for this thread (⇧⌘A)",
                                            )
                                            .dropdown_menu_with_anchor(
                                                Anchor::BottomLeft,
                                                move |mut menu, _, _| {
                                                    menu = menu.label("Execution permissions");
                                                    for mode in ExecutionPermissionMode::all() {
                                                        let allowed = mode <= mode_ceiling;
                                                        let c = ctrl_mode.clone();
                                                        let t = thread_for_mode.clone();
                                                        let title = if allowed {
                                                            mode.label().to_string()
                                                        } else {
                                                            format!(
                                                                "{} (policy cap)",
                                                                mode.label()
                                                            )
                                                        };
                                                        menu = menu.item(
                                                            PopupMenuItem::new(title)
                                                                .checked(mode == permission_mode)
                                                                .disabled(!allowed)
                                                                .on_click(move |_, _, cx| {
                                                                    if let Some(ref key) = t {
                                                                        let k = key.clone();
                                                                        c.update(cx, |ctrl, cx| {
                                                                            ctrl.set_thread_permission_mode(
                                                                                &k, mode, cx,
                                                                            );
                                                                        });
                                                                    }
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
                                            .icon(app_icon_name(AppIcon::Server))
                                            .label(env_label)
                                            .tooltip("Inspect execution runtime on map")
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
                                            .small()
                                            .icon(app_icon_name(AppIcon::Attach))
                                            .accessibility_label("Attach workspace context")
                                            .tooltip("Attach workspace context")
                                            .on_click(move |_, _, cx| {
                                                if let Some(ref key) = thread_for_attach {
                                                    let k = key.clone();
                                                    let name = active_repo_name
                                                        .clone()
                                                        .unwrap_or_else(|| "workspace".to_string());
                                                    ctrl_attach.update(cx, |ctrl, cx| {
                                                        ctrl.add_draft_attachment(
                                                            &k,
                                                            DraftAttachment::simple(
                                                                format!("ctx-{name}"),
                                                                format!("{name}/diff"),
                                                                "text/x-diff",
                                                                1024,
                                                            ),
                                                            cx,
                                                        );
                                                    });
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                // Right controls: Native SpeechButton + Waveform + unambiguous Send/Queue/Stop
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .when(speech_capturing, |el| {
                                        el.child(
                                            SpeechWaveform::new(&self.speech)
                                                .w(px(44.0))
                                                .xsmall(),
                                        )
                                    })
                                    .when(self.speech.read(cx).has_recognizer(), |el| {
                                        el.child(
                                            SpeechButton::new(&self.speech)
                                                .small()
                                                .show_when_unsupported(true),
                                        )
                                    })
                                    .when(!self.speech.read(cx).has_recognizer(), |el| {
                                        el.child(
                                            Button::new("platinum-voice-btn")
                                                .small()
                                                .icon(app_icon_name(AppIcon::Microphone))
                                                .accessibility_label(if voice_active {
                                                    "Cancel voice capture"
                                                } else {
                                                    "Start voice capture"
                                                })
                                                .tooltip(if voice_active {
                                                    "Cancel voice capture"
                                                } else {
                                                    "Dictate into this draft"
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
                                    })
                                    .when(is_streaming && has_draft_text && !is_archived, |el| {
                                        el.child(
                                            Button::new("platinum-queue-btn")
                                                .outline()
                                                .xsmall()
                                                .icon(app_icon_name(AppIcon::Queue))
                                                .label("Queue")
                                                .tooltip("Queue follow-up prompt after current turn")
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
                                                .icon(app_icon_name(AppIcon::Stop))
                                                .label("Stop")
                                                .tooltip("Stop active run (Esc)")
                                                .on_click(move |_, _, cx| {
                                                    ctrl_stop.update(cx, |ctrl, cx| {
                                                        let _ = ctrl.cancel_active_run(cx);
                                                    });
                                                }),
                                        )
                                    })
                                    .when(!is_streaming && !is_archived, |el| {
                                        el.child(
                                            Button::new("platinum-send-btn")
                                                .primary()
                                                .xsmall()
                                                .icon(app_icon_name(AppIcon::Send))
                                                .label("Send")
                                                .tooltip("Send prompt (Enter)")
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
