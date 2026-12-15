//! The typed design graph (DL-002).
//!
//! Nodes name a versioned operator; parameters are typed (number with unit,
//! text choice, color, color role, expression, or a reference to another
//! node's typed output). Validation runs before any evaluation or activation:
//! unknown or incompatible operators, type and unit errors, non-finite or
//! out-of-range values, unbounded expressions and cycles (other than through
//! `temporal.previous`) are refused with a path to the offending parameter.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::color::parse_color;
use crate::error::{DesignError, DesignResult};
use crate::expr::{EvalContext, Expr};
use crate::geometry::Shape;
use crate::limits::Limits;
use crate::material::{resolve_elevation, ElevationLevel, Lighting, Material, ResolvedElevation};
use crate::motion::SpringSpec;
use crate::palette::{ColorRole, IconMode, PaletteSeed};

pub type NodeId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    None,
    Px,
    Ratio,
    Degrees,
    Seconds,
}

impl Unit {
    pub fn as_str(self) -> &'static str {
        match self {
            Unit::None => "none",
            Unit::Px => "px",
            Unit::Ratio => "ratio",
            Unit::Degrees => "deg",
            Unit::Seconds => "s",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortType {
    Scalar,
    Shape,
    Material,
    Elevation,
    Motion,
    Palette,
    Lighting,
}

impl PortType {
    pub fn as_str(self) -> &'static str {
        match self {
            PortType::Scalar => "scalar",
            PortType::Shape => "shape",
            PortType::Material => "material",
            PortType::Elevation => "elevation",
            PortType::Motion => "motion",
            PortType::Palette => "palette",
            PortType::Lighting => "lighting",
        }
    }
}

/// A parameter value. A missing number unit means "the declared unit".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParamValue {
    Number {
        value: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<Unit>,
    },
    Text {
        value: String,
    },
    Expr {
        expr: Expr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<Unit>,
    },
    Ref {
        node: NodeId,
    },
}

