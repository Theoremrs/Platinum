//! M09 and M14 against a real Theorem node. Opt in with the node running:
//!
//! `THEOREM_REAL_URL=http://127.0.0.1:8397 THEOREM_REAL_TOKEN=... \
//!  cargo test -p platinum-desktop --test ui real_owner -- --ignored --nocapture`
//!
//! The node must have a data directory and a home of its own, never a person's.

use super::memory::*;
use super::*;
use platinum_core::ids::ScopedThreadKey;

struct Real {
    url: String,
    token: String,
}

fn real() -> Real {
    Real {
        url: std::env::var("THEOREM_REAL_URL").expect("THEOREM_REAL_URL"),
        token: std::env::var("THEOREM_REAL_TOKEN").expect("THEOREM_REAL_TOKEN"),
    }
}

type Workbench = (
    AnyWindowHandle,
    Entity<WorkbenchView>,
    Entity<DesktopController>,
);

fn launch(cx: &mut TestAppContext, profile: &Path, node: &Real) -> Workbench {
    let (win, view, ctrl) = mount_workbench(cx, profile, Vec::new());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.connect_environment(
                EnvironmentId::new("local"),
                "Theorem",
                node.url.clone(),
                Some(node.token.clone()),
                cx,
            )
            .expect("connect to the real node");
        });
    });
    (win, view, ctrl)
}

/// Send and wait for the run to settle; returns the phase and any error shown.
fn turn(
    cx: &mut TestAppContext,
    ctrl: &Entity<DesktopController>,
    thread: &ScopedThreadKey,
    text: &str,
) -> (RunPhase, Option<String>) {
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.last_error = None;
            c.send_prompt_async(thread.clone(), Some(text.into()), cx)
                .expect("admitted locally");
        });
    });
    let phase = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let ctrl = ctrl.read(cx);
            ctrl.catalog.thread(thread).expect("thread").run_phase
        })
    };
    // Settled means the run's final update has arrived, not only its last event.
    pump_gpui_until(cx, Duration::from_secs(90), |cx| {
        matches!(
            phase(cx),
            RunPhase::Completed | RunPhase::Failed | RunPhase::UnknownOutcome
        ) && cx.update(|cx| {
            let ctrl = ctrl.read(cx);
            ctrl.catalog
                .thread(thread)
                .is_some_and(|t| t.active_run_id.is_none())
        })
    });
    let phase = phase(cx);
    (phase, cx.update(|cx| ctrl.read(cx).last_error.clone()))
}

fn end_incognito(cx: &mut TestAppContext, win: AnyWindowHandle, ctrl: &Entity<DesktopController>) {
    click(cx, win, "platinum-composer-incognito-close");
    pump_gpui_until(cx, Duration::from_secs(30), |cx| {
        cx.update(|cx| !ctrl.read(cx).incognito.is_active())
    });
}

#[gpui_kit::test]
#[ignore = "needs a real Theorem node: see the module comment"]
fn m09_incognito_leaves_nothing_behind_on_a_real_node(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let node = real();
    let tmp = TempDir::new().expect("profile");
    let (win, view, ctrl) = launch(cx, tmp.path(), &node);
    let thread =
        cx.update(|cx| ctrl.update(cx, |c, cx| c.create_thread(None, cx).expect("new thread")));
    println!("thread {}", thread.thread_id.as_str());

    let normal = turn(cx, &ctrl, &thread, "NORMALMARK-one");
    println!("normal turn: {normal:?}");

    click(cx, win, "platinum-composer-incognito");
    let private = turn(cx, &ctrl, &thread, "PRIVATEMARK-opal");
    println!("private turn: {private:?}");
    let again = turn(cx, &ctrl, &thread, "PRIVATEMARK-opal-again");
    println!("second private turn: {again:?}");
    let shown = cx.update(|cx| {
        let record = ctrl.read(cx).catalog.thread(&thread).expect("thread");
        format!("{:?}", record.messages)
    });
    for said in ["PRIVATEMARK-opal", "PRIVATEMARK-opal-again"] {
        assert!(shown.contains(said), "{said} left the screen");
    }
    end_incognito(cx, win, &ctrl);
    println!("ended");

    let after = turn(cx, &ctrl, &thread, "NORMALMARK-two");
    println!("normal turn after: {after:?}");

    // A crash in the middle of a private session: nothing ends it.
    click(cx, win, "platinum-composer-incognito");
    let lost = turn(cx, &ctrl, &thread, "PRIVATEMARK-quartz");
    println!("private turn before the crash: {lost:?}");
    close_workbench(cx, win, view, ctrl);

    let (win, _view, ctrl) = launch(cx, tmp.path(), &node);
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            let project = c.active_project.clone().expect("project");
            c.refresh_project_threads(&EnvironmentId::new("local"), &project)
                .expect("threads");
            c.select_thread(thread.clone(), cx);
        });
    });
    let refused = turn(cx, &ctrl, &thread, "NORMALMARK-three");
    println!("normal turn after the crash: {refused:?}");
    if visible(cx, win, "platinum-composer-end-stale") {
        click(cx, win, "platinum-composer-end-stale");
        pump_gpui_until(cx, Duration::from_secs(30), |cx| {
            !visible(cx, win, "platinum-composer-end-stale")
        });
        let retried = turn(cx, &ctrl, &thread, "NORMALMARK-four");
        println!("after ending it: {retried:?}");
    } else {
        println!("no stale session offered");
    }

    let written: String = std::fs::read_dir(tmp.path())
        .expect("profile")
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| {
            String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap_or_default()).into_owned()
        })
        .collect();
    assert!(
        !written.contains("PRIVATEMARK"),
        "the app wrote private text"
    );
    assert_eq!(private.0, RunPhase::Completed);
    assert_eq!(after.0, RunPhase::Completed);
}

