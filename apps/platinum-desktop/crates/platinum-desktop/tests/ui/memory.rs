//! Memory and discovery through the real window: click, read the screen, and
//! check what the owner was asked (§1, §9.2, §10, M09, M14).

use super::*;
use platinum_core::ids::{ScopedThreadKey, ThreadId};
use platinum_desktop::settings_view::SOURCES_PAGE_IX;
use serde_json::Value;

const TOKEN: &str = "memory-token";

struct Bench {
    tmp: TempDir,
    win: AnyWindowHandle,
    view: Entity<WorkbenchView>,
    ctrl: Entity<DesktopController>,
    server: LocalTheoremServer,
    owner: tokio::runtime::Runtime,
}

fn connect(cx: &mut TestAppContext, ctrl: &Entity<DesktopController>, env: &str, url: String) {
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.connect_environment(
                EnvironmentId::new(env),
                "Theorem",
                url,
                Some(TOKEN.into()),
                cx,
            )
            .expect("connect");
        });
    });
}

/// A workbench tall enough to show a whole settings page, connected to a local owner.
fn bench(cx: &mut TestAppContext) -> Bench {
    let tmp = TempDir::new().expect("temp dir");
    let owner = owner_runtime();
    let server = start_local_server(
        owner.handle(),
        TOKEN,
        LocalProviderMode::FixedReply("Ephemeral answer.".into()),
    );
    server.seed_thread("thr-a", "Thread A", Some("avery"));
    server.seed_thread("thr-b", "Thread B", Some("avery"));
    let (win, view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    connect(cx, &ctrl, "local", server.base_url());
    Bench {
        tmp,
        win,
        view,
        ctrl,
        server,
        owner,
    }
}

fn key(thread: &str) -> ScopedThreadKey {
    ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new(thread))
}

pub(super) fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &str) {
    let id = id.to_string();
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(id), cx);
        window.render_frame(cx);
    })
    .expect("window");
    cx.run_until_parked();
}

pub(super) fn visible(cx: &mut TestAppContext, win: AnyWindowHandle, id: &str) -> bool {
    let id = id.to_string();
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(SharedString::from(id)).is_some()
    })
    .expect("window")
}

/// Wait until `id` is on screen.
pub(super) fn shown(cx: &mut TestAppContext, win: AnyWindowHandle, id: &str) {
    pump_gpui_until(cx, Duration::from_secs(10), |cx| visible(cx, win, id));
}

fn asked(server: &LocalTheoremServer, request: &str) -> Vec<Value> {
    server.memory(|m| {
        m.requests
            .iter()
            .filter(|(line, _)| line == request)
            .map(|(_, body)| body.clone())
            .collect()
    })
}

fn open_sources(cx: &mut TestAppContext, b: &Bench) {
    click(cx, b.win, "platinum-nav-settings");
    cx.update(|cx| {
        let settings = b.view.read(cx).settings_view();
        settings.update(cx, |sv, cx| sv.select_page(SOURCES_PAGE_IX, cx));
    });
    shown(cx, b.win, "platinum-sources");
}

/// Add one source through the screen and return its id.
fn connect_source(cx: &mut TestAppContext, b: &Bench) -> String {
    open_sources(cx, b);
    click(cx, b.win, "platinum-sources-add");
    shown(cx, b.win, "platinum-setup-adapter-claude-code");
    click(cx, b.win, "platinum-setup-adapter-claude-code");
    click(cx, b.win, "platinum-setup-preview");
    shown(cx, b.win, "platinum-setup-connect");
    click(cx, b.win, "platinum-setup-connect");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !b.server.memory(|m| m.sources.is_empty())
    });
    let id = b
        .server
        .memory(|m| m.sources.keys().next().cloned().expect("source"));
    shown(cx, b.win, &format!("src-row-{id}"));
    id
}

#[gpui_kit::test]
fn onboarding_choice_previews_the_chosen_folder_and_connects_without_the_left_out_item(
    cx: &mut TestAppContext,
) {
    let b = bench(cx);
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.active_surface = ActiveSurface::Onboarding;
            cx.notify();
        });
    });
    // The first choice of the group is coding history.
    cx.update_window(b.win, |_, window, cx| {
        window.render_frame(cx);
        window.within("platinum-onboard-choice").click(0usize, cx);
        window.render_frame(cx);
    })
    .expect("window");
    cx.run_until_parked();
    shown(cx, b.win, "platinum-setup-adapter-claude-code");
    assert!(
        !visible(cx, b.win, "platinum-setup-adapter-chat-export"),
        "coding-only setup offers no chat archive"
    );
    assert!(asked(&b.server, "POST /api/memory/v1/sources/preview").is_empty());

    click(cx, b.win, "platinum-setup-adapter-claude-code");
    click(cx, b.win, "platinum-setup-root-claude-code");
    let folder = b.tmp.path().join("sessions");
    let chosen = folder.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    cx.run_until_parked();
    click(cx, b.win, "platinum-setup-preview");
    shown(cx, b.win, "platinum-setup-preview-claude-code");
    let preview = asked(&b.server, "POST /api/memory/v1/sources/preview");
    assert_eq!(preview[0]["roots"][0], folder.display().to_string());
    assert_eq!(preview[0]["processingMode"], "local_only");

    click(cx, b.win, "platinum-setup-connect");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !b.server.memory(|m| m.sources.is_empty())
    });
    let connect = asked(&b.server, "POST /api/memory/v1/sources/connect");
    assert_eq!(connect[0]["excludedItems"][0], "session/personal-note.md");
    assert_eq!(connect[0]["keepUpToDate"], false);
    uuid::Uuid::parse_str(connect[0]["operationId"].as_str().expect("id")).expect("uuid");
    assert!(
        b.server
            .memory(|m| m.run_events.values().flatten().any(|e| {
                e.disposition == "excluded"
                    && e.item_ref.as_deref() == Some("session/personal-note.md")
            }))
    );

    let id = b
        .server
        .memory(|m| m.sources.keys().next().cloned().expect("source"));
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            let memory = &b.ctrl.read(cx).memory;
            memory.runs.values().any(|run| run.completed) && memory.notice.is_none()
        })
    });
    open_sources(cx, &b);
    shown(cx, b.win, &format!("src-row-{id}"));
}

#[gpui_kit::test]
fn a_lost_answer_is_retried_as_the_same_operation_even_after_a_relaunch(cx: &mut TestAppContext) {
    let b = bench(cx);
    let id = connect_source(cx, &b);
    let control = format!("POST /api/memory/v1/sources/{id}/control");

    b.server.memory(|m| m.lose_responses = 1);
    click(cx, b.win, &format!("src-pause-{id}"));
    shown(cx, b.win, "platinum-memory-failure");
    let first = asked(&b.server, &control)[0]["operationId"].clone();

    // Relaunch: the same request must reuse the operation on file.
    let profile = b.tmp.path().to_path_buf();
    close_workbench(cx, b.win, b.view, b.ctrl);
    let (win, view, ctrl) = mount_workbench(cx, &profile, Vec::new());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    connect(cx, &ctrl, "local", b.server.base_url());
    let b = Bench {
        win,
        view,
        ctrl,
        ..b
    };
    b.server
        .memory(|m| m.sources.get_mut(&id).expect("source").status = "active".into());
    open_sources(cx, &b);
    shown(cx, b.win, &format!("src-pause-{id}"));
    click(cx, b.win, &format!("src-pause-{id}"));
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        asked(&b.server, &control).len() == 2
    });
    assert_eq!(asked(&b.server, &control)[1]["operationId"], first);

    // Once answered, the next pause is a new operation.
    b.server
        .memory(|m| m.sources.get_mut(&id).expect("source").status = "active".into());
    shown(cx, b.win, &format!("src-resume-{id}"));
    click(cx, b.win, &format!("src-resume-{id}"));
    shown(cx, b.win, &format!("src-pause-{id}"));
    click(cx, b.win, &format!("src-pause-{id}"));
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        asked(&b.server, &control).len() == 4
    });
    assert_ne!(asked(&b.server, &control)[3]["operationId"], first);
    let _ = &b.owner;
}

