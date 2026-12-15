//! Patterns: executable, ordered design procedures (PL-006, DL-003).
//!
//! After Christopher Alexander, a pattern names a context, the forces in
//! play, and a constructive solution, and relates to larger and smaller
//! patterns. Here the construction is an ordered list of [`Step`]s that edit
//! a recipe through the same validated [`Edit`] operations every other
//! authoring level uses. A generative sequence ([`unfold`]) applies patterns
//! one step at a time so it stays inspectable, interruptible and reversible.
//! The starter patterns are authored by this project; they are not a
//! transcription of Alexander's book.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::canonical::content_id;
use crate::error::{DesignError, DesignResult};
use crate::graph::{operator, Node, NodeId, ParamValue};
use crate::limits::Limits;
use crate::palette::{ColorRole, Pin};
use crate::recipe::{Edit, PatternApplication, Recipe, Role, Scope, Slot};

pub const PATTERN_SCHEMA: &str = "theorem.design-pattern/1";

/// A step argument: a literal or a pattern parameter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "arg", rename_all = "snake_case")]
pub enum Arg {
    Literal { value: ParamValue },
    Param { name: String },
}

impl Arg {
    pub fn lit(value: ParamValue) -> Self {
        Arg::Literal { value }
    }
    pub fn param(name: &str) -> Self {
        Arg::Param { name: name.into() }
    }
}

/// One constructive step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// Ensure a node with this operator exists (replacing one with a different
    /// operator) and set the listed parameters.
    Node {
        node: NodeId,
        op: String,
        #[serde(default)]
        params: BTreeMap<String, Arg>,
    },
    Bind {
        role: Role,
        slot: Slot,
        node: NodeId,
    },
    Unbind {
        role: Role,
        slot: Slot,
    },
    Pin {
        scope: Scope,
        role: ColorRole,
        pin: Pin,
    },
    Require {
        capability: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternParam {
    pub default: ParamValue,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    pub schema: String,
    /// Stable slug.
    pub id: String,
    pub name: String,
    pub version: u32,
    pub context: String,
    pub forces: Vec<String>,
    pub construction: String,
    #[serde(default)]
    pub params: BTreeMap<String, PatternParam>,
    pub applies_to: BTreeSet<Role>,
    /// Statements that must hold after application; checked by validators.
    #[serde(default)]
    pub invariants: Vec<String>,
    /// Patterns this one composes with (larger or smaller).
    #[serde(default)]
    pub related: Vec<String>,
    /// Patterns that answer the same context differently.
    #[serde(default)]
    pub alternatives: Vec<String>,
    /// Checks a validator should run (names from the validation vocabulary).
    #[serde(default)]
    pub checks: Vec<String>,
    pub provenance: String,
    /// Exact dependencies: patterns this one was composed from (id, content id).
    #[serde(default)]
    pub depends_on: Vec<(String, String)>,
    pub steps: Vec<Step>,
}

/// A conflict between two patterns in one composition: both set the same
/// target to different values. The later application is kept and the
/// conflict is reported; nothing is resolved silently.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub target: String,
    pub earlier: String,
    pub later: String,
    pub earlier_value: String,
    pub later_value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompositionDiagnostic {
    Conflict(Conflict),
    /// The pattern does not declare the role it touched in `applies_to`.
    OutsideApplicability {
        pattern: String,
        role: Role,
    },
    /// A node was replaced because its operator differed.
    Replaced {
        pattern: String,
        node: NodeId,
        old_op: String,
        new_op: String,
    },
}

/// One stage in an unfolding: the recipe after a step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    pub pattern: String,
    pub step: usize,
    pub label: String,
    pub recipe: Recipe,
}

/// An ordered, reversible generative sequence. `stages[0]` is the base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unfolding {
    pub stages: Vec<Stage>,
    pub diagnostics: Vec<CompositionDiagnostic>,
}

