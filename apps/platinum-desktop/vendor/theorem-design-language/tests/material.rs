//! PL-AT-05: one frame over a uniform backdrop keeps pigment, frost and glass
//! as equally consistent; a registered second frame over a high-frequency
//! backdrop, or an authorized source fact, narrows them with provenance.
//!
//! Frozen before fitting: the true frost opacity is 0.70 and must lie inside
//! the narrowed interval, whose width may not exceed 0.10 with a declared
//! backdrop (0.20 with the statistical estimator); the forward render of the
//! retained hypothesis must match the second frame on at least 99% of pixels
//! within 8-bit threshold 6.

use theorem_design_language::geometry::Size;
use theorem_design_language::graph::{Node, ParamValue};
use theorem_design_language::infer::Origin;
use theorem_design_language::material::Material;
use theorem_design_language::material_infer::{
    apply_material, infer_material, DeclaredMaterial, EvidenceFrame, HypothesisStatus,
    MaterialOptions,
};
use theorem_design_language::palette::{ColorRole, Pin, Scheme};
use theorem_design_language::raster::{diff, render, Backdrop, Image, Scene};
use theorem_design_language::recipe::{Edit, Recipe, ResolveOptions, Role, Scope, Slot};
use theorem_design_language::Limits;

const TRUE_OPACITY: f64 = 0.7;
const GRID: Backdrop = Backdrop::Grid {
    pitch: 8.0,
    phase: 0.0,
    line: 1.0,
};

fn truth() -> Recipe {
    let limits = Limits::default();
    let mut r = Recipe::calm();
    for edit in [
        Edit::SetParam {
            node: "palette".into(),
            param: "canvas".into(),
            value: ParamValue::text("#e9e4d8"),
        },
        Edit::Pin {
            scope: Scope::Role(Role::Composer),
            role: ColorRole::Elevated,
            pin: Some(Pin::both("#f4f7fb")),
        },
        Edit::AddNode {
            node: "truth.material".into(),
            value: Node::new("material.frost")
                .with("role", ParamValue::text("elevated"))
                .with("opacity", ParamValue::number(TRUE_OPACITY)),
        },
        Edit::Bind {
            role: Role::Composer,
            slot: Slot::Material,
            node: Some("truth.material".into()),
        },
    ] {
        r = r.apply(&edit, &limits).unwrap();
    }
    r
}

fn capture(recipe: &Recipe, backdrop: Backdrop) -> Image {
    let mut options = ResolveOptions::default();
    options.capabilities.insert("backdrop".into());
    let d = recipe.resolve(&options, &Limits::default()).unwrap();
    let mut scene = Scene::single(
        Role::Composer,
        Size::new(160.0, 56.0),
        48.0,
        1.0,
        Scheme::Light,
    );
    scene.backdrop = backdrop;
    render(&d, &scene).unwrap()
}

fn kinds(inf: &theorem_design_language::material_infer::MaterialInference) -> Vec<String> {
    inf.retained().iter().map(|h| h.kind.clone()).collect()
}

#[test]
fn one_uniform_frame_keeps_equally_consistent_materials() {
    let limits = Limits::default();
    let uniform = capture(&truth(), Backdrop::None);
    let primary = EvidenceFrame {
        id: "uniform".into(),
        image: &uniform,
        backdrop: Some(Backdrop::None),
    };
    let inf = infer_material(&primary, &[], &[], &MaterialOptions::default(), &limits).unwrap();
    let retained = kinds(&inf);
    assert!(
        retained.contains(&"pigment".to_string()) && retained.contains(&"frost".to_string()),
        "{retained:?}"
    );
    // Equally consistent: every retained flat hypothesis reproduces the frame.
    for h in inf.retained() {
        let res = h.residuals["uniform"];
        assert!(res < 1.0, "{} residual {res}", h.kind);
    }
    // Frost opacity is not identifiable from this frame and the truth is inside its interval.
    let frost = inf.hypothesis("frost").unwrap();
    assert_eq!(frost.origin, Origin::Unidentifiable);
    assert!(
        frost.opacity_interval.0 <= TRUE_OPACITY && TRUE_OPACITY <= frost.opacity_interval.1,
        "{:?}",
        frost.opacity_interval
    );
    // The distinguishing observation is named.
    assert!(
        inf.distinguishing
            .iter()
            .any(|d| d.contains("high-frequency backdrop")),
        "{:?}",
        inf.distinguishing
    );
    assert!(inf.unidentifiable.iter().any(|u| u.starts_with("motion")));
    assert!(inf.narrowed_by.is_empty());
}

