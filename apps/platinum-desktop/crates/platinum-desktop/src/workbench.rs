use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, InteractiveElementExt as _, ResizableState, Sizable as _, StyledExt as _,
    TitleBar, h_flex, h_resizable, resizable_panel, v_flex, v_resizable,
};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, DismissEvent, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Task, Window, WindowControlArea, div,
    prelude::FluentBuilder as _, px, rems,
};
use platinum_core::appearance::AppearanceMode;
use platinum_core::ids::{EnvironmentId, ProjectId};
use platinum_core::notifications::NotificationCategory;
use platinum_core::stream::{RunPhase, ThreadLifecycleState};
use platinum_theorem::environment_terminal::project_workspace;

use crate::actions::{
    CloseActivePanel, CyclePermissionMode, FindInThread, FocusComposer, NewThread,
    OpenCommandPalette, OpenDesignLab, OpenDevices, OpenHome, OpenSettings, OpenWorkbench, Quit,
    RefreshWorkspace, SaveActiveFile, StopActiveRun, ToggleDiffPanel, ToggleFilesPanel,
    ToggleSidebar, ToggleTerminalPanel, ToggleThemeMode,
};
use crate::command_palette::CommandPaletteView;
use crate::composer::ComposerView;
use crate::controller::{ActiveSurface, DesktopController};
use crate::design_lab::DesignLabView;
use crate::devices_view::DevicesView;
use crate::files_view::FilesView;
use crate::git_review_view::GitReviewView;
use crate::graph_workbench_view::GraphWorkbenchView;
use crate::icons::{AppIcon, app_icon, app_icon_name};
#[cfg(feature = "ladybird-presence")]
use crate::presence_browser::PresenceBrowserView;
use crate::settings_view::SettingsView;
use crate::shared_terminal::{SharedTerminalConfig, SharedTerminalSource, SharedTerminalView};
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
    composer: Entity<ComposerView>,
    thread_workspace: Entity<ThreadWorkspaceView>,
    graph_workbench_view: Entity<GraphWorkbenchView>,
    devices_view: Entity<DevicesView>,
    settings_view: Entity<SettingsView>,
    design_lab: Entity<DesignLabView>,
    terminal_view: Entity<TerminalView>,
    /// The shared Theorem-UI terminal pane, when a Theorem environment host is
    /// configured (D10). It replaces the legacy view in the terminal split; the
    /// legacy view remains the fallback until the PUW-048 cutover.
    shared_terminal: Option<Entity<SharedTerminalView>>,
    /// In environment mode, the (environment, project) the shared pane is bound
    /// to, the endpoint request in flight, and the controller observation.
    shared_binding: Option<(EnvironmentId, ProjectId)>,
    _shared_bind: Option<Task<()>>,
    _shared_follow: Option<Subscription>,
    files_view: Entity<FilesView>,
    git_review_view: Entity<GitReviewView>,
    #[cfg(feature = "ladybird-presence")]
    presence_browser: Entity<PresenceBrowserView>,
    #[cfg(feature = "ladybird-presence")]
    _presence_subscription: Subscription,
    command_palette: Entity<CommandPaletteView>,
    should_move_window: bool,
    /// Split sizes owned by the workbench, not by the elements: focused surfaces (Settings,
    /// the Design Lab) unmount the sidebar split, and element-owned state would reset the
    /// person's sidebar width and terminal height, moving the composer, on every return.
    sidebar_split: Entity<ResizableState>,
    terminal_split: Entity<ResizableState>,
    /// The surface this window last saw, so leaving the Design Lab is noticed whichever
    /// path changed the controller's surface.
    shown_surface: ActiveSurface,
    _subscriptions: [Subscription; 3],
}

