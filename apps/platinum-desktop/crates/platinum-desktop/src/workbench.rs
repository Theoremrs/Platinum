use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, TitleBar, h_flex, h_resizable, resizable_panel,
    v_flex, v_resizable,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use platinum_core::appearance::AppearanceMode;

use crate::actions::{
    CloseActivePanel, FocusComposer, NewThread, OpenCommandPalette, OpenDevices, OpenHome,
    OpenSettings, Quit, RefreshWorkspace, StopActiveRun, ToggleDiffPanel, ToggleSidebar,
    ToggleTerminalPanel, ToggleThemeMode,
};
use crate::command_palette::CommandPaletteView;
use crate::composer::ComposerView;
use crate::controller::{ActiveSurface, DesktopController};
use crate::devices_view::DevicesView;
use crate::git_review_view::GitReviewView;
use crate::settings_view::SettingsView;
use crate::sidebar::SidebarView;
use crate::terminal_view::TerminalView;
use crate::theme_bridge::apply_appearance_to_theme;
use crate::thread_view::ThreadWorkspaceView;

/// Top-level native Platinum Desktop workbench composing:
/// - Resizable work sidebar (automatically collapses during Focused Settings)
/// - Center workspace (Home / Onboarding / Thread + Composer / Devices & Runtimes / Settings)
/// - Vertically resizable persistent OS PTY terminal drawer (`v_resizable`)
/// - Expandable Multi-Repository Code Review panel
/// - `⌘K` Command Palette overlay
pub struct WorkbenchView {
    focus_handle: FocusHandle,
    controller: Entity<DesktopController>,
    sidebar: Entity<SidebarView>,
    thread_workspace: Entity<ThreadWorkspaceView>,
    devices_view: Entity<DevicesView>,
    settings_view: Entity<SettingsView>,
    terminal_view: Entity<TerminalView>,
    git_review_view: Entity<GitReviewView>,
    command_palette: Entity<CommandPaletteView>,
    _subscription: Subscription,
}

