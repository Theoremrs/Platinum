//! Real Metal/WGPU offscreen GPUI Kit 0.12.0 screenshot generator for Platinum Desktop 1.0.
//!
//! Renders the actual compiled `WorkbenchView` via GPUI Kit's real offscreen GPU
//! renderer (`gpui_kit::platform::current_headless_renderer`) with bundled Lucide
//! `AllAssets` and real CoreText typography, backed by real loopback Theorem
//! servers, real macOS OS PTY sessions, and real Git repositories.
//!
//! Run explicitly with:
//! `PLATINUM_SCREENSHOT_DIR=/path/to/out cargo test --locked -p platinum-desktop --test screenshots`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, HeadlessAppContext, WindowBounds, WindowOptions, px, size,
};
use platinum_core::appearance::AppearanceMode;
use platinum_core::drafts::DraftAttachment;
use platinum_core::ids::{EnvironmentId, MessageId, PartId, RequestId, RunId};
use platinum_core::panels::UnknownPanelRecord;
use platinum_core::settings::SettingScope;
use platinum_core::stream::{MessagePart, MessageRole, RunPhase, ThreadMessage, UnknownRichPart};
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{
    ActiveSurface, DesktopController, DesktopLaunchConfig, WorkbenchView, builtin_theme_presets,
};
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use serde_json::{Map, json};
use tempfile::TempDir;

fn main() {
    let out_dir = std::env::var_os("PLATINUM_SCREENSHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/screenshots"));
    std::fs::create_dir_all(&out_dir).expect("create screenshot output directory");

    capture_all(&out_dir);
    println!(
        "Captured all Platinum Desktop Metal screenshots to {}",
        out_dir.display()
    );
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

fn init_sample_repo(dir: &Path, file_name: &str, seed_lines: &[&str], edits: &[(usize, &str)]) {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.email", "platinum@theorem.dev"]);
    run_git(dir, &["config", "user.name", "Platinum Engineer"]);

    let seed = format!("{}\n", seed_lines.join("\n"));
    std::fs::write(dir.join(file_name), &seed).expect("write seed file");
    run_git(dir, &["add", file_name]);
    run_git(dir, &["commit", "-m", "feat: initial module"]);

    let mut updated: Vec<String> = seed_lines.iter().map(|s| (*s).to_string()).collect();
    for (idx, line) in edits {
        updated[*idx] = (*line).to_string();
    }
    std::fs::write(dir.join(file_name), format!("{}\n", updated.join("\n")))
        .expect("write modified file");
}

fn save_shot(
    cx: &mut HeadlessAppContext,
    handle: gpui_kit::AnyWindowHandle,
    out_dir: &Path,
    filename: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    })
    .expect("render frame before capture");

    let image = cx
        .capture_screenshot(handle)
        .expect("Metal offscreen screenshot must succeed");
    let path = out_dir.join(filename);
    image.save(&path).expect("save PNG screenshot");
    println!(
        "  saved {} ({}x{})",
        path.display(),
        image.width(),
        image.height()
    );
}

