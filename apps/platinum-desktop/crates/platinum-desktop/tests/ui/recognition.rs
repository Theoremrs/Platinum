//! Theorem has to know this app as the person: which key goes to whom, and what
//! the person reads when it is not yet so.

use super::*;
use platinum_desktop::recognition::{NodeKeys, Standing};
use platinum_desktop::settings_view::SOURCES_PAGE_IX;

use super::memory::{click, fake_node_job, shown, visible};

const PERSONS: &str = "persons-key";
const AGENTS: &str = "agents-key";

fn port_of(server: &LocalTheoremServer) -> u16 {
    let url = server.base_url();
    url.rsplit(':').next().unwrap().parse().unwrap()
}

/// A stand-in Keychain holding the keys named.
fn keys(person: Option<&str>, agents: Option<&str>) -> NodeKeys {
    let store = |token: Option<&str>| {
        let store = MemoryCredentialStore::new();
        if let Some(token) = token {
            store.save_token("tester", token).expect("save");
        }
        Arc::new(store)
    };
    NodeKeys {
        person: store(person),
        agents: store(agents),
        account: "tester".into(),
    }
}

struct Node {
    tmp: TempDir,
    win: AnyWindowHandle,
    view: Entity<WorkbenchView>,
    ctrl: Entity<DesktopController>,
    server: LocalTheoremServer,
    saved: Arc<MemoryCredentialStore>,
    _owner: tokio::runtime::Runtime,
}

/// An owner that takes `accepts`, served (or not) by the node job setup installed.
fn node(cx: &mut TestAppContext, accepts: &str, listening: u32, keys: NodeKeys) -> Node {
    let tmp = TempDir::new().expect("temp dir");
    let owner = owner_runtime();
    let server = start_local_server(
        owner.handle(),
        accepts,
        LocalProviderMode::FixedReply("ok".into()),
    );
    let saved = Arc::new(MemoryCredentialStore::new());
    let (win, view, ctrl) =
        mount_workbench_with_credentials(cx, tmp.path(), Vec::new(), saved.clone());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    let jobs = fake_node_job(tmp.path(), port_of(&server), listening);
    cx.update(|cx| {
        ctrl.update(cx, |c, _| {
            c.node_jobs = jobs;
            c.node_keys = Some(keys);
        });
    });
    Node {
        tmp,
        win,
        view,
        ctrl,
        server,
        saved,
        _owner: owner,
    }
}

fn connect(cx: &mut TestAppContext, node: &Node, typed: &str) -> bool {
    let url = node.server.base_url();
    cx.update(|cx| {
        node.ctrl.update(cx, |c, cx| {
            c.connect_environment(
                EnvironmentId::new("local"),
                "Theorem",
                url,
                Some(typed.into()),
                cx,
            )
            .is_ok()
        })
    })
}

fn standing(cx: &mut TestAppContext, node: &Node) -> Option<Standing> {
    cx.update(|cx| {
        node.ctrl
            .read(cx)
            .recognition
            .standing(&EnvironmentId::new("local"))
    })
}

fn saved_keys(cx: &mut TestAppContext, node: &Node) -> Vec<String> {
    let environment = EnvironmentId::new("local");
    let account = cx.update(|cx| node.ctrl.read(cx).account_of(&environment));
    account
        .and_then(|account| {
            node.saved
                .load_token(&format!("local::{}", account.as_str()))
                .expect("load")
        })
        .into_iter()
        .collect()
}

fn open_sources(cx: &mut TestAppContext, node: &Node) {
    click(cx, node.win, "platinum-nav-settings");
    cx.update(|cx| {
        let settings = node.view.read(cx).settings_view();
        settings.update(cx, |sv, cx| sv.select_page(SOURCES_PAGE_IX, cx));
    });
    shown(cx, node.win, "platinum-sources");
}

#[gpui_kit::test]
fn this_computers_node_is_spoken_to_with_the_persons_own_key(cx: &mut TestAppContext) {
    let node = node(cx, PERSONS, 4242, keys(Some(PERSONS), Some(AGENTS)));

    // The agents' key was typed in, as every install before this one had to.
    assert!(connect(cx, &node, AGENTS));

    assert_eq!(standing(cx, &node), Some(Standing::OwnKey));
    assert_eq!(
        saved_keys(cx, &node),
        Vec::<String>::new(),
        "no second copy"
    );
    open_sources(cx, &node);
    assert!(!visible(cx, node.win, "platinum-recognition"));
}