impl ParamValue {
    pub fn number(value: f64) -> Self {
        ParamValue::Number { value, unit: None }
    }
    pub fn px(value: f64) -> Self {
        ParamValue::Number {
            value,
            unit: Some(Unit::Px),
        }
    }
    pub fn text(value: &str) -> Self {
        ParamValue::Text {
            value: value.to_string(),
        }
    }
    pub fn reference(node: &str) -> Self {
        ParamValue::Ref {
            node: node.to_string(),
        }
    }
    fn kind_name(&self) -> &'static str {
        match self {
            ParamValue::Number { .. } => "number",
            ParamValue::Text { .. } => "text",
            ParamValue::Expr { .. } => "expression",
            ParamValue::Ref { .. } => "reference",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamKind {
    Number { unit: Unit, min: f64, max: f64 },
    Choice(&'static [&'static str]),
    Color,
    ColorRole,
    Ref(PortType),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamDef {
    pub name: &'static str,
    pub kind: ParamKind,
    pub required: bool,
    /// Default for optional numbers.
    pub default: Option<f64>,
    pub summary: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OperatorDef {
    pub name: &'static str,
    pub version: u32,
    pub output: PortType,
    pub params: &'static [ParamDef],
    /// Reads its input from the previous evaluation; may close a cycle.
    pub temporal: bool,
    pub summary: &'static str,
}

const fn num(
    name: &'static str,
    unit: Unit,
    min: f64,
    max: f64,
    default: Option<f64>,
    summary: &'static str,
) -> ParamDef {
    ParamDef {
        name,
        kind: ParamKind::Number { unit, min, max },
        required: default.is_none(),
        default,
        summary,
    }
}

const fn req(name: &'static str, kind: ParamKind, summary: &'static str) -> ParamDef {
    ParamDef {
        name,
        kind,
        required: true,
        default: None,
        summary,
    }
}

const fn opt(name: &'static str, kind: ParamKind, summary: &'static str) -> ParamDef {
    ParamDef {
        name,
        kind,
        required: false,
        default: None,
        summary,
    }
}

pub const ELEVATION_LEVELS: &[&str] = &["ground", "recessed", "raised", "floating", "overlay"];
pub const ICON_MODES: &[&str] = &["unified", "harmonized", "independent"];
const MAX: f64 = 1.0e6;

/// The V1 operator registry. Adding an operator or bumping a version is a
/// contract change: existing recipes keep naming the version they used.
pub const OPERATORS: &[OperatorDef] = &[
    OperatorDef {
        name: "scalar.const",
        version: 1,
        output: PortType::Scalar,
        temporal: false,
        summary: "A constant number.",
        params: &[num("value", Unit::None, -MAX, MAX, None, "Value")],
    },
    OperatorDef {
        name: "scalar.expr",
        version: 1,
        output: PortType::Scalar,
        temporal: false,
        summary: "A bounded expression over context and other scalars.",
        params: &[req(
            "value",
            ParamKind::Number {
                unit: Unit::None,
                min: -MAX,
                max: MAX,
            },
            "Expression",
        )],
    },
    OperatorDef {
        name: "temporal.previous",
        version: 1,
        output: PortType::Scalar,
        temporal: true,
        summary: "The previous evaluation of a scalar; the only cycle-closing operator.",
        params: &[
            req("input", ParamKind::Ref(PortType::Scalar), "Scalar to delay"),
            num(
                "initial",
                Unit::None,
                -MAX,
                MAX,
                Some(0.0),
                "Value before the first evaluation",
            ),
        ],
    },
    OperatorDef {
        name: "palette.oklch",
        version: 1,
        output: PortType::Palette,
        temporal: false,
        summary: "Perceptual palette from canvas and accent.",
        params: &[
            req("canvas", ParamKind::Color, "Light canvas"),
            req("accent", ParamKind::Color, "Accent"),
            opt("dark_canvas", ParamKind::Color, "Dark canvas"),
            opt(
                "icon_mode",
                ParamKind::Choice(ICON_MODES),
                "Icon layer relation",
            ),
            num(
                "harmonic_step",
                Unit::Degrees,
                0.0,
                90.0,
                Some(24.0),
                "Harmonic hue step",
            ),
        ],
    },
    OperatorDef {
        name: "lighting",
        version: 1,
        output: PortType::Lighting,
        temporal: false,
        summary: "Light direction and strength for derived shadows.",
        params: &[
            num(
                "angle",
                Unit::Degrees,
                -360.0,
                360.0,
                Some(90.0),
                "Light angle",
            ),
            num(
                "intensity",
                Unit::Ratio,
                0.0,
                2.0,
                Some(1.0),
                "Shadow strength",
            ),
            num(
                "softness",
                Unit::Ratio,
                0.25,
                4.0,
                Some(1.0),
                "Blur multiplier",
            ),
        ],
    },
    OperatorDef {
        name: "shape.rect",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Sharp rectangle.",
        params: &[],
    },
    OperatorDef {
        name: "shape.circle",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Circle inscribed in the bounds.",
        params: &[],
    },
    OperatorDef {
        name: "shape.capsule",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Fully rounded ends.",
        params: &[],
    },
    OperatorDef {
        name: "shape.rounded_rect",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Circular-arc corners.",
        params: &[num("radius", Unit::Px, 0.0, MAX, None, "Corner radius")],
    },
    OperatorDef {
        name: "shape.continuous_rect",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Continuous (smoothed) corners.",
        params: &[
            num("radius", Unit::Px, 0.0, MAX, None, "Corner extent"),
            num(
                "smoothing",
                Unit::Ratio,
                0.0,
                1.0,
                Some(0.6),
                "Corner smoothing",
            ),
        ],
    },
    OperatorDef {
        name: "shape.superellipse",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Global stretched superellipse.",
        params: &[num(
            "exponent",
            Unit::None,
            1.5,
            20.0,
            Some(4.0),
            "Exponent",
        )],
    },
    OperatorDef {
        name: "shape.truncated_superellipse",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Localized superellipse corners with straight runs.",
        params: &[
            num("radius", Unit::Px, 0.0, MAX, None, "Corner extent"),
            num("exponent", Unit::None, 1.5, 20.0, Some(4.0), "Exponent"),
        ],
    },
    OperatorDef {
        name: "shape.union",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Union.",
        params: &[
            req("a", ParamKind::Ref(PortType::Shape), "A"),
            req("b", ParamKind::Ref(PortType::Shape), "B"),
        ],
    },
    OperatorDef {
        name: "shape.intersect",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Intersection.",
        params: &[
            req("a", ParamKind::Ref(PortType::Shape), "A"),
            req("b", ParamKind::Ref(PortType::Shape), "B"),
        ],
    },
    OperatorDef {
        name: "shape.difference",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "A minus B.",
        params: &[
            req("a", ParamKind::Ref(PortType::Shape), "A"),
            req("b", ParamKind::Ref(PortType::Shape), "B"),
        ],
    },
    OperatorDef {
        name: "shape.smooth_union",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Bounded smooth union.",
        params: &[
            req("a", ParamKind::Ref(PortType::Shape), "A"),
            req("b", ParamKind::Ref(PortType::Shape), "B"),
            num("k", Unit::Px, 0.0, 256.0, Some(8.0), "Blend radius"),
        ],
    },
    OperatorDef {
        name: "shape.inset",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Parallel offset of another shape.",
        params: &[
            req("base", ParamKind::Ref(PortType::Shape), "Base shape"),
            num("amount", Unit::Px, -MAX, MAX, None, "Inward offset"),
        ],
    },
    OperatorDef {
        name: "shape.transform",
        version: 1,
        output: PortType::Shape,
        temporal: false,
        summary: "Affine transform.",
        params: &[
            req("base", ParamKind::Ref(PortType::Shape), "Base shape"),
            num("a", Unit::None, -MAX, MAX, Some(1.0), "a"),
            num("b", Unit::None, -MAX, MAX, Some(0.0), "b"),
            num("c", Unit::None, -MAX, MAX, Some(0.0), "c"),
            num("d", Unit::None, -MAX, MAX, Some(1.0), "d"),
            num("e", Unit::Px, -MAX, MAX, Some(0.0), "e"),
            num("f", Unit::Px, -MAX, MAX, Some(0.0), "f"),
        ],
    },
    OperatorDef {
        name: "material.pigment",
        version: 1,
        output: PortType::Material,
        temporal: false,
        summary: "Opaque fill.",
        params: &[req("role", ParamKind::ColorRole, "Color role")],
    },
    OperatorDef {
        name: "material.paper",
        version: 1,
        output: PortType::Material,
        temporal: false,
        summary: "Opaque fill with seeded grain.",
        params: &[
            req("role", ParamKind::ColorRole, "Color role"),
            num("grain", Unit::Ratio, 0.0, 1.0, Some(0.04), "Grain amount"),
            num("seed", Unit::None, 0.0, 9.0e15, Some(1.0), "Grain seed"),
        ],
    },
    OperatorDef {
        name: "material.gradient",
        version: 1,
        output: PortType::Material,
        temporal: false,
        summary: "Two-stop vertical gradient.",
        params: &[
            req("from", ParamKind::ColorRole, "Top"),
            req("to", ParamKind::ColorRole, "Bottom"),
        ],
    },
    OperatorDef {
        name: "material.frost",
        version: 1,
        output: PortType::Material,
        temporal: false,
        summary: "Translucent tint (no backdrop sampling).",
        params: &[
            req("role", ParamKind::ColorRole, "Tint role"),
            num("opacity", Unit::Ratio, 0.0, 1.0, Some(0.85), "Opacity"),
        ],
    },
    OperatorDef {
        name: "material.glass",
        version: 1,
        output: PortType::Material,
        temporal: false,
        summary: "Backdrop-aware refractive glass; falls back to frost.",
        params: &[
            req("tint", ParamKind::ColorRole, "Tint role"),
            num(
                "tint_opacity",
                Unit::Ratio,
                0.0,
                1.0,
                Some(0.35),
                "Tint opacity",
            ),
            num("blur", Unit::Px, 0.0, 64.0, Some(14.0), "Backdrop blur"),
            num(
                "refraction",
                Unit::Px,
                0.0,
                32.0,
                Some(8.0),
                "Edge displacement",
            ),
            num(
                "edge_light",
                Unit::Ratio,
                0.0,
                1.0,
                Some(0.35),
                "Edge light",
            ),
        ],
    },
    OperatorDef {
        name: "elevation",
        version: 1,
        output: PortType::Elevation,
        temporal: false,
        summary: "Height-derived contact and ambient shadows.",
        params: &[
            req("level", ParamKind::Choice(ELEVATION_LEVELS), "Level"),
            num(
                "height",
                Unit::Px,
                -8.0,
                64.0,
                Some(f64::NAN),
                "Height override",
            ),
            opt("lighting", ParamKind::Ref(PortType::Lighting), "Lighting"),
        ],
    },
    OperatorDef {
        name: "motion.spring",
        version: 1,
        output: PortType::Motion,
        temporal: false,
        summary: "Interruptible spring.",
        params: &[
            num(
                "stiffness",
                Unit::None,
                1.0,
                5000.0,
                Some(400.0),
                "Stiffness",
            ),
            num("damping", Unit::None, 0.0, 500.0, Some(40.0), "Damping"),
            num("mass", Unit::None, 0.05, 50.0, Some(1.0), "Mass"),
        ],
    },
];

pub fn operator(name: &str, version: u32) -> Option<&'static OperatorDef> {
    OPERATORS
        .iter()
        .find(|o| o.name == name && o.version == version)
}

/// A graph node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub op: String,
    pub version: u32,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    /// Pattern that introduced or last set this node (provenance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

impl Node {
    pub fn new(op: &str) -> Self {
        Self {
            op: op.to_string(),
            version: 1,
            params: BTreeMap::new(),
            pattern: None,
        }
    }
    pub fn with(mut self, name: &str, value: ParamValue) -> Self {
        self.params.insert(name.to_string(), value);
        self
    }
}

pub type Graph = BTreeMap<NodeId, Node>;

/// An evaluated node output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Value {
    Scalar { value: f64 },
    Shape { shape: Shape },
    Material { material: Material },
    Elevation { elevation: ResolvedElevation },
    Motion { spring: SpringSpec },
    Palette { seed: PaletteSeed },
    Lighting { lighting: Lighting },
}

impl Value {
    pub fn port_type(&self) -> PortType {
        match self {
            Value::Scalar { .. } => PortType::Scalar,
            Value::Shape { .. } => PortType::Shape,
            Value::Material { .. } => PortType::Material,
            Value::Elevation { .. } => PortType::Elevation,
            Value::Motion { .. } => PortType::Motion,
            Value::Palette { .. } => PortType::Palette,
            Value::Lighting { .. } => PortType::Lighting,
        }
    }
}

fn parse_role(text: &str) -> Option<ColorRole> {
    ColorRole::ALL.iter().copied().find(|r| r.as_str() == text)
}

/// Output type of a node, if its operator is known.
pub fn output_type(graph: &Graph, id: &str) -> Option<PortType> {
    graph
        .get(id)
        .and_then(|n| operator(&n.op, n.version))
        .map(|o| o.output)
}

/// Edges `(from, to)` meaning `to` reads `from` in the current evaluation.
/// Inputs of temporal operators are delayed and excluded.
pub fn dependencies(graph: &Graph) -> BTreeMap<NodeId, BTreeSet<NodeId>> {
    let mut deps: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
    for (id, node) in graph {
        let temporal = operator(&node.op, node.version).is_some_and(|o| o.temporal);
        let entry = deps.entry(id.clone()).or_default();
        if temporal {
            continue;
        }
        for value in node.params.values() {
            match value {
                ParamValue::Ref { node } => {
                    entry.insert(node.clone());
                }
                ParamValue::Expr { expr, .. } => {
                    let mut ports = Vec::new();
                    expr.ports(&mut ports);
                    entry.extend(ports);
                }
                _ => {}
            }
        }
    }
    deps
}

/// Validate a graph completely before any evaluation.
pub fn validate_graph(graph: &Graph, limits: &Limits) -> DesignResult<()> {
    limits.check("nodes", graph.len(), limits.max_nodes)?;
    for (id, node) in graph {
        limits.check("node id length", id.len(), limits.max_text_len)?;
        limits.check(
            "parameters per node",
            node.params.len(),
            limits.max_params_per_node,
        )?;
        let def = operator(&node.op, node.version).ok_or_else(|| DesignError::UnknownOperator {
            node: id.clone(),
            name: node.op.clone(),
            version: node.version,
        })?;
        for name in node.params.keys() {
            if !def.params.iter().any(|p| p.name == name) {
                return Err(DesignError::InvalidParam {
                    node: id.clone(),
                    param: name.clone(),
                    reason: format!("`{}` has no parameter `{name}`", def.name),
                });
            }
        }
        for p in def.params {
            match node.params.get(p.name) {
                None if p.required => {
                    return Err(DesignError::InvalidParam {
                        node: id.clone(),
                        param: p.name.into(),
                        reason: "required parameter missing".into(),
                    })
                }
                None => {}
                Some(v) => validate_param(graph, id, p, v, limits)?,
            }
        }
    }
    detect_cycles(graph)
}

fn validate_param(
    graph: &Graph,
    id: &str,
    p: &ParamDef,
    v: &ParamValue,
    limits: &Limits,
) -> DesignResult<()> {
    let mismatch = |expected: &str| DesignError::TypeMismatch {
        node: id.into(),
        param: p.name.into(),
        expected: expected.into(),
        found: v.kind_name().into(),
    };
    let unit_check = |unit: &Option<Unit>, declared: Unit| match unit {
        Some(u) if *u != declared => Err(DesignError::UnitMismatch {
            node: id.into(),
            param: p.name.into(),
            expected: declared.as_str().into(),
            found: u.as_str().into(),
        }),
        _ => Ok(()),
    };
    match (p.kind, v) {
        (ParamKind::Number { unit, min, max }, ParamValue::Number { value, unit: u }) => {
            unit_check(u, unit)?;
            if !value.is_finite() {
                return Err(DesignError::NonFinite(format!("{id}.{}", p.name)));
            }
            if *value < min || *value > max {
                return Err(DesignError::InvalidParam {
                    node: id.into(),
                    param: p.name.into(),
                    reason: format!("{value} outside {min}..={max}"),
                });
            }
            Ok(())
        }
        (ParamKind::Number { unit, .. }, ParamValue::Expr { expr, unit: u }) => {
            unit_check(u, unit)?;
            expr.validate(&format!("{id}.{}", p.name), limits)?;
            let mut ports = Vec::new();
            expr.ports(&mut ports);
            for port in ports {
                match output_type(graph, &port) {
                    Some(PortType::Scalar) => {}
                    Some(other) => {
                        return Err(DesignError::TypeMismatch {
                            node: id.into(),
                            param: p.name.into(),
                            expected: "scalar port".into(),
                            found: other.as_str().into(),
                        })
                    }
                    None => {
                        return Err(DesignError::MissingNode {
                            from: format!("{id}.{}", p.name),
                            target: port,
                        })
                    }
                }
            }
            Ok(())
        }
        (ParamKind::Number { .. }, _) => Err(mismatch("number or expression")),
        (ParamKind::Choice(choices), ParamValue::Text { value }) => {
            if choices.contains(&value.as_str()) {
                Ok(())
            } else {
                Err(DesignError::InvalidParam {
                    node: id.into(),
                    param: p.name.into(),
                    reason: format!("`{value}` is not one of {choices:?}"),
                })
            }
        }
        (ParamKind::Choice(_), _) => Err(mismatch("text choice")),
        (ParamKind::Color, ParamValue::Text { value }) => {
            limits.check("color text length", value.len(), 64)?;
            parse_color(value).map(|_| ())
        }
        (ParamKind::Color, _) => Err(mismatch("color text")),
        (ParamKind::ColorRole, ParamValue::Text { value }) => parse_role(value)
            .map(|_| ())
            .ok_or_else(|| DesignError::InvalidParam {
                node: id.into(),
                param: p.name.into(),
                reason: format!("`{value}` is not a color role"),
            }),
        (ParamKind::ColorRole, _) => Err(mismatch("color role")),
        (ParamKind::Ref(expected), ParamValue::Ref { node }) => match output_type(graph, node) {
            Some(t) if t == expected => Ok(()),
            Some(t) => Err(DesignError::TypeMismatch {
                node: id.into(),
                param: p.name.into(),
                expected: expected.as_str().into(),
                found: t.as_str().into(),
            }),
            None => Err(DesignError::MissingNode {
                from: format!("{id}.{}", p.name),
                target: node.clone(),
            }),
        },
        (ParamKind::Ref(expected), _) => {
            Err(mismatch(&format!("reference to {}", expected.as_str())))
        }
    }
}

fn detect_cycles(graph: &Graph) -> DesignResult<()> {
    let deps = dependencies(graph);
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Active,
        Done,
    }
    let mut marks: BTreeMap<&str, Mark> = deps.keys().map(|k| (k.as_str(), Mark::New)).collect();
    fn visit<'a>(
        id: &'a str,
        deps: &'a BTreeMap<NodeId, BTreeSet<NodeId>>,
        marks: &mut BTreeMap<&'a str, Mark>,
        stack: &mut Vec<&'a str>,
    ) -> Result<(), Vec<String>> {
        match marks.get(id).copied() {
            Some(Mark::Done) | None => return Ok(()),
            Some(Mark::Active) => {
                let start = stack.iter().position(|s| *s == id).unwrap_or(0);
                return Err(stack[start..].iter().map(|s| s.to_string()).collect());
            }
            Some(Mark::New) => {}
        }
        marks.insert(id, Mark::Active);
        stack.push(id);
        if let Some(children) = deps.get(id) {
            for c in children {
                visit(c.as_str(), deps, marks, stack)?;
            }
        }
        stack.pop();
        marks.insert(id, Mark::Done);
        Ok(())
    }
    let keys: Vec<&str> = deps.keys().map(|k| k.as_str()).collect();
    for k in keys {
        let mut stack = Vec::new();
        visit(k, &deps, &mut marks, &mut stack).map_err(DesignError::Cycle)?;
    }
    Ok(())
}

