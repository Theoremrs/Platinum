//! Property tests for the renderer-independent acceptance rows.
//!
//! DL-AT-02 graph serialization, normalization, seed replay, unit validation
//! and refusal of malformed/NaN/oversize/cyclic input; DL-AT-03 pins and
//! pattern conflicts; DL-AT-04 outline properties; DL-AT-06 palette sweep;
//! DL-AT-08 elevation independence; DL-AT-09 spring continuity.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use theorem_design_language::bundle::{export_bundle, import_bundle};
use theorem_design_language::canonical::{canonical_bytes, content_id};
use theorem_design_language::color::{contrast_ratio, Srgb};
use theorem_design_language::expr::{EvalContext, Expr};
use theorem_design_language::geometry::{checks, Point, Shape, Size};
use theorem_design_language::graph::{evaluate, validate_graph, Node, ParamValue, Unit};
use theorem_design_language::material::{resolve_elevation, ElevationLevel, Lighting};
use theorem_design_language::motion::{Drag, MotionPreference, Spring, SpringSpec};
use theorem_design_language::palette::{
    contrast_report, resolve_palette, ColorRole, IconMode, PaletteSeed, Pin, Scheme,
};
use theorem_design_language::pattern::{starter, unfold};
use theorem_design_language::recipe::{Edit, Recipe, ResolveOptions, Role, Scope};
use theorem_design_language::{DesignError, Limits};

fn hex() -> impl Strategy<Value = String> {
    (0u8..=255, 0u8..=255, 0u8..=255).prop_map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
}

fn light_canvas() -> impl Strategy<Value = String> {
    (215u8..=255, 215u8..=255, 205u8..=255).prop_map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
}

