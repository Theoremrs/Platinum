//! Design recipes in the appearance owner (SPEC-THEOREM-DESIGN-LAB-1.0).
//!
//! Filesystem oracles for DL-AT-01 (legacy migration), DL-AT-13 (scoped preview never
//! activates), DL-AT-14 (failures keep last-good, no false receipts), DL-AT-16 (portable
//! bundle round trip, store half) and PL-008 (authority and stale base on activation).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use platinum_core::appearance::{
    APPEARANCE_SCHEMA_VERSION, AppearanceMode, AppearanceStore, DESIGN_LIBRARY_FILE, DensityTier,
};
use platinum_core::design::dl::graph::ParamValue;
use platinum_core::design::dl::{self, Recipe};
use platinum_core::design::{
    ActivationAction, ActivationAuthority, DesignRefusal, DesignSource, PreviewScope,
};
use serde_json::{Value, json};

fn user() -> ActivationAuthority {
    ActivationAuthority::user("design-lab.activate")
}

/// The Calm recipe with a different accent, so two revisions paint differently.
fn accent(hex: &str) -> Recipe {
    let mut recipe = Recipe::calm();
    recipe
        .graph
        .get_mut("palette")
        .expect("calm has a palette node")
        .params
        .insert("accent".into(), ParamValue::text(hex));
    recipe
}

fn broken() -> Recipe {
    let mut recipe = Recipe::calm();
    recipe
        .graph
        .get_mut("surface.shape")
        .expect("calm has a surface shape")
        .params
        .insert("radius".into(), ParamValue::px(f64::NAN));
    recipe
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("file exists")).expect("valid json")
}

#[test]
fn dl_at_01_legacy_v2_config_migrates_without_loss() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let legacy = json!({
        "schema_version": 2,
        "mode": "light",
        "theme_name": "Platinum Paper",
        "font_family": "Inter",
        "font_size_px": 15.0,
        "mono_font_family": "JetBrains Mono",
        "mono_font_size_px": 12.0,
        "terminal_font_family": "Menlo",
        "terminal_font_size_px": 13.0,
        "density": "compact",
        "reduced_motion": true,
        "semantic_overrides": { "action_accent": "#7B3A2C", "focus": "#224488" },
        "preserved_web_payload": { "colors.sidebar-glow": "#123456", "fonts": { "ui": "x" } }
    });
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();

    let store = AppearanceStore::open(&path);
    assert!(store.quarantined().is_none());
    let cfg = store.committed();
    assert_eq!(cfg.schema_version, APPEARANCE_SCHEMA_VERSION);
    assert_eq!(cfg.mode, AppearanceMode::Light);
    assert_eq!(cfg.font_family, "Inter");
    assert_eq!(cfg.density, DensityTier::Compact);
    assert!(cfg.reduced_motion);
    assert_eq!(
        cfg.semantic_overrides.action_accent.as_deref(),
        Some("#7B3A2C")
    );
    assert_eq!(cfg.semantic_overrides.focus.as_deref(), Some("#224488"));
    assert_eq!(cfg.preserved_web_payload["colors.sidebar-glow"], "#123456");
    assert!(cfg.design.is_empty());
    assert!(
        store.effective_design().is_none(),
        "no design until one is activated"
    );

    // Save and reopen: everything retained, schema now current.
    let mut store = store;
    let next = store.committed().clone();
    store.commit(next).unwrap();
    let reopened = AppearanceStore::open(&path);
    let before = store.committed();
    let after = reopened.committed();
    assert_eq!(after.schema_version, 3);
    assert_eq!(after.semantic_overrides, before.semantic_overrides);
    assert_eq!(after.preserved_web_payload, before.preserved_web_payload);
    assert_eq!(after.density, before.density);
    assert_eq!(after.font_size_px, before.font_size_px);
    assert_eq!(read_json(&path)["schema_version"], 3);
    assert!(
        read_json(&path).get("design").is_none(),
        "an empty selection is not written"
    );
}

