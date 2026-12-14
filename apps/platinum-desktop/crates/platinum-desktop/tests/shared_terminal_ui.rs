//! PUW-043..047 in a real GPUI window: the shared Theorem-UI Shell pane, rendered
//! natively, typed into with platform key events, bound to a real Theorem
//! environment host (`theorem-ide-host --http`) running a real PTY.
//!
//! Point `PLATINUM_IDE_HOST_BIN` at a built host and run with `--ignored`; without
//! it the test is reported ignored, which is not a pass.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Focusable as _, TestAppContext, WindowBounds,
    WindowOptions, px, size,
};
use platinum_desktop::shared_terminal::{SharedTerminalConfig, SharedTerminalView};
use platinum_desktop::{DesktopController, DesktopLaunchConfig};
use platinum_theorem::auth::MemoryCredentialStore;
use platinum_theorem::environment_terminal::EnvironmentEndpoint;

const TENANT: &str = "platinum-ui";
const WORKSPACE: &str = "platinum-ui";

struct Host {
    child: Child,
    address: String,
    _root: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_host(binary: &str, token: &str) -> Host {
    let root = tempfile::tempdir().expect("host root");
    let token_file = root.path().join("token");
    std::fs::write(&token_file, token).expect("token file");
    let mut child = Command::new(binary)
        .arg("--http")
        .env("THEOREM_ENVIRONMENT_TENANT", TENANT)
        .env("THEOREM_ENVIRONMENT_TOKEN_FILE", &token_file)
        .env("THEOREM_ENVIRONMENT_ROOT", root.path())
        .env("THEOREM_ENVIRONMENT_LISTEN", "127.0.0.1:0")
        .env("SHELL", "/bin/sh")
        .env("ENV", "")
        .env("PS1", "$ ")
        .env_remove("THEOREM_HERDR_HC")
        .env_remove("THEOREM_HERDR_SESSION")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start theorem-ide-host");
    let stderr = child.stderr.take().expect("host stderr");
    let (found, address) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(at) = line.strip_prefix("theorem environment host listening on ") {
                let _ = found.send(at.trim().to_owned());
            }
        }
    });
    let address = address
        .recv_timeout(Duration::from_secs(20))
        .expect("the host printed its address");
    Host {
        child,
        address,
        _root: root,
    }
}

