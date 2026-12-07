//! Executable ATDD tests for Slice B (`PTL-AT-07`, `PTL-AT-08`, `PTL-AT-09`, `PTL-AT-10`):
//! - Newly authored functional form absent from shipped Rust enum (`dependency-evidence-compare`)
//! - Hot replacement preserving hot state, exact source/revision persistence, Luau legacy preservation, deterministic replay
//! - Sandbox rejections (malformed, runaway loop, forbidden host escape, capability denial, stale epoch callback) preserving last-good form
//! - Overlapping `boombox` audio + brief `camera` capture arbitration returning to still-running audio without faking unavailable hardware.

use std::collections::{BTreeMap, BTreeSet};

use platinum_core::identity::{AgentId, ProgramId, ProgramRevision};
use platinum_core::ids::{EnvironmentId, ResourceRef, TenantId};
use platinum_core::theo_presence::{
    AuthoredFormCatalog, ExecutionBudget, FormControlValue, FormRuntimeKind, ProgramCapability,
};
use platinum_theo::runtime::{
    AuthoredOperationRequest, CallbackEnvelope, FormRuntimeError, HostCommand,
    ProgrammableFormHost, ReplayEvent,
};
use platinum_theo::session::{
    DEPENDENCY_EVIDENCE_COMPARE_JS, HardwareCapabilityStatus, TheoParticipantSession,
};
use tempfile::TempDir;

