//! The Design Lab's local inference from one capture (SPEC-THEOREM-DESIGN-LAB-1.0
//! `DL-011`, `PL-004`).
//!
//! The shape fit (`dl::infer`) classifies the surface's material from a single frame, so a
//! flat fill over a uniform ground always reads as opaque pigment. One such frame cannot
//! separate pigment from a translucent tint over that ground, so the material inference
//! (`dl::material_infer`) owns the material claim, as the Pattern Language service's UI
//! design merge does: the shape fit's estimate is superseded, every material hypothesis the
//! frame does not rule out is kept as an alternative recipe, and the observation that
//! would separate them is named.
//!
//! This path runs in-process and persists nothing. The Lab also asks Theorem's Pattern
//! Language service, which runs the same design-language methods and records the run.

use crate::design::dl;
use dl::infer::{InferOptions, Inference, Origin};
use dl::material_infer::{
    EvidenceFrame, HypothesisStatus, MaterialInference, MaterialOptions, apply_material,
    infer_material,
};
use dl::{DesignResult, Limits, Recipe};

/// What one capture supports.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalInference {
    /// The shape fit, its `material` estimates replaced by the material inference's.
    pub inference: Inference,
    pub material: MaterialInference,
    /// One recipe per retained material hypothesis, built on the best shape candidate,
    /// when the capture leaves more than one. Empty when one hypothesis remains: that one
    /// is already applied to every candidate.
    pub material_alternatives: Vec<(String, Recipe)>,
}

/// Infer a design from one PNG capture of a surface on its ground.
pub fn infer_capture(
    png: &[u8],
    options: &InferOptions,
    limits: &Limits,
) -> DesignResult<LocalInference> {
    let image = dl::raster::Image::from_png(png)?;
    let mut inference = dl::infer::infer(&image, options, limits)?;
    // The capturer did not control the backdrop; the frame is measured as uniform.
    let primary = EvidenceFrame {
        id: "capture".into(),
        image: &image,
        backdrop: None,
    };
    let material_options = MaterialOptions {
        scale: options.scale,
        scheme: options.scheme,
        role: inference.role,
        ..MaterialOptions::default()
    };
    let material = infer_material(&primary, &[], &[], &material_options, limits)?;
    let retained: Vec<_> = material
        .hypotheses
        .iter()
        .filter(|h| h.status == HypothesisStatus::Retained)
        .collect();
    let mut material_alternatives = Vec::new();
    match retained.as_slice() {
        [one] => {
            for candidate in &mut inference.candidates {
                candidate.recipe = apply_material(
                    &candidate.recipe,
                    inference.role,
                    one,
                    options.scheme,
                    limits,
                )?;
                supersede(
                    &mut candidate.estimates,
                    one.kind.clone(),
                    one.origin,
                    Some(one.opacity_interval),
                );
            }
        }
        many => {
            let kinds: Vec<&str> = many.iter().map(|h| h.kind.as_str()).collect();
            if let Some(best) = inference.candidates.first() {
                for h in many {
                    let recipe =
                        apply_material(&best.recipe, inference.role, h, options.scheme, limits)?;
                    material_alternatives.push((h.kind.clone(), recipe));
                }
            }
            for candidate in &mut inference.candidates {
                supersede(
                    &mut candidate.estimates,
                    kinds.join(" | "),
                    Origin::Unidentifiable,
                    None,
                );
            }
            if !many.is_empty() {
                inference
                    .unidentifiable
                    .push(format!("material ({})", kinds.join(" vs ")));
            }
            inference
                .next_evidence
                .extend(material.distinguishing.iter().cloned());
        }
    }
    // A still frame never identifies motion; report it once.
    for item in &material.unidentifiable {
        let duplicate_motion = item.starts_with("motion")
            && inference
                .unidentifiable
                .iter()
                .any(|u| u.starts_with("motion"));
        if !duplicate_motion && !inference.unidentifiable.contains(item) {
            inference.unidentifiable.push(item.clone());
        }
    }
    Ok(LocalInference {
        inference,
        material,
        material_alternatives,
    })
}