#[test]
fn dl_at_13_staging_is_scoped_and_never_activates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let mut store = AppearanceStore::open(&path);
    store.commit(store.committed().clone()).unwrap();
    let disk_before = fs::read(&path).unwrap();
    let palette_before = store.resolved_palette(true);

    // Specimen scope: the workbench is untouched.
    let staged = store
        .stage_design("Draft", accent("#2c5d7b"), PreviewScope::Specimen)
        .unwrap();
    assert_eq!(staged.scope, PreviewScope::Specimen);
    assert!(store.effective_design().is_none());
    assert_eq!(store.resolved_palette(true), palette_before);
    assert!(!store.is_previewing());

    // Workbench scope is opt-in and changes appearance only.
    store
        .stage_design("Draft", accent("#2c5d7b"), PreviewScope::Workbench)
        .unwrap();
    let shown = store
        .effective_design()
        .expect("workbench preview shows the candidate");
    assert_eq!(shown.source, DesignSource::Candidate);
    assert_ne!(store.resolved_palette(true), palette_before);
    assert_eq!(
        fs::read(&path).unwrap(),
        disk_before,
        "preview writes nothing"
    );
    assert!(store.design_receipts().is_empty());

    // Cancel returns the exact committed palette.
    store.cancel_design_preview();
    assert!(store.design_candidate().is_none());
    assert_eq!(store.resolved_palette(true), palette_before);
    assert_eq!(store.resolved_palette(false), {
        let fresh = AppearanceStore::open(&path);
        fresh.resolved_palette(false)
    });

    // Restart does not activate a draft.
    store
        .stage_design("Draft", accent("#2c5d7b"), PreviewScope::Workbench)
        .unwrap();
    let restarted = AppearanceStore::open(&path);
    assert!(restarted.effective_design().is_none());
    assert!(restarted.design_candidate().is_none());
    assert_eq!(fs::read(&path).unwrap(), disk_before);
}

#[test]
fn pl_008_activation_needs_authority_and_a_fresh_base() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let mut store = AppearanceStore::open(&path);

    let a = store.publish_design("Calm", Recipe::calm(), None).unwrap();
    assert!(
        store.design_selection().active.is_none(),
        "publish never activates"
    );
    assert!(
        dir.path().join(DESIGN_LIBRARY_FILE).exists(),
        "the revision is durable"
    );

    let refused = store.activate_design(
        &a.id,
        None,
        ActivationAuthority::Agent {
            agent: "theo".into(),
            grant: None,
        },
    );
    assert!(matches!(refused, Err(DesignRefusal::Unauthorized(_))));
    let stale = store.activate_design(&a.id, Some("dl1-sha256:not-active"), user());
    assert!(matches!(stale, Err(DesignRefusal::StaleBase { .. })));
    assert!(store.design_receipts().is_empty());
    assert!(store.effective_design().is_none());

    let receipt = store.activate_design(&a.id, None, user()).unwrap();
    assert_eq!(receipt.sequence, 1);
    assert_eq!(receipt.action, ActivationAction::Activate);
    assert_eq!(receipt.base, None);
    assert_eq!(receipt.program_id.as_deref(), Some(a.program_id.as_str()));
    assert_eq!(
        store.effective_design().map(|d| d.revision.clone()),
        Some(Some(a.id.clone()))
    );

    // An agent with an explicit grant can activate on the current base.
    let b = store
        .publish_design("Harbor", accent("#2c5d7b"), Some(a.id.clone()))
        .unwrap();
    let granted = store
        .activate_design(
            &b.id,
            Some(&a.id),
            ActivationAuthority::Agent {
                agent: "theo".into(),
                grant: Some("grant-42".into()),
            },
        )
        .unwrap();
    assert_eq!(granted.sequence, 2);
    assert_eq!(granted.base.as_deref(), Some(a.id.as_str()));
    assert_eq!(
        store.design_selection().last_good.as_deref(),
        Some(a.id.as_str())
    );

    // The receipts are independently readable from the durable file.
    let on_disk = read_json(&path);
    let receipts = on_disk["design"]["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[1]["revision"], json!(b.id));
    assert_eq!(receipts[1]["authority"]["grant"], "grant-42");
    // An ordinary appearance commit cannot change the design selection behind the
    // activation path.
    let mut forged = store.committed().clone();
    forged.design.active = Some(a.id.clone());
    forged.design.receipts.clear();
    store.commit(forged).unwrap();
    assert_eq!(
        store.design_selection().active.as_deref(),
        Some(b.id.as_str())
    );
    assert_eq!(store.design_receipts().len(), 2);

    let reopened = AppearanceStore::open(&path);
    assert_eq!(
        reopened.design_selection().active.as_deref(),
        Some(b.id.as_str())
    );
    assert_eq!(
        reopened.effective_design().map(|d| d.source.clone()),
        Some(DesignSource::Active)
    );
}