#[gpui_kit::test]
fn without_its_own_key_it_keeps_working_and_says_so_until_put_away(cx: &mut TestAppContext) {
    let node = node(cx, AGENTS, 4242, keys(None, Some(AGENTS)));

    assert!(connect(cx, &node, ""));

    assert_eq!(standing(cx, &node), Some(Standing::NoOwnKey));
    open_sources(cx, &node);
    shown(cx, node.win, "platinum-recognition");
    click(cx, node.win, "platinum-recognition-dismiss");
    assert!(!visible(cx, node.win, "platinum-recognition"));
    // Put away for good, not only until the next launch.
    let again =
        platinum_desktop::recognition::Recognition::open(node.tmp.path().join("recognition.json"));
    let mut again = again;
    again.set(&EnvironmentId::new("local"), Some(Standing::NoOwnKey));
    assert!(again.notice(&EnvironmentId::new("local")).is_none());
}

#[gpui_kit::test]
fn a_node_that_refuses_the_persons_key_asks_for_a_restart_and_gets_no_other(
    cx: &mut TestAppContext,
) {
    // The node was started before setup made the person's key: it takes only the agents'.
    let node = node(cx, AGENTS, 4242, keys(Some(PERSONS), Some(AGENTS)));

    assert!(!connect(cx, &node, AGENTS), "no silent fall back");

    assert_eq!(standing(cx, &node), Some(Standing::KeyRefused));
    let error = cx.update(|cx| node.ctrl.read(cx).last_error.clone());
    let error = error.expect("error");
    assert!(
        error.contains("Restart Theorem on this computer"),
        "{error}"
    );
    assert!(!error.contains(PERSONS) && !error.contains(AGENTS));
}

#[gpui_kit::test]
fn the_persons_key_goes_only_to_the_node_setup_installed(cx: &mut TestAppContext) {
    // Another process holds the port the job names.
    let node = node(cx, "typed-key", 9999, keys(Some(PERSONS), Some(AGENTS)));

    assert!(connect(cx, &node, "typed-key"));

    assert_eq!(standing(cx, &node), None);
    assert_eq!(saved_keys(cx, &node), vec!["typed-key".to_string()]);
}

// ---- A hosted sign-in. The local owner stands in for the service. ----

struct Hosted {
    tmp: TempDir,
    server: LocalTheoremServer,
    saved: Arc<MemoryCredentialStore>,
    owner: tokio::runtime::Runtime,
}

fn hosted(faults: impl FnOnce(&mut platinum_theorem::local_server::LocalServerFaults)) -> Hosted {
    let owner = owner_runtime();
    let server = start_local_server(
        owner.handle(),
        "first-access",
        LocalProviderMode::FixedReply("ok".into()),
    );
    server.update_faults(faults);
    Hosted {
        tmp: TempDir::new().expect("temp dir"),
        server,
        saved: Arc::new(MemoryCredentialStore::new()),
        owner,
    }
}

type Window = (
    AnyWindowHandle,
    Entity<WorkbenchView>,
    Entity<DesktopController>,
);

fn launch(cx: &mut TestAppContext, hosted: &Hosted) -> Window {
    let window =
        mount_workbench_with_credentials(cx, hosted.tmp.path(), Vec::new(), hosted.saved.clone());
    cx.simulate_window_resize(window.0, size(px(1280.0), px(3200.0)));
    window
}

fn settled(cx: &mut TestAppContext, ctrl: &Entity<DesktopController>) {
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| ctrl.read(cx).connecting_environments.is_empty())
    });
}

fn sign_in(cx: &mut TestAppContext, hosted: &Hosted, window: &Window) {
    let url = hosted.server.base_url();
    let ctrl = &window.2;
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.start_device_auth_flow(EnvironmentId::new("local"), "Theorem", url, cx)
        })
    });
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            let c = ctrl.read(cx);
            matches!(
                c.auth_state,
                platinum_theorem::auth::AuthFlowState::Completed { .. }
            ) && c.connecting_environments.is_empty()
        })
    });
}

/// Quit and open again on the same profile and stand-in Keychain.
fn relaunch(cx: &mut TestAppContext, hosted: &Hosted, window: Window) -> Window {
    close_workbench(cx, window.0, window.1, window.2);
    let again = launch(cx, hosted);
    cx.update(|cx| {
        again.2.update(cx, |c, cx| {
            c.connect_at_launch(platinum_desktop::LaunchConnection::Saved, cx)
        })
    });
    settled(cx, &again.2);
    again
}

