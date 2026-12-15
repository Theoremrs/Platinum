//! PUW-043/045/046 live boundary: Platinum's native terminal owner against a real
//! Theorem environment host (`theorem-ide-host --http`), with a real PTY.
//!
//! The host binary is built from Theorem; this test does not build it. Point
//! `PLATINUM_IDE_HOST_BIN` at it and run with `--ignored`. Without it the test is
//! reported ignored, which is not a pass.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use platinum_theorem::environment_terminal::{EnvironmentEndpoint, EnvironmentTerminal};
use theorem_workbench_core::completion::TerminalOpened;
use theorem_workbench_core::effect::{
    InputKind, TerminalAttach, TerminalBackend, TerminalClaim, TerminalInput, TerminalOpen,
    TerminalResize,
};
use theorem_workbench_core::host::HostMessage;
use theorem_workbench_core::ids::{EffectId, ResourceRef};
use theorem_workbench_core::{Completion, CompletionPayload, Effect, EffectBody, Inbound, Outcome};

const WORKSPACE: &str = "platinum-live";
const TENANT: &str = "platinum-test";
const WAIT: Duration = Duration::from_secs(20);

struct Host {
    child: Child,
    address: String,
    _root: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_host(binary: &str, token: &str) -> Host {
    let root = tempfile::tempdir().expect("host root");
    let token_file = root.path().join("token");
    std::fs::write(&token_file, token).expect("token file");
    let mut child = Command::new(binary)
        .arg("--http")
        .env("THEOREM_ENVIRONMENT_TENANT", TENANT)
        .env("THEOREM_ENVIRONMENT_TOKEN_FILE", &token_file)
        .env("THEOREM_ENVIRONMENT_ROOT", root.path())
        .env("THEOREM_ENVIRONMENT_LISTEN", "127.0.0.1:0")
        // A plain shell with no profile, so the output is the command's own.
        .env("SHELL", "/bin/sh")
        .env("ENV", "")
        .env("PS1", "$ ")
        .env_remove("THEOREM_HERDR_HC")
        .env_remove("THEOREM_HERDR_SESSION")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start theorem-ide-host");
    let stderr = child.stderr.take().expect("host stderr");
    let (found, address) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(at) = line.strip_prefix("theorem environment host listening on ") {
                let _ = found.send(at.trim().to_owned());
            }
        }
    });
    let address = address
        .recv_timeout(WAIT)
        .expect("the host printed the address it listens on");
    Host {
        child,
        address,
        _root: root,
    }
}

struct Rig {
    owner: EnvironmentTerminal,
    inbound: mpsc::Receiver<Inbound>,
    /// Everything received, in order, so a later wait can look back.
    seen: Vec<Inbound>,
    next: u64,
}

impl Rig {
    fn effect(&mut self, resource: ResourceRef, body: EffectBody) -> EffectId {
        self.next += 1;
        let id = EffectId(self.next);
        self.owner.perform(Effect::new(id, resource, body));
        id
    }

    fn wait_for<T>(&mut self, what: &str, mut pick: impl FnMut(&Inbound) -> Option<T>) -> T {
        if let Some(found) = self.seen.iter().find_map(&mut pick) {
            return found;
        }
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .inbound
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}; saw {:#?}", self.seen));
            let found = pick(&message);
            self.seen.push(message);
            if let Some(found) = found {
                return found;
            }
        }
    }

    fn completion(&mut self, id: EffectId) -> Completion {
        self.wait_for(&format!("completion {}", id.0), |message| match message {
            Inbound::Completion(done) if done.effect == id => Some(done.clone()),
            _ => None,
        })
    }

    /// Every output byte the owner forwarded for `session` so far, replayed in order.
    fn screen_text(&self, session: &str) -> String {
        let mut text = Vec::new();
        for message in &self.seen {
            match message {
                Inbound::Host(HostMessage::TerminalOutput { resource, data, .. })
                | Inbound::Host(HostMessage::TerminalReset { resource, data, .. })
                    if matches!(resource, ResourceRef::Terminal { session: s, .. } if s == session) =>
                {
                    text.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .expect("forwarded output is base64"),
                    );
                }
                _ => {}
            }
        }
        String::from_utf8_lossy(&text).into_owned()
    }

    fn wait_for_text(&mut self, session: &str, needle: &str) {
        let deadline = Instant::now() + WAIT;
        while !self.screen_text(session).contains(needle) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.inbound.recv_timeout(left) {
                Ok(message) => self.seen.push(message),
                Err(_) => panic!(
                    "timed out waiting for {needle:?}; the terminal showed {:?}",
                    self.screen_text(session)
                ),
            }
        }
    }
}