#[test]
fn dl_at_14_failures_keep_last_good_and_write_no_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let mut store = AppearanceStore::open(&path);
    let a = store.publish_design("Calm", Recipe::calm(), None).unwrap();
    store.activate_design(&a.id, None, user()).unwrap();
    let palette_a = store.resolved_palette(false);

    // Compile failure: refused before staging, the previous candidate is kept.
    store
        .stage_design("Good", accent("#2c5d7b"), PreviewScope::Workbench)
        .unwrap();
    let staged_palette = store.resolved_palette(false);
    assert!(matches!(
        store.stage_design("Bad", broken(), PreviewScope::Workbench),
        Err(DesignRefusal::Invalid(_))
    ));
    assert_eq!(store.design_candidate().unwrap().design.name, "Good");
    assert_eq!(store.resolved_palette(false), staged_palette);
    assert!(matches!(
        store.publish_design("Bad", broken(), None),
        Err(DesignRefusal::Invalid(_))
    ));
    store.cancel_design_preview();

    // Failed durable write: the selection and receipts stay as they were.
    let b = store
        .publish_design("Harbor", accent("#2c5d7b"), None)
        .unwrap();
    let saved = path.with_extension("json.saved");
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("occupied"), b"x").unwrap();
    let failed = store.activate_design(&b.id, Some(&a.id), user());
    assert!(matches!(failed, Err(DesignRefusal::Io(_))), "{failed:?}");
    assert_eq!(
        store.design_selection().active.as_deref(),
        Some(a.id.as_str())
    );
    assert_eq!(store.design_receipts().len(), 1);
    assert_eq!(store.resolved_palette(false), palette_a);
    fs::remove_dir_all(&path).unwrap();
    fs::rename(&saved, &path).unwrap();

    // Invalid imported graph: refused, library unchanged.
    let library_before = store.design_library().clone();
    let bundle = store.export_design(&a.id).unwrap();
    let tampered =
        String::from_utf8(bundle)
            .unwrap()
            .replacen("continuous_rect", "continuous_recx", 1);
    assert!(matches!(
        store.import_design(tampered.as_bytes(), None),
        Err(DesignRefusal::Import(_))
    ));
    assert_eq!(store.design_library(), &library_before);

    // A revision that stops resolving at load falls back to last-good, and the
    // protected restore still works.
    store.activate_design(&b.id, Some(&a.id), user()).unwrap();
    let library_path = dir.path().join(DESIGN_LIBRARY_FILE);
    let mut library = read_json(&library_path);
    library["revisions"][&b.id]["recipe"]["seed"] = json!("7");
    fs::write(&library_path, serde_json::to_vec(&library).unwrap()).unwrap();

    let mut reopened = AppearanceStore::open(&path);
    let recovery = reopened.design_recovery().expect("B no longer verifies");
    assert_eq!(recovery.failed, b.id);
    assert_eq!(recovery.showing.as_deref(), Some(a.id.as_str()));
    let shown = reopened.effective_design().unwrap();
    assert_eq!(shown.source, DesignSource::LastGood);
    assert_eq!(reopened.resolved_palette(false), palette_a);
    assert_eq!(
        reopened.design_selection().active.as_deref(),
        Some(b.id.as_str()),
        "recovery does not rewrite the durable selection by itself"
    );
    let restored = reopened
        .restore_design(
            Some(&a.id),
            Some(&b.id),
            ActivationAuthority::user("settings.design.restore"),
        )
        .unwrap();
    assert_eq!(restored.action, ActivationAction::Restore);
    assert!(reopened.design_recovery().is_none());
    assert_eq!(
        reopened.design_selection().last_good.as_deref(),
        Some(a.id.as_str()),
        "a failed revision never becomes last-good"
    );
}

