//! Real Metal/WGPU offscreen GPUI Kit 0.12.0 screenshot generator for Platinum Desktop 1.0.
//!
//! Renders the actual compiled `WorkbenchView` across calm everyday working states,
//! expanded multi-repo code review, direct-input persistent OS PTY, the first-class
//! Devices & Runtimes topology map, focused single-sidebar Settings, refined Light
//! mode, and a compact `1024×700` laptop window with enlarged 15px text. Shots 13-25
//! open the Design Lab in the workbench shell: its Make, Graph and Understand panels,
//! the four GPU specimens (particles, shader skin, SDF material, glass and its reduced
//! transparency fallback), an edit previewed on the specimens and on the whole
//! workbench, that edit saved and activated with the Lab's own buttons and drawn on the
//! thread in dark and light, and the Lab at the `880×560` minimum window.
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
    AppContext as _, Bounds, HeadlessAppContext, ScrollDelta, WindowBounds, WindowOptions, point,
    px, size,
};
use platinum_core::appearance::AppearanceMode;
use platinum_core::design::PreviewScope;
use platinum_core::drafts::{DraftAttachment, ExecutionPermissionMode};
use platinum_core::file_context::{FileContextMode, FileRootDomain};
use platinum_core::ids::{EnvironmentId, MessageId, PartId, RequestId, RunId};
use platinum_core::panels::UnknownPanelRecord;
use platinum_core::settings::SettingScope;
use platinum_core::stream::{
    DecisionOption, MessagePart, MessageRole, RequestDeliveryState, RunPhase, ThreadMessage,
    UnknownRichPart,
};
use platinum_core::topology::{
    DurableObjectState, FlyVmState, ObservationState, ResourceNodeId, ResourceOperationState,
    RouteKind, RouteVerification, RuntimeNode, RuntimeNodeKind, ServiceHealth, TopologyEdge,
    TopologyEdgeKind, TopologyScope, TopologyViewMode, TransportRoute, WorldPoint,
};
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::{
    ActiveSurface, DesktopController, DesktopLaunchConfig, WorkbenchView, builtin_theme_presets,
};
use platinum_theorem::auth::MemoryCredentialStore;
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
        "Captured all Platinum Desktop Pass-4 Metal screenshots to {}",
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

/// Save a shot of role glass and print what the renderer did while drawing it: how many
/// backdrops it sampled and how many fell back to the tint. A glass shot then says
/// whether the glass sampled anything, which a uniform background can hide.
fn save_glass_shot(
    cx: &mut HeadlessAppContext,
    handle: gpui_kit::AnyWindowHandle,
    out_dir: &Path,
    filename: &str,
) {
    let before = gpui_apple::custom_pass::stats();
    save_shot(cx, handle, out_dir, filename);
    let drawn = gpui_apple::custom_pass::stats().since(&before);
    println!(
        "    backdrops sampled {}, tint fallbacks {}",
        drawn.backdrop_captures, drawn.backdrop_fallbacks
    );
}

/// Click a control by its element id, as a person would, and draw the result.
fn click(cx: &mut HeadlessAppContext, handle: gpui_kit::AnyWindowHandle, id: &str) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(id.to_string(), cx);
        window.render_frame(cx);
    })
    .unwrap_or_else(|e| panic!("click {id}: {e}"));
}

/// Click a control in the Design Lab's scrolling center column: scroll the column from
/// its top until the control is in view, then click it.
fn click_in_lab(cx: &mut HeadlessAppContext, handle: gpui_kit::AnyWindowHandle, id: &str) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        scroll_lab(window, 10_000.0, cx);
        for _ in 0..60 {
            if window.try_find(id.to_string()).is_some_and(|e| e.visible()) {
                break;
            }
            scroll_lab(window, -120.0, cx);
        }
        window.click(id.to_string(), cx);
        window.render_frame(cx);
    })
    .unwrap_or_else(|e| panic!("click {id}: {e}"));
}

/// Scroll the Lab's center column with the pointer over it, as a trackpad does; a
/// positive `dy` moves toward its top. The point is (700, 500) in a 1440x900 window,
/// scaled with the window so it stays in the center column at other sizes.
fn scroll_lab(window: &mut gpui_kit::Window, dy: f32, cx: &mut gpui_kit::App) {
    let viewport = window.viewport_size();
    let position = point(
        viewport.width * (700.0 / 1440.0),
        viewport.height * (500.0 / 900.0),
    );
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
            position,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..Default::default()
        }),
        cx,
    );
    window.render_frame(cx);
}