fn terminal(session: &str) -> ResourceRef {
    ResourceRef::Terminal {
        workspace: WORKSPACE.into(),
        session: session.into(),
    }
}

fn opened(done: &Completion) -> TerminalOpened {
    assert_eq!(done.outcome, Outcome::Accepted, "{done:#?}");
    match &done.payload {
        Some(CompletionPayload::Terminal(opened)) => opened.clone(),
        other => panic!("an accepted open carries the terminal it opened: {other:#?}"),
    }
}

fn refused_code(done: &Completion) -> String {
    match &done.outcome {
        Outcome::Refused { code, .. } => code.clone(),
        other => panic!("expected a refusal, got {other:#?}"),
    }
}

#[test]
#[ignore = "needs PLATINUM_IDE_HOST_BIN: a built theorem-ide-host"]
fn a_shell_opens_runs_resizes_detaches_reattaches_and_ends_through_the_real_host() {
    let binary = std::env::var("PLATINUM_IDE_HOST_BIN")
        .expect("PLATINUM_IDE_HOST_BIN names a built theorem-ide-host");
    let token = format!("platinum-live-{}", uuid::Uuid::new_v4());
    let host = start_host(&binary, &token);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let (send, inbound) = mpsc::channel();
    let owner = EnvironmentTerminal::start(
        EnvironmentEndpoint::direct_host(
            &format!("http://{}", host.address),
            WORKSPACE,
            &token,
            TENANT,
        ),
        runtime.handle().clone(),
        "live",
        move |message| {
            let _ = send.send(message);
        },
    );
    let mut rig = Rig {
        owner,
        inbound,
        seen: Vec::new(),
        next: 0,
    };

    // The list names what this client can start: a host shell, and no Herdr launch.
    let profiles = rig.wait_for("the terminal list", |message| match message {
        Inbound::Host(HostMessage::TerminalSessions { profiles, .. })
            if profiles.iter().any(|p| p.available) =>
        {
            Some(profiles.clone())
        }
        _ => None,
    });
    let native = profiles
        .iter()
        .find(|p| p.backend == TerminalBackend::Native)
        .unwrap();
    assert!(native.available, "{profiles:#?}");
    let herdr = profiles
        .iter()
        .find(|p| p.backend == TerminalBackend::Herdr)
        .unwrap();
    assert!(!herdr.available && herdr.unavailable_reason.is_some());

    let workspace = ResourceRef::Workspace {
        workspace: WORKSPACE.into(),
    };
    let open = rig.effect(
        workspace.clone(),
        EffectBody::TerminalOpen(TerminalOpen {
            backend: TerminalBackend::Native,
            argv: None,
            name: None,
            cols: 80,
            rows: 24,
            attachment: Some("platinum-view-a".into()),
            operation: Some("platinum-live.op1".into()),
        }),
    );
    let first = opened(&rig.completion(open));
    assert_eq!(first.backend, TerminalBackend::Native);
    assert!(!first.session.is_empty());
    let session = first.session.clone();
    let claim = TerminalClaim {
        attachment: first
            .attachment
            .clone()
            .expect("the answer names the attachment"),
        epoch: first.epoch,
    };

    // A typed command runs in the host's PTY and its output arrives once, in order.
    let typed = EffectBody::TerminalInput(TerminalInput {
        bytes: "echo platinum-$((6*7))\r".into(),
        kind: InputKind::Human,
        input_id: "live.in1".into(),
        claim: claim.clone(),
    });
    let input = rig.effect(terminal(&session), typed.clone());
    assert_eq!(rig.completion(input).outcome, Outcome::Accepted);
    rig.wait_for_text(&session, "platinum-42");

    // The same input id again is not written a second time.
    let repeat = rig.effect(terminal(&session), typed);
    assert!(
        matches!(rig.completion(repeat).outcome, Outcome::Uncertain { .. }),
        "an answered input id is never resent"
    );
    // The same id for different input is refused, and nothing is sent.
    let reused = rig.effect(
        terminal(&session),
        EffectBody::TerminalInput(TerminalInput {
            bytes: "echo other\r".into(),
            kind: InputKind::Human,
            input_id: "live.in1".into(),
            claim: claim.clone(),
        }),
    );
    assert_eq!(
        refused_code(&rig.completion(reused)),
        "idempotency_key_reused"
    );

    let resize = rig.effect(
        terminal(&session),
        EffectBody::TerminalResize(TerminalResize {
            cols: 100,
            rows: 30,
            claim: claim.clone(),
        }),
    );
    assert_eq!(rig.completion(resize).outcome, Outcome::Accepted);

    // Closing the view detaches; the program keeps running for another view.
    let detach = rig.effect(
        terminal(&session),
        EffectBody::TerminalDetach(claim.clone()),
    );
    assert_eq!(rig.completion(detach).outcome, Outcome::Accepted);
    let after = rig.effect(
        terminal(&session),
        EffectBody::TerminalInput(TerminalInput {
            bytes: "x".into(),
            kind: InputKind::Human,
            input_id: "live.in2".into(),
            claim,
        }),
    );
    assert_eq!(
        refused_code(&rig.completion(after)),
        "terminal_session_not_found",
        "a detached view holds no binding to write through"
    );

    let attach = rig.effect(
        terminal(&session),
        EffectBody::TerminalAttach(TerminalAttach {
            from_offset: 0,
            attachment: "platinum-view-b".into(),
        }),
    );
    let again = opened(&rig.completion(attach));
    assert_eq!(again.session, session, "the same program, attached again");
    let claim_b = TerminalClaim {
        attachment: again.attachment.clone().expect("attachment"),
        epoch: again.epoch,
    };
    let second = rig.effect(
        terminal(&session),
        EffectBody::TerminalInput(TerminalInput {
            bytes: "echo still-$((40+2))\r".into(),
            kind: InputKind::Human,
            input_id: "live.in3".into(),
            claim: claim_b,
        }),
    );
    assert_eq!(rig.completion(second).outcome, Outcome::Accepted);
    rig.wait_for_text(&session, "still-42");

    // A Herdr launch is refused before anything is sent; no shell stands in.
    let herdr_open = rig.effect(
        workspace,
        EffectBody::TerminalOpen(TerminalOpen {
            backend: TerminalBackend::Herdr,
            argv: None,
            name: None,
            cols: 80,
            rows: 24,
            attachment: Some("platinum-view-h".into()),
            operation: Some("platinum-live.op2".into()),
        }),
    );
    assert_eq!(
        refused_code(&rig.completion(herdr_open)),
        "terminal_protocol_unsupported"
    );

    // Ending is its own effect, and the program's end comes back from the host.
    let end = rig.effect(terminal(&session), EffectBody::TerminalEnd);
    assert_eq!(rig.completion(end).outcome, Outcome::Accepted);
    rig.wait_for("the program's end", |message| match message {
        Inbound::Host(HostMessage::TerminalExited { resource, .. })
            if *resource == terminal(&session) =>
        {
            Some(())
        }
        _ => None,
    });
    rig.owner.shutdown();
    drop(host);
}