#[gpui_kit::test]
fn destructive_source_controls_ask_first_and_report_what_is_unknown(cx: &mut TestAppContext) {
    let b = bench(cx);
    let id = connect_source(cx, &b);
    let control = format!("POST /api/memory/v1/sources/{id}/control");

    click(cx, b.win, &format!("src-disconnect-{id}"));
    shown(cx, b.win, "platinum-memory-confirm-1");
    assert!(asked(&b.server, &control).is_empty(), "asks before it acts");
    click(cx, b.win, "platinum-memory-cancel");

    click(cx, b.win, &format!("src-erase-{id}"));
    shown(cx, b.win, "platinum-memory-confirm-0");
    assert!(asked(&b.server, &control).is_empty());
    click(cx, b.win, "platinum-memory-confirm-0");
    shown(cx, b.win, &format!("src-removal-{id}"));
    assert_eq!(
        asked(&b.server, &control)[0]["command"],
        "remove_imported_data"
    );
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            let removal = b
                .ctrl
                .read(cx)
                .memory
                .sources
                .source(&id)
                .and_then(|s| s.removal.clone());
            removal
                .is_some_and(|r| r.state.as_deref() == Some("done") && r.pending_backups.is_none())
        })
    });

    // A source the owner no longer lists leaves the screen on the next refresh.
    b.server.memory(|m| m.sources.clear());
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.run_memory(
                platinum_desktop::memory_controller::MemoryAction::LoadSources,
                cx,
            );
        });
    });
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| b.ctrl.read(cx).memory.sources.source(&id).is_none())
    });
}

#[gpui_kit::test]
fn a_question_is_answered_with_its_revision_and_a_change_shows_both_values(
    cx: &mut TestAppContext,
) {
    let b = bench(cx);
    b.server.memory(|m| m.seed_samples());
    open_sources(cx, &b);
    shown(cx, b.win, "review-0-confirm");

    let decide = "POST /api/memory/v1/beliefs/avery:language_pref:cpp/decide";
    // The record moved on since the question was shown.
    b.server.memory(|m| {
        let belief = m
            .beliefs
            .get_mut("avery:language_pref:cpp")
            .expect("belief");
        belief.revision += 1;
        belief.display_value = "Rust".into();
    });
    click(cx, b.win, "review-0-confirm");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| !b.ctrl.read(cx).memory.review_conflicts.is_empty())
    });
    cx.update(|cx| {
        let text = b
            .ctrl
            .read(cx)
            .memory
            .review_conflicts
            .values()
            .next()
            .cloned();
        assert_eq!(text.as_deref(), Some("It now says: Rust"));
    });

    click(cx, b.win, "review-0-confirm");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        asked(&b.server, decide).len() == 2
    });
    assert_eq!(asked(&b.server, decide)[1]["expectedRevision"], 3);
    assert_eq!(asked(&b.server, decide)[1]["action"], "confirm");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        !visible(cx, b.win, "review-0-confirm")
    });
}

#[gpui_kit::test]
fn restore_takes_a_chosen_file_previews_it_and_asks(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_sources(cx, &b);
    let restore = "POST /api/memory/v1/archive/restore";
    let file = b.tmp.path().join("mine.theorem-archive");
    std::fs::write(&file, b"archive bytes").expect("archive");

    assert!(!visible(cx, b.win, "platinum-archive-restore"));
    click(cx, b.win, "platinum-archive-choose");
    let chosen = file.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    shown(cx, b.win, "platinum-archive-preview");
    let preview = asked(&b.server, "POST /api/memory/v1/archive/preview");
    assert_eq!(preview[0]["archiveBase64"], "YXJjaGl2ZSBieXRlcw==");

    // Choosing again drops the preview until the new file has its own.
    click(cx, b.win, "platinum-archive-choose");
    assert!(!visible(cx, b.win, "platinum-archive-preview"));
    let chosen = file;
    cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    shown(cx, b.win, "platinum-archive-restore");

    click(cx, b.win, "platinum-archive-restore");
    shown(cx, b.win, "platinum-memory-confirm-0");
    assert!(asked(&b.server, restore).is_empty());
    click(cx, b.win, "platinum-memory-confirm-0");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        asked(&b.server, restore).len() == 1
    });
    shown(cx, b.win, "platinum-archive-summary");
    assert!(!visible(cx, b.win, "platinum-archive-restore"));

    click(cx, b.win, "platinum-archive-export");
    let target = b.tmp.path().join("out.theorem-archive");
    let chosen = target.clone();
    cx.simulate_new_path_selection(move |_| Some(chosen));
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        std::fs::read(&target).is_ok_and(|bytes| !bytes.is_empty())
    });
    assert_eq!(
        std::fs::read(&target).expect("saved"),
        b"theorem-archive-v1"
    );
    // And says what was saved, once the app has heard the write finished.
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            b.ctrl
                .read(cx)
                .memory
                .archive
                .summary
                .as_deref()
                .is_some_and(|said| said.starts_with("Saved "))
        })
    });
}

fn open_thread(cx: &mut TestAppContext, b: &Bench, thread: &str) {
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| c.select_thread(key(thread), cx));
    });
    cx.run_until_parked();
}

fn draft(cx: &mut TestAppContext, b: &Bench, thread: &str) -> String {
    cx.update(|cx| {
        let ctrl = b.ctrl.read(cx);
        ctrl.drafts
            .draft(&key(thread))
            .map(|d| d.text.clone())
            .unwrap_or_default()
    })
}

fn type_draft(cx: &mut TestAppContext, b: &Bench, thread: &str, text: &str) {
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.sync_draft_from_editor(&key(thread), text.into(), 0..0, false);
            cx.notify();
        });
    });
}

fn send_private(cx: &mut TestAppContext, b: &Bench, text: &str) {
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.send_prompt_async(key("thr-a"), Some(text.into()), cx)
                .expect("send");
        });
    });
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            let ctrl = b.ctrl.read(cx);
            ctrl.active_thread_record()
                .is_some_and(|t| t.run_phase == RunPhase::Completed)
        })
    });
}

fn profile_text(dir: &std::path::Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).expect("profile").flatten() {
        if entry.path().is_file() {
            all.push_str(&String::from_utf8_lossy(
                &std::fs::read(entry.path()).unwrap_or_default(),
            ));
        }
    }
    all
}

#[gpui_kit::test]
fn incognito_keeps_the_normal_draft_and_destroys_the_owner_session_before_leaving(
    cx: &mut TestAppContext,
) {
    let b = bench(cx);
    open_thread(cx, &b, "thr-a");
    type_draft(cx, &b, "thr-a", "reply to Noor about the list");

    click(cx, b.win, "platinum-composer-incognito");
    shown(cx, b.win, "platinum-composer-incognito-banner");
    assert_eq!(draft(cx, &b, "thr-a"), "", "a private session starts empty");
    send_private(cx, &b, "private-words-zircon");
    cx.update(|cx| {
        let thread = b.ctrl.read(cx).active_thread_record().expect("thread");
        let said = format!("{:?}", thread.messages);
        assert!(
            said.contains("private-words-zircon"),
            "the message stays on screen"
        );
        assert!(said.contains("Ephemeral answer."), "and so does the reply");
    });

    let written = profile_text(b.tmp.path());
    assert!(!written.contains("private-words-zircon"));
    assert!(!written.contains("run.completed") && !written.contains("\"category\""));
    cx.update(|cx| {
        assert_eq!(b.ctrl.read(cx).notifications.unread_count(None), 0);
    });

    // The owner cannot be told: the session stays, and says so.
    b.server.memory(|m| m.fail_incognito_delete = true);
    click(cx, b.win, "platinum-composer-incognito-close");
    shown(cx, b.win, "platinum-incognito-error");
    cx.update(|cx| assert!(b.ctrl.read(cx).incognito.is_active()));

    // Changing thread waits for the same thing.
    open_thread(cx, &b, "thr-b");
    cx.update(|cx| assert_eq!(b.ctrl.read(cx).active_thread, Some(key("thr-a"))));

    // Let that second attempt be refused before the owner recovers.
    let deletes = "DELETE /api/memory/v1/incognito/thr-a";
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        asked(&b.server, deletes).len() == 2
            && cx.update(|cx| b.ctrl.read(cx).incognito_error.is_some())
    });
    b.server.memory(|m| m.fail_incognito_delete = false);
    shown(cx, b.win, "platinum-incognito-retry");
    click(cx, b.win, "platinum-incognito-retry");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| !b.ctrl.read(cx).incognito.is_active())
    });
    assert_eq!(b.server.memory(|m| m.incognito_closed.clone()), ["thr-a"]);
    open_thread(cx, &b, "thr-a");
    assert_eq!(draft(cx, &b, "thr-a"), "reply to Noor about the list");
    cx.update(|cx| {
        let thread = b
            .ctrl
            .read(cx)
            .catalog
            .thread(&key("thr-a"))
            .cloned()
            .expect("thread");
        assert!(
            !format!("{:?}", thread.messages).contains("zircon"),
            "private messages leave the screen with the session"
        );
    });
}

