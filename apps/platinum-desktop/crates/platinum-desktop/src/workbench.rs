use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, TitleBar, h_flex, h_resizable, resizable_panel,
    v_flex, v_resizable,
};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, px, rems,
};
use platinum_core::appearance::AppearanceMode;
use platinum_core::notifications::NotificationCategory;
use platinum_core::stream::{RunPhase, ThreadLifecycleState};

use crate::actions::{
    CloseActivePanel, CyclePermissionMode, FindInThread, FocusComposer, InvokeDeclaredAction1,
    InvokeDeclaredAction2, InvokeDeclaredAction3, InvokeDeclaredAction4, InvokeReviewAttach,
    InvokeReviewInspectHistorical, InvokeReviewOpenLine, InvokeReviewRefresh, InvokeReviewShowDiff,
    NewThread, OpenCommandPalette, OpenDevices, OpenHome, OpenSettings, Quit, RefreshWorkspace,
    SaveActiveFile, StopActiveRun, ToggleDiffPanel, ToggleFilesPanel, ToggleSidebar,
    ToggleTerminalPanel, ToggleThemeMode,
};
use crate::command_palette::CommandPaletteView;
use crate::composer::ComposerView;
use crate::controller::{ActiveSurface, DesktopController, FILES_PANEL_MIN_WIDTH, SIDEBAR_WIDTH};
use crate::devices_view::DevicesView;
use crate::files_view::FilesView;
use crate::git_review_view::GitReviewView;
use crate::icons::{AppIcon, app_icon, app_icon_name};
use crate::settings_view::SettingsView;
use crate::sidebar::SidebarView;
use crate::terminal_view::TerminalView;
use crate::theme_bridge::apply_appearance_to_theme;
use crate::thread_view::ThreadWorkspaceView;

/// Top-level native Platinum Desktop workbench (`P3-01`, `P3-06`, `P3-11`):
/// - Single integrated native `TitleBar` (macOS traffic lights, window drag,
///   double-click zoom, fullscreen, contextual surface identity, and icon-only
///   toolbar actions with tooltips, shortcuts, accessible names, and full hit areas).
/// - Resizable work sidebar (collapses during Focused Settings).
/// - Center workspace (Home / Onboarding / Thread + Composer / Devices Map / Settings).
/// - Vertically resizable persistent OS PTY terminal drawer (`v_resizable`).
/// - Expandable Multi-Repository Code Review panel & Files drawer seam.
/// - `⌘K` Command Palette and account-isolated Notifications popover.
pub struct WorkbenchView {
    focus_handle: FocusHandle,
    controller: Entity<DesktopController>,
    sidebar: Entity<SidebarView>,
    thread_workspace: Entity<ThreadWorkspaceView>,
    devices_view: Entity<DevicesView>,
    settings_view: Entity<SettingsView>,
    terminal_view: Entity<TerminalView>,
    files_view: Entity<FilesView>,
    git_review_view: Entity<GitReviewView>,
    command_palette: Entity<CommandPaletteView>,
    _subscriptions: [Subscription; 2],
}