/// Open a native shell in `workspace` and return the completion, so a caller can
/// assert either the answer or the refusal.
fn open_native(rig: &mut Rig, workspace: &str, operation: &str) -> Completion {
    let open = rig.effect(
        ResourceRef::Workspace {
            workspace: workspace.into(),
        },
        EffectBody::TerminalOpen(TerminalOpen {
            backend: TerminalBackend::Native,
            argv: None,
            name: None,
            cols: 80,
            rows: 24,
            attachment: Some(format!("{operation}.view")),
            operation: Some(operation.into()),
        }),
    );
    rig.completion(open)
}

fn rig_for(endpoint: EnvironmentEndpoint, runtime: &tokio::runtime::Runtime, nonce: &str) -> Rig {
    let (send, inbound) = mpsc::channel();
    let owner = EnvironmentTerminal::start(endpoint, runtime.handle().clone(), nonce, move |m| {
        let _ = send.send(m);
    });
    Rig {
        owner,
        inbound,
        seen: Vec::new(),
        next: 0,
    }
}

/// PUW-045: the product path. Platinum reaches the IDE host through its existing
/// Theorem connection — the chat client's admitted session (bearer, expected
/// identity, CSRF) against the Theorem server, which forwards the environment
/// workspace routes to the tenant's bound host. The local Theorem server here is
/// the loopback fixture; the IDE host and its PTY are real.
#[test]
#[ignore = "needs PLATINUM_IDE_HOST_BIN: a built theorem-ide-host"]
fn a_shell_runs_through_the_theorem_connection_and_refuses_without_admission() {
    use platinum_core::ids::EnvironmentId;
    use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig};
    use platinum_theorem::environment_terminal::project_workspace;
    use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};

    const BEARER: &str = "platinum-product-bearer";
    let binary = std::env::var("PLATINUM_IDE_HOST_BIN")
        .expect("PLATINUM_IDE_HOST_BIN names a built theorem-ide-host");
    let host_token = format!("platinum-host-{}", uuid::Uuid::new_v4());
    let host = start_host(&binary, &host_token);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let start = |principal: &str| {
        runtime
            .block_on(LocalTheoremServer::start(
                TENANT,
                principal,
                BEARER,
                None,
                LocalProviderMode::default(),
            ))
            .expect("local theorem server")
    };
    let endpoint_for = |server: &LocalTheoremServer, workspace: &str| {
        let client = TheoremChatClient::new(TheoremChatConfig::new(
            EnvironmentId::new("env-product"),
            server.base_url(),
            BEARER,
        ))
        .expect("client");
        runtime
            .block_on(client.environment_terminal_endpoint(workspace))
            .expect("an admitted environment endpoint")
    };
    let workspace = project_workspace("proj-default");

    // Positive: the bound server forwards, and the shell's output comes back.
    let server = start("principal-product");
    server.bind_environment_host(format!("http://{}", host.address), host_token);
    let endpoint = endpoint_for(&server, &workspace);
    assert_eq!(
        endpoint.base_url,
        server.base_url(),
        "the Theorem server, not the host"
    );
    assert!(
        !format!("{endpoint:?}").contains(BEARER),
        "the endpoint never prints its credential"
    );
    let mut rig = rig_for(endpoint.clone(), &runtime, "product");
    let profiles = rig.wait_for("the terminal list", |message| match message {
        Inbound::Host(HostMessage::TerminalSessions { profiles, .. })
            if profiles.iter().any(|p| p.available) =>
        {
            Some(profiles.clone())
        }
        _ => None,
    });
    assert!(
        profiles
            .iter()
            .any(|p| p.backend == TerminalBackend::Native && p.available),
        "{profiles:#?}"
    );
    let first = opened(&open_native(&mut rig, &workspace, "product.op1"));
    let session = first.session.clone();
    let claim = TerminalClaim {
        attachment: first.attachment.clone().expect("attachment"),
        epoch: first.epoch,
    };
    let input = rig.effect(
        ResourceRef::Terminal {
            workspace: workspace.clone(),
            session: session.clone(),
        },
        EffectBody::TerminalInput(TerminalInput {
            bytes: "echo forwarded-$((6*7))\r".into(),
            kind: InputKind::Human,
            input_id: "product.in1".into(),
            claim,
        }),
    );
    assert_eq!(rig.completion(input).outcome, Outcome::Accepted);
    rig.wait_for_text(&session, "forwarded-42");
    let end = rig.effect(
        ResourceRef::Terminal {
            workspace: workspace.clone(),
            session: session.clone(),
        },
        EffectBody::TerminalEnd,
    );
    assert_eq!(rig.completion(end).outcome, Outcome::Accepted);
    rig.owner.shutdown();

    // Failure control: the same admitted session minus its CSRF token. Reads are
    // admitted; the open is refused by the Theorem server and nothing reaches the host.
    let mut unadmitted = endpoint;
    unadmitted
        .headers
        .retain(|(name, _)| !name.eq_ignore_ascii_case("x-csrf-token"));
    let mut rig = rig_for(unadmitted, &runtime, "no-csrf");
    // The core's word for an answer it does not recognise is Failed (wire.ts); what
    // matters is that it is not accepted, not left uncertain, and says why.
    let refused = open_native(&mut rig, &workspace, "product.op2");
    assert!(
        matches!(&refused.outcome, Outcome::Failed { reason } if reason.contains("csrf_token_refused")),
        "{refused:#?}"
    );
    rig.owner.shutdown();

    // Failure control: a Theorem server with no host bound for the tenant. Nothing
    // is offered, and an open fails, naming why, rather than running anywhere else.
    let unbound = start("principal-unbound");
    let mut rig = rig_for(endpoint_for(&unbound, &workspace), &runtime, "unbound");
    let profiles = rig.wait_for("the terminal list", |message| match message {
        Inbound::Host(HostMessage::TerminalSessions { profiles, .. }) => Some(profiles.clone()),
        _ => None,
    });
    assert!(
        profiles.iter().all(|p| !p.available),
        "no host, nothing to start: {profiles:#?}"
    );
    let refused = open_native(&mut rig, &workspace, "product.op3");
    assert!(
        matches!(&refused.outcome, Outcome::Failed { reason } if reason.contains("environment_unavailable")),
        "{refused:#?}"
    );
    rig.owner.shutdown();
    drop(host);
}