fn how(cx: &mut TestAppContext, window: &Window) -> Option<Standing> {
    cx.update(|cx| {
        window
            .2
            .read(cx)
            .recognition
            .standing(&EnvironmentId::new("local"))
    })
}

/// Whether the owner took the sign-in on this launch.
fn connected(cx: &mut TestAppContext, window: &Window) -> bool {
    cx.update(|cx| {
        window
            .2
            .read(cx)
            .supervisor
            .get(&EnvironmentId::new("local"))
            .is_some_and(|env| {
                matches!(
                    env.auth,
                    platinum_theorem::connection::AuthState::Authenticated { .. }
                )
            })
    })
}

fn asked_to_sign_in(hosted: &Hosted) -> Vec<(String, String, String)> {
    hosted.server.oauth_requests()
}

fn renewals(hosted: &Hosted) -> Vec<String> {
    asked_to_sign_in(hosted)
        .into_iter()
        .filter(|(path, ..)| path == "token")
        .map(|(_, client, _)| client)
        .collect()
}

#[gpui_kit::test]
fn a_hosted_sign_in_is_this_apps_own_and_may_call_models(cx: &mut TestAppContext) {
    let hosted = hosted(|_| {});
    let window = launch(cx, &hosted);
    sign_in(cx, &hosted, &window);

    let (_, client, scope) = asked_to_sign_in(&hosted).remove(0);
    assert_eq!(client, "theorem-desktop");
    assert!(scope.split(' ').any(|s| s == "models:invoke"), "{scope}");
    assert_eq!(how(cx, &window), None);
    assert!(connected(cx, &window));
}

#[gpui_kit::test]
fn a_service_that_does_not_know_this_app_still_signs_the_person_in(cx: &mut TestAppContext) {
    let hosted = hosted(|f| f.desktop_client_unknown = true);
    let window = launch(cx, &hosted);
    sign_in(cx, &hosted, &window);

    let clients: Vec<String> = asked_to_sign_in(&hosted)
        .into_iter()
        .map(|(_, client, _)| client)
        .collect();
    assert_eq!(clients, ["theorem-desktop", "theorem-cli"]);
    assert!(connected(cx, &window));
    assert_eq!(how(cx, &window), Some(Standing::ServiceNotUpdated));
}

#[gpui_kit::test]
fn a_sign_in_about_to_end_is_renewed_as_the_client_that_made_it(cx: &mut TestAppContext) {
    let hosted = hosted(|f| f.access_lifetime_secs = Some(10));
    let window = launch(cx, &hosted);
    sign_in(cx, &hosted, &window);
    let window = relaunch(cx, &hosted, window);

    assert!(connected(cx, &window));
    assert!(!renewals(&hosted).is_empty());
    assert!(renewals(&hosted).iter().all(|c| c == "theorem-desktop"));
}

#[gpui_kit::test]
fn a_refused_renewal_is_used_until_it_ends_and_then_asks_once(cx: &mut TestAppContext) {
    let hosted = hosted(|f| {
        f.access_lifetime_secs = Some(10);
        f.renewal_fault = Some((401, "invalid_client".into()));
    });
    let window = launch(cx, &hosted);
    sign_in(cx, &hosted, &window);

    // Still good: it keeps working and says nothing about signing in.
    let window = relaunch(cx, &hosted, window);
    assert!(connected(cx, &window));
    assert_ne!(how(cx, &window), Some(Standing::SignInAgain));

    hosted.server.expire_access_token();
    let window = relaunch(cx, &hosted, window);
    assert!(!connected(cx, &window));
    assert_eq!(how(cx, &window), Some(Standing::SignInAgain));
    let window = relaunch(cx, &hosted, window);
    assert_eq!(how(cx, &window), Some(Standing::SignInAgain));
    assert_eq!(renewals(&hosted).len(), 1, "asked once, never in a loop");
    let auth = platinum_theorem::auth::TheoremAuthClient::new(hosted.saved.clone());
    let kept = auth.renewal(&EnvironmentId::new("local")).expect("read");
    assert!(kept.is_some(), "nobody is signed out");
}

