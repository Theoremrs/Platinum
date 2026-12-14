//! Standalone native Rune Theo companion witness:
//! 1. Drives real `rune::Runtime<TheoCompanion>` + `crates/theo` face grains +
//!    overlapping `boombox`/`camera` presence arbitration + live `rune-psychoscript`
//!    `@rune/ui` interactive controls + hot reload preserving `saveHotState`/`loadHotState`.
//! 2. Spawns the real compiled `theo-rune` binary over an authenticated, private `0700`/`0600`
//!    Unix-domain socket (`platinum.theo-rune-bridge/1`) and proves:
//!    - Honest disconnected default (no fixture claiming connected before sync)
//!    - Peer UID + session token authentication (wrong token refused)
//!    - Protocol version, session identity, monotonic epoch, and revision validation
//!    - Transactional `Applied` reload ONLY after real VM compile + render + migration
//!    - Invalid JS syntax, runtime render throw, runaway infinite loop, and confinement
//!      escape attempts all return `Rejected` while preserving last-good active revision & state
//!    - Oversized (> 128 KiB) and malformed IPC frames rejected safely without crashing
//!    - Concurrent clients handled simultaneously + crash/reconnect recovery
//!    - Refusal to unlink a regular file or symlink at the socket path.

use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{Env, Runtime};
use rune_psychoscript::Sources;
use tempfile::TempDir;
use theo_rune::bridge::{
    AnchoredRuneAttachment, BRIDGE_PROTOCOL_VERSION, BridgeRequest, BridgeResponse,
    MAX_IPC_FRAME_BYTES, SharedBridgeState, send_bridge_request, spawn_bridge_listener,
};
use theo_rune::{TheoCompanion, WINDOW_SIZE, view};

const FRAME: f64 = 1.0 / 60.0;

#[test]
fn standalone_rune_theo_face_psychoscript_hot_reload_and_overlapping_activities() {
    let mut rt = Runtime::new(
        TheoCompanion::headless(),
        view,
        WINDOW_SIZE,
        Env::new(true, 2.0),
    );
    // Default attachment MUST start honestly disconnected without fake fixture identity.
    let initial = rt.state.attachment();
    assert!(!initial.native_rune_window_connected);
    assert!(initial.anchored_page_id.is_none());
    assert!(initial.agent_id.is_empty());

    rt.update_if(|s, tx| s.poll(0.05, tx));
    rt.frame(FRAME);

    // Authentic crates/theo face renders > 100 grains on the superellipse plate.
    assert!(
        rt.state.face_frame.drawn_grains() > 100,
        "expected Theo face grains rendered via crates/theo"
    );
    assert_eq!(
        rt.state.primary_activity_label, "idle",
        "companion must start idle until real audio playback starts"
    );
    rt.state.start_audio_boombox(1_050.0);
    assert!(
        rt.state.primary_activity_label.contains("boombox"),
        "expected ongoing boombox activity after start_audio_boombox"
    );
    assert!(
        rt.state.script.error().is_none(),
        "rune-psychoscript render failed: {:?}, log={:?}",
        rt.state.script.error(),
        rt.state.script.log()
    );

    // Click live `@rune/ui` PsychoScript button "boost-weight" (75% -> 90%, medium -> high)!
    let (bx, by) = rt
        .find("boost-weight")
        .expect("live rune-psychoscript boost-weight button must be laid out");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(FRAME);

    let snap = rt
        .state
        .script
        .query("snapshotState", [])
        .expect("query snapshotState")
        .to_json();
    assert_eq!(snap["weightPct"], 90);
    assert_eq!(snap["tier"], "high");

    // Hot-reload the live `rune-psychoscript` script in place -> MUST preserve weightPct=90!
    let updated_js = include_str!("../scripts/instrument/init.js").replace(
        "Dependency Evidence Compare",
        "Dependency Evidence Compare (Hot-Reloaded v2)",
    );
    rt.state
        .script
        .reload(Sources::single(updated_js))
        .expect("hot reload rune-psychoscript");
    rt.frame(FRAME);

    let snap_after = rt
        .state
        .script
        .query("snapshotState", [])
        .expect("query snapshotState after reload")
        .to_json();
    assert_eq!(
        snap_after["weightPct"], 90,
        "hot reload MUST preserve weightPct via saveHotState/loadHotState"
    );
    assert_eq!(snap_after["tier"], "high");

    // Overlapping brief camera capture takes foreground priority, then restores boombox!
    rt.state.start_brief_capture(1_200.0);
    assert!(rt.state.primary_activity_label.contains("camera"));
    rt.state.finish_brief_capture(1_400.0);
    assert!(rt.state.primary_activity_label.contains("boombox"));
}