#[gpui_kit::test]
fn memory_is_not_read_in_incognito(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.seed_samples());
    open_thread(cx, &b, "thr-a");
    click(cx, b.win, "platinum-composer-incognito");
    let before = b.server.memory(|m| m.requests.len());
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.run_memory(
                platinum_desktop::memory_controller::MemoryAction::Explain {
                    issue_key: "avery:commitment:C:due".into(),
                },
                cx,
            );
        });
    });
    shown(cx, b.win, "platinum-memory-failure");
    assert_eq!(b.server.memory(|m| m.requests.len()), before);
}

#[gpui_kit::test]
fn a_turn_refused_because_models_are_off_keeps_the_text_and_links_to_the_setting(
    cx: &mut TestAppContext,
) {
    let b = bench(cx);
    open_sources(cx, &b);
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| b.ctrl.read(cx).memory.settings.is_some())
    });
    click(cx, b.win, "platinum-models-switch");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        b.server.memory(|m| m.settings.generative_models_disabled)
    });

    open_thread(cx, &b, "thr-a");
    type_draft(cx, &b, "thr-a", "please draft the list");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.send_prompt_async(key("thr-a"), None, cx)
                .expect("admitted locally");
        });
    });
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| b.ctrl.read(cx).last_error.is_some())
    });
    assert_eq!(draft(cx, &b, "thr-a"), "please draft the list");
    shown(cx, b.win, "platinum-composer-models-off");
    click(cx, b.win, "platinum-composer-models-settings");
    shown(cx, b.win, "platinum-models-switch");
}

#[gpui_kit::test]
fn an_export_file_is_uploaded_and_previewed_by_its_upload_id(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_sources(cx, &b);
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.begin_setup(
                platinum_core::onboarding::IntakeStartingChoice::FullHistory,
                None,
                cx,
            );
        });
    });
    shown(cx, b.win, "platinum-setup-adapter-chat-export");
    click(cx, b.win, "platinum-setup-adapter-chat-export");
    click(cx, b.win, "platinum-setup-root-chat-export");
    let file = b.tmp.path().join("conversations.json");
    std::fs::write(&file, b"[]").expect("export");
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories);
        Some(vec![file])
    });
    cx.run_until_parked();
    click(cx, b.win, "platinum-setup-preview");
    shown(cx, b.win, "platinum-setup-preview-chat-export");
    let preview = asked(&b.server, "POST /api/memory/v1/sources/preview");
    assert_eq!(preview[0]["uploadIds"][0], "upload-1");
    assert!(preview[0].get("roots").is_none());

    // Looking again reads the same upload; the file is not sent twice.
    let sent = || {
        b.server.memory(|m| {
            m.requests
                .iter()
                .filter(|(line, _)| line.contains("/uploads"))
                .count()
        })
    };
    let once = sent();
    assert!(once > 0, "the export was uploaded");
    click(cx, b.win, "platinum-setup-preview");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        asked(&b.server, "POST /api/memory/v1/sources/preview").len() == 2
    });
    assert_eq!(sent(), once);
    assert_eq!(
        asked(&b.server, "POST /api/memory/v1/sources/preview")[1]["uploadIds"][0],
        "upload-1"
    );
}

#[gpui_kit::test]
fn a_message_stays_in_the_session_it_was_typed_in(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_thread(cx, &b, "thr-a");
    let composer = cx.update(|cx| b.view.read(cx).composer(cx));
    let on_screen = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update(|cx| composer.read(cx).text(cx))
    };
    type_draft(cx, &b, "thr-a", "normal words");
    assert_eq!(on_screen(cx), "normal words");

    click(cx, b.win, "platinum-composer-incognito");
    assert_eq!(
        on_screen(cx),
        "",
        "the normal draft is not in the private box"
    );

    // Queue a private message behind a running reply, then leave.
    b.server
        .set_provider_mode(LocalProviderMode::HeldActiveRun {
            partial_text: "thinking".into(),
        });
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.send_prompt_async(key("thr-a"), Some("private-first".into()), cx)
                .expect("send");
            c.enqueue_active_draft(&key("thr-a"), Some("private-queued".into()), cx)
                .expect("queue");
        });
    });
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !b.server
            .read_owner_state(Some("thr-a"))
            .admitted_turn_options
            .is_empty()
    });
    click(cx, b.win, "platinum-composer-incognito-close");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| !b.ctrl.read(cx).incognito.is_active())
    });
    assert_eq!(on_screen(cx), "normal words");
    pump_gpui_for(cx, Duration::from_millis(300));
    let owner = b.server.read_owner_state(Some("thr-a"));
    assert_eq!(
        owner.admitted_turn_options.len(),
        1,
        "nothing else was sent"
    );
    assert!(owner.user_messages.is_empty());
    cx.update(|cx| {
        assert!(
            b.ctrl
                .read(cx)
                .drafts
                .queued_prompts(&key("thr-a"))
                .is_empty()
        );
    });
}

#[gpui_kit::test]
fn a_new_thread_and_quitting_end_incognito_first(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_thread(cx, &b, "thr-a");
    click(cx, b.win, "platinum-composer-incognito");
    send_private(cx, &b, "private-words");
    b.server.memory(|m| m.fail_incognito_delete = true);

    let composer = cx.update(|cx| b.view.read(cx).composer(cx));
    cx.update_window(b.win, |_, window, cx| {
        composer.update(cx, |composer, cx| composer.focus_composer(window, cx));
        window.render_frame(cx);
        window.dispatch_action(Box::new(platinum_desktop::actions::Quit), cx);
    })
    .expect("window");
    shown(cx, b.win, "platinum-incognito-error");

    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.create_thread_async(None, cx).expect("waits");
        });
    });
    let deletes = "DELETE /api/memory/v1/incognito/thr-a";
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        asked(&b.server, deletes).len() == 2
            && cx.update(|cx| b.ctrl.read(cx).incognito_error.is_some())
    });
    cx.update(|cx| {
        let ctrl = b.ctrl.read(cx);
        assert!(ctrl.incognito.is_active());
        assert_eq!(ctrl.active_thread, Some(key("thr-a")));
    });
}

#[gpui_kit::test]
fn a_session_left_open_by_a_crash_is_ended_from_the_composer(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server
        .memory(|m| m.live_incognito.insert("thr-a".to_string()));
    open_thread(cx, &b, "thr-a");
    type_draft(cx, &b, "thr-a", "an ordinary message");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.send_prompt_async(key("thr-a"), None, cx).expect("sent");
        });
    });
    shown(cx, b.win, "platinum-composer-end-stale");
    assert_eq!(draft(cx, &b, "thr-a"), "an ordinary message");

    click(cx, b.win, "platinum-composer-end-stale");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        !visible(cx, b.win, "platinum-composer-end-stale")
    });
    assert_eq!(b.server.memory(|m| m.incognito_closed.clone()), ["thr-a"]);
}