impl WorkbenchView {
    /// Environment mode: bind the shared pane to the active environment and
    /// project through that environment's admitted Theorem connection, which
    /// forwards to the tenant's IDE host. A change of either rebinds: the old pane
    /// stops following its host (its programs keep running) and a new one opens.
    /// Until a binding answers, or when none can, the legacy terminal is shown.
    fn bind_shared_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let wanted = controller
            .active_environment
            .clone()
            .zip(controller.active_project.clone());
        if wanted == self.shared_binding {
            return;
        }
        let Some((environment, project)) = wanted else {
            self.shared_binding = None;
            self.shared_terminal = None;
            self._shared_bind = None;
            cx.notify();
            return;
        };
        // Still connecting: the next change of the controller tries again.
        let Some(entry) = controller.environments.get(&environment) else {
            return;
        };
        let client = entry.client.clone();
        let label = entry.label.clone();
        let runtime = controller.runtime_handle();
        let key = (environment, project);
        self.shared_binding = Some(key.clone());
        self.shared_terminal = None;
        let workspace = project_workspace(key.1.as_str());
        // The request runs on the controller's runtime; the answer comes back over
        // a channel this window polls, so no foreign thread wakes GPUI's executor.
        let (send, answer) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            let _ = send.send(client.environment_terminal_endpoint(&workspace).await);
        });
        let controller = self.controller.clone();
        self._shared_bind = Some(cx.spawn_in(window, async move |this, cx| {
            let result = loop {
                match answer.try_recv() {
                    Ok(result) => break result,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(25))
                            .await;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            };
            this.update_in(cx, |this, window, cx| {
                if this.shared_binding.as_ref() != Some(&key) {
                    return;
                }
                match result {
                    Ok(endpoint) => {
                        let config = SharedTerminalConfig {
                            endpoint,
                            environment: Some(label),
                        };
                        this.shared_terminal = Some(
                            cx.new(|cx| SharedTerminalView::new(controller, config, window, cx)),
                        );
                    }
                    Err(error) => tracing::warn!(
                        "the shared terminal could not reach the environment, so the legacy \
                         terminal is shown: {error}"
                    ),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_shared_terminal_source(controller, SharedTerminalSource::from_env(), window, cx)
    }

    /// [`Self::new`] with the shared terminal's source given rather than read from
    /// the process environment.
    pub fn with_shared_terminal_source(
        controller: Entity<DesktopController>,
        shared_source: Option<Result<SharedTerminalSource, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::apply_active_appearance(&controller, window, cx);

        let sidebar = cx.new(|cx| SidebarView::new(controller.clone(), window, cx));
        let composer = cx.new(|cx| ComposerView::new(controller.clone(), window, cx));
        let thread_workspace =
            cx.new(|cx| ThreadWorkspaceView::new(controller.clone(), composer.clone(), window, cx));
        let graph_workbench_view =
            cx.new(|cx| GraphWorkbenchView::new(controller.clone(), composer.clone(), window, cx));
        let devices_view = cx.new(|cx| DevicesView::new(controller.clone(), window, cx));
        let settings_view = cx.new(|cx| SettingsView::new(controller.clone(), window, cx));
        let design_lab = cx.new(|cx| DesignLabView::new(controller.clone(), window, cx));
        let terminal_view = cx.new(|cx| TerminalView::new(controller.clone(), window, cx));
        let mut follows_environment = false;
        let shared_terminal = match shared_source {
            Some(Ok(SharedTerminalSource::Direct(config))) => {
                Some(cx.new(|cx| SharedTerminalView::new(controller.clone(), config, window, cx)))
            }
            Some(Ok(SharedTerminalSource::Environment)) => {
                follows_environment = true;
                None
            }
            Some(Err(reason)) => {
                tracing::warn!(
                    "the shared terminal is not configured, so the legacy terminal is shown: {reason}"
                );
                None
            }
            None => None,
        };
        // In environment mode the pane follows the active environment and project:
        // bound once now, and again whenever the controller changes either.
        let shared_follow = follows_environment.then(|| {
            cx.defer_in(window, |this: &mut Self, window, cx| {
                this.bind_shared_terminal(window, cx)
            });
            cx.observe_in(&controller, window, |this: &mut Self, _, window, cx| {
                this.bind_shared_terminal(window, cx)
            })
        });
        let files_view = cx.new(|cx| FilesView::new(controller.clone(), window, cx));
        let git_review_view = cx.new(|cx| GitReviewView::new(controller.clone(), window, cx));
        #[cfg(feature = "ladybird-presence")]
        let presence_browser =
            cx.new(|cx| PresenceBrowserView::new(controller.clone(), window, cx));
        #[cfg(feature = "ladybird-presence")]
        let _presence_subscription = cx.observe(&presence_browser, |_, _, cx| cx.notify());
        let command_palette = cx.new(|cx| CommandPaletteView::new(controller.clone(), window, cx));
        let shown_surface = controller.read(cx).active_surface;
        let subscriptions = [
            cx.observe_in(&controller, window, |this, controller, window, cx| {
                // Leaving the Design Lab by any path (the menu, the palette, the sidebar)
                // ends a workbench preview chosen there and returns focus to the surface
                // that replaced it, as Back and Escape do; otherwise focus stays on the
                // unmounted Lab and the workbench's keys stop working.
                let surface = controller.read(cx).active_surface;
                if this.shown_surface == ActiveSurface::DesignLab
                    && surface != ActiveSurface::DesignLab
                {
                    controller.update(cx, |ctrl, cx| {
                        ctrl.end_lab_workbench_preview(Some(window), cx)
                    });
                    this.focus_shown_surface(window, cx);
                }
                this.shown_surface = surface;
                cx.notify();
            }),
            // Match System follows macOS when its light/dark appearance changes.
            cx.observe_window_appearance(window, |this, window, cx| {
                Self::apply_active_appearance(&this.controller, window, cx);
            }),
            // Leaving the Design Lab returns focus to the surface that replaced it.
            cx.subscribe_in(
                &design_lab,
                window,
                |this, _, _: &DismissEvent, window, cx| {
                    this.focus_shown_surface(window, cx);
                },
            ),
        ];

        Self {
            focus_handle: cx.focus_handle(),
            controller,
            sidebar,
            composer,
            thread_workspace,
            graph_workbench_view,
            devices_view,
            settings_view,
            design_lab,
            terminal_view,
            shared_terminal,
            shared_binding: None,
            _shared_bind: None,
            _shared_follow: shared_follow,
            files_view,
            git_review_view,
            #[cfg(feature = "ladybird-presence")]
            presence_browser,
            #[cfg(feature = "ladybird-presence")]
            _presence_subscription,
            command_palette,
            should_move_window: false,
            sidebar_split: cx.new(|_| ResizableState::default()),
            terminal_split: cx.new(|_| ResizableState::default()),
            shown_surface,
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

    /// The shared terminal pane, when one is mounted in place of the legacy view.
    pub fn shared_terminal(&self) -> Option<Entity<SharedTerminalView>> {
        self.shared_terminal.clone()
    }

    #[cfg(feature = "ladybird-presence")]
    pub fn presence_browser(&self) -> Entity<PresenceBrowserView> {
        self.presence_browser.clone()
    }

    pub fn controller(&self) -> Entity<DesktopController> {
        self.controller.clone()
    }

    pub fn composer(&self, _cx: &App) -> Entity<ComposerView> {
        self.composer.clone()
    }

    pub fn graph_workbench_view(&self) -> Entity<GraphWorkbenchView> {
        self.graph_workbench_view.clone()
    }

    pub fn settings_view(&self) -> Entity<SettingsView> {
        self.settings_view.clone()
    }

    pub fn design_lab(&self) -> Entity<DesignLabView> {
        self.design_lab.clone()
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
        self.focus_shown_surface(window, cx);
    }

    fn focus_shown_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Only the conversation shows the composer; elsewhere keep focus on the workbench so
        // its keys keep working instead of focusing a hidden field.
        let handle = if self.controller.read(cx).active_surface == ActiveSurface::Thread {
            self.composer(cx).read(cx).focus_handle(cx)
        } else {
            self.focus_handle.clone()
        };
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

    fn on_open_design_lab(
        &mut self,
        _: &OpenDesignLab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller
            .update(cx, |ctrl, cx| ctrl.open_design_lab(cx));
        let handle = self.design_lab.focus_handle(cx);
        window.focus(&handle, cx);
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

    fn on_open_workbench(&mut self, _: &OpenWorkbench, _: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |ctrl, cx| {
            ctrl.open_workbench(cx);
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
        window: &mut Window,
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
            } else if ctrl.active_surface == ActiveSurface::Workbench {
                if ctrl.active_workbench_canvas.is_some() {
                    ctrl.close_workbench_canvas(cx);
                } else {
                    ctrl.active_surface = if ctrl.active_thread.is_some() {
                        ActiveSurface::Thread
                    } else {
                        ActiveSurface::Home
                    };
                    cx.notify();
                }
            } else if matches!(
                ctrl.active_surface,
                ActiveSurface::Settings | ActiveSurface::Devices | ActiveSurface::DesignLab
            ) {
                ctrl.leave_focused_surface(Some(window), cx);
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
        // The Design Lab is focused the same way; its panels and processes stay alive.
        let focused_surface = matches!(
            active_surface,
            ActiveSurface::Settings | ActiveSurface::DesignLab
        );
        let show_work_sidebar = ctrl.sidebar_visible && !focused_surface;
        let terminal_open = ctrl.terminal_drawer_open && !focused_surface;
        let diff_open = ctrl.diff_panel_open && !focused_surface;
        let files_open = ctrl.files_panel_open && !focused_surface;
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
            ActiveSurface::DesignLab => self.design_lab.clone().into_any_element(),
            ActiveSurface::Devices => self.devices_view.clone().into_any_element(),
            ActiveSurface::Workbench => self.graph_workbench_view.clone().into_any_element(),
            _ => self.thread_workspace.clone().into_any_element(),
        };

        let center_pane = if terminal_open {
            v_resizable("platinum-center-terminal-split")
                .with_state(&self.terminal_split)
                .child(
                    resizable_panel()
                        .child(div().size_full().min_w_0().min_h_0().child(primary_content)),
                )
                .child(
                    resizable_panel()
                        .size(px(230.0))
                        .size_range(px(140.0)..px(460.0))
                        .child(match &self.shared_terminal {
                            Some(shared) => shared.clone().into_any_element(),
                            None => self.terminal_view.clone().into_any_element(),
                        }),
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

        // Split top chrome: left sidebar top cap + open middle canvas + right tools top cap
        // (zero full-width top bar or horizontal border cutting across the middle of the screen).
        let (left_cap_context, middle_context) = match active_surface {
            ActiveSurface::Settings => (
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Button::new("platinum-tb-back")
                            .small()
                            .ghost()
                            .icon(app_icon_name(AppIcon::Back))
                            .accessibility_label("Back to workspace")
                            .tooltip("Back to workspace (Esc)")
                            .on_click(move |_, window, cx| {
                                ctrl_back.update(cx, |ctrl, cx| {
                                    ctrl.leave_focused_surface(Some(window), cx);
                                });
                            }),
                    )
                    .child(div().text_sm().font_medium().child("Settings"))
                    .into_any_element(),
                None,
            ),
            ActiveSurface::DesignLab => (
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Button::new("platinum-tb-back")
                            .small()
                            .ghost()
                            .icon(app_icon_name(AppIcon::Back))
                            .accessibility_label("Back to workspace")
                            .tooltip("Back to workspace (Esc)")
                            .on_click(move |_, window, cx| {
                                ctrl_back.update(cx, |ctrl, cx| {
                                    ctrl.leave_focused_surface(Some(window), cx);
                                });
                            }),
                    )
                    .child(div().text_sm().font_medium().child("Design Lab"))
                    .into_any_element(),
                None,
            ),
            ActiveSurface::Devices => (
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(app_icon(AppIcon::Devices).small())
                    .child(div().text_sm().font_medium().child("Devices"))
                    .into_any_element(),
                None,
            ),
            ActiveSurface::Workbench => {
                let canvas_title = ctrl
                    .active_workbench_canvas
                    .as_ref()
                    .and_then(|cid| ctrl.workbench.canvas(cid))
                    .map(|c| c.title.clone());
                (
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(app_icon(AppIcon::Workbench).small())
                        .child(div().text_sm().font_medium().child("Graph Workbench"))
                        .when_some(canvas_title, |row, title| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("/"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .truncate()
                                    .max_w(rems(18.0))
                                    .child(title),
                            )
                        })
                        .into_any_element(),
                    None,
                )
            }
            ActiveSurface::Onboarding => (
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_sm().font_medium().child("Set up Theorem"))
                    .into_any_element(),
                None,
            ),
            ActiveSurface::Home => (
                h_flex()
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
                None,
            ),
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
                let left = div()
                    .text_sm()
                    .font_medium()
                    .text_color(theme.sidebar_foreground)
                    .truncate()
                    .child(active_project_title.unwrap_or_else(|| "Threads".to_string()))
                    .into_any_element();
                let mid = h_flex()
                    .min_w_0()
                    .px_3()
                    .gap_1p5()
                    .items_center()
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
                    .into_any_element();
                (left, Some(mid))
            }
        };

        let presence_panel_open = {
            // Focused surfaces hide the presence pane as they hide Files and Review.
            #[cfg(feature = "ladybird-presence")]
            {
                self.presence_browser.read(cx).open && !focused_surface
            }
            #[cfg(not(feature = "ladybird-presence"))]
            {
                false
            }
        };

        let right_panel_open = files_open || diff_open || presence_panel_open;

        // Left sidebar top cap: lives directly inside the sidebar column when visible so its width
        // and right hairline always align 1:1 with the resizable sidebar below it. Avoids creating
        // a second `TitleBar` (which would duplicate static `"title-bar"` IDs and non-macOS window
        // controls) while preserving macOS traffic-light padding, window drag, and double-click
        // zoom.
        let left_cap_padding = if cfg!(target_os = "macos") {
            px(80.0)
        } else {
            px(10.0)
        };
        let mut left_sidebar_cap = Some(
            h_flex()
                .id("platinum-left-sidebar-cap")
                .flex_shrink_0()
                .h(px(38.0))
                .pl(left_cap_padding)
                .pr_2p5()
                .gap_1p5()
                .items_center()
                .bg(theme.sidebar)
                .border_b_1()
                .border_r_1()
                .border_color(theme.sidebar_border)
                .window_control_area(WindowControlArea::Drag)
                .when(show_work_sidebar, |el| el.w_full())
                .when(!show_work_sidebar, |el| el.rounded_br_md())
                .on_mouse_down_out(cx.listener(|this, _, _, _| {
                    this.should_move_window = false;
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, _| {
                        this.should_move_window = !window.default_prevented();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.should_move_window = false;
                    }),
                )
                .on_mouse_move(
                    cx.listener(|this, event: &gpui_kit::MouseMoveEvent, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.should_move_window = false;
                            return;
                        }
                        if this.should_move_window {
                            this.should_move_window = false;
                            cx.stop_active_drag(window);
                            window.start_window_move();
                        }
                    }),
                )
                .on_double_click(|_, window, _| {
                    #[cfg(target_os = "macos")]
                    window.titlebar_double_click();
                    #[cfg(not(target_os = "macos"))]
                    window.zoom_window();
                })
                .when(!focused_surface, |el| {
                    el.child(
                        Button::new("platinum-tb-sidebar")
                            .small()
                            .when(show_work_sidebar, |b| b.ghost())
                            .when(!show_work_sidebar, |b| b.secondary())
                            .icon(app_icon_name(AppIcon::Sidebar))
                            .accessibility_label("Toggle Sidebar")
                            .tooltip_with_action("Toggle Sidebar", &ToggleSidebar, None)
                            .on_click(move |_, _, cx| {
                                ctrl_sidebar.update(cx, |ctrl, cx| {
                                    ctrl.sidebar_visible = !ctrl.sidebar_visible;
                                    cx.notify();
                                });
                            }),
                    )
                })
                .child(left_cap_context),
        );

        // Right tools top cap: the window's single `TitleBar` (keeping native right-corner window
        // controls on non-macOS and avoiding duplicate static element IDs). Lives directly above
        // the open right-hand pane for exact 1:1 left-border alignment, or sits as a compact
        // top-right tool cap when no right pane is open.
        let mut right_tools_cap = Some(
            TitleBar::new()
                .h(px(38.0))
                .pl_0()
                .when(right_panel_open, |el| el.w_full())
                .bg(if right_panel_open {
                    theme.background
                } else {
                    theme.sidebar
                })
                .border_b_1()
                .border_l_1()
                .border_color(theme.border)
                .when(!right_panel_open, |el| el.rounded_bl_md())
                .child(
                    h_flex()
                        .w_full()
                        .h_full()
                        .px_2p5()
                        .gap_0p5()
                        .items_center()
                        .justify_end()
                        .child(
                            Button::new("platinum-tb-cmd")
                                .small()
                                .when(palette_open, |b| b.secondary())
                                .when(!palette_open, |b| b.ghost())
                                .icon(app_icon_name(AppIcon::Commands))
                                .accessibility_label("Command Palette")
                                .tooltip_with_action("Command Palette", &OpenCommandPalette, None)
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
                                .tooltip_with_action("Files & Editor", &ToggleFilesPanel, None)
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
                                .tooltip_with_action("Terminal", &ToggleTerminalPanel, None)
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
                                .tooltip_with_action("Code Review", &ToggleDiffPanel, None)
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
                        .when(cfg!(feature = "ladybird-presence"), |row| {
                            #[cfg(feature = "ladybird-presence")]
                            {
                                let pb = self.presence_browser.clone();
                                let pb_open = pb.read(cx).open;
                                row.child(
                                    Button::new("platinum-tb-presence")
                                        .small()
                                        .when(pb_open, |b| b.secondary())
                                        .when(!pb_open, |b| b.ghost())
                                        .icon(IconName::Globe)
                                        .accessibility_label("Ladybird & Theo Presence")
                                        .tooltip("Ladybird & Theo Presence")
                                        .on_click(move |_, _, cx| {
                                            pb.update(cx, |view, cx| {
                                                view.set_open(!view.open, cx);
                                            });
                                        }),
                                )
                            }
                            #[cfg(not(feature = "ladybird-presence"))]
                            {
                                row
                            }
                        })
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
                                            format!("Notifications ({unread_notifications} unread)")
                                        } else {
                                            "Notifications".to_string()
                                        })
                                        .on_click(move |_, _, cx| {
                                            ctrl_notifs.update(cx, |ctrl, cx| {
                                                ctrl.notifications_open = !ctrl.notifications_open;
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
        );

        let left_cap_for_sidebar = if show_work_sidebar {
            left_sidebar_cap.take()
        } else {
            None
        };
        let left_cap_for_center = if !show_work_sidebar {
            left_sidebar_cap.take()
        } else {
            None
        };
        let right_cap_for_panel = if right_panel_open {
            right_tools_cap.take()
        } else {
            None
        };
        let right_cap_for_center = if !right_panel_open {
            right_tools_cap.take()
        } else {
            None
        };

        // Center column: open top drag region (ZERO bar fill, ZERO horizontal border across middle).
        let center_column = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .child(
                h_flex()
                    .w_full()
                    .h(px(38.0))
                    .flex_shrink_0()
                    .items_stretch()
                    .when_some(left_cap_for_center, |row, cap| row.child(cap))
                    .child(
                        h_flex()
                            .id("platinum-open-center-drag")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .bg(theme.background)
                            .window_control_area(WindowControlArea::Drag)
                            .on_mouse_down_out(cx.listener(|this, _, _, _| {
                                this.should_move_window = false;
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, _| {
                                    this.should_move_window = !window.default_prevented();
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, _| {
                                    this.should_move_window = false;
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                |this, event: &gpui_kit::MouseMoveEvent, window, cx| {
                                    if event.pressed_button != Some(MouseButton::Left) {
                                        this.should_move_window = false;
                                        return;
                                    }
                                    if this.should_move_window {
                                        this.should_move_window = false;
                                        cx.stop_active_drag(window);
                                        window.start_window_move();
                                    }
                                },
                            ))
                            .on_double_click(|_, window, _| {
                                #[cfg(target_os = "macos")]
                                window.titlebar_double_click();
                                #[cfg(not(target_os = "macos"))]
                                window.zoom_window();
                            })
                            .when_some(middle_context, |el, ctx| el.child(ctx)),
                    )
                    .when_some(right_cap_for_center, |row, cap| row.child(cap)),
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
            .child(center_pane)
            .into_any_element();

        let sidebar_column = v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when_some(left_cap_for_sidebar, |col, cap| col.child(cap))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .child(self.sidebar.clone()),
            );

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
            .on_action(cx.listener(Self::on_open_design_lab))
            .on_action(cx.listener(Self::on_open_home))
            .on_action(cx.listener(Self::on_open_devices))
            .on_action(cx.listener(Self::on_open_workbench))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_save_active_file))
            .on_action(cx.listener(Self::on_close_active_panel))
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        div()
                            .flex_1()
                            .min_w(if show_work_sidebar {
                                px(280.0)
                            } else {
                                px(200.0)
                            })
                            .min_h_0()
                            .h_full()
                            .child(if show_work_sidebar {
                                h_resizable("platinum-workbench-split")
                                    .with_state(&self.sidebar_split)
                                    .child(
                                        resizable_panel()
                                            .size(px(248.0))
                                            .size_range(px(200.0)..px(380.0))
                                            .child(sidebar_column),
                                    )
                                    .child(resizable_panel().child(center_column))
                                    .into_any_element()
                            } else {
                                center_column
                            }),
                    )
                    .when(right_panel_open, |el| {
                        el.child(
                            v_flex()
                                .min_w_0()
                                .min_h_0()
                                .h_full()
                                .when_some(right_cap_for_panel, |col, cap| col.child(cap))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .flex_1()
                                        .min_w_0()
                                        .min_h_0()
                                        .items_stretch()
                                        .when(files_open, |row| row.child(self.files_view.clone()))
                                        .when(diff_open, |row| {
                                            row.child(self.git_review_view.clone())
                                        })
                                        .when(presence_panel_open, |row| {
                                            #[cfg(feature = "ladybird-presence")]
                                            {
                                                row.child(self.presence_browser.clone())
                                            }
                                            #[cfg(not(feature = "ladybird-presence"))]
                                            {
                                                row
                                            }
                                        }),
                                ),
                        )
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
                                            div().text_xs().font_semibold().child("Notifications"),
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
                                            .child(div().mt_1p5().size(px(6.0)).rounded_full().bg(
                                                if item.read {
                                                    theme.muted_foreground
                                                } else {
                                                    tone
                                                },
                                            ))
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
