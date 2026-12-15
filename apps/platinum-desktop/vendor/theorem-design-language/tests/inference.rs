//! Inverse→forward core for PL-AT-04/05/06: a known synthetic recipe is
//! rendered, inferred back within declared tolerances, regenerated, and
//! compared on a held-out viewport; ambiguous evidence keeps alternatives.
//!
//! Tolerances are fixed here before fitting (TECHNICAL-REQUIREMENTS
//! "Quantitative starting gates"): corner extent within 1.0 logical px,
//! colors within 0.01 OKLab ΔE, elevation level exact, held-out size within
//! 1.0 logical px and fill within 0.01 ΔE.

use theorem_design_language::geometry::{Shape, Size};
use theorem_design_language::graph::ParamValue;
use theorem_design_language::infer::{compare_features, infer, InferOptions, Origin};
use theorem_design_language::material::ElevationLevel;
use theorem_design_language::palette::{ColorRole, Pin, Scheme};
use theorem_design_language::raster::{render, Scene};
use theorem_design_language::recipe::{Edit, Recipe, ResolveOptions, Role, Scope};
use theorem_design_language::Limits;

const RADIUS_TOL: f64 = 1.0;
const COLOR_TOL: f64 = 0.01;

/// The known program: Calm with a distinct composer fill and a 12px continuous corner.
fn known() -> Recipe {
    let limits = Limits::default();
    Recipe::calm()
        .apply(
            &Edit::Pin {
                scope: Scope::Global,
                role: ColorRole::Elevated,
                pin: Some(Pin::both("#ffffff")),
            },
            &limits,
        )
        .unwrap()
        .apply(
            &Edit::SetParam {
                node: "palette".into(),
                param: "canvas".into(),
                value: ParamValue::text("#e9e4d8"),
            },
            &limits,
        )
        .unwrap()
        .apply(
            &Edit::SetParam {
                node: "surface.shape".into(),
                param: "radius".into(),
                value: ParamValue::px(12.0),
            },
            &limits,
        )
        .unwrap()
}

fn evidence(recipe: &Recipe, size: Size, scale: f64) -> theorem_design_language::raster::Image {
    let d = recipe
        .resolve(&ResolveOptions::default(), &Limits::default())
        .unwrap();
    render(
        &d,
        &Scene::single(Role::Composer, size, 20.0, scale, Scheme::Light),
    )
    .unwrap()
}

#[test]
fn infers_known_synthetic_recipe_within_tolerance() {
    let limits = Limits::default();
    let truth = known();
    let img = evidence(&truth, Size::new(160.0, 56.0), 1.0);
    let inf = infer(&img, &InferOptions::default(), &limits).unwrap();
    let best = &inf.candidates[0];
    // Colors are observed.
    let t = truth.resolve(&ResolveOptions::default(), &limits).unwrap();
    let de = |a: &str, b: &str| {
        theorem_design_language::color::Srgb::from_hex(a)
            .unwrap()
            .to_oklab()
            .delta_e(
                theorem_design_language::color::Srgb::from_hex(b)
                    .unwrap()
                    .to_oklab(),
            )
    };
    assert!(
        de(&inf.features.ground, t.palette.light.hex(ColorRole::Canvas)) < COLOR_TOL,
        "{inf:#?}"
    );
    assert!(de(&inf.features.fill, "#ffffff") < COLOR_TOL);
    assert!(
        (inf.features.rect.width - 160.0).abs() < 1.0
            && (inf.features.rect.height - 56.0).abs() < 1.0,
        "{:?}",
        inf.features.rect
    );
    assert_eq!(
        best.elevation,
        ElevationLevel::Raised,
        "{:?}",
        inf.candidates
            .iter()
            .map(|c| (&c.label, c.residual, c.elevation_height))
            .collect::<Vec<_>>()
    );
    // The true family is among the retained candidates and its corner is within tolerance.
    let cont = inf
        .candidates
        .iter()
        .find(|c| matches!(c.shape, Shape::ContinuousRect { .. }))
        .unwrap_or_else(|| {
            panic!(
                "continuous family not retained: {:?}",
                inf.candidates
                    .iter()
                    .map(|c| (&c.label, c.residual))
                    .collect::<Vec<_>>()
            )
        });
    if let Shape::ContinuousRect { radius, .. } = cont.shape {
        assert!((radius - 12.0).abs() <= RADIUS_TOL, "radius {radius}");
    }
    // Static evidence never claims motion.
    assert!(best
        .estimates
        .iter()
        .any(|e| e.name == "motion" && e.origin == Origin::Prior));
    assert!(inf.unidentifiable.iter().any(|u| u.starts_with("motion")));
    // Every candidate is a valid, resolvable program.
    for c in &inf.candidates {
        c.recipe.validate(&limits).unwrap();
        c.recipe
            .resolve(&ResolveOptions::default(), &limits)
            .unwrap();
    }
}