fn pump_until(
    cx: &mut TestAppContext,
    what: &str,
    view: &Entity<SharedTerminalView>,
    mut done: impl FnMut(&str) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        let screen = cx.update(|cx| view.read(cx).screen());
        if done(&screen) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; the pane shows:\n{screen}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Whether the shell's `sleep 37` is running.
fn sleeping() -> bool {
    Command::new("pgrep")
        .args(["-f", "^sleep 37$"])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &[&str]) {
    for key in keys {
        cx.update_window(window, |_, window, cx| window.press(key, cx))
            .expect("press");
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
#[ignore = "needs PLATINUM_IDE_HOST_BIN: a built theorem-ide-host"]
fn the_shared_shell_pane_opens_a_host_shell_and_types_through_gpui(cx: &mut TestAppContext) {
    let binary = std::env::var("PLATINUM_IDE_HOST_BIN")
        .expect("PLATINUM_IDE_HOST_BIN names a built theorem-ide-host");
    let token = format!("platinum-ui-{}", uuid::Uuid::new_v4());
    let host = start_host(&binary, &token);
    let profile = tempfile::tempdir().expect("profile");
    cx.update(gpui_kit::init);
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(
                DesktopLaunchConfig {
                    profile_dir: profile.path().to_path_buf(),
                    legacy_profile_dir: None,
                    workspace_roots: Vec::new(),
                },
                Arc::new(MemoryCredentialStore::new()),
            )
            .expect("load controller")
        })
    });
    let config = SharedTerminalConfig {
        endpoint: EnvironmentEndpoint::direct_host(
            &format!("http://{}", host.address),
            WORKSPACE,
            &token,
            TENANT,
        ),
        environment: None,
    };
    let ctrl = controller.clone();
    let (window, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(900.0), px(520.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| SharedTerminalView::new(ctrl, config, window, cx)),
        )
        .expect("open window")
    });
    cx.update_window(window, |_, window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    })
    .expect("focus the pane");

    // The pane lists what the host offers; the grid fits the window.
    pump_until(cx, "the host's shell profile", &view, |s| {
        s.contains("Start Shell")
    });
    let (cols, rows) = cx.update(|cx| view.read(cx).grid());
    assert!(
        cols >= 40 && rows >= 10,
        "the grid fits the window: {cols}x{rows}"
    );

    // Enter on the chooser starts a shell on the host; typing goes through GPUI key
    // events, the pane's key routing and the host's PTY.
    press(cx, window, &["enter"]);
    pump_until(cx, "the shell prompt", &view, |s| {
        s.lines().any(|l| l.trim_end().ends_with('$'))
    });
    press(
        cx,
        window,
        &[
            "e", "c", "h", "o", "space", "p", "l", "a", "t", "space", "o", "k", "enter",
        ],
    );
    pump_until(cx, "the command's output", &view, |s| {
        s.lines().any(|line| line.trim() == "plat ok")
    });

    // Ctrl+C reaches the program as the interrupt, not Platinum. It is sent only
    // once the program is running, or the shell would take it instead.
    press(
        cx,
        window,
        &["s", "l", "e", "e", "p", "space", "3", "7", "enter"],
    );
    let started = Instant::now();
    while !sleeping() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "sleep 37 never started"
        );
        cx.background_executor
            .advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        thread::sleep(Duration::from_millis(50));
    }
    press(cx, window, &["ctrl-c"]);
    press(
        cx,
        window,
        &["e", "c", "h", "o", "space", "b", "a", "c", "k", "enter"],
    );
    pump_until(cx, "the prompt after an interrupt", &view, |s| {
        s.lines().any(|line| line.trim() == "back")
    });
    assert!(!sleeping(), "the interrupt ended the program");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the prompt came back because of the interrupt, not because sleep ended"
    );

    cx.update_window(window, |_, window, _| window.remove_window())
        .expect("close");
    drop(view);
    drop(controller);
    cx.run_until_parked();
    drop(host);
}