/// Topological evaluation order (dependencies first).
pub fn evaluation_order(graph: &Graph) -> DesignResult<Vec<NodeId>> {
    detect_cycles(graph)?;
    let deps = dependencies(graph);
    let mut order = Vec::new();
    let mut done: BTreeSet<NodeId> = BTreeSet::new();
    fn place(
        id: &str,
        deps: &BTreeMap<NodeId, BTreeSet<NodeId>>,
        done: &mut BTreeSet<NodeId>,
        order: &mut Vec<NodeId>,
    ) {
        if done.contains(id) {
            return;
        }
        done.insert(id.to_string());
        if let Some(children) = deps.get(id) {
            for c in children {
                place(c, deps, done, order);
            }
        }
        order.push(id.to_string());
    }
    for id in deps.keys() {
        place(id, &deps, &mut done, &mut order);
    }
    Ok(order)
}

/// Evaluate every node in `ctx`. The graph must already be valid.
pub fn evaluate(graph: &Graph, ctx: &EvalContext) -> DesignResult<BTreeMap<NodeId, Value>> {
    let mut values: BTreeMap<NodeId, Value> = BTreeMap::new();
    for id in evaluation_order(graph)? {
        let node = &graph[&id];
        let def = operator(&node.op, node.version).ok_or_else(|| DesignError::UnknownOperator {
            node: id.clone(),
            name: node.op.clone(),
            version: node.version,
        })?;
        let value = eval_node(&id, node, def, &values, ctx)?;
        values.insert(id, value);
    }
    Ok(values)
}