#[gpui_kit::test]
fn a_service_in_trouble_does_not_ask_for_a_new_sign_in(cx: &mut TestAppContext) {
    let hosted = hosted(|f| {
        f.access_lifetime_secs = Some(10);
        f.renewal_fault = Some((503, "server_error".into()));
    });
    let window = launch(cx, &hosted);
    sign_in(cx, &hosted, &window);
    let window = relaunch(cx, &hosted, window);

    assert!(connected(cx, &window));
    assert_eq!(how(cx, &window), None);
    let auth = platinum_theorem::auth::TheoremAuthClient::new(hosted.saved.clone());
    let kept = auth
        .renewal(&EnvironmentId::new("local"))
        .expect("read")
        .expect("kept");
    assert!(!kept.refused);
}

#[gpui_kit::test]
fn a_sign_in_from_before_this_apps_own_client_is_offered_a_new_one_once(cx: &mut TestAppContext) {
    let hosted = hosted(|_| {});
    let window = launch(cx, &hosted);
    sign_in(cx, &hosted, &window);
    // As the earlier app left it: a signed-in token and nothing to renew with.
    platinum_theorem::auth::TheoremAuthClient::new(hosted.saved.clone())
        .forget_renewal(&EnvironmentId::new("local"))
        .expect("forget");

    let window = relaunch(cx, &hosted, window);

    assert!(connected(cx, &window), "still signed in");
    assert_eq!(how(cx, &window), Some(Standing::SignInAsSelf));
    cx.update(|cx| {
        window.2.update(cx, |c, _| {
            c.recognition.dismiss(Standing::SignInAsSelf).expect("save")
        })
    });
    let window = relaunch(cx, &hosted, window);
    cx.update(|cx| {
        let c = window.2.read(cx);
        assert!(c.recognition.notice(&EnvironmentId::new("local")).is_none());
    });
    drop(hosted.owner);
}

// ---- A node started by a script, whose plist names no port. ----

/// The job `install-claude-desktop.sh` writes, listening on `port` as process
/// 4242; whatever else holds any other port is some other process.
fn script_job(
    dir: &std::path::Path,
    label: &str,
    port: u16,
) -> platinum_desktop::local_node::NodeJobs {
    use std::os::unix::fs::PermissionsExt as _;
    let jobs = fake_node_job(dir, port, 4242);
    let job = json!({
        "Label": label,
        "ProgramArguments": ["/bin/bash", "/x/claude-mod-node/run-node.sh"],
    });
    std::fs::write(jobs.agents_dir.join("node.plist"), job.to_string()).expect("plist");
    std::fs::write(
        &jobs.lsof,
        format!(
            "#!/bin/sh\n[ -e '{}' ] && exit 0\n\
             case \"$*\" in *TCP:{port}\\ *) echo 4242;; *) echo 9999;; esac\n",
            dir.join("stopped").display()
        ),
    )
    .expect("lsof");
    std::fs::set_permissions(&jobs.lsof, std::fs::Permissions::from_mode(0o755)).expect("mode");
    jobs
}

/// Whether the person's key was what the connection used.
fn spoken_to_as_the_person(cx: &mut TestAppContext, label: &str, other_port: bool) -> bool {
    let node = node(cx, PERSONS, 4242, keys(Some(PERSONS), Some(AGENTS)));
    let port = port_of(&node.server);
    let listens_on = if other_port { port ^ 1 } else { port };
    let jobs = script_job(node.tmp.path(), label, listens_on);
    cx.update(|cx| node.ctrl.update(cx, |c, _| c.node_jobs = jobs));
    let connected = connect(cx, &node, "");
    standing(cx, &node) == Some(Standing::OwnKey) && connected
}

#[gpui_kit::test]
fn a_node_a_script_starts_is_this_computers_when_its_process_answers(cx: &mut TestAppContext) {
    assert!(spoken_to_as_the_person(
        cx,
        "com.theorem.claude-mod-node",
        false
    ));
}

#[gpui_kit::test]
fn the_script_job_gets_no_key_for_a_port_another_process_holds(cx: &mut TestAppContext) {
    assert!(!spoken_to_as_the_person(
        cx,
        "com.theorem.claude-mod-node",
        true
    ));
}

#[gpui_kit::test]
fn a_script_under_another_name_never_gets_the_key(cx: &mut TestAppContext) {
    assert!(!spoken_to_as_the_person(cx, "com.example.helper", false));
}