/// A LaunchAgents folder holding one node job for `port`, with a `launchctl` and
/// an `lsof` that only record and answer. The person's own jobs are never touched.
/// `listening` is the process id `lsof` reports; the job's own is 4242.
pub(super) fn fake_node_job(
    dir: &std::path::Path,
    port: u16,
    listening: u32,
) -> platinum_desktop::local_node::NodeJobs {
    use std::os::unix::fs::PermissionsExt as _;
    let agents = dir.join("agents");
    std::fs::create_dir_all(&agents).expect("agents");
    let job = json!({
        "Label": "test.theorem.node",
        "ProgramArguments": ["/x/theorem", "node", "run", "--port", port.to_string(), "--tenant", "t"],
    });
    std::fs::write(agents.join("node.plist"), job.to_string()).expect("plist");
    let script = |name: &str, body: String| {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        path
    };
    let asked = dir.join("asked").display().to_string();
    let stopped = dir.join("stopped").display().to_string();
    platinum_desktop::local_node::NodeJobs {
        launchctl: script(
            "launchctl",
            format!(
                "echo \"$1\" >> '{asked}'\n\
                 case \"$1\" in\n\
                 bootout) touch '{stopped}';;\n\
                 bootstrap) rm -f '{stopped}';;\n\
                 print) [ -e '{stopped}' ] && exit 1; echo ' pid = 4242';;\n\
                 esac"
            ),
        ),
        lsof: script("lsof", format!("[ -e '{stopped}' ] || echo {listening}")),
        agents_dir: agents,
    }
}

#[gpui_kit::test]
fn this_computer_shows_its_real_state_and_stops_only_after_asking(cx: &mut TestAppContext) {
    let mut b = bench(cx);
    let port: u16 = b
        .server
        .base_url()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let jobs = fake_node_job(b.tmp.path(), port, 4242);
    let asked_log = b.tmp.path().join("asked");
    let ran = move || std::fs::read_to_string(&asked_log).unwrap_or_default();
    cx.update(|cx| {
        b.ctrl.update(cx, |c, _| c.node_jobs = jobs);
    });
    click(cx, b.win, "platinum-nav-devices");
    shown(cx, b.win, "platinum-node-stop");
    assert!(!visible(cx, b.win, "platinum-node-start"));

    click(cx, b.win, "platinum-node-stop");
    shown(cx, b.win, "platinum-memory-confirm-0");
    assert!(!ran().contains("bootout"), "asks before it stops");
    b.server.shutdown();
    click(cx, b.win, "platinum-memory-confirm-0");
    pump_gpui_until(cx, Duration::from_secs(10), |_| ran().contains("bootout"));
    shown(cx, b.win, "platinum-node-start");

    click(cx, b.win, "platinum-node-start");
    pump_gpui_until(cx, Duration::from_secs(10), |_| ran().contains("bootstrap"));
}

#[gpui_kit::test]
fn browser_pairings_disappear_on_local_node_switch_and_sign_out(cx: &mut TestAppContext) {
    let revoke = "platinum-source-pair-revoke-7bfe21fa-0441-461f-ba50-c9fdc325ab14";
    let b = bench(cx);
    let other = start_local_server(
        b.owner.handle(),
        TOKEN,
        LocalProviderMode::FixedReply("Other local owner.".into()),
    );
    connect(cx, &b.ctrl, "other-local", other.base_url());
    b.server
        .memory(|m| m.source_pairing_origin = Some("https://first.example".into()));
    other.memory(|m| m.source_pairing_origin = Some("https://other.example".into()));

    click(cx, b.win, "platinum-nav-devices");
    shown(cx, b.win, "platinum-source-pair-list");
    click(cx, b.win, "platinum-source-pair-list");
    shown(cx, b.win, revoke);
    click(cx, b.win, "platinum-source-pair-code");
    shown(cx, b.win, "platinum-source-pair-copy");

    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.select_environment(EnvironmentId::new("other-local"), cx)
                .expect("select other local node");
        });
    });
    assert!(!visible(cx, b.win, revoke));
    assert!(!visible(cx, b.win, "platinum-source-pair-copy"));

    click(cx, b.win, "platinum-source-pair-list");
    shown(cx, b.win, revoke);
    click(cx, b.win, "platinum-source-pair-code");
    shown(cx, b.win, "platinum-source-pair-copy");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            let env = EnvironmentId::new("other-local");
            let account = c.account_of(&env).expect("other local account");
            c.revoke_account_session(&env, &account, cx);
        });
    });
    assert!(!visible(cx, b.win, revoke));
    assert!(!visible(cx, b.win, "platinum-source-pair-copy"));
    assert!(!visible(cx, b.win, "platinum-source-pair-list"));

    connect(cx, &b.ctrl, "other-local", other.base_url());
    shown(cx, b.win, "platinum-source-pair-list");
    click(cx, b.win, "platinum-source-pair-list");
    shown(cx, b.win, revoke);
    click(cx, b.win, revoke);
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        !visible(cx, b.win, revoke)
    });
    assert!(other.memory(|m| m.source_pairing_origin.is_none()));
    assert!(b.server.memory(|m| m.source_pairing_origin.is_some()));
    let delete = "DELETE /api/memory/v1/sources/pairings/7bfe21fa-0441-461f-ba50-c9fdc325ab14";
    assert_eq!(asked(&other, delete).len(), 1);
    assert!(asked(&b.server, delete).is_empty());
}

#[gpui_kit::test]
fn browser_pairing_actions_and_replies_expire_when_returning_to_a_node(cx: &mut TestAppContext) {
    use platinum_desktop::memory_controller::MemoryAction;

    let b = bench(cx);
    let local = EnvironmentId::new("local");
    let other = EnvironmentId::new("other-local");
    connect(cx, &b.ctrl, other.as_str(), b.server.base_url());
    click(cx, b.win, "platinum-nav-devices");
    shown(cx, b.win, "platinum-source-pair-list");

    let (old_target, old_issue) = cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            let target = c.source_pairing_target().expect("local pairing authority");
            let issue = MemoryAction::IssueSourcePairing {
                target: target.clone(),
                origin: "https://first.example".into(),
            };
            c.run_memory(issue.clone(), cx);
            assert!(c.memory.is_busy(&issue));
            // The callback cannot run inside this entity update. Return to the
            // original node before allowing it to receive the earlier answer.
            c.select_environment(other, cx).expect("switch away");
            c.select_environment(local, cx).expect("switch back");
            (target, issue)
        })
    });
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| !b.ctrl.read(cx).memory.is_busy(&old_issue))
    });
    let post = "POST /api/memory/v1/sources/pairings";
    assert_eq!(asked(&b.server, post).len(), 1);
    assert!(!visible(cx, b.win, "platinum-source-pair-copy"));

    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            let stale = MemoryAction::ListSourcePairings { target: old_target };
            c.run_memory(stale.clone(), cx);
            assert!(!c.memory.is_busy(&stale));
        });
    });
    assert!(asked(&b.server, "GET /api/memory/v1/sources/pairings").is_empty());

    click(cx, b.win, "platinum-source-pair-code");
    shown(cx, b.win, "platinum-source-pair-copy");
    assert_eq!(asked(&b.server, post).len(), 2);
    click(cx, b.win, "platinum-source-pair-copy");
    assert!(!visible(cx, b.win, "platinum-source-pair-copy"));
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("fixture-pairing-code")
    );
}

#[gpui_kit::test]
fn browser_pairing_refusal_is_reported_against_the_local_owner(cx: &mut TestAppContext) {
    use platinum_desktop::recognition::Standing;

    let b = bench(cx);
    let local = EnvironmentId::new("local");
    let hosted = EnvironmentId::new("hosted");
    let fake_hosted = start_local_server(
        b.owner.handle(),
        TOKEN,
        LocalProviderMode::FixedReply("Hosted test owner.".into()),
    );
    connect(cx, &b.ctrl, hosted.as_str(), fake_hosted.base_url());
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            // Keep the fixture transport on loopback while exercising a hosted selection.
            c.environments
                .get_mut(&hosted)
                .expect("hosted entry")
                .base_url = "https://hosted.example".into();
            c.select_environment(hosted.clone(), cx)
                .expect("select hosted");
            c.recognition.set(&local, Some(Standing::OwnKey));
            c.recognition.set(&hosted, Some(Standing::OwnKey));
        });
    });
    click(cx, b.win, "platinum-nav-devices");
    shown(cx, b.win, "platinum-source-pair-list");
    b.server.update_faults(|faults| faults.revoked = true);
    click(cx, b.win, "platinum-source-pair-list");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| b.ctrl.read(cx).memory.failure.is_some())
    });
    cx.update(|cx| {
        let c = b.ctrl.read(cx);
        assert_eq!(c.recognition.standing(&local), Some(Standing::KeyRefused));
        assert_eq!(c.recognition.standing(&hosted), Some(Standing::OwnKey));
    });
}

