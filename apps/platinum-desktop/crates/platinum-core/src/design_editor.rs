//! One candidate design recipe with undo and redo (SPEC-THEOREM-DESIGN-LAB-1.0 `DL-008`).
//!
//! Guided controls, the graph editor and direct manipulation in the Design Lab all edit the
//! same [`DesignEditor`]. Every change is a [`dl::Edit`] applied with [`dl::Recipe::apply`],
//! so a change that does not validate is refused and leaves the candidate as it was. A drag
//! is one gesture: its many small edits replace each other and undo as one step.
//!
//! The editor holds no appearance state. Staging, saving and activating stay with
//! [`crate::appearance::AppearanceStore`]; the editor only decides which recipe is current.

use crate::design::{DesignRefusal, dl};
use dl::graph::{ParamKind, ParamValue, Unit};
use dl::recipe::Edit;
use dl::{Limits, Recipe};

/// Undo steps kept (the oldest are dropped first).
pub const MAX_HISTORY: usize = 256;

/// The candidate recipe and its edit history.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignEditor {
    name: String,
    /// The published revision the candidate started from, used as the parent on save.
    parent: Option<String>,
    history: Vec<Recipe>,
    cursor: usize,
    /// The gesture whose edits currently replace the newest step.
    gesture: Option<String>,
}

/// The numeric range and unit an operator declares for one parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamRange {
    pub min: f64,
    pub max: f64,
    pub unit: Unit,
    /// The operator's default when the recipe leaves the parameter unset.
    pub default: Option<f64>,
}

impl DesignEditor {
    /// Start editing `recipe`, published as `parent` when it came from the library.
    pub fn new(name: impl Into<String>, recipe: Recipe, parent: Option<String>) -> Self {
        Self {
            name: name.into(),
            parent,
            history: vec![recipe],
            cursor: 0,
            gesture: None,
        }
    }

    /// The current candidate recipe.
    #[must_use]
    pub fn recipe(&self) -> &Recipe {
        &self.history[self.cursor]
    }

    /// The candidate's display name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The revision the candidate started from.
    #[must_use]
    pub fn parent(&self) -> Option<&str> {
        self.parent.as_deref()
    }

    /// Record that the candidate was saved as `revision`; later saves name it as parent.
    pub fn set_parent(&mut self, revision: Option<String>) {
        self.parent = revision;
    }

    /// Rename the candidate without adding an undo step.
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.cursor + 1 < self.history.len()
    }

    /// True when the candidate differs from where editing started.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.history[self.cursor] != self.history[0]
    }

    /// Apply one edit as its own undo step. A refused edit changes nothing.
    pub fn apply(&mut self, edit: &Edit) -> Result<&Recipe, DesignRefusal> {
        self.gesture = None;
        let next = self.checked(edit)?;
        self.push(next);
        Ok(self.recipe())
    }

    /// Apply one edit inside a gesture (a drag or a held key). The first edit of a gesture
    /// adds a step; later edits of the same gesture replace it, so the gesture undoes as one.
    pub fn apply_in_gesture(
        &mut self,
        gesture: &str,
        edit: &Edit,
    ) -> Result<&Recipe, DesignRefusal> {
        let next = self.checked(edit)?;
        if self.gesture.as_deref() == Some(gesture) && self.cursor > 0 {
            self.history.truncate(self.cursor + 1);
            self.history[self.cursor] = next;
        } else {
            self.push(next);
            self.gesture = Some(gesture.to_string());
        }
        Ok(self.recipe())
    }

    /// End the current gesture; the next edit starts a new undo step.
    pub fn end_gesture(&mut self) {
        self.gesture = None;
    }

    /// Replace the whole recipe as one undo step (applying a pattern, opening a starter).
    pub fn replace(&mut self, recipe: Recipe) -> Result<&Recipe, DesignRefusal> {
        recipe
            .validate(&Limits::default())
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
        self.gesture = None;
        self.push(recipe.normalized());
        Ok(self.recipe())
    }

    /// Step back. Returns false when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        self.gesture = None;
        if self.can_undo() {
            self.cursor -= 1;
            true
        } else {
            false
        }
    }

    /// Step forward. Returns false when there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        self.gesture = None;
        if self.can_redo() {
            self.cursor += 1;
            true
        } else {
            false
        }
    }

    fn checked(&self, edit: &Edit) -> Result<Recipe, DesignRefusal> {
        self.recipe()
            .apply(edit, &Limits::default())
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))
    }

    fn push(&mut self, recipe: Recipe) {
        self.history.truncate(self.cursor + 1);
        if self.history[self.cursor] == recipe {
            return;
        }
        self.history.push(recipe);
        if self.history.len() > MAX_HISTORY {
            let drop = self.history.len() - MAX_HISTORY;
            self.history.drain(..drop);
        }
        self.cursor = self.history.len() - 1;
    }
}

