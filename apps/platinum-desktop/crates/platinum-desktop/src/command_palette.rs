use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, rems,
};
use platinum_core::ids::ScopedThreadKey;

use crate::controller::{ActiveSurface, DesktopController, builtin_theme_presets};

/// Keyboard-driven `⌘K` Command Palette (`PTD-017`, `PTD-022`) allowing fast
/// navigation across threads, workspace actions, panels, and theme presets.
pub struct CommandPaletteView {
    controller: Entity<DesktopController>,
    query_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl CommandPaletteView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Jump to thread, switch theme, or run a command…")
        });
        let input_sub = cx.subscribe(&query_input, |_, _, _: &InputEvent, cx| cx.notify());
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());
        Self {
            controller,
            query_input,
            _subscriptions: vec![input_sub, ctrl_sub],
        }
    }

    pub fn input_focus_handle(&self, cx: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.query_input.read(cx).focus_handle(cx)
    }
}

enum PaletteCommand {
    NewThread,
    OpenHome,
    OpenSettings,
    ToggleTerminal,
    ToggleGitDiff,
    SelectThread { key: ScopedThreadKey },
    ApplyTheme { preset_id: &'static str },
}

struct PaletteRow {
    id: String,
    icon: IconName,
    title: String,
    category: &'static str,
    shortcut: Option<&'static str>,
    command: PaletteCommand,
}

impl Render for CommandPaletteView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let query = self.query_input.read(cx).value().to_lowercase();
        let ctrl = self.controller.read(cx);

        let mut rows = vec![
            PaletteRow {
                id: "cmd-new-thread".to_string(),
                icon: IconName::Plus,
                title: "New Thread".to_string(),
                category: "Threads",
                shortcut: Some("⌘N"),
                command: PaletteCommand::NewThread,
            },
            PaletteRow {
                id: "cmd-open-home".to_string(),
                icon: IconName::House,
                title: "Go to Home".to_string(),
                category: "Navigation",
                shortcut: Some("⇧⌘H"),
                command: PaletteCommand::OpenHome,
            },
            PaletteRow {
                id: "cmd-open-settings".to_string(),
                icon: IconName::Settings,
                title: "Open Settings & Appearance".to_string(),
                category: "Navigation",
                shortcut: Some("⌘,"),
                command: PaletteCommand::OpenSettings,
            },
            PaletteRow {
                id: "cmd-toggle-terminal".to_string(),
                icon: IconName::SquareTerminal,
                title: "Toggle Persistent Terminal".to_string(),
                category: "Panels",
                shortcut: Some("⌘J"),
                command: PaletteCommand::ToggleTerminal,
            },
            PaletteRow {
                id: "cmd-toggle-git".to_string(),
                icon: IconName::FileDiff,
                title: "Toggle Git & Review Panel".to_string(),
                category: "Panels",
                shortcut: Some("⌘D"),
                command: PaletteCommand::ToggleGitDiff,
            },
        ];

        for preset in builtin_theme_presets() {
            rows.push(PaletteRow {
                id: format!("cmd-theme-{}", preset.id),
                icon: IconName::Palette,
                title: format!("Switch Theme: {}", preset.label),
                category: "Appearance",
                shortcut: None,
                command: PaletteCommand::ApplyTheme {
                    preset_id: preset.id,
                },
            });
        }

        for thread in ctrl.catalog.all_threads().take(8) {
            rows.push(PaletteRow {
                id: format!("cmd-thread-{}", thread.key.thread_id.as_str()),
                icon: IconName::MessageSquare,
                title: format!("Open Thread: {}", thread.title),
                category: "Threads",
                shortcut: None,
                command: PaletteCommand::SelectThread {
                    key: thread.key.clone(),
                },
            });
        }

        let filtered: Vec<PaletteRow> = rows
            .into_iter()
            .filter(|r| {
                query.is_empty()
                    || r.title.to_lowercase().contains(&query)
                    || r.category.to_lowercase().contains(&query)
            })
            .take(10)
            .collect();

        let ctrl_close_bg = self.controller.clone();
        let ctrl_close_btn = self.controller.clone();

