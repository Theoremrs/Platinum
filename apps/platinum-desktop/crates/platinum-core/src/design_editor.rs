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

/// One slot a [`RoleComposition`] changes: what the role draws there now and after.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotChange {
    pub slot: dl::recipe::Slot,
    /// The node the role draws now and the role it inherits it from, if any; `None` when
    /// nothing is bound.
    pub before: Option<(dl::graph::Node, Option<dl::Role>)>,
    pub after: dl::graph::Node,
}

/// A result for one captured role, composed onto the recipe being edited (`DL-011`).
///
/// An inferred recipe is built on its own prior, with a palette and global pins fitted to the
/// capture. Composing takes only what the result sets on the captured role: the nodes it
/// binds there (with any inputs the recipe does not have yet) and its role-scoped colour
/// pins. The palette, lighting, global pins and every other role's own bindings stay as
/// they are; inputs the recipe already has, such as the light, stay the recipe's own.
/// Replacing the whole recipe remains a separate, explicit choice.
#[derive(Debug, Clone, PartialEq)]
pub struct RoleComposition {
    pub role: dl::Role,
    pub edits: Vec<Edit>,
    pub changes: Vec<SlotChange>,
    /// The role-scoped colour pins the result sets.
    pub pins: Vec<dl::recipe::PinRecord>,
    /// Other roles that draw a changed slot through inheritance from `role`.
    pub inherited_by: std::collections::BTreeSet<dl::Role>,
}

impl RoleComposition {
    /// Apply the composition to `recipe`, validating every edit.
    pub fn apply(&self, recipe: &Recipe) -> Result<Recipe, DesignRefusal> {
        let limits = Limits::default();
        self.edits.iter().try_fold(recipe.clone(), |r, edit| {
            r.apply(edit, &limits)
                .map_err(|e| DesignRefusal::Invalid(e.to_string()))
        })
    }
}

