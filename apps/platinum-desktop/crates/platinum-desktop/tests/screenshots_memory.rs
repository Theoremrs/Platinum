//! Offscreen screenshots of the memory surfaces, in the dark and light presets,
//! against a local test owner. No person's data is read.
//!
//! `PLATINUM_SCREENSHOT_DIR=/path cargo test --locked -p platinum-desktop --test screenshots_memory`

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, HeadlessAppContext, SharedString,
    WindowBounds, WindowOptions, px, size,
};
use platinum_core::ids::{EnvironmentId, ScopedThreadKey, ThreadId};
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::memory_controller::MemoryAction;
use platinum_desktop::settings_view::SOURCES_PAGE_IX;
use platinum_desktop::{
    ActiveSurface, DesktopController, DesktopLaunchConfig, WorkbenchView, builtin_theme_presets,
};
use platinum_theorem::auth::MemoryCredentialStore;
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use tempfile::TempDir;

fn main() {
    let out = std::env::var("PLATINUM_SCREENSHOT_DIR").expect("PLATINUM_SCREENSHOT_DIR");
    std::fs::create_dir_all(&out).expect("output folder");
    let themes = [("Platinum Slate", "dark"), ("Platinum Paper", "light")];
    // With a real node named, only export and restore are run, against it.
    if let Ok(url) = std::env::var("THEOREM_REAL_URL") {
        let token = std::env::var("THEOREM_REAL_TOKEN").expect("THEOREM_REAL_TOKEN");
        for (preset, mode) in themes {
            capture_restore(Path::new(&out), preset, mode, &url, &token);
        }
        return;
    }
    for (preset, mode) in themes {
        capture(Path::new(&out), preset, mode);
    }
}

struct Stage {
    cx: HeadlessAppContext,
    win: AnyWindowHandle,
    view: Entity<WorkbenchView>,
    ctrl: Entity<DesktopController>,
    out: std::path::PathBuf,
    mode: &'static str,
}

impl Stage {
    fn visible(&mut self, id: &str) -> bool {
        let id = SharedString::from(id.to_string());
        self.cx
            .update_window(self.win, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_some()
            })
            .expect("window")
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            // The app's polling runs on the test clock, which only moves when told.
            self.cx.advance_clock(Duration::from_millis(20));
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "never saw {what}");
            thread::sleep(Duration::from_millis(30));
        }
    }

    fn shown(&mut self, id: &str) {
        self.until(id, |s| s.visible(id));
    }

    fn click(&mut self, id: &str) {
        self.shown(id);
        let id = SharedString::from(id.to_string());
        self.cx
            .update_window(self.win, |_, window, cx| {
                window.click(id, cx);
                window.render_frame(cx);
            })
            .expect("window");
        self.cx.run_until_parked();
    }

    fn drive(
        &mut self,
        f: impl FnOnce(&mut DesktopController, &mut gpui_kit::Context<DesktopController>),
    ) {
        let ctrl = self.ctrl.clone();
        self.cx.update(|cx| {
            ctrl.update(cx, |c, cx| {
                f(c, cx);
                cx.notify();
            })
        });
        self.cx.run_until_parked();
    }

    fn connect(&mut self, url: &str, token: &str) {
        let (url, token) = (url.to_string(), token.to_string());
        self.drive(move |c, cx| {
            c.connect_environment(
                EnvironmentId::new("local"),
                "This computer",
                url,
                Some(token),
                cx,
            )
            .expect("connect");
        });
    }

    fn sources_page(&mut self) {
        self.click("platinum-nav-settings");
        let view = self.view.clone();
        self.cx.update(|cx| {
            let settings = view.read(cx).settings_view();
            settings.update(cx, |sv, cx| sv.select_page(SOURCES_PAGE_IX, cx));
        });
        self.shown("platinum-sources");
    }

    fn shot(&mut self, name: &str) {
        // Let spinners and arriving answers settle.
        for _ in 0..10 {
            self.cx.advance_clock(Duration::from_millis(100));
            thread::sleep(Duration::from_millis(30));
            self.cx.run_until_parked();
        }
        self.cx
            .update_window(self.win, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .expect("window");
        let path = self.out.join(format!("{name}-{}.png", self.mode));
        self.cx
            .capture_screenshot(self.win)
            .expect("screenshot")
            .save(&path)
            .expect("save");
        println!("saved {}", path.display());
    }
}

/// A `launchctl` and `lsof` that answer for a node job that exists only here.
fn pretend_node_job(dir: &Path, port: u16) -> platinum_desktop::local_node::NodeJobs {
    use std::os::unix::fs::PermissionsExt as _;
    let agents = dir.join("agents");
    std::fs::create_dir_all(&agents).expect("agents");
    let job = serde_json::json!({
        "Label": "test.theorem.node",
        "ProgramArguments": ["theorem", "node", "run", "--port", port.to_string()],
    });
    std::fs::write(agents.join("node.plist"), job.to_string()).expect("plist");
    let script = |name: &str, body: &str| {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        path
    };
    platinum_desktop::local_node::NodeJobs {
        launchctl: script("launchctl", "echo ' pid = 4242'"),
        lsof: script("lsof", "echo 4242"),
        agents_dir: agents,
    }
}