fn calm_with(radius: f64, smoothing: f64, accent: &str, seed: u64) -> Recipe {
    let limits = Limits::default();
    let mut r = Recipe::calm()
        .apply(
            &Edit::SetParam {
                node: "surface.shape".into(),
                param: "radius".into(),
                value: ParamValue::px(radius),
            },
            &limits,
        )
        .unwrap()
        .apply(
            &Edit::SetParam {
                node: "surface.shape".into(),
                param: "smoothing".into(),
                value: ParamValue::number(smoothing),
            },
            &limits,
        )
        .unwrap()
        .apply(
            &Edit::SetParam {
                node: "palette".into(),
                param: "accent".into(),
                value: ParamValue::text(accent),
            },
            &limits,
        )
        .unwrap();
    r.seed = seed;
    r
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    // DL-AT-02: serialization round trip, normalization and identity.
    #[test]
    fn recipe_round_trips_and_identity_is_stable(radius in 0.0f64..64.0, smoothing in 0.0f64..=1.0, accent in hex(), seed in any::<u64>()) {
        let r = calm_with(radius, smoothing, &accent, seed);
        let json = serde_json::to_string(&r).unwrap();
        let back: Recipe = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(&back, &r);
        prop_assert_eq!(back.program_id().unwrap(), r.program_id().unwrap());
        // Canonical bytes do not depend on map insertion order or serializer.
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(canonical_bytes(&value).unwrap(), canonical_bytes(&r).unwrap());
        // Seeds beyond 2^53 survive as strings.
        let needle = format!("\"{}\"", seed);
        prop_assert!(json.contains(&needle));
        // Bundle round trip is byte-exact.
        let limits = Limits::default();
        let bytes = export_bundle(&r, &[], &limits).unwrap();
        let report = import_bundle(&bytes, &limits, &BTreeSet::new()).unwrap();
        prop_assert_eq!(export_bundle(&report.recipe, &[], &limits).unwrap(), bytes);
    }

    // DL-AT-02: seed replay — noise is a pure function of seed and input.
    #[test]
    fn seeded_noise_replays(seed in any::<u64>(), x in -1000.0f64..1000.0) {
        let mut g = BTreeMap::new();
        g.insert("n".to_string(), Node::new("scalar.expr").with("value", ParamValue::Expr {
            expr: Expr::Noise { seed, x: Box::new(Expr::Const { value: x }) }, unit: None }));
        let ctx = EvalContext::default();
        let a = evaluate(&g, &ctx).unwrap();
        let b = evaluate(&g, &ctx).unwrap();
        prop_assert_eq!(a, b);
    }

    // DL-AT-02: non-finite and out-of-range values are refused before activation.
    #[test]
    fn nonfinite_and_out_of_range_refused(bad in prop_oneof![Just(f64::NAN), Just(f64::INFINITY), Just(f64::NEG_INFINITY), 1.0e7f64..1.0e9, -1.0e9f64..-0.001]) {
        let limits = Limits::default();
        let r = Recipe::calm().apply(
            &Edit::SetParam { node: "surface.shape".into(), param: "radius".into(), value: ParamValue::px(bad) },
            &limits,
        );
        prop_assert!(r.is_err());
    }

    // DL-AT-04: continuous outlines are finite, closed, convex and simple for all
    // valid parameters, and the corner never exceeds the half side.
    #[test]
    fn continuous_outline_properties(w in 0.0f64..800.0, h in 0.0f64..800.0, radius in 0.0f64..500.0, smoothing in 0.0f64..=1.0) {
        let shape = Shape::ContinuousRect { radius, smoothing };
        let o = shape.outline(Size::new(w, h)).unwrap();
        if w < 1e-9 || h < 1e-9 {
            prop_assert!(o.degenerate && o.points.is_empty());
        } else {
            prop_assert!(checks::all_finite(&o.points));
            prop_assert!(checks::is_convex(&o.points, 1e-6));
            prop_assert!(checks::is_simple(&o.points));
            let c = o.corner.unwrap();
            prop_assert!(c.radius <= w.min(h) / 2.0 + 1e-9);
            prop_assert_eq!(c.truncated, radius > w.min(h) / 2.0 + 1e-9 || c.smoothing < smoothing - 1e-9);
            for p in &o.points {
                prop_assert!(p.x >= -1e-6 && p.x <= w + 1e-6 && p.y >= -1e-6 && p.y <= h + 1e-6);
            }
        }
    }

    // DL-AT-04: aspect extremes, field/outline agreement, inset error vs reference.
    #[test]
    fn field_agrees_with_outline_and_inset_is_parallel(w in 8.0f64..600.0, aspect in 0.02f64..50.0, k in 0.0f64..=0.5, smoothing in 0.0f64..=1.0, inset in 0.0f64..6.0) {
        let h = (w / aspect).clamp(4.0, 4000.0);
        let size = Size::new(w, h);
        let shape = Shape::ContinuousRect { radius: k * w.min(h), smoothing };
        let field = shape.field(size).unwrap();
        for p in shape.outline(size).unwrap().points.iter().step_by(7) {
            prop_assert!(field.distance(*p).abs() < 1e-6 * w.max(h) + 1e-6);
        }
        let inner = Shape::Inset { base: Box::new(shape.clone()), amount: inset };
        if inset < w.min(h) / 2.0 - 0.5 {
            let io = inner.outline(size).unwrap();
            for p in io.points.iter().step_by(5) {
                // Each inset boundary point lies at the requested distance from the base.
                prop_assert!((field.distance(*p) + inset).abs() < 0.02, "{} vs {}", field.distance(*p), -inset);
            }
        }
    }

    // DL-AT-06: palette sweep — in gamut, contrast met, light/dark independent.
    #[test]
    fn palette_sweep(canvas in light_canvas(), accent in hex(), mode in prop_oneof![Just(IconMode::Unified), Just(IconMode::Harmonized), Just(IconMode::Independent)]) {
        let seed = PaletteSeed { canvas, accent, dark_canvas: None, icon_mode: mode, harmonic_step: 24.0 };
        let set = resolve_palette(&seed, &BTreeMap::new(), "global").unwrap();
        for scheme in [&set.light, &set.dark] {
            for c in scheme.colors.values() {
                prop_assert!(Srgb::from_hex(&c.hex).unwrap().in_gamut());
            }
            for (fg, bg, ratio, target) in contrast_report(scheme) {
                prop_assert!(ratio >= target, "{:?} on {:?}: {} < {}", fg, bg, ratio, target);
            }
        }
        // A light-only pin leaves the dark scheme as derived.
        let mut pins = BTreeMap::new();
        pins.insert(ColorRole::Panel, Pin { light: Some("#123456".into()), dark: None });
        let pinned = resolve_palette(&seed, &pins, "global").unwrap();
        prop_assert_eq!(pinned.light.hex(ColorRole::Panel), "#123456");
        prop_assert_eq!(pinned.dark.hex(ColorRole::Panel), set.dark.hex(ColorRole::Panel));
    }

    // DL-AT-03: a pin survives accent change; unpin restores derivation.
    #[test]
    fn pins_survive_accent_changes(a1 in hex(), a2 in hex(), pin in hex()) {
        let limits = Limits::default();
        let pinned = Recipe::calm().apply(
            &Edit::Pin { scope: Scope::Global, role: ColorRole::IconFolder, pin: Some(Pin::both(&pin)) },
            &limits,
        ).unwrap();
        for accent in [&a1, &a2] {
            let r = pinned.apply(&Edit::SetParam { node: "palette".into(), param: "accent".into(), value: ParamValue::text(accent) }, &limits).unwrap();
            let d = r.resolve(&ResolveOptions::default(), &limits).unwrap();
            prop_assert_eq!(d.palette.light.hex(ColorRole::IconFolder), pin.as_str());
            let unpinned = r.apply(&Edit::Pin { scope: Scope::Global, role: ColorRole::IconFolder, pin: None }, &limits).unwrap();
            let fresh = Recipe::calm().apply(&Edit::SetParam { node: "palette".into(), param: "accent".into(), value: ParamValue::text(accent) }, &limits).unwrap();
            prop_assert_eq!(
                unpinned.resolve(&ResolveOptions::default(), &limits).unwrap().palette,
                fresh.resolve(&ResolveOptions::default(), &limits).unwrap().palette
            );
        }
    }

    // DL-AT-08: elevation is independent of shape and material, and nested roles stay flat.
    #[test]
    fn elevation_is_independent(radius in 0.0f64..40.0, h in 0.5f64..32.0) {
        let lighting = Lighting::default();
        let a = resolve_elevation(ElevationLevel::Raised, Some(h), &lighting).unwrap();
        let limits = Limits::default();
        let r = calm_with(radius, 0.6, "#336699", 1);
        let d = r.resolve(&ResolveOptions::default(), &limits).unwrap();
        prop_assert_eq!(&d.roles[&Role::Composer].elevation, &resolve_elevation(ElevationLevel::Raised, None, &lighting).unwrap());
        prop_assert_eq!(d.roles[&Role::Input].elevation.level, ElevationLevel::Ground);
        prop_assert!(a.ambient.unwrap().blur > 0.0);
    }

    // DL-AT-09: spring retarget/reverse is continuous and grip is stable.
    #[test]
    fn spring_interruptions_are_continuous(t1 in 1u32..40, target in -400.0f64..400.0, stiffness in 50.0f64..1500.0, damping in 5.0f64..120.0) {
        let spec = SpringSpec { stiffness, damping, mass: 1.0 };
        let mut s = Spring::new(spec, 0.0);
        s.retarget(target);
        let dt = 1.0 / 120.0;
        for _ in 0..t1 { s.step(dt, MotionPreference::Full); }
        let (p0, v0) = (s.position, s.velocity);
        s.retarget(-target);
        prop_assert_eq!(s.position, p0);
        prop_assert_eq!(s.velocity, v0);
        let before = s.position;
        s.step(dt, MotionPreference::Full);
        let max_jump = v0.abs() * dt + (stiffness * (target.abs() * 2.0 + p0.abs())) * dt * dt + 1e-6;
        prop_assert!((s.position - before).abs() <= max_jump);
        // Reduced motion settles at once without overshoot.
        let mut r = Spring::new(spec, 0.0);
        r.retarget(target);
        r.step(dt, MotionPreference::Reduced);
        prop_assert!(r.is_settled() && r.position == target);
        // Grip: the element follows the pointer by the same offset it was grabbed at.
        let mut d = Drag::begin(10.0, 25.0, 0.0);
        let pos = d.update(25.0 + target, 0.1);
        prop_assert!((pos - (10.0 + target)).abs() < 1e-9);
    }
}