/// Plan composing what `result` sets on `role` onto `current`. See [`RoleComposition`].
///
/// A slot whose node already matches is left alone, so it keeps sharing whatever it shares.
pub fn compose_role(
    current: &Recipe,
    result: &Recipe,
    role: dl::Role,
) -> Result<RoleComposition, DesignRefusal> {
    use dl::recipe::{Scope, Slot};
    use std::collections::{BTreeMap, BTreeSet};

    let set: Vec<(Slot, String)> = result
        .roles
        .get(&role)
        .map(|b| b.slots.iter().map(|(s, n)| (*s, n.clone())).collect())
        .unwrap_or_default();
    let set_pins: Vec<&dl::recipe::PinRecord> = result
        .pins
        .iter()
        .filter(|p| p.scope == Scope::Role(role))
        .collect();
    if set.is_empty() && set_pins.is_empty() {
        return Err(DesignRefusal::Invalid(format!(
            "this result sets nothing on {}",
            role.as_str()
        )));
    }

    // What the role draws now in each slot the result sets, and what it would draw.
    let mut changes = Vec::new();
    let mut bound: Vec<(Slot, String)> = Vec::new();
    for (slot, id) in set {
        let after = result.graph.get(&id).cloned().ok_or_else(|| {
            DesignRefusal::Invalid(format!("this result binds {id}, which it does not define"))
        })?;
        let before = current
            .binding(role, slot)
            .and_then(|(n, from)| current.graph.get(&n).map(|node| (node.clone(), from)));
        if before.as_ref().map(|(node, _)| node) != Some(&after) {
            changes.push(SlotChange {
                slot,
                before,
                after,
            });
            bound.push((slot, id));
        }
    }

    // Roles that draw a changed slot by walking up the inheritance chain to `role`.
    let mut inherited_by = BTreeSet::new();
    for change in &changes {
        for other in dl::Role::ALL {
            let mut at = Some(other);
            while let Some(r) = at {
                if r == role {
                    if other != role {
                        inherited_by.insert(other);
                    }
                    break;
                }
                let binds = current
                    .roles
                    .get(&r)
                    .is_some_and(|b| b.slots.contains_key(&change.slot));
                if binds || change.slot == Slot::Elevation {
                    break;
                }
                at = r.parent();
            }
        }
    }

    // The changed slots' nodes and their inputs, inputs first.
    let deps = dl::graph::dependencies(&result.graph);
    fn visit(
        id: &str,
        deps: &BTreeMap<String, BTreeSet<String>>,
        seen: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) {
        if !seen.insert(id.to_string()) {
            return;
        }
        for dep in deps.get(id).into_iter().flatten() {
            visit(dep, deps, seen, order);
        }
        order.push(id.to_string());
    }
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for (_, node) in &bound {
        visit(node, &deps, &mut seen, &mut order);
    }

    // A node of the current recipe that only `role` draws from: nothing else binds or
    // references it, and it is not the palette or the light.
    let current_deps = dl::graph::dependencies(&current.graph);
    let only_role_uses = |id: &str| {
        current.palette != id
            && current.lighting.as_deref() != Some(id)
            && current
                .roles
                .iter()
                .all(|(r, b)| *r == role || b.slots.values().all(|n| n != id))
            && current_deps
                .iter()
                .all(|(from, ins)| from == id || !ins.contains(id))
    };
    // `base`, or `base.2`, `base.3`, ...: the first id this composition has not taken that
    // the current recipe lacks or only `role` uses. Nothing else's node is overwritten.
    let free = |base: &str, assigned: &BTreeSet<String>| -> String {
        (1..)
            .map(|k| {
                if k == 1 {
                    base.to_string()
                } else {
                    format!("{base}.{k}")
                }
            })
            .find(|id| {
                !assigned.contains(id) && (!current.graph.contains_key(id) || only_role_uses(id))
            })
            .expect("an unused id exists")
    };
    let mut assigned: BTreeSet<String> = BTreeSet::new();
    let mut rename: BTreeMap<String, String> = BTreeMap::new();
    let mut edits = Vec::new();
    for id in &order {
        let node = result.graph.get(id).ok_or_else(|| {
            DesignRefusal::Invalid(format!("this result uses {id}, which it does not define"))
        })?;
        let slot = bound.iter().find(|(_, n)| n == id).map(|(s, _)| *s);
        let target = match slot {
            // The current recipe already has this exact node: draw from it.
            _ if current.graph.get(id) == Some(node) => {
                rename.insert(id.clone(), id.clone());
                continue;
            }
            // The role's own node, under the role's name.
            Some(slot) => free(&format!("{}.{}", role.as_str(), slot.as_str()), &assigned),
            // An input the recipe already has (the light, a shared scale) stays its own.
            None if current.graph.contains_key(id) => continue,
            None => free(id, &assigned),
        };
        assigned.insert(target.clone());
        rename.insert(id.clone(), target.clone());
        let mut value = node.clone();
        for param in value.params.values_mut() {
            match param {
                ParamValue::Ref { node } => {
                    if let Some(to) = rename.get(node) {
                        *node = to.clone();
                    }
                }
                ParamValue::Expr { expr, .. } => rename_ports(expr, &rename),
                ParamValue::Number { .. } | ParamValue::Text { .. } => {}
            }
        }
        edits.push(Edit::AddNode {
            node: target,
            value,
        });
    }
    edits.extend(bound.iter().map(|(slot, id)| Edit::Bind {
        role,
        slot: *slot,
        node: Some(rename[id].clone()),
    }));

    // A pin the result sets for one scheme keeps the recipe's pin for the other.
    let pins: Vec<dl::recipe::PinRecord> = set_pins
        .into_iter()
        .filter_map(|p| {
            let existing = current
                .pins
                .iter()
                .find(|c| c.scope == p.scope && c.role == p.role);
            let mut merged = existing.cloned().unwrap_or_else(|| p.clone());
            merged.pin.light = p.pin.light.clone().or(merged.pin.light);
            merged.pin.dark = p.pin.dark.clone().or(merged.pin.dark);
            (existing != Some(&merged)).then_some(merged)
        })
        .collect();
    edits.extend(pins.iter().map(|p| Edit::Pin {
        scope: p.scope.clone(),
        role: p.role,
        pin: Some(p.pin.clone()),
    }));
    Ok(RoleComposition {
        role,
        edits,
        changes,
        pins,
        inherited_by,
    })
}