impl WorkbenchView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_appearance = controller.read(cx).appearance.active().clone();
        apply_appearance_to_theme(&initial_appearance, Some(window), cx);

        let sidebar = cx.new(|cx| SidebarView::new(controller.clone(), window, cx));
        let thread_workspace =
            cx.new(|cx| ThreadWorkspaceView::new(controller.clone(), window, cx));
        let devices_view = cx.new(|cx| DevicesView::new(controller.clone(), window, cx));
        let settings_view = cx.new(|cx| SettingsView::new(controller.clone(), window, cx));
        let terminal_view = cx.new(|cx| TerminalView::new(controller.clone(), window, cx));
        let git_review_view = cx.new(|cx| GitReviewView::new(controller.clone(), window, cx));
        let command_palette = cx.new(|cx| CommandPaletteView::new(controller.clone(), window, cx));
        let subscription = cx.observe(&controller, |_, _, cx| cx.notify());

        Self {
            focus_handle: cx.focus_handle(),
            controller,
            sidebar,
            thread_workspace,
            devices_view,
            settings_view,
            terminal_view,
            git_review_view,
            command_palette,
            _subscription: subscription,
        }
    }

    pub fn controller(&self) -> Entity<DesktopController> {
        self.controller.clone()
    }

    pub fn composer(&self, cx: &App) -> Entity<ComposerView> {
        self.thread_workspace.read(cx).composer()
    }

    pub fn settings_view(&self) -> Entity<SettingsView> {
        self.settings_view.clone()
    }

    fn on_quit(&mut self, _: &Quit, _: &mut Window, cx: &mut Context<Self>) {
        cx.quit();
    }

    fn on_open_command_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = self.controller.update(cx, |ctrl, cx| {
            ctrl.toggle_command_palette(cx);
            ctrl.command_palette_open
        });
        if opened {
            let handle = self.command_palette.read(cx).input_focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    fn on_new_thread(&mut self, _: &NewThread, window: &mut Window, cx: &mut Context<Self>) {
        let created = self
            .controller
            .update(cx, |ctrl, cx| ctrl.create_thread(None, cx));
        if created.is_ok() {
            let handle = self.composer(cx).read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    fn on_focus_composer(
        &mut self,
        _: &FocusComposer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.composer(cx).read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn on_stop_run(&mut self, _: &StopActiveRun, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            if ctrl.command_palette_open {
                ctrl.command_palette_open = false;
                cx.notify();
            } else {
                let _ = ctrl.cancel_active_run(cx);
            }
        });
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.sidebar_visible = !ctrl.sidebar_visible;
            cx.notify();
        });
    }

    fn on_toggle_terminal(
        &mut self,
        _: &ToggleTerminalPanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |ctrl, cx| {
            if ctrl.terminal_drawer_open {
                let _ = ctrl.detach_terminal_pane(cx);
            } else if ctrl.active_terminal.is_some() {
                let _ = ctrl.reattach_terminal_pane(cx);
            } else {
                let cwd = ctrl
                    .workspace_repos
                    .first()
                    .map(|r| r.path.clone())
                    .unwrap_or_else(|| ctrl.profile_dir().to_path_buf());
                let _ = ctrl.open_terminal(cwd, 24, 80, cx);
            }
        });
    }

    fn on_toggle_diff(&mut self, _: &ToggleDiffPanel, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.diff_panel_open = !ctrl.diff_panel_open;
            if ctrl.diff_panel_open {
                let _ = ctrl.refresh_repo_diffs(cx);
            } else {
                ctrl.diff_panel_expanded = false;
                cx.notify();
            }
        });
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.active_surface = ActiveSurface::Settings;
            cx.notify();
        });
    }

    fn on_open_home(&mut self, _: &OpenHome, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.active_surface = ActiveSurface::Home;
            cx.notify();
        });
    }

    fn on_open_devices(&mut self, _: &OpenDevices, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.open_devices_for_environment(None, cx);
        });
    }

    fn on_toggle_theme(
        &mut self,
        _: &ToggleThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |ctrl, cx| {
            let next = match ctrl.appearance.active().mode {
                AppearanceMode::Dark => AppearanceMode::Light,
                AppearanceMode::Light | AppearanceMode::System => AppearanceMode::Dark,
            };
            let _ = ctrl.set_theme_mode(next, Some(window), cx);
        });
    }

    fn on_refresh(&mut self, _: &RefreshWorkspace, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            if let (Some(env_id), Some(project_id)) =
                (ctrl.active_environment.clone(), ctrl.active_project.clone())
            {
                let _ = ctrl.refresh_project_threads(&env_id, &project_id);
            }
            let _ = ctrl.refresh_repo_diffs(cx);
            ctrl.check_review_drafts_staleness(cx);
        });
    }

    fn on_close_active_panel(
        &mut self,
        _: &CloseActivePanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |ctrl, cx| {
            if ctrl.command_palette_open {
                ctrl.command_palette_open = false;
                cx.notify();
            } else if ctrl.terminal_drawer_open {
                let _ = ctrl.detach_terminal_pane(cx);
            } else if ctrl.diff_panel_open {
                ctrl.diff_panel_open = false;
                ctrl.diff_panel_expanded = false;
                cx.notify();
            } else if matches!(
                ctrl.active_surface,
                ActiveSurface::Settings | ActiveSurface::Devices
            ) {
                ctrl.active_surface = if ctrl.active_thread.is_some() {
                    ActiveSurface::Thread
                } else {
                    ActiveSurface::Home
                };
                cx.notify();
            }
        });
    }
}