#[test]
fn malformed_and_oversize_graphs_refused() {
    let limits = Limits::default();
    // Malformed JSON and wrong shapes.
    assert!(serde_json::from_str::<Recipe>("{\"schema\": 3}").is_err());
    // Oversize graph.
    let mut g = BTreeMap::new();
    for i in 0..(limits.max_nodes + 1) {
        g.insert(format!("n{i}"), Node::new("shape.rect"));
    }
    assert!(matches!(
        validate_graph(&g, &limits),
        Err(DesignError::Limit { .. })
    ));
    // Deep expression.
    let mut e = Expr::Const { value: 1.0 };
    for _ in 0..(limits.max_expr_depth + 2) {
        e = Expr::Add {
            a: Box::new(e),
            b: Box::new(Expr::Const { value: 1.0 }),
        };
    }
    let mut g = BTreeMap::new();
    g.insert(
        "x".to_string(),
        Node::new("scalar.expr").with(
            "value",
            ParamValue::Expr {
                expr: e,
                unit: None,
            },
        ),
    );
    assert!(validate_graph(&g, &limits).is_err());
    // Unit mismatch (degrees where pixels are declared).
    let r = Recipe::calm().apply(
        &Edit::SetParam {
            node: "surface.shape".into(),
            param: "radius".into(),
            value: ParamValue::Number {
                value: 4.0,
                unit: Some(Unit::Degrees),
            },
        },
        &limits,
    );
    assert!(matches!(r, Err(DesignError::UnitMismatch { .. })));
    // Cycle.
    let r = Recipe::calm()
        .apply(
            &Edit::AddNode {
                node: "a".into(),
                value: Node::new("shape.inset")
                    .with("base", ParamValue::reference("b"))
                    .with("amount", ParamValue::px(1.0)),
            },
            &limits,
        )
        .and_then(|r| {
            r.apply(
                &Edit::AddNode {
                    node: "b".into(),
                    value: Node::new("shape.inset")
                        .with("base", ParamValue::reference("a"))
                        .with("amount", ParamValue::px(1.0)),
                },
                &limits,
            )
        });
    assert!(matches!(
        r,
        Err(DesignError::Cycle(_)) | Err(DesignError::MissingNode { .. })
    ));
}