/// A stand-in for `launchctl` that stops and starts the test's own node, so Stop
/// and Start act on a real process without touching any job of the person's.
fn node_jobs_for(stack: &Path, dir: &Path, port: u16) -> platinum_desktop::local_node::NodeJobs {
    use std::os::unix::fs::PermissionsExt as _;
    let agents = dir.join("agents");
    std::fs::create_dir_all(&agents).expect("agents");
    let job = json!({
        "Label": "test.t5.node",
        "ProgramArguments": ["theorem", "node", "run", "--port", port.to_string()],
    });
    std::fs::write(agents.join("node.plist"), job.to_string()).expect("plist");
    let launchctl = dir.join("launchctl");
    let stack = stack.display();
    let script = format!(
        "#!/bin/sh\n\
         pid=$(cat '{stack}/server.pid')\n\
         case \"$1\" in\n\
         print) kill -0 $pid 2>/dev/null && echo \" pid = $pid\" || exit 1;;\n\
         bootout) kill $pid;;\n\
         bootstrap) sh '{stack}/start.sh' >/dev/null 2>&1 </dev/null;;\n\
         esac\n"
    );
    std::fs::write(&launchctl, script).expect("script");
    std::fs::set_permissions(&launchctl, std::fs::Permissions::from_mode(0o755)).expect("mode");
    platinum_desktop::local_node::NodeJobs {
        agents_dir: agents,
        launchctl,
        lsof: "/usr/sbin/lsof".into(),
    }
}

/// Looks in each file's bytes and in every zstd frame inside them, which is how
/// the node's journal keeps its records. The full-text index is not decoded.
const SEARCH: &str = r#"
import pathlib, subprocess, sys
mark = sys.argv[2].encode()
def texts(data):
    yield data
    at = data.find(b"\x28\xb5\x2f\xfd")
    while at >= 0:
        yield subprocess.run(["zstd", "-dc"], input=data[at:], capture_output=True).stdout
        at = data.find(b"\x28\xb5\x2f\xfd", at + 4)
print(sum(any(mark in text for text in texts(path.read_bytes()))
          for path in pathlib.Path(sys.argv[1]).rglob("*") if path.is_file()))
"#;

/// How many files under `dir` hold `mark`. Needs `python3` and `zstd`.
fn files_holding(dir: &Path, mark: &str) -> usize {
    let found = std::process::Command::new("python3")
        .args(["-I", "-c", SEARCH])
        .arg(dir)
        .arg(mark)
        .output()
        .expect("python3");
    assert!(found.status.success(), "{found:?}");
    String::from_utf8_lossy(&found.stdout)
        .trim()
        .parse()
        .expect("a count")
}

