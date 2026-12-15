use std::path::PathBuf;

use clap::Parser;
use gpui_kit::component::TitleBar;
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use platinum_desktop::actions::{bind_keys_and_menus, bind_keys_from_store};
use platinum_desktop::{DesktopController, DesktopLaunchConfig, LaunchConnection, WorkbenchView};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "platinum-desktop",
    version,
    about = "Native browser-free Platinum Desktop workbench for Theorem"
)]
struct Cli {
    /// Directory for durable Platinum Desktop state (settings, appearance, onboarding, panels).
    #[arg(long)]
    profile_dir: Option<PathBuf>,

    /// Optional legacy browser profile directory for read-only preference migration.
    #[arg(long)]
    legacy_profile_dir: Option<PathBuf>,

    /// Optional Theorem HTTP base URL to connect on startup (e.g. http://127.0.0.1:4100).
    #[arg(long)]
    theorem_url: Option<String>,

    /// Optional bearer token for the startup Theorem environment.
    #[arg(long)]
    token: Option<String>,

    /// Workspace repository roots to attach to the multi-repo Git & Review panel.
    #[arg(long = "workspace-root")]
    workspace_roots: Vec<PathBuf>,

    /// Open the native window, verify mount, and exit cleanly after first frame.
    #[arg(long)]
    verify_window: bool,
}

fn default_profile_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("platinum-desktop")
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let profile_dir = cli.profile_dir.unwrap_or_else(default_profile_dir);
    let launch = DesktopLaunchConfig {
        profile_dir,
        legacy_profile_dir: cli.legacy_profile_dir,
        workspace_roots: cli.workspace_roots,
    };

    let connection = match cli.theorem_url {
        Some(url) => LaunchConnection::CommandLine {
            url,
            token: cli.token,
        },
        None => LaunchConnection::Saved,
    };
    let verify_window = cli.verify_window;

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            bind_keys_and_menus(cx);

            let controller = cx.new(|_| {
                DesktopController::load(launch.clone()).expect("load platinum desktop stores")
            });
            let kb_store = controller.read(cx).keybindings.clone();
            bind_keys_from_store(cx, &kb_store);

            controller.update(cx, |ctrl, cx| {
                ctrl.connect_at_launch(connection.clone(), cx)
            });

            let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
            // Integrate native macOS traffic lights, dragging, double-click zoom, and
            // fullscreen directly into the single contextual GPUI Kit TitleBar (`P3-01`, `GP-TITLE`)
            // while keeping the OS window title "Platinum" for Mission Control & VoiceOver.
            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some("Platinum".into());
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(880.0), px(560.0))),
                titlebar: Some(titlebar),
                ..TitleBar::window_options()
            };

            // The Design Lab's host passes (GPU-001): registered once, encoded only when a
            // specimen is shown.
            platinum_desktop::gpu::install();

            let ctrl_for_window = controller.clone();
            let (window, _) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| WorkbenchView::new(ctrl_for_window.clone(), window, cx))
            })
            .expect("open platinum desktop window");

            // Designs resolve against what this host draws: `backdrop` while the renderer
            // samples the scene, and the system's Reduce Transparency. Checked again every
            // two seconds, so a backdrop device error or a changed setting reaches designs.
            let ctrl_for_host = controller.clone();
            cx.spawn(async move |cx| {
                loop {
                    let host = platinum_desktop::gpu::design_host();
                    let reported = cx.update_window(window, |_, window, cx| {
                        ctrl_for_host.update(cx, |ctrl, cx| {
                            ctrl.set_design_environment(
                                host.capabilities,
                                host.reduced_transparency,
                                Some(window),
                                cx,
                            )
                        })
                    });
                    if reported.is_err() {
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                }
            })
            .detach();

            cx.activate(true);

            if verify_window {
                let ctrl_verify = controller.clone();
                cx.spawn(async move |cx| {
                    for _ in 0..80 {
                        let still_connecting = cx
                            .update(|cx| !ctrl_verify.read(cx).connecting_environments.is_empty());
                        if !still_connecting {
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(25))
                            .await;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(200))
                        .await;
                    cx.update(|cx| {
                        let obs = ctrl_verify.read(cx).observe(cx);
                        println!(
                            "{}",
                            serde_json::to_string(&obs).expect("serialize window verification")
                        );
                        cx.quit();
                    });
                })
                .detach();
            }
        });
}