#[test]
fn conflicting_patterns_produce_diagnostics() {
    let limits = Limits::default();
    let raised = starter("raised-functional-surface").unwrap();
    let flat = starter("flat-functional-surface").unwrap();
    let u = unfold(
        &Recipe::calm(),
        &[(&raised, BTreeMap::new()), (&flat, BTreeMap::new())],
        &limits,
    )
    .unwrap();
    assert!(u.conflicts().count() >= 2);
    // Order is deterministic: the later pattern's value is the result, and the
    // conflict names both.
    let c = u.conflicts().next().unwrap();
    assert_eq!(
        (c.earlier.as_str(), c.later.as_str()),
        ("raised-functional-surface", "flat-functional-surface")
    );
    assert_eq!(u.result().graph["surface.shape"].op, "shape.rounded_rect");
}

#[test]
fn impossible_pin_is_diagnosed_not_hidden() {
    let seed = PaletteSeed {
        canvas: "#f6f3ec".into(),
        accent: "#336699".into(),
        dark_canvas: None,
        icon_mode: IconMode::Harmonized,
        harmonic_step: 24.0,
    };
    let mut pins = BTreeMap::new();
    pins.insert(ColorRole::TextPrimary, Pin::both("#f0f0f0"));
    let set = resolve_palette(&seed, &pins, "global").unwrap();
    assert!(!set.diagnostics.is_empty());
    assert_eq!(set.light.hex(ColorRole::TextPrimary), "#f0f0f0");
    let text = Srgb::from_hex(set.light.hex(ColorRole::TextPrimary)).unwrap();
    assert!(contrast_ratio(text, set.light.srgb(ColorRole::Canvas)) < 4.5);
    assert_eq!(set.scheme(Scheme::Light), &set.light);
}

#[test]
fn hit_targets_extend_beyond_ink() {
    let shape = Shape::ContinuousRect {
        radius: 8.0,
        smoothing: 0.6,
    };
    let f = shape.field(Size::new(20.0, 20.0)).unwrap();
    let outside = Point::new(-3.0, 10.0);
    assert!(!f.contains(outside, 0.0));
    assert!(f.contains(outside, 4.0));
    assert_eq!(
        content_id(&shape).unwrap(),
        content_id(&shape.clone()).unwrap()
    );
}