#[test]
fn ptl_at_07_and_08_newly_authored_form_hot_replace_luau_preservation_and_replay() {
    let dir = TempDir::new().expect("tempdir");
    let catalog = AuthoredFormCatalog::open(dir.path()).expect("catalog");
    let mut host = ProgrammableFormHost::new(catalog, ExecutionBudget::default());

    let form_id = ProgramId::new("dependency-evidence-compare");

    // Preserve a legacy PR #28 Luau revision first -> never destroyed when new JS revisions arrive.
    let luau_rev = host
        .preserve_legacy_luau(
            form_id.clone(),
            "travis",
            "Legacy Luau prototype from PR #28",
            "local theo = require('@theo/host')\ntheo.perform('nod')\n",
            "Preserved read-only for explicit PsychoScript/JS migration",
            1_000,
        )
        .expect("preserve legacy luau");
    assert_eq!(luau_rev, ProgramRevision(1));

    let caps = BTreeSet::from([
        ProgramCapability::ReadBoundResource,
        ProgramCapability::UpdateBoundObject,
        ProgramCapability::PostXanaduFinding,
        ProgramCapability::RequestResponsibility,
        ProgramCapability::ReadSignal,
    ]);
    let bound = vec![ResourceRef::new("object:dep-ladybird-2026")];

    // Load newly authored functional form at runtime (no app rebuild!).
    let proj_v2 = host
        .author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Initial Dependency Evidence Compare instrument",
            DEPENDENCY_EVIDENCE_COMPARE_JS,
            caps.clone(),
            bound.clone(),
            2_000,
        )
        .expect("load authored form");
    assert_eq!(proj_v2.revision, ProgramRevision(2));
    assert_eq!(proj_v2.title, "Dependency Evidence Compare");
    assert!(proj_v2.controls.len() >= 5);

    // User manipulates controls: adjust slider, edit note, trigger owner update.
    let (proj_after_slider, _) = host
        .dispatch_control(CallbackEnvelope {
            program_id: form_id.clone(),
            revision: proj_v2.revision,
            runtime_id: proj_v2.runtime_id.clone(),
            epoch: proj_v2.epoch,
            control_id: "confidence_weight".into(),
            value: FormControlValue::Number(0.95),
            at_ms: 2_100.0,
        })
        .expect("slider update");
    assert_eq!(proj_after_slider.hot_state["confidence_weight"], 0.95);

    let (proj_after_note, _) = host
        .dispatch_control(CallbackEnvelope {
            program_id: form_id.clone(),
            revision: proj_v2.revision,
            runtime_id: proj_v2.runtime_id.clone(),
            epoch: proj_v2.epoch,
            control_id: "evidence_note".into(),
            value: FormControlValue::Text(
                "Confirmed Ladybird 2026.49.1 IOSurface top-down BGRA + SIGKILL recovery".into(),
            ),
            at_ms: 2_200.0,
        })
        .expect("note edit");

    let (_, cmds) = host
        .dispatch_control(CallbackEnvelope {
            program_id: form_id.clone(),
            revision: proj_after_note.revision,
            runtime_id: proj_after_note.runtime_id.clone(),
            epoch: proj_after_note.epoch,
            control_id: "save_note".into(),
            value: FormControlValue::Trigger,
            at_ms: 2_300.0,
        })
        .expect("trigger owner update");
    assert!(cmds.iter().any(|c| matches!(
        c,
        HostCommand::InvokeOwner(AuthoredOperationRequest::UpdateBoundObject {
            resource_ref,
            body,
            ..
        }) if resource_ref.as_str() == "object:dep-ladybird-2026"
            && body.contains("SIGKILL recovery")
    )));

    // Deterministic replay capture round-trips through JSON with identical trace!
    let events = vec![
        ReplayEvent::Control {
            control_id: "confidence_weight".into(),
            value: FormControlValue::Number(0.95),
            at_ms: 2_100.0,
        },
        ReplayEvent::Control {
            control_id: "evidence_note".into(),
            value: FormControlValue::Text("Replay verified note".into()),
            at_ms: 2_200.0,
        },
        ReplayEvent::Control {
            control_id: "save_note".into(),
            value: FormControlValue::Trigger,
            at_ms: 2_300.0,
        },
        ReplayEvent::Tick {
            at_ms: 2_316.0,
            signals: BTreeMap::from([("theo.form".into(), 1.0)]),
        },
    ];
    let capture = host
        .build_replay_capture(&form_id, 42, 2_000.0, events)
        .expect("capture");
    let trace_before = ProgrammableFormHost::replay(&capture).expect("replay before json");
    let json = serde_json::to_string(&capture).expect("serialize capture");
    let round_tripped = serde_json::from_str(&json).expect("deserialize capture");
    let trace_after = ProgrammableFormHost::replay(&round_tripped).expect("replay after json");
    assert_eq!(trace_before, trace_after);

    // Hot-revise the form to v3 (updated subtitle) -> MUST preserve hot state (0.95 & edited note)!
    let v3_source = DEPENDENCY_EVIDENCE_COMPARE_JS.replace(
        "Compare captured passages and revise shared evidence note",
        "v3 hot-revised comparison instrument",
    );
    let proj_v3 = host
        .author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Hot-revised subtitle v3",
            v3_source,
            caps,
            bound,
            3_000,
        )
        .expect("hot revise v3");
    assert_eq!(proj_v3.revision, ProgramRevision(3));
    assert_eq!(proj_v3.subtitle, "v3 hot-revised comparison instrument");
    assert_eq!(proj_v3.hot_state["confidence_weight"], 0.95);
    assert_eq!(
        proj_v3.hot_state["evidence_note"],
        "Confirmed Ladybird 2026.49.1 IOSurface top-down BGRA + SIGKILL recovery"
    );

    // Stale callback from v2 MUST be dropped after hot replacement to v3!
    let stale_err = host
        .dispatch_control(CallbackEnvelope {
            program_id: form_id.clone(),
            revision: proj_v2.revision,
            runtime_id: proj_v2.runtime_id,
            epoch: proj_v2.epoch,
            control_id: "confidence_weight".into(),
            value: FormControlValue::Number(0.1),
            at_ms: 3_100.0,
        })
        .expect_err("stale v2 callback must be dropped");
    assert!(matches!(stale_err, FormRuntimeError::StaleCallback { .. }));
    assert_eq!(
        host.projection(&form_id).unwrap().hot_state["confidence_weight"],
        0.95
    );

    // Reopen catalog from disk: exact sources + legacy Luau revision 1 all preserved!
    let reloaded = AuthoredFormCatalog::open(dir.path()).expect("reopen catalog");
    assert_eq!(reloaded.revisions(&form_id).len(), 3);
    assert_eq!(
        reloaded.revisions(&form_id)[0].runtime_kind,
        FormRuntimeKind::LuauLegacy
    );
    assert_eq!(
        reloaded.active_revision(&form_id).unwrap().revision,
        ProgramRevision(3)
    );
}