/// A literal number parameter of a node, or the operator's default when unset.
#[must_use]
pub fn number_param(recipe: &Recipe, node: &str, param: &str) -> Option<f64> {
    let n = recipe.graph.get(node)?;
    match n.params.get(param) {
        Some(ParamValue::Number { value, .. }) => Some(*value),
        Some(_) => None,
        None => param_range(recipe, node, param)?
            .default
            .filter(|v| v.is_finite()),
    }
}

/// A text parameter of a node.
#[must_use]
pub fn text_param<'a>(recipe: &'a Recipe, node: &str, param: &str) -> Option<&'a str> {
    match recipe.graph.get(node)?.params.get(param)? {
        ParamValue::Text { value } => Some(value),
        _ => None,
    }
}

/// The declared range of a numeric parameter of a node's operator.
#[must_use]
pub fn param_range(recipe: &Recipe, node: &str, param: &str) -> Option<ParamRange> {
    let n = recipe.graph.get(node)?;
    let op = dl::graph::operator(&n.op, n.version)?;
    let def = op.params.iter().find(|p| p.name == param)?;
    match def.kind {
        ParamKind::Number { unit, min, max } => Some(ParamRange {
            min,
            max,
            unit,
            default: def.default,
        }),
        _ => None,
    }
}

/// A `SetParam` edit that sets a number in the parameter's declared unit, clamped to its
/// declared range. `None` when the node has no such numeric parameter.
#[must_use]
pub fn set_number(recipe: &Recipe, node: &str, param: &str, value: f64) -> Option<Edit> {
    let range = param_range(recipe, node, param)?;
    if !value.is_finite() {
        return None;
    }
    let value = value.clamp(range.min, range.max);
    let unit = match range.unit {
        Unit::None => None,
        unit => Some(unit),
    };
    Some(Edit::SetParam {
        node: node.to_string(),
        param: param.to_string(),
        value: ParamValue::Number { value, unit },
    })
}

