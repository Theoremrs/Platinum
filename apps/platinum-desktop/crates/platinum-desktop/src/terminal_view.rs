use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, App, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled, Subscription, Window, canvas, div, prelude::FluentBuilder as _,
};

use crate::controller::DesktopController;

/// Direct-input persistent OS PTY terminal drawer bound to `TerminalRegistry`
/// (`PTD-019`, `PTD-AT-12`).
///
/// Design principles:
/// - Type directly into the terminal canvas (Enter, Backspace, Ctrl+C, Paste,
///   arrows, and printable characters forward straight into the live OS PTY).
/// - Resizing the pane automatically resizes the OS PTY (`TIOCSWINSZ`).
/// - Calm header displays session name, machine, and directory; PID/dimensions/
///   epoch/bytes and destructive "End session" live on demand inside the session
///   menu/details drawer so closing a pane vs ending a session is unmistakable.
pub struct TerminalView {
    controller: Entity<DesktopController>,
    focus_handle: FocusHandle,
    last_measured_px: Option<(u32, u32)>,
    _subscription: Subscription,
}

impl TerminalView {
    pub fn new(
        controller: Entity<DesktopController>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());
        Self {
            controller,
            focus_handle: cx.focus_handle(),
            last_measured_px: None,
            _subscription: ctrl_sub,
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;

        // Cmd+V pastes clipboard directly into the PTY.
        if ks.modifiers.platform && ks.key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                let bytes = text.as_bytes().to_vec();
                self.controller.update(cx, |ctrl, cx| {
                    let _ = ctrl.send_terminal_bytes(&bytes, cx);
                });
            }
            return;
        }
        // Let other Cmd shortcuts propagate to the workbench.
        if ks.modifiers.platform {
            return;
        }

        let bytes: Option<Vec<u8>> = if ks.modifiers.control {
            match ks.key.as_str() {
                "c" => Some(vec![0x03]), // SIGINT
                "d" => Some(vec![0x04]), // EOF
                "l" => Some(vec![0x0c]), // Clear screen
                "z" => Some(vec![0x1a]), // SIGTSTP
                _ => None,
            }
        } else {
            match ks.key.as_str() {
                "enter" => Some(vec![b'\r']),
                "backspace" => Some(vec![0x7f]),
                "tab" => Some(vec![b'\t']),
                "escape" => Some(vec![0x1b]),
                "up" => Some(b"\x1b[A".to_vec()),
                "down" => Some(b"\x1b[B".to_vec()),
                "right" => Some(b"\x1b[C".to_vec()),
                "left" => Some(b"\x1b[D".to_vec()),
                _ => ks.key_char.as_ref().map(|s| s.as_bytes().to_vec()),
            }
        };

        if let Some(payload) = bytes {
            self.controller.update(cx, |ctrl, cx| {
                let _ = ctrl.send_terminal_bytes(&payload, cx);
            });
            cx.stop_propagation();
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let snap = ctrl.active_terminal_snapshot();
        let details_open = ctrl.terminal_details_open;
        let cwd_label = ctrl.terminal_cwd_label.clone();
        let machine_label = ctrl
            .active_environment
            .as_ref()
            .and_then(|eid| ctrl.environments.get(eid))
            .map(|e| e.label.clone())
            .unwrap_or_else(|| "This Mac".to_string());
        let is_focused = self.focus_handle.is_focused(window);

        let ctrl_details = self.controller.clone();
        let ctrl_detach = self.controller.clone();
        let ctrl_kill_menu = self.controller.clone();
        let ctrl_kill_details = self.controller.clone();
        let ctrl_detach_menu = self.controller.clone();
        let ctrl_resize = self.controller.clone();
        let this_entity = cx.entity();
        let focus_on_click = self.focus_handle.clone();

        let status_text = match snap.as_ref() {
            Some(s) if s.alive => "Running",
            Some(_) => "Exited",
            None => "No session",
        };

        v_flex()
            .id("platinum-terminal-panel")
            .size_full()
            .min_h_0()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_color(theme.foreground)
            .child(
                // Calm minimal header: session name, machine, directory; technical state & End session on demand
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
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::SquareTerminal).xsmall())
                            .child(div().text_xs().font_semibold().child("Terminal"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(format!("{machine_label} · {cwd_label} · {status_text}")),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new("platinum-terminal-menu")
                                    .xsmall()
                                    .ghost()
                                    .label("Session")
                                    .icon(IconName::ChevronDown)
                                    .dropdown_menu_with_anchor(
                                        Anchor::TopRight,
                                        move |menu, _, _| {
                                            let c_det = ctrl_details.clone();
                                            let c_close = ctrl_detach_menu.clone();
                                            let c_end = ctrl_kill_menu.clone();
                                            menu.item(
                                                PopupMenuItem::new(if details_open {
                                                    "Hide technical details"
                                                } else {
                                                    "Inspect session details"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    c_det.update(cx, |ctrl, cx| {
                                                        ctrl.terminal_details_open =
                                                            !ctrl.terminal_details_open;
                                                        cx.notify();
                                                    });
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new("Close pane (keep running)")
                                                    .on_click(move |_, _, cx| {
                                                        c_close.update(cx, |ctrl, cx| {
                                                            let _ = ctrl.detach_terminal_pane(cx);
                                                        });
                                                    }),
                                            )
                                            .separator()
                                            .item(
                                                PopupMenuItem::new("End terminal session")
                                                    .danger()
                                                    .on_click(move |_, _, cx| {
                                                        c_end.update(cx, |ctrl, cx| {
                                                            let _ =
                                                                ctrl.terminate_terminal_process(cx);
                                                        });
                                                    }),
                                            )
                                        },
                                    ),
                            )
                            .child(
                                Button::new("platinum-terminal-detach")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::X)
                                    .on_click(move |_, _, cx| {
                                        ctrl_detach.update(cx, |ctrl, cx| {
                                            let _ = ctrl.detach_terminal_pane(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .when(details_open, |el| {
                el.child(
                    h_flex()
                        .px_3()
                        .py_1p5()
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(
                                    snap.as_ref()
                                        .map(|s| {
                                            format!(
                                                "pid {} · {}×{} · epoch {} · {} B",
                                                s.pid, s.rows, s.cols, s.epoch.0, s.offset_end
                                            )
                                        })
                                        .unwrap_or_else(|| "No active process".to_string()),
                                ),
                        )
                        .child(
                            Button::new("platinum-terminal-terminate")
                                .xsmall()
                                .danger()
                                .label("End session")
                                .on_click(move |_, _, cx| {
                                    ctrl_kill_details.update(cx, |ctrl, cx| {
                                        let _ = ctrl.terminate_terminal_process(cx);
                                    });
                                }),
                        ),
                )
            })
            .child(
                // Directly operable keyboard-focused terminal canvas + auto pane-size PTY resize
                div()
                    .id("platinum-terminal-screen")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_focus(&self.focus_handle)
                    .on_key_down(cx.listener(Self::handle_key_down))
                    .on_click(move |_, window, cx| {
                        window.focus(&focus_on_click, cx);
                    })
                    .px_3p5()
                    .py_2p5()
                    .bg(theme.background)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .cursor_text()
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let w = f32::from(bounds.size.width).round().max(1.0) as u32;
                                let h = f32::from(bounds.size.height).round().max(1.0) as u32;
                                let prev = this_entity.read(cx).last_measured_px;
                                if prev != Some((w, h)) && w > 80 && h > 40 {
                                    this_entity.update(cx, |v, _| {
                                        v.last_measured_px = Some((w, h));
                                    });
                                    ctrl_resize.update(cx, |ctrl, cx| {
                                        ctrl.resize_terminal_for_pane(w as f32, h as f32, cx);
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        v_flex().gap_0p5().child(SharedString::from(
                            snap.as_ref()
                                .map(|s| {
                                    if s.screen_text.trim().is_empty() {
                                        if is_focused {
                                            "Terminal ready — type directly to send commands…".to_string()
                                        } else {
                                            "Click here and type directly into the terminal session…".to_string()
                                        }
                                    } else {
                                        s.screen_text.clone()
                                    }
                                })
                                .unwrap_or_else(|| "No active terminal session.".to_string()),
                        )),
                    ),
            )
    }
}