#[test]
fn held_out_viewport_matches_after_regeneration() {
    let limits = Limits::default();
    let truth = known();
    let fit_on = evidence(&truth, Size::new(160.0, 56.0), 1.0);
    let inf = infer(&fit_on, &InferOptions::default(), &limits).unwrap();
    // Held out: a different size and backing scale, never seen by the fitter.
    // Inferred corners are absolute, so the regenerated surface keeps the
    // fitted extent at the new size.
    let held_size = Size::new(240.0, 72.0);
    let reference = evidence(&truth, held_size, 2.0);
    let regenerated = evidence(&inf.candidates[0].recipe, held_size, 2.0);
    let cmp = compare_features(&reference, &regenerated, 2.0).unwrap();
    assert!(
        cmp.fill_delta_e < COLOR_TOL && cmp.ground_delta_e < COLOR_TOL,
        "{cmp:?}"
    );
    assert!(cmp.size_error_px < 1.0, "{cmp:?}");
    let px = theorem_design_language::raster::diff(&reference, &regenerated, 24).unwrap();
    assert!(px.over_threshold < 0.01, "{px:?}");
}

#[test]
fn ambiguous_small_corner_keeps_alternatives() {
    let limits = Limits::default();
    // A 3px corner at 1x: circular and continuous corners differ by less than
    // the quantization of a single pixel, so both must be retained.
    let truth = known()
        .apply(
            &Edit::SetParam {
                node: "surface.shape".into(),
                param: "radius".into(),
                value: ParamValue::px(3.0),
            },
            &limits,
        )
        .unwrap();
    let img = evidence(&truth, Size::new(96.0, 40.0), 1.0);
    let inf = infer(&img, &InferOptions::default(), &limits).unwrap();
    assert!(
        inf.candidates.len() >= 2,
        "{:?}",
        inf.candidates
            .iter()
            .map(|c| (&c.label, c.residual))
            .collect::<Vec<_>>()
    );
    assert!(!inf.next_evidence.is_empty());
    let ids: std::collections::BTreeSet<_> = inf
        .candidates
        .iter()
        .map(|c| c.recipe.program_id().unwrap())
        .collect();
    assert_eq!(
        ids.len(),
        inf.candidates.len(),
        "alternatives must be distinguishable programs"
    );
}

#[test]
fn forward_generation_is_byte_stable() {
    let limits = Limits::default();
    let img = evidence(&known(), Size::new(120.0, 48.0), 1.0);
    let a = infer(&img, &InferOptions::default(), &limits).unwrap();
    let b = infer(&img, &InferOptions::default(), &limits).unwrap();
    assert_eq!(
        serde_json::to_vec(&a).unwrap(),
        serde_json::to_vec(&b).unwrap()
    );
    assert_eq!(
        a.candidates[0].recipe.program_id().unwrap(),
        b.candidates[0].recipe.program_id().unwrap()
    );
}
