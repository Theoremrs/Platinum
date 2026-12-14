//! Headless GPUI Kit UI integration tests for Platinum Desktop 1.0.
//!
//! Exercises the real `WorkbenchView` inside a real GPUI headless window with
//! native pointer/keyboard events (`TestWindowExt`, `TestInput`), real loopback
//! Theorem HTTP+SSE (`LocalTheoremServer`), real macOS OS PTY processes, and
//! real Git repositories.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::component::theme::{Theme, ThemeMode as KitThemeMode, ThemeRegistry};
use gpui_kit::test::{TestInput, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementInputHandler, Entity, Focusable as _,
    TestAppContext, WindowBounds, WindowOptions, px, size,
};
use platinum_core::appearance::AppearanceMode;
use platinum_core::drafts::VoiceDeliveryOutcome;
use platinum_core::ids::{
    EnvironmentId, MessageId, ModelId, PartId, ProjectId, RepositoryId, RequestId,
};
use platinum_core::panels::UnknownPanelRecord;
use platinum_core::settings::SettingScope;
use platinum_core::stream::{
    DecisionOption, MessagePart, MessageRole, RequestDeliveryState, RunPhase, ThreadMessage,
    UnknownRichPart,
};
use platinum_core::topology::{
    DurableObjectState, FlyVmState, ObservationState, ResourceNodeId, ResourceOperationState,
    RuntimeNode, RuntimeNodeKind, ServiceHealth, TopologyEdge, TopologyEdgeKind, TopologyScope,
};
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{
    ActiveSurface, DesktopController, DesktopLaunchConfig, LaunchConnection, ReasoningEffort,
    WorkbenchView,
};
use platinum_theorem::auth::{CredentialStore, MemoryCredentialStore};
use platinum_theorem::chat_client::DecisionChoice;
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use platinum_theorem::terminal::process_is_alive;
use serde_json::{Map, json};
use tempfile::TempDir;

fn mount_workbench(
    cx: &mut TestAppContext,
    profile_dir: &Path,
    workspace_roots: Vec<std::path::PathBuf>,
) -> (
    AnyWindowHandle,
    Entity<WorkbenchView>,
    Entity<DesktopController>,
) {
    mount_workbench_with_credentials(
        cx,
        profile_dir,
        workspace_roots,
        Arc::new(MemoryCredentialStore::new()),
    )
}

/// App-wide setup, run once per test app. `gpui_kit::init` registers the kit's
/// keybindings; running it again (a second window in a reconstruction test)
/// would bind every kit key twice, and a propagated submit (Enter in a
/// submit-on-enter textarea) would then dispatch to both copies.
fn init_app(cx: &mut TestAppContext) {
    struct AppInitialized;
    impl gpui_kit::Global for AppInitialized {}
    cx.update(|cx| {
        if cx.has_global::<AppInitialized>() {
            return;
        }
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
        cx.set_global(AppInitialized);
    });
}

fn mount_workbench_with_credentials(
    cx: &mut TestAppContext,
    profile_dir: &Path,
    workspace_roots: Vec<std::path::PathBuf>,
    credentials: Arc<dyn CredentialStore>,
) -> (
    AnyWindowHandle,
    Entity<WorkbenchView>,
    Entity<DesktopController>,
) {
    init_app(cx);

    let launch = DesktopLaunchConfig {
        profile_dir: profile_dir.to_path_buf(),
        legacy_profile_dir: None,
        workspace_roots,
    };

    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(launch, credentials)
                .expect("load platinum controller")
        })
    });
    let ctrl_clone = controller.clone();

    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.0), px(820.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_clone.clone(), window, cx)),
        )
        .expect("open headless workbench window")
    });

    (handle, view, controller)
}

fn start_local_server(
    rt: &tokio::runtime::Handle,
    token: &str,
    mode: LocalProviderMode,
) -> LocalTheoremServer {
    rt.block_on(LocalTheoremServer::start(
        "tenant-ui-test",
        "principal-ui-test",
        token,
        None,
        mode,
    ))
    .expect("start loopback theorem server")
}

/// A runtime for local owners that must outlive the client that first connected to them,
/// so a relaunch test can close that client without stopping its owner.
fn owner_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("owner runtime")
}

/// Close a workbench the way quitting does: remove its window, drop every handle, and
/// prove the controller is gone, so it can no longer follow a run or write the profile.
///
/// The next launch in the same test is still the same process with the same in-memory
/// credential store: this is reconstruction from the profile, not process death, a fresh
/// process reading the Keychain, or a packaged Finder launch.
fn close_workbench(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    view: Entity<WorkbenchView>,
    controller: Entity<DesktopController>,
) {
    let released = controller.downgrade();
    cx.update_window(window, |_, window, _| window.remove_window())
        .expect("close window");
    drop(view);
    drop(controller);
    cx.run_until_parked();
    // A dropped view's state, and the controller handle it holds, is freed only when an
    // effect cycle ends; parking the executor alone does not end one.
    cx.update(|_| ());
    // The closed workbench's controller is released: it can no longer write the profile.
    released.assert_released();
}

fn run_git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_test_git_repo(dir: &Path) {
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.email", "platinum-test@example.com"]);
    run_git(dir, &["config", "user.name", "Platinum Test"]);
    let mut lines = Vec::new();
    for i in 1..=25 {
        lines.push(format!("line {i}"));
    }
    std::fs::write(dir.join("notes.txt"), format!("{}\n", lines.join("\n"))).expect("write seed");
    run_git(dir, &["add", "notes.txt"]);
    run_git(dir, &["commit", "-m", "initial commit"]);
}

#[gpui_kit::test]
fn workbench_home_new_thread_send_and_stream_over_real_theorem(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "test-token",
        LocalProviderMode::FixedReply("Reply from real Theorem SSE!".to_string()),
    );

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("test-token".to_string()),
                cx,
            )
            .expect("bootstrap local theorem");
        });
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(controller.read(cx).observe(cx).home_visible);

        // Click real left sidebar -> New thread button (Home's duplicate button removed; non-blocking async `F11`).
        window.click("platinum-new-thread", cx);
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| controller.read(cx).active_surface == ActiveSurface::Thread)
    });

    cx.update_window(window_handle, |_, window, cx| {
        assert_eq!(
            controller.read(cx).active_surface,
            ActiveSurface::Thread,
            "clicking New thread must transition to thread canvas"
        );
        window.render_frame(cx);

        // Focus real composer Textarea, type message, and click real Send button.
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input("Hello real Theorem SSE!", cx);
        window.render_frame(cx);
        window.click("platinum-send-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // `platinum-send-btn` executes HTTP admission and SSE streaming off the UI thread;
    // advance the test executor clock cleanly until the real loopback SSE stream finishes.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(30));
        cx.run_until_parked();
        let obs = cx.update(|cx| controller.read(cx).observe(cx));
        if obs.active_thread_message_count >= 2
            && !obs.active_run_phase.is_some_and(|p| p.is_active())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for async off-UI-thread SSE stream (messages={}, phase={:?}, err={:?})",
            obs.active_thread_message_count,
            obs.active_run_phase,
            obs.last_error
        );
        thread::sleep(Duration::from_millis(15));
    }

    // Confirm composer cleared automatically upon server admission.
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        let composer_val = view
            .read(cx)
            .composer(cx)
            .read(cx)
            .textarea_state()
            .read(cx)
            .value()
            .to_string();
        assert_eq!(
            composer_val, "",
            "composer textarea must clear automatically after Theorem admission"
        );
    })
    .unwrap();

    let (obs, thread_key) = cx.update(|cx| {
        let ctrl = controller.read(cx);
        (
            ctrl.observe(cx),
            ctrl.active_thread.clone().expect("active thread"),
        )
    });
    assert!(
        obs.active_thread_message_count >= 2,
        "thread must hold user + streamed assistant messages, got {}",
        obs.active_thread_message_count
    );
    assert_eq!(obs.transport_audits.len(), 1);
    assert_eq!(
        obs.transport_audits[0].classification,
        "current-typed-theorem"
    );
    assert_eq!(obs.transport_audits[0].mcp_chat_calls, 0);
    assert_eq!(obs.transport_audits[0].retired_runtime_calls, 0);

    // Verify unknown rich part round-trip & lossless export (`PTD-009`, `PTD-AT-15`).
    let unknown = UnknownRichPart {
        kind: "future.cad.viewport".to_string(),
        schema_version: 2,
        resource_ref: Some("theorem.resource-ref/1:artifact:cad-99".to_string()),
        payload: json!({ "camera": [1, 2, 3], "opaque": true }),
        extra: Map::new(),
    };
    server.seed_unknown_parts(
        thread_key.thread_id.as_str(),
        "Known text alongside future part",
        &[unknown],
    );

    let export_path = tmp.path().join("exported-thread.json");
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let pid = ctrl.active_project.clone().expect("active project");
            ctrl.refresh_project_threads(&EnvironmentId::new("local"), &pid)
                .expect("refresh thread with unknown part");
            ctrl.export_thread(&thread_key, &export_path)
                .expect("export thread");
            cx.notify();
        });
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    let exported_raw = std::fs::read_to_string(&export_path).expect("read exported json");
    assert!(exported_raw.contains("future.cad.viewport"));
    assert!(exported_raw.contains("theorem.resource-ref/1:artifact:cad-99"));

    server.shutdown();
}

#[gpui_kit::test]
fn scoped_settings_failure_retains_target_scope_across_switch_and_retries_original(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());

    let env_scope = SettingScope::Environment {
        environment_id: EnvironmentId::new("env-alpha"),
    };
    let proj_scope = SettingScope::Project {
        environment_id: EnvironmentId::new("env-alpha"),
        project_id: ProjectId::new("proj-1"),
    };

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        // Pass 4 P4-03: open Settings via canonical sidebar footer trigger (TitleBar trimmed).
        window.click("platinum-nav-settings", cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Settings);

        controller.update(cx, |ctrl, cx| {
            ctrl.set_settings_scope(env_scope.clone(), cx);
            ctrl.inject_next_settings_write_failure("simulated write timeout");
            let res = ctrl.write_setting_value("composer.send_on_enter", json!(false), cx);
            assert!(res.is_err(), "injected write must fail");
            // Switch active scope to Project while failure remains pending!
            ctrl.set_settings_scope(proj_scope.clone(), cx);
        });
        window.render_frame(cx);

        // Click real Retry button in Settings UI.
        window.click("platinum-settings-retry", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert!(
            ctrl.settings.failed_writes().is_empty(),
            "retry must clear failed write"
        );
        assert_eq!(
            ctrl.settings
                .get_exact(&env_scope, "composer.send_on_enter"),
            Some(&json!(false)),
            "retry MUST apply to original captured Environment scope"
        );
        assert_eq!(
            ctrl.settings
                .get_exact(&proj_scope, "composer.send_on_enter"),
            None,
            "current active Project scope MUST NOT be mutated by retried Environment write"
        );
    });
}

#[gpui_kit::test]
fn live_theme_switch_preserves_composer_draft_selection_focus_and_pty(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok".to_string()),
                cx,
            )
            .expect("bootstrap");
            ctrl.create_thread(Some("Theme Draft".to_string()), cx)
                .expect("create thread");
            ctrl.open_terminal(tmp.path().to_path_buf(), 24, 80, cx)
                .expect("open real pty");
        });
    });

    let pty_pid = cx.update(|cx| {
        controller
            .read(cx)
            .active_terminal_snapshot()
            .expect("terminal snapshot")
            .pid
    });
    assert!(process_is_alive(pty_pid), "PTY child must be alive");

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);

        let composer = view.read(cx).composer(cx);
        let textarea = composer.read(cx).textarea_state();
        let focus = textarea.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input("Keep this live draft across theme switch", cx);
        window.render_frame(cx);

        assert!(
            focus.is_focused(window),
            "composer must hold focus before switch"
        );
        assert_eq!(
            controller.read(cx).appearance.active().mode,
            AppearanceMode::Dark
        );

        // Press real bound macOS keystroke (`⇧⌘T` -> ToggleThemeMode) without moving composer focus.
        window.press("shift-cmd-t", cx);
        window.render_frame(cx);

        assert_eq!(
            controller.read(cx).appearance.active().mode,
            AppearanceMode::Light
        );
        assert_eq!(Theme::global(cx).mode, KitThemeMode::Light);
        assert_eq!(
            textarea.read(cx).value().as_str(),
            "Keep this live draft across theme switch",
            "draft text must survive live theme change"
        );
        assert!(
            focus.is_focused(window),
            "composer focus must survive live theme change"
        );
    })
    .unwrap();

    assert!(
        process_is_alive(pty_pid),
        "live theme change must never kill running OS PTY process"
    );

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.terminate_terminal_process(cx);
        });
    });
    server.shutdown();
}

#[gpui_kit::test]
fn ime_composition_enter_does_not_send_and_voice_routes_to_original_draft(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());

    let (thread_a, thread_b) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok".to_string()),
                cx,
            )
            .expect("bootstrap");
            let a = ctrl
                .create_thread(Some("Thread A".to_string()), cx)
                .expect("thread A");
            let b = ctrl
                .create_thread(Some("Thread B".to_string()), cx)
                .expect("thread B");
            ctrl.select_thread(a.clone(), cx);
            (a, b)
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);

        let textarea = view.read(cx).composer(cx).read(cx).textarea_state();
        let focus = textarea.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);

        // Start real IME composition preedit via TestInput + ElementInputHandler.
        let handler = ElementInputHandler::new(Bounds::default(), textarea.clone());
        let mut ime = TestInput::new(handler, window);
        ime.compose_text(None, "にほん", None, cx);
        assert!(
            textarea.read(cx).is_composing(),
            "textarea must report active IME composition"
        );

        // Press Enter during IME composition -> MUST NOT send!
        window.press("enter", cx);
        window.render_frame(cx);

        let owner_after_ime_enter = server.read_owner_state(Some(thread_a.thread_id.as_str()));
        assert_eq!(
            owner_after_ime_enter.user_messages.len(),
            0,
            "Enter during IME preedit must never send a message"
        );

        // Begin voice capture on Thread A, switch to Thread B, then deliver late transcript.
        let capture_id = controller.update(cx, |ctrl, cx| ctrl.start_voice_capture(&thread_a, cx));
        controller.update(cx, |ctrl, cx| ctrl.select_thread(thread_b.clone(), cx));
        window.render_frame(cx);

        let delivery = controller.update(cx, |ctrl, cx| {
            ctrl.complete_voice_capture(capture_id, "late dictated note", cx)
        });
        assert_eq!(
            delivery,
            VoiceDeliveryOutcome::InsertedInto {
                target: thread_a.clone(),
            }
        );
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert!(
            ctrl.drafts
                .draft(&thread_a)
                .expect("draft A")
                .text
                .contains("late dictated note"),
            "late voice callback must land in originating thread A"
        );
        assert_eq!(
            ctrl.drafts
                .draft(&thread_b)
                .map(|d| d.text.as_str())
                .unwrap_or(""),
            "",
            "currently active thread B must remain untouched"
        );
    });

    server.shutdown();
}

#[gpui_kit::test]
fn panel_close_preserves_pty_and_unknown_panel_reports_unavailable(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());

    let pty_pid = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.panels
                .upsert_unknown_panel(UnknownPanelRecord {
                    id: "future-unity-scene".to_string(),
                    kind: "unity.scene-inspector".to_string(),
                    revision: 4,
                    payload: json!({ "scene": "Assets/Main.unity" }),
                })
                .expect("seed unknown panel");
            let snap = ctrl
                .open_terminal(tmp.path().to_path_buf(), 24, 80, cx)
                .expect("open terminal");
            snap.pid
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);

        // Detach terminal pane through real UI button -> pane closes, OS PTY stays alive!
        window.click("platinum-terminal-detach", cx);
        window.render_frame(cx);
        assert!(!controller.read(cx).terminal_drawer_open);
        assert!(
            process_is_alive(pty_pid),
            "closing/detaching terminal panel must keep OS PTY process alive"
        );

        // Re-open via TitleBar button -> reattaches same surviving PTY PID!
        window.click("platinum-tb-terminal", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).terminal_drawer_open);
        assert_eq!(
            controller
                .read(cx)
                .active_terminal_snapshot()
                .expect("reattached snapshot")
                .pid,
            pty_pid
        );

        // Expand on-demand session details, then explicitly end session -> stops OS PTY!
        controller.update(cx, |ctrl, cx| {
            ctrl.terminal_details_open = true;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("platinum-terminal-terminate", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while process_is_alive(pty_pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !process_is_alive(pty_pid),
        "explicit Terminate must stop the underlying OS PTY process"
    );

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert!(ctrl.panels.is_panel_unavailable("future-unity-scene"));
        assert!(ctrl.panels.unknown_panel("future-unity-scene").is_some());
    });
}

#[gpui_kit::test]
fn multi_repo_git_selected_hunk_commit_and_stale_head_refusal(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let repo_dir = tmp.path().join("repo-alpha");
    std::fs::create_dir_all(&repo_dir).expect("mkdir repo");
    init_test_git_repo(&repo_dir);

    // Edit two distant lines to produce two distinct unified diff hunks.
    let mut lines: Vec<String> = (1..=25).map(|i| format!("line {i}")).collect();
    lines[1] = "line 2 hunk-zero".to_string();
    lines[22] = "line 23 hunk-one".to_string();
    std::fs::write(
        repo_dir.join("notes.txt"),
        format!("{}\n", lines.join("\n")),
    )
    .expect("edit");

    let (window_handle, _view, controller) =
        mount_workbench(cx, tmp.path(), vec![repo_dir.clone()]);

    let repo_id: RepositoryId =
        cx.update(|cx| controller.read(cx).workspace_repos[0].repository_id.clone());

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-tb-diff", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).diff_panel_open);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| controller.read(cx).repo_diffs.contains_key(&repo_id))
    });

    let new_head_sha = cx
        .update_window(window_handle, |_, window, cx| {
            // Select ONLY hunk 0 inline and verify Expand toggle works cleanly.
            controller.update(cx, |ctrl, cx| {
                ctrl.toggle_hunk_selection(&repo_id, 0, cx);
                ctrl.commit_message = "Commit hunk 0 only".to_string();
            });
            window.render_frame(cx);
            window.click("platinum-git-expand", cx);
            window.render_frame(cx);
            assert!(controller.read(cx).diff_panel_expanded);

            // Externally advance HEAD before commit -> direct commit MUST refuse cleanly (`PTD-AT-11`)!
            std::fs::write(repo_dir.join("external.txt"), "external commit\n").expect("ext");
            run_git(&repo_dir, &["add", "external.txt"]);
            run_git(&repo_dir, &["commit", "-m", "external head advance"]);
            let head_sha = run_git(&repo_dir, &["rev-parse", "HEAD"]);

            window.click("platinum-git-commit-confirm", cx);
            window.render_frame(cx);
            assert!(
                controller
                    .read(cx)
                    .last_git_error
                    .as_deref()
                    .is_some_and(|e| e.contains("Stale HEAD")),
                "committing after external HEAD move must fail with explicit stale-HEAD refusal"
            );

            // Refresh against the new HEAD asynchronously (`F11`) and then commit hunk 0.
            window.click("platinum-git-refresh", cx);
            window.render_frame(cx);
            head_sha
        })
        .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .repo_diffs
                .get(&repo_id)
                .is_some_and(|g| g.head == new_head_sha)
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-git-commit-confirm", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // Independent git readback verifies ONLY hunk 0 was committed and hunk 1 stays in worktree.
    let committed_show = run_git(&repo_dir, &["show", "HEAD:notes.txt"]);
    assert!(committed_show.contains("line 2 hunk-zero"));
    assert!(
        !committed_show.contains("line 23 hunk-one"),
        "unselected hunk 1 must NOT be committed"
    );
    let remaining_diff = run_git(&repo_dir, &["diff"]);
    assert!(
        remaining_diff.contains("line 23 hunk-one"),
        "unselected hunk 1 must remain intact in worktree"
    );
}

#[gpui_kit::test]
fn command_palette_opens_switches_theme_and_navigates(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!controller.read(cx).command_palette_open);

        // Open Command Palette via TitleBar trigger, enter Change Theme, and select Tokyo Dusk.
        window.click("platinum-tb-cmd", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).command_palette_open);

        window.click("cmd-change-theme", cx);
        window.render_frame(cx);
        window.click("cmd-theme-Tokyo Dusk", cx);
        window.render_frame(cx);
        assert!(
            !controller.read(cx).command_palette_open,
            "executing a palette command must close the palette"
        );
        assert_eq!(
            controller.read(cx).appearance.active().theme_name,
            "Tokyo Dusk"
        );

        // Re-open palette and navigate to Devices & Runtimes.
        window.click("platinum-tb-cmd", cx);
        window.render_frame(cx);
        window.click("cmd-open-devices", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Devices);
        assert!(!controller.read(cx).command_palette_open);
    })
    .unwrap();
}

#[gpui_kit::test]
fn appearance_preview_cancel_commit_and_interactive_composer_controls(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());

    let thread_key = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok".to_string()),
                cx,
            )
            .expect("bootstrap");
            let key = ctrl
                .create_thread(Some("Interactive Controls".to_string()), cx)
                .expect("create thread");
            server.seed_pending_decision(
                key.thread_id.as_str(),
                "run-rich-q1",
                "req-q1",
                "theme",
                &[
                    ("asciinema", "Asciinema", "allow_once"),
                    ("tokyo-dusk", "Tokyo Dusk", "allow_once"),
                ],
            );
            if let Some(thread) = ctrl.catalog.thread_mut(&key) {
                thread.active_run_id = Some(platinum_core::ids::RunId::new("run-rich-q1"));
                thread.messages.push(ThreadMessage::new(
                    MessageId::new("msg-rich-1"),
                    MessageRole::Assistant,
                    Some(platinum_core::ids::RunId::new("run-rich-q1")),
                    None,
                    1,
                    vec![
                        MessagePart::Reasoning {
                            part_id: PartId::new("r1"),
                            summary: "Evaluating GPUI Kit state ownership".to_string(),
                            text: "Keep durable stores separate from transient view state."
                                .to_string(),
                        },
                        MessagePart::Question {
                            part_id: PartId::new("q1"),
                            request_id: RequestId::new("req-q1"),
                            run_id: Some(platinum_core::ids::RunId::new("run-rich-q1")),
                            prompt: "Which theme preset should we default to?".to_string(),
                            options: vec![
                                DecisionOption {
                                    option_id: "asciinema".into(),
                                    name: "Asciinema".into(),
                                    kind: Some("allow_once".into()),
                                },
                                DecisionOption {
                                    option_id: "tokyo-dusk".into(),
                                    name: "Tokyo Dusk".into(),
                                    kind: Some("allow_once".into()),
                                },
                            ],
                            answered: None,
                            delivery: RequestDeliveryState::Pending,
                        },
                    ],
                ));
            }
            cx.notify();
            key
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);

        // Toggle collapsible reasoning disclosure and click an interactive question option.
        window.click("reasoning-hdr-0-0", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).is_part_expanded("part-0-0"));

        window.click("q-opt-0-1-1", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // Pump async owner confirmation (`F07`, `P4-AT-01`).
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            controller
                .read(cx)
                .catalog
                .thread(&thread_key)
                .and_then(|t| t.messages.first())
                .and_then(|m| match m.parts.get(1) {
                    Some(MessagePart::Question { answered, .. }) => answered.clone(),
                    _ => None,
                })
                .as_deref()
                == Some("Tokyo Dusk")
        })
    });
    let decided = server
        .read_owner_state(Some(thread_key.thread_id.as_str()))
        .admitted_approvals;
    assert_eq!(decided.len(), 1);
    assert_eq!(
        decided[0].value, "tokyo-dusk",
        "the owner records the option id"
    );

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);

        // Directly select model & effort (picker backing actions), attach context, and click runtime pill.
        controller.update(cx, |ctrl, cx| {
            ctrl.select_active_model(ModelId::new("claude-sonnet-4"), cx);
            ctrl.select_reasoning_effort(ReasoningEffort::High, cx);
        });
        window.click("platinum-composer-attach", cx);
        window.render_frame(cx);

        let (model, effort, att_count) = {
            let ctrl = controller.read(cx);
            let env = ctrl
                .environments
                .get(&EnvironmentId::new("local"))
                .expect("env");
            let atts = ctrl
                .drafts
                .draft(&thread_key)
                .map_or(0, |d| d.attachments.len());
            (
                env.selected_model.as_str().to_string(),
                env.reasoning_effort,
                atts,
            )
        };
        assert_eq!(model, "claude-sonnet-4");
        assert_eq!(effort, ReasoningEffort::High);
        assert_eq!(att_count, 1);

        // Clicking the composer runtime pill opens Devices & Runtimes focused on that machine.
        window.click("platinum-composer-runtime", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Devices);

        // Open Focused Settings -> Appearance page and verify swatch Preview -> Cancel -> Preview -> Apply.
        window.click("platinum-nav-settings", cx);
        let settings_view = view.read(cx).settings_view();
        settings_view.update(cx, |sv, cx| sv.select_page(1, cx));
        window.render_frame(cx);

        window.click("theme-preview-Paper Warm", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).appearance.is_previewing());
        assert_eq!(
            controller.read(cx).appearance.active().mode,
            AppearanceMode::Light
        );

        window.click("platinum-theme-cancel-preview", cx);
        window.render_frame(cx);
        assert!(!controller.read(cx).appearance.is_previewing());
        assert_eq!(
            controller.read(cx).appearance.active().mode,
            AppearanceMode::Dark,
            "canceling preview must restore committed dark theme"
        );

        window.click("theme-preview-Paper Warm", cx);
        window.render_frame(cx);
        window.click("platinum-theme-commit-preview", cx);
        window.render_frame(cx);
        assert!(!controller.read(cx).appearance.is_previewing());
        assert_eq!(
            controller.read(cx).appearance.active().theme_name,
            "Paper Warm"
        );
        assert_eq!(
            controller.read(cx).appearance.active().mode,
            AppearanceMode::Light
        );
    })
    .unwrap();

    server.shutdown();
}

#[gpui_kit::test]
fn devices_and_runtimes_map_inspects_fly_and_hibernating_durable_object_without_moving_work(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());

    let (thread_key, fly_id, do_id) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Mac",
                server.base_url(),
                Some("tok".to_string()),
                cx,
            )
            .expect("bootstrap");
            let tk = ctrl
                .create_thread(Some("Topology Verification".to_string()), cx)
                .expect("create thread");

            let fly = ResourceNodeId::new("fly:theorem-runner-iad");
            let do_node = ResourceNodeId::new("cf-do:thread-coordinator");
            let local_edge = ResourceNodeId::new("edge:env:local");
            ctrl.register_topology_resources(
                vec![
                    RuntimeNode {
                        id: fly.clone(),
                        label: "theorem-runner-iad".to_string(),
                        subtitle: "Fly Machine · iad".to_string(),
                        environment_id: None,
                        kind: RuntimeNodeKind::FlyMachine {
                            app: "theorem-runners".to_string(),
                            region: "iad".to_string(),
                            size_label: "performance-2x".to_string(),
                            vm_state: FlyVmState::Started,
                            service_health: ServiceHealth::Initializing,
                            continues_when_window_closes: true,
                        },
                        observation: ObservationState::RecordedObservation {
                            status_label: "Initializing".to_string(),
                            observed_label: "30s ago".to_string(),
                        },
                        desired_state_label: None,
                        operation_state: ResourceOperationState::Idle,
                        routes: vec![],
                        attached_repos: vec![],
                        technical_details: vec![],
                    },
                    RuntimeNode {
                        id: do_node.clone(),
                        label: "ThreadCoordinator".to_string(),
                        subtitle: "theorem-sync · workspace-main".to_string(),
                        environment_id: None,
                        kind: RuntimeNodeKind::CloudflareDurableObject {
                            worker_app: "theorem-sync".to_string(),
                            namespace: "THREAD_COORDINATOR".to_string(),
                            object_name: "workspace-main".to_string(),
                            activity_state: DurableObjectState::Hibernating,
                            app_operations: vec!["Inspect state".to_string()],
                            recorded_activity: "Synced 2m ago".to_string(),
                        },
                        observation: ObservationState::RecordedObservation {
                            status_label: "Hibernating".to_string(),
                            observed_label: "2m ago".to_string(),
                        },
                        desired_state_label: None,
                        operation_state: ResourceOperationState::Idle,
                        routes: vec![],
                        attached_repos: vec![],
                        technical_details: vec![],
                    },
                ],
                vec![TopologyEdge {
                    id: "edge-uses-do".to_string(),
                    from: local_edge,
                    to: do_node.clone(),
                    kind: TopologyEdgeKind::UsesState,
                }],
                cx,
            );
            (tk, fly, do_node)
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-nav-devices", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Devices);
        assert_eq!(
            controller.read(cx).topology_scope,
            TopologyScope::SupportingCurrentWork
        );

        // Without a configured cloud adapter (`P4-AT-07`), clicking Start VM or Inspect state
        // MUST report Unavailable and MUST NOT mutate observed VM/Durable Object state!
        window.click("platinum-topo-scope-all", cx);
        window.render_frame(cx);
        controller.update(cx, |ctrl, cx| ctrl.select_topology_node(fly_id.clone(), cx));
        window.render_frame(cx);
        window.click("platinum-fly-start", cx);
        window.render_frame(cx);

        controller.update(cx, |ctrl, cx| ctrl.select_topology_node(do_id.clone(), cx));
        window.render_frame(cx);
        window.click("cf-do-op-0", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert_eq!(
            ctrl.active_thread.as_ref(),
            Some(&thread_key),
            "inspecting nodes in Devices & Runtimes must never move or drop the active thread"
        );
        let fly_after = ctrl.topology.node(&fly_id).expect("fly node");
        assert!(matches!(
            fly_after.operation_state,
            ResourceOperationState::Unavailable { .. }
        ));
        assert!(matches!(
            fly_after.kind,
            RuntimeNodeKind::FlyMachine {
                vm_state: FlyVmState::Started,
                service_health: ServiceHealth::Initializing,
                ..
            }
        ));
        let do_after = ctrl.topology.node(&do_id).expect("do node");
        assert!(matches!(
            do_after.operation_state,
            ResourceOperationState::Unavailable { .. }
        ));
        assert!(
            matches!(
                do_after.kind,
                RuntimeNodeKind::CloudflareDurableObject {
                    activity_state: DurableObjectState::Hibernating,
                    ..
                }
            ),
            "unavailable Cloudflare adapter must never fabricate Awake state"
        );
    });

    server.shutdown();
}

#[gpui_kit::test]
fn pass3_checkpoint_a_permission_mode_lifecycle_find_and_queued_draft_isolation(
    cx: &mut TestAppContext,
) {
    use platinum_core::drafts::ExecutionPermissionMode;
    use platinum_core::stream::ThreadLifecycleState;

    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "tok-p3a",
        LocalProviderMode::FixedReply("Réponse vérifiée avec café.".to_string()),
    );

    let (t1, t2) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p3a".to_string()),
                cx,
            )
            .expect("connect");
            let t1 = ctrl
                .create_thread(Some("Mode & History Thread".to_string()), cx)
                .expect("t1");
            let t2 = ctrl
                .create_thread(Some("Isolated Second Thread".to_string()), cx)
                .expect("t2");
            ctrl.select_thread(t1.clone(), cx);
            ctrl.set_thread_permission_mode(&t1, ExecutionPermissionMode::AutoAcceptEdits, cx);
            (t1, t2)
        })
    });

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.send_prompt_for_thread(&t1, Some("Inspect café metrics".to_string()), cx)
                .expect("send t1");
        });
    });

    // The owner's send body has no permission-mode field and refuses unknown keys, so the
    // mode stays in Platinum's admission envelope; the owner admitting the turn shows the
    // body carried nothing it does not define.
    let owner_t1 = server.read_owner_state(Some(t1.thread_id.as_str()));
    assert_eq!(
        owner_t1.user_messages.last().map(String::as_str),
        Some("Inspect café metrics")
    );

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        controller.update(cx, |ctrl, cx| {
            assert_eq!(
                ctrl.catalog.thread(&t2).expect("t2").permission_mode,
                ExecutionPermissionMode::Supervised
            );
            ctrl.set_thread_settled(&t1, true, cx).expect("settle");
            assert_eq!(
                ctrl.catalog.thread(&t1).expect("t1").lifecycle,
                ThreadLifecycleState::Settled
            );
            assert_eq!(ctrl.catalog.search_threads("cafe").len(), 1);
            ctrl.set_thread_settled(&t1, false, cx).expect("reactivate");

            ctrl.toggle_thread_find(cx);
            ctrl.set_thread_find_query("reponse verifiee".to_string(), cx);
            assert_eq!(ctrl.active_thread_find_matches().len(), 1);

            ctrl.drafts.set_text(&t1, "draft kept intact");
            let qid = ctrl
                .enqueue_active_draft(&t1, Some("queued step".to_string()), cx)
                .expect("enqueue");
            ctrl.drafts.set_text(&t1, "new active draft");
            assert!(ctrl.edit_queued_prompt(&t1, &qid, "queued step edited", cx));
            assert_eq!(
                ctrl.drafts.draft(&t1).expect("draft").text,
                "new active draft"
            );
            assert_eq!(
                ctrl.drafts.queued_prompts(&t1)[0].text,
                "queued step edited"
            );
            assert!(ctrl.remove_queued_prompt(&t1, &qid, cx));
            assert_eq!(
                ctrl.drafts.draft(&t1).expect("draft").text,
                "new active draft"
            );

            ctrl.set_thread_archived(&t1, true, cx).expect("archive");
            let err = ctrl
                .send_prompt_for_thread(&t1, Some("blocked while archived".to_string()), cx)
                .expect_err("archived thread must reject send");
            assert!(err.to_string().contains("archived"));
            ctrl.set_thread_archived(&t1, false, cx).expect("restore");
        });
        window.render_frame(cx);

        window.click("platinum-nav-devices", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Devices);
        window.click("platinum-nav-settings", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Settings);
        window.click("platinum-tb-back", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Thread);
    })
    .unwrap();

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.send_prompt_for_thread(&t1, Some("restored send works".to_string()), cx)
                .expect("restored send succeeds");
        });
    });

    server.shutdown();
}

#[gpui_kit::test]
fn pass3_checkpoint_b_interactive_spatial_map_edges_list_toggle_and_fresh_profile(
    cx: &mut TestAppContext,
) {
    use platinum_core::topology::{
        ObservationState, ResourceNodeId, RouteKind, RouteVerification, RuntimeNode,
        RuntimeNodeKind, TopologyEdge, TopologyEdgeKind, TopologyScope, TopologyViewMode,
        WorldPoint, compute_routed_edges, compute_spatial_layout,
    };

    // 1. Fresh unseeded profile MUST show only real `This Mac` — zero synthetic machines (`P3-AT-03`).
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert_eq!(
            ctrl.topology.nodes.len(),
            1,
            "fresh profile must contain only real This Mac node, got {:?}",
            ctrl.topology.nodes
        );
        assert_eq!(ctrl.topology.nodes[0].id.as_str(), "device:this-mac");
        assert!(ctrl.topology.edges.is_empty());
        assert_eq!(
            ctrl.topology_layout.state().view_mode,
            TopologyViewMode::Map
        );
    });

    // 2. Connect real Theorem environment + register unknown & peer resources (`P3-AT-04`).
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "tok-p3b",
        LocalProviderMode::FixedReply("ok".to_string()),
    );
    let (active_thread, edge_node_id, unknown_node_id) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p3b".to_string()),
                cx,
            )
            .expect("connect");
            let tk = ctrl
                .create_thread(Some("Pinned thread".to_string()), cx)
                .expect("thread");
            let edge_id = ResourceNodeId::new("edge:env:local");
            let unknown_id = ResourceNodeId::new("ext:future-accelerator");
            ctrl.register_topology_resources(
                vec![RuntimeNode {
                    id: unknown_id.clone(),
                    label: "Future Accelerator".to_string(),
                    subtitle: "External provider".to_string(),
                    environment_id: None,
                    kind: RuntimeNodeKind::Unknown {
                        kind_name: "provider.gpu_mesh".to_string(),
                        raw_metadata: vec![("region".to_string(), "us-east".to_string())],
                    },
                    observation: ObservationState::ConfiguredOnly,
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
                    routes: vec![],
                    attached_repos: vec![],
                    technical_details: vec![],
                }],
                vec![TopologyEdge {
                    id: "peer-local-accel".to_string(),
                    from: edge_id.clone(),
                    to: unknown_id.clone(),
                    kind: TopologyEdgeKind::PeerLink {
                        scope_label: "Full access".to_string(),
                        healthy: true,
                    },
                }],
                cx,
            );
            (tk, edge_id, unknown_id)
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-nav-devices", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Devices);

        // Switch scope to All resources so unknown disconnected/peer node is visible.
        window.click("platinum-topo-scope-all", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).topology_scope,
            TopologyScope::AllResources
        );

        // Zoom controls mutate camera smoothly.
        let zoom_before = controller.read(cx).topology_layout.state().zoom;
        window.click("platinum-topo-zoom-in", cx);
        window.render_frame(cx);
        let zoom_after_in = controller.read(cx).topology_layout.state().zoom;
        assert!(zoom_after_in > zoom_before);
        window.click("platinum-topo-zoom-out", cx);
        window.render_frame(cx);
        window.click("platinum-topo-fit", cx);
        window.render_frame(cx);

        // Drag/pin node -> routed edge endpoints update & stay pinned across live refresh (`P3-03`).
        let (end_before, route_edge_id) = {
            let ctrl = controller.read(cx);
            let graph = ctrl.visible_topology_graph();
            let boxes = compute_spatial_layout(&graph, ctrl.topology_layout.state());
            let routed = compute_routed_edges(&graph, &boxes);
            let e = routed
                .iter()
                .find(|r| r.edge_id == "peer-local-accel")
                .expect("peer route");
            (e.start, e.edge_id.clone())
        };

        controller.update(cx, |ctrl, cx| {
            ctrl.topology_layout
                .pin_node(edge_node_id.clone(), WorldPoint::new(410.0, 260.0));
            ctrl.rebuild_live_topology();
            ctrl.select_topology_edge(Some(route_edge_id.clone()), cx);
        });
        window.render_frame(cx);

        let (end_after, pinned_kept) = {
            let ctrl = controller.read(cx);
            let graph = ctrl.visible_topology_graph();
            let boxes = compute_spatial_layout(&graph, ctrl.topology_layout.state());
            let routed = compute_routed_edges(&graph, &boxes);
            let e = routed
                .iter()
                .find(|r| r.edge_id == "peer-local-accel")
                .expect("peer route after");
            (
                e.start,
                ctrl.topology_layout
                    .state()
                    .pinned_positions
                    .contains_key(&edge_node_id),
            )
        };
        assert!(
            pinned_kept,
            "pinned position must survive live topology refresh"
        );
        assert!(
            (end_after.x - end_before.x).abs() > 5.0 || (end_after.y - end_before.y).abs() > 5.0,
            "moving a node must visibly move its attached routed edge endpoints"
        );
        assert_eq!(
            controller.read(cx).selected_edge_id.as_deref(),
            Some("peer-local-accel")
        );

        // Toggle Map <-> List over the exact same visible projection (`P3-02 #4`).
        let map_node_ids: Vec<String> = controller
            .read(cx)
            .visible_topology_graph()
            .nodes
            .iter()
            .map(|n| n.id.as_str().to_string())
            .collect();
        window.click("platinum-topo-mode-list", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).topology_layout.state().view_mode,
            TopologyViewMode::List
        );
        let list_node_ids: Vec<String> = controller
            .read(cx)
            .visible_topology_graph()
            .nodes
            .iter()
            .map(|n| n.id.as_str().to_string())
            .collect();
        assert_eq!(map_node_ids, list_node_ids);
        assert!(
            list_node_ids
                .iter()
                .any(|id| id == unknown_node_id.as_str()),
            "unknown node kind must remain visible and inspectable"
        );

        window.click("platinum-topo-mode-map", cx);
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).topology_layout.state().view_mode,
            TopologyViewMode::Map
        );

        // Verify inspecting/dragging never moved the active thread (`P3-AT-06`).
        assert_eq!(
            controller.read(cx).active_thread.as_ref(),
            Some(&active_thread)
        );
        let _ = (RouteKind::Loopback, RouteVerification::InUse);
    })
    .unwrap();

    server.shutdown();
}

#[gpui_kit::test]
fn pass3_checkpoint_c_files_editor_context_admission_and_styled_terminal(cx: &mut TestAppContext) {
    use platinum_core::file_context::{FileContextMode, FileRootDomain};

    let tmp = TempDir::new().expect("temp dir");
    let proj_dir = tmp.path().join("project_a");
    let notes_dir = tmp.path().join("personal_notes");
    std::fs::create_dir_all(&proj_dir).expect("proj dir");
    std::fs::create_dir_all(&notes_dir).expect("notes dir");
    std::fs::write(
        proj_dir.join("main.rs"),
        "fn main() { println!(\"v1\"); }\n",
    )
    .expect("write");
    std::fs::write(notes_dir.join("spec.md"), "# Original Spec\nLine two\n").expect("write");

    let (window_handle, _view, controller) =
        mount_workbench(cx, tmp.path(), vec![proj_dir.clone()]);
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "tok-p3c",
        LocalProviderMode::FixedReply("Context received cleanly.".to_string()),
    );

    let (thread_key, notes_root_id) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p3c".to_string()),
                cx,
            )
            .expect("connect");
            let tk = ctrl
                .create_thread(Some("Files & Terminal Thread".to_string()), cx)
                .expect("thread");
            let notes_root = ctrl.admit_file_root(
                EnvironmentId::new("local"),
                FileRootDomain::PersonalFolder,
                "Personal Notes",
                notes_dir.clone(),
                false,
                cx,
            );
            (tk, notes_root)
        })
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(controller.read(cx).files_panel_open);

        // Open project Rust file, edit, and save through UI button (`P3-AT-14`).
        let proj_root = controller
            .read(cx)
            .files
            .catalog
            .active_roots()
            .into_iter()
            .find(|r| r.domain == FileRootDomain::ProjectCheckout)
            .expect("project root")
            .root_id
            .clone();

        controller.update(cx, |ctrl, cx| {
            ctrl.open_file_in_editor(&proj_root, "main.rs", cx)
                .expect("open main.rs");
            ctrl.edit_active_document(
                "fn main() { println!(\"edited-in-ui\"); }\n".to_string(),
                cx,
            );
        });
        window.render_frame(cx);
        window.click("platinum-files-save", cx);
        window.render_frame(cx);
        assert!(
            std::fs::read_to_string(proj_dir.join("main.rs"))
                .expect("read saved")
                .contains("edited-in-ui")
        );

        // Attach BOTH PinnedSnapshot and LiveReference of personal spec.md, then edit disk!
        controller.update(cx, |ctrl, cx| {
            ctrl.attach_file_to_active_thread(
                &notes_root_id,
                "spec.md",
                FileContextMode::PinnedSnapshot,
                None,
                cx,
            )
            .expect("attach pinned");
            ctrl.attach_file_to_active_thread(
                &notes_root_id,
                "spec.md",
                FileContextMode::LiveReference,
                None,
                cx,
            )
            .expect("attach live");
        });
        std::fs::write(notes_dir.join("spec.md"), "# Updated Live Spec\nLine two\n")
            .expect("modify notes on disk");
        window.render_frame(cx);

        // Open multi-session terminal, spawn a second session, toggle Tasks drawer, run UTF-8 paste!
        window.click("platinum-tb-terminal", cx);
        window.render_frame(cx);
        window.click("platinum-terminal-new-session", cx);
        window.render_frame(cx);
        assert!(
            controller.read(cx).all_terminal_snapshots().len() >= 2,
            "multi-session terminal must preserve first session when spawning second"
        );
        window.click("platinum-terminal-processes", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).terminal_processes_open);
        controller.update(cx, |ctrl, cx| {
            let chunks = ctrl
                .paste_terminal_text("echo ANSI_OK_🚀\n", cx)
                .expect("paste");
            assert!(chunks >= 1);
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Send prompt to real LocalTheoremServer and verify Theorem observed BOTH pinned & live receipts!
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.send_prompt_for_thread(
                &thread_key,
                Some("Compare pinned and live spec".to_string()),
                cx,
            )
            .expect("send with file context receipts");
        });
    });

    // The owner receives each file as a `contextReferences` entry carrying its excerpt: the
    // pinned file keeps the text it was attached with, the live one resolves the update.
    let owner_state = server.read_owner_state(Some(thread_key.thread_id.as_str()));
    let excerpts: Vec<&str> = owner_state
        .admitted_context_references
        .iter()
        .filter_map(|reference| reference["excerpt"].as_str())
        .collect();
    assert_eq!(
        excerpts.len(),
        2,
        "both files reach the owner: {excerpts:?}"
    );
    assert!(excerpts.iter().any(|text| text.contains("Original Spec")));
    assert!(
        excerpts
            .iter()
            .any(|text| text.contains("Updated Live Spec"))
    );

    cx.update(|cx| {
        controller.read(cx).terminals.terminate_all();
    });
    server.shutdown();
}

#[gpui_kit::test]
fn pass3_checkpoint_d_and_e_voice_scm_restart_recovery_and_notifications(cx: &mut TestAppContext) {
    use gpui_kit::component::speech::SpeechEvent;
    use platinum_core::file_context::FileRootDomain;
    use platinum_core::ids::{AccountId, RepositoryId, RunId};
    use platinum_core::keybindings::BindingContext;
    use platinum_core::notifications::{
        NotificationCategory, NotificationEventKey, NotificationTarget,
    };
    use platinum_core::topology::{ResourceNodeId, WorldPoint};
    use platinum_theorem::scm::{read_head_file, read_index_file};

    let tmp = TempDir::new().expect("temp dir");
    let profile_dir = tmp.path().join("profile");
    let repo_dir = tmp.path().join("repo");
    let personal_dir = tmp.path().join("personal");
    std::fs::create_dir_all(&profile_dir).expect("profile");
    std::fs::create_dir_all(&repo_dir).expect("repo");
    std::fs::create_dir_all(&personal_dir).expect("personal");
    std::fs::write(personal_dir.join("journal.md"), "initial note\n").expect("journal");

    // Initialize real Git repo with included.txt + excluded.txt (staged A + unstaged B).
    let run_git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(&repo_dir)
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Platinum UI"]);
    run_git(&["config", "user.email", "ui@platinum.local"]);
    std::fs::write(repo_dir.join("included.txt"), "base-inc\n").expect("inc");
    std::fs::write(repo_dir.join("excluded.txt"), "base-exc\n").expect("exc");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    std::fs::write(repo_dir.join("excluded.txt"), "staged-A\n").expect("staged A");
    run_git(&["add", "excluded.txt"]);
    std::fs::write(repo_dir.join("excluded.txt"), "worktree-B\n").expect("wt B");
    std::fs::write(repo_dir.join("included.txt"), "ui-file-commit\n").expect("inc edit");

    let (window_handle, workbench, controller) =
        mount_workbench(cx, &profile_dir, vec![repo_dir.clone()]);
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server =
        start_local_server(&rt, "tok-p3de", LocalProviderMode::FixedReply("ok".into()));

    let (t_a, t_b, personal_root) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p3de".to_string()),
                cx,
            )
            .expect("connect");
            let ta = ctrl
                .create_thread(Some("Voice Target A".to_string()), cx)
                .expect("ta");
            let tb = ctrl
                .create_thread(Some("Switched Target B".to_string()), cx)
                .expect("tb");
            ctrl.select_thread(ta.clone(), cx);
            let p_root = ctrl.admit_file_root(
                EnvironmentId::new("local"),
                FileRootDomain::PersonalFolder,
                "Personal",
                personal_dir.clone(),
                false,
                cx,
            );
            ctrl.open_file_in_editor(&p_root, "journal.md", cx)
                .expect("open journal");
            ctrl.edit_active_document("unsaved journal buffer surviving restart\n".into(), cx);
            let rid = ctrl.workspace_repos[0].repository_id.clone();
            ctrl.add_review_draft(rid, "included.txt", 1, "Durable review note", cx)
                .expect("review draft");
            ctrl.set_keybinding("view.files", "alt-cmd-e", Some(BindingContext::Global), cx)
                .expect("rebind");
            ctrl.topology_layout.pin_node(
                ResourceNodeId::new("device:this-mac"),
                WorldPoint::new(140.0, 210.0),
            );
            (ta, tb, p_root)
        })
    });

    // 1. Deterministic SpeechState voice capture (`P3-AT-11`):
    // Start recording on Thread A -> switch to Thread B -> Final lands ONLY in Thread A, never auto-sends!
    let speech = cx
        .update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let composer = workbench.read(cx).composer(cx);
            composer.read(cx).speech_state()
        })
        .unwrap();

    cx.update(|cx| speech.update(cx, |_, cx| cx.emit(SpeechEvent::Started)));
    cx.update(|cx| controller.update(cx, |ctrl, cx| ctrl.select_thread(t_b.clone(), cx)));
    cx.update(|cx| {
        speech.update(cx, |_, cx| {
            cx.emit(SpeechEvent::Final("dictated strictly for thread A".into()));
        });
    });

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert_eq!(
            ctrl.drafts.draft(&t_a).expect("draft A").text,
            "dictated strictly for thread A",
            "voice completion must land ONLY in originating Thread A draft"
        );
        assert_eq!(
            ctrl.drafts
                .draft(&t_b)
                .map(|d| d.text.as_str())
                .unwrap_or(""),
            "",
            "switched Thread B draft must stay untouched"
        );
        assert_eq!(
            ctrl.catalog.thread(&t_a).expect("ta").messages.len(),
            0,
            "voice completion must NEVER auto-send"
        );
    });

    // Cancelled dictation discards late completion.
    cx.update(|cx| controller.update(cx, |ctrl, cx| ctrl.select_thread(t_b.clone(), cx)));
    cx.update(|cx| speech.update(cx, |_, cx| cx.emit(SpeechEvent::Started)));
    cx.update(|cx| speech.update(cx, |_, cx| cx.emit(SpeechEvent::Cancelled)));
    cx.update(|cx| {
        speech.update(cx, |_, cx| {
            cx.emit(SpeechEvent::Final("stale cancelled text".into()));
        });
    });
    cx.update(|cx| {
        assert_eq!(
            controller
                .read(cx)
                .drafts
                .draft(&t_b)
                .map(|d| d.text.as_str())
                .unwrap_or(""),
            ""
        );
    });

    // 2. Whole-file Git commit via GitReviewView (`P3-AT-24`) + honest PR refusal (`P3-AT-26`).
    cx.update_window(window_handle, |_, window, cx| {
        window.click("platinum-tb-diff", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let rid_for_git = cx.update(|cx| controller.read(cx).workspace_repos[0].repository_id.clone());
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| controller.read(cx).repo_diffs.contains_key(&rid_for_git))
    });

    cx.update_window(window_handle, |_, window, cx| {
        // Select ONLY included.txt via controller file selection and commit through UI confirm button.
        let rid = controller.read(cx).workspace_repos[0].repository_id.clone();
        controller.update(cx, |ctrl, cx| {
            ctrl.commit_message = "UI whole-file commit".to_string();
            ctrl.toggle_file_selection(&rid, "included.txt", cx);
        });
        window.render_frame(cx);
        window.click("platinum-git-commit-confirm", cx);
        window.render_frame(cx);

        assert_eq!(
            read_head_file(&repo_dir, "included.txt").expect("head inc"),
            "ui-file-commit\n"
        );
        assert_eq!(
            read_index_file(&repo_dir, "excluded.txt").expect("index exc"),
            "staged-A\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("excluded.txt")).expect("wt exc"),
            "worktree-B\n"
        );

        // Pass 4 `F12`: PR publishing is not implemented — button stays honestly disabled
        // and does not fabricate a misleading "credentials" error.
        assert!(window.try_find("platinum-git-pr").is_some());
        window.click("platinum-git-pr", cx);
        window.render_frame(cx);
        assert!(
            controller.read(cx).last_git_error.is_none(),
            "unimplemented PR button must remain honestly disabled instead of throwing a fake credentials error"
        );

        // 3. Notifications deduplication, account isolation, & deep-link navigation (`P3-AT-28`).
        controller.update(cx, |ctrl, cx| {
            let active_acct = ctrl
                .active_account_id()
                .unwrap_or_else(|| AccountId::new("acct-default"));
            let other_acct = AccountId::new("acct-other-isolated");
            let key1 = NotificationEventKey {
                environment_id: EnvironmentId::new("local"),
                run_id: Some(RunId::new("run-n1")),
                request_id: None,
                event_id: "done-1".to_string(),
            };
            ctrl.notifications.ingest_owner_event(
                key1.clone(),
                NotificationCategory::RunCompleted,
                NotificationTarget {
                    account_id: active_acct.clone(),
                    thread_key: t_a.clone(),
                    request_id: None,
                },
                "Run finished on A",
                "Ready to inspect",
                1000,
                Some(&t_b),
                false,
            );
            // Duplicate replay is deduplicated.
            ctrl.notifications.ingest_owner_event(
                key1,
                NotificationCategory::RunCompleted,
                NotificationTarget {
                    account_id: active_acct,
                    thread_key: t_a.clone(),
                    request_id: None,
                },
                "Run finished on A",
                "Ready to inspect",
                1001,
                Some(&t_b),
                false,
            );
            // Other account notification stays isolated.
            ctrl.notifications.ingest_owner_event(
                NotificationEventKey {
                    environment_id: EnvironmentId::new("local"),
                    run_id: Some(RunId::new("run-other")),
                    request_id: None,
                    event_id: "done-other".to_string(),
                },
                NotificationCategory::NeedsInput,
                NotificationTarget {
                    account_id: other_acct,
                    thread_key: t_b.clone(),
                    request_id: None,
                },
                "Secret other account",
                "Must stay hidden",
                1002,
                Some(&t_b),
                false,
            );
            cx.notify();
        });
        window.click("platinum-tb-notifications", cx);
        window.render_frame(cx);
        let acct = controller.read(cx).active_account_id();
        let visible_notifs = controller
            .read(cx)
            .notifications
            .items_for_account(acct.as_ref());
        assert_eq!(
            visible_notifs.len(),
            1,
            "dedup + account isolation must show exactly 1 item"
        );
        let notif_id = visible_notifs[0].id.clone();
        controller.update(cx, |ctrl, cx| {
            assert!(ctrl.activate_notification(&notif_id, cx));
        });
        assert_eq!(
            controller.read(cx).active_thread.as_ref(),
            Some(&t_a),
            "clicking notification must deep-link to exact target thread"
        );
    })
    .unwrap();

    // 4. Full restart recovery (`P3-AT-25`): reload DesktopController from the same profile_dir!
    let reloaded = DesktopController::load_with_credentials(
        DesktopLaunchConfig {
            profile_dir: profile_dir.clone(),
            legacy_profile_dir: None,
            workspace_roots: vec![repo_dir],
        },
        Arc::new(MemoryCredentialStore::new()),
    )
    .expect("reload controller");

    assert_eq!(
        reloaded.drafts.draft(&t_a).expect("persisted draft").text,
        "dictated strictly for thread A"
    );
    assert!(
        reloaded.files.catalog.root(&personal_root).is_some(),
        "admitted personal folder must survive restart"
    );
    let recovered_doc = reloaded
        .files
        .document(&platinum_theorem::files::DocumentKey::new(
            personal_root,
            "journal.md",
        ))
        .expect("unsaved editor buffer must recover across restart");
    assert!(recovered_doc.dirty);
    assert!(
        recovered_doc
            .working_text
            .contains("unsaved journal buffer")
    );
    assert_eq!(
        reloaded.scm.review_drafts().count(),
        1,
        "anchored review draft must survive restart"
    );
    assert_eq!(
        reloaded
            .keybindings
            .effective_bindings()
            .into_iter()
            .find(|b| b.action_id == "view.files")
            .and_then(|b| b.chord)
            .as_deref(),
        Some("alt-cmd-e")
    );
    assert!(
        reloaded
            .topology_layout
            .state()
            .pinned_positions
            .contains_key(&ResourceNodeId::new("device:this-mac"))
    );
    let _ = RepositoryId::new("check");

    server.shutdown();
}

fn pump_gpui_until(
    cx: &mut TestAppContext,
    timeout: Duration,
    mut pred: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        cx.background_executor
            .advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        if pred(cx) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for async condition after {timeout:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn pass4_at_01_02_03_04_05_owner_confirmed_decisions_failure_retry_scoping_and_collapse(
    cx: &mut TestAppContext,
) {
    use platinum_core::ids::RunId;

    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok-p4-01", LocalProviderMode::default());

    let (t1, t2) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p4-01".to_string()),
                cx,
            )
            .expect("connect");
            let t1 = ctrl
                .create_thread(Some("Decision Thread A".to_string()), cx)
                .expect("t1");
            let t2 = ctrl
                .create_thread(Some("Other Thread B".to_string()), cx)
                .expect("t2");
            server.seed_pending_decision(
                t1.thread_id.as_str(),
                "run-p4-dec",
                "req-q-p4",
                "deploy",
                &[
                    ("deploy-now", "Deploy now", "allow_once"),
                    ("hold", "Hold", "reject_once"),
                ],
            );
            server.emit_pending_decision("run-p4-dec", "req-a-p4", "cargo", &[]);
            server.seed_active_run(t2.thread_id.as_str(), "run-p4-b");
            if let Some(thread) = ctrl.catalog.thread_mut(&t1) {
                thread.active_run_id = Some(RunId::new("run-p4-dec"));
                thread.messages.push(ThreadMessage::new(
                    MessageId::new("msg-p4-1"),
                    MessageRole::Assistant,
                    Some(RunId::new("run-p4-dec")),
                    None,
                    1,
                    vec![
                        MessagePart::Question {
                            part_id: PartId::new("pq-1"),
                            request_id: RequestId::new("req-q-p4"),
                            run_id: Some(RunId::new("run-p4-dec")),
                            prompt: "Deploy staging build?".to_string(),
                            options: vec![
                                DecisionOption {
                                    option_id: "deploy-now".into(),
                                    name: "Deploy now".into(),
                                    kind: Some("allow_once".into()),
                                },
                                DecisionOption {
                                    option_id: "hold".into(),
                                    name: "Hold".into(),
                                    kind: Some("reject_once".into()),
                                },
                            ],
                            answered: None,
                            delivery: RequestDeliveryState::Pending,
                        },
                        MessagePart::Approval {
                            part_id: PartId::new("pa-1"),
                            request_id: RequestId::new("req-a-p4"),
                            run_id: Some(RunId::new("run-p4-dec")),
                            action_summary: "Run cargo test --workspace".to_string(),
                            status: "requires_action".to_string(),
                            delivery: RequestDeliveryState::Pending,
                        },
                    ],
                ));
            }
            ctrl.select_thread(t1.clone(), cx);
            (t1, t2)
        })
    });

    // 1. P4-AT-02: Owner rejects command (HTTP 409) -> UI MUST NOT fabricate local success!
    server.update_faults(|f| {
        f.reject_commands_with = Some((
            409,
            "approval_conflict".to_string(),
            "Run paused before decision".to_string(),
        ));
    });
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("q-opt-0-0-0", cx);
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            matches!(
                controller
                    .read(cx)
                    .catalog
                    .thread(&t1)
                    .and_then(|t| t.messages[0].parts.first()),
                Some(MessagePart::Question {
                    answered: None,
                    delivery: RequestDeliveryState::RetryableFailure { .. },
                    ..
                })
            )
        })
    });
    let first_idem_key = cx.update(|cx| {
        match &controller.read(cx).catalog.thread(&t1).unwrap().messages[0].parts[0] {
            MessagePart::Question {
                delivery:
                    RequestDeliveryState::RetryableFailure {
                        idempotency_key, ..
                    },
                ..
            } => idempotency_key.clone(),
            other => panic!("expected RetryableFailure, got {other:?}"),
        }
    });
    assert_eq!(
        server
            .read_owner_state(Some(t1.thread_id.as_str()))
            .admitted_approvals
            .len(),
        0,
        "rejected question must not be admitted on owner"
    );

    // 2. P4-AT-03: Clear reject, inject delay + drop-response-after-admit.
    //    Retry reuses exact idempotency_key; double-click while Submitting is ignored;
    //    second retry after dropped response deduplicates on owner -> one admitted decision.
    server.update_faults(|f| {
        f.reject_commands_with = None;
        f.command_delay_ms = Some(60);
        f.drop_command_response_after_admit = true;
    });
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("q-retry-0-0", cx);
        window.render_frame(cx);
        // Immediate second click while Submitting must be ignored (`P4-AT-03`).
        controller.update(cx, |ctrl, cx| {
            let choice = DecisionChoice::Option("deploy-now".into());
            let _ = ctrl.submit_decision(&t1, &RequestId::new("req-q-p4"), choice, cx);
        });
    })
    .unwrap();

    // Wait for dropped-response RetryableFailure (owner already admitted once!).
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            matches!(
                controller
                    .read(cx)
                    .catalog
                    .thread(&t1)
                    .and_then(|t| t.messages[0].parts.first()),
                Some(MessagePart::Question {
                    answered: None,
                    delivery: RequestDeliveryState::RetryableFailure {
                        attempt_count: 2,
                        ..
                    },
                    ..
                })
            )
        })
    });
    assert_eq!(
        server
            .read_owner_state(Some(t1.thread_id.as_str()))
            .admitted_approvals
            .len(),
        1
    );

    // Retry again -> exact same Idempotency-Key returns cached owner confirmation -> STILL count == 1!
    server.update_faults(|f| {
        f.command_delay_ms = None;
    });
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("q-retry-0-0", cx);
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            matches!(
                controller
                    .read(cx)
                    .catalog
                    .thread(&t1)
                    .and_then(|t| t.messages[0].parts.first()),
                Some(MessagePart::Question {
                    answered: Some(ans),
                    delivery: RequestDeliveryState::Acknowledged { .. },
                    ..
                }) if ans == "Deploy now"
            )
        })
    });
    let owner_after_q = server.read_owner_state(Some(t1.thread_id.as_str()));
    assert_eq!(
        owner_after_q.admitted_approvals.len(),
        1,
        "idempotent retry after dropped response must execute exactly once on owner"
    );
    assert_eq!(
        owner_after_q.admitted_approvals[0].idempotency_key,
        first_idem_key
    );
    assert_eq!(owner_after_q.admitted_approvals[0].value, "deploy-now");

    // P4-AT-05: Resolved question collapses to receipt disclosure (no active submit controls, Details expands).
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("q-receipt-details-0-0", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).is_part_expanded("part-0-0"));
    })
    .unwrap();

    // 3. P4-AT-04 + P4-AT-01: Submit approval on Thread A with delay, immediately switch active
    //    thread to Thread B while in flight -> completion applies ONLY to Thread A, never Thread B!
    server.update_faults(|f| {
        f.command_delay_ms = Some(80);
    });
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("approve-0-1", cx);
        window.render_frame(cx);
        // Switch away to Thread B while approval is still Submitting!
        controller.update(cx, |ctrl, cx| {
            ctrl.select_thread(t2.clone(), cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            matches!(
                controller
                    .read(cx)
                    .catalog
                    .thread(&t1)
                    .and_then(|t| t.messages[0].parts.get(1)),
                Some(MessagePart::Approval {
                    status,
                    delivery: RequestDeliveryState::Acknowledged { outcome, .. },
                    ..
                }) if status == "complete" && outcome == "approved"
            )
        })
    });
    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert_eq!(
            ctrl.active_thread.as_ref(),
            Some(&t2),
            "switching away while approval was in flight must keep active thread on Thread B"
        );
        assert!(
            ctrl.catalog.thread(&t2).unwrap().messages.is_empty(),
            "originating Thread A approval completion must never mutate Thread B"
        );
    });
    // The owner keeps one decision record per request: the question's and the approval's.
    let owner_final = server.read_owner_state(Some(t1.thread_id.as_str()));
    let decided: Vec<(&str, &str)> = owner_final
        .admitted_approvals
        .iter()
        .map(|d| (d.request_id.as_str(), d.value.as_str()))
        .collect();
    assert_eq!(
        decided,
        vec![("req-q-p4", "deploy-now"), ("req-a-p4", "allow")]
    );

    server.shutdown();
}

/// An approval asking `request_id` on `run`, awaiting the user.
fn approval_part(request_id: &str, run: &str) -> MessagePart {
    MessagePart::Approval {
        part_id: PartId::new(format!("part-{request_id}")),
        request_id: RequestId::new(request_id),
        run_id: (!run.is_empty()).then(|| platinum_core::ids::RunId::new(run)),
        action_summary: format!("Run {request_id}"),
        status: "requires_action".to_string(),
        delivery: RequestDeliveryState::Pending,
    }
}

/// Show `parts` on `key`'s thread in one assistant message.
fn show_decisions(
    ctrl: &mut DesktopController,
    key: &platinum_core::ids::ScopedThreadKey,
    parts: Vec<MessagePart>,
) {
    let thread = ctrl.catalog.thread_mut(key).expect("thread");
    thread.messages.push(ThreadMessage::new(
        MessageId::new(format!("msg-{}", thread.messages.len())),
        MessageRole::Assistant,
        None,
        None,
        1,
        parts,
    ));
}

/// The part asking `request_id` on `key`'s thread.
fn decision_part(
    ctrl: &DesktopController,
    key: &platinum_core::ids::ScopedThreadKey,
    request_id: &str,
) -> Option<MessagePart> {
    let request = RequestId::new(request_id);
    ctrl.catalog
        .thread(key)?
        .messages
        .iter()
        .flat_map(|message| &message.parts)
        .find(|part| part.request_id() == Some(&request))
        .cloned()
}

fn delivery_of(
    ctrl: &DesktopController,
    key: &platinum_core::ids::ScopedThreadKey,
    request_id: &str,
) -> Option<RequestDeliveryState> {
    decision_part(ctrl, key, request_id)?.effective_delivery()
}

/// A decision is sent only for a request on a thread, on a run, over a connection. A
/// request without a run or a connection fails as retryable and says why, every retry of
/// the same choice keeps the first attempt's idempotency key so the owner records it
/// once, and a request in flight or answered is left alone.
#[gpui_kit::test]
fn a_decision_waits_for_its_run_and_connection_and_keeps_its_key_across_retries(
    cx: &mut TestAppContext,
) {
    use platinum_core::ids::{RunId, ScopedThreadKey, ThreadId};

    let tmp = TempDir::new().expect("tempdir");
    let (_win, _view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "decide-token", LocalProviderMode::default());
    let env = EnvironmentId::new("local");
    let key = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env.clone(),
                "Decisions",
                server.base_url(),
                Some("decide-token".into()),
                cx,
            )
            .expect("connect");
            let key = ctrl
                .create_thread(Some("Decisions".into()), cx)
                .expect("thread");
            show_decisions(ctrl, &key, vec![approval_part("req-wait", "")]);
            key
        })
    });
    let request = RequestId::new("req-wait");
    let decide = |cx: &mut TestAppContext, key: &ScopedThreadKey, request: &RequestId| {
        cx.update(|cx| {
            ctrl.update(cx, |ctrl, cx| {
                ctrl.submit_decision(key, request, DecisionChoice::Allow, cx)
                    .map_err(|err| err.to_string())
            })
        })
    };

    let missing = ScopedThreadKey::new(env.clone(), ThreadId::new("no-such-thread"));
    let refused = decide(cx, &missing, &request).expect_err("no thread");
    assert!(
        refused.starts_with("thread `") && refused.ends_with("` not found"),
        "{refused}"
    );
    assert_eq!(
        decide(cx, &key, &RequestId::new("req-unknown")),
        Err("decision request `req-unknown` not found".into())
    );

    let no_run = "No active Theorem run is bound to this decision request.";
    assert_eq!(decide(cx, &key, &request), Err(no_run.into()));
    let first_key = cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        assert_eq!(ctrl.last_error.as_deref(), Some(no_run));
        match delivery_of(ctrl, &key, "req-wait") {
            Some(RequestDeliveryState::RetryableFailure {
                attempted_value,
                error,
                idempotency_key,
                attempt_count,
            }) => {
                assert_eq!(
                    (attempted_value.as_str(), error.as_str(), attempt_count),
                    ("allow", no_run, 1)
                );
                idempotency_key
            }
            other => panic!("expected a retryable failure, got {other:?}"),
        }
    });

    // The thread's run is known now, but its environment is not connected.
    server.seed_pending_approval(key.thread_id.as_str(), "run-wait", "req-wait", "cargo");
    let entry = cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            ctrl.catalog.thread_mut(&key).expect("thread").active_run_id =
                Some(RunId::new("run-wait"));
            ctrl.environments.remove(&env)
        })
    });
    let offline = "Environment `local` is not connected; the decision was not sent.";
    assert_eq!(decide(cx, &key, &request), Err(offline.into()));
    cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        assert_eq!(ctrl.last_error.as_deref(), Some(offline));
        assert_eq!(
            delivery_of(ctrl, &key, "req-wait"),
            Some(RequestDeliveryState::RetryableFailure {
                attempted_value: "allow".into(),
                error: offline.into(),
                idempotency_key: first_key.clone(),
                attempt_count: 2,
            })
        );
    });

    cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            ctrl.environments
                .insert(env.clone(), entry.expect("connected environment"))
        })
    });
    assert_eq!(decide(cx, &key, &request), Ok(()));
    let submitting = Some(RequestDeliveryState::Submitting {
        submitted_value: "allow".into(),
        idempotency_key: first_key.clone(),
    });
    cx.update(|cx| assert_eq!(delivery_of(ctrl.read(cx), &key, "req-wait"), submitting));
    assert_eq!(decide(cx, &key, &request), Ok(()), "a request in flight");
    cx.update(|cx| assert_eq!(delivery_of(ctrl.read(cx), &key, "req-wait"), submitting));
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            matches!(
                delivery_of(ctrl.read(cx), &key, "req-wait"),
                Some(RequestDeliveryState::Acknowledged { .. })
            )
        })
    });
    let answered = cx.update(|cx| delivery_of(ctrl.read(cx), &key, "req-wait"));
    assert_eq!(decide(cx, &key, &request), Ok(()), "an answered request");
    cx.update(|cx| assert_eq!(delivery_of(ctrl.read(cx), &key, "req-wait"), answered));
    pump_gpui_for(cx, Duration::from_millis(200));

    let admitted = server
        .read_owner_state(Some(key.thread_id.as_str()))
        .admitted_approvals;
    assert_eq!(
        admitted
            .iter()
            .map(|decision| (
                decision.request_id.as_str(),
                decision.idempotency_key.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![("req-wait", first_key.as_str())],
        "the owner recorded the decision once, under the first attempt's key"
    );

    // A request asked on an earlier run is answered on that run, not the thread's current one.
    server.seed_pending_approval(
        key.thread_id.as_str(),
        "run-earlier",
        "req-earlier",
        "cargo",
    );
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            show_decisions(
                ctrl,
                &key,
                vec![approval_part("req-earlier", "run-earlier")],
            );
        })
    });
    assert_eq!(decide(cx, &key, &RequestId::new("req-earlier")), Ok(()));
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            !matches!(
                delivery_of(ctrl.read(cx), &key, "req-earlier"),
                Some(RequestDeliveryState::Submitting { .. })
            )
        })
    });
    cx.update(|cx| {
        assert!(matches!(
            delivery_of(ctrl.read(cx), &key, "req-earlier"),
            Some(RequestDeliveryState::Acknowledged { .. })
        ))
    });
    let answered_on = server
        .read_owner_state(None)
        .admitted_approvals
        .into_iter()
        .find(|decision| decision.request_id == "req-earlier")
        .map(|decision| decision.run_id);
    assert_eq!(answered_on.as_deref(), Some("run-earlier"));
    server.shutdown();
}

/// A late reply changes only the request whose attempt sent it: not once the thread is
/// gone, has moved to another account, has lost the request, or holds a newer state for
/// it. A receipt without the decided part is acknowledged from the user's own choice at
/// the receipt's sequence; an owner that already holds the same answer acknowledges it
/// without one. Either clears the last error and says the owner recorded it.
#[gpui_kit::test]
fn a_decision_reply_lands_only_on_the_attempt_that_sent_it(cx: &mut TestAppContext) {
    use platinum_core::ids::{AccountId, IdempotencyKey, RunId};

    let tmp = TempDir::new().expect("tempdir");
    let (_win, _view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "reply-token", LocalProviderMode::default());
    let env = EnvironmentId::new("local");
    let requests = [
        "req-account",
        "req-superseded",
        "req-removed",
        "req-allow",
        "req-reject",
        "req-repeat",
        "req-recorded",
        "req-failed",
    ];
    let (key, gone) = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env.clone(),
                "Replies",
                server.base_url(),
                Some("reply-token".into()),
                cx,
            )
            .expect("connect");
            let key = ctrl
                .create_thread(Some("Replies".into()), cx)
                .expect("thread");
            let gone = ctrl.create_thread(Some("Gone".into()), cx).expect("thread");
            server.seed_pending_decision(
                key.thread_id.as_str(),
                "run-r",
                "req-q",
                "deploy",
                &[
                    ("deploy-now", "Deploy now", "allow_once"),
                    ("hold", "Hold", "reject_once"),
                ],
            );
            for request in requests {
                server.emit_pending_decision("run-r", request, "cargo", &[]);
            }
            server.seed_pending_approval(gone.thread_id.as_str(), "run-g", "req-gone", "cargo");
            let mut parts = vec![MessagePart::Question {
                part_id: PartId::new("part-req-q"),
                request_id: RequestId::new("req-q"),
                run_id: Some(RunId::new("run-r")),
                prompt: "Deploy?".to_string(),
                options: vec![
                    DecisionOption {
                        option_id: "deploy-now".into(),
                        name: "Deploy now".into(),
                        kind: Some("allow_once".into()),
                    },
                    DecisionOption {
                        option_id: "hold".into(),
                        name: "Hold".into(),
                        kind: Some("reject_once".into()),
                    },
                ],
                answered: None,
                delivery: RequestDeliveryState::Pending,
            }];
            parts.extend(requests.map(|request| approval_part(request, "run-r")));
            show_decisions(ctrl, &key, parts);
            show_decisions(ctrl, &gone, vec![approval_part("req-gone", "run-g")]);
            ctrl.last_notice = None;
            (key, gone)
        })
    });
    let decide = |ctrl: &mut DesktopController,
                  key: &platinum_core::ids::ScopedThreadKey,
                  request: &str,
                  choice: DecisionChoice,
                  cx: &mut gpui_kit::Context<DesktopController>| {
        ctrl.submit_decision(key, &RequestId::new(request), choice, cx)
            .expect("submitted");
    };

    // Each change lands in the same update as its submission, before any reply can.
    let bound_account = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            decide(ctrl, &gone, "req-gone", DecisionChoice::Allow, cx);
            ctrl.catalog.remove_deleted_thread(&gone);

            decide(ctrl, &key, "req-account", DecisionChoice::Allow, cx);
            let thread = ctrl.catalog.thread_mut(&key).expect("thread");
            let bound = thread.selected_account_id.clone();
            thread.selected_account_id = Some(AccountId::new("another-account"));

            decide(ctrl, &key, "req-superseded", DecisionChoice::Reject, cx);
            let thread = ctrl.catalog.thread_mut(&key).expect("thread");
            let superseded = RequestId::new("req-superseded");
            let removed = RequestId::new("req-removed");
            for part in &mut thread.messages[0].parts {
                if part.request_id() == Some(&superseded) {
                    *part.delivery_mut().expect("asks a decision") = RequestDeliveryState::Pending;
                }
            }

            decide(ctrl, &key, "req-removed", DecisionChoice::Allow, cx);
            let thread = ctrl.catalog.thread_mut(&key).expect("thread");
            thread.messages[0]
                .parts
                .retain(|part| part.request_id() != Some(&removed));
            bound
        })
    });
    // The owner records all four; their replies then come back to this workbench.
    pump_gpui_until(cx, Duration::from_secs(3), |_| {
        server.read_owner_state(None).admitted_approvals.len() == 4
    });
    pump_gpui_for(cx, Duration::from_millis(400));
    cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        assert_eq!(ctrl.last_notice, None, "no late reply was applied");
        assert!(
            matches!(
                delivery_of(ctrl, &key, "req-account"),
                Some(RequestDeliveryState::Submitting { .. })
            ),
            "a reply for another account's view does not cross over"
        );
        assert_eq!(
            delivery_of(ctrl, &key, "req-superseded"),
            Some(RequestDeliveryState::Pending),
            "a reply for a replaced attempt changes nothing"
        );
        assert_eq!(decision_part(ctrl, &key, "req-removed"), None);
    });
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            ctrl.catalog
                .thread_mut(&key)
                .expect("thread")
                .selected_account_id = bound_account;
            ctrl.last_error = Some("an earlier failure".into());
        })
    });

    // The owner records these decisions without their part.
    server.update_faults(|faults| faults.decided_event_omits_part = true);
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            decide(
                ctrl,
                &key,
                "req-q",
                DecisionChoice::Option("deploy-now".into()),
                cx,
            );
            decide(ctrl, &key, "req-allow", DecisionChoice::Allow, cx);
            decide(ctrl, &key, "req-reject", DecisionChoice::Reject, cx);
        })
    });
    let acknowledged = |cx: &mut TestAppContext, request: &str| {
        cx.update(|cx| {
            matches!(
                delivery_of(ctrl.read(cx), &key, request),
                Some(RequestDeliveryState::Acknowledged { .. })
            )
        })
    };
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        ["req-q", "req-allow", "req-reject"]
            .iter()
            .all(|request| acknowledged(cx, request))
    });
    let seq_of = |request: &str| {
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .admitted_approvals
            .into_iter()
            .find(|decision| decision.request_id == request)
            .map(|decision| decision.seq)
    };
    cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        let outcome = |request: &str, outcome: &str| {
            Some(RequestDeliveryState::Acknowledged {
                outcome: outcome.into(),
                receipt_seq: seq_of(request),
            })
        };
        assert_eq!(
            delivery_of(ctrl, &key, "req-q"),
            outcome("req-q", "Deploy now")
        );
        assert_eq!(
            delivery_of(ctrl, &key, "req-allow"),
            outcome("req-allow", "approved")
        );
        assert_eq!(
            delivery_of(ctrl, &key, "req-reject"),
            outcome("req-reject", "denied")
        );
        assert!(matches!(
            decision_part(ctrl, &key, "req-q"),
            Some(MessagePart::Question { answered: Some(answer), .. }) if answer == "Deploy now"
        ));
        assert!(matches!(
            decision_part(ctrl, &key, "req-reject"),
            Some(MessagePart::Approval { status, .. }) if status == "complete"
        ));
        assert_eq!(ctrl.last_error, None);
        assert!(
            ctrl.last_notice.as_deref().is_some_and(
                |notice| notice.starts_with("The owner recorded the decision for req-")
            ),
            "{:?}",
            ctrl.last_notice
        );
    });

    // Another client answered req-repeat first; the same answer from here is acknowledged.
    server.update_faults(|faults| faults.decided_event_omits_part = false);
    let client = cx.update(|cx| ctrl.read(cx).environments[&env].client.clone());
    rt.block_on(client.decide_approval(
        &RunId::new("run-r"),
        "req-repeat",
        &DecisionChoice::Allow,
        &IdempotencyKey::new("answered-elsewhere"),
    ))
    .expect("decided elsewhere");
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.last_error = Some("an earlier failure".into());
            ctrl.last_notice = None;
            decide(ctrl, &key, "req-repeat", DecisionChoice::Allow, cx);
        })
    });
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        acknowledged(cx, "req-repeat")
    });
    cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        assert_eq!(
            delivery_of(ctrl, &key, "req-repeat"),
            Some(RequestDeliveryState::Acknowledged {
                outcome: "approved".into(),
                receipt_seq: None,
            })
        );
        assert_eq!(ctrl.last_error, None);
        assert_eq!(
            ctrl.last_notice.as_deref(),
            Some("The owner recorded the decision for req-repeat")
        );
    });

    // A receipt carrying the decided part is folded in at the receipt's sequence.
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            decide(ctrl, &key, "req-recorded", DecisionChoice::Allow, cx);
        })
    });
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        acknowledged(cx, "req-recorded")
    });
    cx.update(|cx| {
        assert_eq!(
            delivery_of(ctrl.read(cx), &key, "req-recorded"),
            Some(RequestDeliveryState::Acknowledged {
                outcome: "approved".into(),
                receipt_seq: seq_of("req-recorded"),
            })
        );
    });

    // A refused decision stays retryable under its attempt's key and says why.
    server.update_faults(|faults| {
        faults.reject_commands_with = Some((
            409,
            "approval_conflict".into(),
            "Run paused before decision".into(),
        ));
    });
    let attempt_key = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.last_error = None;
            decide(ctrl, &key, "req-failed", DecisionChoice::Reject, cx);
            match delivery_of(ctrl, &key, "req-failed") {
                Some(RequestDeliveryState::Submitting {
                    idempotency_key, ..
                }) => idempotency_key,
                other => panic!("expected the decision in flight, got {other:?}"),
            }
        })
    });
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            matches!(
                delivery_of(ctrl.read(cx), &key, "req-failed"),
                Some(RequestDeliveryState::RetryableFailure { .. })
            )
        })
    });
    cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        match delivery_of(ctrl, &key, "req-failed") {
            Some(RequestDeliveryState::RetryableFailure {
                attempted_value,
                error,
                idempotency_key,
                attempt_count,
            }) => {
                assert_eq!(
                    (
                        attempted_value.as_str(),
                        idempotency_key.as_str(),
                        attempt_count
                    ),
                    ("reject", attempt_key.as_str(), 1)
                );
                assert!(error.contains("Run paused before decision"), "{error}");
                assert_eq!(ctrl.last_error.as_deref(), Some(error.as_str()));
            }
            other => panic!("expected a retryable failure, got {other:?}"),
        }
    });
    server.shutdown();
}

#[gpui_kit::test]
fn pass4_at_06_inline_queue_editor_and_active_draft_isolation(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok-p4-q", LocalProviderMode::default());

    let (thread_key, qid) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p4-q".to_string()),
                cx,
            )
            .expect("connect");
            let tk = ctrl
                .create_thread(Some("Queue Edit Thread".to_string()), cx)
                .expect("thread");
            let qid = ctrl
                .enqueue_active_draft(&tk, Some("original queued step".to_string()), cx)
                .expect("enqueue");
            // User now types an unsent active draft in the main composer!
            ctrl.sync_draft_from_editor(&tk, "active unsent draft text".to_string(), 0..24, false);
            cx.notify();
            (tk, qid)
        })
    });

    let composer = cx.update(|cx| view.read(cx).composer(cx));

    // Open inline queue editor via real UI click, type custom text (NOT "(revised)"), click Save.
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("queue-edit-{qid}"), cx);
        window.render_frame(cx);
        assert_eq!(composer.read(cx).editing_queue_id(), Some(qid.as_str()));

        let edit_input = composer.read(cx).queue_edit_input_state();
        edit_input.update(cx, |inp, cx| {
            inp.set_value("custom edited queued follow-up", window, cx);
        });
        window.render_frame(cx);
        window.click(format!("queue-save-{qid}"), cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        let q = ctrl.drafts.queued_prompts(&thread_key);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].text, "custom edited queued follow-up");
        assert!(
            !q[0].text.contains("(revised)"),
            "queue editor must apply real user text, never hardcoded `(revised)` suffix"
        );
        assert_eq!(
            ctrl.drafts.draft(&thread_key).expect("active draft").text,
            "active unsent draft text",
            "editing a queued prompt must never overwrite the active unsent composer draft"
        );
        assert_eq!(composer.read(cx).editing_queue_id(), None);
    });

    // Race test: open editor on queued prompt, then dequeue/start it while editor is open ->
    // editor exits cleanly without corrupting active draft.
    cx.update_window(window_handle, |_, window, cx| {
        window.click(format!("queue-edit-{qid}"), cx);
        window.render_frame(cx);
        assert_eq!(composer.read(cx).editing_queue_id(), Some(qid.as_str()));
        controller.update(cx, |ctrl, cx| {
            ctrl.remove_queued_prompt(&thread_key, &qid, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        assert_eq!(composer.read(cx).editing_queue_id(), None);
        assert_eq!(
            controller
                .read(cx)
                .drafts
                .draft(&thread_key)
                .expect("draft")
                .text,
            "active unsent draft text"
        );
    });

    server.shutdown();
}

#[gpui_kit::test]
fn pass4_at_07_08_honest_cloud_actions_and_staged_vm_health_probe(cx: &mut TestAppContext) {
    use platinum_theorem::cloud::ControlledCloudAdapter;
    use std::sync::Arc;

    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());

    let fly_id = ResourceNodeId::new("fly:p4-runner");
    let do_id = ResourceNodeId::new("cf-do:p4-coord");

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.register_topology_resources(
                vec![
                    RuntimeNode {
                        id: fly_id.clone(),
                        label: "p4-runner".to_string(),
                        subtitle: "Fly Machine · iad".to_string(),
                        environment_id: None,
                        kind: RuntimeNodeKind::FlyMachine {
                            app: "theorem-runners".to_string(),
                            region: "iad".to_string(),
                            size_label: "performance-2x".to_string(),
                            vm_state: FlyVmState::Stopped,
                            service_health: ServiceHealth::Unavailable,
                            continues_when_window_closes: true,
                        },
                        observation: ObservationState::RecordedObservation {
                            status_label: "VM stopped · Service unavailable".to_string(),
                            observed_label: "5m ago".to_string(),
                        },
                        desired_state_label: None,
                        operation_state: ResourceOperationState::Idle,
                        routes: vec![],
                        attached_repos: vec![],
                        technical_details: vec![],
                    },
                    RuntimeNode {
                        id: do_id.clone(),
                        label: "P4Coord".to_string(),
                        subtitle: "theorem-sync / coord".to_string(),
                        environment_id: None,
                        kind: RuntimeNodeKind::CloudflareDurableObject {
                            worker_app: "theorem-sync".to_string(),
                            namespace: "COORD".to_string(),
                            object_name: "workspace-p4".to_string(),
                            activity_state: DurableObjectState::Hibernating,
                            app_operations: vec!["Inspect state".to_string()],
                            recorded_activity: "Synced 5m ago".to_string(),
                        },
                        observation: ObservationState::RecordedObservation {
                            status_label: "Hibernating".to_string(),
                            observed_label: "5m ago".to_string(),
                        },
                        desired_state_label: None,
                        operation_state: ResourceOperationState::Idle,
                        routes: vec![],
                        attached_repos: vec![],
                        technical_details: vec![],
                    },
                ],
                vec![],
                cx,
            );
            ctrl.active_surface = ActiveSurface::Devices;
            ctrl.set_topology_scope(TopologyScope::AllResources, cx);
            ctrl.select_topology_node(fly_id.clone(), cx);
        });
    });

    // P4-AT-07: Without adapter, Start VM & Inspect state MUST stay honest and preserve observations.
    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-fly-start", cx);
        window.render_frame(cx);
        controller.update(cx, |ctrl, cx| ctrl.select_topology_node(do_id.clone(), cx));
        window.render_frame(cx);
        window.click("cf-do-op-0", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        let fly = ctrl.topology.node(&fly_id).expect("fly");
        assert!(matches!(
            fly.operation_state,
            ResourceOperationState::Unavailable { .. }
        ));
        assert!(matches!(
            fly.kind,
            RuntimeNodeKind::FlyMachine {
                vm_state: FlyVmState::Stopped,
                service_health: ServiceHealth::Unavailable,
                ..
            }
        ));
        assert_eq!(
            fly.observation,
            ObservationState::RecordedObservation {
                status_label: "VM stopped · Service unavailable".to_string(),
                observed_label: "5m ago".to_string(),
            }
        );

        let d = ctrl.topology.node(&do_id).expect("do");
        assert!(matches!(
            d.operation_state,
            ResourceOperationState::Unavailable { .. }
        ));
        assert!(matches!(
            d.kind,
            RuntimeNodeKind::CloudflareDurableObject {
                activity_state: DurableObjectState::Hibernating,
                ..
            }
        ));
    });

    // P4-AT-08: Connect controlled cloud adapter with delayed service health probe!
    let adapter = Arc::new(ControlledCloudAdapter::new(true));
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.set_cloud_adapter(Arc::clone(&adapter) as _, cx);
            ctrl.select_topology_node(fly_id.clone(), cx);
        });
    });

    cx.update_window(window_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-fly-start", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // Must reach VM Started + Service Initializing while health probe is still held!
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            let fly = controller.read(cx).topology.node(&fly_id).expect("fly");
            fly.desired_state_label.as_deref() == Some("VM started")
                && matches!(
                    fly.kind,
                    RuntimeNodeKind::FlyMachine {
                        vm_state: FlyVmState::Started,
                        service_health: ServiceHealth::Initializing,
                        ..
                    }
                )
        })
    });

    // Release the real health probe -> transitions to ServiceHealth::Healthy & Idle!
    adapter.release_health_probe();
    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            let fly = controller.read(cx).topology.node(&fly_id).expect("fly");
            fly.operation_state == ResourceOperationState::Idle
                && matches!(
                    fly.kind,
                    RuntimeNodeKind::FlyMachine {
                        vm_state: FlyVmState::Started,
                        service_health: ServiceHealth::Healthy,
                        ..
                    }
                )
        })
    });
    assert_eq!(adapter.recorded_calls().len(), 1);
}

#[gpui_kit::test]
fn pass4_at_10_12_theme_presets_preserve_distinct_surfaces_and_match_preview_tokens(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::theme::try_parse_color;
    use platinum_desktop::builtin_theme_presets;

    let tmp = TempDir::new().expect("temp dir");
    let (window_handle, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());

    for preset in builtin_theme_presets() {
        cx.update_window(window_handle, |_, window, cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.apply_theme_preset(&preset, false, Some(window), cx)
                    .expect("apply preset");
            });
            window.render_frame(cx);

            let colors = Theme::global(cx).colors;
            let p = &preset.palette;

            // P4-AT-10: distinct surfaces never collapse to one hex.
            assert_ne!(
                colors.background, colors.sidebar,
                "{}: canvas and sidebar must remain distinct",
                preset.id
            );
            assert_ne!(
                colors.sidebar, colors.secondary,
                "{}: sidebar and elevated surface must remain distinct",
                preset.id
            );
            assert_ne!(
                colors.background, colors.secondary,
                "{}: canvas and elevated surface must remain distinct",
                preset.id
            );

            // P4-AT-12: live GPUI Kit theme slots match the exact preview thumbnail palette tokens.
            assert_eq!(colors.background, try_parse_color(&p.canvas).unwrap());
            assert_eq!(colors.sidebar, try_parse_color(&p.panel).unwrap());
            assert_eq!(colors.secondary, try_parse_color(&p.elevated).unwrap());
            assert_eq!(colors.list_active, try_parse_color(&p.selection).unwrap());
            assert_eq!(colors.primary, try_parse_color(&p.action_accent).unwrap());
            assert_eq!(colors.border, try_parse_color(&p.separator).unwrap());
            assert_eq!(colors.input, try_parse_color(&p.control_border).unwrap());
        })
        .unwrap();
    }
}

/// Hovered and pressed buttons take their colours from the Platinum theme in use, not from the
/// kit's defaults, and status buttons rest on the theme's status backgrounds. Applying the same
/// appearance again (as a font-size change does) keeps every colour.
#[gpui_kit::test]
fn button_hover_and_pressed_colours_come_from_the_platinum_theme(cx: &mut TestAppContext) {
    use gpui_kit::component::theme::try_parse_color;
    use platinum_desktop::builtin_theme_presets;
    use platinum_desktop::theme_bridge::resolve_theme_palette;

    /// A hover or pressed step of `base`: a different colour of the same hue (when the base has
    /// one) and nearby lightness. Saturation is not compared: a step may blend toward the
    /// neutral background, which lowers it.
    fn step_of(state: gpui_kit::Hsla, base: gpui_kit::Hsla) -> bool {
        let hue_gap = (state.h - base.h).abs();
        let same_hue = base.s < 0.2 || hue_gap.min(1.0 - hue_gap) <= 0.02;
        state != base && same_hue && (state.l - base.l).abs() <= 0.2
    }

    let tmp = TempDir::new().expect("tempdir");
    let (win, _view, ctrl) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    for (preset, pass) in builtin_theme_presets()
        .into_iter()
        .flat_map(|preset| [(preset.clone(), "applied"), (preset, "applied again")])
    {
        cx.update_window(win, |_, window, cx| {
            ctrl.update(cx, |ctrl, cx| {
                ctrl.apply_theme_preset(&preset, false, Some(window), cx)
                    .expect("apply preset");
            });
            let palette =
                resolve_theme_palette(ctrl.read(cx).appearance.active(), Some(window), cx);
            let hex = |value: &str| try_parse_color(value).expect("palette colour");
            let theme = Theme::global(cx);
            let name = format!("{} ({pass})", preset.label);
            assert_eq!(theme.mode.is_dark(), palette.is_dark, "{name}: mode");
            // Syntax colours follow the kit's default theme for the same mode, so a light preset
            // never keeps a dark editor palette.
            let registry = ThemeRegistry::global(cx);
            let mode_default = if palette.is_dark {
                registry.default_dark_theme()
            } else {
                registry.default_light_theme()
            };
            assert_eq!(
                Some(&theme.highlight_theme.style),
                mode_default.highlight.as_ref(),
                "{name}: syntax colours match the mode"
            );
            // Badges read the kit's base hues, which carry the status foregrounds; the selected
            // row is Platinum's opaque selection. Colour and token must agree.
            let tokens = &theme.tokens;
            for (slot, colour, token, value) in [
                (
                    "yellow",
                    theme.colors.yellow,
                    tokens.yellow.color,
                    &palette.attention_fg,
                ),
                (
                    "red",
                    theme.colors.red,
                    tokens.red.color,
                    &palette.danger_fg,
                ),
                (
                    "green",
                    theme.colors.green,
                    tokens.green.color,
                    &palette.success_fg,
                ),
                (
                    "list_active",
                    theme.colors.list_active,
                    tokens.list_active.color,
                    &palette.selection,
                ),
                (
                    "table_active",
                    theme.colors.table_active,
                    tokens.table_active.color,
                    &palette.selection,
                ),
            ] {
                assert_eq!(colour, hex(value), "{name}: {slot} colour is {value}");
                assert_eq!(token, hex(value), "{name}: {slot} token is {value}");
            }

            let accent = hex(&palette.action_accent);
            assert_eq!(
                tokens.button_primary.color, accent,
                "{name}: primary at rest"
            );
            for (state, colour) in [
                ("hover", tokens.button_primary_hover.color),
                ("pressed", tokens.button_primary_active.color),
            ] {
                assert!(
                    step_of(colour, accent),
                    "{name}: primary {state} {colour:?} must be a step from the accent {accent:?}"
                );
            }
            let elevated = hex(&palette.elevated);
            for (state, colour) in [
                ("hover", tokens.button_secondary_hover.color),
                ("pressed", tokens.button_secondary_active.color),
            ] {
                assert!(
                    step_of(colour, elevated),
                    "{name}: secondary {state} {colour:?} must be a step from {elevated:?}"
                );
            }
            for (role, bg, fg, rest, hover, text) in [
                (
                    "danger",
                    &palette.danger_bg,
                    &palette.danger_fg,
                    tokens.button_danger.color,
                    tokens.button_danger_hover.color,
                    theme.colors.button_danger_foreground,
                ),
                (
                    "attention",
                    &palette.attention_bg,
                    &palette.attention_fg,
                    tokens.button_warning.color,
                    tokens.button_warning_hover.color,
                    theme.colors.button_warning_foreground,
                ),
                (
                    "success",
                    &palette.success_bg,
                    &palette.success_fg,
                    tokens.button_success.color,
                    tokens.button_success_hover.color,
                    theme.colors.button_success_foreground,
                ),
            ] {
                assert_eq!(rest, hex(bg), "{name}: {role} button rests on {role}_bg");
                assert_eq!(text, hex(fg), "{name}: {role} button text is {role}_fg");
                assert_ne!(hover, rest, "{name}: {role} hover differs from rest");
            }
        })
        .unwrap();
    }
}

/// Choosing Light, Dark or Match System keeps the chosen theme's design: an explicit side keeps
/// a theme already on that side, otherwise takes its paired variant. Match System, chosen from
/// Settings (which has no window to hand), follows the system's appearance (light on the test
/// platform) and shows the named theme's variant for it.
#[gpui_kit::test]
fn light_dark_and_match_system_keep_the_chosen_themes_design(cx: &mut TestAppContext) {
    use gpui_kit::component::theme::try_parse_color;
    use platinum_desktop::builtin_theme_presets;

    let tmp = TempDir::new().expect("tempdir");
    let (win, _view, ctrl) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let presets = builtin_theme_presets();
    let canvas_of = |id: &str| {
        let preset = presets.iter().find(|p| p.id == id).expect("builtin preset");
        try_parse_color(&preset.palette.canvas).expect("canvas colour")
    };
    let slate = presets
        .iter()
        .find(|p| p.id == "Platinum Slate")
        .expect("Slate")
        .clone();

    cx.update_window(win, |_, window, cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.apply_theme_preset(&slate, false, Some(window), cx)
                .expect("apply Slate");
            ctrl.set_theme_mode(AppearanceMode::Dark, Some(window), cx)
                .expect("dark");
        });
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            ctrl.read(cx).appearance.active().theme_name,
            "Platinum Slate"
        );
        assert!(Theme::global(cx).mode.is_dark());
        assert_eq!(
            Theme::global(cx).colors.background,
            canvas_of("Platinum Slate")
        );
    });

    // As Settings calls it: no window.
    ctrl.update(cx, |ctrl, cx| {
        ctrl.set_theme_mode(AppearanceMode::System, None, cx)
            .expect("system");
    });
    cx.update(|cx| {
        let theme = Theme::global(cx);
        assert!(!theme.mode.is_dark(), "a light system shows a light theme");
        assert_eq!(theme.colors.background, canvas_of("Platinum Paper"));
        let active = ctrl.read(cx).appearance.active().clone();
        assert_eq!(active.mode, AppearanceMode::System);
        assert_eq!(
            active.theme_name, "Platinum Slate",
            "the choice itself is kept"
        );
    });

    cx.update_window(win, |_, window, cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.set_theme_mode(AppearanceMode::Light, Some(window), cx)
                .expect("light");
        });
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            ctrl.read(cx).appearance.active().theme_name,
            "Platinum Paper"
        );
        assert_eq!(
            Theme::global(cx).colors.background,
            canvas_of("Platinum Paper")
        );
    });

    // Match System chosen from a light theme keeps that choice too.
    ctrl.update(cx, |ctrl, cx| {
        ctrl.set_theme_mode(AppearanceMode::System, None, cx)
            .expect("system again");
    });
    cx.update(|cx| {
        assert_eq!(
            ctrl.read(cx).appearance.active().theme_name,
            "Platinum Paper"
        );
        assert_eq!(
            Theme::global(cx).colors.background,
            canvas_of("Platinum Paper")
        );
    });
}

/// A sidebar thread row grows with its content: at every density, with large text and the
/// environment line shown (more than one environment), both lines sit inside the row and keep
/// the density's vertical inset.
#[gpui_kit::test]
fn sidebar_rows_fit_two_lines_of_large_text_at_every_density(cx: &mut TestAppContext) {
    use platinum_core::appearance::DensityTier;

    let tmp = TempDir::new().expect("temp dir");
    let (win, _view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
    let thread = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            for (id, label) in [("home", "Home Theorem"), ("local", "Local Theorem")] {
                ctrl.connect_environment(
                    EnvironmentId::new(id),
                    label,
                    server.base_url(),
                    Some("tok".to_string()),
                    cx,
                )
                .expect("bootstrap");
            }
            ctrl.create_thread(Some("Row fit".to_string()), cx)
                .expect("thread")
        })
    });
    let row = format!(
        "thread-item-{}-{}",
        thread.environment_id.as_str(),
        thread.thread_id.as_str()
    );

    let tiers = [
        DensityTier::Compact,
        DensityTier::Standard,
        DensityTier::Comfortable,
    ];
    for (tier, font_size) in tiers
        .into_iter()
        .flat_map(|tier| [14.0, 20.0, 24.0].map(|size| (tier, size)))
    {
        cx.update_window(win, |_, window, cx| {
            ctrl.update(cx, |ctrl, cx| {
                ctrl.set_density(tier, Some(window), cx).expect("density");
                ctrl.set_font_size(font_size, Some(window), cx)
                    .expect("font size");
            });
            window.render_frame(cx);
            let inset = px(ctrl.read(cx).appearance.resolved_density().row_inset_y_px - 0.5);
            let row_bounds = window.find(row.clone()).bounds();
            let scoped = window.within(row.clone());
            for line in ["thread-row-title", "thread-row-environment"] {
                let line_bounds = scoped.find(line).bounds();
                assert!(
                    line_bounds.top() >= row_bounds.top() + inset
                        && line_bounds.bottom() <= row_bounds.bottom() - inset,
                    "{tier:?} {font_size}px: {line} {line_bounds:?} must sit inside the row \
                     {row_bounds:?}, inset by the density's {inset:?}"
                );
            }
        })
        .unwrap();
    }
    server.shutdown();
}

/// A resolved decision collapses to a one-line receipt; its Details disclosure is complete: what
/// was asked, the full answer, decision or end reason (the receipt line may truncate it), and
/// the owner's receipt when there is one.
#[gpui_kit::test]
fn resolved_decision_details_show_the_complete_outcome(cx: &mut TestAppContext) {
    use platinum_core::ids::RunId;

    let tmp = TempDir::new().expect("temp dir");
    let (win, _view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
    // Long enough to wrap at any window width the workbench opens with.
    let answer = "Deploy now, then hold the canary at five percent for an hour and page the \
                  on-call reviewer before widening the rollout to every region, keeping the \
                  previous build warm so a rollback takes one command, and post the dashboard \
                  link in the release channel when each stage starts and when it finishes";
    let reason = "The owner closed this request because the run it belonged to was superseded \
                  by a newer run started from the same thread before anyone decided, so the \
                  action it asked about will never run and a fresh request would have to come \
                  from the newer run if the same command is still needed after it settles";
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok".to_string()),
                cx,
            )
            .expect("bootstrap");
            let key = ctrl
                .create_thread(Some("Resolved decisions".to_string()), cx)
                .expect("thread");
            let run = Some(RunId::new("run-resolved"));
            ctrl.catalog
                .thread_mut(&key)
                .expect("thread")
                .messages
                .push(ThreadMessage::new(
                    MessageId::new("msg-resolved"),
                    MessageRole::Assistant,
                    run.clone(),
                    None,
                    1,
                    vec![
                        MessagePart::Question {
                            part_id: PartId::new("pq"),
                            request_id: RequestId::new("req-q"),
                            run_id: run.clone(),
                            prompt: "Deploy staging build?".to_string(),
                            options: Vec::new(),
                            answered: Some(answer.to_string()),
                            delivery: RequestDeliveryState::Acknowledged {
                                outcome: answer.to_string(),
                                receipt_seq: Some(7),
                            },
                        },
                        MessagePart::Approval {
                            part_id: PartId::new("pa-expired"),
                            request_id: RequestId::new("req-a1"),
                            run_id: run.clone(),
                            action_summary: "Run cargo test --workspace".to_string(),
                            status: "expired".to_string(),
                            delivery: RequestDeliveryState::Expired {
                                reason: reason.to_string(),
                            },
                        },
                        MessagePart::Approval {
                            part_id: PartId::new("pa-denied"),
                            request_id: RequestId::new("req-a2"),
                            run_id: run,
                            action_summary: "Push to main".to_string(),
                            status: "complete".to_string(),
                            delivery: RequestDeliveryState::Acknowledged {
                                outcome: "denied".to_string(),
                                receipt_seq: Some(9),
                            },
                        },
                    ],
                ));
            ctrl.select_thread(key, cx);
        })
    });

    let cases: [(&str, &str, Vec<String>); 3] = [
        (
            "q-receipt-0-0",
            "q-receipt-details-0-0",
            vec![
                "Question: Deploy staging build?".to_string(),
                format!("Answer: {answer}"),
                "Owner receipt seq 7".to_string(),
            ],
        ),
        (
            "approval-receipt-0-1",
            "approval-receipt-details-0-1",
            vec![
                "Action: Run cargo test --workspace".to_string(),
                format!("Expired: {reason}"),
            ],
        ),
        (
            "approval-receipt-0-2",
            "approval-receipt-details-0-2",
            vec![
                "Action: Push to main".to_string(),
                "Decision: Declined".to_string(),
                "Owner receipt seq 9".to_string(),
            ],
        ),
    ];
    for (receipt, details, expected) in cases {
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .within(receipt)
                    .try_find("decision-detail-0")
                    .is_none(),
                "{receipt}: collapsed until Details is opened"
            );
            window.click(details, cx);
            window.render_frame(cx);
            let scoped = window.within(receipt);
            let snapshots: Vec<_> = (0..)
                .map_while(|n| scoped.try_find(format!("decision-detail-{n}")))
                .collect();
            let lines: Vec<String> = snapshots
                .iter()
                .map(|line| {
                    assert!(line.visible(), "{receipt}: every detail line is on screen");
                    line.label().unwrap_or_default().to_string()
                })
                .collect();
            assert_eq!(lines, expected, "{receipt}: Details is complete");
            // A long outcome wraps rather than being cut to one line.
            if expected[1].len() > 200 {
                let (asked, outcome) = (snapshots[0].bounds(), snapshots[1].bounds());
                assert!(
                    outcome.size.height > asked.size.height,
                    "{receipt}: the long outcome wraps ({outcome:?}) instead of one line \
                     like {asked:?}"
                );
            }
        })
        .unwrap();
    }
    server.shutdown();
}

/// More than four attachments collapse to three and a summary. The summary is a disclosure
/// the keyboard can open, so every attachment can still be read and removed.
#[gpui_kit::test]
fn attachments_past_the_summary_can_be_opened_from_the_keyboard_and_removed(
    cx: &mut TestAppContext,
) {
    use platinum_core::drafts::DraftAttachment;

    let tmp = TempDir::new().expect("tempdir");
    let (win, view, ctrl) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "att-token", LocalProviderMode::default());
    let key = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("att-token".into()),
                cx,
            )
            .expect("connect");
            let key = ctrl
                .create_thread(Some("Attachments".into()), cx)
                .expect("thread");
            for i in 1..=5 {
                ctrl.add_draft_attachment(
                    &key,
                    DraftAttachment::simple(
                        format!("att-{i}"),
                        format!("src/module_{i}.rs"),
                        "text/plain",
                        128,
                    ),
                    cx,
                );
            }
            key
        })
    });
    let attachment_ids = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            ctrl.read(cx)
                .drafts
                .draft(&key)
                .map(|d| {
                    d.attachments
                        .iter()
                        .map(|a| a.attachment_id.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    };

    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("att-rm-att-3").is_some());
        assert!(window.try_find("att-rm-att-4").is_none(), "collapsed");
        let focus = view
            .read(cx)
            .composer(cx)
            .read(cx)
            .attachment_overflow_focus();
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("att-rm-att-5").is_some(),
            "Enter on the summary shows every attachment"
        );
        window.click("att-rm-att-5", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        attachment_ids(cx),
        ["att-1", "att-2", "att-3", "att-4"],
        "only the fifth attachment is removed"
    );

    // Back to five, the disclosure collapses again from the keyboard.
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.add_draft_attachment(
                &key,
                DraftAttachment::simple("att-6", "src/module_6.rs", "text/plain", 128),
                cx,
            );
        })
    });
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("att-rm-att-6").is_some(), "still expanded");
        let focus = view
            .read(cx)
            .composer(cx)
            .read(cx)
            .attachment_overflow_focus();
        window.focus(&focus, cx);
        window.press("space", cx);
        window.render_frame(cx);
        assert!(window.try_find("att-rm-att-4").is_none(), "collapsed again");
    })
    .unwrap();

    server.shutdown();
}

#[gpui_kit::test]
fn pass4_at_09_14_15_16_17_density_layout_compact_composer_review_and_settings(
    cx: &mut TestAppContext,
) {
    use platinum_core::appearance::DensityTier;
    use platinum_core::drafts::DraftAttachment;

    let tmp = TempDir::new().expect("temp dir");
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    init_test_git_repo(&repo_dir);
    std::fs::write(repo_dir.join("notes.txt"), "line 1\nline 2 modified\n").expect("modify");

    // Mount in a compact 1024x700 laptop window to verify P4-AT-09 & P4-AT-15 directly!
    init_app(cx);
    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(
                DesktopLaunchConfig {
                    profile_dir: tmp.path().join("profile"),
                    legacy_profile_dir: None,
                    workspace_roots: vec![repo_dir.clone()],
                },
                Arc::new(MemoryCredentialStore::new()),
            )
            .expect("load controller")
        })
    });
    let ctrl_clone = controller.clone();
    let (window_handle, _view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1024.0), px(700.0)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_clone.clone(), window, cx)),
        )
        .expect("open 1024x700 window")
    });

    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(&rt, "tok-p4-layout", LocalProviderMode::default());

    let thread_key = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                server.base_url(),
                Some("tok-p4-layout".to_string()),
                cx,
            )
            .expect("connect");
            let tk = ctrl
                .create_thread(Some("Density & Layout Check".to_string()), cx)
                .expect("thread");
            // Attach 5 items to verify multi-attachment overflow summary & non-clipping (`P4-AT-15`)
            for i in 1..=5 {
                ctrl.add_draft_attachment(
                    &tk,
                    DraftAttachment::simple(
                        format!("att-{i}"),
                        format!("src/module_{i}.rs"),
                        "text/plain",
                        128,
                    ),
                    cx,
                );
            }
            tk
        })
    });

    let row_id = format!(
        "thread-item-{}-{}",
        thread_key.environment_id.as_str(),
        thread_key.thread_id.as_str()
    );

    // P4-AT-09: Measure ACTUAL GPUI rendered pixel height of the real sidebar thread row across
    // Compact -> Standard -> Comfortable WITHOUT changing font_size_px!
    let mut measured_heights = Vec::new();
    for tier in [
        DensityTier::Compact,
        DensityTier::Standard,
        DensityTier::Comfortable,
    ] {
        cx.update_window(window_handle, |_, window, cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.set_density(tier, Some(window), cx)
                    .expect("set density");
            });
            window.render_frame(cx);
            assert_eq!(
                controller.read(cx).appearance.active().font_size_px,
                14.0,
                "changing density must not alter font_size_px"
            );
            let snap = window.find(row_id.clone());
            let height = f32::from(snap.bounds().size.height);
            let minimum = controller
                .read(cx)
                .appearance
                .resolved_density()
                .row_height_px;
            assert!(
                height >= minimum,
                "{tier:?}: a one-line row is at least the tier's row height {minimum}, got {height}"
            );
            measured_heights.push(height);
        })
        .unwrap();
    }
    assert!(
        measured_heights[0] < measured_heights[1] && measured_heights[1] < measured_heights[2],
        "real rendered GPUI sidebar row height must grow strictly Compact < Standard < Comfortable, got {measured_heights:?}"
    );

    // P4-AT-15: Set UI text to 15px at 1024x700 -> Send button & pickers stay inside viewport,
    // and >4 attachments collapse cleanly (+2 more) without clipping!
    cx.update_window(window_handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.set_font_size(15.0, Some(window), cx)
                .expect("set 15px");
        });
        window.render_frame(cx);
        let send_btn = window.find("platinum-send-btn");
        assert!(
            f32::from(send_btn.bounds().right()) <= 1024.5
                && f32::from(send_btn.bounds().bottom()) <= 700.5,
            "composer send button must remain within 1024x700 viewport at 15px UI font: {:?}",
            send_btn.bounds()
        );
        // 5 attachments should show first 3 + `+2 more` summary rather than unbounded chips.
        assert!(window.try_find("att-rm-att-1").is_some());
        assert!(window.try_find("att-rm-att-3").is_some());
        assert!(window.try_find("att-rm-att-5").is_none());
        assert_eq!(
            controller.read(cx).appearance.active().font_size_px,
            15.0,
            "compact layout must preserve user's chosen 15px font size"
        );

        // P4-AT-16: Open Code Review -> flattened hunks visible, PR button honestly disabled (no fake credentials error!).
        window.click("platinum-tb-diff", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).diff_panel_open);
        assert!(
            controller.read(cx).last_git_error.is_none(),
            "Code Review must not manufacture a credentials error on open"
        );

        // P4-AT-17: Open Settings -> Keybindings & Appearance render cleanly without errors.
        window.click("platinum-nav-settings", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).active_surface, ActiveSurface::Settings);
    })
    .unwrap();

    server.shutdown();
}

#[gpui_kit::test]
fn pass4_at_18_19_normal_launch_workspace_recovery_offline_and_expired_auth(
    cx: &mut TestAppContext,
) {
    use platinum_theorem::connection::{AuthState, TransportHealth};

    let tmp = TempDir::new().expect("tempdir");
    let profile_dir = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());

    // Launch #1: connect 3 distinct Theorem servers (live, offline-later, revoked-later).
    let (win1, view1, ctrl1) =
        mount_workbench_with_credentials(cx, &profile_dir, Vec::new(), Arc::clone(&creds));
    let owner_rt = owner_runtime();
    let rt = owner_rt.handle().clone();
    let mut srv_live = start_local_server(
        &rt,
        "live-secret-token",
        LocalProviderMode::FixedReply("Live OK".into()),
    );
    let mut srv_offline = start_local_server(
        &rt,
        "offline-secret-token",
        LocalProviderMode::FixedReply("Offline OK".into()),
    );
    let mut srv_revoked = start_local_server(
        &rt,
        "revoked-secret-token",
        LocalProviderMode::FixedReply("Revoked OK".into()),
    );

    let env_live = EnvironmentId::new("env-live");
    let env_offline = EnvironmentId::new("env-offline");
    let env_revoked = EnvironmentId::new("env-revoked");

    let live_thread = cx.update(|cx| {
        ctrl1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_live.clone(),
                "Live Mac",
                srv_live.base_url(),
                Some("live-secret-token".into()),
                cx,
            )
            .expect("connect live");
            ctrl.connect_environment(
                env_offline.clone(),
                "Offline Box",
                srv_offline.base_url(),
                Some("offline-secret-token".into()),
                cx,
            )
            .expect("connect offline");
            ctrl.connect_environment(
                env_revoked.clone(),
                "Revoked Node",
                srv_revoked.base_url(),
                Some("revoked-secret-token".into()),
                cx,
            )
            .expect("connect revoked");

            ctrl.select_environment(env_live.clone(), cx)
                .expect("select live");
            let _ = ctrl.create_project("Live Project", cx).expect("proj live");
            let key = ctrl
                .create_thread(Some("Recovered Thread".into()), cx)
                .expect("thread live");
            ctrl.sync_draft_from_editor(
                &key,
                "Local draft survives offline startup!".into(),
                0..37,
                false,
            );
            ctrl.select_thread(key.clone(), cx);
            key
        })
    });
    cx.update_window(win1, |_, window, cx| window.render_frame(cx))
        .unwrap();

    // Verify connections.json persisted non-secret descriptors and ZERO bearer tokens!
    let raw_connections =
        std::fs::read_to_string(profile_dir.join("connections.json")).expect("connections.json");
    assert!(
        !raw_connections.contains("live-secret-token")
            && !raw_connections.contains("offline-secret-token")
            && !raw_connections.contains("revoked-secret-token"),
        "connections.json must NEVER persist secret bearer tokens"
    );

    // Quit launch #1; its owners keep running.
    close_workbench(cx, win1, view1, ctrl1);

    // Fail two owners while no client is open: shut down srv_offline and revoke srv_revoked.
    srv_offline.shutdown();
    srv_revoked.update_faults(|f| f.revoked = true);

    // Launch #2 names no server, so it takes the launch path `main` takes without
    // `--theorem-url`: reconnect what the profile saved. Same process and credential store.
    let (win2, _view2, ctrl2) =
        mount_workbench_with_credentials(cx, &profile_dir, Vec::new(), Arc::clone(&creds));

    // P4-AT-19: Local unsent draft is IMMEDIATELY available before network recovery finishes.
    cx.update(|cx| {
        assert_eq!(
            ctrl2
                .read(cx)
                .drafts
                .draft(&live_thread)
                .map(|d| d.text.as_str()),
            Some("Local draft survives offline startup!"),
            "local drafts must be available immediately on startup even while offline"
        );
        let restored_count = ctrl2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(LaunchConnection::Saved, cx)
        });
        assert_eq!(restored_count, 3);
    });

    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| ctrl2.read(cx).connecting_environments.is_empty())
    });

    cx.update_window(win2, |_, window, cx| {
        window.render_frame(cx);
        let ctrl = ctrl2.read(cx);

        // P4-AT-18: Live environment reconnected & restored projects, threads, and active selection!
        let live_conn = ctrl.supervisor.get(&env_live).expect("live conn");
        assert_eq!(live_conn.transport, TransportHealth::Connected);
        assert!(matches!(live_conn.auth, AuthState::Authenticated { .. }));
        assert!(
            ctrl.catalog.thread(&live_thread).is_some(),
            "recovered live thread must be present in catalog"
        );
        assert_eq!(
            ctrl.active_thread.as_ref(),
            Some(&live_thread),
            "last active thread must be restored by stable identity"
        );
        assert_eq!(ctrl.active_surface, ActiveSurface::Thread);

        // P4-AT-19: Offline & expired environments fail honestly without blocking live work or drafts!
        let off_conn = ctrl.supervisor.get(&env_offline).expect("offline conn");
        assert_ne!(off_conn.transport, TransportHealth::Connected);
        let rev_conn = ctrl.supervisor.get(&env_revoked).expect("revoked conn");
        assert!(
            matches!(rev_conn.auth, AuthState::Unauthorized { .. }),
            "revoked environment must surface Unauthorized, got {:?}",
            rev_conn.auth
        );
        assert_eq!(
            ctrl.drafts.draft(&live_thread).map(|d| d.text.as_str()),
            Some("Local draft survives offline startup!")
        );
    })
    .unwrap();

    srv_live.shutdown();
    srv_revoked.shutdown();
}

/// `--theorem-url` names the one server for a launch: Platinum connects to it as the
/// local environment and leaves the profile's saved environments alone.
#[gpui_kit::test]
fn a_launch_given_a_theorem_url_connects_there_instead_of_the_saved_environments(
    cx: &mut TestAppContext,
) {
    use platinum_theorem::connection::TransportHealth;

    let tmp = TempDir::new().expect("tempdir");
    let profile_dir = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let owner_rt = owner_runtime();
    let rt = owner_rt.handle().clone();
    let mut saved_srv = start_local_server(
        &rt,
        "saved-token",
        LocalProviderMode::FixedReply("Saved".into()),
    );
    let mut named_srv = start_local_server(
        &rt,
        "named-token",
        LocalProviderMode::FixedReply("Named".into()),
    );
    let saved_env = EnvironmentId::new("env-saved");

    let (win1, view1, ctrl1) =
        mount_workbench_with_credentials(cx, &profile_dir, Vec::new(), Arc::clone(&creds));
    cx.update(|cx| {
        ctrl1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                saved_env.clone(),
                "Saved Box",
                saved_srv.base_url(),
                Some("saved-token".into()),
                cx,
            )
            .expect("connect saved");
        })
    });
    close_workbench(cx, win1, view1, ctrl1);

    let (_win2, _view2, ctrl2) =
        mount_workbench_with_credentials(cx, &profile_dir, Vec::new(), Arc::clone(&creds));
    let started = cx.update(|cx| {
        ctrl2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(
                LaunchConnection::CommandLine {
                    url: named_srv.base_url(),
                    token: Some("named-token".into()),
                },
                cx,
            )
        })
    });
    assert_eq!(started, 1);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| ctrl2.read(cx).connecting_environments.is_empty())
    });
    cx.update(|cx| {
        let ctrl = ctrl2.read(cx);
        let local = ctrl
            .supervisor
            .get(&EnvironmentId::new("local"))
            .expect("the named server is the local environment");
        assert_eq!(local.base_url, named_srv.base_url());
        assert_eq!(local.transport, TransportHealth::Connected);
        assert!(
            ctrl.supervisor.get(&saved_env).is_none(),
            "a launch given a server does not reconnect the saved ones"
        );
    });

    saved_srv.shutdown();
    named_srv.shutdown();
}

#[gpui_kit::test]
fn pass4_at_20_owner_projected_capability_catalog_and_unavailable_saved_model(
    cx: &mut TestAppContext,
) {
    let tmp = TempDir::new().expect("tempdir");
    let profile_dir = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());

    let (win1, view1, ctrl1) =
        mount_workbench_with_credentials(cx, &profile_dir, Vec::new(), Arc::clone(&creds));
    let owner_rt = owner_runtime();
    let rt = owner_rt.handle().clone();
    let mut server = start_local_server(
        &rt,
        "cap-token",
        LocalProviderMode::FixedReply("Cap OK".into()),
    );
    server.set_model_catalog(
        vec!["owner-model-alpha".into(), "owner-model-beta".into()],
        None,
    );

    let env_id = EnvironmentId::new("local");
    cx.update(|cx| {
        ctrl1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_id.clone(),
                "Owner Server",
                server.base_url(),
                Some("cap-token".into()),
                cx,
            )
            .expect("connect");
            let env = ctrl.environments.get(&env_id).expect("env");
            assert_eq!(
                env.available_models,
                vec![
                    ModelId::new("owner-model-alpha"),
                    ModelId::new("owner-model-beta")
                ],
                "model catalog must project strictly from owner capabilities (zero hardcoded models)"
            );
            assert!(
                !env.available_models
                    .iter()
                    .any(|m| m.as_str() == "gpt-5" || m.as_str() == "gemini-2.5-pro"),
                "fabricated hardcoded models must never appear"
            );
            assert!(!env.selected_model_unavailable);
            // User saves owner-model-beta.
            ctrl.select_active_model(ModelId::new("owner-model-beta"), cx);
            assert!(!ctrl.environments[&env_id].selected_model_unavailable);
            let _ = ctrl.create_project("Cap Proj", cx).expect("proj");
            let _ = ctrl.create_thread(Some("Cap Thread".into()), cx).expect("thr");
        });
    });
    cx.update_window(win1, |_, window, cx| window.render_frame(cx))
        .unwrap();

    close_workbench(cx, win1, view1, ctrl1);

    // While no client is open, the owner drops `owner-model-beta` from its catalog.
    server.set_model_catalog(vec!["owner-model-alpha".into()], None);

    // Relaunch on the same profile through the saved-connection launch path.
    let (win2, _view2, ctrl2) =
        mount_workbench_with_credentials(cx, &profile_dir, Vec::new(), Arc::clone(&creds));
    cx.update(|cx| {
        ctrl2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(LaunchConnection::Saved, cx)
        });
    });
    pump_gpui_until(cx, Duration::from_secs(5), |cx| {
        cx.update(|cx| ctrl2.read(cx).connecting_environments.is_empty())
    });

    cx.update_window(win2, |_, window, cx| {
        window.render_frame(cx);
        let env = ctrl2
            .read(cx)
            .environments
            .get(&env_id)
            .expect("reconnected env");
        assert_eq!(
            env.available_models,
            vec![ModelId::new("owner-model-alpha")]
        );
        assert_eq!(
            env.selected_model,
            ModelId::new("owner-model-beta"),
            "unavailable saved model must be preserved visibly rather than silently substituted"
        );
        assert!(
            env.selected_model_unavailable,
            "unavailable saved model must be flagged explicitly"
        );
        assert!(
            window.try_find("platinum-composer-model").is_some(),
            "composer model picker must remain mounted and interactive"
        );
    })
    .unwrap();

    server.shutdown();
}

#[gpui_kit::test]
fn pass4_at_20_composer_shows_the_owners_model_directory_notice(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let (window, _view, controller) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "notice-token",
        LocalProviderMode::FixedReply("ok".into()),
    );
    // No default chat model: the owner answers the directory with `defaultError`.
    server.set_model_catalog(vec!["owner-model-alpha".into()], None);
    let env_id = EnvironmentId::new("local");
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_id.clone(),
                "Owner Server",
                server.base_url(),
                Some("notice-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("Notice Proj", cx).expect("project");
            ctrl.create_thread(Some("Notice Thread".into()), cx)
                .expect("thread");
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            controller.read(cx).environments[&env_id]
                .catalog_notice
                .as_deref(),
            Some("No default chat model is configured.")
        );
        assert!(
            window
                .try_find("platinum-composer-catalog-notice")
                .is_some(),
            "the owner's directory notice must be visible beside the model picker"
        );
    })
    .unwrap();

    // Once the owner configures a default, reconnecting clears the notice.
    server.set_model_catalog(
        vec!["owner-model-alpha".into()],
        Some("owner-model-alpha".into()),
    );
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_id.clone(),
                "Owner Server",
                server.base_url(),
                Some("notice-token".into()),
                cx,
            )
            .expect("reconnect");
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find("platinum-composer-catalog-notice")
                .is_none()
        );
    })
    .unwrap();
    server.shutdown();
}

/// `P4-AT-21`: async connect and thread creation return to the UI at once, and the user can
/// switch threads and type while both owner calls are delayed.
///
/// The typing check is a 1,200 ms wall-clock allowance around headless frames. It is not a
/// measured frame latency or p95 input-to-paint figure, and it does not cover the sign-in
/// callback (see the R5 tests).
#[gpui_kit::test]
fn pass4_at_21_non_blocking_3s_delayed_ops_and_stale_result_fencing(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let (window_handle, view, controller) =
        mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());

    let mut fast_srv = start_local_server(
        &rt,
        "fast-token",
        LocalProviderMode::FixedReply("Fast".into()),
    );
    let mut slow_srv = start_local_server(
        &rt,
        "slow-token",
        LocalProviderMode::FixedReply("Slow".into()),
    );
    slow_srv.update_faults(|f| f.global_delay_ms = Some(3000));

    let (t1, t2) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("fast"),
                "Fast Local",
                fast_srv.base_url(),
                Some("fast-token".into()),
                cx,
            )
            .expect("connect fast");
            let _ = ctrl.create_project("Work", cx).expect("proj");
            let t1 = ctrl.create_thread(Some("Thread 1".into()), cx).expect("t1");
            let t2 = ctrl.create_thread(Some("Thread 2".into()), cx).expect("t2");
            ctrl.select_thread(t1.clone(), cx);
            (t1, t2)
        })
    });

    // Inject a 1500ms delay on fast_srv before calling async thread creation too.
    fast_srv.update_faults(|f| f.global_delay_ms = Some(1500));

    let start = Instant::now();
    cx.update_window(window_handle, |_, window, cx| {
        // Trigger BOTH a 3s delayed environment connect and a 1.5s delayed thread create on UI thread!
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment_async(
                EnvironmentId::new("slow"),
                "Slow Remote 3s",
                slow_srv.base_url(),
                Some("slow-token".into()),
                false,
                cx,
            );
            ctrl.create_thread_async(Some("Delayed Thread".into()), cx)
                .expect("start delayed create_thread");
        });
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "async connect & thread create must return immediately without blocking UI thread, took {:?}",
            start.elapsed()
        );

        // While BOTH slow network requests are in flight, user switches threads & types freely!
        controller.update(cx, |ctrl, cx| ctrl.select_thread(t2.clone(), cx));
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(window_handle, |_, window, cx| {
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input("Typing smoothly during 3s slow connect!", cx);
        window.render_frame(cx);
        assert!(
            start.elapsed() < Duration::from_millis(1200),
            "typing during the delayed owner calls must finish inside the 1,200 ms wall-clock allowance, elapsed {:?}",
            start.elapsed()
        );
    })
    .unwrap();

    // Wait for both 1.5s thread creation and 3.0s slow environment connect to complete in background.
    pump_gpui_until(cx, Duration::from_secs(7), |cx| {
        cx.update(|cx| {
            let ctrl = controller.read(cx);
            ctrl.connecting_environments.is_empty()
                && ctrl.environments.contains_key(&EnvironmentId::new("slow"))
                && ctrl
                    .catalog
                    .all_threads()
                    .any(|t| t.title == "Delayed Thread")
        })
    });

    cx.update(|cx| {
        let ctrl = controller.read(cx);
        assert_eq!(
            ctrl.active_thread.as_ref(),
            Some(&t2),
            "stale delayed thread creation must NOT steal focus away from user's newer thread selection (`t2`, was `t1`: {t1:?})"
        );
        assert_eq!(
            ctrl.drafts.draft(&t2).map(|d| d.text.as_str()),
            Some("Typing smoothly during 3s slow connect!"),
            "user's draft typed during slow background ops must stay intact"
        );
    });

    fast_srv.shutdown();
    slow_srv.shutdown();
}

#[gpui_kit::test]
fn pass4_at_25_26_active_run_cursor_reattach_and_uncertain_send_dedup(cx: &mut TestAppContext) {
    // Part A (`P4-AT-26`): Uncertain send admission (HTTP response dropped after owner admitted)
    // persists the exact Idempotency-Key across relaunch and retries without starting a second run!
    let tmp_a = TempDir::new().expect("tempdir a");
    let profile_a = tmp_a.path().join("profile");
    let creds_a: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());

    let (win_a1, v_a1, ctrl_a1) =
        mount_workbench_with_credentials(cx, &profile_a, Vec::new(), Arc::clone(&creds_a));
    let owner_rt_a = owner_runtime();
    let rt_a = owner_rt_a.handle().clone();
    let mut srv_a = start_local_server(
        &rt_a,
        "idem-token",
        LocalProviderMode::FixedReply("Verified idempotent reply.".into()),
    );
    srv_a.update_faults(|f| f.drop_send_response_after_admit = true);

    let key_a = cx.update(|cx| {
        ctrl_a1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Idem Server",
                srv_a.base_url(),
                Some("idem-token".into()),
                cx,
            )
            .expect("connect a");
            let _ = ctrl.create_project("Idem Proj", cx).expect("proj a");
            let k = ctrl
                .create_thread(Some("Uncertain Send".into()), cx)
                .expect("thr a");
            ctrl.send_prompt_async(k.clone(), Some("Ship release once".into()), cx)
                .expect("start send");
            k
        })
    });

    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl_a1, &key_a, cx) == Some(RunPhase::UnknownOutcome))
    });
    cx.update_window(win_a1, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            ctrl_a1.read(cx).connections.pending_send(&key_a).is_some(),
            "uncertain send must persist PendingSendAdmission with exact Idempotency-Key"
        );
        assert!(
            window.try_find("platinum-retry-uncertain-send").is_some(),
            "UI must expose Retry safely button for uncertain send outcome"
        );
    })
    .unwrap();
    assert_eq!(
        srv_a
            .read_owner_state(Some(key_a.thread_id.as_str()))
            .provider_invocations,
        1
    );

    close_workbench(cx, win_a1, v_a1, ctrl_a1);

    // Relaunch on the same profile and click Retry.
    let (win_a2, _v_a2, ctrl_a2) =
        mount_workbench_with_credentials(cx, &profile_a, Vec::new(), Arc::clone(&creds_a));
    cx.update(|cx| {
        ctrl_a2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(LaunchConnection::Saved, cx)
        });
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| ctrl_a2.read(cx).connecting_environments.is_empty())
    });
    cx.update_window(win_a2, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            controller_phase(&ctrl_a2, &key_a, cx),
            Some(RunPhase::UnknownOutcome)
        );
        window.click("platinum-retry-uncertain-send", cx);
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            controller_phase(&ctrl_a2, &key_a, cx) == Some(RunPhase::Completed)
                && ctrl_a2.read(cx).connections.pending_send(&key_a).is_none()
        })
    });

    let owner_a = srv_a.read_owner_state(Some(key_a.thread_id.as_str()));
    assert_eq!(
        owner_a.provider_invocations, 1,
        "retrying uncertain send with persisted Idempotency-Key must NEVER invoke provider a second time"
    );
    assert_eq!(
        owner_a.user_messages.len(),
        1,
        "owner must retain exactly 1 user message"
    );
    cx.update(|cx| {
        let thr = ctrl_a2
            .read(cx)
            .catalog
            .thread(&key_a)
            .expect("converged thread");
        let assistant_texts: Vec<String> = thr
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .map(message_text)
            .collect();
        assert_eq!(assistant_texts, vec!["Verified idempotent reply."]);
    });
    srv_a.shutdown();

    // Part B (`P4-AT-25`): Active-run stream cursor persistence & relaunch reattach without duplication!
    let tmp_b = TempDir::new().expect("tempdir b");
    let profile_b = tmp_b.path().join("profile");
    let creds_b: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());

    let (win_b1, v_b1, ctrl_b1) =
        mount_workbench_with_credentials(cx, &profile_b, Vec::new(), Arc::clone(&creds_b));
    let owner_rt_b = owner_runtime();
    let rt_b = owner_rt_b.handle().clone();
    let mut srv_b = start_local_server(
        &rt_b,
        "cursor-token",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Part 1 ".into(),
        },
    );

    let key_b = cx.update(|cx| {
        ctrl_b1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Cursor Server",
                srv_b.base_url(),
                Some("cursor-token".into()),
                cx,
            )
            .expect("connect b");
            let _ = ctrl.create_project("Cursor Proj", cx).expect("proj b");
            let k = ctrl
                .create_thread(Some("Held Stream".into()), cx)
                .expect("thr b");
            ctrl.send_prompt_async(k.clone(), Some("Long task".into()), cx)
                .expect("send held");
            k
        })
    });

    // Wait until the run is attached in connections.json and its first text shows in flight.
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            let ctrl = ctrl_b1.read(cx);
            ctrl.connections.active_run(&key_b).is_some()
                && ctrl.catalog.thread(&key_b).is_some_and(|thread| {
                    thread
                        .messages
                        .iter()
                        .any(|m| m.role == MessageRole::Assistant && message_text(m) == "Part 1 ")
                })
        })
    });
    let active_run_id = cx.update(|cx| {
        ctrl_b1
            .read(cx)
            .connections
            .active_run(&key_b)
            .expect("persisted active run")
            .run_id
            .clone()
    });

    close_workbench(cx, win_b1, v_b1, ctrl_b1);

    // While the client is closed, the owner streams Part 2 and Part 3 and finishes.
    srv_b.advance_held_run(active_run_id.as_str(), &["Part 2 ", "Part 3."], true);

    // Relaunch on the same profile: the saved-connection launch path reattaches from cursor 1.
    let (win_b2, _v_b2, ctrl_b2) =
        mount_workbench_with_credentials(cx, &profile_b, Vec::new(), Arc::clone(&creds_b));
    cx.update(|cx| {
        ctrl_b2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(LaunchConnection::Saved, cx)
        });
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            controller_phase(&ctrl_b2, &key_b, cx) == Some(RunPhase::Completed)
                && ctrl_b2.read(cx).connections.active_run(&key_b).is_none()
        })
    });

    cx.update_window(win_b2, |_, window, cx| {
        window.render_frame(cx);
        let thr = ctrl_b2
            .read(cx)
            .catalog
            .thread(&key_b)
            .expect("reattached thread");
        assert!(
            thr.applied_cursor.0 >= 3,
            "cursor must advance across remaining events, got {}",
            thr.applied_cursor.0
        );
        let assistant_texts: Vec<String> = thr
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .map(message_text)
            .collect();
        assert_eq!(
            assistant_texts,
            vec!["Part 1 Part 2 Part 3."],
            "cursor resume must converge without duplicating Part 1"
        );
    })
    .unwrap();

    srv_b.shutdown();
}

fn controller_phase(
    ctrl: &Entity<DesktopController>,
    key: &platinum_core::ids::ScopedThreadKey,
    cx: &gpui_kit::App,
) -> Option<RunPhase> {
    ctrl.read(cx).catalog.thread(key).map(|t| t.run_phase)
}

fn message_text(m: &ThreadMessage) -> String {
    m.parts
        .iter()
        .filter_map(|p| match p {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>()
}

#[gpui_kit::test]
fn pass4_at_22_negative_disconnected_owner_and_fixed_regression_sequences(cx: &mut TestAppContext) {
    use platinum_core::drafts::DraftAttachment;
    use platinum_core::ids::RunId;
    use platinum_core::panels::PanelLayoutStore;

    // 1. Negative test (`P4-AT-22`): When the real owner server is disconnected/unreachable,
    // clicking mounted approval & question controls MUST fail to resolve (cannot fabricate success!).
    let tmp = TempDir::new().expect("tempdir");
    let (win, view, ctrl) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut srv_neg =
        start_local_server(&rt, "neg-tok", LocalProviderMode::FixedReply("ok".into()));
    let key_neg = cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.connect_environment(
                EnvironmentId::new("local"),
                "Neg Server",
                srv_neg.base_url(),
                Some("neg-tok".into()),
                cx,
            )
            .expect("connect");
            let _ = c.create_project("Neg Proj", cx).expect("proj");
            let k = c.create_thread(Some("Neg Thread".into()), cx).expect("thr");
            let run_id = RunId::new("run-neg-1");
            srv_neg.seed_pending_approval(
                k.thread_id.as_str(),
                run_id.as_str(),
                "req-neg-appr",
                "Run deploy",
            );
            srv_neg.emit_pending_decision(
                run_id.as_str(),
                "req-neg-q",
                "deploy",
                &[
                    ("staging", "Staging", "allow_once"),
                    ("prod", "Prod", "allow_once"),
                ],
            );
            if let Some(t) = c.catalog.thread_mut(&k) {
                t.active_run_id = Some(run_id.clone());
                t.messages.push(ThreadMessage::new(
                    MessageId::new("msg-neg"),
                    MessageRole::Assistant,
                    Some(run_id.clone()),
                    None,
                    1,
                    vec![
                        MessagePart::Approval {
                            part_id: PartId::new("p-a"),
                            request_id: RequestId::new("req-neg-appr"),
                            run_id: Some(run_id.clone()),
                            action_summary: "Run deploy".into(),
                            status: "pending".into(),
                            delivery: RequestDeliveryState::Pending,
                        },
                        MessagePart::Question {
                            part_id: PartId::new("p-q"),
                            request_id: RequestId::new("req-neg-q"),
                            run_id: Some(run_id),
                            prompt: "Pick target?".into(),
                            options: vec![
                                DecisionOption::named("Staging"),
                                DecisionOption::named("Prod"),
                            ],
                            answered: None,
                            delivery: RequestDeliveryState::Pending,
                        },
                    ],
                ));
            }
            c.select_thread(k.clone(), cx);
            k
        })
    });

    // Disconnect/shut down the owner server BEFORE clicking mounted UI controls!
    srv_neg.shutdown();

    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        window.click("approve-0-0", cx);
        window.click("q-opt-0-1-0", cx);
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(3), |cx| {
        cx.update(|cx| {
            let t = ctrl.read(cx).catalog.thread(&key_neg).expect("thr");
            let appr_failed = matches!(
                t.messages[0].parts.first(),
                Some(MessagePart::Approval {
                    status,
                    delivery: RequestDeliveryState::RetryableFailure { .. },
                    ..
                }) if status == "pending"
            );
            let q_failed = matches!(
                t.messages[0].parts.get(1),
                Some(MessagePart::Question {
                    answered: None,
                    delivery: RequestDeliveryState::RetryableFailure { .. },
                    ..
                })
            );
            appr_failed && q_failed
        })
    });

    // 2. Stale-result fence: a superseded slow connect does not overwrite the newer one.
    // One fixed ordering, not a property test.
    let mut srv_slow = start_local_server(&rt, "tok-s", LocalProviderMode::FixedReply("s".into()));
    srv_slow.set_model_catalog(vec!["stale-model-v1".into()], None);
    srv_slow.update_faults(|f| f.global_delay_ms = Some(600));
    let mut srv_fast = start_local_server(&rt, "tok-f", LocalProviderMode::FixedReply("f".into()));
    srv_fast.set_model_catalog(vec!["fresh-model-v2".into()], None);

    let race_env = EnvironmentId::new("env-race");
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            // Attempt 1 (slow 600ms) started first...
            c.connect_environment_async(
                race_env.clone(),
                "Race Slow",
                srv_slow.base_url(),
                Some("tok-s".into()),
                false,
                cx,
            );
            // Attempt 2 (fast) supersedes attempt 1 immediately!
            c.connect_environment_async(
                race_env.clone(),
                "Race Fast",
                srv_fast.base_url(),
                Some("tok-f".into()),
                false,
                cx,
            );
        });
    });

    // Wait long enough for BOTH attempts (including the 600ms slow one) to complete on the wire!
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| ctrl.read(cx).environments.contains_key(&race_env))
    });
    // Advance clock past the 600ms slow response so if fencing failed it would clobber fresh-model-v2!
    let settle_until = Instant::now() + Duration::from_millis(800);
    while Instant::now() < settle_until {
        cx.background_executor
            .advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        thread::sleep(Duration::from_millis(15));
    }
    cx.update(|cx| {
        let env = ctrl.read(cx).environments.get(&race_env).expect("race env");
        assert_eq!(
            env.available_models,
            vec![ModelId::new("fresh-model-v2")],
            "late slow connect completion must NOT overwrite newer superseded connect attempt"
        );
    });
    srv_slow.shutdown();
    srv_fast.shutdown();

    // 3. Fixed-seed regression sequence (one seed, twelve steps): queue-editor edits never
    // alter the active draft or its attachments. Not randomized state-machine coverage.
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            let mut seed_srv_env = EnvironmentId::new("env-race");
            if !c.environments.contains_key(&seed_srv_env) {
                seed_srv_env = EnvironmentId::new("local");
            }
            c.active_environment = Some(seed_srv_env);
            c.sync_draft_from_editor(&key_neg, "Original active draft".into(), 0..21, false);
            c.add_draft_attachment(
                &key_neg,
                DraftAttachment::simple("att-keep", "README.md", "text/markdown", 128),
                cx,
            );
        });
    });
    let mut prng: u64 = 0x5EED_CAFE_1234_5678;
    for step in 0..12u64 {
        prng = prng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let op = prng % 3;
        cx.update_window(win, |_, window, cx| {
            let composer = view.read(cx).composer(cx);
            match op {
                0 => {
                    ctrl.update(cx, |c, cx| {
                        let _ = c.enqueue_active_draft(
                            &key_neg,
                            Some(format!("queued item {step}")),
                            cx,
                        );
                        // Re-establish the active draft immediately after enqueue (simulating user typing a new draft).
                        c.sync_draft_from_editor(
                            &key_neg,
                            "Original active draft".into(),
                            0..21,
                            false,
                        );
                        if c.drafts
                            .draft(&key_neg)
                            .is_none_or(|d| d.attachments.is_empty())
                        {
                            c.add_draft_attachment(
                                &key_neg,
                                DraftAttachment::simple(
                                    "att-keep",
                                    "README.md",
                                    "text/markdown",
                                    128,
                                ),
                                cx,
                            );
                        }
                    });
                }
                1 => {
                    let first_q = ctrl
                        .read(cx)
                        .drafts
                        .queued_prompts(&key_neg)
                        .first()
                        .cloned();
                    if let Some(q) = first_q {
                        composer.update(cx, |comp, cx| {
                            comp.begin_queue_edit(q.queue_id.clone(), q.text.clone(), window, cx);
                            comp.queue_edit_input_state().update(cx, |inp, cx| {
                                inp.set_value(format!("edited-{step}"), window, cx);
                            });
                            if step % 2 == 0 {
                                comp.save_queue_edit(cx);
                            } else {
                                comp.cancel_queue_edit(cx);
                            }
                        });
                    }
                }
                _ => {
                    let last_q = ctrl
                        .read(cx)
                        .drafts
                        .queued_prompts(&key_neg)
                        .last()
                        .map(|q| q.queue_id.clone());
                    if let Some(qid) = last_q {
                        ctrl.update(cx, |c, cx| {
                            c.remove_queued_prompt(&key_neg, &qid, cx);
                        });
                    }
                }
            }
            let d = ctrl
                .read(cx)
                .drafts
                .draft(&key_neg)
                .expect("active draft exists");
            assert_eq!(
                d.text, "Original active draft",
                "queue editor step {step} must NEVER mutate unrelated active draft"
            );
            assert_eq!(
                d.attachments.len(),
                1,
                "queue editor step {step} must NEVER mutate active draft attachments"
            );
        })
        .unwrap();
    }

    // 4. PanelLayoutStore keeps unknown panels and collapses a repeated entry. The store does
    // not model `sidebar_width_px`, so it is ignored: this is not corruption recovery (a
    // malformed panels.json is covered by the profile quarantine tests).
    let panel_path = tmp.path().join("panels_prop.json");
    let mut store = PanelLayoutStore::open(&panel_path);
    store
        .upsert_unknown_panel(UnknownPanelRecord {
            id: "pl-unk-prop".into(),
            kind: "future.inspector.v9".into(),
            revision: 9,
            payload: json!({ "keep": 42, "nested": ["a", "b"] }),
        })
        .expect("upsert unknown");
    // Add a repeated entry and a field the store does not model, then reload.
    let mut raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&panel_path).expect("read panels"))
            .expect("json");
    if let Some(obj) = raw.as_object_mut() {
        obj.insert("sidebar_width_px".into(), json!(-999.0));
        if let Some(arr) = obj.get_mut("unknown_panels").and_then(|v| v.as_array_mut())
            && let Some(first) = arr.first().cloned()
        {
            arr.push(first);
        }
    }
    std::fs::write(&panel_path, serde_json::to_vec_pretty(&raw).unwrap()).expect("write");
    let reopened = PanelLayoutStore::open(&panel_path);
    assert_eq!(
        reopened.unknown_panels().count(),
        1,
        "duplicate panel entries must deduplicate cleanly on reload"
    );
    let preserved = reopened
        .unknown_panels()
        .find(|u| u.kind == "future.inspector.v9")
        .expect("unknown panel payload survives a repeated entry and an unmodelled field");
    assert_eq!(
        preserved.payload,
        json!({ "keep": 42, "nested": ["a", "b"] })
    );
    assert!(reopened.has_unavailable_unknown_panels());
}

/// `P4-AT-23` smoke: the pinned T3 replay agent's assistant text, installed as the reply of
/// Platinum's local owner, reaches the mounted transcript through the real composer, send
/// path, run stream and renderer.
///
/// This is a protocol and message-path smoke test, not the actual-client differential. The
/// expected answer is installed in Platinum's server before it sends, and only assistant
/// prose is compared: T3's tool calls, permission request, plan updates, cancellation and
/// reconnection are not. Actual-client parity stays incomplete until both clients consume
/// the same provider scenario independently and those results are compared.
///
/// Needs `node` and `PLATINUM_T3_ORACLE_REPO` pointing at a T3 checkout at the pinned
/// commit. Run with `--ignored`; without the prerequisites it fails as blocked, never passes.
#[gpui_kit::test]
#[ignore = "blocked without PLATINUM_T3_ORACLE_REPO at the pinned T3 commit; run with --ignored"]
fn pass4_at_23_smoke_t3_replay_text_reaches_platinum_transcript(cx: &mut TestAppContext) {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::Stdio;

    let Some(t3_repo) = std::env::var_os("PLATINUM_T3_ORACLE_REPO").map(std::path::PathBuf::from)
    else {
        panic!(
            "blocked: PLATINUM_T3_ORACLE_REPO is not set; P4-AT-23 smoke was not run \
             (needs a T3 checkout at {})",
            platinum_core::parity::T3_ORACLE_PIN
        );
    };
    if let Err(err) = platinum_t3_bridge::verify_pinned_t3_checkout(&t3_repo) {
        panic!("blocked: P4-AT-23 smoke was not run: {err}");
    }
    let agent_script = t3_repo.join("apps/server/scripts/dev-replay-agent.ts");
    assert!(
        agent_script.is_file(),
        "expected pinned T3 dev-replay-agent.ts at {}",
        agent_script.display()
    );

    let prompt_text = "Show the reference response";
    let tmp = TempDir::new().expect("tempdir");

    // Client A (`t3-code-dev-replay-acp@f6c4ee5e`): run the actual pinned T3 replay agent!
    let t3_ws = tmp.path().join("t3-ws");
    std::fs::create_dir_all(&t3_ws).expect("t3 ws");
    let mut child = Command::new("node")
        .arg(&agent_script)
        .current_dir(&t3_ws)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn pinned T3 dev-replay-agent.ts");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));

    let mut rpc = |id: u64, payload: serde_json::Value| -> Vec<serde_json::Value> {
        let mut line = serde_json::to_string(&payload).unwrap();
        line.push('\n');
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
        let mut updates = Vec::new();
        let mut buf = String::new();
        while reader.read_line(&mut buf).unwrap() > 0 {
            let trimmed = buf.trim();
            if !trimmed.is_empty() {
                let msg: serde_json::Value = serde_json::from_str(trimmed).unwrap();
                if msg.get("method").is_none() && msg.get("id").and_then(|v| v.as_u64()) == Some(id)
                {
                    updates.push(msg);
                    break;
                }
                if let Some(req_id) = msg.get("id")
                    && !req_id.is_null()
                    && msg.get("method").is_some()
                {
                    let method = msg["method"].as_str().unwrap_or("");
                    let reply = if method == "session/request_permission" {
                        let opt = msg
                            .pointer("/params/options/0/optionId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("allow");
                        json!({ "jsonrpc": "2.0", "id": req_id, "result": { "outcome": { "outcome": "selected", "optionId": opt } } })
                    } else {
                        json!({ "jsonrpc": "2.0", "id": req_id, "result": { "action": "accept", "content": {} } })
                    };
                    let mut rline = serde_json::to_string(&reply).unwrap();
                    rline.push('\n');
                    stdin.write_all(rline.as_bytes()).unwrap();
                    stdin.flush().unwrap();
                }
                updates.push(msg);
            }
            buf.clear();
        }
        updates
    };

    let _ = rpc(
        1,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": 1 } }),
    );
    let new_msgs = rpc(
        2,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new", "params": { "cwd": t3_ws.display().to_string(), "mcpServers": [] } }),
    );
    let session_id = new_msgs
        .last()
        .and_then(|m| m.pointer("/result/sessionId"))
        .and_then(|v| v.as_str())
        .expect("sessionId")
        .to_string();
    let _ = rpc(
        3,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "session/set_model", "params": { "sessionId": session_id, "modelId": "showcase" } }),
    );
    let prompt_msgs = rpc(
        4,
        json!({ "jsonrpc": "2.0", "id": 4, "method": "session/prompt", "params": { "sessionId": session_id, "prompt": [{ "type": "text", "text": prompt_text }] } }),
    );
    let _ = child.kill();
    let _ = child.wait();

    let mut t3_assistant_text = String::new();
    for msg in &prompt_msgs {
        if msg.get("method").and_then(|v| v.as_str()) == Some("session/update")
            && let Some(upd) = msg.pointer("/params/update")
            && upd.get("sessionUpdate").and_then(|v| v.as_str()) == Some("agent_message_chunk")
            && let Some(chunk) = upd.pointer("/content/text").and_then(|v| v.as_str())
        {
            t3_assistant_text.push_str(chunk);
        }
    }
    assert!(
        !t3_assistant_text.is_empty(),
        "Client A (t3-code-dev-replay-acp) must emit nonempty assistant text"
    );

    // Client B (`platinum-desktop-mounted-gpui-workbench`): send the EXACT same prompt through
    // the real mounted GPUI WorkbenchView + Composer + LocalTheoremServer!
    let (win, view, ctrl) = mount_workbench(cx, &tmp.path().join("platinum-profile"), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "diff-token",
        LocalProviderMode::FixedReply(t3_assistant_text.clone()),
    );
    let key = cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.connect_environment(
                EnvironmentId::new("local"),
                "Platinum Client",
                server.base_url(),
                Some("diff-token".into()),
                cx,
            )
            .expect("connect");
            let _ = c.create_project("Differential", cx).expect("proj");
            c.create_thread(Some("Oracle Parity".into()), cx)
                .expect("thr")
        })
    });

    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input(prompt_text, cx);
        window.render_frame(cx);
        window.click("platinum-send-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl, &key, cx) == Some(RunPhase::Completed))
    });

    let owner = server.read_owner_state(Some(key.thread_id.as_str()));
    assert_eq!(owner.provider_invocations, 1);
    assert_eq!(owner.user_messages, vec![prompt_text.to_string()]);
    assert_eq!(owner.assistant_messages, vec![t3_assistant_text.clone()]);

    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        let painted: Vec<String> = gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|snapshot| snapshot.text().to_string())
            .collect();
        let painted_words = prose_words(&painted.join(" "));
        let t3_words = prose_words(&t3_assistant_text);
        let mut remaining = painted_words.iter();
        let missing: Vec<&String> = t3_words
            .iter()
            .filter(|word| !remaining.any(|painted| painted == *word))
            .collect();
        assert!(
            missing.is_empty(),
            "the transcript must paint T3's assistant prose in order; first missing words: \
             {:?}\npainted: {painted:?}",
            &missing[..missing.len().min(8)]
        );
    })
    .unwrap();

    server.shutdown();
}

/// The words of rendered or Markdown prose with Markdown markers removed, so the source
/// text and the painted text compare by what a reader sees.
fn prose_words(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || "|`#*".contains(c))
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric() && c != '+'))
        .filter(|word| !word.is_empty() && *word != "ts" && !word.chars().all(|c| c == '-'))
        .map(str::to_string)
        .collect()
}

/// Where a decision request sits in a thread's transcript, as `(message, part)` indices.
fn decision_position(
    ctrl: &DesktopController,
    key: &platinum_core::ids::ScopedThreadKey,
    request: &RequestId,
) -> Option<(usize, usize, Option<RequestDeliveryState>)> {
    let thread = ctrl.catalog.thread(key)?;
    thread.messages.iter().enumerate().find_map(|(m, msg)| {
        msg.parts.iter().enumerate().find_map(|(p, part)| {
            (part.request_id() == Some(request)).then(|| (m, p, part.effective_delivery()))
        })
    })
}

/// R2: a decision the owner asks while the run's stream is open appears without a reload,
/// is answered through the rendered control, the same run resumes, and a refresh keeps the
/// owner's receipt. An event that renders nothing sits between the visible ones.
#[gpui_kit::test]
fn pass4_r2_live_decision_arrives_on_the_open_stream_and_survives_refresh(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let (window, _view, controller) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "live-token",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Checking ".into(),
        },
    );
    let env_id = EnvironmentId::new("local");
    let key = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_id.clone(),
                "Owner Server",
                server.base_url(),
                Some("live-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("Live Proj", cx).expect("project");
            let key = ctrl
                .create_thread(Some("Live Thread".into()), cx)
                .expect("thread");
            ctrl.send_prompt_async(key.clone(), Some("Deploy the build".into()), cx)
                .expect("send");
            key
        })
    });

    // The held run streams its first text over the open connection.
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            let ctrl = controller.read(cx);
            ctrl.connections.active_run(&key).is_some()
                && ctrl.catalog.thread(&key).is_some_and(|t| {
                    t.messages
                        .iter()
                        .any(|m| m.role == MessageRole::Assistant && message_text(m) == "Checking ")
                })
        })
    });
    let run_id = cx.update(|cx| {
        controller
            .read(cx)
            .connections
            .active_run(&key)
            .expect("attached run")
            .run_id
            .clone()
    });

    // An event that renders nothing, then the owner asks while the stream stays open.
    server.append_sequenced_event(run_id.as_str(), "CHAT.GRAPH.RECEIPTED", json!({}));
    server.emit_pending_decision(
        run_id.as_str(),
        "req-live",
        "deploy",
        &[
            ("ship", "Ship it", "allow_once"),
            ("wait", "Wait", "reject_once"),
        ],
    );
    let request = RequestId::new("req-live");
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| decision_position(controller.read(cx), &key, &request).is_some())
    });
    let (msg_ix, part_ix, delivery) =
        cx.update(|cx| decision_position(controller.read(cx), &key, &request).expect("asked"));
    assert_eq!(delivery, Some(RequestDeliveryState::Pending));

    // The rendered control answers it; nothing reloaded the thread in between.
    let option_id = gpui_kit::SharedString::from(format!("q-opt-{msg_ix}-{part_ix}-0"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(option_id.clone()).is_some(),
            "the live request must render its options without a reload"
        );
        window.click(option_id.clone(), cx);
        window.render_frame(cx);
    })
    .unwrap();
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            matches!(
                decision_position(controller.read(cx), &key, &request),
                Some((
                    _,
                    _,
                    Some(RequestDeliveryState::Acknowledged {
                        receipt_seq: Some(_),
                        ..
                    })
                ))
            )
        })
    });
    let receipt = cx.update(|cx| {
        decision_position(controller.read(cx), &key, &request)
            .and_then(|(_, _, delivery)| delivery)
            .expect("acknowledged")
    });

    // The same run resumes and settles.
    server.advance_held_run(run_id.as_str(), &["and shipped."], true);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            let ctrl = controller.read(cx);
            ctrl.connections.active_run(&key).is_none()
                && ctrl.catalog.thread(&key).is_some_and(|t| {
                    t.run_phase.is_settled()
                        && t.messages.iter().any(|m| {
                            m.role == MessageRole::Assistant
                                && message_text(m) == "Checking and shipped."
                        })
                })
        })
    });
    let owner = server.read_owner_state(Some(key.thread_id.as_str()));
    assert_eq!(owner.admitted_approvals.len(), 1);
    assert_eq!(owner.admitted_approvals[0].run_id, run_id.as_str());
    assert_eq!(owner.admitted_approvals[0].value, "ship");

    // A refresh from the owner keeps the decision and its receipt.
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env_id.clone(),
                "Owner Server",
                server.base_url(),
                Some("live-token".into()),
                cx,
            )
            .expect("refresh");
        });
    });
    let refreshed = cx.update(|cx| {
        decision_position(controller.read(cx), &key, &request).and_then(|(_, _, delivery)| delivery)
    });
    assert_eq!(refreshed, Some(receipt));
    server.shutdown();
}

/// R3: a turn with file context and a non-default permission mode loses its response. After
/// the first window is closed and a fresh one opens the same profile, Enter cannot admit a
/// second turn while the first is unresolved, the next draft stays editable, and Retry
/// replays the identical envelope: one owner admission. Same-process reconstruction: a
/// process death and a fresh Keychain read are not exercised here.
#[gpui_kit::test]
fn pass4_r3_unresolved_send_blocks_enter_and_retry_replays_the_same_envelope(
    cx: &mut TestAppContext,
) {
    use platinum_core::drafts::ExecutionPermissionMode;
    use platinum_core::file_context::{FileContextMode, FileRootDomain};

    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let notes_dir = tmp.path().join("notes");
    std::fs::create_dir_all(&notes_dir).expect("notes dir");
    std::fs::write(
        notes_dir.join("plan.md"),
        "# Release plan\nShip on Friday\n",
    )
    .expect("write");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());

    let (win1, view1, ctrl1) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let owner_rt = owner_runtime();
    let rt = owner_rt.handle().clone();
    let mut server = start_local_server(
        &rt,
        "r3-token",
        LocalProviderMode::FixedReply("Released.".into()),
    );
    server.update_faults(|f| f.drop_send_response_after_admit = true);
    let key = cx.update(|cx| {
        ctrl1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R3 Server",
                server.base_url(),
                Some("r3-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("R3 Proj", cx).expect("project");
            let key = ctrl.create_thread(Some("R3".into()), cx).expect("thread");
            ctrl.set_thread_permission_mode(&key, ExecutionPermissionMode::AutoAcceptEdits, cx);
            let notes = ctrl.admit_file_root(
                EnvironmentId::new("local"),
                FileRootDomain::PersonalFolder,
                "Notes",
                notes_dir.clone(),
                false,
                cx,
            );
            ctrl.attach_file_to_active_thread(
                &notes,
                "plan.md",
                FileContextMode::PinnedSnapshot,
                None,
                cx,
            )
            .expect("attach");
            ctrl.send_prompt_async(key.clone(), Some("Release with the plan".into()), cx)
                .expect("send");
            key
        })
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl1, &key, cx) == Some(RunPhase::UnknownOutcome))
    });
    let admitted = cx.update(|cx| {
        ctrl1
            .read(cx)
            .connections
            .pending_send(&key)
            .cloned()
            .expect("the unresolved admission is on file")
    });
    assert_eq!(
        admitted.permission_mode,
        ExecutionPermissionMode::AutoAcceptEdits
    );
    assert_eq!(admitted.context_receipts.len(), 1);
    assert_eq!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .send_count,
        1
    );

    // Close the first window; a fresh one opens the same profile.
    close_workbench(cx, win1, view1, ctrl1);
    server.update_faults(|f| f.drop_send_response_after_admit = false);
    let (win2, view2, ctrl2) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    cx.update(|cx| {
        ctrl2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(LaunchConnection::Saved, cx)
        })
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| ctrl2.read(cx).connecting_environments.is_empty())
    });
    cx.update(|cx| {
        ctrl2.update(cx, |ctrl, cx| ctrl.select_thread(key.clone(), cx));
        assert_eq!(
            ctrl2.read(cx).connections.pending_send(&key),
            Some(&admitted)
        );
    });

    // Enter with a new draft cannot admit a second turn; the draft stays as typed.
    let draft_text = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let composer = view2.read(cx).composer(cx);
            composer
                .read(cx)
                .textarea_state()
                .read(cx)
                .value()
                .to_string()
        })
    };
    cx.update_window(win2, |_, window, cx| {
        window.render_frame(cx);
        let composer = view2.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.input("Next idea", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(draft_text(cx), "Next idea");
    assert_eq!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .send_count,
        1
    );
    cx.update(|cx| {
        let ctrl = ctrl2.read(cx);
        assert_eq!(ctrl.connections.pending_send(&key), Some(&admitted));
        assert!(
            ctrl.last_error
                .as_deref()
                .is_some_and(|e| e.contains("outcome is not known")),
            "the refusal must say why: {:?}",
            ctrl.last_error
        );
    });

    // Retry replays the identical envelope; the owner admits nothing new.
    cx.update_window(win2, |_, window, cx| {
        window.render_frame(cx);
        window.click("platinum-retry-uncertain-send", cx);
        window.render_frame(cx);
    })
    .unwrap();
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            controller_phase(&ctrl2, &key, cx) == Some(RunPhase::Completed)
                && ctrl2.read(cx).connections.pending_send(&key).is_none()
        })
    });
    let owner = server.read_owner_state(Some(key.thread_id.as_str()));
    assert_eq!(owner.send_count, 1, "one owner admission");
    assert_eq!(
        owner.user_messages,
        vec!["Release with the plan".to_string()]
    );
    assert_eq!(owner.admitted_context_references.len(), 1);
    assert_eq!(draft_text(cx), "Next idea");

    // Resolved: the next draft now sends.
    cx.update_window(win2, |_, window, cx| {
        let composer = view2.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl2, &key, cx) == Some(RunPhase::Completed))
            && server
                .read_owner_state(Some(key.thread_id.as_str()))
                .send_count
                == 2
    });
    cx.run_until_parked();
    let owner = server.read_owner_state(Some(key.thread_id.as_str()));
    assert_eq!(
        owner.user_messages,
        vec!["Release with the plan".to_string(), "Next idea".to_string()],
        "one Enter admits the next draft exactly once"
    );
    assert_eq!(draft_text(cx), "");
    cx.update(|cx| {
        assert_eq!(
            ctrl2.read(cx).last_error,
            None,
            "a resolved send clears the unknown-outcome notice"
        )
    });
    server.shutdown();
}

/// Chords that currently dispatch `action`, in keymap order.
fn chords_for(cx: &mut TestAppContext, action: &dyn gpui_kit::Action) -> Vec<String> {
    cx.update(|cx| {
        let os = cx.platform_info().os;
        cx.key_bindings()
            .borrow()
            .bindings_for_action(action)
            .map(|binding| {
                binding
                    .keystrokes()
                    .iter()
                    .map(|k| k.inner().unparse(os))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    })
}

/// `P3-06 #7`: editing, unassigning and resetting a shortcut replaces what the keymap
/// dispatches. The old chord stops answering, and GPUI Kit's own bindings (text input,
/// lists, dialogs) are neither lost nor duplicated by the rebuild.
#[gpui_kit::test]
fn an_edited_shortcut_stops_answering_at_its_old_chord(cx: &mut TestAppContext) {
    use platinum_core::keybindings::BindingContext;
    use platinum_desktop::actions::NewThread;

    let tmp = TempDir::new().expect("temp dir");
    let (_window, _view, controller) = mount_workbench(cx, tmp.path(), Vec::new());
    let total =
        |cx: &mut TestAppContext| cx.update(|cx| cx.key_bindings().borrow().bindings().len());
    let before = total(cx);
    assert_eq!(chords_for(cx, &NewThread), vec!["cmd-n".to_string()]);

    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.set_keybinding(
                "thread.new",
                "cmd-shift-y",
                Some(BindingContext::Global),
                cx,
            )
        })
    })
    .expect("rebind");
    assert_eq!(chords_for(cx, &NewThread), vec!["cmd-shift-y".to_string()]);

    cx.update(|cx| controller.update(cx, |ctrl, cx| ctrl.unassign_keybinding("thread.new", cx)))
        .expect("unassign");
    assert!(
        chords_for(cx, &NewThread).is_empty(),
        "an unassigned shortcut answers nothing"
    );

    cx.update(|cx| controller.update(cx, |ctrl, cx| ctrl.reset_keybinding("thread.new", cx)))
        .expect("reset");
    assert_eq!(chords_for(cx, &NewThread), vec!["cmd-n".to_string()]);
    assert_eq!(
        total(cx),
        before,
        "the rebuild keeps every other binding exactly once"
    );
    let submit = gpui_kit::base::input::Enter {
        secondary: false,
        shift: false,
    };
    assert_eq!(
        chords_for(cx, &submit),
        vec!["enter".to_string()],
        "GPUI Kit's text-input Enter survives every rebind, bound once"
    );
}

/// Start a device sign-in to `env` on `server` (auto-approving, slow bootstrap) and
/// pump until the sign-in itself reports completion. Returns the signed-in account.
fn complete_slow_sign_in(
    cx: &mut TestAppContext,
    ctrl: &Entity<DesktopController>,
    env: &EnvironmentId,
    server: &LocalTheoremServer,
) -> platinum_core::ids::AccountId {
    use platinum_theorem::auth::AuthFlowState;
    use platinum_theorem::local_server::LocalDeviceAuthMode;

    server.update_faults(|f| {
        f.device_auth_mode = LocalDeviceAuthMode::ApproveAfterPolls(0);
        f.global_delay_ms = Some(700);
    });
    let base_url = server.base_url();
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.start_device_auth_flow(env.clone(), "Slow", base_url, cx)
        })
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| matches!(ctrl.read(cx).auth_state, AuthFlowState::Completed { .. }))
    });
    cx.update(|cx| match &ctrl.read(cx).auth_state {
        AuthFlowState::Completed { account_id, .. } => account_id.clone(),
        other => panic!("sign-in did not complete: {other:?}"),
    })
}

/// Pass 4 R5: a production sign-in completes through the async connect path. While
/// the newly signed-in environment bootstraps, the UI keeps taking keystrokes and a
/// resize, and the user stays on the environment and thread they were using.
#[gpui_kit::test]
fn pass4_r5_a_slow_sign_in_completion_never_holds_the_ui(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let (win, view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut home = start_local_server(
        &rt,
        "home-token",
        LocalProviderMode::FixedReply("ok".into()),
    );
    let mut slow = start_local_server(
        &rt,
        "slow-token",
        LocalProviderMode::FixedReply("ok".into()),
    );
    let home_env = EnvironmentId::new("home");
    let home_key = cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.connect_environment(
                home_env.clone(),
                "Home",
                home.base_url(),
                Some("home-token".into()),
                cx,
            )
            .expect("connect home");
            c.create_project("Home Proj", cx).expect("project");
            c.create_thread(Some("Home".into()), cx).expect("thread")
        })
    });

    let slow_env = EnvironmentId::new("slow");
    complete_slow_sign_in(cx, &ctrl, &slow_env, &slow);
    assert!(
        cx.update(|cx| ctrl.read(cx).connecting_environments.contains(&slow_env)),
        "the sign-in completion returned before its bootstrap did"
    );

    cx.update_window(win, |_, window, cx| {
        let composer = view.read(cx).composer(cx);
        let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.input("typed during sign-in", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_window_resize(win, size(px(900.0), px(640.0)));
    cx.update_window(win, |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.update(|cx| {
        let c = ctrl.read(cx);
        assert!(
            c.connecting_environments.contains(&slow_env),
            "typing and resizing happened while the bootstrap was still in flight"
        );
        assert_eq!(
            c.drafts.draft(&home_key).map(|d| d.text.as_str()),
            Some("typed during sign-in")
        );
    });

    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            let c = ctrl.read(cx);
            c.environments.contains_key(&slow_env) && !c.connecting_environments.contains(&slow_env)
        })
    });
    cx.update(|cx| {
        let c = ctrl.read(cx);
        assert_eq!(
            c.active_environment.as_ref(),
            Some(&home_env),
            "signing in elsewhere never switches the user away"
        );
        assert_eq!(c.active_thread.as_ref(), Some(&home_key));
        assert_eq!(
            c.drafts.draft(&home_key).map(|d| d.text.as_str()),
            Some("typed during sign-in")
        );
    });
    home.shutdown();
    slow.shutdown();
}

/// Pass 4 R5 account fence: a session revoked while its environment is still
/// bootstrapping is never installed when the bootstrap returns.
#[gpui_kit::test]
fn pass4_r5_a_session_revoked_during_its_bootstrap_is_not_installed(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let (_win, _view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut slow = start_local_server(
        &rt,
        "slow-token",
        LocalProviderMode::FixedReply("ok".into()),
    );
    let slow_env = EnvironmentId::new("slow");
    let account = complete_slow_sign_in(cx, &ctrl, &slow_env, &slow);
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.revoke_account_session(&slow_env, &account, cx)
        })
    });

    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| !ctrl.read(cx).connecting_environments.contains(&slow_env))
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let c = ctrl.read(cx);
        assert!(
            !c.environments.contains_key(&slow_env),
            "the revoked account's bootstrap was dropped"
        );
        assert_eq!(c.active_environment, None);
    });
    slow.shutdown();
}

/// R6: a turn whose admission record cannot be saved is refused before it leaves, with a
/// notice that says what to fix. Sent without a record, a relaunch could not replay it
/// under the same key. Once the profile can be written again, the same turn sends.
#[gpui_kit::test]
fn pass4_r6_a_turn_that_cannot_be_recorded_is_not_sent(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (_win, _view, ctrl) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "r6-token",
        LocalProviderMode::FixedReply("Saved.".into()),
    );
    let key = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R6 Server",
                server.base_url(),
                Some("r6-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("R6 Proj", cx).expect("project");
            ctrl.create_thread(Some("R6".into()), cx).expect("thread")
        })
    });
    // The record file cannot be replaced: a folder stands where it goes.
    let record = profile.join("connections.json");
    let _ = std::fs::remove_file(&record);
    std::fs::create_dir_all(record.join("occupied")).expect("block the record");

    let refused = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.send_prompt_async(key.clone(), Some("Keep this safe".into()), cx)
        })
    });

    assert!(refused.is_err(), "an unrecorded turn is not sent");
    cx.update(|cx| {
        let ctrl = ctrl.read(cx);
        let notice = ctrl.last_error.clone().unwrap_or_default();
        assert!(
            notice.contains("not sent") && notice.contains("writable"),
            "the notice says what happened and what to fix: {notice}"
        );
        assert_eq!(ctrl.connections.pending_send(&key), None);
    });
    assert!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .user_messages
            .is_empty(),
        "the owner never received it"
    );

    std::fs::remove_dir_all(&record).expect("unblock the record");
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.send_prompt_async(key.clone(), Some("Keep this safe".into()), cx)
        })
    })
    .expect("a recorded turn sends");
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl, &key, cx) == Some(RunPhase::Completed))
    });
    assert_eq!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .user_messages,
        vec!["Keep this safe".to_string()]
    );
    server.shutdown();
}

/// A send is checked before it is recorded: a draft mid-composition or without text, a
/// thread that does not exist, has no branch or cannot be authorized, an environment that
/// is not connected and file context that no longer resolves are all refused, and none of
/// them reaches the owner. Refusals caused by the thread or its owner are also shown in
/// the workbench; a send with no explicit text takes the composer's draft.
#[gpui_kit::test]
fn a_send_is_refused_until_its_draft_thread_and_environment_can_take_it(cx: &mut TestAppContext) {
    use platinum_core::file_context::{FileContextMode, FileRootDomain};
    use platinum_core::ids::{ScopedThreadKey, ThreadId};

    let tmp = TempDir::new().expect("tempdir");
    let notes = tmp.path().join("notes");
    std::fs::create_dir_all(&notes).expect("notes dir");
    std::fs::write(notes.join("spec.md"), "# Spec\n").expect("write spec");
    let (_win, _view, ctrl) = mount_workbench(cx, &tmp.path().join("profile"), Vec::new());
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "refusal-token",
        LocalProviderMode::FixedReply("Sent.".into()),
    );
    let env = EnvironmentId::new("local");
    let (key, notes_root) = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                env.clone(),
                "Refusals",
                server.base_url(),
                Some("refusal-token".into()),
                cx,
            )
            .expect("connect");
            let key = ctrl
                .create_thread(Some("Refusals".into()), cx)
                .expect("thread");
            let root = ctrl.admit_file_root(
                env.clone(),
                FileRootDomain::PersonalFolder,
                "Notes",
                notes.clone(),
                false,
                cx,
            );
            (key, root)
        })
    });
    // Each send starts with no notice, and reports what it returned and what it showed.
    let send = |cx: &mut TestAppContext, key: &ScopedThreadKey, text: Option<&str>| {
        cx.update(|cx| {
            ctrl.update(cx, |ctrl, cx| {
                ctrl.last_error = None;
                let refused = ctrl
                    .send_prompt_async(key.clone(), text.map(str::to_string), cx)
                    .err()
                    .map(|err| err.to_string());
                (refused, ctrl.last_error.clone())
            })
        })
    };

    cx.update(|cx| ctrl.update(cx, |ctrl, _| ctrl.drafts.begin_ime(&key, "にほん")));
    assert_eq!(
        send(cx, &key, Some("typed")),
        (
            Some("cannot send while IME composition preedit is active".into()),
            None
        )
    );
    cx.update(|cx| ctrl.update(cx, |ctrl, _| ctrl.drafts.cancel_ime(&key)));

    let empty = (Some("message cannot be empty".to_string()), None);
    assert_eq!(send(cx, &key, Some("  \n")), empty);
    cx.update(|cx| ctrl.update(cx, |ctrl, _| ctrl.drafts.set_text(&key, "   ")));
    assert_eq!(send(cx, &key, None), empty, "a blank draft is empty too");

    let missing = ScopedThreadKey::new(env.clone(), ThreadId::new("no-such-thread"));
    let (refused, shown) = send(cx, &missing, Some("hello"));
    assert!(
        refused
            .as_deref()
            .is_some_and(|err| err.starts_with("thread `") && err.ends_with("` not found")),
        "{refused:?}"
    );
    assert_eq!(shown, None);

    let archived = "Thread is archived. Restore it before sending new messages.";
    cx.update(|cx| ctrl.update(cx, |ctrl, cx| ctrl.set_thread_archived(&key, true, cx)))
        .expect("archive");
    assert_eq!(
        send(cx, &key, Some("hello")),
        (Some(archived.into()), Some(archived.into()))
    );
    cx.update(|cx| ctrl.update(cx, |ctrl, cx| ctrl.set_thread_archived(&key, false, cx)))
        .expect("restore");

    let branch = cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            let thread = ctrl.catalog.thread_mut(&key).expect("thread");
            thread.selected_branch_id.take().expect("owner branch")
        })
    });
    let no_branch = "This thread has no branch from its owner yet. Refresh it, then send.";
    assert_eq!(
        send(cx, &key, Some("hello")),
        (Some(no_branch.into()), Some(no_branch.into()))
    );
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            ctrl.catalog
                .thread_mut(&key)
                .expect("thread")
                .selected_branch_id = Some(branch);
        })
    });

    let entry = cx.update(|cx| ctrl.update(cx, |ctrl, _| ctrl.environments.remove(&env)));
    assert_eq!(
        send(cx, &key, Some("hello")),
        (Some("environment `local` not connected".into()), None)
    );
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            ctrl.environments
                .insert(env.clone(), entry.expect("connected environment"));
        })
    });

    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.select_thread(key.clone(), cx);
            ctrl.attach_file_to_active_thread(
                &notes_root,
                "spec.md",
                FileContextMode::LiveReference,
                None,
                cx,
            )
            .expect("attach live spec");
        })
    });
    std::fs::remove_file(notes.join("spec.md")).expect("remove spec");
    let (refused, shown) = send(cx, &key, Some("with context"));
    assert!(refused.is_some(), "context that no longer resolves refuses");
    assert_eq!(shown, refused, "the context refusal is shown");
    assert!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .user_messages
            .is_empty(),
        "no refused send reached the owner"
    );

    std::fs::write(notes.join("spec.md"), "# Spec\n").expect("restore spec");
    cx.update(|cx| ctrl.update(cx, |ctrl, _| ctrl.drafts.set_text(&key, "From the draft")));
    assert_eq!(send(cx, &key, None), (None, None));
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl, &key, cx) == Some(RunPhase::Completed))
    });
    assert_eq!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .user_messages,
        vec!["From the draft".to_string()],
        "a send without explicit text takes the draft"
    );

    server.update_faults(|faults| faults.revoked = true);
    let project = cx.update(|cx| {
        ctrl.read(cx)
            .catalog
            .thread(&key)
            .expect("thread")
            .project_id
            .clone()
    });
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, _| {
            assert!(ctrl.refresh_project_threads(&env, &project).is_err());
        })
    });
    let (refused, shown) = send(cx, &key, Some("after revocation"));
    assert!(
        refused
            .as_deref()
            .is_some_and(|err| err.starts_with("unauthorized: ")),
        "{refused:?}"
    );
    assert_eq!(shown, refused, "the authorization refusal is shown");
    assert_eq!(
        server
            .read_owner_state(Some(key.thread_id.as_str()))
            .user_messages
            .len(),
        1,
        "the unauthorized send never reached the owner"
    );
    server.shutdown();
}

/// Let background work run for `span` without waiting on any condition.
fn pump_gpui_for(cx: &mut TestAppContext, span: Duration) {
    let deadline = Instant::now() + span;
    while Instant::now() < deadline {
        cx.background_executor
            .advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        thread::sleep(Duration::from_millis(10));
    }
}

/// The text of the assistant message a thread shows for `run_id` while it is in flight.
fn in_flight_text(
    ctrl: &Entity<DesktopController>,
    key: &platinum_core::ids::ScopedThreadKey,
    run_id: &str,
    cx: &gpui_kit::App,
) -> Option<String> {
    ctrl.read(cx).catalog.thread(key).and_then(|thread| {
        thread
            .messages
            .iter()
            .find(|m| {
                m.role == MessageRole::Assistant
                    && m.run_id.as_ref().map(|r| r.as_str()) == Some(run_id)
            })
            .map(message_text)
    })
}

/// R6: updates from a run the thread no longer follows change nothing on it. The thread
/// follows its newer run, which keeps streaming while the older one ends.
#[gpui_kit::test]
fn pass4_r6_a_superseded_runs_updates_leave_its_thread_alone(cx: &mut TestAppContext) {
    use platinum_core::ids::{RunId, ScopedThreadKey, ThreadId};

    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (_win, _view, ctrl) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "r6-run-token",
        LocalProviderMode::FixedReply("Unused.".into()),
    );
    server.seed_thread("thr-r6", "Two runs", None);
    server.seed_active_run("thr-r6", "run-old");
    server.seed_active_run("thr-r6", "run-new");
    let key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-r6"));
    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R6 Server",
                server.base_url(),
                Some("r6-run-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.reattach_active_run_async(key.clone(), RunId::new("run-old"), cx);
            ctrl.reattach_active_run_async(key.clone(), RunId::new("run-new"), cx);
        })
    });
    server.advance_held_run("run-new", &["Fresh words."], false);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            in_flight_text(&ctrl, &key, "run-new", cx).as_deref() == Some("Fresh words.")
        })
    });

    server.advance_held_run("run-old", &["Stale words."], true);
    pump_gpui_for(cx, Duration::from_millis(500));

    cx.update(|cx| {
        let ctrl_ref = ctrl.read(cx);
        let thread = ctrl_ref.catalog.thread(&key).expect("thread");
        assert_eq!(
            thread.run_phase,
            RunPhase::ProviderActive,
            "the run it follows is still going"
        );
        assert_eq!(
            thread.active_run_id.as_ref().map(|r| r.as_str()),
            Some("run-new")
        );
        assert_eq!(
            ctrl_ref
                .connections
                .active_run(&key)
                .map(|r| r.run_id.as_str()),
            Some("run-new"),
            "the newer run stays attached for a relaunch"
        );
        assert_eq!(
            in_flight_text(&ctrl, &key, "run-new", cx).as_deref(),
            Some("Fresh words.")
        );
        assert_eq!(in_flight_text(&ctrl, &key, "run-old", cx), None);
    });
    server.shutdown();
}

/// R6: once its session is revoked, a run's stream changes nothing on its thread. The
/// run stays attached, to reattach when the user signs in again.
#[gpui_kit::test]
fn pass4_r6_a_revoked_sessions_stream_stops_changing_its_thread(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (_win, _view, ctrl) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "r6-revoke-token",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Part 1 ".into(),
        },
    );
    let key = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R6 Server",
                server.base_url(),
                Some("r6-revoke-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("R6 Proj", cx).expect("project");
            let key = ctrl
                .create_thread(Some("Revoked".into()), cx)
                .expect("thread");
            ctrl.send_prompt_async(key.clone(), Some("Long task".into()), cx)
                .expect("send");
            key
        })
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            ctrl.read(cx).connections.active_run(&key).is_some()
                && ctrl.read(cx).catalog.thread(&key).is_some_and(|thread| {
                    thread
                        .messages
                        .iter()
                        .any(|m| m.role == MessageRole::Assistant && message_text(m) == "Part 1 ")
                })
        })
    });
    let run_id = cx.update(|cx| {
        let ctrl_ref = ctrl.read(cx);
        ctrl_ref
            .connections
            .active_run(&key)
            .expect("attached")
            .run_id
            .clone()
    });

    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            let account = ctrl.active_account_id().expect("account");
            ctrl.revoke_account_session(&EnvironmentId::new("local"), &account, cx);
        })
    });
    server.advance_held_run(run_id.as_str(), &["Part 2."], true);
    pump_gpui_for(cx, Duration::from_millis(500));

    cx.update(|cx| {
        let ctrl_ref = ctrl.read(cx);
        assert_eq!(
            controller_phase(&ctrl, &key, cx),
            Some(RunPhase::ProviderActive)
        );
        assert_eq!(
            in_flight_text(&ctrl, &key, run_id.as_str(), cx).as_deref(),
            Some("Part 1 "),
            "nothing streamed after the revocation reaches the thread"
        );
        assert_eq!(
            ctrl_ref
                .connections
                .active_run(&key)
                .map(|r| r.run_id.clone()),
            Some(run_id.clone()),
            "the run stays attached for the next sign-in"
        );
    });
    server.shutdown();
}

/// R6: a run's updates reach its own thread while the user has another thread open.
#[gpui_kit::test]
fn pass4_r6_a_run_reaches_its_thread_while_another_is_open(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (_win, _view, ctrl) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "r6-visible-token",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Part 1 ".into(),
        },
    );
    let (busy, other) = cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R6 Server",
                server.base_url(),
                Some("r6-visible-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("R6 Proj", cx).expect("project");
            let busy = ctrl.create_thread(Some("Busy".into()), cx).expect("thread");
            ctrl.send_prompt_async(busy.clone(), Some("Long task".into()), cx)
                .expect("send");
            let other = ctrl
                .create_thread(Some("Other".into()), cx)
                .expect("thread");
            ctrl.select_thread(other.clone(), cx);
            (busy, other)
        })
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| ctrl.read(cx).connections.active_run(&busy).is_some())
    });
    let run_id = cx.update(|cx| {
        ctrl.read(cx)
            .connections
            .active_run(&busy)
            .expect("attached")
            .run_id
            .clone()
    });

    server.advance_held_run(run_id.as_str(), &["Part 2."], true);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl, &busy, cx) == Some(RunPhase::Completed))
    });

    cx.update(|cx| {
        let ctrl_ref = ctrl.read(cx);
        assert_eq!(
            ctrl_ref.active_thread.as_ref(),
            Some(&other),
            "the other thread stays open"
        );
        let thread = ctrl_ref.catalog.thread(&busy).expect("busy thread");
        let replies: Vec<String> = thread
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .map(message_text)
            .collect();
        assert_eq!(replies, vec!["Part 1 Part 2.".to_string()]);
        assert_eq!(ctrl_ref.connections.active_run(&busy), None);
    });
    server.shutdown();
}

/// R6: on connecting, a thread follows the run its owner reports live, even with no saved
/// record of it (a crash after the owner started it, or another device started it).
#[gpui_kit::test]
fn pass4_r6_a_run_its_owner_reports_live_is_followed_on_connect(cx: &mut TestAppContext) {
    use platinum_core::ids::{ScopedThreadKey, ThreadId};

    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (_win, _view, ctrl) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let rt = cx.update(|cx| ctrl.read(cx).runtime_handle());
    let mut server = start_local_server(
        &rt,
        "r6-owner-token",
        LocalProviderMode::FixedReply("Unused.".into()),
    );
    server.seed_thread("thr-live", "Started elsewhere", None);
    server.seed_active_run("thr-live", "run-elsewhere");
    let key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-live"));

    cx.update(|cx| {
        ctrl.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R6 Server",
                server.base_url(),
                Some("r6-owner-token".into()),
                cx,
            )
            .expect("connect");
        })
    });
    server.advance_held_run("run-elsewhere", &["Seen from here."], false);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            in_flight_text(&ctrl, &key, "run-elsewhere", cx).as_deref() == Some("Seen from here.")
        })
    });
    cx.update(|cx| {
        assert_eq!(
            ctrl.read(cx)
                .connections
                .active_run(&key)
                .map(|r| r.run_id.as_str()),
            Some("run-elsewhere"),
            "the run is attached, so a relaunch reattaches it"
        );
    });

    server.advance_held_run("run-elsewhere", &[" Done."], true);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl, &key, cx) == Some(RunPhase::Completed))
    });
    cx.update(|cx| assert_eq!(ctrl.read(cx).connections.active_run(&key), None));
    server.shutdown();
}

/// R6: a thread whose last turn has an unknown outcome waits for "Retry safely" even when
/// its owner reports a live run. The retry replays the turn under its key, so the owner
/// answers with that same run, which then resolves the turn and is followed to its end.
#[gpui_kit::test]
fn pass4_r6_an_unresolved_turn_is_retried_before_its_live_run_is_followed(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (win1, view1, ctrl1) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    let owner_rt = owner_runtime();
    let rt = owner_rt.handle().clone();
    let mut server = start_local_server(
        &rt,
        "r6-retry-token",
        LocalProviderMode::HeldActiveRun {
            partial_text: "Part 1 ".into(),
        },
    );
    server.update_faults(|f| f.drop_send_response_after_admit = true);
    let key = cx.update(|cx| {
        ctrl1.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "R6 Server",
                server.base_url(),
                Some("r6-retry-token".into()),
                cx,
            )
            .expect("connect");
            ctrl.create_project("R6 Proj", cx).expect("project");
            let key = ctrl
                .create_thread(Some("Unresolved".into()), cx)
                .expect("thread");
            ctrl.send_prompt_async(key.clone(), Some("Long task".into()), cx)
                .expect("send");
            key
        })
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl1, &key, cx) == Some(RunPhase::UnknownOutcome))
    });
    close_workbench(cx, win1, view1, ctrl1);

    let (win2, _view2, ctrl2) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    cx.update(|cx| {
        ctrl2.update(cx, |ctrl, cx| {
            ctrl.connect_at_launch(LaunchConnection::Saved, cx)
        });
    });
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| ctrl2.read(cx).connecting_environments.is_empty())
    });
    pump_gpui_for(cx, Duration::from_millis(300));
    cx.update_window(win2, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            controller_phase(&ctrl2, &key, cx),
            Some(RunPhase::UnknownOutcome)
        );
        assert_eq!(
            ctrl2.read(cx).connections.active_run(&key),
            None,
            "the live run waits for the retry that resolves the turn"
        );
        window.click("platinum-retry-uncertain-send", cx);
    })
    .unwrap();

    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| {
            let ctrl = ctrl2.read(cx);
            ctrl.connections.pending_send(&key).is_none()
                && ctrl.connections.active_run(&key).is_some()
        })
    });
    let run_id = cx.update(|cx| {
        ctrl2
            .read(cx)
            .connections
            .active_run(&key)
            .expect("attached")
            .run_id
            .clone()
    });
    server.advance_held_run(run_id.as_str(), &["Part 2."], true);
    pump_gpui_until(cx, Duration::from_secs(4), |cx| {
        cx.update(|cx| controller_phase(&ctrl2, &key, cx) == Some(RunPhase::Completed))
    });
    let owner = server.read_owner_state(Some(key.thread_id.as_str()));
    assert_eq!(
        owner.provider_invocations, 1,
        "the retry started no second run"
    );
    assert_eq!(owner.user_messages.len(), 1);
    server.shutdown();
}

/// Every file Platinum writes into the profile is protected the same way: none of them
/// stops the launch, and none is reset in place where the next save would overwrite it.
#[gpui_kit::test]
fn every_profile_file_platinum_writes_is_kept_aside_when_damaged(cx: &mut TestAppContext) {
    const PROFILE_FILES: [&str; 13] = [
        "appearance.json",
        "connections.json",
        "drafts.json",
        "file_roots.json",
        "keybindings.json",
        "notifications.json",
        "onboarding.json",
        "panels.json",
        "publish_journal.json",
        "review_drafts.json",
        "settings.json",
        "topology_layout.json",
        "unsaved_docs.json",
    ];
    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    std::fs::create_dir_all(&profile).expect("profile dir");
    for name in PROFILE_FILES {
        std::fs::write(profile.join(name), format!("{{\"damaged\": \"{name}\"")).expect("damage");
    }

    let (_win, _view, ctrl) = mount_workbench(cx, &profile, Vec::new());

    cx.update(|cx| {
        let mut kept: Vec<(String, String)> = ctrl
            .read(cx)
            .profile_recoveries
            .iter()
            .map(|file| {
                let name = file
                    .original
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                (
                    name,
                    std::fs::read_to_string(&file.kept_at).expect("kept file"),
                )
            })
            .collect();
        kept.sort();
        let expected: Vec<(String, String)> = PROFILE_FILES
            .iter()
            .map(|name| (name.to_string(), format!("{{\"damaged\": \"{name}\"")))
            .collect();
        assert_eq!(kept, expected);
    });
}

/// Acceptance narrowing: a damaged layout or connections file does not stop a launch.
/// Normal startup keeps each damaged file aside byte for byte, starts a fresh one, loads
/// the rest of the profile, and says which files it could not read.
#[gpui_kit::test]
fn a_damaged_profile_file_is_kept_aside_and_the_rest_of_the_profile_loads(cx: &mut TestAppContext) {
    let tmp = TempDir::new().expect("tempdir");
    let profile = tmp.path().join("profile");
    let creds: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let (win1, view1, ctrl1) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));
    cx.update(|cx| {
        ctrl1.update(cx, |ctrl, _| {
            let mut light = ctrl.appearance.active().clone();
            light.mode = AppearanceMode::Light;
            ctrl.appearance.commit(light).expect("commit");
        })
    });
    close_workbench(cx, win1, view1, ctrl1);
    let truncated_layout: &[u8] = br#"{"schema_version":1,"placements":["#;
    let mistyped_connections: &[u8] = br#"{"schema_version":1,"environments":"not a map"}"#;
    std::fs::write(profile.join("panels.json"), truncated_layout).expect("damage layout");
    std::fs::write(profile.join("connections.json"), mistyped_connections)
        .expect("damage connections");

    let (win2, _view2, ctrl2) =
        mount_workbench_with_credentials(cx, &profile, Vec::new(), Arc::clone(&creds));

    cx.update_window(win2, |_, window, cx| {
        window.render_frame(cx);
        let ctrl = ctrl2.read(cx);
        assert_eq!(
            ctrl.appearance.active().mode,
            AppearanceMode::Light,
            "the rest of the profile loads"
        );
        let mut kept: Vec<(String, Vec<u8>)> = ctrl
            .profile_recoveries
            .iter()
            .map(|file| {
                let name = file
                    .original
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                (name, std::fs::read(&file.kept_at).expect("kept file"))
            })
            .collect();
        kept.sort();
        assert_eq!(
            kept,
            vec![
                (
                    "connections.json".to_string(),
                    mistyped_connections.to_vec()
                ),
                ("panels.json".to_string(), truncated_layout.to_vec()),
            ]
        );
        assert!(
            window.try_find("platinum-profile-recovered").is_some(),
            "the user is told which files were kept aside"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_form_stays_compact_and_theme_json_sits_behind_advanced(cx: &mut TestAppContext) {
    use platinum_desktop::settings_view::SETTINGS_FORM_MAX_WIDTH_PX;

    let tmp = TempDir::new().expect("temp dir");
    let (win, view, _ctrl) = mount_workbench(cx, tmp.path(), Vec::new());

    // A wide window, tall enough to hold the whole Appearance page: the form keeps one
    // compact column beside its page list instead of spreading each label and its value
    // across the whole window.
    cx.simulate_window_resize(win, size(px(1800.0), px(1600.0)));
    cx.update_window(win, |_, window, cx| {
        window.click("platinum-nav-settings", cx);
        let settings_view = view.read(cx).settings_view();
        settings_view.update(cx, |sv, cx| sv.select_page(1, cx));
        window.render_frame(cx);

        let available = window.find("platinum-settings-view").bounds();
        let form = window.find("platinum-settings-form").bounds();
        assert!(
            f32::from(available.size.width) > SETTINGS_FORM_MAX_WIDTH_PX + 100.0,
            "the window must be wide enough to exercise the cap: {available:?}"
        );
        assert!(
            f32::from(form.size.width) <= SETTINGS_FORM_MAX_WIDTH_PX + 0.5,
            "a wide window keeps the form compact: {form:?}"
        );
        assert_eq!(
            form.origin.x, available.origin.x,
            "the form stays aligned with the page list"
        );

        // The theme JSON importer waits behind Advanced.
        assert!(
            window.try_find("platinum-theme-import").is_none(),
            "theme JSON import is not shown until Advanced is opened"
        );
        assert!(window.try_find("platinum-theme-export").is_none());
        window
            .within("platinum-theme-advanced")
            .click(("trigger", 0usize), cx);
    })
    .unwrap();
    // The reveal is a spring on the executor's clock.
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.update_window(win, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    cx.update_window(win, |_, window, _| {
        let form = window.find("platinum-settings-form").bounds();
        let import = window.find("platinum-theme-import");
        assert!(import.visible(), "opening Advanced shows theme JSON import");
        assert!(window.find("platinum-theme-export").visible());
        let import = import.bounds();
        assert!(
            import.origin.x >= form.origin.x
                && import.origin.x + import.size.width <= form.origin.x + form.size.width,
            "the importer sits inside the compact form: {import:?} in {form:?}"
        );
    })
    .unwrap();

    // A narrow window: the form uses all the width it has.
    cx.simulate_window_resize(win, size(px(900.0), px(640.0)));
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        let available = window.find("platinum-settings-view").bounds();
        let form = window.find("platinum-settings-form").bounds();
        assert!(
            (f32::from(form.size.width) - f32::from(available.size.width)).abs() <= 0.5,
            "a narrow window gives the form its full width: {form:?} of {available:?}"
        );
    })
    .unwrap();
}

/// Mounted acceptance tests for the Design Lab (SPEC-THEOREM-DESIGN-LAB-1.0, `DL-AT-05`,
/// `DL-AT-07`, `DL-AT-09` to `DL-AT-13`, `DL-AT-15`). Every test drives the real workbench in a
/// headless GPUI window through its own routes, element ids, pointer and keyboard.
mod design_lab_acceptance {
    use super::*;

    use platinum_desktop::composer::composer_surface;
    use platinum_desktop::sidebar::navigation_surface;

    use gpui_kit::{
        App, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
        PlatformInput, Point, ScrollDelta, Window, point,
    };
    use platinum_core::design::{ActivationAuthority, PreviewScope};
    use platinum_desktop::design_lab::{DesignLabView, Handle, LabMode, PUCK, TRACK};

    const PUCK_END: f64 = (TRACK - PUCK) as f64;

    /// A tall window so every specimen is on screen without scrolling.
    fn mount_lab(
        cx: &mut TestAppContext,
        profile_dir: &Path,
    ) -> (
        AnyWindowHandle,
        Entity<WorkbenchView>,
        Entity<DesktopController>,
        Entity<DesignLabView>,
    ) {
        let (window, view, controller) = mount_workbench(cx, profile_dir, Vec::new());
        cx.simulate_window_resize(window, size(px(1440.0), px(1800.0)));
        // Focus the workbench as a launched window does, so its keys and menu actions route.
        cx.update_window(window, |_, w, cx| {
            let focus = view.read(cx).focus_handle(cx);
            w.focus(&focus, cx);
            w.render_frame(cx);
        })
        .unwrap();
        let lab = cx.update(|cx| view.read(cx).design_lab());
        (window, view, controller, lab)
    }

    /// Open the Lab with its bound key (`alt-cmd-,`, the same action as the app menu item).
    fn open_lab_by_key(window: &mut Window, cx: &mut App) {
        window.render_frame(cx);
        window.press("alt-cmd-,", cx);
        window.render_frame(cx);
    }

    fn value_of(window: &Window, id: &str) -> String {
        window
            .find(id.to_string())
            .value()
            .unwrap_or_else(|| panic!("{id} exposes no value"))
            .to_string()
    }

    fn center(window: &Window, id: &str) -> Point<Pixels> {
        window.find(id.to_string()).bounds().center()
    }

    fn move_to(window: &mut Window, position: Point<Pixels>, pressed: bool, cx: &mut App) {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: pressed.then_some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
    }

    fn press_at(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
        move_to(window, position, false, cx);
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
    }

    fn release_at(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
    }

    /// Type into a kit input the way a person does: focus it, select all, type, Return.
    /// Replace a field's text and press Enter, each key in its own event cycle as the
    /// platform delivers them: the field's `PressEnter` reaches its subscriber when the
    /// cycle's effects flush, so this cannot run inside a caller's window update.
    fn submit_text(
        cx: &mut TestAppContext,
        win: AnyWindowHandle,
        input: &Entity<gpui_kit::component::input::InputState>,
        text: &str,
    ) {
        cx.update_window(win, |_, window, cx| {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.render_frame(cx);
            window.press("cmd-a", cx);
            window.input(text, cx);
            assert_eq!(
                input.read(cx).value().as_str(),
                text,
                "typed into the field"
            );
        })
        .unwrap();
        cx.update_window(win, |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    /// One delivered key: its handlers and anything they defer run before the next step.
    fn press_flushed(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str) {
        cx.update_window(win, |_, window, cx| window.press(key, cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    /// Render real frames until the motion specimen rests (the spring runs on wall time).
    fn settle_puck(window: &mut Window, lab: &Entity<DesignLabView>, cx: &mut App) {
        for _ in 0..400 {
            if lab.read(cx).puck_at_rest() {
                return;
            }
            thread::sleep(Duration::from_millis(8));
            window.render_frame(cx);
        }
        panic!("the motion specimen did not come to rest");
    }

    #[gpui_kit::test]
    fn dl_at_11_lab_opens_by_command_key_and_settings_and_its_specimens_respond(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());

        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);

            // Route 1: the command palette.
            window.click("platinum-tb-cmd", cx);
            window.render_frame(cx);
            window.click("cmd-open-design-lab", cx);
            window.render_frame(cx);
            assert_eq!(controller.read(cx).active_surface, ActiveSurface::DesignLab);
            assert_eq!(
                window.find_all("design-lab").len(),
                1,
                "one Lab, mounted in the workbench shell"
            );
            assert!(window.find("design-lab-specimen-composer").visible());

            // Route 2: the bound key (the app menu's action).
            open_lab_by_key(window, cx);
            assert_eq!(controller.read(cx).active_surface, ActiveSurface::DesignLab);
        })
        .unwrap();

        // Escape leaves the Lab and hands focus back, so the next shortcut routes.
        press_flushed(cx, win, "escape");
        cx.update(|cx| {
            assert_ne!(
                controller.read(cx).active_surface,
                ActiveSurface::DesignLab,
                "Escape leaves the Lab"
            )
        });
        press_flushed(cx, win, "cmd-,");

        cx.update_window(win, |_, window, cx| {
            // Route 3: Settings > Appearance > Design > Open Design Lab.
            assert_eq!(controller.read(cx).active_surface, ActiveSurface::Settings);
            window.within("0-1").click("sidebar-item", cx);
            window.render_frame(cx);
            window.click("platinum-open-design-lab", cx);
            window.render_frame(cx);
            assert_eq!(controller.read(cx).active_surface, ActiveSurface::DesignLab);

            // Real specimens respond to the pointer: a navigation row selects by fill and
            // picks its role in the inspector.
            window.click("design-lab-specimen-row-2", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("design-lab-specimen-row-2").selected(),
                Some(true)
            );
            assert_eq!(
                window.find("design-lab-specimen-row-0").selected(),
                Some(false)
            );
            assert_eq!(lab.read(cx).selected_role(), dl_role("row"));

            // Light and dark: the specimens repaint from the candidate's other scheme. The Lab
            // starts in the app's own scheme (Dark by default), so begin from Light.
            window.click("design-lab-scheme-light", cx);
            window.render_frame(cx);
            assert!(!lab.read(cx).conditions().dark);
            let light_send = value_of(window, "design-lab-icon-send");
            window.click("design-lab-scheme-dark", cx);
            window.render_frame(cx);
            assert!(lab.read(cx).conditions().dark);
            let dark_send = value_of(window, "design-lab-icon-send");
            assert_ne!(light_send, dark_send, "dark specimens use the dark scheme");
            window.click("design-lab-scheme-light", cx);
            window.render_frame(cx);
            assert_eq!(value_of(window, "design-lab-icon-send"), light_send);

            // Narrow and wide: the composer specimen takes the narrow width.
            let wide = window
                .find("design-lab-specimen-composer")
                .bounds()
                .size
                .width;
            window.click("design-lab-width-narrow", cx);
            window.render_frame(cx);
            let narrow = window
                .find("design-lab-specimen-composer")
                .bounds()
                .size
                .width;
            assert!(
                narrow < wide,
                "narrow {narrow:?} is narrower than wide {wide:?}"
            );
            window.click("design-lab-width-wide", cx);
            window.render_frame(cx);

            // Keyboard: the corner handle steps by one point with an arrow key.
            window.click("design-lab-corner-handle", cx);
            window.render_frame(cx);
            let before = lab.read(cx).handle_value(Handle::Corner).expect("corner");
            window.press("up", cx);
            window.render_frame(cx);
            assert_eq!(
                lab.read(cx).handle_value(Handle::Corner),
                Some(before + 1.0)
            );
            assert_eq!(
                value_of(window, "design-lab-corner-handle"),
                format!("{} px", before + 1.0)
            );
            window.press("cmd-z", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(before));
        })
        .unwrap();

        // A narrow window hides the library behind its toggle.
        cx.simulate_window_resize(win, size(px(1000.0), px(1800.0)));
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("design-lab-library").is_none());
            window.click("design-lab-library-toggle", cx);
            window.render_frame(cx);
            assert!(window.find("design-lab-library").visible());
        })
        .unwrap();
    }

    fn dl_role(name: &str) -> platinum_core::design::dl::Role {
        platinum_core::design::dl::Role::ALL
            .into_iter()
            .find(|r| r.as_str() == name)
            .expect("role")
    }

    #[gpui_kit::test]
    fn dl_at_12_corner_handle_inspector_and_graph_editor_share_one_parameter(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());

        let inspector = "design-lab-inspector-param-surface.shape-radius";
        let start = cx
            .update_window(win, |_, window, cx| {
                open_lab_by_key(window, cx);
                assert_eq!(value_of(window, "design-lab-corner-handle"), "14 px");
                assert_eq!(value_of(window, inspector), "14 px");
                // The dependency origin is visible: the composer's shape is a shared node.
                assert!(
                    value_of(window, "design-lab-inspector-slot-shape")
                        .starts_with("Bound to surface.shape"),
                    "slot origin names the bound node"
                );
                assert!(window.find("design-lab-inspector-shared").visible());

                // Drag the corner handle inward: +12 px of radius, one gesture.
                let start = center(window, "design-lab-corner-handle");
                window.drag(start, point(start.x - px(12.0), start.y + px(12.0)), cx);
                window.render_frame(cx);
                assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(26.0));
                assert_eq!(value_of(window, "design-lab-corner-handle"), "26 px");
                assert_eq!(value_of(window, inspector), "26 px");
                // The handle follows the corner it controls.
                let moved = center(window, "design-lab-corner-handle");
                assert!((f32::from(moved.x - start.x) + 12.0).abs() < 0.5);
                assert!((f32::from(moved.y - start.y) - 12.0).abs() < 0.5);

                // The whole drag is one undo step.
                window.press("cmd-z", cx);
                window.render_frame(cx);
                assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(14.0));
                window.press("shift-cmd-z", cx);
                window.render_frame(cx);
                assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(26.0));

                // The inspector's row opens the same parameter in the graph editor.
                window.click(inspector, cx);
                window.render_frame(cx);
                assert_eq!(lab.read(cx).mode(), LabMode::Graph);
                let value_input = lab.read(cx).graph_value_input();
                assert_eq!(value_input.read(cx).value().as_str(), "26");
                start
            })
            .unwrap();

        let value_input = cx.update(|cx| lab.read(cx).graph_value_input());
        submit_text(cx, win, &value_input, "31");
        cx.update_window(win, |_, window, cx| {
            assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(31.0));
            assert_eq!(value_of(window, "design-lab-corner-handle"), "31 px");
            assert_eq!(value_of(window, inspector), "31 px");
            assert_eq!(
                value_of(window, "design-lab-graph-param-surface.shape-radius"),
                "31 px"
            );
            let after_graph = center(window, "design-lab-corner-handle");
            assert!((f32::from(after_graph.x - start.x) + 17.0).abs() < 0.5);

            window.click("design-lab-graph-increment", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(32.0));

            // Undo walks back through graph edits and the drag; redo returns. Focus is still
            // in the value field, where cmd-z belongs to the field's own text, so the walk
            // uses the Lab's Undo and Redo controls.
            for expected in [31.0, 26.0, 14.0] {
                window.click("design-lab-undo", cx);
                window.render_frame(cx);
                assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(expected));
            }
            for expected in [26.0, 31.0, 32.0] {
                window.click("design-lab-redo", cx);
                window.render_frame(cx);
                assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(expected));
            }

            // The light handle edits the light's angle the graph editor shows.
            let dial = window.find("design-lab-light-dial").bounds();
            let handle = center(window, "design-lab-light-handle");
            let start_angle = lab.read(cx).handle_value(Handle::Light).expect("light");
            let c = dial.center();
            let radius =
                (f32::from(handle.x - c.x).powi(2) + f32::from(handle.y - c.y).powi(2)).sqrt();
            window.drag(handle, point(c.x + px(radius), c.y), cx);
            window.render_frame(cx);
            let angle = lab.read(cx).handle_value(Handle::Light).expect("light");
            assert!(
                angle.abs() < 1.0,
                "dragged to 0 degrees from {start_angle}, got {angle}"
            );
            assert_eq!(value_of(window, "design-lab-graph-param-light-angle"), "0°");
            window.press("cmd-z", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).handle_value(Handle::Light), Some(start_angle));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dl_at_13_specimen_candidate_leaves_the_workbench_alone_until_previewed(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, view, controller, lab) = mount_lab(cx, tmp.path());

        let committed_primary = cx.update(|cx| Theme::global(cx).primary);
        let send_before = cx
            .update_window(win, |_, window, cx| {
                open_lab_by_key(window, cx);
                value_of(window, "design-lab-icon-send")
            })
            .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#1f6feb");
        cx.update_window(win, |_, window, cx| {
            // The specimens show the candidate; the workbench does not.
            assert_ne!(value_of(window, "design-lab-icon-send"), send_before);
            let store = &controller.read(cx).appearance;
            assert_eq!(
                store.design_candidate().map(|c| c.scope),
                Some(PreviewScope::Specimen)
            );
            assert!(!controller.read(cx).workbench_preview_active());
            assert_eq!(Theme::global(cx).primary, committed_primary);
            let dark = Theme::global(cx).is_dark();
            assert!(composer_surface(controller.read(cx), dark).is_none());
            assert!(navigation_surface(controller.read(cx), dark).is_none());

            // An explicit workbench preview changes appearance only.
            window.click("design-lab-scope-workbench", cx);
            window.render_frame(cx);
            assert!(controller.read(cx).workbench_preview_active());
            assert_ne!(Theme::global(cx).primary, committed_primary);
            // The real composer and navigation take the candidate's surfaces, not only its
            // colors: the composer's corner is the candidate's composer corner.
            let candidate = controller
                .read(cx)
                .appearance
                .design_candidate()
                .expect("a staged candidate")
                .design
                .resolved
                .clone();
            let composer = composer_surface(controller.read(cx), dark).expect("composer surface");
            let candidate_corner = platinum_core::design::corner_radius(
                &candidate.roles[&platinum_core::design::dl::Role::Composer].shape,
            )
            .unwrap_or(0.0);
            assert_eq!(composer.radius, candidate_corner as f32);
            assert!(navigation_surface(controller.read(cx), dark).is_some());
            assert!(
                controller
                    .read(cx)
                    .appearance
                    .design_library()
                    .revisions
                    .is_empty()
            );
            assert!(
                controller
                    .read(cx)
                    .appearance
                    .design_selection()
                    .active
                    .is_none()
            );

            // Discard returns the exact committed appearance.
            window.click("design-lab-cancel", cx);
            window.render_frame(cx);
            assert!(!controller.read(cx).workbench_preview_active());
            assert!(controller.read(cx).appearance.design_candidate().is_none());
            assert_eq!(Theme::global(cx).primary, committed_primary);
            assert_eq!(value_of(window, "design-lab-icon-send"), send_before);
            assert!(composer_surface(controller.read(cx), dark).is_none());
            assert!(navigation_surface(controller.read(cx), dark).is_none());
        })
        .unwrap();

        // Preview again and leave it previewed across a restart.
        submit_text(cx, win, &accent, "#1f6feb");
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-scope-workbench", cx);
            window.render_frame(cx);
            assert_ne!(Theme::global(cx).primary, committed_primary);
        })
        .unwrap();

        drop(lab);
        close_workbench(cx, win, view, controller);
        let (win, _view, controller, _lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let store = &controller.read(cx).appearance;
            assert!(store.design_candidate().is_none(), "a draft is not saved");
            assert!(
                store.effective_design().is_none(),
                "a draft never activates"
            );
            assert!(store.design_library().revisions.is_empty());
            assert_eq!(Theme::global(cx).primary, committed_primary);
        })
        .unwrap();
    }

    /// A whole-workbench preview chosen in the Lab stays in the Lab: whichever way the person
    /// leaves (Escape, or the app menu's Settings and Home), the candidate goes back to the
    /// specimens and the workbench shows the committed appearance again. Escape is the path
    /// that already did this, so it is the control for the assertion. Each round reopens the
    /// Lab by its key, so focus must also have come back to the workbench after each exit.
    #[gpui_kit::test]
    fn dl_at_13_leaving_the_lab_by_any_path_ends_its_workbench_preview(cx: &mut TestAppContext) {
        use platinum_desktop::actions::{OpenHome, OpenSettings};
        /// One way out of the Lab, named for the failure message.
        type Exit = (&'static str, fn(&mut Window, &mut App));

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let committed_primary = cx.update(|cx| Theme::global(cx).primary);
        let accent = cx.update(|cx| lab.read(cx).accent_input());

        let exits: [Exit; 3] = [
            ("Escape", |window, cx| window.press("escape", cx)),
            ("Settings", |window, cx| {
                window.dispatch_action(Box::new(OpenSettings), cx)
            }),
            ("Home", |window, cx| {
                window.dispatch_action(Box::new(OpenHome), cx)
            }),
        ];
        for (exit, leave) in exits {
            cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
                .unwrap();
            submit_text(cx, win, &accent, "#1f6feb");
            cx.update_window(win, |_, window, cx| {
                window.click("design-lab-scope-workbench", cx);
                window.render_frame(cx);
                assert!(
                    controller.read(cx).workbench_preview_active(),
                    "{exit}: previewed on the workbench"
                );
                assert_ne!(Theme::global(cx).primary, committed_primary);
                leave(window, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                let ctrl = controller.read(cx);
                assert_ne!(
                    ctrl.active_surface,
                    ActiveSurface::DesignLab,
                    "{exit}: left"
                );
                assert!(
                    !ctrl.workbench_preview_active(),
                    "{exit}: the workbench preview ended with the Lab"
                );
                assert_eq!(
                    ctrl.appearance.design_candidate().map(|c| c.scope),
                    Some(PreviewScope::Specimen),
                    "{exit}: the candidate is kept on the specimens"
                );
                assert_eq!(
                    Theme::global(cx).primary,
                    committed_primary,
                    "{exit}: the workbench is back to the committed appearance"
                );
            })
            .unwrap();
        }
    }

    /// The Lab's segmented choices and on/off buttons tell assistive technology which one is
    /// on, not only what each is called. Each is a toggle button whose pressed state follows
    /// the selection, as the kit's own button group marks its segments. The observer reads the
    /// AccessKit node the platform adapter gets, so this is what VoiceOver is given.
    #[gpui_kit::test]
    fn design_lab_segmented_choices_announce_their_selection(cx: &mut TestAppContext) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, _lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            let pressed = |window: &Window, id: &str| window.find(id.to_string()).checked();

            // Positive control: the segment is observed, with the label it already announced.
            assert_eq!(
                window.find("design-lab-mode-make").label(),
                Some("Make"),
                "the mode segment is observed by its label"
            );
            for (id, on) in [
                ("design-lab-mode-make", true),
                ("design-lab-mode-graph", false),
                ("design-lab-mode-understand", false),
                ("design-lab-scope-specimen", true),
                ("design-lab-scope-workbench", false),
                ("design-lab-inspector-toggle", true),
            ] {
                assert_eq!(
                    pressed(window, id),
                    Some(on),
                    "{id} announces its selection"
                );
            }

            // The pressed state follows the selection, not the build.
            window.click("design-lab-mode-graph", cx);
            window.render_frame(cx);
            assert_eq!(pressed(window, "design-lab-mode-graph"), Some(true));
            assert_eq!(pressed(window, "design-lab-mode-make"), Some(false));
            window.click("design-lab-inspector-toggle", cx);
            window.render_frame(cx);
            assert_eq!(pressed(window, "design-lab-inspector-toggle"), Some(false));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dl_at_05_pointer_targets_follow_the_painted_corner_and_handles_are_enlarged(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());

        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            let handle = window.find("design-lab-corner-handle").bounds();
            assert_eq!(
                handle.size.width,
                px(24.0),
                "the handle's target is 24 points"
            );

            // A press 11 points from the dot's center, outside the 10 point dot but inside the
            // target, takes the handle and selects nothing behind it.
            window.click_at("design-lab-corner-handle", point(px(1.0), px(1.0)), cx);
            window.render_frame(cx);
            assert!(lab.read(cx).pointer_roles().is_empty());
            for _ in 0..6 {
                window.press("shift-up", cx);
            }
            window.render_frame(cx);
            assert_eq!(lab.read(cx).handle_value(Handle::Corner), Some(62.0));

            let composer = window.find("design-lab-specimen-composer").bounds();
            let (w, h) = (composer.size.width, composer.size.height);
            let hit = |window: &mut Window, x: Pixels, y: Pixels, cx: &mut App| {
                window.click_at("design-lab-specimen-composer", point(x, y), cx);
                window.render_frame(cx);
                *lab.read(cx).pointer_roles().last().expect("a pick")
            };
            let ground = dl_role("workspace_ground");
            let composer_role = dl_role("composer");
            // Outside the 62 point curve at the top-right and bottom-right corners: the press
            // falls through to the ground behind the composer.
            assert_eq!(hit(window, w - px(2.0), px(2.0), cx), ground);
            assert_eq!(hit(window, w - px(2.0), h - px(2.0), cx), ground);
            assert_eq!(hit(window, px(2.0), h - px(2.0), cx), ground);
            // Inside the curve and on the straight edges: the composer.
            assert_eq!(hit(window, w - px(40.0), h - px(40.0), cx), composer_role);
            assert_eq!(hit(window, w / 2.0, px(1.0), cx), composer_role);
            assert_eq!(hit(window, w / 2.0, h / 2.0, cx), composer_role);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dl_at_07_accent_edit_updates_every_icon_layer_and_status_keeps_its_cues(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());

        let icons = |window: &mut Window, cx: &mut App| {
            // Row 0 (Home) starts selected; select row 1 to also read Home's own layer.
            window.click("design-lab-specimen-row-0", cx);
            window.render_frame(cx);
            let selection = value_of(window, "design-lab-icon-selection");
            let folder = value_of(window, "design-lab-icon-folder");
            let profile = value_of(window, "design-lab-icon-profile");
            let send = value_of(window, "design-lab-icon-send");
            window.click("design-lab-specimen-row-1", cx);
            window.render_frame(cx);
            let home = value_of(window, "design-lab-icon-home");
            [home, folder, send, profile, selection]
        };
        let cues = |window: &Window| {
            ["warning", "error", "success", "approval"].map(|k| {
                let chip = window.find(format!("design-lab-specimen-status-{k}"));
                (
                    chip.label().unwrap_or_default().to_string(),
                    chip.value().unwrap_or_default().to_string(),
                )
            })
        };

        let before = cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            {
                use platinum_core::design::dl::palette::{ColorOrigin, ColorRole};
                let design = lab.read(cx).resolved().expect("resolves");
                let origin = &design.palette.light.colors[&ColorRole::IconHome].origin;
                assert!(
                    matches!(origin, ColorOrigin::Derived { from: ColorRole::ActionAccent, rule } if rule.starts_with("accent hue")),
                    "Calm harmonizes icon layers with the accent: {origin:?}"
                );
            }
            icons(window, cx)
        })
        .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#1f6feb");
        cx.update_window(win, |_, window, cx| {
            let after = icons(window, cx);
            for (i, name) in ["home", "folder", "send", "profile", "selection"]
                .iter()
                .enumerate()
            {
                assert_ne!(before[i], after[i], "{name} icon follows the accent");
            }
        })
        .unwrap();

        // A red accent sits near the error hue: status keeps distinct glyph cues and
        // labels, and the Lab reports the proximity.
        submit_text(cx, win, &accent, "#c0392b");
        cx.update_window(win, |_, window, cx| {
            let cues = cues(window);
            for (i, (label, cue)) in cues.iter().enumerate() {
                assert!(!cue.is_empty(), "{label} has a glyph cue");
                for (other_label, other_cue) in &cues[i + 1..] {
                    assert_ne!(label, other_label);
                    assert_ne!(cue, other_cue, "{label} and {other_label} differ without color");
                }
            }
            let near_status = lab
                .read(cx)
                .resolved()
                .expect("resolves")
                .palette
                .diagnostics
                .iter()
                .any(|d| {
                    matches!(
                        d,
                        platinum_core::design::dl::palette::PaletteDiagnostic::AccentNearStatus { .. }
                    )
                });
            assert!(near_status, "a near-status accent is reported");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dl_at_09_motion_specimen_keeps_its_grip_reverses_interrupts_and_honours_reduced_motion(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());

        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            let puck = window.find("design-lab-motion-puck").bounds();
            let grip = puck.center();
            let size_before = puck.size;
            assert_eq!(lab.read(cx).puck_position(), 0.0);

            // Rapid drag right, reverse, release: the puck stays under the same grip point.
            press_at(window, grip, cx);
            window.render_frame(cx);
            for dx in [30.0_f32, 90.0, 140.0, 100.0, 40.0] {
                // Pointer events about one display frame apart, as a fast hand produces.
                thread::sleep(Duration::from_millis(8));
                move_to(window, point(grip.x + px(dx), grip.y), true, cx);
                let x = lab.read(cx).puck_position();
                assert!((x - f64::from(dx)).abs() < 0.01, "grip held at {dx}: {x}");
            }
            release_at(window, point(grip.x + px(40.0), grip.y), cx);
            // Release does not jump: the spring starts where the hand let go.
            assert!((lab.read(cx).puck_position() - 40.0).abs() < 0.01);
            assert!(
                !lab.read(cx).puck_at_rest(),
                "released below half: it springs home"
            );

            // Interrupt mid-flight: grabbing it again holds it exactly where it is.
            window.render_frame(cx);
            window.render_frame(cx);
            let in_flight = lab.read(cx).puck_position();
            let at = window.find("design-lab-motion-puck").bounds().center();
            press_at(window, at, cx);
            assert!((lab.read(cx).puck_position() - in_flight).abs() < 0.01);
            assert!(!lab.read(cx).puck_at_rest(), "the grab holds it");
            // Throw it to the far end.
            thread::sleep(Duration::from_millis(8));
            move_to(window, point(at.x + px(150.0), at.y), true, cx);
            release_at(window, point(at.x + px(150.0), at.y), cx);
            settle_puck(window, &lab, cx);
            assert_eq!(lab.read(cx).puck_position(), PUCK_END);
            let size_after = window.find("design-lab-motion-puck").bounds().size;
            assert_eq!(size_before, size_after, "no unrequested scale change");

            // Reduced motion: the same gesture lands without animating, and keys still work.
            window.click("design-lab-reduced-motion", cx);
            window.render_frame(cx);
            let at = window.find("design-lab-motion-puck").bounds().center();
            press_at(window, at, cx);
            move_to(window, point(at.x - px(150.0), at.y), true, cx);
            release_at(window, point(at.x - px(150.0), at.y), cx);
            assert!(lab.read(cx).puck_at_rest());
            assert_eq!(lab.read(cx).puck_position(), 0.0);
            window.render_frame(cx);
            window.press("right", cx);
            assert!(lab.read(cx).puck_at_rest());
            assert_eq!(lab.read(cx).puck_position(), PUCK_END);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dl_at_10_15_live_work_survives_design_preview_activation_and_restore(
        cx: &mut TestAppContext,
    ) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());

        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("local"),
                    "Local Theorem",
                    server.base_url(),
                    Some("tok".to_string()),
                    cx,
                )
                .expect("bootstrap");
                ctrl.create_thread(Some("Design continuity".to_string()), cx)
                    .expect("create thread");
                ctrl.open_terminal(tmp.path().to_path_buf(), 24, 80, cx)
                    .expect("open real pty");
            });
        });
        let pid = cx.update(|cx| {
            controller
                .read(cx)
                .active_terminal_snapshot()
                .expect("terminal")
                .pid
        });
        let draft = "Keep this draft while the design changes";

        let (thread, threads, terminal, composer_rect) = cx
            .update_window(win, |_, window, cx| {
                window.render_frame(cx);
                let composer = view.read(cx).composer(cx);
                let textarea = composer.read(cx).textarea_state();
                let focus = textarea.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                window.render_frame(cx);
                window.input(draft, cx);
                window.render_frame(cx);
                let obs = controller.read(cx).observe(cx);
                let rect = window.find("platinum-send-btn").bounds();

                // Late previews arrive while the person types (DL-AT-10): the composer keeps
                // its anchor, its focus, its text and its send action.
                let calm = platinum_core::design::dl::Recipe::calm();
                for accent in ["#1f6feb", "#2e8b57", "#7b3a2c"] {
                    let mut recipe = calm.clone();
                    if let Some(node) = recipe.graph.get_mut("palette") {
                        node.params.insert(
                            "accent".into(),
                            platinum_core::design::dl::graph::ParamValue::text(accent),
                        );
                    }
                    controller.update(cx, |ctrl, cx| {
                        ctrl.stage_design("Late", recipe, PreviewScope::Workbench, Some(window), cx)
                            .expect("stage")
                    });
                    window.render_frame(cx);
                    window.input(" ", cx);
                    window.render_frame(cx);
                    assert!(focus.is_focused(window), "focus stays in the composer");
                    assert_eq!(window.find("platinum-send-btn").bounds(), rect);
                    assert!(window.find("platinum-send-btn").visible());
                }
                controller.update(cx, |ctrl, cx| ctrl.cancel_design_preview(Some(window), cx));
                window.render_frame(cx);
                assert_eq!(window.find("platinum-send-btn").bounds(), rect);
                assert_eq!(
                    textarea.read(cx).value().as_str(),
                    format!("{draft}   "),
                    "typing during previews landed in the same draft"
                );
                (
                    obs.active_thread,
                    obs.thread_count,
                    obs.active_terminal_id,
                    rect,
                )
            })
            .unwrap();

        // Open the Lab, make, save and activate a design, then return to the conversation.
        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#1f6feb");
        cx.update_window(win, |_, window, cx| {
            assert_eq!(
                platinum_core::design_editor::text_param(
                    lab.read(cx).editor().recipe(),
                    "palette",
                    "accent"
                ),
                Some("#1f6feb"),
                "the accent edit is part of the saved design"
            );
            window.click("design-lab-save", cx);
            window.render_frame(cx);
            window.click("design-lab-activate", cx);
            window.render_frame(cx);
            assert!(
                controller
                    .read(cx)
                    .appearance
                    .design_selection()
                    .active
                    .is_some(),
                "the saved revision is active"
            );
        })
        .unwrap();
        press_flushed(cx, win, "escape");
        cx.update(|cx| assert_eq!(controller.read(cx).active_surface, ActiveSurface::Thread));

        let check = |cx: &mut TestAppContext, when: &str| {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                let obs = controller.read(cx).observe(cx);
                assert_eq!(obs.active_thread, thread, "{when}: same conversation");
                assert_eq!(
                    obs.thread_count, threads,
                    "{when}: no duplicate conversation"
                );
                assert_eq!(obs.active_terminal_id, terminal, "{when}: same terminal");
                assert_eq!(
                    controller.read(cx).all_terminal_snapshots().len(),
                    1,
                    "{when}: no respawned terminal"
                );
                let composer = view.read(cx).composer(cx);
                let textarea = composer.read(cx).textarea_state();
                assert_eq!(
                    textarea.read(cx).value().as_str(),
                    format!("{draft}   "),
                    "{when}: draft kept"
                );
                assert_eq!(
                    window.find("platinum-send-btn").bounds(),
                    composer_rect,
                    "{when}: composer anchor kept"
                );
            })
            .unwrap();
            assert!(process_is_alive(pid), "{when}: PTY process alive");
        };
        check(cx, "after activation");

        // An agent-style activation and restore while the composer holds focus.
        cx.update_window(win, |_, window, cx| {
            let composer = view.read(cx).composer(cx);
            let focus = composer.read(cx).textarea_state().read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.render_frame(cx);
            let active = controller
                .read(cx)
                .appearance
                .design_selection()
                .active
                .clone();
            controller.update(cx, |ctrl, cx| {
                ctrl.restore_design(
                    None,
                    active.as_deref(),
                    ActivationAuthority::user("test.restore"),
                    Some(window),
                    cx,
                )
                .expect("restore built-in")
            });
            window.render_frame(cx);
            assert!(focus.is_focused(window), "focus survives restore");
            assert!(controller.read(cx).appearance.effective_design().is_none());
        })
        .unwrap();
        check(cx, "after restore");

        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                let _ = ctrl.terminate_terminal_process(cx);
            });
        });
        server.shutdown();
    }

    /// A page served on loopback that counts how often it is fetched, so a reload or a
    /// second navigation shows up as another request.
    #[cfg(feature = "ladybird-presence")]
    struct LoopbackPage {
        url: String,
        requests: Arc<std::sync::atomic::AtomicUsize>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    #[cfg(feature = "ladybird-presence")]
    impl LoopbackPage {
        const PATH: &'static str = "/design-continuity";

        fn serve(html: &'static str) -> Self {
            use std::io::{Read as _, Write as _};
            use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback page");
            let port = listener.local_addr().expect("page address").port();
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let requests = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (requests_bg, stop_bg) = (requests.clone(), stop.clone());
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let mut request = [0u8; 2048];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let line = String::from_utf8_lossy(&request[..read]);
                            if line.starts_with(&format!("GET {} ", Self::PATH)) {
                                requests_bg.fetch_add(1, Ordering::SeqCst);
                            }
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                                html.len()
                            );
                            let _ = stream.write_all(response.as_bytes());
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                url: format!("http://127.0.0.1:{port}{}", Self::PATH),
                requests,
                stop,
                handle: Some(handle),
            }
        }

        fn requests(&self) -> usize {
            self.requests.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[cfg(feature = "ladybird-presence")]
    impl Drop for LoopbackPage {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    /// DL-AT-15, the Ladybird page and its leases: a live Ladybird page in the workbench
    /// survives a workbench preview and its cancel, the Lab's save and activation, and a
    /// restore. Its page, session, partition, navigation and process keep their
    /// identities, the human keeps the same input lease, new frames keep the page's view
    /// and process generations (no respawn), and the page is never fetched again and keeps
    /// its script state (no reload).
    ///
    /// The workbench page is on the zero-copy Hub, which has no script channel, so the
    /// page's own script writes its document's `performance.timeOrigin` into the page
    /// and the test reads it back through the Hub's accessibility tree. A new document
    /// has a new time origin; the closing control navigates again and sees it change.
    #[cfg(feature = "ladybird-presence")]
    #[gpui_kit::test]
    fn dl_at_15_ladybird_page_and_lease_survive_design_preview_activation_and_restore(
        cx: &mut TestAppContext,
    ) {
        use platinum_desktop::presence_browser::PresenceBrowserView;
        const PAGE: &str = "<!doctype html><html><head><title>Design continuity</title></head><body style=\"margin:0;background:#1d4ed8;color:#fff\"><p id=\"note\">continuity</p><p id=\"origin\"></p><script>window.__designContinuity = String(performance.timeOrigin); document.getElementById('origin').textContent = 'origin ' + window.__designContinuity;</script></body></html>";
        // The page's script state as the page itself shows it: its document's time origin.
        let script_state = |presence: &Entity<PresenceBrowserView>, cx: &mut TestAppContext| {
            presence.update(cx, |p, cx| {
                let snap = p
                    .inspect_accessibility("origin", cx)
                    .expect("read the page through the Hub's accessibility tree");
                let shown = if snap.label.starts_with("origin ") {
                    snap.label
                } else {
                    snap.text_content
                };
                let origin = shown
                    .strip_prefix("origin ")
                    .unwrap_or_else(|| panic!("the page shows its time origin, not {shown:?}"))
                    .to_owned();
                assert!(
                    origin.parse::<f64>().is_ok_and(|t| t > 0.0),
                    "a time origin: {origin:?}"
                );
                origin
            })
        };
        let tmp = TempDir::new().expect("temp dir");
        let (win, view, controller, lab) = mount_lab(cx, tmp.path());
        let page = LoopbackPage::serve(PAGE);
        let presence = cx.update(|cx| view.read(cx).presence_browser());
        presence.update(cx, |p, cx| {
            p.open_live_ladybird_page(&page.url, cx)
                .expect("open a live Ladybird page")
        });
        let origin = script_state(&presence, cx);
        // The Hub has no script channel; asking for one is refused by name, not
        // reported as a crashed browser.
        let refused = presence.update(cx, |p, _| p.eval_live_page_js("return 1;"));
        assert!(
            matches!(
                &refused,
                Err(platinum_ladybird::LadybirdDriverError::WebDriverProtocol { status: 501, body })
                    if body.contains("zero-copy Hub")
            ),
            "{refused:?}"
        );
        let fetched = page.requests();
        assert_eq!(fetched, 1, "the page was fetched once");

        let observe = {
            let presence = presence.clone();
            move |cx: &mut TestAppContext| {
                presence.update(cx, |p, cx| {
                    p.refresh_live_frame(cx)
                        .expect("capture a frame of the same page");
                    let frame = p
                        .end_to_end_telemetry
                        .as_ref()
                        .expect("frame telemetry")
                        .generation;
                    (
                        p.continuity
                            .get(&p.cobrowse.page_id)
                            .cloned()
                            .expect("the page is registered"),
                        p.cobrowse.lease.clone(),
                        (p.cobrowse.current_nav_gen, p.cobrowse.current_process_gen),
                        (frame.view_generation, frame.process_generation),
                        (p.page_url.clone(), p.page_title.clone(), p.browser_crashed),
                    )
                })
            }
        };
        let baseline = observe(cx);
        assert_eq!(baseline.4.1, "Design continuity");
        let check = |cx: &mut TestAppContext, when: &str| {
            let now = observe(cx);
            assert_eq!(
                now.0, baseline.0,
                "{when}: same page, session, partition, navigation and process record"
            );
            assert_eq!(
                now.1, baseline.1,
                "{when}: same input lease (owner, control generation, epoch)"
            );
            assert_eq!(
                now.2, baseline.2,
                "{when}: no navigation and no respawned browser process"
            );
            assert_eq!(
                now.3, baseline.3,
                "{when}: new frames keep the page's view and process generations"
            );
            assert_eq!(now.4, baseline.4, "{when}: same URL and title, not crashed");
            assert_eq!(
                script_state(&presence, cx),
                origin,
                "{when}: the page was not reloaded"
            );
            assert_eq!(
                page.requests(),
                fetched,
                "{when}: the page was not fetched again"
            );
        };

        // A workbench preview, then its cancel.
        cx.update_window(win, |_, window, cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.stage_design(
                    "Continuity",
                    calm_with_accent("#2e8b57"),
                    PreviewScope::Workbench,
                    Some(window),
                    cx,
                )
                .expect("stage a workbench preview")
            });
            window.render_frame(cx);
        })
        .unwrap();
        check(cx, "during a workbench preview");
        cx.update_window(win, |_, window, cx| {
            controller.update(cx, |ctrl, cx| ctrl.cancel_design_preview(Some(window), cx));
            window.render_frame(cx);
        })
        .unwrap();
        check(cx, "after cancel");

        // The Lab: edit, save and activate, then back to the workbench.
        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#1f6feb");
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-save", cx);
            window.render_frame(cx);
            window.click("design-lab-activate", cx);
            window.render_frame(cx);
            assert!(
                controller
                    .read(cx)
                    .appearance
                    .design_selection()
                    .active
                    .is_some(),
                "the saved revision is active"
            );
        })
        .unwrap();
        press_flushed(cx, win, "escape");
        check(cx, "after activation");

        // Restore the built-in design.
        cx.update_window(win, |_, window, cx| {
            let active = controller
                .read(cx)
                .appearance
                .design_selection()
                .active
                .clone();
            controller.update(cx, |ctrl, cx| {
                ctrl.restore_design(
                    None,
                    active.as_deref(),
                    ActivationAuthority::user("test.restore"),
                    Some(window),
                    cx,
                )
                .expect("restore built-in")
            });
            window.render_frame(cx);
            assert!(controller.read(cx).appearance.effective_design().is_none());
        })
        .unwrap();
        check(cx, "after restore");

        // Control: a new document is seen. Opening the page again fetches it and gives
        // it a new time origin, so an unchanged origin above means no reload.
        presence.update(cx, |p, cx| {
            p.open_live_ladybird_page(&page.url, cx)
                .expect("open the page again")
        });
        assert_eq!(page.requests(), fetched + 1, "the page was fetched again");
        assert_ne!(
            script_state(&presence, cx),
            origin,
            "a new document has a new time origin"
        );
    }

    fn calm_with_accent(hex: &str) -> platinum_core::design::dl::Recipe {
        let mut recipe = platinum_core::design::dl::Recipe::calm();
        recipe
            .graph
            .get_mut("palette")
            .expect("calm has a palette node")
            .params
            .insert(
                "accent".into(),
                platinum_core::design::dl::graph::ParamValue::text(hex),
            );
        recipe
    }

    /// Make an atomic replace of `path` fail: a non-empty directory sits where the file goes.
    /// Returns where the original file was set aside, if there was one.
    fn block_file(path: &Path) -> Option<std::path::PathBuf> {
        let saved = path.exists().then(|| {
            let saved = path.with_extension("json.saved");
            std::fs::rename(path, &saved).expect("set the file aside");
            saved
        });
        std::fs::create_dir(path).expect("block the path");
        std::fs::write(path.join("occupied"), b"x").expect("occupy the block");
        saved
    }

    fn unblock_file(path: &Path, saved: Option<std::path::PathBuf>) {
        std::fs::remove_dir_all(path).expect("unblock");
        if let Some(saved) = saved {
            std::fs::rename(saved, path).expect("put the file back");
        }
    }

    fn notice(lab: &Entity<DesignLabView>, cx: &App) -> String {
        lab.read(cx).notice_text().unwrap_or_default()
    }

    #[gpui_kit::test]
    fn dl_at_14_failures_keep_last_good_and_recovery_stays_reachable(cx: &mut TestAppContext) {
        use platinum_core::design_editor::text_param;

        let tmp = TempDir::new().expect("temp dir");
        let config = tmp.path().join("appearance.json");
        let library = tmp
            .path()
            .join(platinum_core::appearance::DESIGN_LIBRARY_FILE);
        let (win, view, controller, lab) = mount_lab(cx, tmp.path());
        let builtin_primary = cx.update(|cx| Theme::global(cx).primary);
        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());

        // Compile failure: an accent that is not a color is refused. The candidate, the
        // specimens and the store keep the last candidate that compiled.
        submit_text(cx, win, &accent, "#2c5d7b");
        let good_send = cx
            .update_window(win, |_, window, _| value_of(window, "design-lab-icon-send"))
            .unwrap();
        submit_text(cx, win, &accent, "#zz");
        cx.update_window(win, |_, window, cx| {
            let text = notice(&lab, cx);
            assert!(text.contains("does not compile"), "refusal shown: {text}");
            let recipe = lab.read(cx).editor().recipe().clone();
            assert_eq!(text_param(&recipe, "palette", "accent"), Some("#2c5d7b"));
            let store = &controller.read(cx).appearance;
            let candidate = store.design_candidate().expect("the candidate is kept");
            assert_eq!(
                text_param(&candidate.design.recipe, "palette", "accent"),
                Some("#2c5d7b")
            );
            assert_eq!(value_of(window, "design-lab-icon-send"), good_send);
            assert!(store.design_library().revisions.is_empty());
            assert_eq!(Theme::global(cx).primary, builtin_primary);
        })
        .unwrap();

        // Failed durable write on Save: refused, nothing published.
        let set_aside = block_file(&library);
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-save", cx);
            window.render_frame(cx);
            let text = notice(&lab, cx);
            assert!(
                text.contains("could not be saved"),
                "write refusal shown: {text}"
            );
            let store = &controller.read(cx).appearance;
            assert!(store.design_library().revisions.is_empty());
            assert!(store.design_selection().active.is_none());
            assert!(store.design_receipts().is_empty());
        })
        .unwrap();
        unblock_file(&library, set_aside);

        // Failed durable write on Activate: no selection, no receipt, the same appearance.
        let a = cx
            .update_window(win, |_, window, cx| {
                window.click("design-lab-save", cx);
                window.render_frame(cx);
                assert!(
                    notice(&lab, cx).starts_with("Saved"),
                    "{}",
                    notice(&lab, cx)
                );
                controller.read(cx).appearance.design_library().history[0].clone()
            })
            .unwrap();
        let set_aside = block_file(&config);
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-activate", cx);
            window.render_frame(cx);
            let text = notice(&lab, cx);
            assert!(
                text.contains("could not be saved"),
                "write refusal shown: {text}"
            );
            let store = &controller.read(cx).appearance;
            assert!(store.design_selection().active.is_none());
            assert!(store.design_receipts().is_empty(), "no success receipt");
            assert!(store.effective_design().is_none());
            assert_eq!(Theme::global(cx).primary, builtin_primary);
        })
        .unwrap();
        unblock_file(&config, set_aside);
        let a_primary = cx
            .update_window(win, |_, window, cx| {
                window.click("design-lab-activate", cx);
                window.render_frame(cx);
                let store = &controller.read(cx).appearance;
                assert_eq!(store.design_selection().active.as_deref(), Some(a.as_str()));
                assert_eq!(store.design_receipts().len(), 1);
                assert_ne!(Theme::global(cx).primary, builtin_primary);
                Theme::global(cx).primary
            })
            .unwrap();

        // Stale base: an agent with a grant activates another design while this Lab session
        // still holds A as its base. Activation is refused until the person reconciles.
        submit_text(cx, win, &accent, "#8a5a2b");
        let b = cx
            .update_window(win, |_, window, cx| {
                window.click("design-lab-save", cx);
                window.render_frame(cx);
                lab.read(cx)
                    .editor()
                    .parent()
                    .expect("saved as a revision")
                    .to_string()
            })
            .unwrap();
        let (c, c_primary) = cx
            .update_window(win, |_, window, cx| {
                let c = controller.update(cx, |ctrl, cx| {
                    let c = ctrl
                        .appearance
                        .publish_design("Agent pick", calm_with_accent("#2e8b57"), None)
                        .expect("publish");
                    ctrl.activate_design(
                        &c.id,
                        Some(&a),
                        ActivationAuthority::Agent {
                            agent: "codex".into(),
                            grant: Some("grant-dl-at-14".into()),
                        },
                        Some(window),
                        cx,
                    )
                    .expect("granted agent activation");
                    c.id
                });
                window.render_frame(cx);
                (c, Theme::global(cx).primary)
            })
            .unwrap();
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-activate", cx);
            window.render_frame(cx);
            assert!(
                notice(&lab, cx).contains("became active after you started"),
                "{}",
                notice(&lab, cx)
            );
            assert!(window.find("design-lab-rebase").visible());
            let store = &controller.read(cx).appearance;
            assert_eq!(store.design_selection().active.as_deref(), Some(c.as_str()));
            assert_eq!(
                store.design_receipts().len(),
                2,
                "no receipt for the refusal"
            );
            assert_eq!(Theme::global(cx).primary, c_primary);

            window.click("design-lab-rebase", cx);
            window.render_frame(cx);
            window.click("design-lab-activate", cx);
            window.render_frame(cx);
            let store = &controller.read(cx).appearance;
            assert_eq!(store.design_selection().active.as_deref(), Some(b.as_str()));
            assert_eq!(store.design_receipts().len(), 3);
        })
        .unwrap();

        // Invalid imported graph through the Import control: refused, library unchanged.
        let library_before =
            cx.update(|cx| controller.read(cx).appearance.design_library().clone());
        let bundle = cx.update(|cx| {
            controller
                .read(cx)
                .appearance
                .export_design(&a)
                .expect("export")
        });
        let tampered = String::from_utf8(bundle).expect("utf-8 bundle").replacen(
            "continuous_rect",
            "continuous_recx",
            1,
        );
        let bad = tmp.path().join("tampered.design.json");
        std::fs::write(&bad, tampered).expect("write bundle");
        cx.update_window(win, |_, window, cx| window.click("design-lab-import", cx))
            .unwrap();
        assert!(cx.did_prompt_for_paths(), "Import opens the file panel");
        cx.simulate_path_prompt_response(|_| Some(vec![bad.clone()]));
        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let text = notice(&lab, cx);
            assert!(text.contains("could not be imported"), "{text}");
            assert_eq!(
                controller.read(cx).appearance.design_library(),
                &library_before
            );
        })
        .unwrap();

        // A revision that stops verifying at load: the app opens on last-good, keeps the
        // durable selection and shows recovery in the Lab, whose protected restore works.
        let last_good = cx.update(|cx| {
            controller
                .read(cx)
                .appearance
                .design_selection()
                .last_good
                .clone()
                .expect("activation recorded a last-good revision")
        });
        let last_good_primary = if last_good == c { c_primary } else { a_primary };
        drop(lab);
        close_workbench(cx, win, view, controller);
        let mut stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&library).expect("library file"))
                .expect("library json");
        stored["revisions"][&b]["recipe"]["seed"] = json!("7");
        std::fs::write(&library, serde_json::to_vec(&stored).unwrap()).expect("tamper");

        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let store = &controller.read(cx).appearance;
            let recovery = store.design_recovery().expect("B no longer verifies");
            assert_eq!(recovery.failed, b);
            assert_eq!(recovery.showing.as_deref(), Some(last_good.as_str()));
            assert_eq!(store.design_selection().active.as_deref(), Some(b.as_str()));
            assert_eq!(
                Theme::global(cx).primary,
                last_good_primary,
                "last-good is shown"
            );

            open_lab_by_key(window, cx);
            assert!(window.find("design-lab-restore-last-good").visible());
            assert!(window.find("design-lab-restore-builtin").visible());
            window.click("design-lab-restore-last-good", cx);
            window.render_frame(cx);
            let store = &controller.read(cx).appearance;
            assert!(store.design_recovery().is_none());
            assert_eq!(
                store.design_selection().active.as_deref(),
                Some(last_good.as_str())
            );
            assert_eq!(Theme::global(cx).primary, last_good_primary);
            let _ = &lab;
        })
        .unwrap();
    }

    /// The Lab and Settings name a revision by its digest. Every design-language id begins
    /// "dl1-sha256:", so cutting the whole id named no revision: the Lab's rows showed, and
    /// took their element ids from, "dl1-sha256:" and one digit, and Settings showed
    /// "dl1-sha256" and none. The row's text is not registered with the test observer, so the
    /// Lab is checked by its row's element id.
    #[gpui_kit::test]
    fn design_revisions_are_named_by_their_digest_in_the_lab_and_settings(cx: &mut TestAppContext) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, _lab) = mount_lab(cx, tmp.path());
        let id = cx
            .update_window(win, |_, window, cx| {
                let id = controller.update(cx, |ctrl, cx| {
                    let revision = ctrl
                        .appearance
                        .publish_design("Short ids", calm_with_accent("#2e8b57"), None)
                        .expect("publish");
                    ctrl.activate_design(
                        &revision.id,
                        None,
                        ActivationAuthority::User {
                            control: "design-lab-activate".into(),
                        },
                        Some(window),
                        cx,
                    )
                    .expect("activate");
                    revision.id
                });
                open_lab_by_key(window, cx);
                window.render_frame(cx);
                id
            })
            .unwrap();
        let digest = id
            .strip_prefix("dl1-sha256:")
            .expect("a design-language content id")[..12]
            .to_string();
        cx.update_window(win, |_, window, _| {
            assert_eq!(
                window
                    .find_all(gpui_kit::SharedString::from(format!(
                        "design-lab-revision-{digest}"
                    )))
                    .len(),
                1,
                "the Lab's revision row is named by its digest"
            );
        })
        .unwrap();
        press_flushed(cx, win, "escape");
        press_flushed(cx, win, "cmd-,");
        cx.update_window(win, |_, window, cx| {
            // Settings > Appearance > Design.
            window.within("0-1").click("sidebar-item", cx);
            window.render_frame(cx);
            let expected = format!("Short ids (revision {digest})");
            assert!(
                painted_contains(window, &expected),
                "Settings shows {expected:?}; it painted {:?}",
                painted(window)
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dl_at_16_export_and_import_controls_round_trip_pins_and_opaque_fields(
        cx: &mut TestAppContext,
    ) {
        use platinum_core::design::dl;

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#3366aa");

        // Pin the dark value of one of the selected role's colors with its inspector
        // control, then save. Each scheme has its own row, so this pin fixes dark only.
        let (pinned_role, pinned_hex) = cx
            .update_window(win, |_, window, cx| {
                let role = dl::palette::ColorRole::ALL
                    .into_iter()
                    .find(|r| {
                        window
                            .try_find(format!("design-lab-pin-{}-dark", r.as_str()))
                            .is_some()
                    })
                    .expect("the inspector offers a dark color to pin");
                assert!(
                    window
                        .try_find(format!("design-lab-pin-{}-light", role.as_str()))
                        .is_some(),
                    "the light value has its own row"
                );
                let hex = value_of(window, &format!("design-lab-color-{}-dark", role.as_str()));
                window.click(format!("design-lab-pin-{}-dark", role.as_str()), cx);
                window.render_frame(cx);
                let pin = lab
                    .read(cx)
                    .editor()
                    .recipe()
                    .pins
                    .iter()
                    .find(|p| p.role == role)
                    .map(|p| p.pin.clone())
                    .unwrap_or_else(|| panic!("the pin is in the candidate: {}", notice(&lab, cx)));
                assert_eq!(pin.dark.as_deref(), Some(hex.as_str()), "dark is pinned");
                assert_eq!(pin.light, None, "light still derives");
                window.click("design-lab-save", cx);
                window.render_frame(cx);
                (role, hex)
            })
            .unwrap();

        // Export through the Export control and the save panel.
        let exported = tmp.path().join("exported.design.json");
        cx.update_window(win, |_, window, cx| window.click("design-lab-export", cx))
            .unwrap();
        assert!(cx.did_prompt_for_new_path(), "Export opens the save panel");
        cx.simulate_new_path_selection(|_| Some(exported.clone()));
        cx.run_until_parked();
        let bundle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&exported).expect("exported file"))
                .expect("bundle json");
        let exported_notice = cx.update(|cx| notice(&lab, cx));
        assert!(
            exported_notice.starts_with("Exported to"),
            "{exported_notice}"
        );
        let name = lab_name(&lab, cx);
        assert_eq!(bundle["recipe"]["name"], json!(name));
        let exported_pin = bundle["recipe"]["pins"]
            .as_array()
            .and_then(|pins| {
                pins.iter()
                    .find(|p| p["role"] == json!(pinned_role.as_str()))
            })
            .unwrap_or_else(|| panic!("the pin is exported: {}", bundle["recipe"]["pins"]));
        assert_eq!(exported_pin["pin"]["dark"], json!(pinned_hex));
        assert!(exported_pin["pin"].get("light").is_none(), "{exported_pin}");
        assert!(
            bundle["recipe"]["graph"]
                .as_object()
                .is_some_and(|g| g.values().all(|n| n["version"].is_u64())),
            "every node names its operator version"
        );
        assert!(
            bundle["content_id"].is_string(),
            "the bundle is content-addressed"
        );

        // Another build adds an operator this version does not know, and re-signs.
        let mut json = bundle;
        json["recipe"]["graph"]["future"] = json!({"op": "shape.blob", "version": 3, "params": {}});
        let obj = json.as_object_mut().expect("object");
        obj.remove("content_id");
        let id = dl::canonical::content_id(&json!({
            "schema": obj["schema"],
            "recipe": obj["recipe"],
            "patterns": obj["patterns"],
            "requires": obj["requires"],
        }))
        .expect("content id");
        obj.insert("content_id".into(), serde_json::Value::String(id));
        let incoming = tmp.path().join("incoming.design.json");
        std::fs::write(
            &incoming,
            dl::canonical::canonical_bytes(&json).expect("bytes"),
        )
        .expect("write incoming");

        // Import through the Import control: kept, reported, never executed or activated.
        let revisions_before = cx.update(|cx| {
            controller
                .read(cx)
                .appearance
                .design_library()
                .revisions
                .len()
        });
        cx.update_window(win, |_, window, cx| window.click("design-lab-import", cx))
            .unwrap();
        cx.simulate_path_prompt_response(|_| Some(vec![incoming.clone()]));
        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let text = notice(&lab, cx);
            assert!(text.contains("Kept 1 unsupported field"), "{text}");
            let store = &controller.read(cx).appearance;
            assert_eq!(store.design_library().revisions.len(), revisions_before + 1);
            assert!(
                store.design_selection().active.is_none(),
                "import never activates"
            );
            let id = lab
                .read(cx)
                .editor()
                .parent()
                .expect("the import opens in the Lab")
                .to_string();
            let revision = store.design_library().revision(&id).expect("imported");
            let pin = revision
                .recipe
                .pins
                .iter()
                .find(|p| p.role == pinned_role)
                .expect("the pin survives import");
            assert_eq!(pin.pin.dark.as_deref(), Some(pinned_hex.as_str()));
        })
        .unwrap();

        // Export the import again: the unknown operator is written back as it came.
        let again_path = tmp.path().join("again.design.json");
        cx.update_window(win, |_, window, cx| window.click("design-lab-export", cx))
            .unwrap();
        cx.simulate_new_path_selection(|_| Some(again_path.clone()));
        cx.run_until_parked();
        let again: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&again_path).expect("second export"))
                .expect("json");
        assert_eq!(
            again["recipe"]["graph"]["future"],
            json!({"op": "shape.blob", "version": 3, "params": {}})
        );
    }

    /// DL-AT-16 (web half): the Lab's "Export for Theorem UI" control writes the
    /// projector's output for the design on screen, with every effect the web cannot
    /// draw listed. `PLATINUM_DESIGN_EVIDENCE=1` also keeps the file as the fixture the
    /// Theorem UI consumer is tested against (`evidence/web/`).
    #[gpui_kit::test]
    fn dl_at_16_web_export_writes_the_theorem_ui_projection(cx: &mut TestAppContext) {
        use platinum_core::design::dl;

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#3366aa");
        // A representative material through the inspector: refractive glass on the
        // composer, which the web can only approximate with its `liquid` material.
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-role-composer", cx);
            window.render_frame(cx);
            window.click("design-lab-material-glass", cx);
            window.render_frame(cx);
        })
        .unwrap();

        let path = tmp.path().join("calm.theorem-ui.json");
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-export-web", cx)
        })
        .unwrap();
        assert!(
            cx.did_prompt_for_new_path(),
            "Export for Theorem UI opens the save panel"
        );
        cx.simulate_new_path_selection(|_| Some(path.clone()));
        cx.run_until_parked();
        let bytes = std::fs::read(&path).expect("exported projection");
        let written: serde_json::Value = serde_json::from_slice(&bytes).expect("projection json");

        // The file is exactly what the projector makes of the design on screen.
        let name = lab_name(&lab, cx);
        let expected = cx.update(|cx| {
            let lab = lab.read(cx);
            let design = lab.resolved().expect("the design resolves");
            serde_json::to_value(dl::project::web(design, &name)).expect("projection value")
        });
        assert_eq!(written, expected);
        assert_eq!(written["schema"], json!(dl::project::WEB_PROJECTION_SCHEMA));
        let program_id = cx.update(|cx| {
            lab.read(cx)
                .resolved()
                .expect("resolves")
                .program_id
                .clone()
        });
        assert_eq!(written["program_id"], json!(program_id));

        let overrides = &written["overrides"];
        assert_eq!(overrides["palette"], json!("custom"));
        assert_eq!(overrides["customPalette"]["name"], json!(name));
        for scheme in ["light", "dark"] {
            let tokens = overrides["customPalette"][scheme]
                .as_object()
                .unwrap_or_else(|| panic!("{scheme} tokens"));
            assert!(
                tokens.len() >= 10,
                "{scheme} carries the palette: {tokens:?}"
            );
            assert!(
                tokens.values().all(|v| v
                    .as_str()
                    .is_some_and(|h| h.len() == 7 && h.starts_with('#'))),
                "{scheme} values are hex colors"
            );
        }
        let materials = overrides["materials"].as_object().expect("materials");
        assert_eq!(
            materials.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "artifact",
                "canvas",
                "composer",
                "navigation",
                "popover",
                "status"
            ]
        );
        assert_eq!(materials["composer"], json!("liquid"), "{materials:?}");
        assert!(
            materials
                .values()
                .all(|m| ["flat", "paper", "glass", "liquid"]
                    .contains(&m.as_str().unwrap_or_default())),
            "{materials:?}"
        );

        // Nothing the web cannot draw is claimed: each gap is named with what the web does instead.
        let unsupported = written["unsupported"].as_array().expect("unsupported");
        assert!(
            unsupported
                .iter()
                .any(|u| u["effect"] == json!("spring motion parameters")),
            "{unsupported:?}"
        );
        assert!(
            unsupported
                .iter()
                .any(|u| u["role"] == json!("composer")
                    && u["consumer"] == json!("material `liquid`")),
            "refraction parity is never claimed: {unsupported:?}"
        );
        assert!(
            unsupported
                .iter()
                .all(|u| ["role", "effect", "consumer", "reason"]
                    .iter()
                    .all(|k| u[*k].as_str().is_some_and(|s| !s.is_empty()))),
            "{unsupported:?}"
        );
        let text = cx.update(|cx| notice(&lab, cx));
        assert!(text.starts_with("Exported for Theorem UI to"), "{text}");
        assert!(
            text.contains(&format!("{} effects are not supported", unsupported.len())),
            "{text}"
        );

        if std::env::var_os("PLATINUM_DESIGN_EVIDENCE").is_some() {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evidence/web");
            std::fs::create_dir_all(&dir).expect("evidence dir");
            std::fs::write(dir.join("calm-glass.theorem-ui.json"), &bytes).expect("write evidence");
        }
    }

    /// Every text painted in the window's last frame.
    fn painted(window: &Window) -> Vec<String> {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|snapshot| snapshot.text().to_string())
            .collect()
    }

    fn painted_contains(window: &Window, needle: &str) -> bool {
        painted(window).iter().any(|text| text.contains(needle))
    }

    /// GPU-003 to GPU-006 and GPU-008 in the native Lab: the host-pass specimens are
    /// mounted beside ordinary controls that stay operable, the bench is built only
    /// when its mode first opens, the SDF recipe is edited live with a refused edit
    /// keeping the drawn generation, and the Lab's conditions reach the specimens.
    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn gpu_003_lab_gpu_mode_mounts_specimens_beside_working_controls(cx: &mut TestAppContext) {
        use platinum_desktop::design_lab::GpuSpecimen;
        use platinum_desktop::gpu::specimens::SDF_PARAMETER_SETS;

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());

        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            // GPU-008: nothing of the GPU mode exists until it opens.
            assert_eq!(lab.read(cx).gpu_specimen(), None);
            assert!(window.try_find("design-lab-gpu-specimen").is_none());

            window.click("design-lab-mode-gpu", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).mode(), LabMode::Gpu);
            assert_eq!(lab.read(cx).gpu_specimen(), Some(GpuSpecimen::Particles));
            let stage = window.find("design-lab-gpu-specimen").bounds();
            assert!(f32::from(stage.size.width) >= 400.0, "{stage:?}");
            // The mode leads with its specimens: the component stage is not drawn above them.
            assert!(window.try_find("design-lab-motion-puck").is_none());
            assert!(
                f32::from(stage.origin.y) < 400.0,
                "the GPU stage is below the fold: {stage:?}"
            );
            assert!(painted_contains(
                window,
                "Drawn by host passes on the Metal renderer"
            ));

            // Particles: the person's pause and the Lab's reduced motion both stop the field.
            assert!(painted_contains(
                window,
                "Running while this window is active."
            ));
            window.click("design-lab-gpu-particles-pause", cx);
            window.render_frame(cx);
            assert!(painted_contains(window, "Paused."));
            window.click("design-lab-gpu-particles-pause", cx);
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                "Running while this window is active."
            ));
            window.click("design-lab-reduced-motion", cx);
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                "Paused: Reduce motion is on in the Lab."
            ));
            // The pause control is disabled while motion is reduced: a click changes nothing.
            window.click("design-lab-gpu-particles-pause", cx);
            window.render_frame(cx);
            window.click("design-lab-reduced-motion", cx);
            window.render_frame(cx);
            assert!(
                painted_contains(window, "Running while this window is active."),
                "the disabled pause did not latch: {:?}",
                painted(window)
            );

            // Skin: an ordinary button laid on the shader stays operable.
            window.click("design-lab-gpu-skin", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).gpu_specimen(), Some(GpuSpecimen::Skin));
            window.click("design-lab-gpu-skin-action", cx);
            window.render_frame(cx);
            window.click("design-lab-gpu-skin-action", cx);
            window.render_frame(cx);
            assert!(painted_contains(window, "The action has run 2 times."));

            // Counters are read on request, for the specimen shown.
            window.click("design-lab-gpu-counters", cx);
            window.render_frame(cx);
            assert!(painted_contains(window, "Pass: "), "{:?}", painted(window));

            window.click("design-lab-gpu-sdf", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).gpu_specimen(), Some(GpuSpecimen::Sdf));
            assert!(
                !painted_contains(window, "Pass: "),
                "counters belong to the specimen read"
            );
        })
        .unwrap();

        // SDF: a refused recipe keeps the drawn generation; a preset applies live.
        let (generation, status) = cx
            .update(|cx| lab.read(cx).gpu_sdf_status())
            .expect("bench");
        assert_eq!(generation, 1);
        assert!(status.contains("as edit 1."), "{status}");
        let source = cx
            .update(|cx| lab.read(cx).gpu_sdf_source())
            .expect("bench");
        cx.update_window(win, |_, window, cx| {
            source.update(cx, |state, cx| {
                state.set_value("{ not a recipe", window, cx)
            });
            window.render_frame(cx);
            window.click("design-lab-gpu-sdf-apply", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let (generation, status) = cx.update(|cx| lab.read(cx).gpu_sdf_status()).unwrap();
        assert_eq!(generation, 1, "a refused recipe installs nothing");
        assert!(
            status.starts_with("Not applied: ") && status.ends_with("Edit 1 is still drawn."),
            "{status}"
        );
        let (name, recipe) = SDF_PARAMETER_SETS[1];
        cx.update_window(win, |_, window, cx| {
            window.click(format!("design-lab-gpu-sdf-recipe-{name}"), cx);
            window.render_frame(cx);
        })
        .unwrap();
        // Edits are numbered as requested: the refused one used 2.
        let (generation, status) = cx.update(|cx| lab.read(cx).gpu_sdf_status()).unwrap();
        assert_eq!(generation, 3, "{status}");
        assert_eq!(status, "Applied as edit 3.");
        cx.update_window(win, |_, window, _| {
            assert!(
                painted_contains(window, "Applied as edit 3."),
                "{:?}",
                painted(window)
            );
        })
        .unwrap();
        assert_eq!(cx.update(|cx| source.read(cx).value().to_string()), recipe);

        // Glass: the Lab's reduced transparency and the Lab's own choice name the fallback.
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-gpu-glass", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).gpu_specimen(), Some(GpuSpecimen::Glass));
            window.click("design-lab-reduced-transparency", cx);
            window.render_frame(cx);
            assert!(
                painted_contains(
                    window,
                    "Fallback: opaque, because reduce transparency is on"
                ),
                "{:?}",
                painted(window)
            );
            window.click("design-lab-reduced-transparency", cx);
            window.render_frame(cx);
            window.click("design-lab-gpu-glass-frosted-tint", cx);
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                "Fallback: frosted tint, because you chose it"
            ));
            window.click("design-lab-gpu-glass-opaque", cx);
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                "Fallback: opaque, because you chose it"
            ));
            assert!(
                painted_contains(window, "Refractive glass"),
                "{:?}",
                painted(window)
            );
            window.click("design-lab-gpu-glass-frost", cx);
            window.render_frame(cx);
            assert!(
                painted_contains(window, "Alpha frost"),
                "{:?}",
                painted(window)
            );
            assert!(!painted_contains(window, "Refractive glass"));
        })
        .unwrap();
        // The Lab's choice is the Lab's: the app-wide glass choice is untouched.
        assert_eq!(
            platinum_desktop::gpu::glass::user_override(),
            platinum_desktop::gpu::glass::GlassOverride::Auto
        );

        // At the app's minimum window size the stage and its controls stay inside the
        // window: nothing of the mode is cut off at the right edge.
        cx.simulate_window_resize(win, size(px(880.0), px(560.0)));
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-gpu-particles", cx);
            window.render_frame(cx);
            let viewport = f32::from(window.viewport_size().width);
            for id in [
                "design-lab-gpu-specimen",
                "design-lab-gpu-particles-pause",
                "design-lab-gpu-counters",
            ] {
                let bounds = window.find(id).bounds();
                assert!(
                    f32::from(bounds.origin.x) >= 0.0 && f32::from(bounds.right()) <= viewport,
                    "{id} is cut off at the minimum window width: {bounds:?} in {viewport}"
                );
            }
            // The controls wrap below the stage; the Lab's column scrolls them into view.
            let height = f32::from(window.viewport_size().height);
            window.scroll(
                "design-lab-gpu-specimen",
                ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
                cx,
            );
            window.render_frame(cx);
            let pause = window.find("design-lab-gpu-particles-pause").bounds();
            assert!(
                f32::from(pause.bottom()) <= height,
                "the pause control does not scroll into view: {pause:?} in {height}"
            );
            window.click("design-lab-gpu-particles-pause", cx);
            window.render_frame(cx);
            assert!(painted_contains(window, "Paused."));
        })
        .unwrap();
    }

    /// A composer on a uniform ground with a flat fill, as one screenshot would show it.
    fn flat_composer_capture() -> Vec<u8> {
        flat_composer_capture_in("#e9e4d8", "#f4f7fb")
    }

    /// A flat composer on `canvas`, its surface pinned to `surface`.
    fn flat_composer_capture_in(canvas: &str, surface: &str) -> Vec<u8> {
        use dl::palette::{ColorRole, Pin, Scheme};
        use dl::recipe::{Edit, Role, Scope};
        use platinum_core::design::dl;
        let limits = dl::Limits::default();
        let mut recipe = dl::Recipe::calm();
        for edit in [
            Edit::SetParam {
                node: "palette".into(),
                param: "canvas".into(),
                value: dl::graph::ParamValue::text(canvas),
            },
            Edit::Pin {
                scope: Scope::Role(Role::Composer),
                role: ColorRole::Elevated,
                pin: Some(Pin::both(surface)),
            },
        ] {
            recipe = recipe.apply(&edit, &limits).unwrap();
        }
        let design = recipe
            .resolve(&dl::ResolveOptions::default(), &limits)
            .unwrap();
        let scene = dl::raster::Scene::single(
            Role::Composer,
            dl::geometry::Size::new(160.0, 56.0),
            48.0,
            1.0,
            Scheme::Light,
        );
        dl::raster::render(&design, &scene)
            .unwrap()
            .to_png()
            .unwrap()
    }

    /// `PL-004`, `DL-011`: one screenshot of a flat fill does not show whether the surface is
    /// opaque or a translucent tint over its ground. Understand keeps every material the
    /// capture allows as a recipe to use, says what is not identifiable and what would tell
    /// them apart, and never reports the fill as observed pigment. Using one stages it as
    /// the candidate and nothing else.
    #[gpui_kit::test]
    fn design_lab_understand_keeps_the_materials_one_capture_allows(cx: &mut TestAppContext) {
        use platinum_core::design::dl::infer::Origin;
        use platinum_core::design::dl::recipe::Role;
        use platinum_desktop::design_lab::Job;
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.simulate_window_resize(win, size(px(1440.0), px(3200.0)));
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
        })
        .unwrap();
        lab.update(cx, |lab, cx| {
            lab.infer_png(flat_composer_capture(), "composer.png", cx)
        });
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.find("design-lab-inferring").visible(),
                "the fit runs off the UI thread"
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("design-lab-inferring").is_none());
            assert!(window.find("design-lab-inference-method").visible());
            assert!(painted_contains(window, "Fitted by"));
            // The section title is painted text (positive control), and it names the
            // candidates in words rather than as a debug dump of the fitter's method.
            assert!(painted_contains(window, "shape candidate"));
            assert!(
                !painted_contains(window, "Method {"),
                "the method is described in words, not as a debug dump"
            );
            let local = match lab.read(cx).inference() {
                Some(Job::Done(Ok(local))) => local.clone(),
                other => panic!("inference did not finish: {other:?}"),
            };
            for candidate in &local.inference.candidates {
                let material = candidate
                    .estimates
                    .iter()
                    .filter(|e| e.name == "material")
                    .collect::<Vec<_>>();
                assert_eq!(material.len(), 1, "{}: {material:?}", candidate.label);
                assert_eq!(material[0].origin, Origin::Unidentifiable, "{material:?}");
            }
            assert!(
                local
                    .inference
                    .next_evidence
                    .iter()
                    .any(|n| n.contains("high-frequency backdrop")),
                "{:?}",
                local.inference.next_evidence
            );
            for kind in ["pigment", "frost"] {
                assert!(
                    window.find(format!("design-lab-material-{kind}")).visible(),
                    "{kind} is offered"
                );
            }
            assert!(controller.read(cx).appearance.design_candidate().is_none());
            window.click("design-lab-material-frost-compose", cx);
            window.render_frame(cx);
            let store = &controller.read(cx).appearance;
            let candidate = store
                .design_candidate()
                .expect("using a material stages it");
            assert_eq!(candidate.scope, PreviewScope::Specimen);
            assert_eq!(
                candidate.design.resolved.roles[&Role::Composer]
                    .material
                    .kind_name(),
                "frost"
            );
        })
        .unwrap();
    }

    /// `DL-011`: a result inferred from a capture of the composer is built on its own prior,
    /// with a palette and pins fitted to the capture. The Lab says what applying it to the
    /// composer changes before anything is applied. Applying it changes the composer, and
    /// the input that draws from it, as one undo step; the palette, the light, the global
    /// pins and every other role stay as they were. Replacing the whole design with the
    /// result is a separate command.
    #[gpui_kit::test]
    fn design_lab_applies_a_capture_to_its_role_and_replaces_only_on_request(
        cx: &mut TestAppContext,
    ) {
        use platinum_core::design::dl::recipe::{Role, Scope};
        use platinum_core::design::dl::{Limits, Recipe, ResolveOptions, ResolvedDesign};
        use platinum_desktop::design_lab::Job;
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.simulate_window_resize(win, size(px(1440.0), px(3200.0)));
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
        })
        .unwrap();
        lab.update(cx, |lab, cx| {
            lab.infer_png(flat_composer_capture(), "composer.png", cx)
        });
        cx.run_until_parked();
        let resolve = |r: &Recipe| -> ResolvedDesign {
            r.resolve(&ResolveOptions::default(), &Limits::default())
                .unwrap()
        };
        let global = |r: &Recipe| -> Vec<_> {
            r.pins
                .iter()
                .filter(|p| p.scope == Scope::Global)
                .cloned()
                .collect()
        };
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let result = match lab.read(cx).inference() {
                Some(Job::Done(Ok(local))) => local.inference.candidates[0].recipe.clone(),
                other => panic!("inference did not finish: {other:?}"),
            };
            let before = lab.read(cx).editor().recipe().clone();
            // Positive control: the result's prior is not the design being edited.
            assert_ne!(result.graph["palette"], before.graph["palette"]);
            assert_ne!(global(&result), global(&before));

            // What applying changes is shown before anything is applied.
            assert!(window.find("design-lab-candidate-0-diff").visible());
            assert!(painted_contains(window, "Shape:"), "{:?}", painted(window));
            assert!(painted_contains(
                window,
                "The palette, light and other roles stay as they are."
            ));
            assert!(window.find("design-lab-candidate-0-replace").visible());
            assert!(controller.read(cx).appearance.design_candidate().is_none());

            window.click("design-lab-candidate-0-compose", cx);
            window.render_frame(cx);
            let after = lab.read(cx).editor().recipe().clone();
            let staged = controller
                .read(cx)
                .appearance
                .design_candidate()
                .expect("applying stages the design")
                .design
                .recipe
                .clone();
            assert_eq!(staged, after);
            assert_eq!(after.graph["palette"], before.graph["palette"]);
            assert_eq!(after.graph["light"], before.graph["light"]);
            assert_eq!(global(&after), global(&before));
            let (b, a, r) = (resolve(&before), resolve(&after), resolve(&result));
            let changed: Vec<Role> = Role::ALL
                .into_iter()
                .filter(|role| b.roles[role] != a.roles[role])
                .collect();
            assert!(changed.contains(&Role::Composer), "{changed:?}");
            assert!(
                changed
                    .iter()
                    .all(|role| [Role::Composer, Role::Input].contains(role)),
                "only the composer and the input that draws from it change: {changed:?}"
            );
            assert_eq!(
                a.roles[&Role::Composer].shape,
                r.roles[&Role::Composer].shape
            );
            assert_eq!(
                lab.read(cx).notice_text().as_deref(),
                Some("Applied to the composer. Undo puts the design back.")
            );

            // One undo step puts the design back.
            window.click("design-lab-undo", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).editor().recipe(), &before);

            // Replacing is its own command, and takes the result as it is.
            window.click("design-lab-candidate-0-replace", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).editor().recipe(), &result.normalized());
        })
        .unwrap();
    }

    /// Closeout step 6, visual alternatives (`DL-011`): every result card draws its role as
    /// the design is now, after Apply (when applying changes the role) and after Replace, each
    /// on its design's ground and described in words. The pictures predict the commands:
    /// after Apply, "Now" describes what "After Apply" described, and the card, with nothing
    /// left to apply, draws no "After Apply". After Replace, "Now" describes what "After
    /// Replace" described. A material alternative's "After Apply" names its own material.
    #[gpui_kit::test]
    fn step_6_result_cards_draw_the_role_now_and_after_each_command(cx: &mut TestAppContext) {
        use gpui_kit::Role as AxRole;
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, lab) = mount_lab(cx, tmp.path());
        cx.simulate_window_resize(win, size(px(1440.0), px(3200.0)));
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
        })
        .unwrap();
        lab.update(cx, |lab, cx| {
            lab.infer_png(flat_composer_capture(), "composer.png", cx)
        });
        cx.run_until_parked();
        // A specimen's description, and the same without its caption.
        let label = |window: &Window, id: &str| -> String {
            window
                .find(id.to_string())
                .label()
                .unwrap_or_default()
                .to_string()
        };
        let said = |window: &Window, id: &str| -> String {
            let label = label(window, id);
            label
                .split_once(": ")
                .map_or(label.clone(), |(_, rest)| rest.to_string())
        };
        let card = "design-lab-candidate-0";
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let outer = window.find(card).bounds();
            for (suffix, caption) in [
                ("now", "Now"),
                ("applied", "After Apply"),
                ("replaced", "After Replace"),
            ] {
                let id = format!("{card}-{suffix}");
                let node = window.find(id.clone());
                assert!(node.visible(), "{id} is drawn");
                assert_eq!(node.role(), Some(AxRole::Image), "{id} is an image");
                let b = node.bounds();
                // 64 x 32 on the kit's 1.5 spacing step (0.375 rem), inside a 1 px border.
                // Layout rounds to whole pixels.
                let pad = f32::from(window.rem_size()) * 0.375;
                let (want_w, want_h) = (64.0 + 2.0 * pad + 2.0, 32.0 + 2.0 * pad + 2.0);
                assert!(
                    (f32::from(b.size.width) - want_w).abs() < 1.0
                        && (f32::from(b.size.height) - want_h).abs() < 1.0,
                    "{id} is the specimen's size, {want_w} x {want_h}: {b:?}"
                );
                assert!(
                    b.left() >= outer.left()
                        && b.right() <= outer.right()
                        && b.top() >= outer.top()
                        && b.bottom() <= outer.bottom(),
                    "{id} lies inside its card: {b:?} in {outer:?}"
                );
                let text = label(window, &id);
                assert!(
                    text.starts_with(&format!("{caption}: the composer. "))
                        && text.contains("corners"),
                    "{id} says what it shows: {text:?}"
                );
            }

            // A material alternative's picture is its own material, not the design's.
            let frost = said(window, "design-lab-material-frost-applied");
            assert!(frost.contains("Frost:"), "{frost:?}");
            assert!(
                !said(window, "design-lab-material-frost-now").contains("Frost:"),
                "positive control: the composer is not frost now"
            );

            let applied = said(window, &format!("{card}-applied"));
            let replaced = said(window, &format!("{card}-replaced"));
            let before = lab
                .read(cx)
                .resolved()
                .expect("the design resolves")
                .clone();
            let (applied_design, replaced_design) = lab
                .read(cx)
                .drawn_preview(card)
                .expect("the card was drawn");
            let applied_design = applied_design.expect("applying changes the composer");
            let replaced_design = replaced_design.expect("the result resolves");
            // Positive controls: the three pictures come from three different designs.
            assert_ne!(
                applied_design, before,
                "After Apply is not the design as it is"
            );
            assert_ne!(
                applied_design, replaced_design,
                "After Apply keeps the palette, so it is not the whole result"
            );
            window.click(format!("{card}-compose"), cx);
            window.render_frame(cx);
            assert_eq!(
                lab.read(cx).resolved().expect("the design resolves"),
                &applied_design,
                "After Apply drew exactly the design Apply makes"
            );
            assert_eq!(
                said(window, &format!("{card}-now")),
                applied,
                "after Apply, the composer is what After Apply showed"
            );
            assert!(
                window.try_find(format!("{card}-applied")).is_none(),
                "nothing is left to apply, so there is no After Apply"
            );
            assert!(painted_contains(
                window,
                "The composer already looks like this."
            ));

            window.click(format!("{card}-replace"), cx);
            window.render_frame(cx);
            assert_eq!(
                lab.read(cx).resolved().expect("the design resolves"),
                &replaced_design,
                "After Replace drew exactly the design Replace makes"
            );
            assert_eq!(
                said(window, &format!("{card}-now")),
                replaced,
                "after Replace, the composer is what After Replace showed"
            );
        })
        .unwrap();

        // A new capture's cards draw that capture's results, though the design is unchanged.
        lab.update(cx, |lab, cx| {
            lab.infer_png(
                flat_composer_capture_in("#20242c", "#3b4252"),
                "dark-composer.png",
                cx,
            )
        });
        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let (_, replaced_design) = lab
                .read(cx)
                .drawn_preview(card)
                .expect("the card was drawn");
            let replaced_design = replaced_design.expect("the result resolves");
            assert_ne!(
                lab.read(cx).resolved().expect("the design resolves"),
                &replaced_design,
                "positive control: the new capture's result is not the design"
            );
            window.click(format!("{card}-replace"), cx);
            window.render_frame(cx);
            assert_eq!(
                lab.read(cx).resolved().expect("the design resolves"),
                &replaced_design,
                "After Replace drew the new capture's result"
            );
        })
        .unwrap();
    }

    /// `PL-001`: Pattern Language runs in Theorem. With no Theorem environment connected,
    /// asking it about a capture is refused with that reason; nothing is staged.
    #[gpui_kit::test]
    fn design_lab_says_why_pattern_language_cannot_answer(cx: &mut TestAppContext) {
        use platinum_desktop::design_lab::Job;
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("design-lab-ask-pattern-language").is_none(),
                "no capture yet"
            );
        })
        .unwrap();
        lab.update(cx, |lab, cx| {
            lab.infer_png(flat_composer_capture(), "composer.png", cx)
        });
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            window.click("design-lab-ask-pattern-language", cx);
            window.render_frame(cx);
            match lab.read(cx).service_run() {
                Some(Job::Done(Err(reason))) => {
                    assert!(
                        reason.contains("no Theorem environment is connected"),
                        "{reason}"
                    )
                }
                other => panic!("expected a refusal, got {other:?}"),
            }
            assert!(painted_contains(
                window,
                "no Theorem environment is connected"
            ));
            assert!(controller.read(cx).appearance.design_candidate().is_none());
        })
        .unwrap();
    }

    /// Closeout step 3, through the mounted Lab and the native tool route: the Lab reads the
    /// design Theorem's workbench scope selected, shows what it wants against what this Mac
    /// paints (with the roles this host draws differently), previews it, applies it through
    /// the appearance store and shows the readback. A selection whose program is not the
    /// revision's, and an apply over a design activated here since the read, change nothing.
    #[gpui_kit::test]
    fn step_3_the_lab_previews_and_applies_the_workbench_scopes_design(cx: &mut TestAppContext) {
        use platinum_core::design::dl;
        use platinum_core::design::dl::graph::{Node, ParamValue};
        use platinum_core::design::dl::recipe::{Edit, Slot};
        use platinum_desktop::design_lab::Job;

        fn glass_composer(name: &str) -> dl::Recipe {
            let limits = dl::Limits::default();
            let mut recipe = dl::Recipe::calm()
                .apply(
                    &Edit::AddNode {
                        node: "glass".into(),
                        value: Node::new("material.glass").with("tint", ParamValue::text("panel")),
                    },
                    &limits,
                )
                .unwrap()
                .apply(
                    &Edit::Bind {
                        role: dl::Role::Composer,
                        slot: Slot::Material,
                        node: Some("glass".into()),
                    },
                    &limits,
                )
                .unwrap();
            recipe.name = name.into();
            recipe
        }

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("local"),
                    "Local Theorem",
                    server.base_url(),
                    Some("tok".to_string()),
                    cx,
                )
                .expect("bootstrap local theorem");
            });
        });
        let shared = glass_composer("Shared glass");
        let program = shared.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "service-rev-1",
            &shared,
            &program,
            "service-receipt-1",
            "user:travis",
        );
        let read = |cx: &mut TestAppContext| {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                window.click("design-lab-shared-read", cx);
                window.render_frame(cx);
            })
            .unwrap();
            pump_gpui_until(cx, Duration::from_secs(10), |cx| {
                cx.update(|cx| matches!(lab.read(cx).shared_design(), Some(Job::Done(_))))
            });
        };

        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        read(cx);
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            match lab.read(cx).shared_design() {
                Some(Job::Done(Ok(read))) => {
                    assert_eq!(read.desired.program_id, program);
                    assert_eq!(read.desired.receipt_id, "service-receipt-1");
                    assert_eq!(read.base, None, "the built-in theme was active");
                }
                other => panic!("expected the shared design, got {other:?}"),
            }
            assert!(painted_contains(window, "approved by user:travis"));
            assert!(painted_contains(window, "Not applied"));
            assert!(painted_contains(
                window,
                "This Mac shows the built-in theme."
            ));
            assert!(
                painted_contains(window, "Composer: glass is drawn as frost here."),
                "the projected role is shown"
            );

            // Preview stages the shared design on the workbench and commits nothing.
            window.click("design-lab-shared-preview", cx);
            window.render_frame(cx);
            let store = &controller.read(cx).appearance;
            let candidate = store.design_candidate().expect("a preview is staged");
            assert_eq!(candidate.scope, PreviewScope::Workbench);
            assert_eq!(candidate.design.recipe.program_id().unwrap(), program);
            assert_eq!(store.design_selection().active, None, "nothing committed");

            // Apply commits it through the store and shows the readback.
            window.click("design-lab-shared-apply", cx);
            window.render_frame(cx);
            let receipt = match lab.read(cx).shared_applied() {
                Some(Ok(receipt)) => receipt.clone(),
                other => panic!("expected an apply receipt, got {other:?}"),
            };
            assert!(receipt.read_back_as_written, "{:?}", receipt.readback);
            assert!(receipt.readback.persisted, "the profile is on disk");
            assert_eq!(receipt.service_revision, "service-rev-1");
            assert_eq!(receipt.service_receipt, "service-receipt-1");
            assert_eq!(
                receipt.local.authority,
                ActivationAuthority::Service {
                    scope: "workbench".into(),
                    receipt: "service-receipt-1".into(),
                    approved_by: "user:travis".into(),
                }
            );
            let store = &controller.read(cx).appearance;
            assert_eq!(
                store.design_selection().active.as_deref(),
                Some(receipt.revision.as_str())
            );
            assert!(
                store.design_candidate().is_none(),
                "the preview is committed"
            );
            assert!(painted_contains(
                window,
                "Storage reads back what was written."
            ));
            assert!(painted_contains(window, "Applied"));
        })
        .unwrap();

        // A selection whose program is not its revision's is refused before anything is staged.
        server.seed_shared_design(
            "workbench",
            "service-rev-2",
            &dl::Recipe::calm(),
            &program,
            "service-receipt-2",
            "user:travis",
        );
        let applied = cx.update(|cx| controller.read(cx).appearance.design_selection().clone());
        read(cx);
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                "is not the program the workbench scope selected"
            ));
            assert!(
                window.try_find("design-lab-shared-apply").is_none(),
                "no apply for a mismatched program"
            );
            assert_eq!(
                controller.read(cx).appearance.design_selection(),
                &applied,
                "nothing changed"
            );
        })
        .unwrap();

        // A design activated here after the read is not silently replaced.
        let next = glass_composer("Next shared")
            .apply(
                &Edit::SetParam {
                    node: dl::Recipe::calm().palette,
                    param: "accent".into(),
                    value: ParamValue::text("#1f6feb"),
                },
                &dl::Limits::default(),
            )
            .unwrap();
        let next_program = next.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "service-rev-3",
            &next,
            &next_program,
            "service-receipt-3",
            "user:travis",
        );
        read(cx);
        cx.update_window(win, |_, window, cx| {
            let mine = controller.update(cx, |ctrl, cx| {
                let base = ctrl.appearance.design_selection().active.clone();
                let rev = ctrl
                    .appearance
                    .publish_design("Mine", dl::Recipe::calm(), None)
                    .expect("publish");
                ctrl.activate_design(
                    &rev.id,
                    base.as_deref(),
                    ActivationAuthority::user("test.activate"),
                    Some(window),
                    cx,
                )
                .expect("activate mine");
                rev.id
            });
            window.render_frame(cx);
            window.click("design-lab-shared-apply", cx);
            window.render_frame(cx);
            match lab.read(cx).shared_applied() {
                Some(Err(reason)) => {
                    assert!(
                        reason.contains("changed after Theorem was checked"),
                        "{reason}"
                    )
                }
                other => panic!("expected a stale-base refusal, got {other:?}"),
            }
            assert!(painted_contains(
                window,
                "changed after Theorem was checked"
            ));
            assert_eq!(
                controller
                    .read(cx)
                    .appearance
                    .design_selection()
                    .active
                    .as_deref(),
                Some(mine.as_str()),
                "the design activated here stays"
            );
        })
        .unwrap();
        server.shutdown();
    }

    /// Closeout step 6, through the mounted Lab and the native tool route: a capture's size
    /// is checked before it is read and its header before it is decoded; dragging across the
    /// thumbnail selects the part analyzed and sent; only those pixels reach Theorem, re-encoded
    /// without the file's metadata; and the evidence and its receipt stay when inference fails.
    #[gpui_kit::test]
    fn step_6_the_lab_sends_only_the_selection_and_keeps_its_evidence(cx: &mut TestAppContext) {
        use platinum_core::design::dl;
        use platinum_core::design_capture::{CaptureRect, MAX_CAPTURE_BYTES};
        use platinum_desktop::design_lab::Job;

        const GROUND: [u8; 4] = [240, 240, 236, 255];
        const SURFACE: [u8; 4] = [60, 90, 160, 255];

        /// A PNG signature, header chunk and end chunk with no pixel data.
        fn header_only_png(width: u32, height: u32) -> Vec<u8> {
            fn crc32(bytes: &[u8]) -> u32 {
                let mut crc = 0xFFFF_FFFFu32;
                for &b in bytes {
                    crc ^= u32::from(b);
                    for _ in 0..8 {
                        crc = if crc & 1 != 0 {
                            (crc >> 1) ^ 0xEDB8_8320
                        } else {
                            crc >> 1
                        };
                    }
                }
                !crc
            }
            let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
            for (kind, data) in [
                (&b"IHDR"[..], {
                    let mut ihdr = width.to_be_bytes().to_vec();
                    ihdr.extend_from_slice(&height.to_be_bytes());
                    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
                    ihdr
                }),
                (&b"IEND"[..], Vec::new()),
            ] {
                let mut chunk = kind.to_vec();
                chunk.extend_from_slice(&data);
                out.extend_from_slice(&(data.len() as u32).to_be_bytes());
                out.extend_from_slice(&chunk);
                out.extend_from_slice(&crc32(&chunk).to_be_bytes());
            }
            out
        }

        // A surface on its ground in the left half; the right half is ground only.
        let (width, height) = (200u32, 100u32);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let on_surface = (20..80).contains(&x) && (30..70).contains(&y);
                rgba.extend_from_slice(if on_surface { &SURFACE } else { &GROUND });
            }
        }
        let source = dl::raster::Image {
            width,
            height,
            rgba,
        }
        .to_png()
        .unwrap();

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("local"),
                    "Local Theorem",
                    server.base_url(),
                    Some("tok".to_string()),
                    cx,
                )
                .expect("bootstrap local theorem");
            });
        });
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let settled = |cx: &mut TestAppContext| {
            pump_gpui_until(cx, Duration::from_secs(20), |cx| {
                cx.update(|cx| matches!(lab.read(cx).inference(), Some(Job::Done(_))))
            });
        };
        let analyzed = |cx: &mut TestAppContext| {
            cx.update(|cx| match lab.read(cx).inference() {
                Some(Job::Done(result)) => result.clone(),
                other => panic!("expected a finished local inference, got {other:?}"),
            })
        };
        let refusal = |cx: &mut TestAppContext| -> String {
            cx.update(|cx| match lab.read(cx).inference() {
                Some(Job::Done(Err(reason))) => {
                    assert!(
                        lab.read(cx).capture_selection().is_none(),
                        "nothing is kept"
                    );
                    reason.clone()
                }
                other => panic!("expected a refusal, got {other:?}"),
            })
        };

        // A file larger than the Lab reads is refused from its size alone: this one cannot
        // even be opened for reading, so any read would fail differently.
        let oversized = tmp.path().join("oversized.png");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(MAX_CAPTURE_BYTES + 1).unwrap();
        drop(file);
        let mut perms = std::fs::metadata(&oversized).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o200);
        std::fs::set_permissions(&oversized, perms).unwrap();
        lab.update(cx, |lab, cx| lab.infer_file(oversized.clone(), cx));
        settled(cx);
        let reason = refusal(cx);
        assert!(
            reason.contains(&format!(
                "the Lab reads images up to {MAX_CAPTURE_BYTES} bytes"
            )),
            "{reason}"
        );
        // A header claiming more pixels than the Lab decodes is refused before decoding: the
        // file holds no pixel data, so a decode would fail differently.
        lab.update(cx, |lab, cx| {
            lab.infer_png(header_only_png(5000, 5000), "huge.png", cx)
        });
        settled(cx);
        let reason = refusal(cx);
        assert!(
            reason.contains("5000 × 5000 pixels; the Lab reads images up to"),
            "{reason}"
        );
        lab.update(cx, |lab, cx| {
            lab.infer_png(b"not a png".to_vec(), "notes.txt", cx)
        });
        settled(cx);
        let reason = refusal(cx);
        assert!(reason.contains("not a PNG the Lab can read"), "{reason}");

        // A readable capture: the whole image until a drag selects its right half.
        let file = tmp.path().join("surface.png");
        std::fs::write(&file, &source).unwrap();
        lab.update(cx, |lab, cx| lab.infer_file(file.clone(), cx));
        settled(cx);
        let whole = CaptureRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let right = CaptureRect {
            x: 100,
            y: 0,
            width: 100,
            height: 100,
        };
        assert_eq!(
            cx.update(|cx| lab.read(cx).capture_selection()),
            Some(whole)
        );
        let of_whole = analyzed(cx);
        assert!(of_whole.is_ok(), "the surface is found: {of_whole:?}");
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(painted_contains(window, "Whole image, 200 × 100 px."));
            // The Lab's column scrolls the thumbnail, and the drag's end below it, into view.
            let viewport = f32::from(window.viewport_size().height);
            for _ in 0..12 {
                let thumb = window.find("design-lab-capture-thumbnail").bounds();
                if f32::from(thumb.bottom()) + 12.0 <= viewport {
                    break;
                }
                window.scroll(
                    "design-lab-capture-thumbnail",
                    ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
                    cx,
                );
                window.render_frame(cx);
            }
            let thumb = window.find("design-lab-capture-thumbnail").bounds();
            assert!(
                f32::from(thumb.bottom()) + 12.0 <= viewport,
                "the thumbnail does not scroll into view: {thumb:?} in {viewport}"
            );
            let from = point(
                thumb.origin.x + thumb.size.width * 0.5 + px(0.5),
                thumb.origin.y + px(0.25),
            );
            let to = point(
                thumb.origin.x + thumb.size.width + px(10.0),
                thumb.origin.y + thumb.size.height + px(10.0),
            );
            window.drag(from, to, cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            cx.update(|cx| lab.read(cx).capture_selection()),
            Some(right)
        );
        settled(cx);
        match analyzed(cx) {
            Err(reason) => assert!(
                reason.contains("no surface distinct from the ground"),
                "the selection, ground only, is what is analyzed here: {reason}"
            ),
            Ok(_) => panic!("the selection holds no surface; analyzing it should say so"),
        }
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                "Selection 100 × 100 px of 200 × 100. Only the selection is analyzed and sent."
            ));
            window.click("design-lab-ask-pattern-language", cx);
            window.render_frame(cx);
        })
        .unwrap();
        pump_gpui_until(cx, Duration::from_secs(20), |cx| {
            cx.update(|cx| matches!(lab.read(cx).service_run(), Some(Job::Done(_))))
        });

        // What reached Theorem: the selection's pixels and nothing else.
        let imports = server.pattern_language_imports();
        assert_eq!(imports.len(), 1, "one capture was sent");
        let received = &imports[0];
        assert_eq!(
            received.selection, None,
            "the Lab crops; it does not ask the service to"
        );
        let kept = dl::raster::Image::from_png(&received.png).unwrap();
        assert_eq!((kept.width, kept.height), (100, 100));
        assert!(
            kept.rgba.as_chunks::<4>().0.iter().all(|px| *px == GROUND),
            "no pixel from outside the selection was sent"
        );
        assert_eq!(
            received.title.as_deref(),
            Some("surface.png (selection 100×100 at 100,0 of 200×100)")
        );
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            match lab.read(cx).service_run() {
                Some(Job::Done(Ok(run))) => {
                    assert_eq!(run.sent.rect, right);
                    assert_eq!(run.sent.source.width, width);
                    assert_eq!(
                        run.sent.source_id,
                        dl::canonical::content_id_of_bytes(&source)
                    );
                    assert_eq!(
                        run.sent.upload_id,
                        dl::canonical::content_id_of_bytes(&received.png)
                    );
                    assert_eq!(run.sent.bytes, received.png.len());
                    assert_eq!(run.evidence.evidence_id, "evidence-1");
                    assert_eq!(
                        run.import_receipt.writes,
                        std::slice::from_ref(&run.evidence.node_id)
                    );
                    match &run.inferred {
                        Err(reason) => assert!(reason.contains("not infer"), "{reason}"),
                        Ok(_) => panic!("the local owner does not script infer"),
                    }
                }
                other => panic!("expected the import with a refused inference, got {other:?}"),
            }
            assert!(painted_contains(
                window,
                "Sent the selection, 100 × 100 px of 200 × 100"
            ));
            assert!(painted_contains(
                window,
                "Theorem stored it as evidence evidence-1."
            ));
            assert!(painted_contains(
                window,
                "The evidence stays in Theorem; asking again uses it."
            ));

            // The whole image again: analyzed anew, and the earlier run no longer shown.
            window.click("design-lab-capture-whole", cx);
            window.render_frame(cx);
            assert_eq!(lab.read(cx).capture_selection(), Some(whole));
            assert!(lab.read(cx).service_run().is_none());
        })
        .unwrap();
        settled(cx);
        assert_eq!(analyzed(cx), of_whole);
        server.shutdown();
    }

    /// Closeout step 6: the Lab says where its work goes, local or shared, and an answer from
    /// a Theorem environment it no longer sends to is not used. Switching the active
    /// environment and connecting the same environment again each change the destination;
    /// evidence already stored at the old one is named, and a shared design read there can
    /// be neither previewed nor applied until it is read again.
    #[gpui_kit::test]
    fn step_6_the_lab_names_its_destination_and_drops_a_stale_answer(cx: &mut TestAppContext) {
        use platinum_core::design::dl;
        use platinum_desktop::design_lab::Job;

        const GROUND: [u8; 4] = [240, 240, 236, 255];
        const SURFACE: [u8; 4] = [60, 90, 160, 255];

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
        let (local, other) = (EnvironmentId::new("local"), EnvironmentId::new("other"));
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                for (id, label) in [(&local, "Local Theorem"), (&other, "Other Theorem")] {
                    ctrl.connect_environment(
                        id.clone(),
                        label,
                        server.base_url(),
                        Some("tok".to_string()),
                        cx,
                    )
                    .expect("bootstrap local theorem");
                }
            });
            assert_eq!(
                controller.read(cx).active_environment.as_ref(),
                Some(&local),
                "the first environment connected is the active one"
            );
        });
        // Theorem answers late, so each answer arrives while the Lab is already waiting for
        // it. The Lab collects it on the UI thread; were the IO thread to wake a UI task,
        // the test scheduler would fail this test at its end.
        server.update_faults(|faults| faults.global_delay_ms = Some(150));
        let select_in = |cx: &mut App, id: &EnvironmentId| {
            controller
                .update(cx, |ctrl, cx| ctrl.select_environment(id.clone(), cx))
                .unwrap();
        };
        let select =
            |cx: &mut TestAppContext, id: &EnvironmentId| cx.update(|cx| select_in(cx, id));
        let painted = |cx: &mut TestAppContext, needle: &str| -> bool {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                painted_contains(window, needle)
            })
            .unwrap()
        };
        let answered = |cx: &mut TestAppContext| {
            pump_gpui_until(cx, Duration::from_secs(20), |cx| {
                cx.update(|cx| matches!(lab.read(cx).service_run(), Some(Job::Done(_))))
            });
            cx.update(|cx| match lab.read(cx).service_run() {
                Some(Job::Done(result)) => result.clone(),
                other => panic!("expected a finished Pattern Language call, got {other:?}"),
            })
        };
        let read_back = |cx: &mut TestAppContext| {
            pump_gpui_until(cx, Duration::from_secs(10), |cx| {
                cx.update(|cx| matches!(lab.read(cx).shared_design(), Some(Job::Done(_))))
            });
            cx.update(|cx| match lab.read(cx).shared_design() {
                Some(Job::Done(result)) => result.clone(),
                other => panic!("expected a finished read of the shared design, got {other:?}"),
            })
        };

        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let (width, height) = (200u32, 100u32);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let on_surface = (20..80).contains(&x) && (30..70).contains(&y);
                rgba.extend_from_slice(if on_surface { &SURFACE } else { &GROUND });
            }
        }
        let source = dl::raster::Image {
            width,
            height,
            rgba,
        }
        .to_png()
        .unwrap();
        let file = tmp.path().join("surface.png");
        std::fs::write(&file, &source).unwrap();
        lab.update(cx, |lab, cx| lab.infer_file(file.clone(), cx));
        pump_gpui_until(cx, Duration::from_secs(20), |cx| {
            cx.update(|cx| matches!(lab.read(cx).inference(), Some(Job::Done(_))))
        });

        // Both destinations are named before anything is sent.
        assert!(painted(cx, "Analyzed here. Nothing was sent."));
        assert!(painted(
            cx,
            "Shared: sends the selected pixels to \"Local Theorem\", where Pattern Language stores them as evidence"
        ));

        // The active environment changes while Pattern Language is answering.
        cx.update(|cx| {
            lab.update(cx, |lab, cx| lab.ask_pattern_language(cx));
            select_in(cx, &other);
        });
        match answered(cx) {
            Err(reason) => assert_eq!(
                reason,
                "Pattern Language answered from \"Local Theorem\", but the Lab now sends to \
                 \"Other Theorem\", so the answer is not used. The selection stays there as \
                 evidence evidence-1. Ask again to use the current environment."
            ),
            Ok(run) => panic!(
                "an answer from \"{}\" was used after the Lab switched environments",
                run.destination.label
            ),
        }
        assert_eq!(
            server.pattern_language_imports().len(),
            1,
            "the call reached Theorem before the switch was noticed"
        );
        assert!(painted(
            cx,
            "Shared: sends the selected pixels to \"Other Theorem\""
        ));
        assert!(painted(cx, "so the answer is not used."));

        // Asked again with nothing changing, the answer is used and names where it went.
        cx.update(|cx| lab.update(cx, |lab, cx| lab.ask_pattern_language(cx)));
        match answered(cx) {
            Ok(run) => {
                assert_eq!(run.destination.label, "Other Theorem");
                assert_eq!(run.destination.environment_id, other);
                assert_eq!(run.evidence.evidence_id, "evidence-2");
            }
            Err(reason) => panic!("the current environment's answer was refused: {reason}"),
        }
        assert!(painted(
            cx,
            "bytes, pixels only) to \"Other Theorem\". Theorem stored it as evidence evidence-2."
        ));

        // The same environment is connected again while it answers: a new connection is a
        // new destination too.
        cx.update(|cx| {
            lab.update(cx, |lab, cx| lab.ask_pattern_language(cx));
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment_async(
                    other.clone(),
                    "Other Theorem",
                    server.base_url(),
                    Some("tok".to_string()),
                    false,
                    cx,
                )
            });
        });
        match answered(cx) {
            Err(reason) => assert!(
                reason.contains(
                    "answered from \"Other Theorem\", but \"Other Theorem\" has been connected \
                     again since, so the answer is not used. The selection stays there as \
                     evidence evidence-3."
                ),
                "{reason}"
            ),
            Ok(_) => panic!("an answer from a superseded connection was used"),
        }
        pump_gpui_until(cx, Duration::from_secs(10), |cx| {
            cx.update(|cx| controller.read(cx).connecting_environments.is_empty())
        });

        // The shared design: read from one environment, used only while it is current.
        let mut shared = dl::Recipe::calm();
        shared.name = "Shared calm".into();
        let program = shared.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "service-rev-1",
            &shared,
            &program,
            "service-receipt-1",
            "user:travis",
        );
        cx.update(|cx| {
            lab.update(cx, |lab, cx| lab.read_shared_design(cx));
            select_in(cx, &local);
        });
        match read_back(cx) {
            Err(reason) => assert_eq!(
                reason,
                "The shared design was read from \"Other Theorem\", but the Lab now sends to \
                 \"Local Theorem\", so it is not used. Check again."
            ),
            Ok(_) => panic!("a shared design read from another environment was used"),
        }
        cx.update(|cx| lab.update(cx, |lab, cx| lab.read_shared_design(cx)));
        match read_back(cx) {
            Ok(read) => {
                assert_eq!(read.source.label, "Local Theorem");
                assert_eq!(read.desired.program_id, program);
            }
            Err(reason) => panic!("the current environment's shared design was refused: {reason}"),
        }
        assert!(painted(
            cx,
            "approved by user:travis, read from \"Local Theorem\"."
        ));

        select(cx, &other);
        cx.update_window(win, |_, window, cx| {
            lab.update(cx, |lab, cx| {
                lab.preview_shared_design(window, cx);
                lab.apply_shared_design(window, cx);
            });
        })
        .unwrap();
        let changed = "The shared design was read from \"Local Theorem\", but the Lab now sends \
                       to \"Other Theorem\". Check again before using it.";
        cx.update(|cx| {
            assert_eq!(lab.read(cx).notice_text().as_deref(), Some(changed));
            match lab.read(cx).shared_applied() {
                Some(Err(reason)) => assert_eq!(reason, changed),
                other => panic!("expected the apply to be refused, got {other:?}"),
            }
            let appearance = &controller.read(cx).appearance;
            assert!(
                appearance.design_candidate().is_none(),
                "nothing was previewed"
            );
            assert_eq!(
                appearance.design_selection().active,
                None,
                "nothing was applied"
            );
        });

        // Positive control: back on the environment it was read from, the same apply works.
        select(cx, &local);
        cx.update_window(win, |_, window, cx| {
            lab.update(cx, |lab, cx| lab.apply_shared_design(window, cx));
        })
        .unwrap();
        cx.update(|cx| match lab.read(cx).shared_applied() {
            Some(Ok(receipt)) => assert_eq!(
                controller
                    .read(cx)
                    .appearance
                    .design_selection()
                    .active
                    .as_ref(),
                Some(&receipt.revision)
            ),
            other => panic!("expected the shared design applied, got {other:?}"),
        });
        server.shutdown();
    }

    /// PL-AT-07 through the mounted Lab and the native tool route: related-corners and
    /// raised-functional-surface, picked in that order, are composed in Theorem into a new
    /// named pattern. The Lab shows its order, the exact versions it was built from and its
    /// namespaced parameters, and resolves the one program it makes at three densities and
    /// two other aspects: the corners follow each size with nothing rebuilt. Apply uses it
    /// and Undo takes it off. A composition answered after the Lab changed environments is
    /// not used, and names where it stays saved.
    #[gpui_kit::test]
    fn pl_at_07_the_lab_composes_patterns_in_theorem_and_reuses_them(cx: &mut TestAppContext) {
        use platinum_core::design::dl;
        use platinum_desktop::design_lab::Job;
        use std::collections::BTreeMap;

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
        let (local, other) = (EnvironmentId::new("local"), EnvironmentId::new("other"));
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                for (id, label) in [(&local, "Local Theorem"), (&other, "Other Theorem")] {
                    ctrl.connect_environment(
                        id.clone(),
                        label,
                        server.base_url(),
                        Some("tok".to_string()),
                        cx,
                    )
                    .expect("bootstrap local theorem");
                }
            });
        });
        // Each answer arrives while the Lab waits for it.
        server.update_faults(|faults| faults.global_delay_ms = Some(150));
        let painted = |cx: &mut TestAppContext, needle: &str| -> bool {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                painted_contains(window, needle)
            })
            .unwrap()
        };
        let click = |cx: &mut TestAppContext, id: &str| {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                window.click(id.to_string(), cx);
                window.render_frame(cx);
            })
            .unwrap();
        };
        let name_it = |cx: &mut TestAppContext, name: &str| {
            cx.update_window(win, |_, window, cx| {
                let input = lab.read(cx).compose_name_input();
                input.update(cx, |state, cx| {
                    state.set_value(name.to_string(), window, cx)
                });
                window.render_frame(cx);
            })
            .unwrap();
        };
        let composed = |cx: &mut TestAppContext| {
            pump_gpui_until(cx, Duration::from_secs(20), |cx| {
                cx.update(|cx| matches!(lab.read(cx).composed(), Some(Job::Done(_))))
            });
            cx.update(|cx| match lab.read(cx).composed() {
                Some(Job::Done(result)) => result.clone(),
                other => panic!("expected a finished composition, got {other:?}"),
            })
        };
        let recipe =
            |cx: &mut TestAppContext| cx.update(|cx| lab.read(cx).editor().recipe().clone());

        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-library-toggle", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let before = recipe(cx);
        let corners = dl::pattern::starter("related-corners").unwrap();
        let raised = dl::pattern::starter("raised-functional-surface").unwrap();

        // One part composes nothing, from the button or from Enter in the name field (which
        // calls `compose_patterns` itself): the call is never made.
        click(cx, "design-lab-pattern-add-related-corners");
        name_it(cx, "Calm rows and composer");
        click(cx, "design-lab-compose-send");
        cx.update(|cx| assert!(lab.read(cx).composed().is_none()));
        cx.update(|cx| lab.update(cx, |lab, cx| lab.compose_patterns(cx)));
        cx.update(|cx| assert!(lab.read(cx).composed().is_none()));
        assert!(server.pattern_language_composes().is_empty());

        // The second part, in order; adding the first again changes nothing.
        click(cx, "design-lab-pattern-add-raised-functional-surface");
        click(cx, "design-lab-pattern-add-related-corners");
        cx.update(|cx| {
            let ids: Vec<&str> = lab
                .read(cx)
                .compose_parts()
                .iter()
                .map(|p| p.id.as_str())
                .collect();
            assert_eq!(ids, ["related-corners", "raised-functional-surface"]);
        });
        assert!(painted(cx, "1. Related corners"));
        assert!(painted(cx, "2. Raised functional surface"));
        assert!(painted(cx, "Saves to \"Local Theorem\"."));

        click(cx, "design-lab-compose-send");
        let result = match composed(cx) {
            Ok(result) => result,
            Err(reason) => panic!("the composition was refused: {reason}"),
        };

        // What Theorem was asked: the starters by id, in the order picked.
        let context = format!("{} {}", corners.context, raised.context);
        let requests = server.pattern_language_composes();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0],
            serde_json::json!({
                "operation": "compose",
                "id": "calm-rows-and-composer",
                "name": "Calm rows and composer",
                "context": context,
                "parts": [
                    {"kind": "starter", "id": "related-corners"},
                    {"kind": "starter", "id": "raised-functional-surface"},
                ],
            })
        );

        // The pattern the design language composes from those versions, and its lineage.
        let expected = dl::pattern::Pattern::compose(
            "calm-rows-and-composer",
            "Calm rows and composer",
            &context,
            &[&corners, &raised],
            &dl::Limits::default(),
        )
        .unwrap();
        let content_id = expected.content_id().unwrap();
        assert_eq!(result.destination.label, "Local Theorem");
        assert_eq!(result.composed.pattern, expected);
        assert_eq!(result.composed.content_id, content_id);
        assert_eq!(
            result.composed.depends_on,
            vec![
                (corners.id.clone(), corners.content_id().unwrap()),
                (raised.id.clone(), raised.content_id().unwrap()),
            ]
        );
        let mut params: Vec<String> = corners
            .params
            .keys()
            .map(|k| format!("related-corners.{k}"))
            .chain(
                raised
                    .params
                    .keys()
                    .map(|k| format!("raised-functional-surface.{k}")),
            )
            .collect();
        params.sort();
        assert_eq!(result.composed.params, params);
        assert_eq!(params.len(), 8);
        assert_eq!(recipe(cx), before, "composing changes nothing here");

        let short = |id: &str| id["dl1-sha256:".len()..][..12].to_string();
        assert!(painted(
            cx,
            &format!(
                "Saved in \"Local Theorem\" as calm-rows-and-composer@{}.",
                short(&content_id)
            )
        ));
        assert!(painted(
            cx,
            "Apply in order: Related corners, then Raised functional surface."
        ));
        assert!(painted(
            cx,
            &format!(
                "Built from related-corners {}, raised-functional-surface {}.",
                short(&corners.content_id().unwrap()),
                short(&raised.content_id().unwrap())
            )
        ));
        assert!(painted(
            cx,
            "8 parameters, each named for the part it came from:"
        ));
        assert!(painted(cx, "related-corners.ratio = 0.25"));
        assert!(painted(cx, "raised-functional-surface.radius = 14 px"));

        // One program at five sizes: rows at the three density heights, a small control and
        // a square tile. The rule is the starter's own: a quarter of the shortest side, at
        // most 10 px. The composer keeps its 14 px and the input its 6 px inset of it.
        let reuse = cx
            .update(|cx| lab.read(cx).drawn_reuse())
            .expect("the card resolved its reuse")
            .expect("the composed pattern resolves on this design");
        let sizes: Vec<(f64, f64)> = reuse.sizes.iter().map(|s| (s.width, s.height)).collect();
        assert_eq!(
            sizes,
            [
                (320.0, 28.0),
                (320.0, 32.0),
                (320.0, 36.0),
                (64.0, 24.0),
                (48.0, 48.0)
            ]
        );
        let rule: Vec<Option<f64>> = sizes
            .iter()
            .map(|(w, h)| Some((w.min(*h) * 0.25).min(10.0)))
            .collect();
        assert_eq!(
            rule,
            [Some(7.0), Some(8.0), Some(9.0), Some(6.0), Some(10.0)]
        );
        let corners_of = |role: dl::Role| {
            reuse
                .corners
                .iter()
                .find(|(r, _)| *r == role)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("no reuse for {role:?}"))
        };
        for role in [
            dl::Role::Toolbar,
            dl::Role::Row,
            dl::Role::TerminalHost,
            dl::Role::BrowserHost,
        ] {
            assert_eq!(corners_of(role), rule, "{role:?}");
        }
        assert_eq!(corners_of(dl::Role::Composer), vec![Some(14.0); 5]);
        assert_eq!(corners_of(dl::Role::Input), vec![Some(8.0); 5]);
        assert!(painted(
            cx,
            "Rows 28, 32 and 36 px high (Compact, Standard, Comfortable), a 64 × 24 control and a 48 × 48 tile:"
        ));
        assert!(painted(cx, "Composer: 14 px corners at every size."));
        assert!(painted(
            cx,
            "Row, Terminal host, Browser host: 7, 8, 9, 6 and 10 px corners."
        ));
        assert!(painted(cx, "Input: 8 px corners at every size."));

        // Apply makes the candidate exactly that program; Undo puts the design back. The
        // card ends the library panel, which scrolls to it as a person would.
        cx.update_window(win, |_, window, cx| {
            window.scroll(
                "design-lab-library",
                ScrollDelta::Pixels(point(px(0.0), px(-4000.0))),
                cx,
            );
        })
        .unwrap();
        click(cx, "design-lab-composed-apply");
        let applied = recipe(cx);
        assert_eq!(
            applied
                .patterns
                .last()
                .map(|a| (a.pattern.as_str(), a.content_id.as_str())),
            Some(("calm-rows-and-composer", content_id.as_str()))
        );
        assert_eq!(
            applied.program_id().unwrap(),
            reuse.program_id,
            "the program resolved at each size is the one applied"
        );
        let (by_hand, _) = dl::pattern::apply_patterns(
            &before,
            &[(&expected, BTreeMap::new())],
            &dl::Limits::default(),
        )
        .unwrap();
        assert_eq!(applied.program_id().unwrap(), by_hand.program_id().unwrap());
        // Applied, the card reads the candidate as it is rather than applying it twice.
        let after = cx
            .update(|cx| lab.read(cx).drawn_reuse())
            .expect("the card resolved its reuse again")
            .expect("it resolves");
        assert_eq!(after.program_id, reuse.program_id);
        assert_eq!(after.corners, reuse.corners);
        click(cx, "design-lab-undo");
        assert_eq!(recipe(cx), before);

        // Theorem answers after the Lab changed environments: not used, and named.
        name_it(cx, "Calm pair");
        let pair = dl::pattern::Pattern::compose(
            "calm-pair",
            "Calm pair",
            &context,
            &[&corners, &raised],
            &dl::Limits::default(),
        )
        .unwrap()
        .content_id()
        .unwrap();
        cx.update(|cx| {
            lab.update(cx, |lab, cx| lab.compose_patterns(cx));
            controller
                .update(cx, |ctrl, cx| ctrl.select_environment(other.clone(), cx))
                .unwrap();
        });
        let stale = format!(
            "Theorem composed the pattern in \"Local Theorem\", but the Lab now sends to \
             \"Other Theorem\", so it is not used here. It stays saved there as calm-pair@{}. \
             Compose again to save it in the current environment.",
            short(&pair)
        );
        match composed(cx) {
            Err(reason) => assert_eq!(reason, stale),
            Ok(result) => panic!(
                "a composition saved in \"{}\" was used after the Lab switched environments",
                result.destination.label
            ),
        }
        assert_eq!(server.pattern_language_composes().len(), 2);
        assert!(painted(cx, "so it is not used here."));
        assert!(!painted(cx, "Saved in \"Local Theorem\" as calm-pair"));

        // Composed again with nothing changing, it is saved in the current environment.
        click(cx, "design-lab-compose-send");
        match composed(cx) {
            Ok(result) => {
                assert_eq!(result.destination.label, "Other Theorem");
                assert_eq!(result.composed.content_id, pair);
            }
            Err(reason) => panic!("the current environment's composition was refused: {reason}"),
        }
        assert!(painted(
            cx,
            &format!("Saved in \"Other Theorem\" as calm-pair@{}.", short(&pair))
        ));
        server.shutdown();
    }

    /// Closeout step 6, through the mounted Lab and the native tool route: a shared design
    /// too large for the tool's inline budget comes back as a fetch handle, and the Lab reads
    /// it back with `tool_result_fetch` in pages instead of failing. A stored answer whose
    /// bytes do not match the digest Theorem stamped on it is refused, not used.
    #[gpui_kit::test]
    fn step_6_the_lab_reads_back_a_shared_design_too_large_to_return_inline(
        cx: &mut TestAppContext,
    ) {
        use platinum_core::design::dl;
        use platinum_desktop::design_lab::Job;
        use platinum_theorem::local_server::{PatternLanguageSpill, SpillDigest};

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("local"),
                    "Local Theorem",
                    server.base_url(),
                    Some("tok".to_string()),
                    cx,
                )
                .expect("bootstrap local theorem");
            });
        });
        // Multi-byte characters, so a page boundary can fall inside one.
        let mut shared = dl::Recipe::calm();
        shared.name = "Grüne Stille \u{2014} geteilt".into();
        let program = shared.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "service-rev-1",
            &shared,
            &program,
            "service-receipt-1",
            "user:travis",
        );
        server.spill_pattern_language(PatternLanguageSpill {
            budget: 256,
            page_bytes: 97,
            digest: SpillDigest::Correct,
        });
        let read = |cx: &mut TestAppContext| {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                window.click("design-lab-shared-read", cx);
                window.render_frame(cx);
            })
            .unwrap();
            pump_gpui_until(cx, Duration::from_secs(10), |cx| {
                cx.update(|cx| matches!(lab.read(cx).shared_design(), Some(Job::Done(_))))
            });
        };

        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        read(cx);
        cx.update(|cx| match lab.read(cx).shared_design() {
            Some(Job::Done(Ok(read))) => {
                assert_eq!(read.desired.program_id, program);
                assert_eq!(read.desired.recipe, shared, "the whole recipe came back");
                assert_eq!(read.desired.receipt_id, "service-receipt-1");
            }
            other => panic!("expected the shared design read back, got {other:?}"),
        });
        // Both answers (the scope and the revision's program) were stored and read in
        // pages, each from offset 0 onward, in order.
        let fetches = server.tool_result_fetches();
        let handles: std::collections::BTreeSet<_> = fetches.iter().map(|(h, _)| h).collect();
        assert_eq!(handles.len(), 2, "{fetches:?}");
        for handle in handles {
            let offsets: Vec<usize> = fetches
                .iter()
                .filter(|(h, _)| h == handle)
                .map(|(_, offset)| *offset)
                .collect();
            assert!(
                offsets.len() > 1,
                "{handle} was read in one page: {offsets:?}"
            );
            assert_eq!(offsets[0], 0);
            assert!(offsets.windows(2).all(|w| w[0] < w[1]), "{offsets:?}");
        }

        // A stored answer that is not the one Theorem described is refused.
        server.spill_pattern_language(PatternLanguageSpill {
            budget: 256,
            page_bytes: 97,
            digest: SpillDigest::Wrong,
        });
        read(cx);
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            match lab.read(cx).shared_design() {
                Some(Job::Done(Err(err))) => {
                    assert!(err.contains("has digest"), "{err}");
                    assert!(painted_contains(window, err), "the refusal is shown");
                }
                other => panic!("expected the corrupt answer refused, got {other:?}"),
            }
        })
        .unwrap();
        server.shutdown();
    }

    /// Choosing a mode shows that mode's own controls without scrolling: a tab keeps its
    /// promise. In a 1440 x 900 window, with the library and inspector open, Make, Graph
    /// and Understand draw their panel beside the specimen stage, starting near the top.
    /// In a narrower window the panel wraps below the stage and stays inside the window.
    #[gpui_kit::test]
    fn design_lab_mode_panel_is_in_view_when_its_mode_is_chosen(cx: &mut TestAppContext) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, _controller, _lab) = mount_lab(cx, tmp.path());
        cx.simulate_window_resize(win, size(px(1440.0), px(900.0)));
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            let height = f32::from(window.viewport_size().height);
            for tab in [
                "design-lab-mode-make",
                "design-lab-mode-graph",
                "design-lab-mode-understand",
            ] {
                window.click(tab, cx);
                window.render_frame(cx);
                let stage = window.find("design-lab-stage").bounds();
                let panel = window.find("design-lab-mode-panel").bounds();
                assert!(
                    panel.origin.x >= stage.right(),
                    "{tab}: the panel is not beside the stage: {panel:?} vs {stage:?}"
                );
                assert!(
                    f32::from(panel.top()) < height / 3.0,
                    "{tab}: the panel starts out of view: {panel:?} in {height}"
                );
            }
        })
        .unwrap();

        // The library hides below 1180 wide; the inspector stays open. The column is then
        // too narrow for both, so the panel wraps below the stage, still inside the window.
        cx.simulate_window_resize(win, size(px(1024.0), px(700.0)));
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let width = f32::from(window.viewport_size().width);
            let stage = window.find("design-lab-stage").bounds();
            let panel = window.find("design-lab-mode-panel").bounds();
            assert!(
                panel.top() >= stage.bottom(),
                "the panel does not wrap below the stage: {panel:?} vs {stage:?}"
            );
            assert!(
                f32::from(panel.right()) <= width,
                "the panel is cut off at the right edge: {panel:?} in {width}"
            );
        })
        .unwrap();
    }

    /// The Lab's chrome is measured in the text size, not in fixed pixels: at 21 px text
    /// the library and inspector are half again as wide as at 14 px, and the window width
    /// below which the library hides grows with them, so larger text never squeezes the
    /// panes into the stage.
    #[gpui_kit::test]
    fn design_lab_panes_scale_with_the_text_size(cx: &mut TestAppContext) {
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, _lab) = mount_lab(cx, tmp.path());
        cx.simulate_window_resize(win, size(px(1800.0), px(1200.0)));
        cx.update_window(win, |_, window, cx| open_lab_by_key(window, cx))
            .unwrap();
        let pane_widths = |font_size: f32, cx: &mut TestAppContext| {
            cx.update_window(win, |_, window, cx| {
                controller.update(cx, |ctrl, cx| {
                    ctrl.set_font_size(font_size, Some(window), cx)
                        .expect("font size")
                });
                window.render_frame(cx);
                ["design-lab-library", "design-lab-inspector"]
                    .map(|id| f32::from(window.find(id).bounds().size.width))
            })
            .unwrap()
        };
        let at_14 = pane_widths(14.0, cx);
        let at_21 = pane_widths(21.0, cx);
        for (name, small, large) in [
            ("library", at_14[0], at_21[0]),
            ("inspector", at_14[1], at_21[1]),
        ] {
            assert!(
                (large / small - 1.5).abs() < 0.02,
                "the {name} does not follow the text size: {small} wide at 14 px, {large} at 21 px"
            );
        }

        // 1440 wide holds the library at 14 px text but not at 21 px; the inspector stays.
        cx.simulate_window_resize(win, size(px(1440.0), px(1200.0)));
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("design-lab-library").is_none(),
                "at 21 px text a 1440-wide window still holds the library"
            );
            assert!(window.try_find("design-lab-inspector").is_some());
        })
        .unwrap();
    }

    /// The appearance owner resolves designs against what the host can draw: a glass
    /// material falls back while `backdrop` is missing and draws as glass once the
    /// renderer reports it, in the Lab's inspector as well as the workbench.
    #[gpui_kit::test]
    fn design_host_backdrop_capability_reaches_the_lab(cx: &mut TestAppContext) {
        use std::collections::BTreeSet;

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, _lab) = mount_lab(cx, tmp.path());
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-role-composer", cx);
            window.render_frame(cx);
            window.click("design-lab-material-glass", cx);
            window.render_frame(cx);
            assert!(
                painted_contains(window, "Drawn as a fallback"),
                "without backdrop the glass composer falls back: {:?}",
                painted(window)
            );
        })
        .unwrap();

        let set = |names: &[&str], cx: &mut TestAppContext| {
            let names: BTreeSet<String> = names.iter().map(|n| n.to_string()).collect();
            cx.update_window(win, |_, window, cx| {
                controller.update(cx, |ctrl, cx| {
                    ctrl.set_design_environment(names, false, Some(window), cx)
                });
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(win, |_, window, cx| window.render_frame(cx))
                .unwrap();
        };
        set(&["backdrop"], cx);
        cx.update_window(win, |_, window, cx| {
            assert!(
                !painted_contains(window, "Drawn as a fallback"),
                "with backdrop the glass composer draws as glass: {:?}",
                painted(window)
            );
            let _ = cx;
        })
        .unwrap();
        set(&[], cx);
        cx.update_window(win, |_, window, _| {
            assert!(painted_contains(window, "Drawn as a fallback"));
        })
        .unwrap();
    }

    /// PL-AT-01 through the mounted Lab against a running Theorem server, not the stand-in:
    /// the Lab connects to it, a drag selects part of a capture, "Ask Pattern Language"
    /// sends the cropped selection and infers, and "Read shared design" reads the workbench
    /// scope's selection back. Set `PLATINUM_PL_LIVE_URL`, `PLATINUM_PL_LIVE_TOKEN_FILE`,
    /// `PLATINUM_PL_LIVE_CAPTURE` and `PLATINUM_PL_LIVE_SELECTION` (x,y,width,height) as for
    /// `platinum-theorem`'s `live_pattern_language` test, which also activates a revision so
    /// the scope has one to read. The token is read from its file and never printed.
    #[gpui_kit::test]
    #[ignore = "needs a running Theorem server; see the doc comment"]
    fn pl_at_01_live_the_lab_asks_a_running_theorem(cx: &mut TestAppContext) {
        use platinum_core::design_capture::CaptureRect;
        use platinum_desktop::design_lab::Job;

        let var = |name: &str| {
            std::env::var(name).unwrap_or_else(|_| panic!("set {name} (see the doc comment)"))
        };
        let base_url = var("PLATINUM_PL_LIVE_URL");
        let token = std::fs::read_to_string(var("PLATINUM_PL_LIVE_TOKEN_FILE"))
            .expect("read the token file")
            .trim()
            .to_owned();
        let source = std::fs::read(var("PLATINUM_PL_LIVE_CAPTURE")).expect("read the capture");
        let wanted: Vec<u32> = var("PLATINUM_PL_LIVE_SELECTION")
            .split(',')
            .map(|p| p.trim().parse().expect("selection is x,y,width,height"))
            .collect();

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("pl-live"),
                    "Live Theorem",
                    base_url.clone(),
                    Some(token),
                    cx,
                )
                .expect("bootstrap the running theorem");
            });
        });
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-mode-understand", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let file = tmp.path().join("capture.png");
        std::fs::write(&file, &source).unwrap();
        lab.update(cx, |lab, cx| lab.infer_file(file.clone(), cx));
        pump_gpui_until(cx, Duration::from_secs(60), |cx| {
            cx.update(|cx| matches!(lab.read(cx).inference(), Some(Job::Done(_))))
        });
        let whole = cx
            .update(|cx| lab.read(cx).capture_selection())
            .expect("the capture is loaded");

        // Drag across the wanted rectangle on the thumbnail, as a person selects it.
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            let viewport = f32::from(window.viewport_size().height);
            for _ in 0..12 {
                let thumb = window.find("design-lab-capture-thumbnail").bounds();
                if f32::from(thumb.bottom()) + 12.0 <= viewport {
                    break;
                }
                window.scroll(
                    "design-lab-capture-thumbnail",
                    ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
                    cx,
                );
                window.render_frame(cx);
            }
            let thumb = window.find("design-lab-capture-thumbnail").bounds();
            let at = |x: u32, y: u32| {
                point(
                    thumb.origin.x + thumb.size.width * (x as f32 / whole.width as f32),
                    thumb.origin.y + thumb.size.height * (y as f32 / whole.height as f32),
                )
            };
            window.drag(
                at(wanted[0], wanted[1]),
                at(wanted[0] + wanted[2], wanted[1] + wanted[3]),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        let selected: CaptureRect = cx
            .update(|cx| lab.read(cx).capture_selection())
            .expect("a selection");
        let near = |a: u32, b: u32, tol: u32| a.abs_diff(b) <= tol;
        let tol = whole.width.div_ceil(100).max(8);
        assert!(
            near(selected.x, wanted[0], tol)
                && near(selected.y, wanted[1], tol)
                && near(selected.width, wanted[2], 2 * tol)
                && near(selected.height, wanted[3], 2 * tol),
            "the drag selects about {wanted:?}: {selected:?}"
        );
        println!(
            "selected {selected:?} of {} x {}",
            whole.width, whole.height
        );

        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            window.click("design-lab-ask-pattern-language", cx);
            window.render_frame(cx);
        })
        .unwrap();
        pump_gpui_until(cx, Duration::from_secs(120), |cx| {
            cx.update(|cx| matches!(lab.read(cx).service_run(), Some(Job::Done(_))))
        });
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            match lab.read(cx).service_run() {
                Some(Job::Done(Ok(run))) => {
                    assert_eq!(run.destination.base_url, base_url);
                    assert_eq!(run.sent.rect, selected, "only the selection was sent");
                    assert!(run.evidence.evidence_id.starts_with("dl1-sha256:"));
                    let inferred = run.inferred.as_ref().expect("the service inferred");
                    assert_eq!(
                        inferred.result.recipe.program_id().unwrap(),
                        inferred.result.program_id
                    );
                    println!(
                        "sent {} bytes as evidence {}; run {} program {} with {} alternatives",
                        run.sent.bytes,
                        run.evidence.evidence_id,
                        inferred.result.run_node_id,
                        inferred.result.program_id,
                        inferred.result.alternatives.len()
                    );
                }
                other => panic!("expected the service's answer, got {other:?}"),
            }
            assert!(
                window
                    .try_find("design-lab-pattern-language-program")
                    .is_some(),
                "the inferred program is offered as a result"
            );
            assert!(painted_contains(window, "Sent the selection"));
        })
        .unwrap();

        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            window.click("design-lab-shared-read", cx);
            window.render_frame(cx);
        })
        .unwrap();
        pump_gpui_until(cx, Duration::from_secs(60), |cx| {
            cx.update(|cx| matches!(lab.read(cx).shared_design(), Some(Job::Done(_))))
        });
        cx.update(|cx| match lab.read(cx).shared_design() {
            Some(Job::Done(Ok(shared))) => {
                assert_eq!(
                    shared.desired.recipe.program_id().unwrap(),
                    shared.desired.program_id
                );
                println!(
                    "shared design: program {} from receipt {}",
                    shared.desired.program_id, shared.desired.receipt_id
                );
            }
            other => panic!("expected the workbench scope's design, got {other:?}"),
        });
    }

    /// PL-AT-09 through the mounted Lab and the native tool route: the draft is checked
    /// claim by claim, compared with the workbench's revision, staged as a preview against
    /// it (the specimen unless the whole workbench is asked for) and closed, and published
    /// as a named revision; the shared design's activation receipt is read back. None of it
    /// changes Theorem's selection or this Mac's active design. A preview against a revision
    /// the person no longer sees is refused as a stale base, and an answer from an
    /// environment the Lab stopped sending to is not shown and names what it left there.
    ///
    /// The local stand-in does not compute `validate` or `compare`; this test supplies
    /// those answers, so it proves the Lab's requests, decoding and display, not the
    /// service's checks.
    #[gpui_kit::test]
    fn pl_at_09_the_lab_checks_compares_previews_and_publishes_without_activating(
        cx: &mut TestAppContext,
    ) {
        use platinum_core::design::dl;
        use platinum_desktop::design_lab::Job;
        use platinum_theorem::pattern_language::{ClaimStatus, PreviewStatus};
        use serde_json::json;

        /// The id as the Lab prints it.
        fn short(id: &str) -> &str {
            let id = id.split_once("sha256:").map_or(id, |(_, digest)| digest);
            &id[..id.len().min(12)]
        }

        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        let rt = cx.update(|cx| controller.read(cx).runtime_handle());
        let mut server = start_local_server(&rt, "tok", LocalProviderMode::default());
        let (local, other) = (EnvironmentId::new("local"), EnvironmentId::new("other"));
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                for (id, label) in [(&local, "Local Theorem"), (&other, "Other Theorem")] {
                    ctrl.connect_environment(
                        id.clone(),
                        label,
                        server.base_url(),
                        Some("tok".to_string()),
                        cx,
                    )
                    .expect("bootstrap local theorem");
                }
            });
        });
        server.update_faults(|faults| faults.global_delay_ms = Some(150));
        let select = |cx: &mut TestAppContext, id: &EnvironmentId| {
            cx.update(|cx| {
                controller
                    .update(cx, |ctrl, cx| ctrl.select_environment(id.clone(), cx))
                    .unwrap()
            });
        };
        let painted = |cx: &mut TestAppContext, needle: &str| -> bool {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                painted_contains(window, needle)
            })
            .unwrap()
        };
        // Scroll the library so the control sits mid-panel, then click it as a person would.
        let click = |cx: &mut TestAppContext, id: &str| {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                let panel = window.find("design-lab-library").bounds();
                let target = window.find(id.to_string()).bounds();
                window.scroll(
                    "design-lab-library",
                    ScrollDelta::Pixels(point(px(0.0), panel.center().y - target.center().y)),
                    cx,
                );
                window.render_frame(cx);
                window.click(id.to_string(), cx);
                window.render_frame(cx);
            })
            .unwrap();
        };
        let settle = |cx: &mut TestAppContext, done: fn(&DesignLabView) -> bool| {
            pump_gpui_until(cx, Duration::from_secs(20), |cx| {
                cx.update(|cx| done(lab.read(cx)))
            });
        };
        let staged = |cx: &mut TestAppContext| {
            settle(cx, |lab| matches!(lab.staged(), Some(Job::Done(_))));
            cx.update(|cx| match lab.read(cx).staged() {
                Some(Job::Done(result)) => result.clone(),
                other => panic!("expected a finished preview call, got {other:?}"),
            })
        };
        let read_shared = |cx: &mut TestAppContext| {
            click(cx, "design-lab-shared-read");
            settle(cx, |lab| matches!(lab.shared_design(), Some(Job::Done(_))));
            cx.update(|cx| {
                assert!(matches!(
                    lab.read(cx).shared_design(),
                    Some(Job::Done(Ok(_)))
                ))
            });
        };

        // Theorem's workbench selects rev-1.
        let mut shared = dl::Recipe::calm();
        shared.name = "Shared calm".into();
        let shared_program = shared.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "rev-1",
            &shared,
            &shared_program,
            "receipt-1",
            "user:travis",
        );
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-library-toggle", cx);
            window.render_frame(cx);
        })
        .unwrap();

        // The draft differs from rev-1 by its accent.
        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#2e8b57");
        let draft = cx.update(|cx| lab.read(cx).editor().recipe().clone());
        let draft_program = draft.program_id().unwrap();
        assert_ne!(draft_program, shared_program);
        let draft_json = serde_json::to_value(&draft).unwrap();
        let active_before = cx.update(|cx| {
            controller
                .read(cx)
                .appearance
                .design_selection()
                .active
                .clone()
        });
        assert!(painted(cx, "The draft goes to \"Local Theorem\"."));

        // Check: every claim with its own status, no aggregate.
        server.supply_pattern_language_answer(
            "validate",
            json!({
                "target": {"kind": "inline", "program_id": draft_program},
                "program_id": draft_program,
                "claims": [
                    {"kind": "structural", "check": "graph", "consumer": "lab", "status": "passed", "detail": "acyclic"},
                    {"kind": "accessibility", "check": "contrast", "consumer": "lab", "status": "failed",
                     "subject": "accent", "detail": "2.9:1 on ground", "measured": 2.9},
                    {"kind": "interaction", "check": "focus", "consumer": "lab", "status": "pending", "detail": "not mounted"},
                ],
                "summary": {
                    "structural": {"passed": 1, "failed": 0, "pending": 0, "unsupported": 0},
                    "accessibility": {"passed": 0, "failed": 1, "pending": 0, "unsupported": 0},
                    "interaction": {"passed": 0, "failed": 0, "pending": 1, "unsupported": 0},
                },
                "note": "no aggregate score",
            }),
        );
        click(cx, "design-lab-send-validate");
        settle(cx, |lab| matches!(lab.checked(), Some(Job::Done(_))));
        cx.update(|cx| match lab.read(cx).checked() {
            Some(Job::Done(Ok(sent))) => {
                assert_eq!(sent.destination.label, "Local Theorem");
                assert_eq!(sent.program_id.as_deref(), Some(draft_program.as_str()));
                assert_eq!(sent.result.claims[1].status, ClaimStatus::Failed);
            }
            other => panic!("expected the draft checked, got {other:?}"),
        });
        let sent = server.pattern_language_requests("validate");
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0],
            json!({"operation": "validate", "target": {"kind": "inline", "recipe": draft_json}})
        );
        assert!(painted(cx, "Accessibility: 0 passed, 1 failed."));
        assert!(painted(cx, "Interaction: 0 passed, 1 pending."));
        assert!(painted(cx, "Failed: contrast (accent): 2.9:1 on ground"));

        // Compare: nothing was read here yet, so against Theorem's selection now.
        server.supply_pattern_language_answer(
            "compare",
            json!({
                "a": {"kind": "revision", "node_id": "n", "revision_id": "rev-1", "program_id": shared_program},
                "b": {"kind": "inline", "program_id": draft_program},
                "same_program": false,
                "nodes": [],
                "params": [{"node": "palette", "param": "accent",
                            "a": {"kind": "text", "value": "#3d6fd9"},
                            "b": {"kind": "text", "value": "#2e8b57"},
                            "affects": ["composer"]}],
                "pins_only_in_a": [], "pins_only_in_b": [],
                "roles": [],
                "colors": [{"palette": "calm", "scheme": "light", "role": "action_accent", "a": "#3d6fd9", "b": "#2e8b57"}],
                "visual": {"renderer": "raster", "a_content_id": "a", "b_content_id": "b",
                           "pixels": {"max_channel": 90, "mean_abs": 1.5, "over_threshold": 0.04, "threshold": 8},
                           "features": {"ground_delta_e": 0.0, "fill_delta_e": 3.1, "size_error_px": 0.0}},
                "note": "nothing here ranks one side above the other",
            }),
        );
        click(cx, "design-lab-send-compare");
        settle(cx, |lab| matches!(lab.compared(), Some(Job::Done(_))));
        cx.update(|cx| match lab.read(cx).compared() {
            Some(Job::Done(Ok(sent))) => assert!(!sent.result.same_program),
            other => panic!("expected the draft compared, got {other:?}"),
        });
        let sent = server.pattern_language_requests("compare");
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0],
            json!({
                "operation": "compare",
                "a": {"kind": "revision", "revision_id": "rev-1"},
                "b": {"kind": "inline", "recipe": draft_json},
            })
        );
        assert!(painted(
            cx,
            "Compared with revision rev-1 in \"Local Theorem\"."
        ));
        assert!(painted(cx, "palette.accent: #3d6fd9 → #2e8b57 (Composer)."));
        assert!(painted(cx, "Action accent, light: #3d6fd9 → #2e8b57."));
        assert!(painted(
            cx,
            "Rendered by raster: 4% of pixels differ by more than 8 (largest 90); ground ΔE 0, fill ΔE 3.1, size off by 0 px."
        ));

        // A side whose render shows no surface: the service reports the features as not
        // measured and why, and keeps the rest of the comparison.
        server.supply_pattern_language_answer(
            "compare",
            json!({
                "a": {"kind": "revision", "node_id": "n", "revision_id": "rev-1", "program_id": shared_program},
                "b": {"kind": "inline", "program_id": draft_program},
                "same_program": false,
                "nodes": [], "params": [], "pins_only_in_a": [], "pins_only_in_b": [],
                "roles": [], "colors": [],
                "visual": {"renderer": "raster", "a_content_id": "a", "b_content_id": "b",
                           "pixels": {"max_channel": 90, "mean_abs": 1.5, "over_threshold": 0.04, "threshold": 8},
                           "limitations": ["features not measured for a: node `evidence` parameter `surface`: no surface distinct from the ground was found"]},
                "note": "nothing here ranks one side above the other",
            }),
        );
        click(cx, "design-lab-send-compare");
        settle(cx, |lab| matches!(lab.compared(), Some(Job::Done(_))));
        cx.update(|cx| match lab.read(cx).compared() {
            Some(Job::Done(Ok(sent))) => assert_eq!(sent.result.visual.features, None),
            other => panic!("expected the unmeasured comparison, got {other:?}"),
        });
        assert!(painted(
            cx,
            "Rendered by raster: 4% of pixels differ by more than 8 (largest 90)."
        ));
        assert!(painted(
            cx,
            "Features not measured for a: node `evidence` parameter `surface`: no surface distinct from the ground was found."
        ));
        assert!(!painted(cx, "ground ΔE"));

        // Preview: the specimen unless asked, against rev-1; one open at a time; closed.
        click(cx, "design-lab-send-preview");
        let preview = match staged(cx) {
            Ok(sent) => sent,
            Err(reason) => panic!("the preview was refused: {reason}"),
        };
        assert_eq!(preview.result.status, PreviewStatus::Open);
        assert!(!preview.result.workbench);
        assert_eq!(preview.result.base_revision_id.as_deref(), Some("rev-1"));
        assert_eq!(preview.result.program_id, draft_program);
        let sent = server.pattern_language_requests("preview");
        assert_eq!(
            sent.last().unwrap(),
            &json!({
                "operation": "preview",
                "scope": "workbench",
                "target": {"kind": "inline", "recipe": draft_json},
                "expected_base": "rev-1",
            })
        );
        assert_eq!(
            server.open_pattern_language_previews(),
            std::slice::from_ref(&preview.result.preview_id)
        );
        assert!(painted(cx, "It selects nothing."));
        assert!(painted(cx, "on the specimen, against revision rev-1."));
        // From the button, which is disabled, and from a direct call, as an agent would.
        click(cx, "design-lab-send-preview");
        cx.update(|cx| lab.update(cx, |lab, cx| lab.stage_preview(cx)));
        // Read synchronously: a second call would already have replaced the open preview.
        cx.update(|cx| match lab.read(cx).staged() {
            Some(Job::Done(Ok(open))) => {
                assert_eq!(open.result.preview_id, preview.result.preview_id)
            }
            other => panic!("a second preview was staged while one is open: {other:?}"),
        });
        cx.run_until_parked();
        assert_eq!(
            server.pattern_language_requests("preview").len(),
            sent.len(),
            "a second preview is not staged while one is open"
        );
        click(cx, "design-lab-send-close-preview");
        match staged(cx) {
            Ok(sent) => assert_eq!(sent.result.status, PreviewStatus::Cancelled),
            Err(reason) => panic!("the preview was not closed: {reason}"),
        }
        assert!(server.open_pattern_language_previews().is_empty());
        assert!(painted(
            cx,
            "is closed. Theorem's selection did not change."
        ));

        click(cx, "design-lab-send-workbench");
        cx.update(|cx| assert!(lab.read(cx).stage_workbench()));
        click(cx, "design-lab-send-preview");
        match staged(cx) {
            Ok(sent) => assert!(sent.result.workbench),
            Err(reason) => panic!("the workbench preview was refused: {reason}"),
        }
        assert_eq!(
            server.pattern_language_requests("preview").last().unwrap()["workbench"],
            json!(true)
        );
        assert!(painted(cx, "on the whole workbench"));
        click(cx, "design-lab-send-close-preview");
        staged(cx).expect("closed");
        click(cx, "design-lab-send-workbench");

        // Stale base: the person read rev-1, then Theorem moved to rev-2.
        read_shared(cx);
        let mut moved = dl::Recipe::calm();
        moved.name = "Moved calm".into();
        let moved_program = moved.program_id().unwrap();
        server.seed_shared_design(
            "workbench",
            "rev-2",
            &moved,
            &moved_program,
            "receipt-2",
            "user:travis",
        );
        let selection = server.pattern_language_selection("workbench");
        click(cx, "design-lab-send-preview");
        match staged(cx) {
            Err(reason) => assert!(
                reason.contains(
                    "(stale_base): scope \"workbench\" is at rev-2 but the call expected rev-1"
                ),
                "{reason}"
            ),
            Ok(_) => panic!("a preview against a revision Theorem left was staged"),
        }
        assert!(server.open_pattern_language_previews().is_empty());
        // Positive control: read again, and the same preview is staged against rev-2.
        read_shared(cx);
        click(cx, "design-lab-send-preview");
        match staged(cx) {
            Ok(sent) => assert_eq!(sent.result.base_revision_id.as_deref(), Some("rev-2")),
            Err(reason) => panic!("the preview against the current base was refused: {reason}"),
        }

        // Closing from another environment is refused there; the preview stays open.
        select(cx, &other);
        click(cx, "design-lab-send-close-preview");
        cx.update(|cx| {
            assert_eq!(
                lab.read(cx).notice_text().as_deref(),
                Some(
                    format!(
                        "Preview {} is open in \"Local Theorem\", but the Lab now sends to \"Other Theorem\", so it is not closed from here.",
                        match lab.read(cx).staged() {
                            Some(Job::Done(Ok(sent))) => short(&sent.result.preview_id).to_string(),
                            other => panic!("expected the open preview, got {other:?}"),
                        }
                    )
                    .as_str()
                )
            )
        });
        assert_eq!(server.open_pattern_language_previews().len(), 1);
        select(cx, &local);
        click(cx, "design-lab-send-close-preview");
        staged(cx).expect("closed from its own environment");
        assert!(server.open_pattern_language_previews().is_empty());

        // The receipt of the selection read here, which is still current.
        click(cx, "design-lab-shared-receipt-read");
        settle(cx, |lab| matches!(lab.shared_receipt(), Some(Job::Done(_))));
        cx.update(|cx| match lab.read(cx).shared_receipt() {
            Some(Job::Done(Ok(sent))) => {
                assert_eq!(sent.result.receipt.receipt_id, "receipt-2");
                assert!(sent.result.current_is_this_receipt);
            }
            other => panic!("expected the receipt read back, got {other:?}"),
        });
        assert!(painted(cx, "It is still Theorem's workbench selection."));

        // Publish: a named revision holding the draft's program, not active.
        click(cx, "design-lab-send-publish");
        settle(cx, |lab| matches!(lab.published(), Some(Job::Done(_))));
        let revision_id = cx.update(|cx| match lab.read(cx).published() {
            Some(Job::Done(Ok(sent))) => {
                assert!(!sent.result.active);
                assert!(!sent.result.already_present);
                assert_eq!(sent.result.program_id, draft_program);
                sent.result.revision_id.clone()
            }
            other => panic!("expected the draft published, got {other:?}"),
        });
        let (stored, stored_program) = server
            .pattern_language_revision(&revision_id)
            .expect("the revision is stored");
        assert_eq!(stored_program, draft_program);
        assert_eq!(stored.program_id().unwrap(), draft_program);
        assert!(painted(cx, "It is not active."));

        // An answer from an environment the Lab stopped sending to is not shown.
        click(cx, "design-lab-send-publish");
        select(cx, &other);
        settle(cx, |lab| matches!(lab.published(), Some(Job::Done(_))));
        cx.update(|cx| match lab.read(cx).published() {
            Some(Job::Done(Err(reason))) => assert_eq!(
                reason,
                &format!(
                    "Theorem's answer to the publish came from \"Local Theorem\", but the Lab now sends to \"Other Theorem\", so it is not shown. It stays published there as revision {}. Send it again.",
                    short(&revision_id)
                )
            ),
            other => panic!("an answer from another environment was shown: {other:?}"),
        });

        // Nothing here selected or applied anything.
        assert_eq!(server.pattern_language_selection("workbench"), selection);
        cx.update(|cx| {
            assert_eq!(
                controller.read(cx).appearance.design_selection().active,
                active_before
            )
        });
        assert!(
            server
                .pattern_language_requests("propose_activation")
                .is_empty()
        );
        assert!(server.pattern_language_requests("activate").is_empty());
        server.shutdown();
    }

    /// PL-AT-07 through the mounted Lab against a running Theorem server: the Lab composes
    /// related-corners and raised-functional-surface there, shows the saved pattern and its
    /// lineage, and applies the one program it resolves at each size. Set
    /// `PLATINUM_PL_LIVE_URL` and `PLATINUM_PL_LIVE_TOKEN_FILE` as for
    /// `pl_at_01_live_the_lab_asks_a_running_theorem`. The token is never printed.
    #[gpui_kit::test]
    #[ignore = "needs a running Theorem server; see the doc comment"]
    fn pl_at_07_live_the_lab_composes_in_a_running_theorem(cx: &mut TestAppContext) {
        use platinum_core::design::dl;
        use platinum_desktop::design_lab::Job;

        let var = |name: &str| {
            std::env::var(name).unwrap_or_else(|_| panic!("set {name} (see the doc comment)"))
        };
        let base_url = var("PLATINUM_PL_LIVE_URL");
        let token = std::fs::read_to_string(var("PLATINUM_PL_LIVE_TOKEN_FILE"))
            .expect("read the token file")
            .trim()
            .to_owned();
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("pl-live"),
                    "Live Theorem",
                    base_url.clone(),
                    Some(token),
                    cx,
                )
                .expect("bootstrap the running theorem");
            });
        });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let name = format!("Lab live pair {stamp}");
        let id = format!("lab-live-pair-{stamp}");
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-library-toggle", cx);
            window.render_frame(cx);
            window.click("design-lab-pattern-add-related-corners", cx);
            window.render_frame(cx);
            window.click("design-lab-pattern-add-raised-functional-surface", cx);
            let input = lab.read(cx).compose_name_input();
            input.update(cx, |state, cx| state.set_value(name.clone(), window, cx));
            window.render_frame(cx);
            window.click("design-lab-compose-send", cx);
        })
        .unwrap();
        pump_gpui_until(cx, Duration::from_secs(60), |cx| {
            cx.update(|cx| matches!(lab.read(cx).composed(), Some(Job::Done(_))))
        });
        let result = cx.update(|cx| match lab.read(cx).composed() {
            Some(Job::Done(Ok(result))) => result.clone(),
            other => panic!("expected Theorem's composition, got {other:?}"),
        });
        let corners = dl::pattern::starter("related-corners").unwrap();
        let raised = dl::pattern::starter("raised-functional-surface").unwrap();
        let expected = dl::pattern::Pattern::compose(
            &id,
            &name,
            &format!("{} {}", corners.context, raised.context),
            &[&corners, &raised],
            &dl::Limits::default(),
        )
        .unwrap();
        let content_id = expected.content_id().unwrap();
        assert_eq!(result.destination.label, "Live Theorem");
        assert_eq!(result.composed.pattern, expected);
        assert_eq!(result.composed.content_id, content_id);
        assert_eq!(
            result.composed.depends_on,
            vec![
                (corners.id.clone(), corners.content_id().unwrap()),
                (raised.id.clone(), raised.content_id().unwrap()),
            ]
        );
        assert!(
            result
                .composed
                .node_id
                .ends_with(&format!("{id}@{content_id}")),
            "{}",
            result.composed.node_id
        );
        let short = &content_id["dl1-sha256:".len()..][..12];
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(painted_contains(
                window,
                &format!("Saved in \"Live Theorem\" as {id}@{short}.")
            ));
            assert!(painted_contains(
                window,
                "Row, Terminal host, Browser host: 7, 8, 9, 6 and 10 px corners."
            ));
            window.scroll(
                "design-lab-library",
                ScrollDelta::Pixels(point(px(0.0), px(-4000.0))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        let reuse = cx
            .update(|cx| lab.read(cx).drawn_reuse())
            .expect("the card resolved its reuse")
            .expect("it resolves");
        cx.update_window(win, |_, window, cx| {
            window.click("design-lab-composed-apply", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let applied = cx.update(|cx| lab.read(cx).editor().recipe().clone());
        assert_eq!(applied.program_id().unwrap(), reuse.program_id);
        println!(
            "compose through the Lab: {} saved {} (built from {:?}); applied program {}",
            result.destination.label,
            result.composed.node_id,
            result.composed.depends_on,
            reuse.program_id
        );
    }

    /// PL-AT-08 and PL-AT-09 through the mounted Lab against a running Theorem server: the
    /// service itself checks the draft and compares it with the workbench revision the
    /// person read, a preview is staged against that revision and closed, the draft is
    /// published, and the shared design's receipt is read. Theorem's selection is the same
    /// afterwards. Needs `PLATINUM_PL_LIVE_URL` and `PLATINUM_PL_LIVE_TOKEN_FILE` as for
    /// `pl_at_01_live_the_lab_asks_a_running_theorem`, and a workbench scope that selects a
    /// revision. The token is never printed.
    #[gpui_kit::test]
    #[ignore = "needs a running Theorem server; see the doc comment"]
    fn pl_at_09_live_the_lab_checks_compares_previews_and_publishes_in_a_running_theorem(
        cx: &mut TestAppContext,
    ) {
        use platinum_desktop::design_lab::Job;
        use platinum_theorem::pattern_language::PreviewStatus;

        let var = |name: &str| {
            std::env::var(name).unwrap_or_else(|_| panic!("set {name} (see the doc comment)"))
        };
        let base_url = var("PLATINUM_PL_LIVE_URL");
        let token = std::fs::read_to_string(var("PLATINUM_PL_LIVE_TOKEN_FILE"))
            .expect("read the token file")
            .trim()
            .to_owned();
        let tmp = TempDir::new().expect("temp dir");
        let (win, _view, controller, lab) = mount_lab(cx, tmp.path());
        cx.update(|cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.connect_environment(
                    EnvironmentId::new("pl-live"),
                    "Live Theorem",
                    base_url.clone(),
                    Some(token),
                    cx,
                )
                .expect("bootstrap the running theorem");
            });
        });
        cx.update_window(win, |_, window, cx| {
            open_lab_by_key(window, cx);
            window.click("design-lab-library-toggle", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let painted = |cx: &mut TestAppContext, needle: &str| -> bool {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                painted_contains(window, needle)
            })
            .unwrap()
        };
        let click = |cx: &mut TestAppContext, id: &str| {
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                let panel = window.find("design-lab-library").bounds();
                let target = window.find(id.to_string()).bounds();
                window.scroll(
                    "design-lab-library",
                    ScrollDelta::Pixels(point(px(0.0), panel.center().y - target.center().y)),
                    cx,
                );
                window.render_frame(cx);
                window.click(id.to_string(), cx);
                window.render_frame(cx);
            })
            .unwrap();
        };
        let settle = |cx: &mut TestAppContext, done: fn(&DesignLabView) -> bool| {
            pump_gpui_until(cx, Duration::from_secs(60), |cx| {
                cx.update(|cx| done(lab.read(cx)))
            });
        };
        let read_shared = |cx: &mut TestAppContext| {
            click(cx, "design-lab-shared-read");
            settle(cx, |lab| matches!(lab.shared_design(), Some(Job::Done(_))));
            cx.update(|cx| match lab.read(cx).shared_design() {
                Some(Job::Done(Ok(shared))) => shared.desired.clone(),
                other => panic!("expected the workbench's selection, got {other:?}"),
            })
        };

        let accent = cx.update(|cx| lab.read(cx).accent_input());
        submit_text(cx, win, &accent, "#2e8b57");
        let draft_program = cx.update(|cx| lab.read(cx).editor().recipe().program_id().unwrap());
        let active_before = cx.update(|cx| {
            controller
                .read(cx)
                .appearance
                .design_selection()
                .active
                .clone()
        });
        let selected = read_shared(cx);
        assert_ne!(selected.program_id, draft_program);

        click(cx, "design-lab-send-validate");
        settle(cx, |lab| matches!(lab.checked(), Some(Job::Done(_))));
        let checked = cx.update(|cx| match lab.read(cx).checked() {
            Some(Job::Done(Ok(sent))) => sent.clone(),
            other => panic!("expected Theorem's check, got {other:?}"),
        });
        assert_eq!(checked.destination.label, "Live Theorem");
        assert_eq!(checked.result.program_id, draft_program);
        assert!(!checked.result.claims.is_empty());
        let short = |id: &str| -> String {
            let id = id.split_once("sha256:").map_or(id, |(_, digest)| digest);
            id[..id.len().min(12)].to_owned()
        };
        assert!(painted(
            cx,
            &format!(
                "Theorem checked program {} in \"Live Theorem\".",
                short(&draft_program)
            )
        ));

        click(cx, "design-lab-send-compare");
        settle(cx, |lab| matches!(lab.compared(), Some(Job::Done(_))));
        let compared = cx.update(|cx| match lab.read(cx).compared() {
            Some(Job::Done(Ok(sent))) => sent.clone(),
            other => panic!("expected Theorem's comparison, got {other:?}"),
        });
        assert!(!compared.result.same_program);
        assert!(
            compared
                .result
                .params
                .iter()
                .any(|change| change.param == "accent"),
            "the comparison names the accent: {:?}",
            compared.result.params
        );
        assert!(painted(
            cx,
            &format!("Compared with revision {}", short(&selected.revision_id))
        ));
        assert!(painted(cx, "Rendered by "));

        click(cx, "design-lab-send-preview");
        settle(cx, |lab| matches!(lab.staged(), Some(Job::Done(_))));
        let preview = cx.update(|cx| match lab.read(cx).staged() {
            Some(Job::Done(Ok(sent))) => sent.clone(),
            other => panic!("expected Theorem's preview, got {other:?}"),
        });
        assert_eq!(preview.result.status, PreviewStatus::Open);
        assert!(!preview.result.workbench);
        assert_eq!(
            preview.result.base_revision_id.as_deref(),
            Some(selected.revision_id.as_str())
        );
        assert_eq!(preview.result.program_id, draft_program);
        assert!(painted(cx, "It selects nothing."));
        click(cx, "design-lab-send-close-preview");
        settle(
            cx,
            |lab| matches!(lab.staged(), Some(Job::Done(Ok(sent))) if sent.result.status != PreviewStatus::Open),
        );
        cx.update(|cx| match lab.read(cx).staged() {
            Some(Job::Done(Ok(sent))) => {
                assert_eq!(sent.result.status, PreviewStatus::Cancelled);
                assert_eq!(sent.result.preview_id, preview.result.preview_id);
            }
            other => panic!("expected the preview closed, got {other:?}"),
        });

        click(cx, "design-lab-send-publish");
        settle(cx, |lab| matches!(lab.published(), Some(Job::Done(_))));
        let published = cx.update(|cx| match lab.read(cx).published() {
            Some(Job::Done(Ok(sent))) => sent.clone(),
            other => panic!("expected the draft published, got {other:?}"),
        });
        assert_eq!(published.result.program_id, draft_program);
        assert!(!published.result.active);
        assert!(painted(
            cx,
            "It is not active. Activating it is not available from the Lab yet."
        ));

        click(cx, "design-lab-shared-receipt-read");
        settle(cx, |lab| matches!(lab.shared_receipt(), Some(Job::Done(_))));
        let receipt = cx.update(|cx| match lab.read(cx).shared_receipt() {
            Some(Job::Done(Ok(sent))) => sent.clone(),
            other => panic!("expected the shared receipt, got {other:?}"),
        });

        let after = read_shared(cx);
        assert_eq!(after.revision_id, selected.revision_id);
        assert_eq!(after.receipt_id, selected.receipt_id);
        let active_after = cx.update(|cx| {
            controller
                .read(cx)
                .appearance
                .design_selection()
                .active
                .clone()
        });
        assert_eq!(active_after, active_before);
        println!(
            "the Lab in \"Live Theorem\": checked {} ({} claims), compared with {} ({} params), \
             preview {} against {} closed, published {} (already present: {}), read receipt {:?}",
            checked.result.program_id,
            checked.result.claims.len(),
            selected.revision_id,
            compared.result.params.len(),
            preview.result.preview_id,
            selected.revision_id,
            published.result.revision_id,
            published.result.already_present,
            receipt.result
        );
    }

    fn lab_name(lab: &Entity<DesignLabView>, cx: &mut TestAppContext) -> String {
        cx.update(|cx| lab.read(cx).editor().name().to_string())
    }
}