#[gpui_kit::test]
fn a_job_that_is_not_what_answers_is_left_alone(cx: &mut TestAppContext) {
    let b = bench(cx);
    let port: u16 = b
        .server
        .base_url()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // Same port in its plist, but another process is the one listening.
    let jobs = fake_node_job(b.tmp.path(), port, 9999);
    cx.update(|cx| {
        b.ctrl.update(cx, |c, _| c.node_jobs = jobs);
    });
    click(cx, b.win, "platinum-nav-devices");
    shown(cx, b.win, "platinum-devices-this-computer");
    assert!(!visible(cx, b.win, "platinum-node-stop"));
}

#[gpui_kit::test]
fn a_removal_that_cannot_be_checked_says_so_and_offers_to_check_again(cx: &mut TestAppContext) {
    let b = bench(cx);
    let id = connect_source(cx, &b);
    b.server.memory(|m| m.fail_source_detail = true);
    let detail = format!("GET /api/memory/v1/sources/connections/{id}");
    click(cx, b.win, &format!("src-erase-{id}"));
    click(cx, b.win, "platinum-memory-confirm-0");
    let again = format!("src-removal-check-{id}");
    pump_gpui_until(cx, Duration::from_secs(20), |cx| visible(cx, b.win, &again));
    assert_eq!(asked(&b.server, &detail).len(), 3, "tried, then gave up");

    b.server.memory(|m| m.fail_source_detail = false);
    click(cx, b.win, &again);
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        !visible(cx, b.win, &again)
    });
}

#[gpui_kit::test]
fn an_edited_number_is_sent_as_a_number(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| {
        m.seed_samples();
        m.reviews[0].current_assessment.value = serde_json::json!(3);
    });
    open_sources(cx, &b);
    shown(cx, b.win, "review-0-edit");
    click(cx, b.win, "review-0-edit");
    cx.simulate_input(b.win, "5");
    click(cx, b.win, "platinum-review-save");
    let decide = "POST /api/memory/v1/beliefs/avery:language_pref:cpp/decide";
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !asked(&b.server, decide).is_empty()
    });
    assert_eq!(
        asked(&b.server, decide)[0]["newValue"],
        serde_json::json!(5)
    );
}

#[gpui_kit::test]
fn a_sync_names_the_grant_it_was_asked_under(cx: &mut TestAppContext) {
    let b = bench(cx);
    let id = connect_source(cx, &b);
    let revision = b.server.memory(|m| m.sources[&id].grant_revision);
    click(cx, b.win, &format!("src-sync-{id}"));
    let sync = format!("POST /api/memory/v1/sources/{id}/sync");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !asked(&b.server, &sync).is_empty()
    });
    assert_eq!(
        asked(&b.server, &sync)[0]["expectedGrantRevision"],
        revision
    );
}

#[gpui_kit::test]
fn a_comparison_keeps_only_the_change_that_was_chosen_and_can_be_discarded(
    cx: &mut TestAppContext,
) {
    let b = bench(cx);
    let changed = "avery:language_pref:cpp";
    b.server.memory(|m| {
        m.seed_samples();
        m.changed_in_fork = vec![changed.into()];
    });
    open_thread(cx, &b, "thr-a");
    type_draft(cx, &b, "thr-a", "ordinary draft before comparison");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.run_memory(
                platinum_desktop::memory_controller::MemoryAction::PreviewFork {
                    issue_key: "avery:commitment:C:due".into(),
                },
                cx,
            );
        });
    });
    // Compare, after the preview said what it would touch.
    shown(cx, b.win, "platinum-memory-confirm-0");
    assert!(asked(&b.server, "POST /api/memory/v1/forks").is_empty());
    click(cx, b.win, "platinum-memory-confirm-0");
    shown(cx, b.win, "platinum-composer-fork-indicator");

    const WORDS: &str = "Only the comparison should hear these words";
    assert!(draft(cx, &b, "thr-a").is_empty());
    type_draft(cx, &b, "thr-a", WORDS);
    let stored = |name| std::fs::read_to_string(b.tmp.path().join(name)).unwrap_or_default();
    assert!(!stored("drafts.json").contains(WORDS));
    cx.update(|cx| {
        b.ctrl.update(cx, |ctrl, cx| {
            ctrl.send_prompt_for_thread(&key("thr-a"), None, cx).expect("comparison turn");
        });
    });
    assert!(!stored("connections.json").contains(WORDS));
    let has_comparison_message = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            b.ctrl.read(cx).active_thread_record().unwrap().messages.iter()
                .any(|message| message.parts.iter().any(|part| {
                    matches!(part, platinum_core::stream::MessagePart::Text { text, .. } if text == WORDS)
                }))
        })
    };
    assert!(has_comparison_message(cx));

    // The comparison is a second answer, after the fork itself.
    shown(cx, b.win, "platinum-fork-keep-0");
    click(cx, b.win, "platinum-fork-keep-0");
    click(cx, b.win, "platinum-fork-apply");
    click(cx, b.win, "platinum-memory-confirm-0");
    let applied = || {
        b.server.memory(|m| {
            m.requests
                .iter()
                .find(|(line, _)| line.ends_with("/apply"))
                .map(|(_, body)| body.clone())
        })
    };
    pump_gpui_until(cx, Duration::from_secs(10), |_| applied().is_some());
    let edits = applied().expect("applied")["reviewedEdits"].clone();
    assert_eq!(edits.as_array().map(Vec::len), Some(1));
    assert_eq!(edits[0]["issueKey"], changed);

    click(cx, b.win, "platinum-composer-fork-clear");
    click(cx, b.win, "platinum-memory-confirm-0");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        !visible(cx, b.win, "platinum-composer-fork-indicator")
            && b.server.memory(|m| {
                m.requests
                    .iter()
                    .any(|(line, _)| line.starts_with("DELETE /api/memory/v1/forks/"))
            })
    });
    assert_eq!(draft(cx, &b, "thr-a"), "ordinary draft before comparison");
    assert!(!has_comparison_message(cx));
}

#[gpui_kit::test]
fn switching_environments_restores_the_ordinary_draft_from_a_comparison(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|memory| memory.seed_samples());
    let other = start_local_server(
        b.owner.handle(),
        TOKEN,
        LocalProviderMode::FixedReply("Other environment.".into()),
    );
    other.seed_thread("thr-other", "Other thread", Some("another-owner"));
    connect(cx, &b.ctrl, "other", other.base_url());
    open_thread(cx, &b, "thr-a");
    let ordinary = "the ordinary draft stays with its own thread";
    let private = "comparison text in the first environment";
    type_draft(cx, &b, "thr-a", ordinary);
    cx.update(|cx| {
        b.ctrl.update(cx, |controller, cx| {
            controller.run_memory(
                platinum_desktop::memory_controller::MemoryAction::PreviewFork {
                    issue_key: "avery:commitment:C:due".into(),
                },
                cx,
            );
        });
    });
    shown(cx, b.win, "platinum-memory-confirm-0");
    click(cx, b.win, "platinum-memory-confirm-0");
    shown(cx, b.win, "platinum-composer-fork-indicator");
    type_draft(cx, &b, "thr-a", private);
    assert_eq!(draft(cx, &b, "thr-a"), private);

    cx.update(|cx| {
        b.ctrl.update(cx, |controller, cx| {
            controller
                .select_environment(EnvironmentId::new("other"), cx)
                .expect("switch to the other owner");
        });
    });
    cx.run_until_parked();
    assert_eq!(draft(cx, &b, "thr-a"), ordinary);
    assert!(!visible(cx, b.win, "platinum-composer-fork-indicator"));
    let persisted = std::fs::read_to_string(b.tmp.path().join("drafts.json")).unwrap_or_default();
    assert!(!persisted.contains(private));
}

