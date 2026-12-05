use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};

use crate::controller::DesktopController;

/// Persistent OS PTY terminal drawer bound to `TerminalRegistry` (`PTD-019`, `PTD-AT-12`).
///
/// Closing (`Detach pane`) destroys only the UI placement and leaves the OS child
/// process alive; `Terminate` explicitly terminates the underlying PTY process.
pub struct TerminalView {
    controller: Entity<DesktopController>,
    command_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl TerminalView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let command_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Send command to persistent OS PTY…")
        });
        let ctrl_for_input = controller.clone();
        let input_sub = cx.subscribe_in(
            &command_input,
            window,
            move |_, state, event: &InputEvent, window, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false
                    }
                ) {
                    let cmd = state.read(cx).value().to_string();
                    if !cmd.trim().is_empty() {
                        ctrl_for_input.update(cx, |ctrl, cx| {
                            if let Err(err) = ctrl.send_terminal_command(&cmd, cx) {
                                ctrl.last_error = Some(err.to_string());
                                cx.notify();
                            }
                        });
                        state.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                    }
                }
            },
        );
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());

        Self {
            controller,
            command_input,
            _subscriptions: vec![input_sub, ctrl_sub],
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let snap = self.controller.read(cx).active_terminal_snapshot();

        let ctrl_resize = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_detach = self.controller.clone();
        let ctrl_kill = self.controller.clone();
        let ctrl_run = self.controller.clone();
        let input_for_run = self.command_input.clone();

        v_flex()
            .id("platinum-terminal-panel")
            .w_full()
            .h(rems(15.5))
            .min_h(rems(10.0))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::SquareTerminal).xsmall())
                            .child(div().text_xs().font_semibold().child("Persistent Terminal"))
                            .when_some(snap.as_ref(), |el, s| {
                                let status_tag = if s.alive {
                                    Tag::success().outline().xsmall().child("PTY Live")
                                } else {
                                    Tag::secondary().xsmall().child("Exited")
                                };
                                el.child(status_tag).child(
                                    div()
                                        .text_xs()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "pid {} · {}×{} · epoch {} · {} B",
                                            s.pid, s.rows, s.cols, s.epoch.0, s.offset_end
                                        )),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("platinum-terminal-refresh")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .on_click(move |_, _, cx| {
                                        ctrl_refresh.update(cx, |_, cx| cx.notify());
                                    }),
                            )
                            .child(
                                Button::new("platinum-terminal-resize")
                                    .xsmall()
                                    .outline()
                                    .label("Resize 37×91")
                                    .on_click(move |_, _, cx| {
                                        ctrl_resize.update(cx, |ctrl, cx| {
                                            let _ = ctrl.resize_active_terminal(37, 91, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-terminal-detach")
                                    .xsmall()
                                    .outline()
                                    .label("Detach pane")
                                    .on_click(move |_, _, cx| {
                                        ctrl_detach.update(cx, |ctrl, cx| {
                                            let _ = ctrl.detach_terminal_pane(cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-terminal-terminate")
                                    .xsmall()
                                    .danger()
                                    .label("Terminate")
                                    .on_click(move |_, _, cx| {
                                        ctrl_kill.update(cx, |ctrl, cx| {
                                            let _ = ctrl.terminate_terminal_process(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .id("platinum-terminal-screen")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .bg(theme.background)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .child(SharedString::from(
                        snap.as_ref()
                            .map(|s| {
                                if s.screen_text.trim().is_empty() {
                                    "OS PTY attached. Enter a command below.".to_string()
                                } else {
                                    s.screen_text.clone()
                                }
                            })
                            .unwrap_or_else(|| "No active terminal session.".to_string()),
                    )),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child("$"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.command_input).small()),
                    )
                    .child(
                        Button::new("platinum-terminal-send")
                            .primary()
                            .xsmall()
                            .icon(IconName::Play)
                            .label("Run")
                            .on_click(move |_, window, cx| {
                                let cmd = input_for_run.read(cx).value().to_string();
                                if !cmd.trim().is_empty() {
                                    ctrl_run.update(cx, |ctrl, cx| {
                                        let _ = ctrl.send_terminal_command(&cmd, cx);
                                    });
                                    input_for_run.update(cx, |s, cx| {
                                        s.set_value(String::new(), window, cx);
                                    });
                                }
                            }),
                    ),
            )
    }
}