#[test]
fn ptl_at_09_malformed_runaway_and_unauthorized_updates_preserve_last_good_form() {
    let mut host = ProgrammableFormHost::new(
        AuthoredFormCatalog::in_memory(),
        ExecutionBudget {
            max_steps: 10_000,
            max_host_commands: 2,
            ..ExecutionBudget::default()
        },
    );
    let form_id = ProgramId::new("safe-compare");
    let caps = BTreeSet::from([
        ProgramCapability::ReadBoundResource,
        ProgramCapability::UpdateBoundObject,
        ProgramCapability::PostXanaduFinding,
        ProgramCapability::RequestResponsibility,
        ProgramCapability::ReadSignal,
    ]);

    let good = host
        .author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Good rev 1",
            DEPENDENCY_EVIDENCE_COMPARE_JS,
            caps.clone(),
            vec![ResourceRef::new("object:1")],
            100,
        )
        .expect("rev 1");
    assert_eq!(good.revision, ProgramRevision(1));

    // 1. Malformed syntax -> rejected, rev 1 remains active.
    assert!(matches!(
        host.author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Malformed",
            "export default defineForm({ broken json",
            caps.clone(),
            vec![],
            200,
        ),
        Err(FormRuntimeError::SyntaxError(_))
    ));
    assert_eq!(
        host.projection(&form_id).unwrap().revision,
        ProgramRevision(1)
    );

    // 2. Runaway infinite loop -> halted at budget, rev 1 remains active.
    assert!(matches!(
        host.author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Runaway",
            "while (true) {} export default defineForm({\"title\":\"x\"});",
            caps.clone(),
            vec![],
            300,
        ),
        Err(FormRuntimeError::BudgetExceeded(_))
    ));
    assert_eq!(
        host.projection(&form_id).unwrap().revision,
        ProgramRevision(1)
    );

    // 3. Host filesystem/credential escape -> security violation, rev 1 remains active.
    assert!(matches!(
        host.author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Escape",
            "const s = process.env.API_KEY; export default defineForm({\"title\":\"x\"});",
            caps,
            vec![],
            400,
        ),
        Err(FormRuntimeError::SecurityViolation(_))
    ));
    assert_eq!(
        host.projection(&form_id).unwrap().revision,
        ProgramRevision(1)
    );

    // 4. Ungranted capability -> denied, rev 1 remains active.
    assert!(matches!(
        host.author_or_revise(
            form_id.clone(),
            FormRuntimeKind::PsychoScriptJs,
            "theo",
            "Unauthorized cap",
            DEPENDENCY_EVIDENCE_COMPARE_JS,
            BTreeSet::from([ProgramCapability::ReadBoundResource]), // missing UpdateBoundObject
            vec![],
            500,
        ),
        Err(FormRuntimeError::CapabilityDenied(_))
    ));
    assert_eq!(
        host.projection(&form_id).unwrap().revision,
        ProgramRevision(1)
    );
}

#[test]
fn ptl_at_10_overlapping_boombox_and_brief_capture_returns_to_audio_and_never_fakes_hardware() {
    let mut session = TheoParticipantSession::new(
        TenantId::new("tenant-1"),
        AgentId::new("theo-primary"),
        EnvironmentId::new("local"),
        AuthoredFormCatalog::in_memory(),
        1_000.0,
        7,
    );

    // 1. Start unmetered audio playback -> boombox active, NO fabricated amplitude signal!
    session.start_audio_boombox(
        "Ambient Research Stream",
        None,
        HardwareCapabilityStatus::Unmetered {
            reason: "No hardware level meter".into(),
        },
        1_000.0,
    );
    assert_eq!(
        session.primary_activity(),
        Some(("audio.playback".into(), "boombox".into()))
    );
    assert_eq!(session.signals.read("audio.level", 1_050.0), None);

    // 2. Unavailable camera capture MUST refuse honestly and never fake capture success.
    let cap_err = session.trigger_brief_capture(
        HardwareCapabilityStatus::Unavailable {
            reason: "Camera not granted".into(),
        },
        1_100.0,
    );
    assert!(cap_err.is_err());
    assert!(!session.capture.active);
    // Audio keeps playing undisturbed!
    assert!(session.audio.active);
    assert_eq!(
        session.primary_activity(),
        Some(("audio.playback".into(), "boombox".into()))
    );

    // 3. Available brief capture temporarily takes priority while audio keeps running,
    //    then automatically returns to boombox when capture finishes!
    session
        .trigger_brief_capture(HardwareCapabilityStatus::Available, 1_200.0)
        .expect("available capture");
    assert!(session.capture.active);
    assert!(session.audio.active);
    assert_eq!(
        session.primary_activity(),
        Some(("capture.brief".into(), "camera".into()))
    );

    session.finish_brief_capture("Captured dependency frame");
    assert!(!session.capture.active);
    assert!(session.audio.active);
    assert_eq!(
        session.primary_activity(),
        Some(("audio.playback".into(), "boombox".into()))
    );

    // 4. Hiding Theo does NOT stop ongoing audio playback.
    session.companion.hide();
    assert!(session.audio.active);
    assert_eq!(
        session.primary_activity(),
        Some(("audio.playback".into(), "boombox".into()))
    );
}