#[gpui_kit::test]
fn a_question_about_history_is_answered_beside_the_chat(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.seed_samples());
    open_thread(cx, &b, "thr-a");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.run_memory(
                platinum_desktop::memory_controller::MemoryAction::Discover {
                    question: "What did I promise Noor?".into(),
                },
                cx,
            );
        });
    });
    shown(cx, b.win, "platinum-belief-inspector");
    assert_eq!(
        asked(&b.server, "POST /api/memory/v1/discovery/query")[0]["question"],
        "What did I promise Noor?"
    );
    click(cx, b.win, "platinum-belief-inspector-close");
    assert!(!visible(cx, b.win, "platinum-belief-inspector"));
}

#[gpui_kit::test]
fn quitting_from_the_system_ends_the_private_session_first(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_thread(cx, &b, "thr-a");
    click(cx, b.win, "platinum-composer-incognito");
    send_private(cx, &b, "private-words-opal");

    // What the Dock, the menu bar and a logout reach: the app is terminating and
    // nothing can ask it to wait afterwards.
    cx.update(|cx| cx.shutdown());

    assert!(b.server.memory(|m| {
        m.requests
            .iter()
            .any(|(line, _)| line == "DELETE /api/memory/v1/incognito/thr-a")
    }));
}

#[gpui_kit::test]
fn opening_a_source_shows_what_became_of_its_items_and_why_on_request(cx: &mut TestAppContext) {
    let b = bench(cx);
    let id = connect_source(cx, &b);
    // As after a relaunch: nothing about the run is in memory any more.
    cx.update(|cx| b.ctrl.update(cx, |c, _| c.memory.runs.clear()));
    let explained = || {
        b.server.memory(|m| {
            m.requests
                .iter()
                .filter(|(line, _)| line.starts_with("GET /api/memory/v1/explain/"))
                .count()
        })
    };
    assert!(!visible(cx, b.win, &format!("src-changes-{id}")));

    click(cx, b.win, &format!("src-open-{id}"));
    shown(cx, b.win, &format!("src-change-{id}-0"));
    assert!(visible(cx, b.win, &format!("src-review-{id}")));
    assert_eq!(explained(), 0, "why is asked only when wanted");

    click(cx, b.win, &format!("src-why-{id}-0"));
    shown(cx, b.win, &format!("src-reason-{id}-0"));
    assert_eq!(explained(), 1);

    click(cx, b.win, &format!("src-open-{id}"));
    assert!(!visible(cx, b.win, &format!("src-changes-{id}")));
}

const PROMISE: &str = "avery:commitment:C:due";
const LANGUAGE: &str = "avery:language_pref:cpp";

/// Start a comparison in which both conclusions come out differently.
fn compare_two(cx: &mut TestAppContext, b: &Bench) {
    b.server.memory(|m| {
        m.seed_samples();
        m.changed_in_fork = vec![PROMISE.into(), LANGUAGE.into()];
    });
    open_thread(cx, b, "thr-a");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.run_memory(
                platinum_desktop::memory_controller::MemoryAction::PreviewFork {
                    issue_key: PROMISE.into(),
                },
                cx,
            );
        });
    });
    shown(cx, b.win, "platinum-memory-confirm-0");
    click(cx, b.win, "platinum-memory-confirm-0");
    shown(cx, b.win, "platinum-fork-keep-1");
}

fn applies(b: &Bench) -> Vec<Value> {
    b.server.memory(|m| {
        m.requests
            .iter()
            .filter(|(line, _)| line.ends_with("/apply"))
            .map(|(_, body)| body.clone())
            .collect()
    })
}

#[gpui_kit::test]
fn only_the_ticked_changes_are_written_after_saying_what_each_writes(cx: &mut TestAppContext) {
    let b = bench(cx);
    compare_two(cx, &b);
    // Nothing is ticked for the person.
    click(cx, b.win, "platinum-fork-apply");
    assert!(!visible(cx, b.win, "platinum-memory-confirm-0"));

    click(cx, b.win, "platinum-fork-keep-1");
    click(cx, b.win, "platinum-fork-apply");
    shown(cx, b.win, "platinum-memory-confirm-0");
    let asked_for = cx.update(|cx| {
        let confirmation = b.ctrl.read(cx).memory.confirmation.clone().expect("asks");
        confirmation.detail
    });
    assert!(
        asked_for.contains("C++"),
        "says what it writes: {asked_for}"
    );
    assert!(
        !asked_for.contains("Dec 4"),
        "and nothing else: {asked_for}"
    );
    assert!(applies(&b).is_empty());
    click(cx, b.win, "platinum-memory-confirm-0");
    shown(cx, b.win, "platinum-fork-kept-1");

    let edits = applies(&b)[0]["reviewedEdits"].clone();
    assert_eq!(edits.as_array().map(Vec::len), Some(1));
    assert_eq!(edits[0]["issueKey"], LANGUAGE);
    assert!(
        visible(cx, b.win, "platinum-fork-keep-0"),
        "the other stays open"
    );
}

#[gpui_kit::test]
fn a_change_the_record_moved_past_shows_what_it_says_now(cx: &mut TestAppContext) {
    let b = bench(cx);
    compare_two(cx, &b);
    b.server
        .memory(|m| m.refused_on_apply = vec![PROMISE.into()]);
    click(cx, b.win, "platinum-fork-keep-0");
    click(cx, b.win, "platinum-fork-keep-1");
    click(cx, b.win, "platinum-fork-apply");
    click(cx, b.win, "platinum-memory-confirm-0");
    shown(cx, b.win, "platinum-fork-conflict-0");
    shown(cx, b.win, "platinum-fork-kept-1");
    assert!(!visible(cx, b.win, "platinum-fork-kept-0"));
    cx.update(|cx| {
        let fork = b.ctrl.read(cx).memory.fork.clone().expect("open");
        assert_eq!(
            fork.conflicts.get(PROMISE).map(String::as_str),
            Some("Monday")
        );
    });
}

/// Close this window and open the app again on the same profile.
fn relaunch(cx: &mut TestAppContext, b: Bench) -> Bench {
    close_workbench(cx, b.win, b.view, b.ctrl);
    let (win, view, ctrl) = mount_workbench(cx, b.tmp.path(), Vec::new());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    connect(cx, &ctrl, "local", b.server.base_url());
    Bench {
        win,
        view,
        ctrl,
        ..b
    }
}

#[gpui_kit::test]
fn a_comparison_left_open_is_reopened_and_an_expired_one_is_forgotten(cx: &mut TestAppContext) {
    let b = bench(cx);
    compare_two(cx, &b);
    let b = relaunch(cx, b);
    open_thread(cx, &b, "thr-a");
    shown(cx, b.win, "platinum-composer-fork-indicator");
    shown(cx, b.win, "platinum-fork-keep-1");

    b.server.memory(|m| m.forks.clear());
    let b = relaunch(cx, b);
    open_thread(cx, &b, "thr-a");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            b.ctrl
                .read(cx)
                .memory
                .notice
                .as_deref()
                .is_some_and(|said| said.contains("expired"))
        })
    });
    assert!(!visible(cx, b.win, "platinum-composer-fork-indicator"));
    assert!(!b.tmp.path().join("memory_fork.json").exists());
}

/// Open onboarding's coding choice and preview one tool.
fn preview_coding(cx: &mut TestAppContext, b: &Bench) {
    ask_preview(cx, b);
    shown(cx, b.win, "platinum-setup-preview-claude-code");
}

fn ask_preview(cx: &mut TestAppContext, b: &Bench) {
    open_sources(cx, b);
    click(cx, b.win, "platinum-sources-add");
    shown(cx, b.win, "platinum-setup-adapter-claude-code");
    click(cx, b.win, "platinum-setup-adapter-claude-code");
    click(cx, b.win, "platinum-setup-preview");
}

