//! Focused GPUI Kit 0.12.0 rendering & interactive control helpers for
//! [`PresenceBrowserView`] (`gpui-kit-design-guides`, `< CRAP 10` per function).

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseUpEvent, ObjectFit, ParentElement as _, ScrollEvent, SharedString, Styled,
    StyledImage as _, div, img, prelude::FluentBuilder as _, px,
};
use platinum_core::browser::{ActionReceipt, CoBrowseMode, TelegraphedIntent};
use platinum_core::identity::{PresentationId, ProgramId};
use platinum_core::theo_presence::{
    FormControlSpec, FormControlValue, InstrumentProjection, SharedDraftCheckpoint,
};
use platinum_core::xanadu::{MaintainedResponsibility, XanaduFinding};
use platinum_theo::runtime::AuthoredOperationRequest;
use platinum_theo::session::HardwareCapabilityStatus;
use platinum_theorem::resources::CanonicalObjectRecord;

#[cfg(target_os = "macos")]
use super::detached::build_direct_gpui_surface;
use super::{EndToEndFrameTelemetry, PresenceBrowserView};

impl PresenceBrowserView {
    pub(super) fn render_header_and_cobrowse_bar(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mode = self.cobrowse.mode;
        let control_gen = self.cobrowse.lease.control_generation.value();
        let detached = self.detached;
        let mirror_open = self.mirror_open;

        v_flex()
            .gap_2()
            .pb_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(self.page_title.clone()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if detached { "Detached" } else { "Pane" }),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("ptl-detach-btn")
                                    .xsmall()
                                    .ghost()
                                    .label(if detached { "Dock" } else { "Detach" })
                                    .accessibility_label(
                                        "Move live page between pane and detached view",
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = this.move_page_pane_detached(!this.detached, cx);
                                    })),
                            )
                            .child(
                                Button::new("ptl-mirror-btn")
                                    .xsmall()
                                    .when(mirror_open, |b| b.secondary())
                                    .when(!mirror_open, |b| b.ghost())
                                    .label("Mirror")
                                    .accessibility_label("Toggle read-only mirror")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = this.toggle_read_only_mirror(cx);
                                    })),
                            )
                            .child(
                                Button::new("ptl-close-panel-btn")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Close)
                                    .accessibility_label("Collapse browser and Theo panel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_open(false, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("ptl-cobrowse-watch")
                                    .xsmall()
                                    .when(mode == CoBrowseMode::AgentDrive, |b| b.secondary())
                                    .when(mode != CoBrowseMode::AgentDrive, |b| b.ghost())
                                    .label("Watch")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let run_id = this.active_controller_run_id(cx);
                                        let now_ms = super::now_unix_ms();
                                        this.cobrowse.set_mode(
                                            CoBrowseMode::AgentDrive,
                                            Some((this.theo.agent_id.clone(), run_id)),
                                            PresentationId::new("gpui-pane"),
                                            now_ms,
                                        );
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("ptl-cobrowse-pair")
                                    .xsmall()
                                    .when(mode == CoBrowseMode::Pair, |b| b.secondary())
                                    .when(mode != CoBrowseMode::Pair, |b| b.ghost())
                                    .label("Pair")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let run_id = this.active_controller_run_id(cx);
                                        let now_ms = super::now_unix_ms();
                                        this.cobrowse.set_mode(
                                            CoBrowseMode::Pair,
                                            Some((this.theo.agent_id.clone(), run_id)),
                                            PresentationId::new("gpui-pane"),
                                            now_ms,
                                        );
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("ptl-cobrowse-drive")
                                    .xsmall()
                                    .when(mode == CoBrowseMode::HumanDrive, |b| b.secondary())
                                    .when(mode != CoBrowseMode::HumanDrive, |b| b.ghost())
                                    .label("Drive")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cobrowse.human_input_interrupt(
                                            PresentationId::new("gpui-pane"),
                                            super::now_unix_ms(),
                                        );
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("gen {control_gen}")),
                            ),
                    )
                    .child(
                        Button::new("ptl-keep-btn")
                            .xsmall()
                            .warning()
                            .label("Keep")
                            .accessibility_label("Keep selected passage into Theorem")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.spawn_keep_from_ui(cx);
                            })),
                    ),
            )
    }

    pub(super) fn render_url_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("ptl-url-bar")
            .w_full()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.url_input).xsmall()),
            )
            .child(
                Button::new("ptl-url-go-btn")
                    .xsmall()
                    .outline()
                    .label("Go")
                    .accessibility_label("Navigate to URL")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let url = this.url_input.read(cx).value().to_string();
                        this.spawn_navigate_from_ui(url, cx);
                    })),
            )
            .child(
                Button::new("ptl-url-reload-btn")
                    .xsmall()
                    .ghost()
                    .label("Reload")
                    .accessibility_label("Reload active page")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.spawn_reload_from_ui(cx);
                    })),
            )
    }

    pub(super) fn render_status_notice(
        &self,
        notice: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .id("ptl-status-notice")
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(notice.to_string()),
            )
            .child(
                Button::new("ptl-dismiss-notice-btn")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Close)
                    .accessibility_label("Dismiss status notice")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.status_notice = None;
                        cx.notify();
                    })),
            )
    }

    pub(super) fn render_viewport_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let crashed = self.browser_crashed;
        let detached = self.detached;
        let mirror_open = self.mirror_open;
        let mirror_passes = self.mirror_lease_passes;
        let frame_img = self.rendered_frame.clone();
        let mirror_img = self.mirror_frame.clone();
        let e2e_caption = self
            .end_to_end_telemetry
            .as_ref()
            .map(EndToEndFrameTelemetry::summary_caption);
        #[cfg(target_os = "macos")]
        let direct_pane_leased = self.direct_pane_surface.clone();
        #[cfg(target_os = "macos")]
        let direct_mirror_leased = self.direct_mirror_surface.clone();
        let vp_focus = self.viewport_focus.clone();

        v_flex()
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(if crashed { theme.danger } else { theme.border })
            .bg(theme.secondary)
            .p_2()
            .when(crashed, |box_el| {
                box_el.child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child("Ladybird stopped. Workspace & drafts preserved."),
                        )
                        .child(
                            Button::new("ptl-relaunch-btn")
                                .xsmall()
                                .danger()
                                .label("Relaunch")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.spawn_relaunch_from_ui(cx);
                                })),
                        ),
                )
            })
            .when(!crashed, |box_el| {
                box_el
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(if self.page_url.is_empty() {
                                "Ready for Ladybird page".to_string()
                            } else {
                                self.page_url.clone()
                            }),
                    )
                    .when(detached, |el| {
                        el.child(
                            div()
                                .id("ptl-ladybird-detached-placeholder")
                                .w_full()
                                .p_3()
                                .rounded_sm()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    "Live page moved to detached native window (single canonical viewport owner)",
                                ),
                        )
                    })
                    .when(!detached, |el| {
                        let attach_handlers = |vp: gpui_kit::Stateful<gpui_kit::Div>,
                                               cx: &mut Context<Self>| {
                            let focus_click = vp_focus.clone();
                            vp.track_focus(&vp_focus)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                        window.focus(&focus_click, cx);
                                        this.forward_viewport_mouse_button(
                                            true,
                                            (f32::from(ev.position.x), f32::from(ev.position.y)),
                                            (416.0, 174.0),
                                            false,
                                            cx,
                                        );
                                    }),
                                )
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                                        this.forward_viewport_mouse_button(
                                            false,
                                            (f32::from(ev.position.x), f32::from(ev.position.y)),
                                            (416.0, 174.0),
                                            false,
                                            cx,
                                        );
                                    }),
                                )
                                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                    this.forward_viewport_scroll(ev, (416.0, 174.0), false, cx);
                                }))
                                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                    this.forward_viewport_key_down(ev, false, cx);
                                }))
                        };

                        #[cfg(target_os = "macos")]
                        if let Some(leased) = direct_pane_leased.clone() {
                            let vp = div()
                                .id("ptl-ladybird-viewport")
                                .w_full()
                                .h(px(176.0))
                                .rounded_sm()
                                .overflow_hidden()
                                .border_1()
                                .border_color(theme.border)
                                .child(build_direct_gpui_surface(&leased, ObjectFit::Contain));
                            return el.child(attach_handlers(vp, cx));
                        }
                        el.when_some(frame_img.clone(), |inner, rimg| {
                            let vp = div()
                                .id("ptl-ladybird-viewport")
                                .w_full()
                                .h(px(176.0))
                                .rounded_sm()
                                .overflow_hidden()
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    img(rimg)
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Contain),
                                );
                            inner.child(attach_handlers(vp, cx))
                        })
                    })
                    .when_some(e2e_caption, |el, caption| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(caption),
                        )
                    })
            })
            .when(mirror_open, |box_el| {
                box_el.child(
                    v_flex()
                        .mt_1()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .gap_1()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                            "Read-only mirror (independent gpui-mirror lease · {mirror_passes} passes, resize disabled)"
                        )))
                        .map(|el| {
                            #[cfg(target_os = "macos")]
                            if let Some(leased) = direct_mirror_leased.clone() {
                                return el.child(
                                    div()
                                        .id("ptl-ladybird-mirror")
                                        .w_full()
                                        .h(px(72.0))
                                        .rounded_sm()
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(theme.border)
                                        .child(build_direct_gpui_surface(&leased, ObjectFit::Contain)),
                                );
                            }
                            el.when_some(mirror_img, |inner, rimg| {
                                inner.child(
                                    div()
                                        .id("ptl-ladybird-mirror")
                                        .w_full()
                                        .h(px(72.0))
                                        .rounded_sm()
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(theme.border)
                                        .child(
                                            img(rimg)
                                                .w_full()
                                                .h_full()
                                                .object_fit(ObjectFit::Contain),
                                        ),
                                )
                            })
                        }),
                )
            })
    }

    pub(super) fn render_telegraphed_intent_card(
        &self,
        intent: TelegraphedIntent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let intent_id_ok = intent.intent_id.clone();
        let intent_id_deny = intent.intent_id.clone();
        v_flex()
            .gap_1p5()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.danger)
            .bg(theme.secondary)
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.foreground)
                    .child(format!(
                        "Theo intends: {} ({})",
                        intent.present_tense_summary, intent.target.label
                    )),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .when(intent.requires_approval, |row| {
                        row.child(
                            Button::new("ptl-approve-intent")
                                .xsmall()
                                .danger()
                                .label("Approve")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.approve_and_spawn_telegraphed_intent(
                                        intent_id_ok.clone(),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("ptl-decline-intent")
                                .xsmall()
                                .ghost()
                                .label("Decline")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cobrowse.decide_approval(
                                        intent_id_deny.clone(),
                                        false,
                                        super::now_unix_ms(),
                                    );
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("ptl-takeover-btn")
                            .xsmall()
                            .outline()
                            .label("Take Over")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cobrowse.human_input_interrupt(
                                    PresentationId::new("gpui-pane"),
                                    super::now_unix_ms(),
                                );
                                cx.notify();
                            })),
                    ),
            )
    }

    pub(super) fn render_pending_form_approval_card(
        &self,
        program_id: &ProgramId,
        req: &AuthoredOperationRequest,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let desc = match req {
            AuthoredOperationRequest::UpdateBoundObject {
                resource_ref,
                summary,
                ..
            } => format!("{summary} on {resource_ref}"),
            AuthoredOperationRequest::PostXanaduFinding { resource_ref, .. } => {
                format!("Publish Xanadu finding on {resource_ref}")
            }
            AuthoredOperationRequest::RequestResponsibility {
                subject_resource,
                title,
                ..
            } => format!("Register responsibility \"{title}\" on {subject_resource}"),
            AuthoredOperationRequest::ObservePage { selector, .. } => {
                format!("Observe page selector {selector}")
            }
        };
        v_flex()
            .id("ptl-form-approval-card")
            .gap_1p5()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.danger)
            .bg(theme.secondary)
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.foreground)
                    .child(format!("Approval required ({program_id}): {desc}")),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .child(
                        Button::new("ptl-approve-form-op")
                            .xsmall()
                            .danger()
                            .label("Approve")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.decide_pending_form_approval_async(true, cx);
                            })),
                    )
                    .child(
                        Button::new("ptl-deny-form-op")
                            .xsmall()
                            .ghost()
                            .label("Decline")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.decide_pending_form_approval_async(false, cx);
                            })),
                    ),
            )
    }

    pub(super) fn render_theo_and_authored_form(
        &self,
        active_form: Option<InstrumentProjection>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let primary_activity = self.theo.primary_activity();
        let audio_active = self.theo.audio.active;
        let capture_active = self.theo.capture.active;
        let rune_status = self.rune_companion_status_label();

        v_flex()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(format!("Theo · {}", self.theo.agent_id)),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        match primary_activity {
                            Some((act, form)) => format!("{form} ({act})"),
                            None => format!("{:?}", self.theo.quiet.posture),
                        },
                    )),
            )
            .child(
                div()
                    .id("ptl-rune-companion-status")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(rune_status),
            )
            .when(audio_active || capture_active, |box_el| {
                box_el.child(
                    h_flex()
                        .gap_1p5()
                        .when(audio_active, |r| {
                            r.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.background)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(match self.theo.audio.capability {
                                        HardwareCapabilityStatus::Unmetered { .. } => {
                                            "Boombox active (unmetered)"
                                        }
                                        _ => "Boombox active",
                                    }),
                            )
                        })
                        .when(capture_active, |r| {
                            r.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.background)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Capture active"),
                            )
                        }),
                )
            })
            .when_some(active_form, |box_el, proj| {
                let pid = proj.program_id.clone();
                let rendered_controls: Vec<AnyElement> = proj
                    .controls
                    .into_iter()
                    .map(|ctrl| self.render_single_form_control(&pid, ctrl, cx))
                    .collect();
                box_el.child(
                    v_flex()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .gap_1p5()
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .child(proj.title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("rev {}", proj.revision.value())),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(proj.subtitle),
                        )
                        .children(rendered_controls),
                )
            })
    }

    fn render_single_form_control(
        &self,
        pid: &ProgramId,
        ctrl: FormControlSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        match ctrl {
            FormControlSpec::Select {
                control_id,
                label,
                options,
                selected,
            } => {
                let option_buttons: Vec<AnyElement> = options
                    .into_iter()
                    .map(|opt| {
                        let is_sel = opt == selected;
                        let pid_c = pid.clone();
                        let cid_c = control_id.clone();
                        let opt_c = opt.clone();
                        Button::new(SharedString::from(format!(
                            "ptl-form-select-{control_id}-{opt}"
                        )))
                        .xsmall()
                        .when(is_sel, |b| b.secondary())
                        .when(!is_sel, |b| b.ghost())
                        .label(opt)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.dispatch_authored_control_from_ui(
                                pid_c.clone(),
                                &cid_c,
                                FormControlValue::Text(opt_c.clone()),
                                cx,
                            );
                        }))
                        .into_any_element()
                    })
                    .collect();
                v_flex()
                    .id(SharedString::from(format!("ptl-form-ctrl-{control_id}")))
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .gap_1()
                            .children(option_buttons),
                    )
                    .into_any_element()
            }
            FormControlSpec::Slider {
                control_id,
                label,
                min,
                max,
                step,
                value,
            } => {
                let eff_step = if step > 0.0 { step } else { 0.05 };
                let dec_val = (value - eff_step).clamp(min, max);
                let inc_val = (value + eff_step).clamp(min, max);
                let pid_dec = pid.clone();
                let cid_dec = control_id.clone();
                let pid_inc = pid.clone();
                let cid_inc = control_id.clone();
                h_flex()
                    .id(SharedString::from(format!("ptl-form-ctrl-{control_id}")))
                    .items_center()
                    .justify_between()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!("{label}: {value:.2}")),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "ptl-form-slider-dec-{control_id}"
                                )))
                                .xsmall()
                                .ghost()
                                .label("−")
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let _ = this.dispatch_authored_control_from_ui(
                                            pid_dec.clone(),
                                            &cid_dec,
                                            FormControlValue::Number(dec_val),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "ptl-form-slider-inc-{control_id}"
                                )))
                                .xsmall()
                                .ghost()
                                .label("+")
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let _ = this.dispatch_authored_control_from_ui(
                                            pid_inc.clone(),
                                            &cid_inc,
                                            FormControlValue::Number(inc_val),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .into_any_element()
            }
            FormControlSpec::TextNote {
                control_id,
                label,
                text,
            } => {
                let input_el = if let Some((input_entity, _)) = self
                    .text_note_inputs
                    .get(&(pid.clone(), control_id.clone()))
                {
                    Input::new(input_entity).xsmall().into_any_element()
                } else {
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(text)
                        .into_any_element()
                };
                v_flex()
                    .id(SharedString::from(format!("ptl-form-ctrl-{control_id}")))
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(input_el)
                    .into_any_element()
            }
            FormControlSpec::Toggle {
                control_id,
                label,
                value,
            } => {
                let pid_t = pid.clone();
                let cid_t = control_id.clone();
                let next = !value;
                h_flex()
                    .id(SharedString::from(format!("ptl-form-ctrl-{control_id}")))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(
                        Button::new(SharedString::from(format!("ptl-form-toggle-{control_id}")))
                            .xsmall()
                            .when(value, |b| b.secondary())
                            .when(!value, |b| b.outline())
                            .label(if value { "On" } else { "Off" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.dispatch_authored_control_from_ui(
                                    pid_t.clone(),
                                    &cid_t,
                                    FormControlValue::Bool(next),
                                    cx,
                                );
                            })),
                    )
                    .into_any_element()
            }
            FormControlSpec::ActionButton {
                control_id, label, ..
            } => {
                let pid_click = pid.clone();
                let cid_click = control_id.clone();
                Button::new(SharedString::from(format!("ptl-form-btn-{control_id}")))
                    .xsmall()
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.dispatch_authored_control_from_ui(
                            pid_click.clone(),
                            &cid_click,
                            FormControlValue::Trigger,
                            cx,
                        );
                    }))
                    .into_any_element()
            }
        }
    }

    pub(super) fn render_shared_object_card(
        &self,
        obj: CanonicalObjectRecord,
        unsaved_draft: Option<SharedDraftCheckpoint>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(format!("Shared Object · {}", obj.title)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("rev {}", obj.revision.value())),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(obj.body),
            )
            .when_some(unsaved_draft, |el, draft| {
                el.child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .pt_1()
                        .child(div().text_xs().text_color(theme.warning).child(format!(
                            "Unsaved draft (base rev {})",
                            draft.base_revision.value()
                        )))
                        .child(
                            Button::new("ptl-adopt-draft-btn")
                                .xsmall()
                                .outline()
                                .label("Adopt Draft")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.spawn_adopt_draft_from_ui(cx);
                                })),
                        ),
                )
            })
    }

    pub(super) fn render_findings_section(
        &self,
        findings: Vec<XanaduFinding>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child("Xanadu Findings"),
            )
            .children(findings.into_iter().map(move |f| {
                v_flex()
                    .id(SharedString::from(format!(
                        "ptl-finding-{}",
                        f.annotation_id
                    )))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(format!(
                                "{} · {:?} (rev {})",
                                f.author_label,
                                f.pointer.resolution_status,
                                f.pointer.pinned_revision.value()
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(f.body),
                    )
            }))
    }

    pub(super) fn render_responsibilities_section(
        &self,
        responsibilities: Vec<MaintainedResponsibility>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child("Maintained Responsibilities"),
            )
            .children(responsibilities.into_iter().map(move |r| {
                let summary = r
                    .last_receipt
                    .as_ref()
                    .map(|rcpt| rcpt.summary.clone())
                    .unwrap_or_else(|| "Watching bound sources".into());
                v_flex()
                    .id(SharedString::from(format!(
                        "ptl-resp-{}",
                        r.responsibility_id.as_str()
                    )))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(r.title),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{:?}", r.status)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(summary),
                    )
            }))
    }

    pub(super) fn render_receipts_section(
        &self,
        receipts: Vec<ActionReceipt>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child("Receipts"),
            )
            .children(receipts.into_iter().map(|r| {
                let rid = r.receipt_id.clone();
                v_flex()
                    .id(SharedString::from(format!("ptl-receipt-{}", r.receipt_id)))
                    .p_1p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.border)
                    .gap_0p5()
                    .child(
                        Button::new(SharedString::from(format!(
                            "ptl-receipt-toggle-{}",
                            r.receipt_id
                        )))
                        .xsmall()
                        .ghost()
                        .justify_start()
                        .label(format!("{} · {:?}", r.summary, r.outcome))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.cobrowse.toggle_receipt_expanded(&rid);
                            cx.notify();
                        })),
                    )
                    .when(r.expanded, |box_el| {
                        box_el.child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(r.detail),
                        )
                    })
            }))
    }
}