/// M14. `THEOREM_REAL_STACK` is the node's own directory: its `data`, `server.pid`,
/// `start.sh` and a made-up `home` holding one coding and one personal session.
///
/// `THEOREM_REAL_PRESELECTS=1` also requires the node to preselect the personal
/// session, which builds before the screening change do not do.
#[gpui_kit::test]
#[ignore = "needs a real Theorem node: see the module comment"]
fn m14_a_coding_only_setup_keeps_the_personal_session_out(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let node = real();
    let stack =
        std::path::PathBuf::from(std::env::var("THEOREM_REAL_STACK").expect("THEOREM_REAL_STACK"));
    let model_log = stack.join("logs/model-requests.jsonl");
    // A model on this computer may file what was imported, and the preview asks
    // it whether each session is coding work: that question has to carry the
    // session it is about. Nothing else may carry the one that is left out.
    let sent_the_left_out_session = |preview_check: bool| {
        std::fs::read_to_string(&model_log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains("SYNTHETIC-PERSONAL-MARK") || line.contains("therapy"))
            .filter(|line| line.contains("codingWork") == preview_check)
            .count()
    };
    let data =
        std::env::var("NODE_DATA").map_or_else(|_| stack.join("data"), std::path::PathBuf::from);
    let tmp = TempDir::new().expect("profile");
    let (win, view, ctrl) = launch(cx, tmp.path(), &node);
    let port: u16 = node.url.rsplit(':').next().unwrap().parse().expect("port");
    let jobs = node_jobs_for(&stack, tmp.path(), port);
    cx.update(|cx| ctrl.update(cx, |c, _| c.node_jobs = jobs));

    click(cx, win, "platinum-nav-settings");
    cx.update(|cx| {
        let settings = view.read(cx).settings_view();
        settings.update(cx, |sv, cx| {
            sv.select_page(platinum_desktop::settings_view::SOURCES_PAGE_IX, cx)
        });
    });
    shown(cx, win, "platinum-sources");
    click(cx, win, "platinum-sources-add");
    shown(cx, win, "platinum-setup-adapter-claude-code");
    assert!(
        !visible(cx, win, "platinum-setup-adapter-chat-export"),
        "coding only"
    );
    click(cx, win, "platinum-setup-adapter-claude-code");
    click(cx, win, "platinum-setup-preview");
    shown(cx, win, "platinum-setup-preview-claude-code");
    // The node answers before it has read everything.
    pump_gpui_until(cx, Duration::from_secs(90), |cx| {
        cx.update(|cx| {
            let setup = ctrl.read(cx).memory.setup.as_ref().expect("setup");
            setup.unchecked().is_none()
        })
    });
    let preview = cx.update(|cx| {
        let setup = ctrl.read(cx).memory.setup.clone().expect("setup");
        setup.chosen["claude-code"].clone()
    });
    let seen = preview.preview.expect("preview");
    assert_eq!(seen.processing_location, "local");
    assert!(!seen.remote_processing_disclosed);
    println!(
        "counts {:?}; flagged {:?}; notes {:?}",
        seen.approx_counts, seen.mixed_content_warnings, seen.sensitive_warnings
    );
    println!(
        "reading {:?}; check {:?}",
        seen.reading, seen.mixed_content_check
    );
    let personal = "22222222-2222-2222-2222-222222222222";
    if std::env::var_os("THEOREM_REAL_PRESELECTS").is_some() {
        assert!(
            preview.excluded.contains(personal),
            "the node preselects the personal session"
        );
    }
    if !preview.excluded.contains(personal) {
        // The person leaves it out, from the list of what was found.
        let ix = seen.mixed_content_warnings.len()
            + seen
                .samples
                .iter()
                .position(|sample| sample.native_id == personal)
                .expect("listed");
        click(cx, win, &format!("platinum-setup-exclude-claude-code-{ix}"));
    }
    let checked = sent_the_left_out_session(true);
    assert!(checked <= 1, "one question to flag it: {checked}");
    click(cx, win, "platinum-setup-connect");
    pump_gpui_until(cx, Duration::from_secs(90), |cx| {
        cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            memory.failure.is_some()
                || (memory.runs.values().any(|run| run.completed)
                    && memory.sources.all_sources().any(|s| s.counts.read > 0))
        })
    });
    cx.update(|cx| {
        let memory = &ctrl.read(cx).memory;
        println!("failure: {:?}", memory.failure);
        for source in memory.sources.all_sources() {
            println!(
                "source {} {:?} {:?}",
                source.adapter, source.status, source.counts
            );
        }
        assert_eq!(memory.failure, None);
        let counts = &memory.sources.all_sources().next().expect("listed").counts;
        assert_eq!(
            (counts.filed, counts.excluded, counts.failed),
            (1, 1, 0),
            "the screen shows the node's own counts"
        );
        let excluded: Vec<_> = memory
            .runs
            .values()
            .flat_map(|run| &run.events)
            .filter(|event| event.disposition == "excluded")
            .collect();
        println!("excluded by the node: {excluded:?}");
        assert_eq!(excluded.len(), 1);
    });
    assert_eq!(
        sent_the_left_out_session(false),
        0,
        "the import handed it to no model"
    );
    assert_eq!(sent_the_left_out_session(true), checked, "nor asked again");
    // Open the source and ask why, with the node's own explain ids.
    let id = cx.update(|cx| {
        let sources = &ctrl.read(cx).memory.sources;
        sources.all_sources().next().expect("listed").id.clone()
    });
    click(cx, win, &format!("src-open-{id}"));
    shown(cx, win, &format!("src-change-{id}-0"));
    for ix in 0..2 {
        click(cx, win, &format!("src-why-{id}-{ix}"));
        shown(cx, win, &format!("src-reason-{id}-{ix}"));
    }
    cx.update(|cx| {
        for reason in ctrl.read(cx).memory.item_reasons.values() {
            println!("why: {}", reason.display_value);
        }
    });
    // Nothing about the person was concluded from a coding-only import.
    let beliefs = std::process::Command::new("/usr/bin/curl")
        .args(["-fsS", "-m", "20", "-H"])
        .arg(format!("Authorization: Bearer {}", node.token))
        .arg(format!("{}/api/memory/v1/beliefs", node.url))
        .output()
        .expect("curl");
    assert!(beliefs.status.success());
    let beliefs: serde_json::Value = serde_json::from_slice(&beliefs.stdout).expect("json");
    println!("beliefs after import: {beliefs}");
    assert_eq!(beliefs["beliefs"].as_array().map(Vec::len), Some(0));
    let pid = std::fs::read_to_string(stack.join("server.pid")).expect("pid");
    let sockets = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", pid.trim(), "-i"])
        .output()
        .expect("lsof");
    let remote: Vec<String> = String::from_utf8_lossy(&sockets.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.contains("127.0.0.1") && !line.contains("[::1]"))
        .map(str::to_string)
        .collect();
    println!("node sockets that are not loopback: {remote:?}");

    // "Disconnect paired device": this computer's node stops, then starts again.
    click(cx, win, "platinum-tb-back");
    click(cx, win, "platinum-nav-devices");
    shown(cx, win, "platinum-node-stop");
    click(cx, win, "platinum-node-stop");
    shown(cx, win, "platinum-memory-confirm-0");
    click(cx, win, "platinum-memory-confirm-0");
    shown(cx, win, "platinum-node-start");
    let offline = cx.update(|cx| {
        let sources = &ctrl.read(cx).memory.sources;
        (sources.offline, sources.all_sources().count())
    });
    println!("stopped: (last known coverage shown, sources kept) = {offline:?}");
    click(cx, win, "platinum-node-start");
    pump_gpui_until(cx, Duration::from_secs(90), |cx| {
        if !cx.update(|cx| {
            ctrl.read(cx)
                .memory
                .is_busy(&platinum_desktop::memory_controller::MemoryAction::CheckNode)
        }) {
            click(cx, win, "platinum-node-check");
        }
        visible(cx, win, "platinum-node-stop")
    });
    println!("started again");
    assert!(remote.is_empty(), "{remote:?}");

    // What is on the node's disk. The coding session was filed, so its words are
    // there and the search shows it can find such words; the left-out one's are not.
    assert!(files_holding(&data, "SYNTHETIC-CODING-MARK") > 0);
    assert_eq!(files_holding(&data, "SYNTHETIC-PERSONAL-MARK"), 0);
    assert_eq!(sent_the_left_out_session(false), 0);
    assert_eq!(sent_the_left_out_session(true), checked);
}