/// Export with a passphrase from a real node, then restore the file into it.
fn capture_restore(out: &Path, preset: &'static str, mode: &'static str, url: &str, token: &str) {
    let tmp = TempDir::new().expect("temp dir");
    let mut s = window(out, preset, mode, tmp.path());
    s.connect(url, token);
    s.sources_page();
    s.shown("platinum-archive-export");
    let file = tmp.path().join("memory.theorem-archive");
    let passphrase = "synthetic passphrase";
    let target = file.clone();
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::Export {
                path: target,
                passphrase: Some(passphrase.into()),
            },
            cx,
        );
    });
    let ctrl = s.ctrl.clone();
    let said = move |s: &mut Stage, start: &'static str| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory
                .archive
                .summary
                .as_deref()
                .filter(|said| said.starts_with(start))
                .map(str::to_string)
        })
    };
    s.until("the export", |s| said(s, "Saved ").is_some());
    println!("{}", said(&mut s, "Saved ").expect("saved"));

    // The wrong passphrase reads nothing.
    let chosen = file.clone();
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: chosen,
                passphrase: Some("not it".into()),
            },
            cx,
        );
    });
    let ctrl = s.ctrl.clone();
    s.until("the refusal", |s| {
        s.cx.update(|cx| ctrl.read(cx).memory.failure.is_some())
    });
    s.cx.update(|cx| {
        let failure = ctrl.read(cx).memory.failure.clone().expect("refused");
        println!("wrong passphrase: {}", failure.message);
        assert!(ctrl.read(cx).memory.archive.staged.is_none());
    });
    s.shot("09a-restore-wrong-passphrase");

    let chosen = file.clone();
    s.drive(move |c, cx| {
        c.memory.failure = None;
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: chosen,
                passphrase: Some(passphrase.into()),
            },
            cx,
        );
    });
    s.shown("platinum-archive-preview");
    s.shot("09b-restore-preview");
    s.click("platinum-archive-restore");
    s.click("platinum-memory-confirm-0");
    let ctrl = s.ctrl.clone();
    s.until("the restore", |s| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory
                .archive
                .summary
                .as_deref()
                .is_some_and(|said| said.starts_with("Restored "))
        })
    });
    s.cx.update(|cx| {
        println!("{:?}", ctrl.read(cx).memory.archive.summary);
    });
    s.shot("09c-restored");
}

/// The app's window on a profile under `dir`, in one of the two presets.
fn window(out: &Path, preset: &'static str, mode: &'static str, dir: &Path) -> Stage {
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
        profile_dir: dir.join("profile"),
        legacy_profile_dir: None,
        workspace_roots: Vec::new(),
    };
    let ctrl = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(launch, Arc::new(MemoryCredentialStore::new()))
                .expect("load controller")
        })
    });
    let for_window = ctrl.clone();
    let (win, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.0), px(1400.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(for_window.clone(), window, cx)),
        )
        .expect("window")
    });
    cx.update_window(win.into(), |_, window, cx| {
        ctrl.update(cx, |c, cx| {
            let theme = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == preset)
                .expect("preset");
            let _ = c.apply_theme_preset(&theme, false, Some(window), cx);
        });
    })
    .expect("window");
    Stage {
        cx,
        win: win.into(),
        view,
        ctrl,
        out: out.to_path_buf(),
        mode,
    }
}

