//! Headless GPUI Kit UI integration tests for Platinum Desktop 1.0.
//!
//! Exercises the real `WorkbenchView` inside a real GPUI headless window with
//! native pointer/keyboard events (`TestWindowExt`, `TestInput`), real loopback
//! Theorem HTTP+SSE (`LocalTheoremServer`), real macOS OS PTY processes, and
//! real Git repositories.

use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::component::theme::{Theme, ThemeMode as KitThemeMode};
use gpui_kit::test::{TestInput, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementInputHandler, Entity, Focusable as _,
    TestAppContext, WindowBounds, WindowOptions, px, size,
};
use platinum_core::appearance::AppearanceMode;
use platinum_core::drafts::VoiceDeliveryOutcome;
use platinum_core::ids::{EnvironmentId, ProjectId, RepositoryId};
use platinum_core::panels::UnknownPanelRecord;
use platinum_core::settings::SettingScope;
use platinum_core::stream::UnknownRichPart;
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{ActiveSurface, DesktopController, DesktopLaunchConfig, WorkbenchView};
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
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });

    let launch = DesktopLaunchConfig {
        profile_dir: profile_dir.to_path_buf(),
        legacy_profile_dir: None,
        workspace_roots,
    };

    let controller = cx.update(|cx| {
        cx.new(|_| DesktopController::load(launch).expect("load platinum controller"))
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

        // Click real Home -> New thread button.
        window.click("platinum-home-new-thread", cx);
        assert_eq!(
            controller.read(cx).active_surface,
            ActiveSurface::Thread,
            "clicking New thread must transition to thread canvas"
        );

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
        window.click("platinum-home-open-settings", cx);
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

        // Click real TitleBar theme toggle (Dark -> Light).
        window.click("platinum-tb-theme", cx);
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

        // Re-open via sidebar button -> reattaches same surviving PTY PID!
        window.click("platinum-nav-terminal", cx);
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

        // Explicitly terminate via Terminate button -> stops OS PTY process!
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
        window.click("platinum-nav-diff", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).diff_panel_open);

        // Select ONLY hunk 0 and prepare commit bound to current HEAD.
        controller.update(cx, |ctrl, cx| {
            ctrl.toggle_hunk_selection(&repo_id, 0, cx);
            ctrl.commit_message = "Commit hunk 0 only".to_string();
        });
        window.render_frame(cx);
        window.click("platinum-git-prepare", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).prepared_commit.is_some());

        // Externally advance HEAD before confirmation -> must refuse cleanly (`PTD-AT-11`).
        std::fs::write(repo_dir.join("external.txt"), "external commit\n").expect("ext");
        run_git(&repo_dir, &["add", "external.txt"]);
        run_git(&repo_dir, &["commit", "-m", "external head advance"]);

        window.click("platinum-git-commit-confirm", cx);
        window.render_frame(cx);
        assert!(
            controller
                .read(cx)
                .last_git_error
                .as_deref()
                .is_some_and(|e| e.contains("Stale HEAD")),
            "confirming after external HEAD move must fail with explicit stale-HEAD refusal"
        );

        // Refresh, re-prepare against the new HEAD, and confirm selected hunk 0 commit.
        window.click("platinum-git-refresh", cx);
        window.click("platinum-git-prepare", cx);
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