impl WorkbenchView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::apply_active_appearance(&controller, window, cx);
        controller.update(cx, |ctrl, cx| ctrl.watch_review_scope(cx));

        let sidebar = cx.new(|cx| SidebarView::new(controller.clone(), window, cx));
        let thread_workspace =
            cx.new(|cx| ThreadWorkspaceView::new(controller.clone(), window, cx));
        let devices_view = cx.new(|cx| DevicesView::new(controller.clone(), window, cx));
        let settings_view = cx.new(|cx| SettingsView::new(controller.clone(), window, cx));
        let terminal_view = cx.new(|cx| TerminalView::new(controller.clone(), window, cx));
        let files_view = cx.new(|cx| FilesView::new(controller.clone(), window, cx));
        let git_review_view = cx.new(|cx| GitReviewView::new(controller.clone(), window, cx));
        let command_palette = cx.new(|cx| CommandPaletteView::new(controller.clone(), window, cx));
        let subscriptions = [
            cx.observe(&controller, |_, _, cx| cx.notify()),
            // Match System follows macOS when its light/dark appearance changes.
            cx.observe_window_appearance(window, |this, window, cx| {
                Self::apply_active_appearance(&this.controller, window, cx);
            }),
        ];

        Self {
            focus_handle: cx.focus_handle(),
            controller,
            sidebar,
            thread_workspace,
            devices_view,
            settings_view,
            terminal_view,
            files_view,
            git_review_view,
            command_palette,
            _subscriptions: subscriptions,
        }
    }

    fn apply_active_appearance(
        controller: &Entity<DesktopController>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let active = controller.read(cx).appearance.active().clone();
        apply_appearance_to_theme(&active, Some(window), cx);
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
            ctrl.notifications_open = false;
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
            .update(cx, |ctrl, cx| ctrl.create_thread_async(None, cx));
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

    fn on_find_in_thread(
        &mut self,
        _: &FindInThread,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |ctrl, cx| {
            if ctrl.active_surface == ActiveSurface::Thread {
                ctrl.toggle_thread_find(cx);
            }
        });
    }

    fn on_cycle_permission_mode(
        &mut self,
        _: &CyclePermissionMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.cycle_active_permission_mode(cx);
        });
    }

    fn on_stop_run(&mut self, _: &StopActiveRun, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            if ctrl.command_palette_open {
                ctrl.command_palette_open = false;
                cx.notify();
            } else if ctrl.notifications_open {
                ctrl.notifications_open = false;
                cx.notify();
            } else if ctrl.thread_find_open {
                ctrl.toggle_thread_find(cx);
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

    fn on_toggle_files(&mut self, _: &ToggleFilesPanel, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.files_panel_open = !ctrl.files_panel_open;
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
                ctrl.refresh_repo_diffs_async(cx);
                cx.notify();
            } else {
                ctrl.diff_panel_expanded = false;
                cx.notify();
            }
        });
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.notifications_open = false;
            ctrl.active_surface = ActiveSurface::Settings;
            cx.notify();
        });
    }

    fn on_open_home(&mut self, _: &OpenHome, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.notifications_open = false;
            ctrl.active_surface = ActiveSurface::Home;
            cx.notify();
        });
    }

    fn on_open_devices(&mut self, _: &OpenDevices, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.notifications_open = false;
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
            // Also rechecks draft staleness, off the UI thread.
            ctrl.refresh_repo_diffs_async(cx);
        });
    }

    fn on_save_active_file(&mut self, _: &SaveActiveFile, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            if ctrl.active_document_key.is_some() {
                let _ = ctrl.save_active_document(cx);
            } else {
                ctrl.last_notice = Some("All workspace state synced.".to_string());
                cx.notify();
            }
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
            } else if ctrl.notifications_open {
                ctrl.notifications_open = false;
                cx.notify();
            } else if ctrl.thread_find_open {
                ctrl.toggle_thread_find(cx);
            } else if ctrl.terminal_drawer_open {
                let _ = ctrl.detach_terminal_pane(cx);
            } else if ctrl.diff_panel_open {
                ctrl.diff_panel_open = false;
                ctrl.diff_panel_expanded = false;
                cx.notify();
            } else if ctrl.files_panel_open {
                ctrl.files_panel_open = false;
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

    fn dispatch_declared_action(&mut self, action_id: &str, cx: &mut Context<Self>) {
        let id = action_id.to_string();
        self.controller.update(cx, |ctrl, cx| {
            let _ = ctrl.dispatch_operation_by_id(&id, serde_json::json!({}), Some(cx));
        });
    }

    fn on_invoke_review_refresh(
        &mut self,
        _: &InvokeReviewRefresh,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_declared_action("refresh", cx);
    }

    fn on_invoke_review_show_diff(
        &mut self,
        _: &InvokeReviewShowDiff,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_declared_action("showDiff", cx);
    }

    fn on_invoke_review_open_line(
        &mut self,
        _: &InvokeReviewOpenLine,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_declared_action("editFile", cx);
    }

    fn on_invoke_review_inspect_historical(
        &mut self,
        _: &InvokeReviewInspectHistorical,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_declared_action("inspectHistorical", cx);
    }

    fn on_invoke_review_attach(
        &mut self,
        _: &InvokeReviewAttach,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_declared_action("attach", cx);
    }

    fn dispatch_dynamic_slot(&mut self, slot: usize, cx: &mut Context<Self>) {
        let action_id = self
            .controller
            .read(cx)
            .dynamic_shortcut_slots
            .get(slot)
            .and_then(|s| s.clone());
        if let Some(id) = action_id {
            self.dispatch_declared_action(&id, cx);
        }
    }

    fn on_invoke_declared_1(
        &mut self,
        _: &InvokeDeclaredAction1,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_dynamic_slot(0, cx);
    }

    fn on_invoke_declared_2(
        &mut self,
        _: &InvokeDeclaredAction2,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_dynamic_slot(1, cx);
    }

    fn on_invoke_declared_3(
        &mut self,
        _: &InvokeDeclaredAction3,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_dynamic_slot(2, cx);
    }

    fn on_invoke_declared_4(
        &mut self,
        _: &InvokeDeclaredAction4,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_dynamic_slot(3, cx);
    }
}