#[gpui_kit::test]
fn a_sign_in_is_never_sent_to_another_server(cx: &mut TestAppContext) {
    let first = hosted(|_| {});
    let window = launch(cx, &first);
    sign_in(cx, &first, &window);
    // Another server, which would take the very same tokens.
    let other = hosted(|_| {});
    let saved = first.tmp.path().join("connections.json");
    close_workbench(cx, window.0, window.1, window.2);
    let text = std::fs::read_to_string(&saved).expect("read");
    let moved = text.replace(&first.server.base_url(), &other.server.base_url());
    assert_ne!(moved, text);
    std::fs::write(&saved, moved).expect("write");

    let window = launch(cx, &first);
    cx.update(|cx| {
        window.2.update(cx, |c, cx| {
            c.connect_at_launch(platinum_desktop::LaunchConnection::Saved, cx)
        })
    });
    settled(cx, &window.2);

    assert!(!connected(cx, &window), "its access token was not sent");
    assert_eq!(how(cx, &window), Some(Standing::SignInAgain));
    assert!(renewals(&other).is_empty(), "nor its renewal token");
}

/// Stop the script's node from the screen, as a person would.
fn stop_from_the_screen(cx: &mut TestAppContext, node: &mut Node) {
    click(cx, node.win, "platinum-nav-devices");
    shown(cx, node.win, "platinum-node-stop");
    click(cx, node.win, "platinum-node-stop");
    shown(cx, node.win, "platinum-memory-confirm-0");
    node.server.shutdown();
    click(cx, node.win, "platinum-memory-confirm-0");
    shown(cx, node.win, "platinum-node-start");
}

fn script_node(cx: &mut TestAppContext) -> Node {
    let node = node(cx, PERSONS, 4242, keys(Some(PERSONS), None));
    let jobs = script_job(
        node.tmp.path(),
        "com.theorem.claude-mod-node",
        port_of(&node.server),
    );
    cx.update(|cx| node.ctrl.update(cx, |c, _| c.node_jobs = jobs));
    assert!(connect(cx, &node, ""));
    node
}

fn asked_of_launchd(node: &Node) -> String {
    std::fs::read_to_string(node.tmp.path().join("asked")).unwrap_or_default()
}

#[gpui_kit::test]
fn a_script_node_stopped_here_can_be_started_again_after_the_app_was_closed(
    cx: &mut TestAppContext,
) {
    let mut node = script_node(cx);
    let jobs = cx.update(|cx| node.ctrl.read(cx).node_jobs.clone());
    stop_from_the_screen(cx, &mut node);

    close_workbench(cx, node.win, node.view, node.ctrl);
    let (win, _view, ctrl) =
        mount_workbench_with_credentials(cx, node.tmp.path(), Vec::new(), node.saved.clone());
    cx.simulate_window_resize(win, size(px(1280.0), px(3200.0)));
    cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.node_jobs = jobs;
            c.connect_at_launch(platinum_desktop::LaunchConnection::Saved, cx)
        })
    });
    settled(cx, &ctrl);
    click(cx, win, "platinum-nav-devices");
    shown(cx, win, "platinum-node-start");
    click(cx, win, "platinum-node-start");
    pump_gpui_until(cx, Duration::from_secs(10), |_| {
        std::fs::read_to_string(node.tmp.path().join("asked"))
            .unwrap_or_default()
            .contains("bootstrap")
    });
}

#[gpui_kit::test]
fn a_job_that_took_the_port_meanwhile_is_not_taken_for_the_stopped_one(cx: &mut TestAppContext) {
    let mut node = script_node(cx);
    stop_from_the_screen(cx, &mut node);
    assert!(asked_of_launchd(&node).contains("bootout"));

    // The stopped job's file now holds another job.
    let jobs = cx.update(|cx| node.ctrl.read(cx).node_jobs.clone());
    let other = json!({
        "Label": "com.example.helper",
        "ProgramArguments": ["/bin/bash", "/x/other.sh"],
    });
    std::fs::write(jobs.agents_dir.join("node.plist"), other.to_string()).expect("plist");
    // One asked while another is still looking is dropped, so ask until seen.
    pump_gpui_until(cx, Duration::from_secs(10), |cx| {
        cx.update(|cx| {
            node.ctrl.update(cx, |c, cx| {
                c.run_memory(
                    platinum_desktop::memory_controller::MemoryAction::CheckNode,
                    cx,
                )
            })
        });
        !visible(cx, node.win, "platinum-node-start")
    });
}