fn capture_all(out_dir: &Path) {
    let tmp = TempDir::new().expect("temp dir");
    let profile_dir = tmp.path().join("profile");
    let repo_theorem = tmp.path().join("Theorem");
    let repo_ui = tmp.path().join("Theorem-UI");

    init_sample_repo(
        &repo_theorem,
        "stream_projector.rs",
        &[
            "pub struct StreamProjector {",
            "    run_id: String,",
            "    applied_cursor: u64,",
            "    gap_detected: bool,",
            "    assistant_text: String,",
            "}",
            "",
            "impl StreamProjector {",
            "    pub fn new(run_id: impl Into<String>) -> Self {",
            "        Self {",
            "            run_id: run_id.into(),",
            "            applied_cursor: 0,",
            "            gap_detected: false,",
            "            assistant_text: String::new(),",
            "        }",
            "    }",
            "",
            "    pub fn resume_after_seq(&self) -> u64 {",
            "        self.applied_cursor",
            "    }",
            "",
            "    pub fn can_reconnect(&self) -> bool {",
            "        self.gap_detected",
            "    }",
            "}",
        ],
        &[
            (3, "    gap_detected: bool, // triggers after_seq reconnect"),
            (22, "        self.gap_detected || self.applied_cursor == 0"),
        ],
    );

    init_sample_repo(
        &repo_ui,
        "workbench_theme.rs",
        &[
            "pub enum DensityTier {",
            "    Compact,",
            "    Standard,",
            "    Comfortable,",
            "}",
            "",
            "pub fn radius_for_density(tier: DensityTier) -> f32 {",
            "    match tier {",
            "        DensityTier::Compact => 4.0,",
            "        DensityTier::Standard => 6.0,",
            "        DensityTier::Comfortable => 8.0,",
            "    }",
            "}",
        ],
        &[(9, "        DensityTier::Standard => 6.5,")],
    );

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });

    let launch = DesktopLaunchConfig {
        profile_dir,
        legacy_profile_dir: None,
        workspace_roots: vec![repo_theorem.clone(), repo_ui.clone()],
    };

    let controller =
        cx.update(|cx| cx.new(|_| DesktopController::load(launch).expect("load controller")));
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());

    let mut local_server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-platinum",
            "travis@platinum.local",
            "local-token",
            None,
            LocalProviderMode::FixedReply("Verified Theorem typed SSE stream.".to_string()),
        ))
        .expect("start local theorem server");
    let mut staging_server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-staging",
            "ops@theorem.staging",
            "staging-token",
            None,
            LocalProviderMode::FixedReply("Staging ready.".to_string()),
        ))
        .expect("start staging theorem server");

    let ctrl_for_win = controller.clone();
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1440.0), px(900.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_for_win.clone(), window, cx)),
        )
        .expect("open offscreen Metal window")
    });

    let (main_thread_key, theorem_repo_id) = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Theorem",
                local_server.base_url(),
                Some("local-token".to_string()),
                cx,
            )
            .expect("connect local");
            ctrl.connect_environment(
                EnvironmentId::new("staging"),
                "Staging Cluster",
                staging_server.base_url(),
                Some("staging-token".to_string()),
                cx,
            )
            .expect("connect staging");
            ctrl.select_environment(EnvironmentId::new("local"), cx)
                .expect("select local");

            let _ = ctrl.create_project("Platinum Desktop 1.0", cx).expect("project");

            let t1 = ctrl
                .create_thread(Some("Native GPUI Kit Workbench".to_string()), cx)
                .expect("thread 1");
            ctrl.toggle_thread_pinned(&t1, cx);

            let t2 = ctrl
                .create_thread(Some("SSE Stream Projector & Resume".to_string()), cx)
                .expect("thread 2");
            if let Some(rec) = ctrl.catalog.thread_mut(&t2) {
                rec.run_phase = RunPhase::ProviderActive;
            }

            let t3 = ctrl
                .create_thread(Some("Multi-Repo Selected-Hunk Commit".to_string()), cx)
                .expect("thread 3");
            if let Some(rec) = ctrl.catalog.thread_mut(&t3) {
                rec.run_phase = RunPhase::Completed;
            }

            // Populate Stage 1 of the rich T3/Theorem transcript (User + Reasoning + Tool + Command + Markdown).
            if let Some(thread) = ctrl.catalog.thread_mut(&t1) {
                thread.run_phase = RunPhase::Completed;
                thread.active_run_id = Some(RunId::new("run-0194b"));
                thread.messages = vec![
                    ThreadMessage::new(
                        MessageId::new("msg-01"),
                        MessageRole::User,
                        None,
                        None,
                        1,
                        vec![MessagePart::Text {
                            part_id: PartId::new("p-u1"),
                            text: "Audit the Theorem SSE reconnect path, verify our persistent OS PTY survives panel detach, and prepare the selected hunk commit in `Theorem`.".to_string(),
                        }],
                    ),
                    ThreadMessage::new(
                        MessageId::new("msg-02"),
                        MessageRole::Assistant,
                        Some(RunId::new("run-0194b")),
                        None,
                        2,
                        vec![
                            MessagePart::Reasoning {
                                part_id: PartId::new("p-r1"),
                                summary: "Verified Theorem typed routes and off-UI-thread Tokio transport".to_string(),
                                text: "Confirmed zero MCP-as-chat or retired runtime routes. StreamProjector tracks applied_cursor cleanly and resumes with after_seq on disconnect.".to_string(),
                            },
                            MessagePart::ToolActivity {
                                part_id: PartId::new("p-t1"),
                                tool_name: "theorem.chat.inspect_stream".to_string(),
                                status: "Completed".to_string(),
                                detail: "Inspected /api/chat/v1/bootstrap and /v1/theorem/agent/stream/{run_id} (0 legacy calls).".to_string(),
                            },
                            MessagePart::CommandActivity {
                                part_id: PartId::new("p-c1"),
                                command: "cargo test --workspace --locked".to_string(),
                                exit_code: Some(0),
                                output_preview: "test result: ok. 29 passed; 0 failed; 0 ignored".to_string(),
                            },
                            MessagePart::FileActivity {
                                part_id: PartId::new("p-f1"),
                                repository_id: None,
                                path: "Theorem/stream_projector.rs".to_string(),
                                summary: "2 hunks staged for selective commit · HEAD verified".to_string(),
                            },
                            MessagePart::Text {
                                part_id: PartId::new("p-a1"),
                                text: "All **Layer 1** invariants are green:\n\n- **Typed Theorem transport**: `current-typed-theorem` verified with zero MCP-as-chat fallback.\n- **Persistent OS PTY**: Detaching the drawer keeps the child shell PID alive.\n- **Selected-hunk commit**: Temp `GIT_INDEX_FILE` + stale-HEAD CAS guard active.".to_string(),
                            },
                        ],
                    ),
                ];
            }

            // Expand reasoning block on assistant message (msg index 1, part index 0).
            ctrl.toggle_part_expanded("part-1-0", cx);

            // Seed preserved unknown Layer 2 panel (`PTD-018`, `PTD-AT-13`).
            ctrl.panels
                .upsert_unknown_panel(UnknownPanelRecord {
                    id: "future-unity-scene".to_string(),
                    kind: "unity.scene-inspector".to_string(),
                    revision: 4,
                    payload: json!({ "scene": "Assets/Main.unity" }),
                })
                .expect("seed unknown panel");

            // Refresh real multi-repo diffs and seed realistic anchored reviews.
            let _ = ctrl.refresh_repo_diffs(cx);
            let theorem_rid = ctrl.workspace_repos[0].repository_id.clone();
            ctrl.toggle_hunk_selection(&theorem_rid, 0, cx);
            ctrl.commit_message = "fix(stream): guard after_seq reconnect cursor".to_string();
            let _ = ctrl.prepare_selected_hunk_commit(
                &theorem_rid,
                "fix(stream): guard after_seq reconnect cursor".to_string(),
                cx,
            );
            let ui_rid = ctrl.workspace_repos[1].repository_id.clone();
            let _ = ctrl.add_review_draft(
                theorem_rid.clone(),
                "stream_projector.rs",
                4,
                "Confirm gap_detected resets after replay completion",
                cx,
            );
            let _ = ctrl.add_review_draft(
                ui_rid,
                "workbench_theme.rs",
                10,
                "Verify density radius stays consistent in Light mode",
                cx,
            );
            // Advance HEAD in Theorem-UI genuinely so real SCM staleness detection flags the second draft!
            std::fs::write(repo_ui.join("README.md"), "# Theorem-UI\n").expect("write readme");
            run_git(&repo_ui, &["add", "README.md"]);
            run_git(&repo_ui, &["commit", "-m", "docs: add Theorem-UI readme"]);
            ctrl.check_review_drafts_staleness(cx);

            // Attach context badge + draft text on thread 1.
            ctrl.add_draft_attachment(
                &t1,
                DraftAttachment {
                    attachment_id: "att-1".to_string(),
                    file_name: "Theorem/stream_projector.rs".to_string(),
                    mime_type: "text/x-rust".to_string(),
                    size_bytes: 1842,
                },
                cx,
            );
            ctrl.drafts.set_text(
                &t1,
                "Looks great — go ahead and commit hunk 0 after verifying the PTY session stays live.",
            );

            // Ensure Home is visible for Shot 1.
            ctrl.active_surface = ActiveSurface::Home;
            cx.notify();
            (t1, theorem_rid)
        })
    });
    let _ = theorem_repo_id;

    // -------------------------------------------------------------------------
    // Shot 1: Home Workspace (Asciinema Dark)
    // -------------------------------------------------------------------------
    save_shot(&mut cx, handle, out_dir, "01-home-dark.png");

    // -------------------------------------------------------------------------
    // Shot 2: Active Thread + Rich Transcript + Composer + Live Persistent OS PTY
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.select_thread(main_thread_key.clone(), cx);
            ctrl.open_terminal(repo_theorem.clone(), 24, 96, cx)
                .expect("spawn real OS PTY");
            ctrl.send_terminal_command(
                "echo 'Platinum Desktop · Persistent OS PTY ready' && uname -sm && git status -sb",
                cx,
            )
            .expect("send command to PTY");
        });
    });

    // Wait briefly for real OS shell PTY output to appear in vt100 screen buffer.
    let pty_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < pty_deadline {
        let ready = cx.update(|cx| {
            controller
                .read(cx)
                .active_terminal_snapshot()
                .is_some_and(|s| s.screen_text.contains("Persistent OS PTY ready"))
        });
        if ready {
            break;
        }
        thread::sleep(Duration::from_millis(60));
    }
    cx.update(|cx| {
        controller.update(cx, |_, cx| cx.notify());
    });

    save_shot(
        &mut cx,
        handle,
        out_dir,
        "02-thread-composer-terminal-dark.png",
    );

    // -------------------------------------------------------------------------
    // Shot 3: Multi-Repo Git & Review Panel + Interactive Plan/Question/Approval/Unknown Part
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.detach_terminal_pane(cx); // PTY survives detached!
            if let Some(thread) = ctrl.catalog.thread_mut(&main_thread_key) {
                thread.run_phase = RunPhase::WaitingForUser;
                thread.messages.push(ThreadMessage::new(
                    MessageId::new("msg-03"),
                    MessageRole::Assistant,
                    Some(RunId::new("run-0194b")),
                    None,
                    3,
                    vec![
                        MessagePart::Plan {
                            part_id: PartId::new("p-p1"),
                            title: "Release Readiness Checklist".to_string(),
                            steps: vec![
                                "Confirm Theorem SSE reconnect with after_seq cursor".to_string(),
                                "Commit selected hunk 0 in Theorem repository".to_string(),
                                "Verify live theme switch preserves composer draft & PTY".to_string(),
                            ],
                        },
                        MessagePart::Question {
                            part_id: PartId::new("p-q1"),
                            request_id: RequestId::new("req-q-01"),
                            prompt: "Which hunk strategy should we apply to Theorem/stream_projector.rs?".to_string(),
                            options: vec![
                                "Commit hunk 0 only".to_string(),
                                "Stage both hunks".to_string(),
                                "Defer to review".to_string(),
                            ],
                            answered: Some("Commit hunk 0 only".to_string()),
                        },
                        MessagePart::Approval {
                            part_id: PartId::new("p-ap1"),
                            request_id: RequestId::new("req-approve-01"),
                            action_summary: "Run git commit on isolated index for Theorem (1 selected hunk)".to_string(),
                            status: "Pending".to_string(),
                        },
                        MessagePart::Unknown(UnknownRichPart {
                            kind: "future.unity.scene-viewport".to_string(),
                            schema_version: 2,
                            resource_ref: Some("theorem.resource-ref/1:scene:main-level".to_string()),
                            payload: json!({ "scene": "Assets/Main.unity", "camera": [0.0, 2.5, -8.0] }),
                            extra: Map::new(),
                        }),
                    ],
                ));
            }
            ctrl.diff_panel_open = true;
            let _ = ctrl.refresh_repo_diffs(cx);
        });
    });

    save_shot(
        &mut cx,
        handle,
        out_dir,
        "03-multi-repo-git-review-dark.png",
    );

    // -------------------------------------------------------------------------
    // Shot 4: Scoped Settings & Appearance Gallery + Live Preview + Failed-Write Retry Banner
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.diff_panel_open = false;
            ctrl.active_surface = ActiveSurface::Settings;
            let env_scope = SettingScope::Environment {
                environment_id: EnvironmentId::new("local"),
            };
            ctrl.set_settings_scope(env_scope, cx);
            ctrl.inject_next_settings_write_failure("remote environment sync timeout");
            let _ = ctrl.write_setting_value("composer.send_on_enter", json!(false), cx);
            // Switch to Tokyo Dusk in Live Preview mode so Commit/Cancel Preview buttons appear!
            if let Some(tokyo) = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == "Tokyo Dusk")
            {
                let _ = ctrl.apply_theme_preset(&tokyo, true, Some(window), cx);
            }
        });
        let settings_view = view.read(cx).settings_view();
        settings_view.update(cx, |sv, cx| sv.select_page(1, cx)); // Appearance page
    })
    .unwrap();

    save_shot(&mut cx, handle, out_dir, "04-settings-appearance-dark.png");

    // -------------------------------------------------------------------------
    // Shot 5: Live Theme Switch to GitHub Sharp Light (Thread + Terminal + Git)
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.cancel_theme_preview(Some(window), cx);
            let _ = ctrl.set_theme_mode(AppearanceMode::Light, Some(window), cx);
            ctrl.select_thread(main_thread_key.clone(), cx);
            let _ = ctrl.reattach_terminal_pane(cx);
            ctrl.diff_panel_open = true;
            cx.notify();
        });
    })
    .unwrap();

    save_shot(&mut cx, handle, out_dir, "05-thread-github-sharp-light.png");

    // -------------------------------------------------------------------------
    // Shot 6: Command Palette (⌘K) Overlay on Dark Theme
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.set_theme_mode(AppearanceMode::Dark, Some(window), cx);
            let _ = ctrl.detach_terminal_pane(cx);
            ctrl.diff_panel_open = false;
            ctrl.command_palette_open = true;
            cx.notify();
        });
    })
    .unwrap();

    save_shot(&mut cx, handle, out_dir, "06-command-palette-dark.png");

    // Cleanly terminate OS PTY and loopback servers.
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.terminate_terminal_process(cx);
        });
    });
    local_server.shutdown();
    staging_server.shutdown();
}