#[test]
fn declared_second_frame_narrows_to_frost_with_provenance() {
    let limits = Limits::default();
    let t = truth();
    let uniform = capture(&t, Backdrop::None);
    let grid = capture(&t, GRID);
    let primary = EvidenceFrame {
        id: "uniform".into(),
        image: &uniform,
        backdrop: Some(Backdrop::None),
    };
    let second = EvidenceFrame {
        id: "grid".into(),
        image: &grid,
        backdrop: Some(GRID),
    };
    let inf = infer_material(
        &primary,
        &[second],
        &[],
        &MaterialOptions::default(),
        &limits,
    )
    .unwrap();
    assert_eq!(
        kinds(&inf),
        vec!["frost".to_string()],
        "{:#?}",
        inf.hypotheses
    );
    let frost = inf.hypothesis("frost").unwrap();
    assert_eq!(frost.origin, Origin::Fitted);
    let (lo, hi) = frost.opacity_interval;
    assert!(
        lo <= TRUE_OPACITY && TRUE_OPACITY <= hi && hi - lo <= 0.10,
        "{:?}",
        frost.opacity_interval
    );
    for k in ["pigment", "glass"] {
        let h = inf.hypothesis(k).unwrap();
        assert_eq!(h.status, HypothesisStatus::Rejected);
        assert!(
            h.rejected_by.iter().any(|r| r.by == "grid"),
            "{k}: {:?}",
            h.rejected_by
        );
    }
    assert!(inf.narrowed_by.iter().any(|n| n.starts_with("frame grid")));
    assert!(inf.distinguishing.is_empty());
    // Forward check: the retained program re-renders the second frame.
    let fitted = apply_material(
        &Recipe::calm()
            .apply(
                &Edit::SetParam {
                    node: "palette".into(),
                    param: "canvas".into(),
                    value: ParamValue::text(&inf.features.ground),
                },
                &limits,
            )
            .unwrap()
            .apply(
                &Edit::SetParam {
                    node: "surface.shape".into(),
                    param: "radius".into(),
                    value: ParamValue::px(14.0),
                },
                &limits,
            )
            .unwrap(),
        Role::Composer,
        frost,
        Scheme::Light,
        &limits,
    )
    .unwrap();
    assert!(matches!(
        fitted
            .resolve(&ResolveOptions::default(), &limits)
            .unwrap()
            .roles[&Role::Composer]
            .material,
        Material::Frost { .. }
    ));
    let regenerated = capture(&fitted, GRID);
    let px = diff(&grid, &regenerated, 6).unwrap();
    assert!(px.over_threshold < 0.01, "{px:?}");
}

#[test]
fn unknown_backdrop_uses_transmission_statistics() {
    let limits = Limits::default();
    let t = truth();
    let uniform = capture(&t, Backdrop::None);
    let grid = capture(&t, GRID);
    let primary = EvidenceFrame {
        id: "uniform".into(),
        image: &uniform,
        backdrop: None,
    };
    let second = EvidenceFrame {
        id: "grid".into(),
        image: &grid,
        backdrop: None,
    };
    let inf = infer_material(
        &primary,
        &[second],
        &[],
        &MaterialOptions::default(),
        &limits,
    )
    .unwrap();
    assert_eq!(
        kinds(&inf),
        vec!["frost".to_string()],
        "{:#?} {:#?}",
        inf.frames,
        inf.hypotheses
    );
    let m = &inf.frames[1];
    assert!(
        (m.mean_transmission.unwrap() - (1.0 - TRUE_OPACITY)).abs() < 0.08,
        "{m:?}"
    );
    let (lo, hi) = inf.hypothesis("frost").unwrap().opacity_interval;
    assert!(
        lo <= TRUE_OPACITY && TRUE_OPACITY <= hi && hi - lo <= 0.20,
        "{lo}..{hi}"
    );
}