fn sent(b: &Bench, starts: &str) -> usize {
    b.server.memory(|m| {
        m.requests
            .iter()
            .filter(|(line, _)| line.starts_with(starts))
            .count()
    })
}

#[gpui_kit::test]
fn a_preview_still_reading_says_so_until_it_has_read_everything(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.preview_reading_polls = 3);
    preview_coding(cx, &b);
    shown(cx, b.win, "platinum-setup-reading-claude-code");
    pump_gpui_until(cx, Duration::from_secs(20), |cx| {
        !visible(cx, b.win, "platinum-setup-reading-claude-code")
    });
    assert_eq!(sent(&b, "GET /api/memory/v1/sources/preview/"), 3);
    assert!(!visible(cx, b.win, "platinum-setup-unjudged-claude-code"));
}

#[gpui_kit::test]
fn connect_waits_for_the_reading_and_asks_if_it_stopped_short(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| {
        m.preview_reading_polls = 10_000;
        m.preview_not_judged = 2;
    });
    preview_coding(cx, &b);
    // What could not be judged is counted, never reported as clean.
    shown(cx, b.win, "platinum-setup-unjudged-claude-code");
    let connect = "POST /api/memory/v1/sources/connect";
    click(cx, b.win, "platinum-setup-connect");
    assert!(!visible(cx, b.win, "platinum-memory-confirm-0"));
    assert!(asked(&b.server, connect).is_empty(), "off while reading");

    b.server.memory(|m| m.preview_reading_stops = true);
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        click(cx, b.win, "platinum-setup-connect");
        visible(cx, b.win, "platinum-memory-confirm-0")
    });
    assert!(asked(&b.server, connect).is_empty(), "asks first");
    click(cx, b.win, "platinum-memory-confirm-0");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !asked(&b.server, connect).is_empty()
    });
    assert_eq!(asked(&b.server, connect)[0]["acceptUnchecked"], true);
}

#[gpui_kit::test]
fn cancelling_a_setup_stops_the_reading(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.preview_reading_polls = 10_000);
    preview_coding(cx, &b);
    click(cx, b.win, "platinum-setup-cancel");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        sent(&b, "DELETE /api/memory/v1/sources/preview/") == 1
    });
}

#[gpui_kit::test]
fn a_preview_on_a_server_still_starting_is_tried_again(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.preview_not_ready = 2);
    ask_preview(cx, &b);
    shown(cx, b.win, "platinum-setup-waiting");
    assert!(!visible(cx, b.win, "platinum-memory-failure"));
    shown(cx, b.win, "platinum-setup-connect");
    assert_eq!(sent(&b, "POST /api/memory/v1/sources/preview"), 3);
    assert!(!visible(cx, b.win, "platinum-setup-waiting"));
}

/// Let the waits between tries pass while the requests stay real.
fn minutes_pass(cx: &mut TestAppContext, until: impl Fn(&mut TestAppContext) -> bool) {
    pump_gpui_until(cx, Duration::from_secs(60), |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        until(cx)
    });
}

#[gpui_kit::test]
fn a_server_that_takes_minutes_to_open_is_waited_for(cx: &mut TestAppContext) {
    let b = bench(cx);
    // Forty tries at up to ten seconds apart is more than six minutes.
    b.server.memory(|m| m.preview_not_ready = 40);
    ask_preview(cx, &b);
    minutes_pass(cx, |cx| visible(cx, b.win, "platinum-setup-waiting-long"));
    assert!(visible(cx, b.win, "platinum-setup-cancel"));
    minutes_pass(cx, |cx| visible(cx, b.win, "platinum-setup-connect"));
    assert_eq!(sent(&b, "POST /api/memory/v1/sources/preview"), 41);
    assert!(!visible(cx, b.win, "platinum-memory-failure"));
    assert!(!visible(cx, b.win, "platinum-setup-waiting-long"));
}

#[gpui_kit::test]
fn cancelling_stops_the_waiting_for_a_server(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.preview_not_ready = 10_000);
    ask_preview(cx, &b);
    minutes_pass(cx, |_| sent(&b, "POST /api/memory/v1/sources/preview") >= 3);
    click(cx, b.win, "platinum-setup-cancel");
    cx.run_until_parked();
    let asked = sent(&b, "POST /api/memory/v1/sources/preview");
    for _ in 0..60 {
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    // One try may already have been on its way.
    assert!(sent(&b, "POST /api/memory/v1/sources/preview") <= asked + 1);
}

#[gpui_kit::test]
fn a_restore_preview_shows_the_earlier_answers_it_would_apply(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.archive_answers = true);
    open_sources(cx, &b);
    let file = b.tmp.path().join("mine.theorem-archive");
    std::fs::write(&file, b"archive bytes").expect("archive");
    click(cx, b.win, "platinum-archive-choose");
    cx.simulate_path_prompt_response(move |_| Some(vec![file]));
    shown(cx, b.win, "platinum-archive-preview");
    shown(cx, b.win, "platinum-archive-answers");
    shown(cx, b.win, "platinum-archive-origin");
}

// ---- What waits, and what only the person may do. ----

fn failure(cx: &mut TestAppContext, b: &Bench) -> (String, bool) {
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| b.ctrl.read(cx).memory.failure.is_some())
    });
    cx.update(|cx| {
        let failure = b.ctrl.read(cx).memory.failure.clone().expect("failure");
        (failure.message, failure.retry.is_some())
    })
}

/// Press an answer, and its yes where it asks first.
fn answer(cx: &mut TestAppContext, b: &Bench, id: &str) {
    shown(cx, b.win, id);
    click(cx, b.win, id);
    if visible(cx, b.win, "platinum-memory-confirm-0") {
        click(cx, b.win, "platinum-memory-confirm-0");
    }
}

/// Put one thing an agent asked for in front of the person.
fn something_waits(cx: &mut TestAppContext, b: &Bench, action: &str) {
    b.server.memory(|m| {
        m.seed_samples();
        let item = &mut m.reviews[0];
        item.prompt = "An agent asked to stop using this.".into();
        item.why_now = "Nothing changes until you answer.".into();
        item.options = vec![action.into(), "skip".into()];
        item.request = serde_json::from_value(json!({
            "answer": { "action": action, "scopeOverride": "project-atlas" },
            "askedBy": "Scout",
            "askedAt": "2026-12-28T12:00:00Z",
        }))
        .expect("request");
    });
    open_sources(cx, b);
    shown(cx, b.win, "review-0-agree");
}

fn sent_answers(
    cx: &mut TestAppContext,
    b: &Bench,
) -> Vec<platinum_theorem::memory::BeliefDecideRequest> {
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        !b.server.memory(|m| m.decisions.is_empty())
    });
    b.server.memory(|m| m.decisions.clone())
}

#[gpui_kit::test]
fn an_answer_that_only_waits_is_never_called_done(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| {
        m.seed_samples();
        m.agent_client = true;
    });
    open_sources(cx, &b);

    answer(cx, &b, "review-0-had_to_use");
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| b.ctrl.read(cx).memory.notice.is_some())
    });

    let notice = cx.update(|cx| b.ctrl.read(cx).memory.notice.clone().unwrap());
    assert_eq!(
        notice,
        "Nothing has changed yet. It waits in Review for you."
    );
    shown(cx, b.win, "review-0-had_to_use");
}

#[gpui_kit::test]
fn something_waiting_names_who_asked_and_agreeing_sends_what_was_asked(cx: &mut TestAppContext) {
    let b = bench(cx);
    something_waits(cx, &b, "stop_using");
    shown(cx, b.win, "review-0-asked-by");
    assert!(
        !visible(cx, b.win, "review-0-confirm"),
        "only the two answers"
    );

    click(cx, b.win, "review-0-agree");
    assert!(b.server.memory(|m| m.decisions.is_empty()), "asks first");
    click(cx, b.win, "platinum-memory-confirm-0");

    let sent = sent_answers(cx, &b).remove(0);
    assert_eq!(sent.action, "stop_using");
    assert_eq!(sent.scope_override.as_deref(), Some("project-atlas"));
    assert_eq!(sent.expected_revision, Some(2));
}

