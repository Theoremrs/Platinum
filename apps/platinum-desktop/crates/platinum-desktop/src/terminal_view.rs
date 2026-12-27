use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollDelta,
    ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window,
    canvas, div, hsla, prelude::FluentBuilder as _, px, rgb,
};
use platinum_theorem::terminal::{TerminalColor, TerminalRow, TerminalSessionSnapshot};

use crate::controller::DesktopController;
use crate::icons::{AppIcon, app_icon_name};

/// Complete styled ANSI/256/RGB direct-input persistent OS PTY terminal panel
/// with multi-session tabs, Processes/Tasks inspector, scrollback search,
/// chunked UTF-8 bracketed paste, and full TUI key isolation (`PTD-019`, `P3-09`,
/// `P3-AT-22`, `P3-AT-23`).
pub struct TerminalView {
    controller: Entity<DesktopController>,
    focus_handle: FocusHandle,
    search_input: Entity<InputState>,
    last_measured_px: Option<(u32, u32)>,
    _subscriptions: Vec<Subscription>,
}

impl TerminalView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find in terminal output…"));
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());
        let ctrl_search = controller.clone();
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            move |_this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let q = state.read(cx).value().to_string();
                    ctrl_search.update(cx, |ctrl, cx| {
                        ctrl.search_active_terminal(q, cx);
                    });
                }
            },
        );
        Self {
            controller,
            focus_handle: cx.focus_handle(),
            search_input,
            last_measured_px: None,
            _subscriptions: vec![ctrl_sub, search_sub],
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;

        // Cmd+V routes through UTF-8 scalar-boundary chunked bracketed paste (`P3-AT-23`).
        if ks.modifiers.platform && ks.key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                self.controller.update(cx, |ctrl, cx| {
                    let _ = ctrl.paste_terminal_text(&text, cx);
                });
                cx.stop_propagation();
            }
            return;
        }
        // Cmd+C copies visible terminal viewport when focused.
        if ks.modifiers.platform && ks.key.eq_ignore_ascii_case("c") {
            if let Some(snap) = self.controller.read(cx).active_terminal_snapshot() {
                cx.write_to_clipboard(ClipboardItem::new_string(snap.screen_text));
                cx.stop_propagation();
            }
            return;
        }
        // Let other Cmd shortcuts propagate to the workbench.
        if ks.modifiers.platform {
            return;
        }

        let app_cursor = self
            .controller
            .read(cx)
            .active_terminal_snapshot()
            .is_some_and(|s| s.application_cursor);

        let bytes: Option<Vec<u8>> = if ks.modifiers.control {
            // Forward full Ctrl+A..Z control codes (`0x01`..`0x1a`) so TUI apps
            // (`tmux` Ctrl+B, `vim`, `htop`, shells) work cleanly without shortcut theft!
            if ks.key.len() == 1 {
                let b = ks.key.as_bytes()[0].to_ascii_lowercase();
                if b.is_ascii_lowercase() {
                    Some(vec![b - b'a' + 1])
                } else {
                    match b {
                        b'[' => Some(vec![0x1b]),
                        b'\\' => Some(vec![0x1c]),
                        b']' => Some(vec![0x1d]),
                        _ => None,
                    }
                }
            } else {
                None
            }
        } else if ks.modifiers.alt {
            ks.key_char.as_ref().map(|s| {
                let mut out = vec![0x1b];
                out.extend_from_slice(s.as_bytes());
                out
            })
        } else {
            match ks.key.as_str() {
                "enter" => Some(vec![b'\r']),
                "backspace" => Some(vec![0x7f]),
                "delete" => Some(b"\x1b[3~".to_vec()),
                "tab" if ks.modifiers.shift => Some(b"\x1b[Z".to_vec()),
                "tab" => Some(vec![b'\t']),
                "escape" => Some(vec![0x1b]),
                "up" => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }.to_vec()),
                "down" => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }.to_vec()),
                "right" => Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" }.to_vec()),
                "left" => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }.to_vec()),
                "home" => Some(b"\x1b[H".to_vec()),
                "end" => Some(b"\x1b[F".to_vec()),
                "pageup" => Some(b"\x1b[5~".to_vec()),
                "pagedown" => Some(b"\x1b[6~".to_vec()),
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

    fn handle_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let dy = match event.delta {
            ScrollDelta::Pages(p) => (p.y
                * self
                    .controller
                    .read(cx)
                    .active_terminal_snapshot()
                    .map_or(0.0, |s| s.rows as f32))
            .round() as isize,
            ScrollDelta::Lines(p) => p.y.round() as isize * 3,
            ScrollDelta::Pixels(p) => (f32::from(p.y) / 14.0).round() as isize,
        };
        if dy != 0 {
            self.controller.update(cx, |ctrl, cx| {
                ctrl.scroll_terminal(dy, cx);
            });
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
        let all_sessions = ctrl.all_terminal_snapshots();
        let details_open = ctrl.terminal_details_open;
        let processes_open = ctrl.terminal_processes_open;
        let search_open = ctrl.terminal_search_open;
        let search_matches = ctrl.terminal_search_matches.clone();
        let term_font_px = ctrl.appearance.active().terminal_font_size_px;
        let term_font_family = ctrl.appearance.active().terminal_font_family.clone();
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
        let ctrl_new_tab = self.controller.clone();
        let ctrl_proc = self.controller.clone();
        let ctrl_search_toggle = self.controller.clone();
        let ctrl_jump_bottom = self.controller.clone();
        let this_entity = cx.entity();
        let focus_on_click = self.focus_handle.clone();

        let status_text = match snap.as_ref() {
            Some(s) if s.alive => {
                if s.alternate_screen {
                    "Running · TUI"
                } else {
                    "Running"
                }
            }
            Some(s) => match s.exit_code {
                Some(0) => "Exited (0)",
                Some(_) => "Exited",
                None => "Exited",
            },
            None => "No session",
        };
        let scrollback_offset = snap.as_ref().map_or(0, |s| s.scrollback_offset);

        v_flex()
            .id("platinum-terminal-panel")
            .size_full()
            .min_h_0()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_color(theme.foreground)
            // Compact multi-session tab bar + quiet controls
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
                            .min_w_0()
                            .gap_1p5()
                            .items_center()
                            .child(Icon::new(app_icon_name(AppIcon::Terminal)).xsmall())
                            .children(all_sessions.iter().enumerate().map(|(ix, s)| {
                                let is_active =
                                    snap.as_ref().is_some_and(|a| a.session_id == s.session_id);
                                let c_sel = self.controller.clone();
                                let sid = s.session_id.clone();
                                let dot_color = if s.alive {
                                    theme.success
                                } else {
                                    theme.muted_foreground
                                };
                                Button::new(SharedString::from(format!("term-tab-{ix}")))
                                    .xsmall()
                                    .when(is_active, |b| b.secondary())
                                    .when(!is_active, |b| b.ghost())
                                    .label(format!(
                                        "{} {}",
                                        if s.alive { "●" } else { "○" },
                                        s.cwd_display
                                            .as_deref()
                                            .unwrap_or(&format!("Shell {}", ix + 1))
                                    ))
                                    .text_color(if is_active {
                                        theme.foreground
                                    } else {
                                        dot_color
                                    })
                                    .on_click(move |_, _, cx| {
                                        c_sel.update(cx, |ctrl, cx| {
                                            ctrl.select_terminal_session(sid.clone(), cx);
                                        });
                                    })
                            }))
                            .child(
                                Button::new("platinum-terminal-new-session")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Plus))
                                    .accessibility_label("New terminal session")
                                    .tooltip("New terminal session")
                                    .on_click(move |_, _, cx| {
                                        ctrl_new_tab.update(cx, |ctrl, cx| {
                                            let _ = ctrl.open_new_terminal_session(cx);
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(format!(
                                        "{machine_label} · {cwd_label} · {status_text}"
                                    )),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .when(scrollback_offset > 0, |el| {
                                el.child(
                                    Button::new("platinum-terminal-bottom")
                                        .xsmall()
                                        .secondary()
                                        .label(format!("↑{scrollback_offset} · Live"))
                                        .on_click(move |_, _, cx| {
                                            ctrl_jump_bottom.update(cx, |ctrl, cx| {
                                                if let Some(ref sid) = ctrl.active_terminal {
                                                    let _ = ctrl.terminals.set_scrollback(sid, 0);
                                                    cx.notify();
                                                }
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("platinum-terminal-search-toggle")
                                    .xsmall()
                                    .when(search_open, |b| b.secondary())
                                    .when(!search_open, |b| b.ghost())
                                    .icon(app_icon_name(AppIcon::Search))
                                    .accessibility_label("Search terminal")
                                    .tooltip("Search scrollback")
                                    .on_click(move |_, _, cx| {
                                        ctrl_search_toggle.update(cx, |ctrl, cx| {
                                            ctrl.terminal_search_open = !ctrl.terminal_search_open;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-terminal-processes")
                                    .xsmall()
                                    .when(processes_open, |b| b.secondary())
                                    .when(!processes_open, |b| b.ghost())
                                    .label(format!("Tasks ({})", all_sessions.len()))
                                    .on_click(move |_, _, cx| {
                                        ctrl_proc.update(cx, |ctrl, cx| {
                                            ctrl.terminal_processes_open =
                                                !ctrl.terminal_processes_open;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-terminal-menu")
                                    .xsmall()
                                    .ghost()
                                    .label("Session")
                                    .icon(app_icon_name(AppIcon::ChevronDown))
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
                                                PopupMenuItem::new(
                                                    "Close pane (keeps running while app stays open)",
                                                )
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
                                    .icon(app_icon_name(AppIcon::Close))
                                    .accessibility_label("Hide terminal pane")
                                    .tooltip("Hide pane — in-process PTY keeps running while Platinum stays open (ends when app quits)")
                                    .on_click(move |_, _, cx| {
                                        ctrl_detach.update(cx, |ctrl, cx| {
                                            let _ = ctrl.detach_terminal_pane(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            // Optional scrollback search strip
            .when(search_open, |el| {
                el.child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            div()
                                .w(px(260.0))
                                .child(Input::new(&self.search_input).xsmall().cleanable(true)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(if search_matches.is_empty() {
                                    "0 matches".to_string()
                                } else {
                                    format!(
                                        "{} matches — {}",
                                        search_matches.len(),
                                        search_matches.last().cloned().unwrap_or_default()
                                    )
                                }),
                        ),
                )
            })
            // Optional Processes / Tasks inspector showing all sessions honestly
            .when(processes_open, |el| {
                el.child(
                    v_flex()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .children(all_sessions.iter().enumerate().map(|(ix, s)| {
                            let c_stop = self.controller.clone();
                            let c_open = self.controller.clone();
                            let sid_stop = s.session_id.clone();
                            let sid_open = s.session_id.clone();
                            h_flex()
                                .px_2()
                                .py_1()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .rounded_sm()
                                .bg(theme.sidebar)
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .gap_2()
                                        .items_center()
                                        .child(div().size(px(7.0)).rounded_full().bg(if s.alive {
                                            theme.success
                                        } else {
                                            theme.muted_foreground
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .truncate()
                                                .child(s.command_label.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(format!(
                                                    "{} · pid {} · {} · {}",
                                                    s.cwd_display.as_deref().unwrap_or("workspace"),
                                                    s.pid,
                                                    s.backend_kind.label(),
                                                    if s.alive {
                                                        "Running".to_string()
                                                    } else {
                                                        format!(
                                                            "Exited ({})",
                                                            s.exit_code.unwrap_or(0)
                                                        )
                                                    }
                                                )),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "proc-focus-{ix}"
                                            )))
                                            .xsmall()
                                            .ghost()
                                            .label("Show")
                                            .on_click(move |_, _, cx| {
                                                c_open.update(cx, |ctrl, cx| {
                                                    ctrl.select_terminal_session(
                                                        sid_open.clone(),
                                                        cx,
                                                    );
                                                });
                                            }),
                                        )
                                        .when(s.alive, |el| {
                                            el.child(
                                                Button::new(SharedString::from(format!(
                                                    "proc-stop-{ix}"
                                                )))
                                                .xsmall()
                                                .danger()
                                                .label("Stop")
                                                .on_click(move |_, _, cx| {
                                                    c_stop.update(cx, |ctrl, cx| {
                                                        let _ = ctrl
                                                            .terminate_terminal_session_by_id(
                                                                &sid_stop, cx,
                                                            );
                                                    });
                                                }),
                                            )
                                        }),
                                )
                        })),
                )
            })
            // Optional technical session details drawer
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
                                .child(match snap.as_ref() {
                                    Some(s) => format!(
                                        "{} (in-process; ends on app quit) · PID {} · gen {} · {}×{} · epoch {} · {} B · {}",
                                        s.backend_kind.label(),
                                        s.pid,
                                        s.process_generation,
                                        s.cols,
                                        s.rows,
                                        s.epoch.0,
                                        s.offset_end,
                                        if s.bracketed_paste_mode {
                                            "bracketed-paste"
                                        } else {
                                            "standard"
                                        }
                                    ),
                                    None => "No active PTY session".to_string(),
                                }),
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
            // Direct-input styled ANSI/256/RGB terminal surface + auto-resize observer
            .child(
                div()
                    .id("platinum-terminal-canvas")
                    .track_focus(&self.focus_handle)
                    .key_context("Terminal")
                    .on_key_down(cx.listener(Self::handle_key_down))
                    .on_scroll(cx.listener(Self::handle_scroll))
                    .on_click(move |_, window, cx| {
                        window.focus(&focus_on_click, cx);
                    })
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .bg(theme.background)
                    .font_family(SharedString::from(term_font_family))
                    .text_size(px(term_font_px))
                    .line_height(px((term_font_px * 1.42).round()))
                    .cursor_text()
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let w = f32::from(bounds.size.width).round() as u32;
                                let h = f32::from(bounds.size.height).round() as u32;
                                if w > 80 && h > 40 {
                                    let prev = this_entity.read(cx).last_measured_px;
                                    if prev != Some((w, h)) {
                                        this_entity.update(cx, |view, _| {
                                            view.last_measured_px = Some((w, h));
                                        });
                                        ctrl_resize.update(cx, |ctrl, cx| {
                                            ctrl.resize_terminal_for_pane(w as f32, h as f32, cx);
                                        });
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(render_styled_terminal_screen(
                        snap.as_ref(),
                        is_focused,
                        theme.foreground,
                        theme.background,
                        theme.accent,
                        theme.muted_foreground,
                    )),
            )
    }
}

fn render_styled_terminal_screen(
    snap: Option<&TerminalSessionSnapshot>,
    is_focused: bool,
    default_fg: Hsla,
    default_bg: Hsla,
    cursor_accent: Hsla,
    muted_fg: Hsla,
) -> impl IntoElement + use<> {
    let Some(s) = snap else {
        return v_flex()
            .child(
                div()
                    .text_color(muted_fg)
                    .child("Terminal closed. Reopen from the toolbar to start a shell."),
            )
            .into_any_element();
    };

    if s.styled_rows.is_empty() && s.screen_text.trim().is_empty() {
        return v_flex()
            .child(div().text_color(muted_fg).child(if is_focused {
                "$ _   (Type directly into this terminal; Ctrl+C interrupts, Cmd+V pastes)"
            } else {
                "$     (Click inside to type directly into the live shell)"
            }))
            .into_any_element();
    }

    let show_cursor = s.cursor_visible && s.scrollback_offset == 0 && s.alive;
    let cursor_row = s.cursor_row;
    let cursor_col = s.cursor_col as usize;

    v_flex()
        .w_full()
        .children(s.styled_rows.iter().map(|row| {
            render_terminal_row(
                row,
                show_cursor && row.row_index == cursor_row,
                cursor_col,
                is_focused,
                default_fg,
                default_bg,
                cursor_accent,
            )
        }))
        .into_any_element()
}

fn render_terminal_row(
    row: &TerminalRow,
    has_cursor: bool,
    cursor_col: usize,
    is_focused: bool,
    default_fg: Hsla,
    default_bg: Hsla,
    cursor_accent: Hsla,
) -> impl IntoElement + use<> {
    if row.spans.is_empty() {
        return h_flex()
            .min_h(px(16.0))
            .items_center()
            .when(has_cursor, |el| {
                el.child(div().w(px(7.0)).h(px(15.0)).bg(if is_focused {
                    cursor_accent
                } else {
                    cursor_accent.opacity(0.45)
                }))
            })
            .into_any_element();
    }

    let mut running_col = 0usize;
    let mut rendered_cursor = false;
    let mut children = Vec::with_capacity(row.spans.len() + 1);

    for span in &row.spans {
        let mut fg = resolve_term_color(span.fg, default_fg);
        let mut bg = match span.bg {
            TerminalColor::Default => None,
            other => Some(resolve_term_color(other, default_bg)),
        };
        if span.inverse {
            let old_fg = fg;
            fg = bg.unwrap_or(default_bg);
            bg = Some(old_fg);
        }
        if span.dim {
            fg = fg.opacity(0.6);
        }

        let span_chars = span.text.chars().count();
        let el = div()
            .text_color(fg)
            .when_some(bg, |d, color| d.bg(color))
            .when(span.bold, |d| d.font_bold())
            .when(span.italic, |d| d.italic())
            .when(span.underline, |d| d.underline())
            .child(span.text.clone());
        children.push(el.into_any_element());

        if has_cursor && cursor_col >= running_col && cursor_col <= running_col + span_chars {
            rendered_cursor = true;
        }
        running_col += span_chars;
    }

    if has_cursor && !rendered_cursor {
        children.push(
            div()
                .w(px(7.0))
                .h(px(15.0))
                .ml(px(1.0))
                .bg(if is_focused {
                    cursor_accent
                } else {
                    cursor_accent.opacity(0.45)
                })
                .into_any_element(),
        );
    }

    h_flex()
        .w_full()
        .min_h(px(16.0))
        .items_center()
        .children(children)
        .into_any_element()
}

fn resolve_term_color(color: TerminalColor, default_color: Hsla) -> Hsla {
    match color {
        TerminalColor::Default => default_color,
        TerminalColor::Rgb(r, g, b) => {
            let packed = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
            Hsla::from(rgb(packed))
        }
        TerminalColor::Indexed(idx) => ansi_256_to_hsla(idx),
    }
}

fn ansi_256_to_hsla(idx: u8) -> Hsla {
    // Standard 16 ANSI colors tuned for crisp dark & light legibility.
    const ANSI16: [u32; 16] = [
        0x1e1e24, // 0 black
        0xe06c75, // 1 red
        0x52c48c, // 2 green
        0xe5c07b, // 3 yellow
        0x61afef, // 4 blue
        0xc678dd, // 5 magenta
        0x56b6c2, // 6 cyan
        0xd8dee9, // 7 white
        0x5c6370, // 8 bright black
        0xff7b86, // 9 bright red
        0x6ce3a6, // 10 bright green
        0xf6d38b, // 11 bright yellow
        0x7cc4ff, // 12 bright blue
        0xd994ef, // 13 bright magenta
        0x72d0db, // 14 bright cyan
        0xffffff, // 15 bright white
    ];
    if idx < 16 {
        return Hsla::from(rgb(ANSI16[idx as usize]));
    }
    if idx < 232 {
        let cube = idx - 16;
        let r = cube / 36;
        let g = (cube % 36) / 6;
        let b = cube % 6;
        let scale = |v: u8| if v == 0 { 0u32 } else { 55 + (v as u32) * 40 };
        let packed = (scale(r) << 16) | (scale(g) << 8) | scale(b);
        return Hsla::from(rgb(packed));
    }
    let gray = 8u32 + (idx as u32 - 232) * 10;
    let packed = (gray << 16) | (gray << 8) | gray;
    let _ = hsla(0.0, 0.0, 0.5, 1.0);
    Hsla::from(rgb(packed))
}