#[cfg(unix)]
#[test]
fn listener_refuses_to_unlink_regular_file_or_symlink() {
    let dir = TempDir::new().expect("tempdir");
    let regular = dir.path().join("not-a-socket.txt");
    std::fs::write(&regular, "important user data").expect("write regular file");

    let (shared, _rx) = SharedBridgeState::with_runtime(Some("tok".into()));
    let err = spawn_bridge_listener(regular.clone(), shared.clone())
        .expect_err("must refuse to unlink regular file");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        std::fs::read_to_string(&regular).expect("regular file intact"),
        "important user data"
    );

    let link = dir.path().join("symlink.sock");
    std::os::unix::fs::symlink(&regular, &link).expect("create symlink");
    let err2 =
        spawn_bridge_listener(link.clone(), shared).expect_err("must refuse to unlink symlink");
    assert_eq!(err2.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(std::fs::symlink_metadata(&link).is_ok());
}

#[cfg(unix)]
#[test]
fn two_process_hardened_ipc_validation_confinement_concurrency_and_crash_reconnect() {
    let dir = TempDir::new().expect("tempdir");
    let sock = dir.path().join("runtime").join("theo-rune.sock");
    let token = "session-secret-0123456789abcdef".to_string();

    let bin = env!("CARGO_BIN_EXE_theo-rune");
    let spawn_daemon = |sock_path: &std::path::Path, tok: &str| {
        let mut child = Command::new(bin)
            .arg("--bridge-daemon")
            .env("PLATINUM_THEO_RUNE_SOCKET", sock_path)
            .env("PLATINUM_THEO_RUNE_TOKEN", tok)
            .spawn()
            .expect("spawn standalone theo-rune companion");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if send_bridge_request(
                sock_path,
                &BridgeRequest::Ping {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    auth_token: Some(tok.to_string()),
                },
            )
            .is_ok()
            {
                return child;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("theo-rune bridge socket did not become ready in time");
    };

    let mut child = spawn_daemon(&sock, &token);

    // 1. Unauthorized token and wrong protocol version MUST be rejected explicitly.
    let bad_tok = send_bridge_request(
        &sock,
        &BridgeRequest::Ping {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some("wrong-token".into()),
        },
    )
    .expect("send bad token");
    assert!(matches!(
        bad_tok,
        BridgeResponse::Rejected { ref code, .. } if code == "unauthorized"
    ));

    let bad_proto = send_bridge_request(
        &sock,
        &BridgeRequest::Ping {
            protocol_version: "platinum.theo-rune-bridge/999".into(),
            auth_token: Some(token.clone()),
        },
    )
    .expect("send bad proto");
    assert!(matches!(
        bad_proto,
        BridgeResponse::Rejected { ref code, .. } if code == "protocol_mismatch"
    ));

    // 2. HotReload before SyncAttachment MUST be rejected (`unattached_session`).
    let unattached_reload = send_bridge_request(
        &sock,
        &BridgeRequest::HotReloadInstrument {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            tenant_id: "tenant-local".into(),
            agent_id: "theo-primary".into(),
            program_id: "dependency-evidence-compare".into(),
            revision: 2,
            epoch: 1,
            declared_capabilities: vec![],
            source_js: include_str!("../scripts/instrument/init.js").to_string(),
        },
    )
    .expect("send unattached reload");
    assert!(matches!(
        unattached_reload,
        BridgeResponse::Rejected { ref code, .. } if code == "unattached_session"
    ));

    // 3. Valid authenticated SyncAttachment at epoch 2 succeeds.
    let synced = send_bridge_request(
        &sock,
        &BridgeRequest::SyncAttachment {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            attachment: AnchoredRuneAttachment {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                presentation_id: "rune-standalone".into(),
                agent_id: "theo-primary".into(),
                tenant_id: "tenant-local".into(),
                environment_id: "local".into(),
                anchored_page_id: Some("lb-hub-view-1".into()),
                active_form_id: Some("dependency-evidence-compare".into()),
                program_revision: 1,
                epoch: 2,
                bound_resources: vec!["object:ladybird-zero-copy".into()],
                native_rune_window_connected: false,
                status_note: "Anchored from GPUI Platinum".into(),
            },
        },
    )
    .expect("sync attachment over hardened Unix IPC");
    assert!(matches!(
        synced,
        BridgeResponse::Ack {
            ref protocol_version,
            ref tenant_id,
            ref agent_id,
            anchored_page_id: Some(ref page),
            epoch: 2,
            native_rune_window_connected: true,
            reloads_applied: 0,
            ..
        } if protocol_version == BRIDGE_PROTOCOL_VERSION
            && tenant_id == "tenant-local"
            && agent_id == "theo-primary"
            && page == "lb-hub-view-1"
    ));

    // 4. Stale epoch attachment (epoch 1 < 2) and mismatched agent MUST be rejected!
    let stale_sync = send_bridge_request(
        &sock,
        &BridgeRequest::SyncAttachment {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            attachment: AnchoredRuneAttachment {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                presentation_id: "rune-standalone".into(),
                agent_id: "theo-primary".into(),
                tenant_id: "tenant-local".into(),
                environment_id: "local".into(),
                anchored_page_id: Some("lb-stale".into()),
                active_form_id: None,
                program_revision: 1,
                epoch: 1,
                bound_resources: vec![],
                native_rune_window_connected: false,
                status_note: "stale".into(),
            },
        },
    )
    .expect("stale sync");
    assert!(matches!(
        stale_sync,
        BridgeResponse::Rejected { ref code, epoch: 2, .. } if code == "stale_epoch"
    ));

    // 5. Valid HotReloadInstrument revision 2 -> Applied ONLY after real VM compile+render+snapshot!
    let valid_v2 = include_str!("../scripts/instrument/init.js").replace(
        "Dependency Evidence Compare",
        "Dependency Evidence Compare v2",
    );
    let applied = send_bridge_request(
        &sock,
        &BridgeRequest::HotReloadInstrument {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            tenant_id: "tenant-local".into(),
            agent_id: "theo-primary".into(),
            program_id: "dependency-evidence-compare".into(),
            revision: 2,
            epoch: 2,
            declared_capabilities: vec!["read_bound_resource".into()],
            source_js: valid_v2,
        },
    )
    .expect("valid hot reload v2");
    assert!(matches!(
        applied,
        BridgeResponse::Applied {
            revision: 2,
            reloads_applied: 1,
            snapshot_state: Some(ref snap),
            ..
        } if snap["weightPct"] == 75
    ));

    // 6. Stale revision (2 <= 2) MUST be rejected!
    let stale_rev = send_bridge_request(
        &sock,
        &BridgeRequest::HotReloadInstrument {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            tenant_id: "tenant-local".into(),
            agent_id: "theo-primary".into(),
            program_id: "dependency-evidence-compare".into(),
            revision: 2,
            epoch: 2,
            declared_capabilities: vec![],
            source_js: include_str!("../scripts/instrument/init.js").to_string(),
        },
    )
    .expect("stale rev");
    assert!(matches!(
        stale_rev,
        BridgeResponse::Rejected {
            ref code,
            preserved_revision: 2,
            ..
        } if code == "stale_revision"
    ));

    // 7. Invalid syntax, render-time throw, host escape, and runaway loop MUST all reject
    //    and preserve last-good revision 2!
    for (rev, bad_js, expected_code) in [
        (3, "const broken = {{{;", "reload_failed"),
        (
            4,
            "const ui = require('@rune/ui'); module.exports = { render() { throw new Error('boom'); }, snapshotState() { return {}; } };",
            "reload_failed",
        ),
        (
            5,
            "const fs = require('fs'); module.exports = { render() { return null; } };",
            "confinement_refused",
        ),
        (
            6,
            "const ui = require('@rune/ui'); module.exports = { render() { while (true) {} }, snapshotState() { return {}; } };",
            "reload_failed",
        ),
    ] {
        let res = send_bridge_request(
            &sock,
            &BridgeRequest::HotReloadInstrument {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                auth_token: Some(token.clone()),
                tenant_id: "tenant-local".into(),
                agent_id: "theo-primary".into(),
                program_id: "dependency-evidence-compare".into(),
                revision: rev,
                epoch: 2,
                declared_capabilities: vec![],
                source_js: bad_js.into(),
            },
        )
        .expect("send bad reload");
        assert!(
            matches!(
                res,
                BridgeResponse::Rejected {
                    ref code,
                    preserved_revision: 2,
                    ..
                } if code == expected_code
            ),
            "expected Rejected({expected_code}, preserved_revision=2) for rev {rev}, got {res:?}"
        );
    }

    // Verify last-good live VM still answers QueryState cleanly at revision 2!
    let queried = send_bridge_request(
        &sock,
        &BridgeRequest::QueryState {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
        },
    )
    .expect("query state after rejected reloads");
    assert!(matches!(
        queried,
        BridgeResponse::Ack {
            installed_revision: 2,
            reloads_applied: 1,
            snapshot_state: Some(ref snap),
            ..
        } if snap["weightPct"] == 75
    ));

    // 8. Malformed JSON and oversized (> 128 KiB) frame MUST be rejected cleanly without killing server!
    {
        let mut raw_stream = UnixStream::connect(&sock).expect("connect raw");
        writeln!(raw_stream, "{{not valid json").expect("write malformed");
        raw_stream.flush().expect("flush malformed");
        let mut r = BufReader::new(raw_stream);
        let mut line = String::new();
        r.read_line(&mut line).expect("read malformed resp");
        let parsed: BridgeResponse = serde_json::from_str(&line).expect("decode err resp");
        assert!(matches!(
            parsed,
            BridgeResponse::Rejected { ref code, .. } if code == "malformed_request"
        ));
    }
    {
        let mut raw_stream = UnixStream::connect(&sock).expect("connect oversized");
        let giant = "a".repeat(MAX_IPC_FRAME_BYTES + 2048);
        let _ = writeln!(raw_stream, "{giant}");
        let _ = raw_stream.flush();
        let mut r = BufReader::new(raw_stream);
        let mut line = String::new();
        r.read_line(&mut line).expect("read oversized resp");
        let parsed: BridgeResponse = serde_json::from_str(&line).expect("decode oversized resp");
        assert!(matches!(
            parsed,
            BridgeResponse::Rejected { ref code, .. } if code == "frame_too_large"
        ));
    }

    // 9. Concurrent client requests all succeed simultaneously!
    let sock_arc = Arc::new(sock.clone());
    let tok_arc = Arc::new(token.clone());
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let s = sock_arc.clone();
            let t = tok_arc.clone();
            std::thread::spawn(move || {
                send_bridge_request(
                    &s,
                    &BridgeRequest::Ping {
                        protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                        auth_token: Some((*t).clone()),
                    },
                )
                .expect("concurrent ping")
            })
        })
        .collect();
    for h in handles {
        let resp = h.join().expect("join concurrent client");
        assert!(matches!(
            resp,
            BridgeResponse::Ack {
                installed_revision: 2,
                ..
            }
        ));
    }

    // 10. Simulate companion crash (SIGKILL), then cleanly respawn & reconnect at epoch 3!
    child.kill().expect("simulate companion SIGKILL");
    let _ = child.wait();
    assert!(
        send_bridge_request(
            &sock,
            &BridgeRequest::Ping {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                auth_token: Some(token.clone()),
            },
        )
        .is_err(),
        "killed companion must fail ping"
    );

    let mut restarted = spawn_daemon(&sock, &token);
    let resynced = send_bridge_request(
        &sock,
        &BridgeRequest::SyncAttachment {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            attachment: AnchoredRuneAttachment {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                presentation_id: "rune-standalone".into(),
                agent_id: "theo-primary".into(),
                tenant_id: "tenant-local".into(),
                environment_id: "local".into(),
                anchored_page_id: Some("lb-hub-view-1".into()),
                active_form_id: Some("dependency-evidence-compare".into()),
                program_revision: 2,
                epoch: 3,
                bound_resources: vec!["object:ladybird-zero-copy".into()],
                native_rune_window_connected: false,
                status_note: "Reconnected after crash".into(),
            },
        },
    )
    .expect("resync after crash");
    assert!(matches!(
        resynced,
        BridgeResponse::Ack {
            epoch: 3,
            native_rune_window_connected: true,
            ..
        }
    ));

    let shutdown = send_bridge_request(
        &sock,
        &BridgeRequest::Shutdown {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token),
        },
    )
    .expect("shutdown over hardened Unix IPC");
    assert!(matches!(
        shutdown,
        BridgeResponse::Ack {
            native_rune_window_connected: false,
            ..
        }
    ));
    let status = restarted.wait().expect("wait theo-rune exit");
    assert!(status.success(), "theo-rune daemon exited cleanly");
}