/// Turn the nodes behind one role's slots into a reusable pattern (spec section 6,
/// "Understand"): one step per node the role uses, dependencies first, with the node's
/// current values as literals, then one bind step per slot. Applying the pattern to another
/// recipe recreates the same relationships for the same role.
pub fn pattern_from_role(
    recipe: &Recipe,
    role: dl::Role,
    id: &str,
    name: &str,
) -> Result<dl::pattern::Pattern, DesignRefusal> {
    use dl::pattern::{Arg, PATTERN_SCHEMA, Pattern, Step};
    use dl::recipe::Slot;
    use std::collections::{BTreeMap, BTreeSet};

    let slots = [Slot::Shape, Slot::Material, Slot::Elevation, Slot::Motion];
    let bound: Vec<(Slot, String)> = slots
        .iter()
        .filter_map(|slot| recipe.binding(role, *slot).map(|(node, _)| (*slot, node)))
        .collect();
    if bound.is_empty() {
        return Err(DesignRefusal::Invalid(format!(
            "{} has no bound shape, material, elevation or motion to save",
            role.as_str()
        )));
    }
    fn visit(recipe: &Recipe, node: &str, seen: &mut BTreeSet<String>, order: &mut Vec<String>) {
        if !seen.insert(node.to_string()) {
            return;
        }
        if let Some(n) = recipe.graph.get(node) {
            for value in n.params.values() {
                if let ParamValue::Ref { node: dep } = value {
                    visit(recipe, dep, seen, order);
                }
            }
        }
        order.push(node.to_string());
    }
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for (_, node) in &bound {
        visit(recipe, node, &mut seen, &mut order);
    }
    let mut steps: Vec<Step> = order
        .iter()
        .filter_map(|id| recipe.graph.get(id).map(|n| (id, n)))
        .map(|(id, n)| Step::Node {
            node: id.clone(),
            op: n.op.clone(),
            params: n
                .params
                .iter()
                .map(|(k, v)| (k.clone(), Arg::lit(v.clone())))
                .collect(),
        })
        .collect();
    steps.extend(bound.iter().map(|(slot, node)| Step::Bind {
        role,
        slot: *slot,
        node: node.clone(),
    }));
    let pattern = Pattern {
        schema: PATTERN_SCHEMA.into(),
        id: id.to_string(),
        name: name.to_string(),
        version: 1,
        context: format!("The {} role as designed in {}.", role.as_str(), recipe.name),
        forces: Vec::new(),
        construction: format!(
            "Recreate the shape, material, elevation and motion bound to {} with the same values.",
            role.as_str()
        ),
        params: BTreeMap::new(),
        applies_to: [role].into_iter().collect(),
        invariants: Vec::new(),
        related: Vec::new(),
        alternatives: Vec::new(),
        checks: Vec::new(),
        provenance: format!(
            "saved from recipe `{}` in the Platinum Design Lab",
            recipe.name
        ),
        depends_on: Vec::new(),
        steps,
    };
    pattern
        .validate(&Limits::default())
        .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
    Ok(pattern)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radius(editor: &DesignEditor) -> f64 {
        number_param(editor.recipe(), "surface.shape", "radius").unwrap()
    }

    #[test]
    fn edits_undo_and_redo_in_order() {
        let mut editor = DesignEditor::new("Calm", Recipe::calm(), None);
        assert_eq!(radius(&editor), 14.0);
        let edit = set_number(editor.recipe(), "surface.shape", "radius", 20.0).unwrap();
        editor.apply(&edit).unwrap();
        assert_eq!(radius(&editor), 20.0);
        assert!(editor.is_modified());
        assert!(editor.undo());
        assert_eq!(radius(&editor), 14.0);
        assert!(!editor.is_modified());
        assert!(editor.redo());
        assert_eq!(radius(&editor), 20.0);
        assert!(!editor.redo());
    }

    #[test]
    fn a_gesture_undoes_as_one_step() {
        let mut editor = DesignEditor::new("Calm", Recipe::calm(), None);
        for r in [15.0, 17.0, 23.0] {
            let edit = set_number(editor.recipe(), "surface.shape", "radius", r).unwrap();
            editor.apply_in_gesture("corner", &edit).unwrap();
        }
        editor.end_gesture();
        assert_eq!(radius(&editor), 23.0);
        assert!(editor.undo());
        assert_eq!(radius(&editor), 14.0);
        assert!(!editor.can_undo());
    }

    #[test]
    fn a_refused_edit_changes_nothing() {
        let mut editor = DesignEditor::new("Calm", Recipe::calm(), None);
        let before = editor.clone();
        let bad = Edit::SetParam {
            node: "surface.shape".into(),
            param: "radius".into(),
            value: ParamValue::number(f64::NAN),
        };
        assert!(editor.apply(&bad).is_err());
        assert_eq!(editor, before);
        let missing = Edit::SetParam {
            node: "no.such.node".into(),
            param: "radius".into(),
            value: ParamValue::px(3.0),
        };
        assert!(editor.apply(&missing).is_err());
        assert_eq!(editor, before);
    }

    #[test]
    fn a_new_edit_after_undo_drops_the_redo_branch() {
        let mut editor = DesignEditor::new("Calm", Recipe::calm(), None);
        let a = set_number(editor.recipe(), "surface.shape", "radius", 20.0).unwrap();
        editor.apply(&a).unwrap();
        editor.undo();
        let b = set_number(editor.recipe(), "control.shape", "radius", 4.0).unwrap();
        editor.apply(&b).unwrap();
        assert!(!editor.can_redo());
        assert_eq!(radius(&editor), 14.0);
        assert_eq!(
            number_param(editor.recipe(), "control.shape", "radius"),
            Some(4.0)
        );
    }

    #[test]
    fn set_number_clamps_to_the_declared_range_and_unit() {
        let recipe = Recipe::calm();
        let edit = set_number(&recipe, "light", "intensity", 9.0).unwrap();
        match edit {
            Edit::SetParam {
                value: ParamValue::Number { value, unit },
                ..
            } => {
                assert_eq!(value, 2.0);
                assert_eq!(unit, Some(Unit::Ratio));
            }
            other => panic!("unexpected edit {other:?}"),
        }
        assert_eq!(number_param(&recipe, "light", "angle"), Some(90.0));
        assert!(set_number(&recipe, "palette", "canvas", 1.0).is_none());
    }

    #[test]
    fn a_role_becomes_a_pattern_that_recreates_it() {
        let mut recipe = Recipe::calm();
        let edit = set_number(&recipe, "surface.shape", "radius", 22.0).unwrap();
        recipe = recipe.apply(&edit, &Limits::default()).unwrap();
        let pattern =
            pattern_from_role(&recipe, dl::Role::Composer, "my-composer", "My composer").unwrap();
        // The elevation's lighting reference comes before the elevation that uses it.
        let order: Vec<&str> = pattern
            .steps
            .iter()
            .filter_map(|s| match s {
                dl::pattern::Step::Node { node, .. } => Some(node.as_str()),
                _ => None,
            })
            .collect();
        let light = order.iter().position(|n| *n == "light").unwrap();
        let elevation = order
            .iter()
            .position(|n| *n == "surface.elevation")
            .unwrap();
        assert!(light < elevation);

        let mut other = Recipe::calm();
        let edit = set_number(&other, "surface.shape", "radius", 4.0).unwrap();
        other = other.apply(&edit, &Limits::default()).unwrap();
        let (applied, _) = dl::pattern::apply_patterns(
            &other,
            &[(&pattern, std::collections::BTreeMap::new())],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(
            number_param(&applied, "surface.shape", "radius"),
            Some(22.0)
        );
        assert!(pattern_from_role(&Recipe::calm(), dl::Role::Status, "x", "x").is_ok());
    }
}