/// Point an expression's ports at renamed nodes.
fn rename_ports(expr: &mut dl::expr::Expr, rename: &std::collections::BTreeMap<String, String>) {
    use dl::expr::Expr;
    match expr {
        Expr::Port { node } => {
            if let Some(to) = rename.get(node) {
                *node = to.clone();
            }
        }
        Expr::Const { .. } | Expr::Var { .. } => {}
        Expr::Add { a, b }
        | Expr::Sub { a, b }
        | Expr::Mul { a, b }
        | Expr::Div { a, b }
        | Expr::Min { a, b }
        | Expr::Max { a, b } => {
            rename_ports(a, rename);
            rename_ports(b, rename);
        }
        Expr::Clamp { x, lo, hi } => {
            rename_ports(x, rename);
            rename_ports(lo, rename);
            rename_ports(hi, rename);
        }
        Expr::Lerp { a, b, t } => {
            rename_ports(a, rename);
            rename_ports(b, rename);
            rename_ports(t, rename);
        }
        Expr::Noise { x, .. } => rename_ports(x, rename),
    }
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

    /// A result fitted to a capture of `role`, built like an inferred recipe: on its own
    /// prior with a fitted palette and global pins, its role nodes under shared ids.
    fn fitted(role: dl::Role, radius: f64, height: Option<f64>) -> Recipe {
        use dl::graph::Node;
        use dl::palette::{ColorRole, Pin};
        use dl::recipe::{Scope, Slot};
        let limits = Limits::default();
        let mut elevation = Node::new("elevation")
            .with("level", ParamValue::text("floating"))
            .with("lighting", ParamValue::reference("light"));
        if let Some(h) = height {
            elevation = elevation.with("height", ParamValue::px(h));
        }
        let edits = [
            Edit::SetParam {
                node: "palette".into(),
                param: "canvas".into(),
                value: ParamValue::text("#20304a"),
            },
            Edit::SetParam {
                node: "light".into(),
                param: "angle".into(),
                value: ParamValue::number(30.0),
            },
            Edit::Pin {
                scope: Scope::Global,
                role: ColorRole::Canvas,
                pin: Some(Pin::both("#20304a")),
            },
            Edit::AddNode {
                node: "inferred.shape".into(),
                value: Node::new("shape.rounded_rect").with("radius", ParamValue::px(radius)),
            },
            Edit::AddNode {
                node: "inferred.material".into(),
                value: Node::new("material.frost")
                    .with("role", ParamValue::text("elevated"))
                    .with("opacity", ParamValue::number(0.7)),
            },
            Edit::AddNode {
                node: "inferred.elevation".into(),
                value: elevation,
            },
            Edit::Bind {
                role,
                slot: Slot::Shape,
                node: Some("inferred.shape".into()),
            },
            Edit::Bind {
                role,
                slot: Slot::Material,
                node: Some("inferred.material".into()),
            },
            Edit::Bind {
                role,
                slot: Slot::Elevation,
                node: Some("inferred.elevation".into()),
            },
            Edit::Pin {
                scope: Scope::Role(role),
                role: ColorRole::Elevated,
                pin: Some(Pin {
                    light: Some("#e8eef6".into()),
                    dark: None,
                }),
            },
        ];
        edits
            .iter()
            .fold(Recipe::calm(), |r, e| r.apply(e, &limits).unwrap())
    }

    fn resolved(recipe: &Recipe) -> dl::ResolvedDesign {
        recipe
            .resolve(&dl::ResolveOptions::default(), &Limits::default())
            .unwrap()
    }

    /// `DL-011`: composing a capture of the composer changes the composer and the roles
    /// that inherit from it, and nothing else: not the palette, the light, the global pins
    /// or the popover that shared the composer's nodes.
    #[test]
    fn composing_a_capture_changes_only_its_role() {
        use dl::Role;
        let current = Recipe::calm();
        let result = fitted(Role::Composer, 3.0, Some(9.0));
        // Positive control: the result's own prior differs from the recipe being edited.
        assert_ne!(result.graph["palette"], current.graph["palette"]);
        assert_ne!(result.graph["light"], current.graph["light"]);

        let plan = compose_role(&current, &result, Role::Composer).unwrap();
        let slots: Vec<_> = plan.changes.iter().map(|c| c.slot).collect();
        assert_eq!(
            slots,
            [
                dl::recipe::Slot::Shape,
                dl::recipe::Slot::Material,
                dl::recipe::Slot::Elevation
            ]
        );
        assert_eq!(plan.inherited_by, [Role::Input].into_iter().collect());
        let composed = plan.apply(&current).unwrap();
        assert_eq!(composed.graph["palette"], current.graph["palette"]);
        assert_eq!(composed.graph["light"], current.graph["light"]);
        let global = |r: &Recipe| -> Vec<dl::recipe::PinRecord> {
            r.pins
                .iter()
                .filter(|p| p.scope == dl::recipe::Scope::Global)
                .cloned()
                .collect()
        };
        assert!(!global(&result).is_empty(), "the result pins the canvas");
        assert_eq!(global(&composed), global(&current));

        let (before, after) = (resolved(&current), resolved(&composed));
        let changed: Vec<Role> = Role::ALL
            .into_iter()
            .filter(|r| before.roles[r] != after.roles[r])
            .collect();
        assert_eq!(changed, [Role::Composer, Role::Input]);
        let fitted = resolved(&result);
        let composer = &after.roles[&Role::Composer];
        assert_eq!(composer.shape, fitted.roles[&Role::Composer].shape);
        assert_eq!(composer.material, fitted.roles[&Role::Composer].material);
        // The elevation is the capture's, lit by the recipe's own light.
        let (node, _) = composed
            .binding(Role::Composer, dl::recipe::Slot::Elevation)
            .unwrap();
        assert_eq!(
            composed.graph[&node].params["lighting"],
            ParamValue::reference("light")
        );
        assert_eq!(composed.graph[&node].params["height"], ParamValue::px(9.0));
    }

    /// Two captures fitted with the same node ids compose onto two roles without the
    /// second overwriting the first, and recomposing a role replaces its node outright:
    /// a parameter the new capture leaves out does not survive from the old one.
    #[test]
    fn composed_roles_keep_their_own_nodes() {
        use dl::Role;
        use dl::recipe::Slot;
        let first = compose_role(
            &Recipe::calm(),
            &fitted(Role::Composer, 3.0, Some(9.0)),
            Role::Composer,
        )
        .unwrap()
        .apply(&Recipe::calm())
        .unwrap();
        let composer = resolved(&first).roles[&Role::Composer].clone();

        let second = compose_role(&first, &fitted(Role::Popover, 20.0, None), Role::Popover)
            .unwrap()
            .apply(&first)
            .unwrap();
        assert_eq!(resolved(&second).roles[&Role::Composer], composer);

        let again =
            compose_role(&second, &fitted(Role::Composer, 5.0, None), Role::Composer).unwrap();
        let again = again.apply(&second).unwrap();
        let (node, _) = again.binding(Role::Composer, Slot::Elevation).unwrap();
        assert_eq!(node, "composer.elevation", "the role's node is reused");
        assert!(
            !again.graph[&node].params.contains_key("height"),
            "{:?}",
            again.graph[&node]
        );
        assert_eq!(number_param(&again, "composer.shape", "radius"), Some(5.0));
        assert_eq!(
            again.graph.len(),
            second.graph.len(),
            "no node is left behind"
        );
    }

    /// A result that pins one scheme keeps the recipe's pin for the other; one that sets
    /// nothing on the role is refused; a slot that already matches is left alone.
    #[test]
    fn composing_merges_pins_and_skips_what_matches() {
        use dl::Role;
        use dl::palette::{ColorRole, Pin};
        use dl::recipe::Scope;
        let limits = Limits::default();
        let current = Recipe::calm()
            .apply(
                &Edit::Pin {
                    scope: Scope::Role(Role::Composer),
                    role: ColorRole::Elevated,
                    pin: Some(Pin::both("#111111")),
                },
                &limits,
            )
            .unwrap();
        let plan =
            compose_role(&current, &fitted(Role::Composer, 3.0, None), Role::Composer).unwrap();
        let composed = plan.apply(&current).unwrap();
        let pin = composed
            .pins
            .iter()
            .find(|p| p.scope == Scope::Role(Role::Composer))
            .unwrap();
        assert_eq!(pin.pin.light.as_deref(), Some("#e8eef6"));
        assert_eq!(pin.pin.dark.as_deref(), Some("#111111"));

        assert!(compose_role(&current, &Recipe::calm(), Role::Status).is_err());
        let same = compose_role(&Recipe::calm(), &Recipe::calm(), Role::Composer).unwrap();
        assert!(same.changes.is_empty() && same.edits.is_empty(), "{same:?}");
    }
}
