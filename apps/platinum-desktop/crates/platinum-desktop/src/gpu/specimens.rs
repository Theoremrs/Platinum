//! The SDF material parameter sets the Lab shows and the evidence compares
//! (GPU-004). Each is an ordinary recipe document: the same JSON a live edit
//! installs, compiled and bounded by the governor, never shader source.
//!
//! The colors are specimen data (RGBA test patterns chosen to exercise
//! every kernel), not interface colors; the CPU reference renders
//! of these sets are committed under `evidence/refs/`.

/// Logical size every parameter set is authored for.
pub const SPECIMEN_SIZE: (f32, f32) = (320.0, 200.0);

/// `(name, recipe)` pairs.
pub const SDF_PARAMETER_SETS: [(&str, &str); 4] = [
    ("shapes", SHAPES),
    ("gloop", GLOOP),
    ("shadow", SHADOW),
    ("pattern", PATTERN),
];

/// Box/circle union fill, rounded-box stroke and circle glow.
const SHAPES: &str = r#"{
  "version": 1,
  "layers": [
    {"paint": "fill",
     "shape": {"kind": "union",
               "a": {"kind": "box", "x": 24, "y": 28, "w": 120, "h": 84, "r": 14},
               "b": {"kind": "circle", "x": 150, "y": 116, "r": 44}},
     "color": [0.20, 0.42, 0.82, 1.0]},
    {"paint": "stroke",
     "shape": {"kind": "box", "x": 186, "y": 24, "w": 110, "h": 70, "r": 20},
     "color": [0.88, 0.48, 0.18, 1.0], "width": 3},
    {"paint": "glow",
     "shape": {"kind": "circle", "x": 252, "y": 150, "r": 22},
     "color": [0.50, 0.44, 0.10, 0.5], "width": 10}
  ]
}"#;

/// Gloop and blend of circles, a subtracted box, and a soft (blurred) fill.
const GLOOP: &str = r#"{
  "version": 1,
  "layers": [
    {"paint": "fill",
     "shape": {"kind": "gloop", "k": 24,
               "a": {"kind": "circle", "x": 70, "y": 80, "r": 40},
               "b": {"kind": "circle", "x": 128, "y": 96, "r": 30}},
     "color": [0.16, 0.62, 0.44, 1.0]},
    {"paint": "fill",
     "shape": {"kind": "subtract",
               "a": {"kind": "box", "x": 190, "y": 30, "w": 100, "h": 80, "r": 10},
               "b": {"kind": "circle", "x": 240, "y": 70, "r": 26}},
     "color": [0.70, 0.22, 0.30, 1.0]},
    {"paint": "stroke",
     "shape": {"kind": "blend", "k": 0.5,
               "a": {"kind": "circle", "x": 110, "y": 160, "r": 22},
               "b": {"kind": "rect", "x": 150, "y": 140, "w": 60, "h": 40}},
     "color": [0.30, 0.30, 0.75, 1.0], "width": 2.5},
    {"paint": "fill",
     "shape": {"kind": "circle", "x": 270, "y": 160, "r": 20},
     "color": [0.85, 0.65, 0.20, 1.0], "blur": 6}
  ]
}"#;

/// GaussShadow under a box with four radii, and a rect intersected with a circle.
const SHADOW: &str = r#"{
  "version": 1,
  "layers": [
    {"paint": "shadow", "rect": [40, 40, 150, 100], "corner": 16, "sigma": 9,
     "color": [0.0, 0.0, 0.0, 0.45]},
    {"paint": "fill",
     "shape": {"kind": "box_all", "x": 36, "y": 32, "w": 150, "h": 100,
               "radii": [4, 16, 28, 40]},
     "color": [0.93, 0.92, 0.88, 1.0]},
    {"paint": "fill",
     "shape": {"kind": "intersect",
               "a": {"kind": "rect", "x": 214, "y": 40, "w": 80, "h": 120},
               "b": {"kind": "circle", "x": 254, "y": 100, "r": 52}},
     "color": [0.25, 0.50, 0.70, 1.0]}
  ]
}"#;

/// Checker and grain patterns, the only authorized sample sources.
const PATTERN: &str = r#"{
  "version": 1,
  "layers": [
    {"paint": "pattern", "source": "checker", "cell": 10,
     "shape": {"kind": "intersect",
               "a": {"kind": "box", "x": 20, "y": 20, "w": 160, "h": 160, "r": 24},
               "b": {"kind": "circle", "x": 100, "y": 100, "r": 86}},
     "color": [0.10, 0.10, 0.12, 1.0]},
    {"paint": "pattern", "source": "grain", "cell": 2,
     "shape": {"kind": "box", "x": 200, "y": 30, "w": 100, "h": 140, "r": 12},
     "color": [0.35, 0.30, 0.25, 0.9]}
  ]
}"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_parameter_set_compiles_within_the_budget() {
        for (name, recipe) in SDF_PARAMETER_SETS {
            let compiled = super::super::sdf::compile_json(recipe)
                .unwrap_or_else(|rejection| panic!("{name}: {rejection}"));
            assert!(!compiled.ops.is_empty(), "{name}");
        }
    }
}