impl Focusable for WorkbenchView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let active_surface = ctrl.active_surface;
        // Focused Settings hides the main work sidebar so only ONE navigation sidebar is visible.
        let show_work_sidebar = ctrl.sidebar_visible && active_surface != ActiveSurface::Settings;
        let terminal_open = ctrl.terminal_drawer_open && active_surface != ActiveSurface::Settings;
        let diff_open = ctrl.diff_panel_open && active_surface != ActiveSurface::Settings;
        let palette_open = ctrl.command_palette_open;
        let is_dark = ctrl.appearance.active().mode == AppearanceMode::Dark;

        let ctrl_sidebar = self.controller.clone();
        let ctrl_cmd = self.controller.clone();
        let ctrl_theme = self.controller.clone();
        let ctrl_term = self.controller.clone();
        let ctrl_diff = self.controller.clone();

        let primary_content = match active_surface {
            ActiveSurface::Settings => self.settings_view.clone().into_any_element(),
            ActiveSurface::Devices => self.devices_view.clone().into_any_element(),
            _ => self.thread_workspace.clone().into_any_element(),
        };

        let center_pane = if terminal_open {
            v_resizable("platinum-center-terminal-split")
                .child(
                    resizable_panel()
                        .child(div().size_full().min_w_0().min_h_0().child(primary_content)),
                )
                .child(
                    resizable_panel()
                        .size(px(230.0))
                        .size_range(px(140.0)..px(460.0))
                        .child(self.terminal_view.clone()),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .size_full()
                .child(primary_content)
                .into_any_element()
        };

        v_flex()
            .id("platinum-workbench")
            .key_context("PlatinumWorkbench")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_open_command_palette))
            .on_action(cx.listener(Self::on_new_thread))
            .on_action(cx.listener(Self::on_focus_composer))
            .on_action(cx.listener(Self::on_stop_run))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_terminal))
            .on_action(cx.listener(Self::on_toggle_diff))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_open_home))
            .on_action(cx.listener(Self::on_open_devices))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_close_active_panel))
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .w_full()
                        .pr_3()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(active_surface != ActiveSurface::Settings, |el| {
                                    el.child(
                                        Button::new("platinum-tb-sidebar")
                                            .xsmall()
                                            .ghost()
                                            .icon(IconName::PanelLeft)
                                            .on_click(move |_, _, cx| {
                                                ctrl_sidebar.update(cx, |ctrl, cx| {
                                                    ctrl.sidebar_visible = !ctrl.sidebar_visible;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.muted_foreground)
                                        .child("Platinum"),
                                ),
                        )
                        .child(
                            // Single primary home for Command Palette, Theme quick switch, Terminal, and Code Review toggles
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("platinum-tb-cmd")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Search)
                                        .label("Commands")
                                        .on_click(move |_, _, cx| {
                                            ctrl_cmd.update(cx, |ctrl, cx| {
                                                ctrl.toggle_command_palette(cx);
                                            });
                                        }),
                                )
                                .child(Kbd::label("⌘K"))
                                .child(
                                    Button::new("platinum-tb-theme")
                                        .xsmall()
                                        .ghost()
                                        .icon(if is_dark {
                                            IconName::Sun
                                        } else {
                                            IconName::Moon
                                        })
                                        .on_click(move |_, window, cx| {
                                            ctrl_theme.update(cx, |ctrl, cx| {
                                                let next = match ctrl.appearance.active().mode {
                                                    AppearanceMode::Dark => AppearanceMode::Light,
                                                    AppearanceMode::Light
                                                    | AppearanceMode::System => {
                                                        AppearanceMode::Dark
                                                    }
                                                };
                                                let _ = ctrl.set_theme_mode(next, Some(window), cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("platinum-tb-terminal")
                                        .xsmall()
                                        .when(terminal_open, |b| b.secondary())
                                        .when(!terminal_open, |b| b.ghost())
                                        .icon(IconName::PanelBottom)
                                        .label("Terminal")
                                        .on_click(move |_, _, cx| {
                                            ctrl_term.update(cx, |ctrl, cx| {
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
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("platinum-tb-diff")
                                        .xsmall()
                                        .when(diff_open, |b| b.secondary())
                                        .when(!diff_open, |b| b.ghost())
                                        .icon(IconName::PanelRight)
                                        .label("Review")
                                        .on_click(move |_, _, cx| {
                                            ctrl_diff.update(cx, |ctrl, cx| {
                                                ctrl.diff_panel_open = !ctrl.diff_panel_open;
                                                if ctrl.diff_panel_open {
                                                    let _ = ctrl.refresh_repo_diffs(cx);
                                                } else {
                                                    ctrl.diff_panel_expanded = false;
                                                    cx.notify();
                                                }
                                            });
                                        }),
                                ),
                        ),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .items_stretch()
                    .child(if show_work_sidebar {
                        h_resizable("platinum-workbench-split")
                            .child(
                                resizable_panel()
                                    .size(px(248.0))
                                    .size_range(px(200.0)..px(380.0))
                                    .child(self.sidebar.clone()),
                            )
                            .child(resizable_panel().child(center_pane))
                            .into_any_element()
                    } else {
                        center_pane
                    })
                    .when(diff_open, |el| el.child(self.git_review_view.clone())),
            )
            .when(palette_open, |el| el.child(self.command_palette.clone()))
    }
}
