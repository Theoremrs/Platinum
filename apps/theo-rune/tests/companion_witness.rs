//! Standalone native Rune Theo companion witness:
//! 1. Drives real `rune::Runtime<TheoCompanion>` + `crates/theo` face grains +
//!    overlapping `boombox`/`camera` presence arbitration + live `rune-psychoscript`
//!    `@rune/ui` interactive controls + hot reload preserving `saveHotState`/`loadHotState`.
//! 2. Spawns the real compiled `theo-rune` binary over a live Unix-domain socket
//!    (`platinum.theo-rune-bridge/1`) and proves real two-process attachment sync +
//!    hot-reload IPC acknowledgement + clean shutdown.

use std::process::Command;
use std::time::{Duration, Instant};

use rune::{Env, Runtime};
use rune_psychoscript::Sources;
use tempfile::TempDir;
use theo_rune::bridge::{
    AnchoredRuneAttachment, BRIDGE_PROTOCOL_VERSION, BridgeRequest, BridgeResponse,
    send_bridge_request,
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
    rt.update_if(|s, tx| s.poll(0.05, tx));
    rt.frame(FRAME);

    // Authentic crates/theo face renders > 100 grains on the superellipse plate.
    assert!(
        rt.state.face_frame.drawn_grains() > 100,
        "expected Theo face grains rendered via crates/theo"
    );
    assert!(
        rt.state.primary_activity_label.contains("boombox"),
        "expected ongoing boombox activity"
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
fn two_process_platinum_theo_rune_bridge_unix_socket_ipc() {
    let dir = TempDir::new().expect("tempdir");
    let sock = dir.path().join("theo-rune.sock");

    let bin = env!("CARGO_BIN_EXE_theo-rune");
    let mut child = Command::new(bin)
        .arg("--bridge-daemon")
        .env("PLATINUM_THEO_RUNE_SOCKET", &sock)
        .spawn()
        .expect("spawn standalone theo-rune companion");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(sock.exists(), "theo-rune bridge socket did not appear");

    let synced = send_bridge_request(
        &sock,
        &BridgeRequest::SyncAttachment {
            attachment: AnchoredRuneAttachment {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                presentation_id: "rune-standalone".into(),
                agent_id: "theo-primary".into(),
                tenant_id: "tenant-local".into(),
                environment_id: "local".into(),
                anchored_page_id: Some("lb-hub-view-1".into()),
                active_form_id: Some("dependency-evidence-compare".into()),
                bound_resources: vec!["object:ladybird-zero-copy".into()],
                native_rune_window_connected: true,
                status_note: "Anchored from GPUI Platinum".into(),
            },
        },
    )
    .expect("sync attachment over Unix IPC");
    assert!(matches!(
        synced,
        BridgeResponse::Ack {
            ref protocol_version,
            ref agent_id,
            anchored_page_id: Some(ref page),
            native_rune_window_connected: true,
            ..
        } if protocol_version == BRIDGE_PROTOCOL_VERSION
            && agent_id == "theo-primary"
            && page == "lb-hub-view-1"
    ));

    let reloaded = send_bridge_request(
        &sock,
        &BridgeRequest::HotReloadInstrument {
            source_js: include_str!("../scripts/instrument/init.js").to_string(),
        },
    )
    .expect("hot reload over Unix IPC");
    assert!(matches!(
        reloaded,
        BridgeResponse::Ack {
            reloads_applied: 1,
            ..
        }
    ));

    let shutdown =
        send_bridge_request(&sock, &BridgeRequest::Shutdown).expect("shutdown over Unix IPC");
    assert!(matches!(
        shutdown,
        BridgeResponse::Ack {
            native_rune_window_connected: false,
            ..
        }
    ));
    let status = child.wait().expect("wait theo-rune exit");
    assert!(status.success(), "theo-rune daemon exited cleanly");
}