fn supersede(
    estimates: &mut Vec<dl::infer::Estimate>,
    value: String,
    origin: Origin,
    interval: Option<(f64, f64)>,
) {
    estimates.retain(|e| e.name != "material");
    estimates.push(dl::infer::Estimate {
        name: "material".into(),
        value,
        origin,
        interval,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use dl::geometry::Size;
    use dl::graph::{Node, ParamValue};
    use dl::palette::{ColorRole, Pin, Scheme};
    use dl::raster::{Backdrop, Scene, render};
    use dl::recipe::{Edit, ResolveOptions, Role, Scope, Slot};

    /// A composer over a uniform ground, rendered from `material`.
    fn capture(material: Option<Node>) -> Vec<u8> {
        let limits = Limits::default();
        let mut edits = vec![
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
        ];
        if let Some(node) = material {
            edits.push(Edit::AddNode {
                node: "truth.material".into(),
                value: node,
            });
            edits.push(Edit::Bind {
                role: Role::Composer,
                slot: Slot::Material,
                node: Some("truth.material".into()),
            });
        }
        let mut recipe = Recipe::calm();
        for edit in &edits {
            recipe = recipe.apply(edit, &limits).unwrap();
        }
        let mut resolve = ResolveOptions::default();
        resolve.capabilities.insert("backdrop".into());
        let design = recipe.resolve(&resolve, &limits).unwrap();
        let mut scene = Scene::single(
            Role::Composer,
            Size::new(160.0, 56.0),
            48.0,
            1.0,
            Scheme::Light,
        );
        scene.backdrop = Backdrop::None;
        render(&design, &scene).unwrap().to_png().unwrap()
    }

    fn options() -> InferOptions {
        InferOptions {
            scale: 1.0,
            scheme: Scheme::Light,
            role: Role::Composer,
            ..InferOptions::default()
        }
    }

    fn material_estimates(local: &LocalInference) -> Vec<&dl::infer::Estimate> {
        local
            .inference
            .candidates
            .iter()
            .flat_map(|c| c.estimates.iter().filter(|e| e.name == "material"))
            .collect()
    }

    #[test]
    fn a_flat_fill_on_one_frame_keeps_its_material_alternatives() {
        // Positive control: the shape fit alone claims an observed opaque pigment.
        let png = capture(None);
        let image = dl::raster::Image::from_png(&png).unwrap();
        let shape_only = dl::infer::infer(&image, &options(), &Limits::default()).unwrap();
        let claimed = shape_only.candidates[0]
            .estimates
            .iter()
            .find(|e| e.name == "material")
            .unwrap();
        assert_eq!(claimed.origin, Origin::Observed, "{claimed:?}");

        let local = infer_capture(&png, &options(), &Limits::default()).unwrap();
        let estimates = material_estimates(&local);
        assert_eq!(
            estimates.len(),
            local.inference.candidates.len(),
            "one material estimate per candidate"
        );
        for e in &estimates {
            assert_eq!(e.origin, Origin::Unidentifiable, "{e:?}");
            assert!(
                e.value.contains("pigment") && e.value.contains("frost"),
                "{e:?}"
            );
        }
        let kinds: Vec<&str> = local
            .material_alternatives
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert!(
            kinds.contains(&"pigment") && kinds.contains(&"frost"),
            "{kinds:?}"
        );
        assert!(
            local
                .inference
                .unidentifiable
                .iter()
                .any(|u| u.starts_with("material (")),
            "{:?}",
            local.inference.unidentifiable
        );
        assert!(
            local
                .inference
                .next_evidence
                .iter()
                .any(|n| n.contains("high-frequency backdrop")),
            "{:?}",
            local.inference.next_evidence
        );
        assert_eq!(
            local
                .inference
                .unidentifiable
                .iter()
                .filter(|u| u.starts_with("motion"))
                .count(),
            1
        );
    }

    #[test]
    fn each_material_alternative_is_a_recipe_that_resolves() {
        let frost = Node::new("material.frost")
            .with("role", ParamValue::text("elevated"))
            .with("opacity", ParamValue::number(0.7));
        let local = infer_capture(&capture(Some(frost)), &options(), &Limits::default()).unwrap();
        assert!(local.material_alternatives.len() >= 2);
        let mut resolve = ResolveOptions::default();
        resolve.capabilities.insert("backdrop".into());
        for (kind, recipe) in &local.material_alternatives {
            let design = recipe.resolve(&resolve, &Limits::default());
            assert!(design.is_ok(), "{kind}: {design:?}");
        }
    }
}
