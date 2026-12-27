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