        div()
            .id("platinum-command-palette-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(rems(5.0))
            .bg(theme.background.opacity(0.68))
            .on_click(move |_, _, cx| {
                ctrl_close_bg.update(cx, |ctrl, cx| {
                    ctrl.command_palette_open = false;
                    cx.notify();
                });
            })
            .child(
                v_flex()
                    .id("platinum-command-palette")
                    .w(rems(36.0))
                    .max_h(rems(30.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_lg()
                    .on_click(|_, _, _| {})
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .gap_2()
                            .items_center()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(Icon::new(IconName::Search).small())
                            .child(div().flex_1().child(Input::new(&self.query_input).small()))
                            .child(
                                Button::new("platinum-cmd-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .on_click(move |_, _, cx| {
                                        ctrl_close_btn.update(cx, |ctrl, cx| {
                                            ctrl.command_palette_open = false;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("platinum-cmd-results")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_2()
                            .gap_1()
                            .when(filtered.is_empty(), |el| {
                                el.child(
                                    div()
                                        .p_4()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("No matching commands or threads."),
                                )
                            })
                            .children(filtered.into_iter().map(|row| {
                                let ctrl_exec = self.controller.clone();
                                let cmd = row.command;
                                Button::new(SharedString::from(row.id))
                                    .ghost()
                                    .w_full()
                                    .small()
                                    .on_click(move |_, window, cx| {
                                        ctrl_exec.update(cx, |ctrl, cx| {
                                            ctrl.command_palette_open = false;
                                            match &cmd {
                                                PaletteCommand::NewThread => {
                                                    let _ = ctrl.create_thread(None, cx);
                                                }
                                                PaletteCommand::OpenHome => {
                                                    ctrl.active_surface = ActiveSurface::Home;
                                                    cx.notify();
                                                }
                                                PaletteCommand::OpenSettings => {
                                                    ctrl.active_surface = ActiveSurface::Settings;
                                                    cx.notify();
                                                }
                                                PaletteCommand::ToggleTerminal => {
                                                    if ctrl.terminal_drawer_open {
                                                        let _ = ctrl.detach_terminal_pane(cx);
                                                    } else if ctrl.active_terminal.is_some() {
                                                        let _ = ctrl.reattach_terminal_pane(cx);
                                                    } else {
                                                        let cwd = ctrl
                                                            .workspace_repos
                                                            .first()
                                                            .map(|r| r.path.clone())
                                                            .unwrap_or_else(|| {
                                                                ctrl.profile_dir().to_path_buf()
                                                            });
                                                        let _ = ctrl.open_terminal(cwd, 24, 80, cx);
                                                    }
                                                }
                                                PaletteCommand::ToggleGitDiff => {
                                                    ctrl.diff_panel_open = !ctrl.diff_panel_open;
                                                    if ctrl.diff_panel_open {
                                                        let _ = ctrl.refresh_repo_diffs(cx);
                                                    } else {
                                                        cx.notify();
                                                    }
                                                }
                                                PaletteCommand::SelectThread { key } => {
                                                    ctrl.select_thread(key.clone(), cx);
                                                }
                                                PaletteCommand::ApplyTheme { preset_id } => {
                                                    if let Some(preset) = builtin_theme_presets()
                                                        .into_iter()
                                                        .find(|p| p.id == *preset_id)
                                                    {
                                                        let _ = ctrl.apply_theme_preset(
                                                            &preset,
                                                            false,
                                                            Some(window),
                                                            cx,
                                                        );
                                                    }
                                                }
                                            }
                                        });
                                    })
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(Icon::new(row.icon).xsmall())
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .child(row.title),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_1p5()
                                                    .items_center()
                                                    .child(
                                                        Tag::secondary()
                                                            .xsmall()
                                                            .child(row.category),
                                                    )
                                                    .when_some(row.shortcut, |el, sc| {
                                                        el.child(Kbd::label(sc))
                                                    }),
                                            ),
                                    )
                            })),
                    )
                    .child(
                        h_flex()
                            .px_3()
                            .py_1p5()
                            .border_t_1()
                            .border_color(theme.border)
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Platinum Desktop Command Palette"),
                            )
                            .child(Kbd::label("Esc to close")),
                    ),
            )
    }
}