impl Unfolding {
    pub fn base(&self) -> &Recipe {
        &self.stages[0].recipe
    }
    pub fn result(&self) -> &Recipe {
        &self.stages[self.stages.len() - 1].recipe
    }
    /// The recipe after `n` steps (0 = base). Interrupting at any stage
    /// yields a valid recipe; stepping back is indexing.
    pub fn at(&self, n: usize) -> &Recipe {
        &self.stages[n.min(self.stages.len() - 1)].recipe
    }
    pub fn conflicts(&self) -> impl Iterator<Item = &Conflict> {
        self.diagnostics.iter().filter_map(|d| match d {
            CompositionDiagnostic::Conflict(c) => Some(c),
            _ => None,
        })
    }
}

impl Pattern {
    pub fn content_id(&self) -> DesignResult<String> {
        content_id(self)
    }

    pub fn validate(&self, limits: &Limits) -> DesignResult<()> {
        if self.schema != PATTERN_SCHEMA {
            return Err(DesignError::Schema {
                expected: PATTERN_SCHEMA.into(),
                found: self.schema.clone(),
            });
        }
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(DesignError::PatternStep {
                pattern: self.id.clone(),
                step: 0,
                reason: "id must be a lowercase slug".into(),
            });
        }
        limits.check("pattern steps", self.steps.len(), limits.max_steps)?;
        for text in [
            &self.name,
            &self.context,
            &self.construction,
            &self.provenance,
        ] {
            limits.check("pattern text length", text.len(), limits.max_text_len)?;
        }
        for (i, step) in self.steps.iter().enumerate() {
            let fail = |reason: String| DesignError::PatternStep {
                pattern: self.id.clone(),
                step: i,
                reason,
            };
            match step {
                Step::Node { op, params, .. } => {
                    let def =
                        operator(op, 1).ok_or_else(|| fail(format!("unknown operator `{op}`")))?;
                    for (name, arg) in params {
                        if !def.params.iter().any(|p| p.name == name) {
                            return Err(fail(format!("operator `{op}` has no parameter `{name}`")));
                        }
                        if let Arg::Param { name: p } = arg {
                            if !self.params.contains_key(p) {
                                return Err(fail(format!("undeclared pattern parameter `{p}`")));
                            }
                        }
                    }
                }
                Step::Require { capability } if capability.is_empty() => {
                    return Err(fail("empty capability".into()));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn arg_value(
        &self,
        arg: &Arg,
        bound: &BTreeMap<String, ParamValue>,
    ) -> DesignResult<ParamValue> {
        match arg {
            Arg::Literal { value } => Ok(value.clone()),
            Arg::Param { name } => bound
                .get(name)
                .or_else(|| self.params.get(name).map(|p| &p.default))
                .cloned()
                .ok_or_else(|| DesignError::PatternStep {
                    pattern: self.id.clone(),
                    step: 0,
                    reason: format!("unbound parameter `{name}`"),
                }),
        }
    }

    /// Compose this pattern's ordered steps after `others`' into a new named
    /// pattern (PL-006). The result depends on the exact revisions used.
    pub fn compose(
        id: &str,
        name: &str,
        context: &str,
        parts: &[&Pattern],
        limits: &Limits,
    ) -> DesignResult<Pattern> {
        let mut params = BTreeMap::new();
        let mut steps = Vec::new();
        let mut applies_to = BTreeSet::new();
        let mut depends_on = Vec::new();
        let mut forces = Vec::new();
        for p in parts {
            p.validate(limits)?;
            depends_on.push((p.id.clone(), p.content_id()?));
            applies_to.extend(p.applies_to.iter().copied());
            forces.extend(p.forces.iter().cloned());
            for (k, v) in &p.params {
                // Namespaced so parts never capture each other's parameters.
                params.insert(format!("{}.{}", p.id, k), v.clone());
            }
            for step in &p.steps {
                let mut s = step.clone();
                if let Step::Node { params: args, .. } = &mut s {
                    for arg in args.values_mut() {
                        if let Arg::Param { name } = arg {
                            *name = format!("{}.{}", p.id, name);
                        }
                    }
                }
                steps.push(s);
            }
        }
        forces.dedup();
        let composed = Pattern {
            schema: PATTERN_SCHEMA.into(),
            id: id.into(),
            name: name.into(),
            version: 1,
            context: context.into(),
            forces,
            construction: format!(
                "Apply in order: {}",
                parts
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", then ")
            ),
            params,
            applies_to,
            invariants: parts
                .iter()
                .flat_map(|p| p.invariants.iter().cloned())
                .collect(),
            related: parts.iter().map(|p| p.id.clone()).collect(),
            alternatives: Vec::new(),
            checks: parts
                .iter()
                .flat_map(|p| p.checks.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            provenance: "composed".into(),
            depends_on,
            steps,
        };
        composed.validate(limits)?;
        Ok(composed)
    }
}

/// Translate one step to edits against `recipe`.
fn step_edits(
    pattern: &Pattern,
    step: &Step,
    bound: &BTreeMap<String, ParamValue>,
    recipe: &Recipe,
    diagnostics: &mut Vec<CompositionDiagnostic>,
) -> DesignResult<Vec<Edit>> {
    Ok(match step {
        Step::Node { node, op, params } => {
            let mut edits = Vec::new();
            let mut fresh = match recipe.graph.get(node) {
                Some(existing) if existing.op == *op => existing.clone(),
                Some(existing) => {
                    diagnostics.push(CompositionDiagnostic::Replaced {
                        pattern: pattern.id.clone(),
                        node: node.clone(),
                        old_op: existing.op.clone(),
                        new_op: op.clone(),
                    });
                    Node::new(op)
                }
                None => Node::new(op),
            };
            for (name, arg) in params {
                fresh
                    .params
                    .insert(name.clone(), pattern.arg_value(arg, bound)?);
            }
            fresh.pattern = Some(pattern.id.clone());
            edits.push(Edit::AddNode {
                node: node.clone(),
                value: fresh,
            });
            edits
        }
        Step::Bind { role, slot, node } => vec![Edit::Bind {
            role: *role,
            slot: *slot,
            node: Some(node.clone()),
        }],
        Step::Unbind { role, slot } => vec![Edit::Bind {
            role: *role,
            slot: *slot,
            node: None,
        }],
        Step::Pin { scope, role, pin } => vec![Edit::Pin {
            scope: scope.clone(),
            role: *role,
            pin: Some(pin.clone()),
        }],
        Step::Require { .. } => Vec::new(),
    })
}

fn step_targets(
    pattern: &Pattern,
    step: &Step,
    bound: &BTreeMap<String, ParamValue>,
) -> Vec<(String, String)> {
    let show = |v: &ParamValue| serde_json::to_string(v).unwrap_or_default();
    match step {
        Step::Node { node, op, params } => {
            let mut out = vec![(format!("node:{node}.op"), op.clone())];
            for (name, arg) in params {
                if let Ok(v) = pattern.arg_value(arg, bound) {
                    out.push((format!("node:{node}.{name}"), show(&v)));
                }
            }
            out
        }
        Step::Bind { role, slot, node } => vec![(
            format!("bind:{}.{}", role.as_str(), slot.as_str()),
            node.clone(),
        )],
        Step::Unbind { role, slot } => vec![(
            format!("bind:{}.{}", role.as_str(), slot.as_str()),
            "none".into(),
        )],
        Step::Pin { scope, role, pin } => vec![(
            format!("pin:{}.{}", scope.label(), role.as_str()),
            serde_json::to_string(pin).unwrap_or_default(),
        )],
        Step::Require { .. } => Vec::new(),
    }
}

/// Apply patterns in order, one step per stage. Deterministic: the same base,
/// patterns and bindings give the same stages and diagnostics.
pub fn unfold(
    base: &Recipe,
    applications: &[(&Pattern, BTreeMap<String, ParamValue>)],
    limits: &Limits,
) -> DesignResult<Unfolding> {
    base.validate(limits)?;
    let mut stages = vec![Stage {
        pattern: String::new(),
        step: 0,
        label: "base".into(),
        recipe: base.clone(),
    }];
    let mut diagnostics = Vec::new();
    let mut written: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut current = base.clone();
    for (pattern, bound) in applications {
        pattern.validate(limits)?;
        for name in bound.keys() {
            if !pattern.params.contains_key(name) {
                return Err(DesignError::PatternStep {
                    pattern: pattern.id.clone(),
                    step: 0,
                    reason: format!("unknown parameter `{name}`"),
                });
            }
        }
        for (i, step) in pattern.steps.iter().enumerate() {
            if let Step::Bind { role, .. } | Step::Unbind { role, .. } = step {
                if !pattern.applies_to.contains(role) {
                    diagnostics.push(CompositionDiagnostic::OutsideApplicability {
                        pattern: pattern.id.clone(),
                        role: *role,
                    });
                }
            }
            for (target, value) in step_targets(pattern, step, bound) {
                if let Some((earlier, earlier_value)) = written.get(&target) {
                    if earlier != &pattern.id && earlier_value != &value {
                        diagnostics.push(CompositionDiagnostic::Conflict(Conflict {
                            target: target.clone(),
                            earlier: earlier.clone(),
                            later: pattern.id.clone(),
                            earlier_value: earlier_value.clone(),
                            later_value: value.clone(),
                        }));
                    }
                }
                written.insert(target, (pattern.id.clone(), value));
            }
            if let Step::Require { capability } = step {
                current.requires.insert(capability.clone());
            }
            for edit in step_edits(pattern, step, bound, &current, &mut diagnostics)? {
                current = current
                    .apply(&edit, limits)
                    .map_err(|e| DesignError::PatternStep {
                        pattern: pattern.id.clone(),
                        step: i,
                        reason: e.to_string(),
                    })?;
            }
            stages.push(Stage {
                pattern: pattern.id.clone(),
                step: i,
                label: format!("{} · step {}", pattern.name, i + 1),
                recipe: current.clone(),
            });
        }
        current.patterns.push(PatternApplication {
            pattern: pattern.id.clone(),
            content_id: pattern.content_id()?,
            params: bound.clone(),
        });
        if let Some(last) = stages.last_mut() {
            last.recipe = current.clone();
        }
    }
    Ok(Unfolding {
        stages,
        diagnostics,
    })
}

/// Apply patterns and return only the result and diagnostics.
pub fn apply_patterns(
    base: &Recipe,
    applications: &[(&Pattern, BTreeMap<String, ParamValue>)],
    limits: &Limits,
) -> DesignResult<(Recipe, Vec<CompositionDiagnostic>)> {
    let u = unfold(base, applications, limits)?;
    Ok((u.result().clone(), u.diagnostics))
}

fn pattern(
    id: &str,
    name: &str,
    context: &str,
    forces: &[&str],
    construction: &str,
    applies_to: &[Role],
) -> Pattern {
    Pattern {
        schema: PATTERN_SCHEMA.into(),
        id: id.into(),
        name: name.into(),
        version: 1,
        context: context.into(),
        forces: forces.iter().map(|s| s.to_string()).collect(),
        construction: construction.into(),
        params: BTreeMap::new(),
        applies_to: applies_to.iter().copied().collect(),
        invariants: Vec::new(),
        related: Vec::new(),
        alternatives: Vec::new(),
        checks: Vec::new(),
        provenance: "theorem starter library 1.0 (project-authored)".into(),
        depends_on: Vec::new(),
        steps: Vec::new(),
    }
}

fn with_param(mut p: Pattern, name: &str, default: ParamValue, description: &str) -> Pattern {
    p.params.insert(
        name.into(),
        PatternParam {
            default,
            description: description.into(),
        },
    );
    p
}

fn node_step(node: &str, op: &str, params: &[(&str, Arg)]) -> Step {
    Step::Node {
        node: node.into(),
        op: op.into(),
        params: params
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    }
}

fn bind(role: Role, slot: Slot, node: &str) -> Step {
    Step::Bind {
        role,
        slot,
        node: node.into(),
    }
}

/// The shipped starter library (spec section 5): Raised functional surface,
/// Continuous ground, Related corners, Anchored composer, Open tool panel,
/// Quiet metadata, Accent families, Expressive inhabitant, Visible
/// permission boundary, plus Flat functional surface as the named
/// alternative to Raised functional surface and Glass overlay as a
/// selectively used material.
pub fn starter_patterns() -> Vec<Pattern> {
    use crate::expr::Expr;
    let mut out = Vec::new();

    let mut p = pattern(
        "raised-functional-surface",
        "Raised functional surface",
        "An input or control must remain available above moving content.",
        &["stable reading", "accessible focus", "sufficient contrast", "minimal chrome", "visual continuity"],
        "Preserve the content ground; bind the functional role to one material surface, derive geometry and contact/ambient shadow from its own parameters, keep the inner field an inset of the same outline.",
        &[Role::Composer, Role::Input],
    );
    p = with_param(
        p,
        "radius",
        ParamValue::px(14.0),
        "corner extent of the surface",
    );
    p = with_param(
        p,
        "smoothing",
        ParamValue::number(0.6),
        "corner continuity (0 = circular arc)",
    );
    p = with_param(p, "level", ParamValue::text("raised"), "elevation level");
    p = with_param(
        p,
        "material",
        ParamValue::text("elevated"),
        "surface color role",
    );
    p = with_param(
        p,
        "inset",
        ParamValue::px(6.0),
        "inner field offset from the surface outline",
    );
    p.steps = vec![
        node_step(
            "surface.shape",
            "shape.continuous_rect",
            &[
                ("radius", Arg::param("radius")),
                ("smoothing", Arg::param("smoothing")),
            ],
        ),
        node_step(
            "surface.material",
            "material.pigment",
            &[("role", Arg::param("material"))],
        ),
        node_step(
            "surface.elevation",
            "elevation",
            &[
                ("level", Arg::param("level")),
                ("lighting", Arg::lit(ParamValue::reference("light"))),
            ],
        ),
        node_step(
            "inner.shape",
            "shape.inset",
            &[
                ("base", Arg::lit(ParamValue::reference("surface.shape"))),
                ("amount", Arg::param("inset")),
            ],
        ),
        bind(Role::Composer, Slot::Shape, "surface.shape"),
        bind(Role::Composer, Slot::Material, "surface.material"),
        bind(Role::Composer, Slot::Elevation, "surface.elevation"),
        bind(Role::Input, Slot::Shape, "inner.shape"),
    ];
    p.invariants = vec![
        "composer.elevation > ground".into(),
        "input.elevation == ground".into(),
        "input.shape is an inset of composer.shape".into(),
    ];
    p.related = vec![
        "anchored-composer".into(),
        "related-corners".into(),
        "continuous-ground".into(),
    ];
    p.alternatives = vec!["flat-functional-surface".into()];
    p.checks = vec![
        "focus-visible".into(),
        "contrast".into(),
        "clipping".into(),
        "no-obstructed-editor".into(),
    ];
    out.push(p);

    let mut p = pattern(
        "flat-functional-surface",
        "Flat functional surface",
        "A control sits in calm content where floating would add noise.",
        &["quiet chrome", "alignment with content", "contrast"],
        "Keep the functional role on the ground with a recessed or flat material and a plain outline.",
        &[Role::Composer, Role::Input],
    );
    p = with_param(p, "radius", ParamValue::px(8.0), "corner extent");
    p.steps = vec![
        node_step(
            "surface.shape",
            "shape.rounded_rect",
            &[("radius", Arg::param("radius"))],
        ),
        node_step(
            "surface.material",
            "material.pigment",
            &[("role", Arg::lit(ParamValue::text("panel")))],
        ),
        node_step(
            "surface.elevation",
            "elevation",
            &[
                ("level", Arg::lit(ParamValue::text("recessed"))),
                ("lighting", Arg::lit(ParamValue::reference("light"))),
            ],
        ),
        bind(Role::Composer, Slot::Shape, "surface.shape"),
        bind(Role::Composer, Slot::Material, "surface.material"),
        bind(Role::Composer, Slot::Elevation, "surface.elevation"),
    ];
    p.alternatives = vec!["raised-functional-surface".into()];
    p.checks = vec!["contrast".into(), "focus-visible".into()];
    out.push(p);

    let mut p = pattern(
        "continuous-ground",
        "Continuous ground",
        "The workspace needs one calm field that content and tools sit on.",
        &["calm", "orientation", "texture without noise"],
        "Bind the workspace ground and navigation to one ground material; texture it only with seeded, low-amplitude grain.",
        &[Role::WorkspaceGround, Role::Navigation],
    );
    p = with_param(
        p,
        "grain",
        ParamValue::number(0.0),
        "paper grain amplitude (0 = pigment)",
    );
    p.steps = vec![
        node_step(
            "ground.material",
            "material.paper",
            &[
                ("role", Arg::lit(ParamValue::text("canvas"))),
                ("grain", Arg::param("grain")),
            ],
        ),
        node_step("ground.shape", "shape.rect", &[]),
        bind(Role::WorkspaceGround, Slot::Material, "ground.material"),
        bind(Role::WorkspaceGround, Slot::Shape, "ground.shape"),
        bind(Role::Navigation, Slot::Material, "ground.material"),
    ];
    p.related = vec!["raised-functional-surface".into(), "quiet-metadata".into()];
    p.checks = vec!["contrast".into()];
    out.push(p);

    let mut p = pattern(
        "related-corners",
        "Related corners",
        "Nested and sibling surfaces must read as one family.",
        &["coherence", "size independence", "nesting"],
        "Derive control corners from the shortest side with a shared ratio, capped by an extent; nested shapes inset the parent outline instead of subtracting radii.",
        &[Role::Toolbar, Role::Row, Role::TerminalHost, Role::BrowserHost],
    );
    p = with_param(
        p,
        "ratio",
        ParamValue::number(0.25),
        "corner extent as a fraction of the shortest side",
    );
    p = with_param(
        p,
        "cap",
        ParamValue::number(10.0),
        "maximum corner extent in logical pixels",
    );
    p = with_param(p, "smoothing", ParamValue::number(0.6), "corner continuity");
    p.steps = vec![
        node_step(
            "corner.ratio",
            "scalar.const",
            &[("value", Arg::param("ratio"))],
        ),
        node_step(
            "corner.cap",
            "scalar.const",
            &[("value", Arg::param("cap"))],
        ),
        node_step(
            "control.shape",
            "shape.continuous_rect",
            &[
                (
                    "radius",
                    Arg::lit(ParamValue::Expr {
                        expr: Expr::Min {
                            a: Box::new(Expr::Mul {
                                a: Box::new(Expr::Var {
                                    name: "min_side".into(),
                                }),
                                b: Box::new(Expr::Port {
                                    node: "corner.ratio".into(),
                                }),
                            }),
                            b: Box::new(Expr::Port {
                                node: "corner.cap".into(),
                            }),
                        },
                        unit: Some(crate::graph::Unit::Px),
                    }),
                ),
                ("smoothing", Arg::param("smoothing")),
            ],
        ),
        bind(Role::Toolbar, Slot::Shape, "control.shape"),
        bind(Role::Row, Slot::Shape, "control.shape"),
        bind(Role::TerminalHost, Slot::Shape, "control.shape"),
        bind(Role::BrowserHost, Slot::Shape, "control.shape"),
    ];
    p.invariants = vec!["corner extent <= min_side / 2".into()];
    p.checks = vec!["geometry".into()];
    out.push(p);

    let mut p = pattern(
        "anchored-composer",
        "Anchored composer",
        "The composer must stay reachable while content scrolls beneath it.",
        &["reachability", "clearance", "no late jumps"],
        "Keep the composer's motion a critically damped spring so it settles without overshoot when content arrives, and reserve clearance below content.",
        &[Role::Composer],
    );
    p = with_param(
        p,
        "stiffness",
        ParamValue::number(400.0),
        "spring stiffness",
    );
    p = with_param(p, "damping", ParamValue::number(40.0), "spring damping");
    p.steps = vec![
        node_step(
            "composer.motion",
            "motion.spring",
            &[
                ("stiffness", Arg::param("stiffness")),
                ("damping", Arg::param("damping")),
            ],
        ),
        bind(Role::Composer, Slot::Motion, "composer.motion"),
    ];
    p.related = vec!["raised-functional-surface".into()];
    p.checks = vec!["no-obstructed-editor".into(), "reduced-motion".into()];
    out.push(p);

    let mut p = pattern(
        "open-tool-panel",
        "Open tool panel",
        "Tools and hosted surfaces (terminal, browser) sit beside the work.",
        &["openness", "boundaries without boxes"],
        "Give hosts a panel material on the ground plane with the control corner family; no shadow.",
        &[Role::TerminalHost, Role::BrowserHost, Role::Toolbar],
    );
    p.steps = vec![
        node_step(
            "panel.material",
            "material.pigment",
            &[("role", Arg::lit(ParamValue::text("panel")))],
        ),
        bind(Role::TerminalHost, Slot::Material, "panel.material"),
        bind(Role::BrowserHost, Slot::Material, "panel.material"),
    ];
    p.related = vec!["related-corners".into()];
    out.push(p);

    let mut p = pattern(
        "quiet-metadata",
        "Quiet metadata",
        "Rows and status lines carry secondary facts.",
        &["hierarchy", "legibility"],
        "Rows use the ground material and no elevation so metadata never competes with content.",
        &[Role::Row, Role::Status],
    );
    p.steps = vec![
        node_step(
            "ground.material",
            "material.pigment",
            &[("role", Arg::lit(ParamValue::text("canvas")))],
        ),
        bind(Role::Row, Slot::Material, "ground.material"),
        bind(Role::Status, Slot::Material, "ground.material"),
    ];
    p.checks = vec!["contrast".into()];
    out.push(p);

    let mut p = pattern(
        "accent-families",
        "Accent families",
        "Icons and selection should share one character that follows the accent.",
        &["recognition", "accent coherence", "status independence"],
        "Derive icon layers from the accent hue in harmonized steps; status hues stay fixed and carry non-color cues.",
        &[Role::Navigation, Role::Presence],
    );
    p = with_param(p, "accent", ParamValue::text("#7b3a2c"), "accent color");
    p = with_param(
        p,
        "icon_mode",
        ParamValue::text("harmonized"),
        "unified | harmonized | independent",
    );
    p.steps = vec![node_step(
        "palette",
        "palette.oklch",
        &[
            ("accent", Arg::param("accent")),
            ("icon_mode", Arg::param("icon_mode")),
        ],
    )];
    p.checks = vec!["contrast".into(), "status-cues".into()];
    out.push(p);

    let mut p = pattern(
        "expressive-inhabitant",
        "Expressive inhabitant",
        "Presence (agent, collaborator) can have character without stealing focus.",
        &["liveliness", "restraint", "reduced motion"],
        "Presence uses a circle with a soft spring; its animation is a GPU specimen that suspends when hidden.",
        &[Role::Presence],
    );
    p.steps = vec![
        node_step("presence.shape", "shape.circle", &[]),
        node_step(
            "presence.motion",
            "motion.spring",
            &[
                ("stiffness", Arg::lit(ParamValue::number(180.0))),
                ("damping", Arg::lit(ParamValue::number(18.0))),
            ],
        ),
        bind(Role::Presence, Slot::Shape, "presence.shape"),
        bind(Role::Presence, Slot::Motion, "presence.motion"),
    ];
    p.checks = vec!["reduced-motion".into()];
    out.push(p);

    let mut p = pattern(
        "visible-permission-boundary",
        "Visible permission boundary",
        "Consent and approval prompts must never be obscured or confused with content.",
        &["consent", "legibility", "status semantics"],
        "Popovers carrying approval use an opaque material, floating elevation and the fixed approval hue; glass is never applied here.",
        &[Role::Popover],
    );
    p.steps = vec![
        node_step(
            "approval.material",
            "material.pigment",
            &[("role", Arg::lit(ParamValue::text("elevated")))],
        ),
        node_step(
            "popover.elevation",
            "elevation",
            &[
                ("level", Arg::lit(ParamValue::text("floating"))),
                ("lighting", Arg::lit(ParamValue::reference("light"))),
            ],
        ),
        bind(Role::Popover, Slot::Material, "approval.material"),
        bind(Role::Popover, Slot::Elevation, "popover.elevation"),
    ];
    p.invariants = vec!["popover.material is opaque".into()];
    p.alternatives = vec!["glass-overlay".into()];
    p.checks = vec![
        "contrast".into(),
        "status-cues".into(),
        "focus-visible".into(),
    ];
    out.push(p);

    let mut p = pattern(
        "glass-overlay",
        "Glass overlay",
        "A transient overlay benefits from showing the content it floats over.",
        &["context", "legibility", "selectivity"],
        "Bind the overlay to refractive glass with a readable tint; requires backdrop capability and falls back to frost, or to pigment under reduced transparency.",
        &[Role::Popover],
    );
    p = with_param(
        p,
        "tint_opacity",
        ParamValue::number(0.55),
        "tint opacity over the backdrop",
    );
    p = with_param(
        p,
        "refraction",
        ParamValue::px(10.0),
        "refractive edge displacement",
    );
    p.steps = vec![
        node_step(
            "overlay.glass",
            "material.glass",
            &[
                ("tint", Arg::lit(ParamValue::text("elevated"))),
                ("tint_opacity", Arg::param("tint_opacity")),
                ("refraction", Arg::param("refraction")),
            ],
        ),
        bind(Role::Popover, Slot::Material, "overlay.glass"),
        Step::Require {
            capability: "backdrop".into(),
        },
    ];
    p.alternatives = vec!["visible-permission-boundary".into()];
    p.checks = vec!["backdrop-contrast".into(), "reduced-transparency".into()];
    out.push(p);

    out
}

pub fn starter(id: &str) -> Option<Pattern> {
    starter_patterns().into_iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starters_validate_and_apply_to_calm() {
        let limits = Limits::default();
        let base = Recipe::calm();
        for p in starter_patterns() {
            p.validate(&limits).unwrap();
            let (r, _) = apply_patterns(&base, &[(&p, BTreeMap::new())], &limits).unwrap();
            r.validate(&limits).unwrap();
            assert_eq!(r.patterns.last().unwrap().pattern, p.id);
        }
    }

    #[test]
    fn alternatives_conflict_with_diagnostics_not_silence() {
        let limits = Limits::default();
        let raised = starter("raised-functional-surface").unwrap();
        let flat = starter("flat-functional-surface").unwrap();
        let u = unfold(
            &Recipe::calm(),
            &[(&raised, BTreeMap::new()), (&flat, BTreeMap::new())],
            &limits,
        )
        .unwrap();
        let targets: Vec<_> = u.conflicts().map(|c| c.target.clone()).collect();
        assert!(
            targets.iter().any(|t| t == "node:surface.shape.op"),
            "{targets:?}"
        );
        assert!(
            targets
                .iter()
                .any(|t| t.starts_with("node:surface.elevation")),
            "{targets:?}"
        );
        assert!(u
            .diagnostics
            .iter()
            .any(|d| matches!(d, CompositionDiagnostic::Replaced { .. })));
    }

    #[test]
    fn unfolding_is_reversible_and_deterministic() {
        let limits = Limits::default();
        let base = Recipe::calm();
        let a = starter("related-corners").unwrap();
        let b = starter("glass-overlay").unwrap();
        let apps = [(&a, BTreeMap::new()), (&b, BTreeMap::new())];
        let u1 = unfold(&base, &apps, &limits).unwrap();
        let u2 = unfold(&base, &apps, &limits).unwrap();
        assert_eq!(u1, u2);
        assert_eq!(u1.at(0), &base);
        assert_eq!(u1.stages.len(), 1 + a.steps.len() + b.steps.len());
        for s in &u1.stages {
            s.recipe.validate(&limits).unwrap();
        }
        assert!(u1.result().requires.contains("backdrop"));
    }

    #[test]
    fn composition_records_exact_dependencies() {
        let limits = Limits::default();
        let a = starter("raised-functional-surface").unwrap();
        let b = starter("anchored-composer").unwrap();
        let c = Pattern::compose(
            "calm-composer",
            "Calm composer",
            "The composer of a calm workspace.",
            &[&a, &b],
            &limits,
        )
        .unwrap();
        assert_eq!(c.depends_on.len(), 2);
        assert_eq!(c.depends_on[0].1, a.content_id().unwrap());
        assert!(c.params.contains_key("raised-functional-surface.radius"));
        let mut bound = BTreeMap::new();
        bound.insert(
            "raised-functional-surface.radius".to_string(),
            ParamValue::px(22.0),
        );
        let (r, _) = apply_patterns(&Recipe::calm(), &[(&c, bound)], &limits).unwrap();
        assert_eq!(
            r.graph["surface.shape"].params["radius"],
            ParamValue::px(22.0)
        );
    }

    #[test]
    fn invalid_pattern_refused() {
        let mut p = starter("continuous-ground").unwrap();
        p.steps.push(node_step("x", "shape.nope", &[]));
        assert!(p.validate(&Limits::default()).is_err());
    }
}