#[gpui_kit::test]
fn saying_no_to_something_waiting_skips_it(cx: &mut TestAppContext) {
    let b = bench(cx);
    something_waits(cx, &b, "stop_using");

    click(cx, b.win, "review-0-no");

    assert_eq!(sent_answers(cx, &b)[0].action, "skip");
}

#[gpui_kit::test]
fn an_answer_already_declined_says_so_and_offers_no_retry(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| {
        m.seed_samples();
        m.already_declined = true;
    });
    open_sources(cx, &b);

    answer(cx, &b, "review-0-had_to_use");

    let (message, retry) = failure(cx, &b);
    assert!(
        message.ends_with("You already said no to this."),
        "{message}"
    );
    assert!(!retry);
    cx.update(|cx| assert!(b.ctrl.read(cx).memory.review_conflicts.is_empty()));
}

#[gpui_kit::test]
fn what_only_the_person_may_do_says_how_to_be_recognised(cx: &mut TestAppContext) {
    let b = bench(cx);
    b.server.memory(|m| m.needs_person = true);
    let environment = EnvironmentId::new("local");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.recognition.set(
                &environment,
                Some(platinum_desktop::recognition::Standing::NoOwnKey),
            );
            c.run_memory(
                platinum_desktop::memory_controller::MemoryAction::SaveModels { disabled: false },
                cx,
            );
        })
    });

    let (message, retry) = failure(cx, &b);
    assert!(
        message.contains("Only you can do this, from your own app."),
        "{message}"
    );
    assert!(message.contains("Run theorem setup again"), "{message}");
    assert!(!message.contains("signed in or allowed"), "{message}");
    assert!(!retry);
}

#[gpui_kit::test]
fn an_incognito_session_the_owner_will_not_end_stays_on(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_thread(cx, &b, "thr-a");
    click(cx, b.win, "platinum-composer-incognito");
    shown(cx, b.win, "platinum-composer-incognito-banner");
    send_private(cx, &b, "private-words");
    b.server.memory(|m| m.needs_person = true);

    click(cx, b.win, "platinum-composer-incognito-close");
    shown(cx, b.win, "platinum-incognito-error");

    cx.update(|cx| {
        let c = b.ctrl.read(cx);
        assert!(c.incognito.is_active());
        let (words, _) = c.incognito_error.clone().expect("error");
        assert!(words.contains("still on"), "{words}");
        assert!(words.contains("Only you can do this"), "{words}");
    });
}

#[gpui_kit::test]
fn a_restore_whose_file_was_dropped_asks_for_it_again(cx: &mut TestAppContext) {
    let b = bench(cx);
    open_sources(cx, &b);
    let file = b.tmp.path().join("mine.theorem-archive");
    std::fs::write(&file, b"archive bytes").expect("archive");
    click(cx, b.win, "platinum-archive-choose");
    cx.simulate_path_prompt_response(move |_| Some(vec![file]));
    shown(cx, b.win, "platinum-archive-restore");
    b.server.memory(|m| m.staging_gone = true);

    answer(cx, &b, "platinum-archive-restore");

    let (message, retry) = failure(cx, &b);
    assert!(message.ends_with("Choose the file again."), "{message}");
    assert!(!retry);
    assert!(!visible(cx, b.win, "platinum-archive-restore"));
}

// ---- A refused end of Incognito must not stop the app being quit. ----

fn press_quit(cx: &mut TestAppContext, b: &Bench) {
    let composer = cx.update(|cx| b.view.read(cx).composer(cx));
    cx.update_window(b.win, |_, window, cx| {
        composer.update(cx, |composer, cx| composer.focus_composer(window, cx));
        window.render_frame(cx);
        window.dispatch_action(Box::new(platinum_desktop::actions::Quit), cx);
    })
    .expect("window");
    cx.run_until_parked();
}

fn private_session(cx: &mut TestAppContext) -> Bench {
    let b = bench(cx);
    open_thread(cx, &b, "thr-a");
    click(cx, b.win, "platinum-composer-incognito");
    send_private(cx, &b, "private-words-jade");
    b
}

const ENDS: &str = "DELETE /api/memory/v1/incognito/thr-a";

#[gpui_kit::test]
fn a_refused_end_on_quitting_offers_to_stay_or_quit_anyway(cx: &mut TestAppContext) {
    let b = private_session(cx);
    b.server.memory(|m| m.needs_person = true);

    press_quit(cx, &b);
    shown(cx, b.win, "platinum-incognito-quit-anyway");

    let words = cx.update(|cx| b.ctrl.read(cx).incognito_error.clone().expect("message").0);
    assert!(words.contains("Incognito is still on."), "{words}");
    assert!(words.contains("Only you can do this"), "{words}");
    assert!(words.contains("30 minutes"), "{words}");
    click(cx, b.win, "platinum-incognito-stay");
    assert!(!visible(cx, b.win, "platinum-incognito-quit-anyway"));
    cx.update(|cx| {
        let c = b.ctrl.read(cx);
        assert!(c.incognito.is_active() && c.quit_needs_incognito_end());
    });
}

#[gpui_kit::test]
fn quitting_again_while_told_leaves_without_asking_the_owner_again(cx: &mut TestAppContext) {
    let b = private_session(cx);
    b.server.memory(|m| m.fail_incognito_delete = true);
    press_quit(cx, &b);
    shown(cx, b.win, "platinum-incognito-quit-anyway");
    let asked_once = asked(&b.server, ENDS).len();

    // What the window's close button and the menu both look at.
    cx.update(|cx| assert!(!b.ctrl.read(cx).quit_needs_incognito_end()));
    press_quit(cx, &b);
    cx.update(|cx| cx.shutdown());

    assert_eq!(asked(&b.server, ENDS).len(), asked_once);
}

#[gpui_kit::test]
fn an_owner_that_cannot_be_reached_does_not_keep_the_app_open(cx: &mut TestAppContext) {
    let mut b = private_session(cx);
    b.server.shutdown();

    press_quit(cx, &b);

    shown(cx, b.win, "platinum-incognito-quit-anyway");
}

#[gpui_kit::test]
fn after_quitting_anyway_the_thread_is_not_taken_for_an_ordinary_one(cx: &mut TestAppContext) {
    let b = private_session(cx);
    b.server.memory(|m| m.needs_person = true);
    press_quit(cx, &b);
    click(cx, b.win, "platinum-incognito-quit-anyway");
    let Bench {
        tmp,
        win,
        view,
        ctrl,
        server,
        owner,
    } = b;
    close_workbench(cx, win, view, ctrl);
    assert!(!profile_text(tmp.path()).contains("private-words-jade"));

    let (win, view, ctrl) = mount_workbench(cx, tmp.path(), Vec::new());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    connect(cx, &ctrl, "local", server.base_url());
    let b = Bench {
        tmp,
        win,
        view,
        ctrl,
        server,
        owner,
    };
    open_thread(cx, &b, "thr-a");
    type_draft(cx, &b, "thr-a", "an ordinary message");
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.send_prompt_async(key("thr-a"), None, cx).expect("sent");
        });
    });

    shown(cx, b.win, "platinum-composer-end-stale");
    assert_eq!(draft(cx, &b, "thr-a"), "an ordinary message");
}

#[gpui_kit::test]
fn a_private_thread_without_a_close_receipt_keeps_incognito_on(cx: &mut TestAppContext) {
    use platinum_desktop::incognito_controller::AfterIncognito;

    let b = private_session(cx);
    cx.update(|cx| {
        b.ctrl.update(cx, |c, cx| {
            c.end_incognito(AfterIncognito::Stay, cx);
            // The pending batch can confirm only thr-a. Closing its channel
            // must not clear another session that was not acknowledged.
            c.incognito.note_thread(key("thr-b"));
        });
    });
    shown(cx, b.win, "platinum-incognito-error");
    cx.update(|cx| {
        let state = &b.ctrl.read(cx).incognito;
        assert!(state.is_active());
        assert!(state.threads().contains(&key("thr-b")));
        assert!(!state.threads().contains(&key("thr-a")));
    });
}