impl Focusable for WorkbenchView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_window_active = window.is_window_active();
        if self.controller.read(cx).window_focused != is_window_active {
            self.controller.update(cx, |ctrl, _| {
                ctrl.window_focused = is_window_active;
            });
        }
        let theme = cx.theme();

        let ctrl = self.controller.read(cx);
        let active_surface = ctrl.active_surface;
        // Focused Settings hides the main work sidebar so only ONE navigation sidebar is visible.
        let show_work_sidebar = ctrl.sidebar_visible && active_surface != ActiveSurface::Settings;
        let terminal_open = ctrl.terminal_drawer_open && active_surface != ActiveSurface::Settings;
        let diff_open = ctrl.diff_panel_open && active_surface != ActiveSurface::Settings;
        let files_open = ctrl.files_panel_open && active_surface != ActiveSurface::Settings;
        let side_panels = (active_surface != ActiveSurface::Settings)
            .then(|| ctrl.side_panels(window.viewport_size().width, window.rem_size()))
            .flatten();
        let palette_open = ctrl.command_palette_open;
        let notifications_open = ctrl.notifications_open;
        let profile_recovery = (!ctrl.profile_recoveries.is_empty()).then(|| {
            ctrl.profile_recoveries
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        });

        let active_account = ctrl.active_account_id();
        let unread_notifications = ctrl.notifications.unread_count(active_account.as_ref());
        let notif_items: Vec<_> = ctrl
            .notifications
            .items_for_account(active_account.as_ref())
            .into_iter()
            .take(8)
            .cloned()
            .collect();

        // Contextual header identity for the single integrated TitleBar (ZERO redundant top strip).
        let active_thread_rec = ctrl.active_thread_record().cloned();
        let active_project_title = active_thread_rec
            .as_ref()
            .and_then(|t| ctrl.catalog.project(&t.project_id))
            .map(|p| p.title.clone());
        let active_env_label = active_thread_rec
            .as_ref()
            .and_then(|t| ctrl.environments.get(&t.key.environment_id))
            .map(|e| (e.environment_id.clone(), e.label.clone()));

        let ctrl_sidebar = self.controller.clone();
        let ctrl_back = self.controller.clone();
        let ctrl_env_link = self.controller.clone();
        let ctrl_find = self.controller.clone();
        let ctrl_cmd = self.controller.clone();
        let ctrl_files = self.controller.clone();
        let ctrl_term = self.controller.clone();
        let ctrl_diff = self.controller.clone();
        let ctrl_notifs = self.controller.clone();
        let ctrl_notifs_close = self.controller.clone();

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

        // Contextual left header slot inside the single integrated TitleBar.
        let header_context = match active_surface {
            ActiveSurface::Settings => h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Button::new("platinum-tb-back")
                        .small()
                        .ghost()
                        .icon(app_icon_name(AppIcon::Back))
                        .accessibility_label("Back to workspace")
                        .tooltip("Back to workspace (Esc)")
                        .on_click(move |_, _, cx| {
                            ctrl_back.update(cx, |ctrl, cx| {
                                ctrl.active_surface = if ctrl.active_thread.is_some() {
                                    ActiveSurface::Thread
                                } else {
                                    ActiveSurface::Home
                                };
                                cx.notify();
                            });
                        }),
                )
                .child(div().text_sm().font_medium().child("Settings"))
                .into_any_element(),
            ActiveSurface::Devices => h_flex()
                .gap_2()
                .items_center()
                .child(app_icon(AppIcon::Devices).small())
                .child(div().text_sm().font_medium().child("Devices & Runtimes"))
                .into_any_element(),
            ActiveSurface::Onboarding => h_flex()
                .gap_2()
                .items_center()
                .child(div().text_sm().font_medium().child("Set up Theorem"))
                .into_any_element(),
            ActiveSurface::Home => h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child("Home"),
                )
                .into_any_element(),
            ActiveSurface::Thread => {
                let title = active_thread_rec
                    .as_ref()
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| "Conversation".to_string());
                let find_open = ctrl.thread_find_open;
                let phase_dot = active_thread_rec.as_ref().and_then(|t| match t.run_phase {
                    RunPhase::Accepted | RunPhase::ProviderActive | RunPhase::SettlementPending => {
                        Some((theme.info, "Working"))
                    }
                    RunPhase::WaitingForUser => Some((theme.warning, "Needs input")),
                    RunPhase::Failed | RunPhase::UnknownOutcome => {
                        Some((theme.danger, "Attention"))
                    }
                    _ => None,
                });
                let thread_menu_meta = active_thread_rec.as_ref().map(|t| {
                    (
                        t.key.clone(),
                        t.lifecycle == ThreadLifecycleState::Settled,
                        t.pinned,
                        t.archived,
                    )
                });
                let ctrl_thread_menu = self.controller.clone();
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .when_some(active_project_title, |row, proj| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(proj),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("/"),
                        )
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .max_w(rems(22.0))
                            .child(title),
                    )
                    .when_some(phase_dot, |row, (dot_color, _)| {
                        row.child(div().size(px(6.0)).rounded_full().bg(dot_color))
                    })
                    .when_some(active_env_label, |row, (eid, elabel)| {
                        row.child(
                            Button::new("platinum-tb-runtime")
                                .xsmall()
                                .ghost()
                                .icon(app_icon_name(AppIcon::Server))
                                .label(elabel)
                                .tooltip("Inspect runtime on Devices & Runtimes map")
                                .on_click(move |_, _, cx| {
                                    let target_env = eid.clone();
                                    ctrl_env_link.update(cx, |ctrl, cx| {
                                        ctrl.open_devices_for_environment(Some(&target_env), cx);
                                    });
                                }),
                        )
                    })
                    .child(
                        Button::new("platinum-tb-find")
                            .small()
                            .when(find_open, |b| b.secondary())
                            .when(!find_open, |b| b.ghost())
                            .icon(app_icon_name(AppIcon::Search))
                            .accessibility_label("Find in Thread")
                            .tooltip_with_action("Find in Thread", &FindInThread, None)
                            .on_click(move |_, _, cx| {
                                ctrl_find.update(cx, |ctrl, cx| ctrl.toggle_thread_find(cx));
                            }),
                    )
                    .when_some(
                        thread_menu_meta,
                        |row, (tkey, is_settled, is_pinned, is_archived)| {
                            row.child(
                                Button::new("platinum-tb-thread-actions")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Ellipsis)
                                    .accessibility_label("Thread actions")
                                    .tooltip("Thread actions")
                                    .dropdown_menu_with_anchor(
                                        Anchor::BottomLeft,
                                        move |menu, _, _| {
                                            let c1 = ctrl_thread_menu.clone();
                                            let c2 = ctrl_thread_menu.clone();
                                            let c3 = ctrl_thread_menu.clone();
                                            let c4 = ctrl_thread_menu.clone();
                                            let k1 = tkey.clone();
                                            let k2 = tkey.clone();
                                            let k3 = tkey.clone();
                                            let k4 = tkey.clone();
                                            menu.item(
                                                PopupMenuItem::new(if is_settled {
                                                    "Reactivate thread"
                                                } else {
                                                    "Settle thread"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    let k = k1.clone();
                                                    c1.update(cx, |ctrl, cx| {
                                                        let _ = ctrl.set_thread_settled(
                                                            &k,
                                                            !is_settled,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(if is_pinned {
                                                    "Unpin thread"
                                                } else {
                                                    "Pin thread"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    let k = k2.clone();
                                                    c2.update(cx, |ctrl, cx| {
                                                        ctrl.toggle_thread_pinned(&k, cx);
                                                    });
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(if is_archived {
                                                    "Restore thread"
                                                } else {
                                                    "Archive thread"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    let k = k3.clone();
                                                    c3.update(cx, |ctrl, cx| {
                                                        let _ = ctrl.set_thread_archived(
                                                            &k,
                                                            !is_archived,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            )
                                            .separator()
                                            .item(
                                                PopupMenuItem::new("Export JSON…").on_click(
                                                    move |_, _, cx| {
                                                        let k = k4.clone();
                                                        c4.update(cx, |ctrl, cx| {
                                                            let path =
                                                                ctrl.profile_dir().join(format!(
                                                                    "export-{}.json",
                                                                    k.thread_id.as_str()
                                                                ));
                                                            if let Err(err) =
                                                                ctrl.export_thread(&k, &path)
                                                            {
                                                                ctrl.last_error =
                                                                    Some(err.to_string());
                                                            } else {
                                                                ctrl.last_notice = Some(format!(
                                                                    "Exported thread to {}",
                                                                    path.display()
                                                                ));
                                                            }
                                                            cx.notify();
                                                        });
                                                    },
                                                ),
                                            )
                                        },
                                    ),
                            )
                        },
                    )
                    .into_any_element()
            }
        };

        v_flex()
            .id("platinum-workbench")
            .key_context("PlatinumWorkbench")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_open_command_palette))
            .on_action(cx.listener(Self::on_new_thread))
            .on_action(cx.listener(Self::on_focus_composer))
            .on_action(cx.listener(Self::on_find_in_thread))
            .on_action(cx.listener(Self::on_cycle_permission_mode))
            .on_action(cx.listener(Self::on_stop_run))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_files))
            .on_action(cx.listener(Self::on_toggle_terminal))
            .on_action(cx.listener(Self::on_toggle_diff))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_open_home))
            .on_action(cx.listener(Self::on_open_devices))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_save_active_file))
            .on_action(cx.listener(Self::on_close_active_panel))
            .on_action(cx.listener(Self::on_invoke_review_refresh))
            .on_action(cx.listener(Self::on_invoke_review_show_diff))
            .on_action(cx.listener(Self::on_invoke_review_open_line))
            .on_action(cx.listener(Self::on_invoke_review_inspect_historical))
            .on_action(cx.listener(Self::on_invoke_review_attach))
            .on_action(cx.listener(Self::on_invoke_declared_1))
            .on_action(cx.listener(Self::on_invoke_declared_2))
            .on_action(cx.listener(Self::on_invoke_declared_3))
            .on_action(cx.listener(Self::on_invoke_declared_4))
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                // Single integrated native TitleBar: macOS traffic lights + drag + zoom + contextual header
                TitleBar::new().h(px(38.0)).child(
                    h_flex()
                        .w_full()
                        .pr_2p5()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .when(active_surface != ActiveSurface::Settings, |el| {
                                    el.child(
                                        Button::new("platinum-tb-sidebar")
                                            .small()
                                            .when(show_work_sidebar, |b| b.ghost())
                                            .when(!show_work_sidebar, |b| b.secondary())
                                            .icon(app_icon_name(AppIcon::Sidebar))
                                            .accessibility_label("Toggle Sidebar")
                                            .tooltip_with_action(
                                                "Toggle Sidebar",
                                                &ToggleSidebar,
                                                None,
                                            )
                                            .on_click(move |_, _, cx| {
                                                ctrl_sidebar.update(cx, |ctrl, cx| {
                                                    ctrl.sidebar_visible = !ctrl.sidebar_visible;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                })
                                .child(header_context),
                        )
                        .child(
                            // Quiet icon-only toolbar actions with tooltips, shortcuts, accessible names,
                            // pressed states, and full `small()` (28×28) hit targets (`P3-01 #2`).
                            h_flex()
                                .flex_shrink_0()
                                .gap_0p5()
                                .items_center()
                                .child(
                                    Button::new("platinum-tb-cmd")
                                        .small()
                                        .when(palette_open, |b| b.secondary())
                                        .when(!palette_open, |b| b.ghost())
                                        .icon(app_icon_name(AppIcon::Commands))
                                        .accessibility_label("Command Palette")
                                        .tooltip_with_action(
                                            "Command Palette",
                                            &OpenCommandPalette,
                                            None,
                                        )
                                        .on_click(move |_, _, cx| {
                                            ctrl_cmd.update(cx, |ctrl, cx| {
                                                ctrl.toggle_command_palette(cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("platinum-tb-files")
                                        .small()
                                        .when(files_open, |b| b.secondary())
                                        .when(!files_open, |b| b.ghost())
                                        .icon(app_icon_name(AppIcon::Files))
                                        .accessibility_label("Files & Editor")
                                        .tooltip_with_action(
                                            "Files & Editor",
                                            &ToggleFilesPanel,
                                            None,
                                        )
                                        .on_click(move |_, _, cx| {
                                            ctrl_files.update(cx, |ctrl, cx| {
                                                ctrl.files_panel_open = !ctrl.files_panel_open;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("platinum-tb-terminal")
                                        .small()
                                        .when(terminal_open, |b| b.secondary())
                                        .when(!terminal_open, |b| b.ghost())
                                        .icon(app_icon_name(AppIcon::Terminal))
                                        .accessibility_label("Terminal")
                                        .tooltip_with_action(
                                            "Terminal",
                                            &ToggleTerminalPanel,
                                            None,
                                        )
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
                                        .small()
                                        .when(diff_open, |b| b.secondary())
                                        .when(!diff_open, |b| b.ghost())
                                        .icon(app_icon_name(AppIcon::Review))
                                        .accessibility_label("Code Review")
                                        .tooltip_with_action(
                                            "Code Review",
                                            &ToggleDiffPanel,
                                            None,
                                        )
                                        .on_click(move |_, _, cx| {
                                            ctrl_diff.update(cx, |ctrl, cx| {
                                                ctrl.diff_panel_open = !ctrl.diff_panel_open;
                                                if ctrl.diff_panel_open {
                                                    ctrl.refresh_repo_diffs_async(cx);
                                                    cx.notify();
                                                } else {
                                                    ctrl.diff_panel_expanded = false;
                                                    cx.notify();
                                                }
                                            });
                                        }),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .child(
                                            Button::new("platinum-tb-notifications")
                                                .small()
                                                .when(notifications_open, |b| b.secondary())
                                                .when(!notifications_open, |b| b.ghost())
                                                .icon(app_icon_name(AppIcon::Notifications))
                                                .accessibility_label("Notifications")
                                                .tooltip(if unread_notifications > 0 {
                                                    format!(
                                                        "Notifications ({unread_notifications} unread)"
                                                    )
                                                } else {
                                                    "Notifications".to_string()
                                                })
                                                .on_click(move |_, _, cx| {
                                                    ctrl_notifs.update(cx, |ctrl, cx| {
                                                        ctrl.notifications_open =
                                                            !ctrl.notifications_open;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .when(unread_notifications > 0, |wrap| {
                                            wrap.child(
                                                div()
                                                    .absolute()
                                                    .top(px(4.0))
                                                    .right(px(4.0))
                                                    .size(px(7.0))
                                                    .rounded_full()
                                                    .bg(theme.primary),
                                            )
                                        }),
                                ),
                        ),
                ),
            )
            .when_some(profile_recovery, |el, message| {
                let ctrl_dismiss = self.controller.clone();
                el.child(
                    div()
                        .id("platinum-profile-recovered")
                        .w_full()
                        .child(
                            Alert::warning("platinum-profile-recovered-alert", message)
                                .title("Some saved settings could not be read")
                                .banner()
                                .on_close(move |_, _, cx| {
                                    ctrl_dismiss.update(cx, |ctrl, cx| {
                                        ctrl.profile_recoveries.clear();
                                        cx.notify();
                                    });
                                }),
                        )
                        .test_support(),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        div()
                            .flex_1()
                            .min_w(side_panels.map_or(px(0.0), |panels| panels.main_min))
                            .h_full()
                            .min_h_0()
                            .overflow_hidden()
                            .child(if show_work_sidebar {
                                h_resizable("platinum-workbench-split")
                                    .child(
                                        resizable_panel()
                                            .size(SIDEBAR_WIDTH)
                                            .size_range(px(200.0)..px(380.0))
                                            .child(self.sidebar.clone()),
                                    )
                                    .child(resizable_panel().child(center_pane))
                                    .into_any_element()
                            } else {
                                center_pane
                            }),
                    )
                    .map(|el| match side_panels {
                        Some(panels) if panels.stacked => el.child(
                            v_flex()
                                .w(px(690.0))
                                .min_w(FILES_PANEL_MIN_WIDTH)
                                .h_full()
                                .min_h_0()
                                .child(div().flex_1().min_h_0().child(self.files_view.clone()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .border_t_1()
                                        .border_color(theme.border)
                                        .child(self.git_review_view.clone()),
                                ),
                        ),
                        _ => el
                            .when(files_open, |el| el.child(self.files_view.clone()))
                            .when(diff_open, |el| el.child(self.git_review_view.clone())),
                    }),
            )
            .when(notifications_open, |el| {
                el.child(
                    div()
                        .id("platinum-notifications-popover")
                        .absolute()
                        .top(px(44.0))
                        .right(px(12.0))
                        .w(rems(22.0))
                        .max_h(rems(24.0))
                        .overflow_y_scroll()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .p_3()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .child("Notifications"),
                                        )
                                        .child(
                                            Button::new("platinum-notifs-close")
                                                .xsmall()
                                                .ghost()
                                                .icon(app_icon_name(AppIcon::Close))
                                                .accessibility_label("Close notifications")
                                                .on_click(move |_, _, cx| {
                                                    ctrl_notifs_close.update(cx, |ctrl, cx| {
                                                        ctrl.notifications_open = false;
                                                        cx.notify();
                                                    });
                                                }),
                                        ),
                                )
                                .when(notif_items.is_empty(), |box_el| {
                                    box_el.child(
                                        div()
                                            .py_4()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("All caught up."),
                                    )
                                })
                                .children(notif_items.into_iter().map(|item| {
                                    let c_open = self.controller.clone();
                                    let item_id = item.id.clone();
                                    let tone = match item.category {
                                        NotificationCategory::RunFailed => theme.danger,
                                        NotificationCategory::NeedsInput => theme.warning,
                                        NotificationCategory::RunCompleted => theme.success,
                                    };
                                    Button::new(SharedString::from(format!(
                                        "notif-item-{}",
                                        item.id
                                    )))
                                    .w_full()
                                    .ghost()
                                    .justify_start()
                                    .on_click(move |_, _, cx| {
                                        c_open.update(cx, |ctrl, cx| {
                                            ctrl.activate_notification(&item_id, cx);
                                        });
                                    })
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .items_start()
                                            .child(
                                                div()
                                                    .mt_1p5()
                                                    .size(px(6.0))
                                                    .rounded_full()
                                                    .bg(if item.read {
                                                        theme.muted_foreground
                                                    } else {
                                                        tone
                                                    }),
                                            )
                                            .child(
                                                v_flex()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .truncate()
                                                            .child(item.title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .truncate()
                                                            .child(item.body),
                                                    ),
                                            ),
                                    )
                                })),
                        ),
                )
            })
            .when(palette_open, |el| el.child(self.command_palette.clone()))
    }
}