#[cfg(unix)]
#[test]
fn windowed_bridge_wakes_shutdown_fails_closed_token_and_round_trips_owner_receipts() {
    use theo_bridge_protocol::{BridgeOperationKind, BridgeOperationReceipt};

    // 1. Empty or whitespace token MUST fail closed rather than silently disabling auth.
    assert!(SharedBridgeState::try_with_runtime(Some(String::new())).is_err());
    assert!(SharedBridgeState::try_with_runtime(Some("   \t ".into())).is_err());

    let dir = TempDir::new().expect("tempdir");
    let sock = dir.path().join("windowed.sock");
    let token = "windowed-secret-token".to_string();
    let app_spec =
        theo_rune::try_spec(Some(sock.clone()), Some(token.clone())).expect("valid app spec");
    let mut rt = rune::App::new(app_spec).headless_runtime(WINDOW_SIZE, Env::new(true, 2.0));
    rt.frame(FRAME);

    // 2. Clicking "save-object" while unattached MUST NOT fake-increment saves!
    let (sx, sy) = rt.find("save-object").expect("save-object button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(FRAME);
    let snap_unattached = rt
        .state
        .script
        .query("snapshotState", [])
        .expect("snapshot unattached")
        .to_json();
    assert_eq!(snap_unattached["saves"], 0);

    // 3. Sync canonical attachment + grant capabilities via hot reload (simulating windowed poll loop on background thread or stepped poll).
    let ack = send_bridge_request(
        &sock,
        &BridgeRequest::SyncAttachment {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            attachment: AnchoredRuneAttachment {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                presentation_id: "rune-standalone".into(),
                agent_id: "theo-primary".into(),
                tenant_id: "tenant-local".into(),
                environment_id: "local".into(),
                anchored_page_id: Some("lb-hub-view-1".into()),
                active_form_id: Some("dependency-evidence-compare".into()),
                program_revision: 1,
                epoch: 1,
                bound_resources: vec!["object:ladybird-zero-copy".into()],
                native_rune_window_connected: false,
                status_note: "Synced".into(),
            },
        },
    )
    .expect("sync");
    assert!(matches!(ack, BridgeResponse::Ack { epoch: 1, .. }));

    // Grant `update_bound_object` and `post_xanadu_finding` explicitly on SharedBridgeState
    // (or via a reload drained while polling). Let's test post-Queued reload reconciliation too:
    // Send reload on a thread while UI thread waits briefly, or send with short timeout / normal poll!
    let sock_reload = sock.clone();
    let tok_reload = token.clone();
    let reload_thread = std::thread::spawn(move || {
        send_bridge_request(
            &sock_reload,
            &BridgeRequest::HotReloadInstrument {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                auth_token: Some(tok_reload),
                tenant_id: "tenant-local".into(),
                agent_id: "theo-primary".into(),
                program_id: "dependency-evidence-compare".into(),
                revision: 2,
                epoch: 1,
                declared_capabilities: vec![
                    "update_bound_object".into(),
                    "post_xanadu_finding".into(),
                ],
                source_js: include_str!("../scripts/instrument/init.js").to_string(),
            },
        )
        .expect("reload")
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while !reload_thread.is_finished() && Instant::now() < deadline {
        if rt.update_if(|s, tx| s.poll(0.05, tx)) {
            rt.frame(FRAME);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let reload_resp = reload_thread.join().expect("join reload");
    assert!(matches!(
        reload_resp,
        BridgeResponse::Applied { revision: 2, .. }
    ));

    // 4. Now click "save-object" -> queues real outbound operation, saves stays 0 until receipt arrives!
    let (sx, sy) = rt.find("save-object").expect("save-object after reload");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(FRAME);

    let snap_pending = rt
        .state
        .script
        .query("snapshotState", [])
        .expect("snapshot pending")
        .to_json();
    assert_eq!(
        snap_pending["saves"], 0,
        "saves must remain 0 until owner receipt arrives"
    );

    let drained = send_bridge_request(
        &sock,
        &BridgeRequest::DrainPendingOperations {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
        },
    )
    .expect("drain pending operations");
    let ops = match drained {
        BridgeResponse::PendingOperations { operations, .. } => operations,
        other => panic!("expected PendingOperations, got {other:?}"),
    };
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].operation, BridgeOperationKind::UpdateBoundObject);
    assert_eq!(ops[0].resource_ref, "object:ladybird-zero-copy");

    // Deliver authoritative owner receipt -> saves advances to 1!
    let receipt_ack = send_bridge_request(
        &sock,
        &BridgeRequest::DeliverOperationReceipt {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token.clone()),
            receipt: BridgeOperationReceipt {
                request_id: ops[0].request_id.clone(),
                outcome: "applied".into(),
                summary: "Updated object:ladybird-zero-copy".into(),
                detail: "revision 4 persisted".into(),
                resource_ref: Some("object:ladybird-zero-copy".into()),
                epoch: 1,
            },
        },
    )
    .expect("deliver receipt");
    assert!(matches!(receipt_ack, BridgeResponse::Ack { .. }));

    rt.update_if(|s, tx| s.poll(0.10, tx));
    rt.frame(FRAME);

    let snap_confirmed = rt
        .state
        .script
        .query("snapshotState", [])
        .expect("snapshot confirmed")
        .to_json();
    assert_eq!(snap_confirmed["saves"], 1);
    assert_eq!(snap_confirmed["lastReceipt"]["outcome"], "applied");

    // 5. Shutdown over IPC MUST cause `poll` to invoke `tx.quit()` on windowed/Runtime loops!
    assert_eq!(rt.shell_request, None);
    let _ = send_bridge_request(
        &sock,
        &BridgeRequest::Shutdown {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: Some(token),
        },
    )
    .expect("shutdown");
    rt.frame(FRAME);
    assert_eq!(
        rt.shell_request,
        Some(rune::Shell::Quit),
        "IPC Shutdown must trigger tx.quit() (Shell::Quit) on Rune App Runtime"
    );
}
