use gpui_kit::TestSupportExt as _;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::speech::{SpeechButton, SpeechEvent, SpeechState, SpeechWaveform};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, px, rems, transparent_black,
};
use platinum_core::drafts::{DraftAttachment, ExecutionPermissionMode};
use platinum_core::ids::{AccountId, RunId, ScopedThreadKey};
use platinum_core::stream::SteeringStage;

use crate::controller::{ActiveSurface, DesktopController, ReasoningEffort};
use crate::design_paint::RoleSurface;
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
    queue_edit_input: Entity<InputState>,
    speech: Entity<SpeechState>,
    synced_thread: Option<ScopedThreadKey>,
    synced_surface: ActiveSurface,
    synced_steering_target: Option<(ScopedThreadKey, RunId)>,
    last_synced_text: String,
    editing_queue_id: Option<String>,
    queue_edit_notice: Option<String>,
    /// Whether the attachment row shows every attachment instead of three and a summary.
    attachments_expanded: bool,
    /// Lets the attachment summary take keyboard focus and keep it across frames.
    attachment_overflow_focus: FocusHandle,
    /// Mirrors the `composer.send_on_enter` setting into the textarea, so a plain Enter
    /// either submits (and inserts nothing) or inserts a newline, never both.
    submit_on_enter: bool,
    _subscriptions: Vec<Subscription>,
}

/// The effective `composer.send_on_enter` setting (on unless the user turned it off).
fn send_on_enter(ctrl: &DesktopController) -> bool {
    let scope = ctrl.settings.active_scope();
    ctrl.settings
        .resolve_effective(scope, "composer.send_on_enter")
        .value
        .as_bool()
        .unwrap_or(true)
}