/// Pump the window until `done` holds, advancing the pane's timers.
fn settle_until(
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// PUW-045 in the workbench: with `PLATINUM_SHARED_TERMINAL=environment` the pane
/// follows the active Theorem environment and project. It reaches the IDE host
/// through the environment's own admitted connection (the loopback Theorem server
/// forwarding to the real host), and a new active project rebinds it.
#[gpui_kit::test]
#[ignore = "needs PLATINUM_IDE_HOST_BIN: a built theorem-ide-host"]
fn the_workbench_binds_the_shared_pane_to_the_active_environment_and_project(
    cx: &mut TestAppContext,
) {
    use platinum_core::ids::EnvironmentId;
    use platinum_desktop::actions::ToggleTerminalPanel;
    use platinum_desktop::shared_terminal::SharedTerminalSource;
    use platinum_desktop::workbench::WorkbenchView;
    use platinum_theorem::environment_terminal::project_workspace;
    use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};

    const BEARER: &str = "platinum-ui-bearer";
    let binary = std::env::var("PLATINUM_IDE_HOST_BIN")
        .expect("PLATINUM_IDE_HOST_BIN names a built theorem-ide-host");
    let host_token = format!("platinum-ui-{}", uuid::Uuid::new_v4());
    let host = start_host(&binary, &host_token);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let server = runtime
        .block_on(LocalTheoremServer::start(
            TENANT,
            "principal-ui",
            BEARER,
            None,
            LocalProviderMode::default(),
        ))
        .expect("local theorem server");
    server.bind_environment_host(format!("http://{}", host.address), host_token);

    let profile = tempfile::tempdir().expect("profile");
    cx.update(gpui_kit::init);
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(
                DesktopLaunchConfig {
                    profile_dir: profile.path().to_path_buf(),
                    legacy_profile_dir: None,
                    workspace_roots: Vec::new(),
                },
                Arc::new(MemoryCredentialStore::new()),
            )
            .expect("load controller")
        })
    });
    let ctrl = controller.clone();
    let (window, workbench) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                cx.new(|cx| {
                    WorkbenchView::with_shared_terminal_source(
                        ctrl,
                        Some(Ok(SharedTerminalSource::Environment)),
                        window,
                        cx,
                    )
                })
            },
        )
        .expect("open window")
    });
    cx.run_until_parked();
    assert!(
        cx.update(|cx| workbench.read(cx).shared_terminal())
            .is_none(),
        "no environment yet: the legacy terminal stays"
    );

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some(BEARER.to_owned()),
                cx,
            )
            .expect("connect the Theorem environment");
        })
    });
    settle_until(cx, "the pane to bind", |cx| {
        cx.update(|cx| workbench.read(cx).shared_terminal())
            .is_some()
    });
    let first = cx
        .update(|cx| workbench.read(cx).shared_terminal())
        .expect("bound");
    assert_eq!(
        cx.update(|cx| first.read(cx).workspace().to_owned()),
        project_workspace("proj-default")
    );
    // Toggle Terminal shows the shared pane and moves focus into it; it does not
    // start a local PTY behind it. Toggling again hides it and takes focus back.
    let toggle = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.dispatch_action(Box::new(ToggleTerminalPanel), cx)
        })
        .expect("toggle the terminal");
        cx.run_until_parked();
    };
    let pane_focused = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            first.read(cx).focus_handle(cx).is_focused(window)
        })
        .expect("read focus")
    };
    // The person is working in the workbench: its keys and menu commands reach it.
    cx.update_window(window, |_, window, cx| {
        let handle = workbench.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    })
    .expect("focus the workbench");
    toggle(cx);
    assert!(cx.update(|cx| controller.read(cx).terminal_drawer_open));
    assert!(
        pane_focused(cx),
        "opening the terminal focuses the shared pane"
    );
    toggle(cx);
    assert!(!cx.update(|cx| controller.read(cx).terminal_drawer_open));
    assert!(!pane_focused(cx), "closing it gives focus back");
    toggle(cx);
    assert!(pane_focused(cx));
    assert!(
        cx.update(|cx| controller.read(cx).active_terminal.is_none()),
        "no legacy PTY was opened behind the shared pane"
    );
    pump_until(cx, "the host's shell profile", &first, |s| {
        s.contains("Start Shell")
    });
    press(cx, window, &["enter"]);
    pump_until(cx, "the shell prompt", &first, |s| {
        s.lines().any(|l| l.trim_end().ends_with('$'))
    });
    press(
        cx,
        window,
        &[
            "e", "c", "h", "o", "space", "v", "i", "a", "space", "t", "h", "e", "o", "r", "e", "m",
            "enter",
        ],
    );
    pump_until(
        cx,
        "the command's output through the forward",
        &first,
        |s| s.lines().any(|line| line.trim() == "via theorem"),
    );

    // A new active project is a new workspace: the pane rebinds to it.
    let project = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.create_project("Second", cx).expect("create project")
        })
    });
    let wanted = project_workspace(project.as_str());
    assert_ne!(wanted, project_workspace("proj-default"));
    settle_until(cx, "the pane to rebind", |cx| {
        cx.update(|cx| {
            workbench
                .read(cx)
                .shared_terminal()
                .is_some_and(|pane| pane.read(cx).workspace() == wanted)
        })
    });
    let second = cx
        .update(|cx| workbench.read(cx).shared_terminal())
        .expect("rebound");
    assert_ne!(
        second.entity_id(),
        first.entity_id(),
        "a new pane, not a renamed one"
    );
    pump_until(cx, "the new workspace's shell profile", &second, |s| {
        s.contains("Start Shell")
    });

    cx.update_window(window, |_, window, _| window.remove_window())
        .expect("close");
    drop((first, second, workbench, controller));
    cx.run_until_parked();
    drop(server);
    drop(runtime);
    drop(host);
}