/// M12's reopening, against the node's own fork routes.
#[gpui_kit::test]
#[ignore = "needs a real Theorem node: see the module comment"]
fn m12_a_fork_is_reopened_from_the_profile_on_a_real_node(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let node = real();
    let curl = |method: &str, path: &str, body: Option<String>| {
        let mut command = std::process::Command::new("/usr/bin/curl");
        command
            .args(["-fsS", "-m", "20", "-X", method, "-H"])
            .arg(format!("Authorization: Bearer {}", node.token))
            .args(["-H", "Content-Type: application/json"]);
        if let Some(body) = body {
            command.args(["-d", &body]);
        }
        let out = command
            .arg(format!("{}{path}", node.url))
            .output()
            .expect("curl");
        assert!(out.status.success(), "{method} {path}: {out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("json")
    };
    let made = curl(
        "POST",
        "/api/memory/v1/forks",
        Some(
            json!({
                "operationId": uuid::Uuid::new_v4().to_string(),
                "mode": "exclude_connected_evidence",
                "strict": false,
            })
            .to_string(),
        ),
    );
    let fork_id = made["forkId"].as_str().expect("fork").to_string();
    let tmp = TempDir::new().expect("profile");
    std::fs::write(
        tmp.path().join("memory_fork.json"),
        json!({ "environment": "local", "forkId": fork_id }).to_string(),
    )
    .expect("note");

    let (_win, _view, ctrl) = launch(cx, tmp.path(), &node);
    pump_gpui_until(cx, Duration::from_secs(30), |cx| {
        cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            memory.failure.is_some()
                || memory
                    .fork
                    .as_ref()
                    .is_some_and(|fork| fork.comparison.is_some())
        })
    });
    cx.update(|cx| {
        let memory = &ctrl.read(cx).memory;
        assert_eq!(memory.failure, None);
        let fork = memory.fork.as_ref().expect("reopened");
        assert_eq!(fork.fork_id, fork_id);
        println!(
            "reopened {} comparison stable {:?}",
            fork.isolation_mode,
            fork.comparison.as_ref().map(|c| c.stable_count)
        );
    });
}
