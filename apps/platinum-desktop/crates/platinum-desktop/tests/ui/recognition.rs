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