fn eval_node(
    id: &str,
    node: &Node,
    def: &OperatorDef,
    values: &BTreeMap<NodeId, Value>,
    ctx: &EvalContext,
) -> DesignResult<Value> {
    let scalar_port = |name: &str| match values.get(name) {
        Some(Value::Scalar { value }) => Some(*value),
        _ => None,
    };
    let number = |name: &str| -> DesignResult<f64> {
        let declared = def.params.iter().find(|p| p.name == name);
        let path = format!("{id}.{name}");
        let v = match node.params.get(name) {
            Some(ParamValue::Number { value, .. }) => *value,
            Some(ParamValue::Expr { expr, .. }) => expr.eval(ctx, &scalar_port, &path)?,
            Some(_) => {
                return Err(DesignError::TypeMismatch {
                    node: id.into(),
                    param: name.into(),
                    expected: "number".into(),
                    found: "other".into(),
                })
            }
            None => declared
                .and_then(|d| d.default)
                .ok_or_else(|| DesignError::InvalidParam {
                    node: id.into(),
                    param: name.into(),
                    reason: "required parameter missing".into(),
                })?,
        };
        if let Some(ParamDef {
            kind: ParamKind::Number { min, max, .. },
            ..
        }) = declared
        {
            if v.is_finite() && (v < *min || v > *max) {
                return Err(DesignError::InvalidParam {
                    node: id.into(),
                    param: name.into(),
                    reason: format!("evaluated {v} outside {min}..={max}"),
                });
            }
        }
        Ok(v)
    };
    let text = |name: &str| match node.params.get(name) {
        Some(ParamValue::Text { value }) => Some(value.clone()),
        _ => None,
    };
    let role = |name: &str| -> DesignResult<ColorRole> {
        text(name)
            .and_then(|t| parse_role(&t))
            .ok_or_else(|| DesignError::InvalidParam {
                node: id.into(),
                param: name.into(),
                reason: "expected color role".into(),
            })
    };
    let input = |name: &str| -> Option<&Value> {
        match node.params.get(name) {
            Some(ParamValue::Ref { node }) => values.get(node),
            _ => None,
        }
    };
    let shape_in = |name: &str| -> DesignResult<Box<Shape>> {
        match input(name) {
            Some(Value::Shape { shape }) => Ok(Box::new(shape.clone())),
            _ => Err(DesignError::InvalidParam {
                node: id.into(),
                param: name.into(),
                reason: "expected shape input".into(),
            }),
        }
    };
    Ok(match def.name {
        "scalar.const" | "scalar.expr" => Value::Scalar {
            value: number("value")?,
        },
        "temporal.previous" => Value::Scalar {
            value: number("initial")?,
        },
        "palette.oklch" => Value::Palette {
            seed: PaletteSeed {
                canvas: text("canvas").unwrap_or_default(),
                accent: text("accent").unwrap_or_default(),
                dark_canvas: text("dark_canvas"),
                icon_mode: match text("icon_mode").as_deref() {
                    Some("unified") => IconMode::Unified,
                    Some("independent") => IconMode::Independent,
                    _ => IconMode::Harmonized,
                },
                harmonic_step: number("harmonic_step")?,
            },
        },
        "lighting" => Value::Lighting {
            lighting: Lighting {
                angle: number("angle")?,
                intensity: number("intensity")?,
                softness: number("softness")?,
            },
        },
        "shape.rect" => Value::Shape { shape: Shape::Rect },
        "shape.circle" => Value::Shape {
            shape: Shape::Circle,
        },
        "shape.capsule" => Value::Shape {
            shape: Shape::Capsule,
        },
        "shape.rounded_rect" => Value::Shape {
            shape: Shape::RoundedRect {
                radius: number("radius")?,
            },
        },
        "shape.continuous_rect" => Value::Shape {
            shape: Shape::ContinuousRect {
                radius: number("radius")?,
                smoothing: number("smoothing")?,
            },
        },
        "shape.superellipse" => Value::Shape {
            shape: Shape::Superellipse {
                exponent: number("exponent")?,
            },
        },
        "shape.truncated_superellipse" => Value::Shape {
            shape: Shape::TruncatedSuperellipse {
                radius: number("radius")?,
                exponent: number("exponent")?,
            },
        },
        "shape.union" => Value::Shape {
            shape: Shape::Union {
                a: shape_in("a")?,
                b: shape_in("b")?,
            },
        },
        "shape.intersect" => Value::Shape {
            shape: Shape::Intersect {
                a: shape_in("a")?,
                b: shape_in("b")?,
            },
        },
        "shape.difference" => Value::Shape {
            shape: Shape::Difference {
                a: shape_in("a")?,
                b: shape_in("b")?,
            },
        },
        "shape.smooth_union" => Value::Shape {
            shape: Shape::SmoothUnion {
                a: shape_in("a")?,
                b: shape_in("b")?,
                k: number("k")?,
            },
        },
        "shape.inset" => Value::Shape {
            shape: Shape::Inset {
                base: shape_in("base")?,
                amount: number("amount")?,
            },
        },
        "shape.transform" => Value::Shape {
            shape: Shape::Transform {
                base: shape_in("base")?,
                affine: [
                    number("a")?,
                    number("b")?,
                    number("c")?,
                    number("d")?,
                    number("e")?,
                    number("f")?,
                ],
            },
        },
        "material.pigment" => Value::Material {
            material: Material::Pigment {
                role: role("role")?,
            },
        },
        "material.paper" => Value::Material {
            material: Material::Paper {
                role: role("role")?,
                grain: number("grain")?,
                seed: number("seed")? as u64,
            },
        },
        "material.gradient" => Value::Material {
            material: Material::Gradient {
                from: role("from")?,
                to: role("to")?,
            },
        },
        "material.frost" => Value::Material {
            material: Material::Frost {
                role: role("role")?,
                opacity: number("opacity")?,
            },
        },
        "material.glass" => Value::Material {
            material: Material::Glass {
                tint: role("tint")?,
                tint_opacity: number("tint_opacity")?,
                blur: number("blur")?,
                refraction: number("refraction")?,
                edge_light: number("edge_light")?,
            },
        },
        "elevation" => {
            let level = match text("level").as_deref() {
                Some("recessed") => ElevationLevel::Recessed,
                Some("raised") => ElevationLevel::Raised,
                Some("floating") => ElevationLevel::Floating,
                Some("overlay") => ElevationLevel::Overlay,
                _ => ElevationLevel::Ground,
            };
            let height = number("height")?;
            let lighting = match input("lighting") {
                Some(Value::Lighting { lighting }) => *lighting,
                _ => Lighting::default(),
            };
            Value::Elevation {
                elevation: resolve_elevation(
                    level,
                    height.is_finite().then_some(height),
                    &lighting,
                )?,
            }
        }
        "motion.spring" => {
            let spring = SpringSpec {
                stiffness: number("stiffness")?,
                damping: number("damping")?,
                mass: number("mass")?,
            };
            spring.validate()?;
            Value::Motion { spring }
        }
        other => {
            return Err(DesignError::UnknownOperator {
                node: id.into(),
                name: other.into(),
                version: def.version,
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(nodes: &[(&str, Node)]) -> Graph {
        nodes
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn rejects_unknown_operator_and_param() {
        let graph = g(&[("x", Node::new("shape.blob"))]);
        assert!(matches!(
            validate_graph(&graph, &Limits::default()),
            Err(DesignError::UnknownOperator { .. })
        ));
        let graph = g(&[(
            "x",
            Node::new("shape.rect").with("radius", ParamValue::px(2.0)),
        )]);
        assert!(validate_graph(&graph, &Limits::default()).is_err());
    }

    #[test]
    fn rejects_type_unit_and_range_errors() {
        let l = Limits::default();
        let bad_unit = g(&[(
            "s",
            Node::new("shape.rounded_rect").with(
                "radius",
                ParamValue::Number {
                    value: 3.0,
                    unit: Some(Unit::Degrees),
                },
            ),
        )]);
        assert!(matches!(
            validate_graph(&bad_unit, &l),
            Err(DesignError::UnitMismatch { .. })
        ));
        let bad_range = g(&[(
            "s",
            Node::new("shape.continuous_rect")
                .with("radius", ParamValue::px(4.0))
                .with("smoothing", ParamValue::number(2.0)),
        )]);
        assert!(validate_graph(&bad_range, &l).is_err());
        let nan = g(&[(
            "s",
            Node::new("shape.rounded_rect").with("radius", ParamValue::number(f64::NAN)),
        )]);
        assert!(matches!(
            validate_graph(&nan, &l),
            Err(DesignError::NonFinite(_))
        ));
        let wrong_ref = g(&[
            (
                "m",
                Node::new("material.pigment").with("role", ParamValue::text("panel")),
            ),
            (
                "i",
                Node::new("shape.inset")
                    .with("base", ParamValue::reference("m"))
                    .with("amount", ParamValue::px(2.0)),
            ),
        ]);
        assert!(matches!(
            validate_graph(&wrong_ref, &l),
            Err(DesignError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn cycles_rejected_except_through_temporal_previous() {
        let l = Limits::default();
        let port = |n: &str| ParamValue::Expr {
            expr: Expr::Port { node: n.into() },
            unit: None,
        };
        let cyclic = g(&[
            ("a", Node::new("scalar.expr").with("value", port("b"))),
            ("b", Node::new("scalar.expr").with("value", port("a"))),
        ]);
        assert!(matches!(
            validate_graph(&cyclic, &l),
            Err(DesignError::Cycle(_))
        ));
        let delayed = g(&[
            ("a", Node::new("scalar.expr").with("value", port("p"))),
            (
                "p",
                Node::new("temporal.previous").with("input", ParamValue::reference("a")),
            ),
        ]);
        validate_graph(&delayed, &l).unwrap();
        let v = evaluate(&delayed, &EvalContext::default()).unwrap();
        assert_eq!(v["a"], Value::Scalar { value: 0.0 });
    }

    #[test]
    fn expressions_make_corners_relative() {
        let graph = g(&[(
            "s",
            Node::new("shape.continuous_rect").with(
                "radius",
                ParamValue::Expr {
                    expr: Expr::Mul {
                        a: Box::new(Expr::Var {
                            name: "min_side".into(),
                        }),
                        b: Box::new(Expr::constant(0.25)),
                    },
                    unit: Some(Unit::Px),
                },
            ),
        )]);
        validate_graph(&graph, &Limits::default()).unwrap();
        let small = evaluate(
            &graph,
            &EvalContext {
                width: 100.0,
                height: 40.0,
                ..Default::default()
            },
        )
        .unwrap();
        let large = evaluate(
            &graph,
            &EvalContext {
                width: 400.0,
                height: 80.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            small["s"],
            Value::Shape {
                shape: Shape::ContinuousRect {
                    radius: 10.0,
                    smoothing: 0.6
                }
            }
        );
        assert_eq!(
            large["s"],
            Value::Shape {
                shape: Shape::ContinuousRect {
                    radius: 20.0,
                    smoothing: 0.6
                }
            }
        );
    }
}