#[test]
fn dl_at_16_bundle_round_trip_keeps_pins_patterns_and_opaque_data() {
    let mut store = AppearanceStore::new_in_memory();
    let pattern = dl::pattern::starter("related-corners").expect("starter pattern");
    let pattern_id = store.save_pattern(pattern.clone()).unwrap();
    let (recipe, _) = dl::pattern::apply_patterns(
        &Recipe::calm(),
        &[(&pattern, Default::default())],
        &dl::Limits::default(),
    )
    .unwrap();
    let pinned = recipe
        .apply(
            &dl::recipe::Edit::Pin {
                scope: dl::recipe::Scope::Global,
                role: dl::palette::ColorRole::IconFolder,
                pin: Some(dl::palette::Pin::both("#3366aa")),
            },
            &dl::Limits::default(),
        )
        .unwrap();
    let rev = store.publish_design("Corners", pinned, None).unwrap();
    let bundle = store.export_design(&rev.id).unwrap();
    let parsed: Value = serde_json::from_slice(&bundle).unwrap();
    assert_eq!(parsed["patterns"].as_array().unwrap().len(), 1);

    // Add an operator this version does not know, re-sign, import elsewhere.
    let mut json = parsed;
    json["recipe"]["graph"]["future"] = json!({"op": "shape.blob", "version": 3, "params": {}});
    let obj = json.as_object_mut().unwrap();
    obj.remove("content_id");
    let id = dl::canonical::content_id(&json!({
        "schema": obj["schema"],
        "recipe": obj["recipe"],
        "patterns": obj["patterns"],
        "requires": obj["requires"],
    }))
    .unwrap();
    obj.insert("content_id".into(), Value::String(id));
    let signed = dl::canonical::canonical_bytes(&json).unwrap();

    let mut other = AppearanceStore::new_in_memory();
    other.set_design_environment(BTreeSet::new(), false);
    let (imported, report) = other.import_design(&signed, Some("Corners")).unwrap();
    assert_eq!(report.unsupported.len(), 1, "{:?}", report.unsupported);
    assert!(
        other.design_selection().active.is_none(),
        "import never activates"
    );
    assert!(other.design_library().patterns.contains_key(&pattern_id));
    assert_eq!(imported.recipe.pins, rev.recipe.pins);

    // Export again: the opaque operator is written back, not executed.
    let again: Value = serde_json::from_slice(&other.export_design(&imported.id).unwrap()).unwrap();
    assert_eq!(again["recipe"]["graph"]["future"]["op"], "shape.blob");
}

// ---- Closeout step 3: a shared scope's authorized design, applied by this store ----

use platinum_core::design::AuthorizedDesign;
use platinum_core::design::dl::graph::Node;
use platinum_core::design::dl::recipe::{Edit, Slot};

/// Calm with glass on the composer, which the input inherits.
fn glass_composer(name: &str) -> Recipe {
    let limits = dl::Limits::default();
    let mut recipe = Recipe::calm()
        .apply(
            &Edit::AddNode {
                node: "glass".into(),
                value: Node::new("material.glass").with("tint", ParamValue::text("panel")),
            },
            &limits,
        )
        .unwrap()
        .apply(
            &Edit::Bind {
                role: dl::Role::Composer,
                slot: Slot::Material,
                node: Some("glass".into()),
            },
            &limits,
        )
        .unwrap();
    recipe.name = name.into();
    recipe
}

fn authorized(recipe: Recipe) -> AuthorizedDesign {
    AuthorizedDesign {
        scope: "workbench".into(),
        revision_id: "service-revision-1".into(),
        program_id: recipe.program_id().unwrap(),
        receipt_id: "service-receipt-1".into(),
        approved_by: "user:travis".into(),
        recipe,
    }
}

#[test]
fn step_3_an_authorized_design_previews_then_commits_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let mut store = AppearanceStore::open(&path);
    let desired = authorized(glass_composer("Shared glass"));

    // Desired and effective differ before anything is applied; this host has no backdrop, so
    // the composer and the input it feeds would be drawn as frost.
    let before = store.desired_vs_effective(&desired).unwrap();
    assert!(!before.applied);
    assert_eq!(before.effective_program, None, "the built-in theme path");
    let projected: Vec<_> = before
        .projected
        .iter()
        .map(|p| (p.role, p.requested, p.effective))
        .collect();
    assert_eq!(
        projected,
        [
            (dl::Role::Composer, "glass", "frost"),
            (dl::Role::Input, "glass", "frost")
        ]
    );

    // Preview: the workbench paints the program, nothing is saved or active.
    store.stage_authorized(&desired).unwrap();
    let shown = store.effective_design().expect("the preview paints");
    assert_eq!(shown.source, DesignSource::Candidate);
    assert_eq!(shown.resolved.program_id, desired.program_id);
    assert_eq!(store.design_selection().active, None);
    assert!(store.design_receipts().is_empty());
    assert!(!path.exists(), "a preview writes nothing");

    // Commit and read back.
    let applied = store.apply_authorized(&desired, None).unwrap();
    assert!(applied.read_back_as_written, "{:?}", applied.readback);
    assert!(applied.readback.persisted);
    assert_eq!(
        applied.readback.active.as_deref(),
        Some(applied.revision.as_str())
    );
    assert_eq!(
        applied.readback.program_id.as_deref(),
        Some(desired.program_id.as_str())
    );
    assert_eq!(applied.local.authority, desired.authority());
    assert_eq!(applied.local.action, ActivationAction::Activate);
    assert_eq!(
        (
            applied.service_revision.as_str(),
            applied.service_receipt.as_str()
        ),
        ("service-revision-1", "service-receipt-1")
    );
    assert_eq!(applied.projected.len(), 2, "{:?}", applied.projected);
    assert!(store.design_candidate().is_none(), "the preview ended");
    assert_eq!(
        store.effective_design().unwrap().source,
        DesignSource::Active
    );
    assert!(store.desired_vs_effective(&desired).unwrap().applied);

    // The stored file names the service's receipt and approver, and no credential.
    let stored = read_json(&path);
    let receipt = &stored["design"]["receipts"][0];
    assert_eq!(
        receipt["authority"],
        json!({
            "kind": "service", "scope": "workbench",
            "receipt": "service-receipt-1", "approved_by": "user:travis",
        })
    );

    // Another store opened on the same files paints the same program.
    let reopened = AppearanceStore::open(&path);
    assert_eq!(
        reopened.design_selection().active.as_deref(),
        Some(applied.revision.as_str())
    );
    assert_eq!(
        reopened.committed_design().unwrap().resolved.program_id,
        desired.program_id
    );
    assert_eq!(
        reopened.design_receipts(),
        std::slice::from_ref(&applied.local)
    );
}