#[test]
fn glass_truth_is_not_mistaken_for_frost() {
    let limits = Limits::default();
    let t = truth()
        .apply(
            &Edit::AddNode {
                node: "truth.material".into(),
                value: Node::new("material.glass")
                    .with("tint", ParamValue::text("elevated"))
                    .with("tint_opacity", ParamValue::number(0.5))
                    .with("blur", ParamValue::px(8.0))
                    .with("refraction", ParamValue::px(0.0))
                    .with("edge_light", ParamValue::number(0.0)),
            },
            &limits,
        )
        .unwrap();
    let uniform = capture(&t, Backdrop::None);
    let grid = capture(&t, GRID);
    let primary = EvidenceFrame {
        id: "uniform".into(),
        image: &uniform,
        backdrop: Some(Backdrop::None),
    };
    let second = EvidenceFrame {
        id: "grid".into(),
        image: &grid,
        backdrop: Some(GRID),
    };
    let inf = infer_material(
        &primary,
        &[second],
        &[],
        &MaterialOptions::default(),
        &limits,
    )
    .unwrap();
    assert!(
        kinds(&inf).contains(&"glass".to_string()),
        "{:#?}",
        inf.hypotheses
    );
    assert_eq!(
        inf.hypothesis("pigment").unwrap().status,
        HypothesisStatus::Rejected
    );
    assert_eq!(
        inf.hypothesis("frost").unwrap().status,
        HypothesisStatus::Rejected,
        "{:#?}",
        inf.hypotheses
    );
}

#[test]
fn source_fact_narrows_and_conflicts_are_reported() {
    let limits = Limits::default();
    let t = truth();
    let uniform = capture(&t, Backdrop::None);
    let primary = EvidenceFrame {
        id: "uniform".into(),
        image: &uniform,
        backdrop: Some(Backdrop::None),
    };
    let fact = DeclaredMaterial {
        source_id: "css:composer".into(),
        kind: "frost".into(),
        opacity: Some(TRUE_OPACITY),
        blur: None,
    };
    let inf = infer_material(&primary, &[], &[fact], &MaterialOptions::default(), &limits).unwrap();
    assert_eq!(kinds(&inf), vec!["frost".to_string()]);
    let frost = inf.hypothesis("frost").unwrap();
    assert_eq!(frost.origin, Origin::SourceVerified);
    assert_eq!(frost.opacity_interval, (TRUE_OPACITY, TRUE_OPACITY));
    assert!(inf
        .hypothesis("pigment")
        .unwrap()
        .rejected_by
        .iter()
        .any(|r| r.by == "css:composer"));
    assert!(inf.conflicts.is_empty());

    // A fact the pixels contradict is reported and not applied.
    let grid = capture(&t, GRID);
    let second = EvidenceFrame {
        id: "grid".into(),
        image: &grid,
        backdrop: Some(GRID),
    };
    let wrong = DeclaredMaterial {
        source_id: "token:surface".into(),
        kind: "pigment".into(),
        opacity: None,
        blur: None,
    };
    let inf = infer_material(
        &primary,
        &[second],
        &[wrong],
        &MaterialOptions::default(),
        &limits,
    )
    .unwrap();
    assert_eq!(kinds(&inf), vec!["frost".to_string()]);
    assert_eq!(inf.conflicts.len(), 1, "{:?}", inf.conflicts);
    assert!(inf.conflicts[0].contains("token:surface"));
    assert_ne!(
        inf.hypothesis("frost").unwrap().origin,
        Origin::SourceVerified
    );
}

#[test]
fn material_inference_is_deterministic() {
    let limits = Limits::default();
    let t = truth();
    let uniform = capture(&t, Backdrop::None);
    let grid = capture(&t, GRID);
    let run = || {
        let primary = EvidenceFrame {
            id: "uniform".into(),
            image: &uniform,
            backdrop: Some(Backdrop::None),
        };
        let second = EvidenceFrame {
            id: "grid".into(),
            image: &grid,
            backdrop: Some(GRID),
        };
        serde_json::to_vec(
            &infer_material(
                &primary,
                &[second],
                &[],
                &MaterialOptions::default(),
                &limits,
            )
            .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(run(), run());
}

#[test]
fn unregistered_frames_are_refused() {
    let limits = Limits::default();
    let t = truth();
    let uniform = capture(&t, Backdrop::None);
    let other = Image::new(
        10,
        10,
        theorem_design_language::color::Srgb::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    let primary = EvidenceFrame {
        id: "uniform".into(),
        image: &uniform,
        backdrop: None,
    };
    let bad = EvidenceFrame {
        id: "small".into(),
        image: &other,
        backdrop: None,
    };
    assert!(infer_material(&primary, &[bad], &[], &MaterialOptions::default(), &limits).is_err());
}