fn seed_rich_topology(controller: &gpui_kit::Entity<DesktopController>, cx: &mut gpui_kit::App) {
    controller.update(cx, |ctrl, cx| {
        let local_edge = ResourceNodeId::new("edge:env:local");
        let mac_mini = ResourceNodeId::new("device:mac-mini");
        let fly_vm = ResourceNodeId::new("fly:theorem-runner-iad");
        let cf_do = ResourceNodeId::new("cf-do:thread-coordinator");
        let sprite = ResourceNodeId::new("sprite:platinum-sandbox");

        ctrl.register_topology_resources(
            vec![
                RuntimeNode {
                    id: mac_mini.clone(),
                    label: "Mac mini".to_string(),
                    subtitle: "Studio host · macOS arm64".to_string(),
                    environment_id: Some(EnvironmentId::new("mac-mini")),
                    kind: RuntimeNodeKind::PersonalComputer {
                        os: "macOS arm64".to_string(),
                        is_this_device: false,
                        local_projects: vec!["Platinum Desktop".to_string(), "Theorem".to_string()],
                        active_sessions: 2,
                        capabilities: vec![
                            "Rust build cache".to_string(),
                            "Test runner".to_string(),
                            "Persistent PTY".to_string(),
                        ],
                    },
                    observation: ObservationState::LiveConnected {
                        detail: "Tailscale".to_string(),
                    },
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
                    routes: vec![
                        TransportRoute {
                            route_id: "mm-lan".to_string(),
                            kind: RouteKind::Lan,
                            label: "Studio LAN".to_string(),
                            endpoint: "https://mac-mini.local:4100".to_string(),
                            verification: RouteVerification::RecentlyVerified {
                                verified_label: "2m ago".to_string(),
                            },
                        },
                        TransportRoute {
                            route_id: "mm-ts".to_string(),
                            kind: RouteKind::Tailscale,
                            label: "Tailscale".to_string(),
                            endpoint: "https://mac-mini.tailnet.ts.net".to_string(),
                            verification: RouteVerification::InUse,
                        },
                        TransportRoute {
                            route_id: "mm-ssh".to_string(),
                            kind: RouteKind::SshTunnel,
                            label: "SSH tunnel".to_string(),
                            endpoint: "ssh://travis@mac-mini".to_string(),
                            verification: RouteVerification::SavedUnverified,
                        },
                    ],
                    attached_repos: vec!["Theorem".to_string(), "Theorem-UI".to_string()],
                    technical_details: vec![
                        ("Protocol".to_string(), "current-typed-theorem".to_string()),
                        ("Legacy/MCP calls".to_string(), "0".to_string()),
                    ],
                },
                RuntimeNode {
                    id: fly_vm.clone(),
                    label: "theorem-runner-iad".to_string(),
                    subtitle: "Fly Machine · iad · performance-2x".to_string(),
                    environment_id: None,
                    kind: RuntimeNodeKind::FlyMachine {
                        app: "theorem-runners".to_string(),
                        region: "iad".to_string(),
                        size_label: "performance-2x · 4 GB RAM".to_string(),
                        vm_state: FlyVmState::Started,
                        service_health: ServiceHealth::Initializing,
                        continues_when_window_closes: true,
                    },
                    observation: ObservationState::RecordedObservation {
                        status_label: "Initializing".to_string(),
                        observed_label: "40s ago".to_string(),
                    },
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
                    routes: vec![],
                    attached_repos: vec![],
                    technical_details: vec![
                        ("Machine ID".to_string(), "148ed12c09a289".to_string()),
                        ("Region".to_string(), "iad (Ashburn)".to_string()),
                    ],
                },
                RuntimeNode {
                    id: cf_do.clone(),
                    label: "ThreadCoordinator".to_string(),
                    subtitle: "theorem-sync · workspace-main".to_string(),
                    environment_id: None,
                    kind: RuntimeNodeKind::CloudflareDurableObject {
                        worker_app: "theorem-sync".to_string(),
                        namespace: "THREAD_COORDINATOR".to_string(),
                        object_name: "workspace-main".to_string(),
                        activity_state: DurableObjectState::Hibernating,
                        app_operations: vec![
                            "Inspect state".to_string(),
                            "View recorded activity".to_string(),
                        ],
                        recorded_activity: "Synced 3 threads · 4m ago".to_string(),
                    },
                    observation: ObservationState::RecordedObservation {
                        status_label: "Hibernating".to_string(),
                        observed_label: "4m ago".to_string(),
                    },
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
                    routes: vec![],
                    attached_repos: vec![],
                    technical_details: vec![
                        ("Worker".to_string(), "theorem-sync.workers.dev".to_string()),
                        ("Storage".to_string(), "SQLite DO storage".to_string()),
                    ],
                },
                RuntimeNode {
                    id: sprite.clone(),
                    label: "platinum-build-sandbox".to_string(),
                    subtitle: "Sprite · Rust 1.100 · checkpoint v3".to_string(),
                    environment_id: None,
                    kind: RuntimeNodeKind::SpriteEnvironment {
                        image: "theorem/rust-desktop:1.100".to_string(),
                        sessions: 1,
                        checkpoint_label: Some("pre-review-pass-2".to_string()),
                        continues_when_window_closes: true,
                    },
                    observation: ObservationState::RecordedObservation {
                        status_label: "Ready".to_string(),
                        observed_label: "1m ago".to_string(),
                    },
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
                    routes: vec![],
                    attached_repos: vec!["Theorem".to_string()],
                    technical_details: vec![],
                },
            ],
            vec![
                TopologyEdge {
                    id: "edge-client-mac-mini".to_string(),
                    from: ResourceNodeId::new("device:this-mac"),
                    to: mac_mini.clone(),
                    kind: TopologyEdgeKind::ClientRoute {
                        route_id: "mm-ts".to_string(),
                        route_kind: RouteKind::Tailscale,
                        verification: RouteVerification::InUse,
                    },
                },
                TopologyEdge {
                    id: "edge-peer-mini".to_string(),
                    from: local_edge.clone(),
                    to: mac_mini,
                    kind: TopologyEdgeKind::PeerLink {
                        scope_label: "Delegated builds".to_string(),
                        healthy: true,
                    },
                },
                TopologyEdge {
                    id: "edge-uses-do".to_string(),
                    from: local_edge.clone(),
                    to: cf_do,
                    kind: TopologyEdgeKind::UsesState,
                },
                TopologyEdge {
                    id: "edge-req-sprite".to_string(),
                    from: local_edge.clone(),
                    to: sprite,
                    kind: TopologyEdgeKind::Requires,
                },
                TopologyEdge {
                    id: "edge-req-fly".to_string(),
                    from: local_edge,
                    to: fly_vm,
                    kind: TopologyEdgeKind::Requires,
                },
            ],
            cx,
        );
    });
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
    // The host passes the Design Lab's GPU specimens draw with, as the app installs them.
    platinum_desktop::gpu::install();

    let launch = DesktopLaunchConfig {
        profile_dir,
        legacy_profile_dir: None,
        workspace_roots: vec![repo_theorem.clone(), repo_ui.clone()],
    };

    let controller = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(launch, Arc::new(MemoryCredentialStore::new()))
                .expect("load controller")
        })
    });
    let rt = cx.update(|cx| controller.read(cx).runtime_handle());

    let mut local_server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-platinum",
            "travis@platinum.local",
            "local-token",
            None,
            LocalProviderMode::FixedReply("Verified Theorem stream.".to_string()),
        ))
        .expect("start local theorem server");
    let mut mini_server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-studio",
            "travis@studio.local",
            "mini-token",
            None,
            LocalProviderMode::FixedReply("Mac mini ready.".to_string()),
        ))
        .expect("start studio server");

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
    // What this host draws, reported as the app reports it once its window is open:
    // without it every design resolves as if the renderer sampled no backdrop.
    let host = platinum_desktop::gpu::design_host();
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.set_design_environment(
                host.capabilities,
                host.reduced_transparency,
                Some(window),
                cx,
            )
        })
    })
    .unwrap();

    let main_thread_key = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.connect_environment(
                EnvironmentId::new("local"),
                "Local Mac",
                local_server.base_url(),
                Some("local-token".to_string()),
                cx,
            )
            .expect("connect local");
            ctrl.connect_environment(
                EnvironmentId::new("mac-mini"),
                "Mac mini",
                mini_server.base_url(),
                Some("mini-token".to_string()),
                cx,
            )
            .expect("connect mini");
            ctrl.select_environment(EnvironmentId::new("local"), cx)
                .expect("select local");
            let _ = ctrl.complete_onboarding(cx);

            let proj_id = ctrl.create_project("Platinum Workbench", cx).expect("project");
            ctrl.toggle_project_pinned(&proj_id, cx);

            let t1 = ctrl
                .create_thread(Some("Refactor stream reconnect & review".to_string()), cx)
                .expect("thread 1");
            ctrl.toggle_thread_pinned(&t1, cx);

            let t2 = ctrl
                .create_thread(Some("Run build suite on Mac mini".to_string()), cx)
                .expect("thread 2");
            if let Some(rec) = ctrl.catalog.thread_mut(&t2) {
                rec.run_phase = RunPhase::ProviderActive;
            }

            let t3 = ctrl
                .create_thread(Some("Refine light theme surface contrast".to_string()), cx)
                .expect("thread 3");
            if let Some(rec) = ctrl.catalog.thread_mut(&t3) {
                rec.run_phase = RunPhase::Completed;
            }

            // Populate realistic conversation with clear hierarchy:
            // compact activity rows + clean editorial prose + elevated decision cards + calm placeholder.
            if let Some(thread) = ctrl.catalog.thread_mut(&t1) {
                thread.run_phase = RunPhase::WaitingForUser;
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
                            text: "Check why the stream reconnect skips cursor 0, run the test suite, and stage just the cursor fix in `Theorem`.".to_string(),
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
                                summary: "Inspected reconnect guard in stream_projector.rs".to_string(),
                                text: "When a connection drops before the first event arrives, applied_cursor stays 0 and can_reconnect returned false.".to_string(),
                            },
                            MessagePart::CommandActivity {
                                part_id: PartId::new("p-c1"),
                                command: "cargo test --workspace --locked".to_string(),
                                exit_code: Some(0),
                                output_preview: "test result: ok. 30 passed; 0 failed".to_string(),
                            },
                            MessagePart::FileActivity {
                                part_id: PartId::new("p-f1"),
                                repository_id: None,
                                path: "Theorem/stream_projector.rs".to_string(),
                                summary: "Updated reconnect condition and comment (2 hunks)".to_string(),
                            },
                            MessagePart::Text {
                                part_id: PartId::new("p-a1"),
                                text: "I found the issue in `stream_projector.rs` — `can_reconnect()` only checked `gap_detected`, so an early disconnect before sequence `1` wouldn't resume.\n\nAll **30 workspace tests** pass with the guard updated. Before committing, let me know which hunks you want included:".to_string(),
                            },
                            MessagePart::Question {
                                part_id: PartId::new("p-q1"),
                                request_id: RequestId::new("req-q-01"),
                                run_id: None,
                                prompt: "Which hunks in stream_projector.rs should be committed now?".to_string(),
                                options: vec![
                                    DecisionOption::named("Commit reconnect fix only"),
                                    DecisionOption::named("Commit both hunks"),
                                    DecisionOption::named("Leave unstaged"),
                                ],
                                answered: Some("Commit reconnect fix only".to_string()),
                                delivery: RequestDeliveryState::Acknowledged {
                                    outcome: "Commit reconnect fix only".to_string(),
                                    receipt_seq: Some(4),
                                },
                            },
                            MessagePart::Approval {
                                part_id: PartId::new("p-ap1"),
                                request_id: RequestId::new("req-approve-01"),
                                run_id: None,
                                action_summary: "Commit 1 selected hunk to Theorem on branch main".to_string(),
                                status: "Pending".to_string(),
                                delivery: RequestDeliveryState::Pending,
                            },
                            MessagePart::Unknown(UnknownRichPart {
                                kind: "future.unity.scene-viewport".to_string(),
                                schema_version: 2,
                                resource_ref: Some("theorem.resource-ref/1:scene:main-level".to_string()),
                                payload: json!({ "scene": "Assets/Main.unity", "camera": [0.0, 2.5, -8.0] }),
                                extra: Map::new(),
                            }),
                        ],
                    ),
                ];
            }

            // Preserved future panel stored quietly (NO loud yellow banner in thread!).
            ctrl.panels
                .upsert_unknown_panel(UnknownPanelRecord {
                    id: "future-unity-scene".to_string(),
                    kind: "unity.scene-inspector".to_string(),
                    revision: 4,
                    payload: json!({ "scene": "Assets/Main.unity" }),
                })
                .expect("seed unknown panel");

            // Refresh multi-repo diffs + seed review notes (one healthy, one moved line).
            let _ = ctrl.refresh_repo_diffs(cx);
            let theorem_rid = ctrl.workspace_repos[0].repository_id.clone();
            let ui_rid = ctrl.workspace_repos[1].repository_id.clone();
            ctrl.toggle_hunk_selection(&theorem_rid, 0, cx);
            ctrl.commit_message = "fix(stream): reconnect when cursor is zero".to_string();

            let _ = ctrl.add_review_draft(
                theorem_rid,
                "stream_projector.rs",
                4,
                "Confirm gap_detected clears after replay finishes",
                cx,
            );
            let _ = ctrl.add_review_draft(
                ui_rid,
                "workbench_theme.rs",
                10,
                "Check corner radius on compact windows",
                cx,
            );
            std::fs::write(repo_ui.join("README.md"), "# Theorem-UI\n").expect("write readme");
            run_git(&repo_ui, &["add", "README.md"]);
            run_git(&repo_ui, &["commit", "-m", "docs: add readme"]);
            ctrl.check_review_drafts_staleness(cx);

            ctrl.add_draft_attachment(
                &t1,
                DraftAttachment::simple("att-1", "stream_projector.rs", "text/x-rust", 1842),
                cx,
            );
            ctrl.set_thread_permission_mode(&t1, ExecutionPermissionMode::AutoAcceptEdits, cx);
            let _ = ctrl.enqueue_active_draft(
                &t1,
                Some("Run cargo clippy --workspace --locked after committing.".to_string()),
                cx,
            );
            ctrl.drafts.set_text(
                &t1,
                "Looks clean — commit the reconnect fix and run the build on Mac mini.",
            );

            ctrl.active_surface = ActiveSurface::Home;
            ctrl.rebuild_live_topology();
            cx.notify();
            t1
        })
    });

    cx.update(|cx| seed_rich_topology(&controller, cx));

    // Also add a realistic PersonalFolder root so FilesView shows multi-domain roots cleanly.
    let notes_dir = tmp.path().join("Architecture-Notes");
    std::fs::create_dir_all(&notes_dir).expect("mkdir notes");
    std::fs::write(
        notes_dir.join("pass3-checklist.md"),
        "# Platinum Desktop Pass 3\n\n- Single integrated macOS TitleBar\n- Spatial Devices & Runtimes canvas\n- Guarded atomic disk publication\n- Styled ANSI/256/RGB PTY terminal\n",
    )
    .expect("write checklist");
    let notes_root = cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let rid = ctrl.admit_file_root(
                EnvironmentId::new("local"),
                FileRootDomain::PersonalFolder,
                "Notes",
                notes_dir.clone(),
                false,
                cx,
            );
            ctrl.files_panel_open = false;
            rid
        })
    });

    // Apply Pass 4 candidate warm-neutral + modest-violet dark palette (`Platinum Slate`) as baseline!
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            if let Some(slate) = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == "Platinum Slate")
            {
                let _ = ctrl.apply_theme_preset(&slate, false, Some(window), cx);
            }
        });
    })
    .unwrap();

    // -------------------------------------------------------------------------
    // Shot 1: Pass 4 Warm-Neutral Calm Home (Platinum Slate Dark)
    // -------------------------------------------------------------------------
    save_shot(&mut cx, handle, out_dir, "01-home-platinum-slate-dark.png");

    // -------------------------------------------------------------------------
    // Shot 2: Integrated Thread (Permission Mode + Queued Follow-Up + File Chip + Speech)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.select_thread(main_thread_key.clone(), cx);
            let _ = ctrl.attach_file_to_active_thread(
                &notes_root,
                "pass3-checklist.md",
                FileContextMode::PinnedSnapshot,
                None,
                cx,
            );
        });
    });
    save_shot(&mut cx, handle, out_dir, "02-thread-integrated-dark.png");

    // -------------------------------------------------------------------------
    // Shot 3: Native Multi-Root Files & Syntax-Highlighted GPUI Kit Editor (`P3-07`, `P3-08`)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let proj_root = ctrl
                .files
                .catalog
                .active_roots()
                .into_iter()
                .find(|r| r.domain == FileRootDomain::ProjectCheckout)
                .map(|r| r.root_id.clone());
            if let Some(rid) = proj_root {
                let _ = ctrl.open_file_in_editor(&rid, "stream_projector.rs", cx);
            }
        });
    });
    save_shot(&mut cx, handle, out_dir, "03-files-editor-context-dark.png");

    // -------------------------------------------------------------------------
    // Shot 4: Complete Styled ANSI/256/RGB Multi-Session Terminal + Tasks Drawer (`P3-09`)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.files_panel_open = false;
            ctrl.open_terminal(repo_theorem.clone(), 20, 100, cx)
                .expect("spawn OS PTY");
            ctrl.send_terminal_command(
                "printf '\\033[1;32m✓ PASS\\033[0m \\033[38;2;97;175;239mplatinum-desktop\\033[0m \\033[1;33m72/72 tests\\033[0m · 日本語🚀\\n' && git status -sb",
                cx,
            )
            .expect("send ANSI command to PTY");
            ctrl.terminal_processes_open = true;
        });
    });
    let pty_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < pty_deadline {
        let ready = cx.update(|cx| {
            controller
                .read(cx)
                .active_terminal_snapshot()
                .is_some_and(|s| s.screen_text.contains("stream_projector.rs"))
        });
        if ready {
            break;
        }
        thread::sleep(Duration::from_millis(60));
    }
    cx.update(|cx| {
        controller.update(cx, |_, cx| cx.notify());
    });
    save_shot(&mut cx, handle, out_dir, "04-terminal-styled-ansi-dark.png");

    // -------------------------------------------------------------------------
    // Shot 5: Expanded Multi-Repo Code Review (Branch Switcher + Files + Inline Hunks)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.terminal_processes_open = false;
            let _ = ctrl.detach_terminal_pane(cx);
            ctrl.diff_panel_open = true;
            ctrl.diff_panel_expanded = true;
            let _ = ctrl.refresh_repo_diffs(cx);
        });
    });
    save_shot(&mut cx, handle, out_dir, "05-review-expanded-dark.png");

    // -------------------------------------------------------------------------
    // Shot 6: Interactive Spatial Devices & Runtimes Map (Before Drag, `P3-02`)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.diff_panel_open = false;
            ctrl.diff_panel_expanded = false;
            ctrl.open_devices_for_environment(None, cx);
            ctrl.set_topology_scope(TopologyScope::AllResources, cx);
            ctrl.set_topology_view_mode(TopologyViewMode::Map, cx);
            ctrl.select_topology_node(ResourceNodeId::new("device:mac-mini"), cx);
        });
    });
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "06-devices-map-before-drag-dark.png",
    );

    // -------------------------------------------------------------------------
    // Shot 7: Interactive Spatial Map AFTER Dragging Node (Attached Bezier Edges Moved!)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.topology_layout.pin_node(
                ResourceNodeId::new("device:mac-mini"),
                WorldPoint::new(410.0, 420.0),
            );
            ctrl.select_topology_edge(Some("edge-client-mac-mini".to_string()), cx);
        });
    });
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "07-devices-map-after-drag-dark.png",
    );

    // -------------------------------------------------------------------------
    // Shot 8: Devices & Runtimes List View (Same Projection, `P3-02 #4`)
    // -------------------------------------------------------------------------
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.select_topology_edge(None, cx);
            ctrl.set_topology_view_mode(TopologyViewMode::List, cx);
        });
    });
    save_shot(&mut cx, handle, out_dir, "08-devices-list-view-dark.png");

    // -------------------------------------------------------------------------
    // Shot 9: Focused Single-Sidebar Settings — Pass 4 Clean Appearance (`Platinum Slate` + live preview parity)
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.active_surface = ActiveSurface::Settings;
            let env_scope = SettingScope::Environment {
                environment_id: EnvironmentId::new("local"),
            };
            ctrl.set_settings_scope(env_scope, cx);
            ctrl.inject_next_settings_write_failure("connection paused");
            let _ = ctrl.write_setting_value("composer.send_on_enter", json!(false), cx);
            if let Some(slate) = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == "Platinum Slate")
            {
                let _ = ctrl.apply_theme_preset(&slate, true, Some(window), cx);
            }
        });
        let settings_view = view.read(cx).settings_view();
        settings_view.update(cx, |sv, cx| sv.select_page(1, cx));
    })
    .unwrap();
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "09-settings-appearance-clean-dark.png",
    );

    // -------------------------------------------------------------------------
    // Shot 10: Editable Searchable Keybindings Settings Page (`P3-06 #7`, `P4-03`)
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, _, cx| {
        let settings_view = view.read(cx).settings_view();
        settings_view.update(cx, |sv, cx| sv.select_page(4, cx));
    })
    .unwrap();
    save_shot(&mut cx, handle, out_dir, "10-settings-keybindings-dark.png");

    // -------------------------------------------------------------------------
    // Shot 11: Pass 4 Candidate Warm-Neutral Light Composition (`Platinum Paper`)
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.cancel_theme_preview(Some(window), cx);
            if let Some(paper) = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == "Platinum Paper")
            {
                let _ = ctrl.apply_theme_preset(&paper, false, Some(window), cx);
            } else {
                let _ = ctrl.set_theme_mode(AppearanceMode::Light, Some(window), cx);
            }
            ctrl.select_thread(main_thread_key.clone(), cx);
            ctrl.diff_panel_open = true;
            ctrl.diff_panel_expanded = false;
            cx.notify();
        });
    })
    .unwrap();
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "11-thread-light-platinum-paper.png",
    );

    // -------------------------------------------------------------------------
    // Shot 12: Compact Laptop Window (1024x700) with Enlarged 15px Text (`P4-AT-14`)
    // -------------------------------------------------------------------------
    let ctrl_compact = controller.clone();
    let (compact_handle, _) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1024.0), px(700.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_compact.clone(), window, cx)),
        )
        .expect("open compact 1024x700 window")
    });
    cx.update_window(compact_handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            if let Some(slate) = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == "Platinum Slate")
            {
                let _ = ctrl.apply_theme_preset(&slate, false, Some(window), cx);
            }
            let _ = ctrl.set_font_size(15.0, Some(window), cx);
            ctrl.select_thread(main_thread_key.clone(), cx);
            ctrl.diff_panel_open = false;
            ctrl.terminal_drawer_open = false;
            cx.notify();
        });
    })
    .unwrap();
    save_shot(
        &mut cx,
        compact_handle,
        out_dir,
        "12-compact-window-1024x700.png",
    );

    // -------------------------------------------------------------------------
    // Shots 13-25: the Design Lab, opened in the workbench shell; its four modes
    // and GPU specimens; an edit previewed on the specimens and then on the whole
    // workbench; the edit saved and activated with the Lab's own buttons, drawing
    // the composer and sidebar; and the Lab at the minimum window size.
    // -------------------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            if let Some(slate) = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == "Platinum Slate")
            {
                let _ = ctrl.apply_theme_preset(&slate, false, Some(window), cx);
            }
            let _ = ctrl.set_font_size(14.0, Some(window), cx);
            ctrl.diff_panel_open = false;
            ctrl.terminal_drawer_open = false;
            ctrl.open_design_lab(cx);
        });
        // The live particle field runs only while its window is active.
        window.activate_window();
    })
    .unwrap();
    save_shot(&mut cx, handle, out_dir, "13-design-lab-make-dark.png");
    // Make, Graph and Understand draw their panel beside the specimen stage, so each
    // mode's controls are in view as soon as its tab is chosen. 13b scrolls Make's
    // longer panel to its lower controls.
    click_in_lab(&mut cx, handle, "design-lab-mode-make");
    cx.update_window(handle, |_, window, cx| scroll_lab(window, -640.0, cx))
        .unwrap();
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "13b-design-lab-make-controls-dark.png",
    );
    for (id, file) in [
        ("design-lab-mode-graph", "14-design-lab-graph-dark.png"),
        (
            "design-lab-mode-understand",
            "15-design-lab-understand-dark.png",
        ),
    ] {
        // The tabs scroll with the column: return to its top to reach them.
        click_in_lab(&mut cx, handle, id);
        save_shot(&mut cx, handle, out_dir, file);
    }
    // Shot 15b: Understand after a composer capture. Each result says what applying it to
    // the composer changes, with Apply and Replace design beside it.
    let lab = cx.update(|cx| view.read(cx).design_lab());
    cx.update(|cx| {
        lab.update(cx, |lab, cx| {
            lab.infer_png(flat_composer_capture(), "composer.png", cx)
        })
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    while !cx.update(|cx| {
        matches!(
            lab.read(cx).inference(),
            Some(platinum_desktop::design_lab::Job::Done(_))
        )
    }) {
        assert!(
            Instant::now() < deadline,
            "the capture's inference did not finish"
        );
        cx.run_until_parked();
        thread::sleep(Duration::from_millis(20));
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        scroll_lab(window, 10_000.0, cx);
        // Scroll until the first result's commands sit fully in view, so the shot shows its
        // specimens (now, after Apply, after Replace), what applying changes, and both
        // commands.
        let viewport = f32::from(window.viewport_size().height);
        for _ in 0..80 {
            if window
                .try_find("design-lab-candidate-0-compose")
                .is_some_and(|e| e.visible() && f32::from(e.bounds().bottom()) + 24.0 <= viewport)
            {
                break;
            }
            scroll_lab(window, -120.0, cx);
        }
    })
    .unwrap();
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "15b-design-lab-understand-capture-dark.png",
    );
    cx.update_window(handle, |_, window, cx| scroll_lab(window, 10_000.0, cx))
        .unwrap();
    for (id, file) in [
        (
            "design-lab-mode-gpu",
            "16-design-lab-gpu-particles-dark.png",
        ),
        (
            "design-lab-gpu-skin",
            "17-design-lab-gpu-shader-skin-dark.png",
        ),
        (
            "design-lab-gpu-sdf",
            "18-design-lab-gpu-sdf-material-dark.png",
        ),
        ("design-lab-gpu-glass", "19-design-lab-gpu-glass-dark.png"),
        (
            "design-lab-reduced-transparency",
            "20-design-lab-glass-reduced-transparency-dark.png",
        ),
    ] {
        click(&mut cx, handle, id);
        save_shot(&mut cx, handle, out_dir, file);
    }
    click(&mut cx, handle, "design-lab-reduced-transparency");
    click(&mut cx, handle, "design-lab-mode-make");

    // An edit made with the Lab's controls: navigation in the gradient material and a
    // rounder composer. It shows on the specimens first.
    let composer_shape = {
        use platinum_core::design::dl;
        dl::Recipe::calm()
            .binding(dl::Role::Composer, dl::recipe::Slot::Shape)
            .expect("Calm binds the composer's shape")
            .0
    };
    click(&mut cx, handle, "design-lab-role-navigation");
    click_in_lab(&mut cx, handle, "design-lab-material-gradient");
    click(&mut cx, handle, "design-lab-role-composer");
    for _ in 0..4 {
        click_in_lab(
            &mut cx,
            handle,
            &format!("design-lab-step-{composer_shape}-radius-up"),
        );
    }
    cx.update_window(handle, |_, window, cx| scroll_lab(window, 10_000.0, cx))
        .unwrap();
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "21-design-lab-edited-specimens-dark.png",
    );
    click(&mut cx, handle, "design-lab-scope-workbench");
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "22-design-lab-workbench-preview-dark.png",
    );

    // Save and activate with the Lab's buttons, then go back to the thread.
    click(&mut cx, handle, "design-lab-save");
    click(&mut cx, handle, "design-lab-activate");
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.select_thread(main_thread_key.clone(), cx)
        });
    });
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "23-thread-accepted-design-dark.png",
    );
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.set_theme_mode(AppearanceMode::Light, Some(window), cx);
        });
    })
    .unwrap();
    save_shot(
        &mut cx,
        handle,
        out_dir,
        "24-thread-accepted-design-light.png",
    );

    let ctrl_min = controller.clone();
    let (min_handle, _) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(880.0), px(560.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_min.clone(), window, cx)),
        )
        .expect("open minimum 880x560 window")
    });
    cx.update(|cx| controller.update(cx, |ctrl, cx| ctrl.open_design_lab(cx)));
    save_shot(
        &mut cx,
        min_handle,
        out_dir,
        "25-design-lab-minimum-880x560-light.png",
    );

    // Shots 26-29: the composer's role glass. In the main window the composer takes
    // glass over the stage's stripes, in light and in dark; the material status names
    // what the renderer drew. The glass is then previewed on the whole workbench, and
    // the Lab is drawn again in a wide 1920x1200 window.
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| ctrl.open_design_lab(cx));
        window.activate_window();
    })
    .unwrap();
    click_in_lab(&mut cx, handle, "design-lab-mode-make");
    click(&mut cx, handle, "design-lab-role-composer");
    click_in_lab(&mut cx, handle, "design-lab-material-glass");
    click_in_lab(&mut cx, handle, "design-lab-backdrop-stripes");
    cx.update_window(handle, |_, window, cx| scroll_lab(window, 10_000.0, cx))
        .unwrap();
    save_glass_shot(
        &mut cx,
        handle,
        out_dir,
        "26-design-lab-composer-glass-stripes-light.png",
    );
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.set_theme_mode(AppearanceMode::Dark, Some(window), cx);
        });
    })
    .unwrap();
    save_glass_shot(
        &mut cx,
        handle,
        out_dir,
        "27-design-lab-composer-glass-stripes-dark.png",
    );
    // Leaving the Lab ends a workbench preview chosen there, so the thread is shown
    // with the candidate staged on the whole workbench from outside the Lab, as an
    // agent's late preview stages it.
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            ctrl.select_thread(main_thread_key.clone(), cx)
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| {
            let candidate = ctrl
                .appearance
                .design_candidate()
                .cloned()
                .expect("the composer glass is still the candidate");
            ctrl.stage_design(
                &candidate.design.name,
                candidate.design.recipe,
                PreviewScope::Workbench,
                Some(window),
                cx,
            )
            .expect("stage the composer glass on the workbench");
        });
    })
    .unwrap();
    save_glass_shot(
        &mut cx,
        handle,
        out_dir,
        "28-thread-composer-glass-preview-dark.png",
    );

    let ctrl_wide = controller.clone();
    let (wide_handle, _) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1920.0), px(1200.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(ctrl_wide.clone(), window, cx)),
        )
        .expect("open wide 1920x1200 window")
    });
    cx.update_window(wide_handle, |_, window, cx| {
        controller.update(cx, |ctrl, cx| ctrl.open_design_lab(cx));
        window.activate_window();
    })
    .unwrap();
    click_in_lab(&mut cx, wide_handle, "design-lab-mode-make");
    click(&mut cx, wide_handle, "design-lab-role-composer");
    click_in_lab(&mut cx, wide_handle, "design-lab-material-glass");
    click_in_lab(&mut cx, wide_handle, "design-lab-backdrop-stripes");
    cx.update_window(wide_handle, |_, window, cx| {
        scroll_lab(window, 10_000.0, cx)
    })
    .unwrap();
    save_glass_shot(
        &mut cx,
        wide_handle,
        out_dir,
        "29-design-lab-composer-glass-1920x1200-dark.png",
    );

    // Clean shutdown of OS PTY and loopback servers.
    cx.update(|cx| {
        controller.update(cx, |ctrl, cx| {
            let _ = ctrl.terminate_terminal_process(cx);
        });
    });
    local_server.shutdown();
    mini_server.shutdown();
}

/// A composer on a uniform ground with a flat fill, as one screenshot would show it (the
/// same capture as the mounted Understand tests).
fn flat_composer_capture() -> Vec<u8> {
    use dl::palette::{ColorRole, Pin, Scheme};
    use dl::recipe::{Edit, Role, Scope};
    use platinum_core::design::dl;
    let limits = dl::Limits::default();
    let mut recipe = dl::Recipe::calm();
    for edit in [
        Edit::SetParam {
            node: "palette".into(),
            param: "canvas".into(),
            value: dl::graph::ParamValue::text("#e9e4d8"),
        },
        Edit::Pin {
            scope: Scope::Role(Role::Composer),
            role: ColorRole::Elevated,
            pin: Some(Pin::both("#f4f7fb")),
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