#[test]
fn step_3_a_different_program_a_missing_approver_or_a_stale_base_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let mut store = AppearanceStore::open(&path);
    let library = path.with_file_name(DESIGN_LIBRARY_FILE);

    // The program read back is not the one the scope selected.
    let mut swapped = authorized(glass_composer("Shared glass"));
    swapped.program_id = accent("#ff0000").program_id().unwrap();
    for refusal in [
        store.stage_authorized(&swapped).map(|_| ()).unwrap_err(),
        store
            .apply_authorized(&swapped, None)
            .map(|_| ())
            .unwrap_err(),
    ] {
        assert!(matches!(refusal, DesignRefusal::Invalid(_)), "{refusal:?}");
    }
    let mut anonymous = authorized(glass_composer("Shared glass"));
    anonymous.approved_by = " ".into();
    assert!(matches!(
        store.apply_authorized(&anonymous, None),
        Err(DesignRefusal::Unauthorized(_))
    ));
    assert!(store.design_candidate().is_none());
    assert!(
        !path.exists() && !library.exists(),
        "refusals write nothing"
    );

    // A person activated something else first: the apply's base is stale.
    let mine = store
        .publish_design("Mine", accent("#00aa55"), None)
        .unwrap();
    store.activate_design(&mine.id, None, user()).unwrap();
    let library_before = fs::read(&library).unwrap();
    let config_before = fs::read(&path).unwrap();
    let desired = authorized(glass_composer("Shared glass"));
    match store.apply_authorized(&desired, None) {
        Err(DesignRefusal::StaleBase { expected, current }) => {
            assert_eq!((expected, current), (None, Some(mine.id.clone())));
        }
        other => panic!("expected a stale base, got {other:?}"),
    }
    assert_eq!(
        fs::read(&library).unwrap(),
        library_before,
        "nothing published"
    );
    assert_eq!(fs::read(&path).unwrap(), config_before, "nothing activated");

    // Positive control: the same design applies on the current base.
    let applied = store.apply_authorized(&desired, Some(&mine.id)).unwrap();
    assert!(applied.read_back_as_written);
    assert_eq!(applied.local.base.as_deref(), Some(mine.id.as_str()));
}

#[test]
fn step_3_the_projection_follows_the_host() {
    let mut store = AppearanceStore::new_in_memory();
    let desired = authorized(glass_composer("Shared glass"));
    store.set_design_environment(BTreeSet::from(["backdrop".to_string()]), false);
    assert!(
        store
            .desired_vs_effective(&desired)
            .unwrap()
            .projected
            .is_empty()
    );
    store.set_design_environment(BTreeSet::from(["backdrop".to_string()]), true);
    let reduced: Vec<_> = store
        .desired_vs_effective(&desired)
        .unwrap()
        .projected
        .iter()
        .map(|p| (p.role, p.effective))
        .collect();
    assert_eq!(
        reduced,
        [
            (dl::Role::Composer, "pigment"),
            (dl::Role::Input, "pigment")
        ]
    );
    let applied = store.apply_authorized(&desired, None).unwrap();
    assert!(
        !applied.readback.persisted,
        "an in-memory store reads memory back"
    );
    assert!(applied.read_back_as_written);
}