impl ComposerView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_thread = controller.read(cx).active_thread.clone();
        let initial_surface = controller.read(cx).active_surface;
        let initial_steering_target = controller.read(cx).workbench_steering_target.clone();
        let submit_on_enter = send_on_enter(controller.read(cx));
        let textarea = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .submit_on_enter(submit_on_enter)
                .placeholder("Ask anything… (Enter to send, Shift+Enter for newline)")
        });
        let queue_edit_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Edit queued prompt…"));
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
                    let surface = ctrl_for_input.read(cx).active_surface;
                    if surface == ActiveSurface::Workbench {
                        let Some((target, run_id)) =
                            ctrl_for_input.read(cx).workbench_steering_target.clone()
                        else {
                            return;
                        };
                        this.synced_surface = ActiveSurface::Workbench;
                        this.synced_steering_target = Some((target.clone(), run_id));
                        this.last_synced_text = text.clone();
                        ctrl_for_input.update(cx, |ctrl, cx| {
                            ctrl.set_workbench_steering_draft(&target, text, cx);
                        });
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
                    if send_on_enter(ctrl_for_input.read(cx)) {
                        this.submit_current_draft(window, cx);
                    }
                }
                _ => {}
            },
        );

        let queue_edit_sub = cx.subscribe_in(
            &queue_edit_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false
                    }
                ) {
                    this.save_queue_edit(cx);
                }
            },
        );

        let ctrl_sub = cx.observe_in(&controller, window, |this, ctrl, window, cx| {
            let submit_on_enter = send_on_enter(ctrl.read(cx));
            if submit_on_enter != this.submit_on_enter {
                this.submit_on_enter = submit_on_enter;
                this.textarea
                    .update(cx, |ta, cx| ta.set_submit_on_enter(submit_on_enter, cx));
            }
            let surface = ctrl.read(cx).active_surface;
            if surface == ActiveSurface::Workbench {
                let target = ctrl.read(cx).workbench_steering_target.clone();
                if this.synced_surface != ActiveSurface::Workbench
                    || target != this.synced_steering_target
                {
                    let was_same_target = this.synced_surface == ActiveSurface::Workbench
                        && target == this.synced_steering_target;
                    this.synced_surface = ActiveSurface::Workbench;
                    this.synced_steering_target = target.clone();
                    let next_text = target
                        .as_ref()
                        .map(|(k, _)| ctrl.read(cx).workbench_steering_draft(k))
                        .unwrap_or_default();
                    let current = this.textarea.read(cx).value().to_string();
                    let is_focused = this.textarea.read(cx).focus_handle(cx).is_focused(window);
                    // Preserve text the user already typed into a focused composer before this
                    // observer tick ran instead of wiping it with an empty initial draft.
                    if !was_same_target && is_focused && !current.is_empty() && next_text.is_empty()
                    {
                        this.last_synced_text = current.clone();
                        if let Some((ref key, _)) = target {
                            ctrl.update(cx, |c, cx| {
                                c.set_workbench_steering_draft(key, current, cx);
                            });
                        }
                    } else {
                        this.last_synced_text = next_text.clone();
                        this.textarea.update(cx, |ta, cx| {
                            if ta.value().as_str() != next_text {
                                ta.set_value(next_text, window, cx);
                            }
                        });
                    }
                } else if let Some((ref key, _)) = target {
                    let updated = ctrl.read(cx).workbench_steering_draft(key);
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
                return;
            }

            let switched_from_workbench = this.synced_surface == ActiveSurface::Workbench;
            this.synced_surface = surface;
            let active = ctrl.read(cx).active_thread.clone();
            if switched_from_workbench || active != this.synced_thread {
                this.synced_thread = active.clone();
                this.editing_queue_id = None;
                this.queue_edit_notice = None;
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
                // If the queued prompt currently being edited started running or was removed,
                // exit edit mode cleanly without mutating the active composer draft (`P4-AT-06`).
                if let Some(ref editing_id) = this.editing_queue_id {
                    let still_queued = ctrl
                        .read(cx)
                        .drafts
                        .queued_prompts(key)
                        .iter()
                        .any(|q| &q.queue_id == editing_id);
                    if !still_queued {
                        this.editing_queue_id = None;
                        this.queue_edit_notice = Some(
                            "That queued prompt already started running; edit closed without altering the active turn."
                                .to_string(),
                        );
                    }
                }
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
            queue_edit_input,
            speech,
            synced_thread: initial_thread,
            synced_surface: initial_surface,
            synced_steering_target: initial_steering_target,
            last_synced_text: String::new(),
            editing_queue_id: None,
            queue_edit_notice: None,
            attachments_expanded: false,
            attachment_overflow_focus: cx.focus_handle(),
            submit_on_enter,
            _subscriptions: vec![speech_sub, input_sub, queue_edit_sub, ctrl_sub],
        }
    }

    pub fn textarea_state(&self) -> Entity<TextareaState> {
        self.textarea.clone()
    }

    /// Focus for the disclosure that shows attachments past the first three.
    pub fn attachment_overflow_focus(&self) -> FocusHandle {
        self.attachment_overflow_focus.clone()
    }

    pub fn queue_edit_input_state(&self) -> Entity<InputState> {
        self.queue_edit_input.clone()
    }

    pub fn editing_queue_id(&self) -> Option<&str> {
        self.editing_queue_id.as_deref()
    }

    pub fn begin_queue_edit(
        &mut self,
        queue_id: String,
        initial_text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_queue_id = Some(queue_id);
        self.queue_edit_notice = None;
        self.queue_edit_input.update(cx, |input, cx| {
            input.set_value(initial_text, window, cx);
        });
        let handle = self.queue_edit_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn cancel_queue_edit(&mut self, cx: &mut Context<Self>) {
        self.editing_queue_id = None;
        self.queue_edit_notice = None;
        cx.notify();
    }

    pub fn save_queue_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(qid) = self.editing_queue_id.clone() else {
            return false;
        };
        let Some(target) = self.controller.read(cx).active_thread.clone() else {
            self.editing_queue_id = None;
            cx.notify();
            return false;
        };
        let next_text = self.queue_edit_input.read(cx).value().trim().to_string();
        if next_text.is_empty() {
            return false;
        }
        let saved = self.controller.update(cx, |ctrl, cx| {
            ctrl.edit_queued_prompt(&target, &qid, next_text, cx)
        });
        self.editing_queue_id = None;
        if !saved {
            self.queue_edit_notice = Some(
                "Queued prompt already started running; edit was not applied to the active turn."
                    .to_string(),
            );
        } else {
            self.queue_edit_notice = None;
        }
        cx.notify();
        saved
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
        let mut text = self.textarea.read(cx).value().to_string();
        if text.trim().is_empty()
            && self.controller.read(cx).active_surface == ActiveSurface::Workbench
            && let Some((ref target, _)) = self.controller.read(cx).workbench_steering_target
        {
            text = self.controller.read(cx).workbench_steering_draft(target);
        }
        if text.trim().is_empty() {
            return;
        }

        if self.controller.read(cx).active_surface == ActiveSurface::Workbench {
            let Some((target, run_id)) = self.controller.read(cx).workbench_steering_target.clone()
            else {
                return;
            };
            self.last_synced_text = text.clone();
            let _ = self.controller.update(cx, |ctrl, cx| {
                ctrl.steer_active_run_async(target, run_id, Some(text), cx)
            });
            cx.notify();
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
        let d = ctrl.appearance.resolved_density();
        let surface = composer_surface(ctrl, theme.is_dark());
        let in_workbench = ctrl.active_surface == ActiveSurface::Workbench;
        let steering_target = ctrl.workbench_steering_target.clone();
        let steering_error = ctrl.workbench_steering_error.clone();
        let steering_in_flight = ctrl.workbench_steering_in_flight.is_some();
        let active_agent_runs = if in_workbench {
            ctrl.active_agent_runs()
        } else {
            Vec::new()
        };
        let steering_target_info = steering_target.as_ref().map(|(key, run_id)| {
            let thread = ctrl.catalog.thread(key);
            let title = thread
                .map(|t| t.title.clone())
                .unwrap_or_else(|| key.thread_id.as_str().to_string());
            let still_active = thread.is_some_and(|t| {
                t.active_run_id.as_ref() == Some(run_id)
                    && (t.run_phase.is_active()
                        || t.run_phase == platinum_core::stream::RunPhase::WaitingForUser)
            });
            let latest_stage = thread.and_then(|t| {
                t.steering_records
                    .iter()
                    .rev()
                    .find(|r| &r.target_run_id == run_id)
                    .map(|r| r.stage.clone())
            });
            (title, run_id.clone(), still_active, latest_stage)
        });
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
            model_unavailable,
            available_models,
            catalog_notice,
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
                    env.selected_model_unavailable,
                    env.available_models.clone(),
                    env.catalog_notice.clone(),
                    env.reasoning_effort,
                    env.selected_account.clone(),
                    env.available_accounts.clone(),
                    env.label.clone(),
                )
            })
            .unwrap_or_else(|| {
                (
                    "unavailable".to_string(),
                    true,
                    Vec::new(),
                    None,
                    ReasoningEffort::Medium,
                    AccountId::new("local"),
                    Vec::new(),
                    "Not connected".to_string(),
                )
            });

        let model_button_label = if model_unavailable {
            if model_label == "unavailable" {
                "No models advertised".to_string()
            } else {
                format!("{model_label} (unavailable)")
            }
        } else {
            model_label.clone()
        };
        let model_tooltip = if model_unavailable {
            "Saved model is not advertised by this environment — choose an available model"
        } else {
            "Choose model and provider account"
        };

        let ctrl_model = self.controller.clone();
        let ctrl_effort = self.controller.clone();
        let ctrl_mode = self.controller.clone();
        let ctrl_runtime = self.controller.clone();
        let ctrl_attach = self.controller.clone();
        let ctrl_voice = self.controller.clone();
        let ctrl_stop = self.controller.clone();
        let ctrl_restore = self.controller.clone();
        let ctrl_clear_steer = self.controller.clone();
        let ctrl_pick_steer = self.controller.clone();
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
        let active_branch_name = ctrl
            .selected_repo_id
            .as_ref()
            .and_then(|rid| ctrl.repo_statuses.get(rid))
            .and_then(|s| s.branch.clone());
        let active_repo_for_footer = active_repo_name.clone();

        let current_model_cmp = model_label;

        div()
            .id("platinum-composer")
            .key_context("PlatinumComposer")
            .w_full()
            .px(px(d.page_inset_x_px))
            .pb(px(d.composer_inset_y_px + 2.0))
            .pt_1()
            .when(!in_workbench, |el| el.bg(theme.background))
            .child(
                v_flex()
                    // The surface that paints the composer role (its outline, material and
                    // elevation), inside the padded strip `platinum-composer` names.
                    .id("platinum-composer-surface")
                    .test_support()
                    .w_full()
                    .max_w(rems(48.0))
                    .mx_auto()
                    .px(px(d.composer_inset_x_px))
                    .py(px(d.composer_inset_y_px))
                    .gap(px(d.control_gap_px))
                    .rounded(px(surface.as_ref().map_or(d.radius_lg_px, |s| s.radius)))
                    .border_1()
                    .map(|el| match &surface {
                        // An accepted or previewed design draws the composer role's outline,
                        // material and elevation. The border keeps its width, transparent, so
                        // the composer's content and send button do not move (DL-011).
                        Some(s) => el
                            .relative()
                            .border_color(transparent_black())
                            .shadow(s.shadows.clone())
                            .child(s.layer()),
                        // Without a design, the composer floats over the graph workbench.
                        None => el
                            .border_color(theme.border)
                            .bg(if in_workbench {
                                theme.popover.opacity(0.95)
                            } else {
                                theme.secondary
                            })
                            .when(in_workbench, |el| el.shadow_md()),
                    })
                    .when(in_workbench, |el| {
                        let c_clear = ctrl_clear_steer.clone();
                        let c_pick = ctrl_pick_steer.clone();
                        el.child(
                            v_flex()
                                .id("gwb-composer-steering-bar")
                                .gap_1p5()
                                .pb_1p5()
                                .border_b_1()
                                .border_color(theme.border)
                                .when_some(
                                    steering_target_info.clone(),
                                    |bar, (title, run_id, still_active, latest_stage)| {
                                        let timing = if still_active {
                                            "Apply to this run at its next checkpoint"
                                        } else {
                                            "Run ended — select another active run to steer"
                                        };
                                        let stage_text = latest_stage.as_ref().map(|s| match s {
                                            SteeringStage::PendingDelivery => {
                                                "Request sending (not yet accepted)".to_string()
                                            }
                                            SteeringStage::DeliveryUncertain {
                                                attempt_count,
                                                ..
                                            } => format!(
                                                "Delivery uncertain (attempt #{attempt_count} — retry reuses key)"
                                            ),
                                            SteeringStage::AcceptedQueued { .. } => {
                                                "Queued for next checkpoint (not yet applied)"
                                                    .to_string()
                                            }
                                            SteeringStage::Applied { .. } => {
                                                "Applied to run (awaiting changed output)"
                                                    .to_string()
                                            }
                                            SteeringStage::OutputAfterApplied { .. } => {
                                                "New output received after instruction".to_string()
                                            }
                                            SteeringStage::EffectVerified {
                                                correlation_ref,
                                                ..
                                            } => format!(
                                                "Verified effect in result ({correlation_ref})"
                                            ),
                                            SteeringStage::Rejected { code, .. } => {
                                                format!("Rejected by owner ({code})")
                                            }
                                            SteeringStage::UndeliveredOnRunEnd { .. } => {
                                                "Run ended before instruction was applied"
                                                    .to_string()
                                            }
                                        });
                                        bar.child(
                                            h_flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .flex_wrap()
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .flex_wrap()
                                                        .child(
                                                            div()
                                                                .id("gwb-composer-steering-recipient")
                                                                .aria_label(format!(
                                                                    "Recipient: {title} ({})",
                                                                    run_id.as_str()
                                                                ))
                                                                .child(
                                                                    Tag::info().xsmall().child(
                                                                        SharedString::from(format!(
                                                                            "Recipient: {title} ({})",
                                                                            run_id.as_str()
                                                                        )),
                                                                    ),
                                                                )
                                                                .test_support(),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(timing),
                                                        )
                                                        .when_some(stage_text, |row, st| {
                                                            let st_aria = st.clone();
                                                            row.child(
                                                                div()
                                                                    .id("gwb-composer-steering-stage")
                                                                    .aria_label(st_aria)
                                                                    .child(
                                                                        Tag::secondary()
                                                                            .xsmall()
                                                                            .child(
                                                                                SharedString::from(
                                                                                    st,
                                                                                ),
                                                                            ),
                                                                    )
                                                                    .test_support(),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    Button::new("gwb-steer-clear-target")
                                                        .xsmall()
                                                        .ghost()
                                                        .label("Clear target")
                                                        .on_click(move |_, _, cx| {
                                                            c_clear.update(cx, |ctrl, cx| {
                                                                ctrl.clear_workbench_steering_target(
                                                                    cx,
                                                                );
                                                            });
                                                        }),
                                                ),
                                        )
                                    },
                                )
                                .when(steering_target_info.is_none(), |bar| {
                                    if active_agent_runs.is_empty() {
                                        bar.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(
                                                    "No active agent run — local calculations run directly on the canvas.",
                                                ),
                                        )
                                    } else {
                                        bar.child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .flex_wrap()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("Choose an active run to steer:"),
                                                )
                                                .children(active_agent_runs.iter().map(
                                                    |(tkey, rid, title, _, _)| {
                                                        let k = tkey.clone();
                                                        let r = rid.clone();
                                                        let c = c_pick.clone();
                                                        Button::new(SharedString::from(format!(
                                                            "gwb-composer-pick-run-{}",
                                                            rid.as_str()
                                                        )))
                                                        .xsmall()
                                                        .outline()
                                                        .label(format!("{title} ({})", rid.as_str()))
                                                        .on_click(move |_, _, cx| {
                                                            let k = k.clone();
                                                            let r = r.clone();
                                                            c.update(cx, |ctrl, cx| {
                                                                ctrl.select_workbench_steering_target(
                                                                    k, r, cx,
                                                                );
                                                            });
                                                        })
                                                    },
                                                )),
                                        )
                                    }
                                })
                                .when_some(steering_error.clone(), |bar, err| {
                                    bar.child(
                                        div()
                                            .id("gwb-composer-steering-error")
                                            .aria_label(err.clone())
                                            .child(Alert::error(
                                                "gwb-composer-steering-error-alert",
                                                err,
                                            ))
                                            .test_support(),
                                    )
                                })
                                .test_support(),
                        )
                    })
                    .when(!in_workbench && is_archived, |el| {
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
                    .when_some(self.queue_edit_notice.clone(), |el, note| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                    })
                    .when(!queued_prompts.is_empty(), |el| {
                        let editing_id = self.editing_queue_id.clone();
                        let this_view = cx.entity();
                        let queue_input = self.queue_edit_input.clone();
                        let ctrl_queue_rm = self.controller.clone();
                        el.child(
                            v_flex()
                                .gap_1()
                                .pb_1p5()
                                .border_b_1()
                                .border_color(theme.border)
                                .children(queued_prompts.into_iter().map(move |qp| {
                                    let qid_rm = qp.queue_id.clone();
                                    let qid_edit = qp.queue_id.clone();
                                    let qtext_edit = qp.text.clone();
                                    let is_editing = editing_id.as_deref() == Some(qp.queue_id.as_str());
                                    let c_rm = ctrl_queue_rm.clone();
                                    let t_rm = thread_for_queue.clone();
                                    let v_edit = this_view.clone();
                                    let v_save = this_view.clone();
                                    let v_cancel = this_view.clone();
                                    let v_rm_clear = this_view.clone();

                                    if is_editing {
                                        h_flex()
                                            .py_1()
                                            .gap_1p5()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .flex_shrink_0()
                                                    .child("Queued"),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .child(Input::new(&queue_input).xsmall()),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_1()
                                                    .flex_shrink_0()
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "queue-save-{qid_edit}"
                                                        )))
                                                        .xsmall()
                                                        .primary()
                                                        .label("Save")
                                                        .on_click(move |_, _, cx| {
                                                            v_save.update(cx, |v, cx| {
                                                                v.save_queue_edit(cx);
                                                            });
                                                        }),
                                                    )
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "queue-cancel-{qid_edit}"
                                                        )))
                                                        .xsmall()
                                                        .ghost()
                                                        .label("Cancel")
                                                        .on_click(move |_, _, cx| {
                                                            v_cancel.update(cx, |v, cx| {
                                                                v.cancel_queue_edit(cx);
                                                            });
                                                        }),
                                                    ),
                                            )
                                    } else {
                                        h_flex()
                                            .py_0p5()
                                            .gap_2()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .gap_1p5()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .text_color(theme.muted_foreground)
                                                            .flex_shrink_0()
                                                            .child("Queued ·"),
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
                                                            .flex_shrink_0()
                                                            .child(format!(
                                                                "· {}",
                                                                qp.permission_mode.short_label()
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_0p5()
                                                    .flex_shrink_0()
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "queue-edit-{qid_edit}"
                                                        )))
                                                        .xsmall()
                                                        .ghost()
                                                        .label("Edit")
                                                        .tooltip("Edit queued prompt in place without replacing current draft")
                                                        .on_click(move |_, window, cx| {
                                                            let qid = qid_edit.clone();
                                                            let txt = qtext_edit.clone();
                                                            v_edit.update(cx, |v, cx| {
                                                                v.begin_queue_edit(
                                                                    qid, txt, window, cx,
                                                                );
                                                            });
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
                                                                    ctrl.remove_queued_prompt(
                                                                        &key, &qid_rm, cx,
                                                                    );
                                                                });
                                                            }
                                                            v_rm_clear.update(cx, |v, cx| {
                                                                if v.editing_queue_id.as_deref()
                                                                    == Some(qid_rm.as_str())
                                                                {
                                                                    v.editing_queue_id = None;
                                                                    cx.notify();
                                                                }
                                                            });
                                                        }),
                                                    ),
                                            )
                                    }
                                })),
                        )
                    })
                    .when(!attachments.is_empty(), |el| {
                        // Flattened attachment tokens inside the single composer boundary (`F04`, `P4-AT-14`, `P4-AT-15`)
                        let total_att = attachments.len();
                        let overflows = total_att > 4;
                        let expanded = overflows && self.attachments_expanded;
                        let shown = if overflows && !expanded { 3 } else { total_att };
                        let hidden_count = total_att.saturating_sub(shown);
                        el.child(
                            h_flex()
                                .pb_1()
                                .gap_2()
                                .flex_wrap()
                                .items_center()
                                .border_b_1()
                                .border_color(theme.border)
                                .children(attachments.into_iter().take(shown).map(|att| {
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
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(d.radius_sm_px))
                                        .bg(theme.list_active)
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(SharedString::from(label)),
                                        )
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
                                                        ctrl.remove_draft_attachment(
                                                            &key, &att_id, cx,
                                                        );
                                                    });
                                                }
                                            }),
                                        )
                                }))
                                .when(overflows, |row| {
                                    let (label, spoken) = if expanded {
                                        ("Show fewer".to_string(), "Show fewer attachments".to_string())
                                    } else {
                                        (
                                            format!("+{hidden_count} more"),
                                            format!("Show all {total_att} attachments"),
                                        )
                                    };
                                    row.child(
                                        Button::new("att-overflow")
                                            .xsmall()
                                            .ghost()
                                            .label(label)
                                            .accessibility_label(spoken)
                                            .aria_expanded(expanded)
                                            .track_focus(&self.attachment_overflow_focus)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.attachments_expanded =
                                                    !this.attachments_expanded;
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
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
                            .flex_wrap()
                            .gap(px(d.control_gap_px))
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
                                            .label(model_button_label)
                                            .icon(app_icon_name(AppIcon::ChevronDown))
                                            .tooltip(model_tooltip)
                                            .dropdown_menu_with_anchor(
                                                Anchor::BottomLeft,
                                                move |mut menu, _, _| {
                                                    menu = menu.label("Model");
                                                    if model_unavailable
                                                        && current_model_cmp != "unavailable"
                                                    {
                                                        menu = menu.item(
                                                            PopupMenuItem::new(format!(
                                                                "{current_model_cmp} (unavailable)"
                                                            ))
                                                            .checked(true)
                                                            .disabled(true),
                                                        );
                                                    }
                                                    if available_models.is_empty() {
                                                        menu = menu.item(
                                                            PopupMenuItem::new(
                                                                "No models advertised by server",
                                                            )
                                                            .disabled(true),
                                                        );
                                                    } else {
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
                                                    }
                                                    menu = menu.separator().label("Account");
                                                    if available_accounts.is_empty() {
                                                        menu = menu.item(
                                                            PopupMenuItem::new(
                                                                "No accounts advertised",
                                                            )
                                                            .disabled(true),
                                                        );
                                                    } else {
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
                                                    }
                                                    menu
                                                },
                                            ),
                                    )
                                    // The owner's model directory notice (`P4-AT-20`): an
                                    // outage or a missing default is said, not hidden.
                                    .when_some(catalog_notice, |row, notice| {
                                        row.child(
                                            div()
                                                .id("platinum-composer-catalog-notice")
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(notice)
                                                .test_support(),
                                        )
                                    })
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
                                    .when(in_workbench && steering_target_info.is_some(), |el| {
                                        el.child(
                                            Button::new("gwb-steer-send-btn")
                                                .primary()
                                                .xsmall()
                                                .disabled(steering_in_flight)
                                                .icon(app_icon_name(AppIcon::Send))
                                                .label(if steering_in_flight {
                                                    "Sending…"
                                                } else {
                                                    "Apply to this run"
                                                })
                                                .tooltip(
                                                    "Queue steering instruction for the named active run at its next checkpoint",
                                                )
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.submit_current_draft(window, cx);
                                                })),
                                        )
                                    })
                                    .when(
                                        !in_workbench
                                            && is_streaming
                                            && has_draft_text
                                            && !is_archived,
                                        |el| {
                                            el.child(
                                                Button::new("platinum-queue-btn")
                                                    .outline()
                                                    .xsmall()
                                                    .icon(app_icon_name(AppIcon::Queue))
                                                    .label("Queue")
                                                    .tooltip(
                                                        "Queue follow-up prompt after current turn",
                                                    )
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.submit_current_draft(window, cx);
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                    .when(!in_workbench && is_streaming, |el| {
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
                                    .when(!in_workbench && !is_streaming && !is_archived, |el| {
                                        el.child(
                                            Button::new("platinum-send-btn")
                                                .primary()
                                                .small()
                                                .rounded_full()
                                                .icon(app_icon_name(AppIcon::Send))
                                                .accessibility_label("Send prompt")
                                                .tooltip("Send prompt (Enter)")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.submit_current_draft(window, cx);
                                                })),
                                        )
                                    }),
                            ),
                    ),
            )
            // T3 Code oracle: quiet slim runtime + workspace branch context strip directly beneath composer
            .child(
                h_flex()
                    .w_full()
                    .max_w(rems(48.0))
                    .mx_auto()
                    .pt_1p5()
                    .px_1()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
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
                                            ctrl.open_devices_for_environment(eid.as_ref(), cx);
                                        });
                                    }),
                            )
                            .when_some(active_repo_for_footer, |row, repo_name| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground.opacity(0.6))
                                        .child("·"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(repo_name),
                                )
                            }),
                    )
                    .when_some(active_branch_name, |row, branch| {
                        row.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(gpui_kit::component::Icon::new(app_icon_name(AppIcon::GitBranch)).xsmall())
                                .child(branch),
                        )
                    }),
            )
            .test_support()
    }
}

/// The composer role's surface in the effective design (the active revision, or a staged
/// candidate in a workbench preview), or `None` when the built-in theme is showing.
#[must_use]
pub fn composer_surface(ctrl: &DesktopController, dark: bool) -> Option<RoleSurface> {
    let design = ctrl.appearance.effective_design()?;
    RoleSurface::resolve(
        &design.resolved,
        platinum_core::design::dl::Role::Composer,
        dark,
    )
    .map(|s| s.edge_role(platinum_core::design::dl::palette::ColorRole::ControlBorder))
}