fn capture(out: &Path, preset: &'static str, mode: &'static str) {
    let tmp = TempDir::new().expect("temp dir");
    let mut s = window(out, preset, mode, tmp.path());
    let rt = s.cx.update(|cx| s.ctrl.read(cx).runtime_handle());
    let mut server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-shots",
            "shots@example.invalid",
            "shots-token",
            None,
            LocalProviderMode::FixedReply("This reply stays in the private session.".into()),
        ))
        .expect("test owner");
    server.seed_thread("thr-a", "Plan the list", Some("avery"));

    let port = server
        .base_url()
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("port");
    let jobs = pretend_node_job(tmp.path(), port);
    s.drive(|c, _| c.node_jobs = jobs);
    s.connect(&server.base_url(), "shots-token");

    // Setup during onboarding: the choice, the folders, then what was found.
    s.drive(|c, _| c.active_surface = ActiveSurface::Onboarding);
    s.cx.update_window(s.win, |_, window, cx| {
        window.render_frame(cx);
        window.within("platinum-onboard-choice").click(0usize, cx);
        window.render_frame(cx);
    })
    .expect("window");
    s.cx.run_until_parked();
    s.click("platinum-setup-adapter-claude-code");
    s.shot("01-setup-choose");
    // The owner is still opening its store, then gets there.
    server.memory(|m| m.preview_not_ready = 10_000);
    s.click("platinum-setup-preview");
    s.shown("platinum-setup-waiting-long");
    s.shot("01b-setup-waiting");
    server.memory(|m| m.preview_not_ready = 0);
    s.shown("platinum-setup-preview-claude-code");
    server.memory(|m| {
        m.preview_reading_polls = 10_000;
        m.preview_not_judged = 1;
    });
    s.click("platinum-setup-preview");
    s.shown("platinum-setup-reading-claude-code");
    s.shot("02a-setup-reading");
    server.memory(|m| {
        m.preview_reading_polls = 0;
        m.preview_not_judged = 0;
    });
    s.click("platinum-setup-preview");
    s.until("the reading to end", |s| {
        !s.visible("platinum-setup-reading-claude-code")
    });
    s.shot("02-setup-preview");
    s.click("platinum-setup-connect");
    s.until("a source", |_| server.memory(|m| !m.sources.is_empty()));
    server.memory(|m| m.seed_samples());
    let source = server.memory(|m| m.sources.keys().next().cloned().expect("source"));

    s.drive(|c, _| c.active_surface = ActiveSurface::Home);
    s.sources_page();
    s.drive(|c, cx| {
        c.run_memory(MemoryAction::LoadSources, cx);
        c.run_memory(MemoryAction::LoadReviews, cx);
    });
    s.shown(&format!("src-row-{source}"));
    // A reload asked while one is still in flight is dropped, so ask until seen.
    s.until("the question", |s| {
        s.drive(|c, cx| c.run_memory(MemoryAction::LoadReviews, cx));
        s.visible("review-0-confirm")
    });
    s.shot("03-settings-sources");
    s.click(&format!("src-open-{source}"));
    s.click(&format!("src-why-{source}-0"));
    s.shown(&format!("src-reason-{source}-0"));
    s.shot("03b-source-opened");
    s.click(&format!("src-open-{source}"));
    s.click(&format!("src-erase-{source}"));
    s.shown("platinum-memory-confirm-0");
    s.shot("04-forget-asks-first");
    s.drive(|c, cx| c.dismiss_confirmation(cx));
    s.click("platinum-tb-back");

    let thread = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-a"));
    let open = thread.clone();
    s.drive(move |c, cx| c.select_thread(open, cx));
    s.drive(|c, cx| {
        c.run_memory(
            MemoryAction::Explain {
                issue_key: "avery:commitment:C:due".into(),
            },
            cx,
        );
    });
    s.shown("platinum-belief-inspector");
    s.shot("05-why-beside-chat");
    s.drive(|c, _| c.memory.explanation = None);

    // A comparison with one change ticked.
    server.memory(|m| m.changed_in_fork = vec!["avery:language_pref:cpp".into()]);
    s.drive(|c, cx| {
        c.run_memory(
            MemoryAction::PreviewFork {
                issue_key: "avery:commitment:C:due".into(),
            },
            cx,
        );
    });
    s.click("platinum-memory-confirm-0");
    s.click("platinum-fork-keep-0");
    s.shot("05b-comparison");
    s.drive(|c, cx| c.run_memory(MemoryAction::DiscardFork, cx));
    s.until("the comparison to close", |s| {
        !s.visible("platinum-composer-fork-indicator")
    });

    s.click("platinum-composer-incognito");
    s.shown("platinum-composer-incognito-banner");
    let private = thread.clone();
    s.drive(move |c, cx| {
        c.send_prompt_async(private, Some("A question I do not want kept".into()), cx)
            .expect("send");
    });
    let ctrl = s.ctrl.clone();
    s.until("the private reply", |s| {
        s.cx.update(|cx| {
            ctrl.read(cx)
                .active_thread_record()
                .is_some_and(|t| t.run_phase == platinum_core::stream::RunPhase::Completed)
        })
    });
    s.shot("06-incognito");
    s.click("platinum-composer-incognito");
    s.until("Incognito to end", |s| {
        !s.visible("platinum-composer-incognito-banner")
    });

    s.click("platinum-nav-devices");
    s.shown("platinum-node-stop");
    s.shot("07-this-computer");

    s.sources_page();
    // A restore preview that says what becomes of earlier answers.
    server.memory(|m| m.archive_answers = true);
    let file = tmp.path().join("memory.theorem-archive");
    std::fs::write(&file, b"archive bytes").expect("archive");
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: file,
                passphrase: None,
            },
            cx,
        );
    });
    s.shown("platinum-archive-answers");
    s.shot("08-restore-answers");
    s.drive(|c, cx| c.forget_restore_preview(cx));
    s.click("platinum-models-switch");
    s.until("models off", |_| {
        server.memory(|m| m.settings.generative_models_disabled)
    });
    s.click("platinum-tb-back");
    let open = thread.clone();
    s.drive(move |c, cx| {
        c.select_thread(open.clone(), cx);
        c.sync_draft_from_editor(&open, "Draft the list".into(), 0..0, false);
        c.send_prompt_async(open, None, cx).expect("admitted");
    });
    s.shown("platinum-composer-models-off");
    s.shot("08-models-off");

    server.shutdown();
}
