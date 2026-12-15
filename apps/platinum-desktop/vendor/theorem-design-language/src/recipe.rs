//! Recipes: a design graph bound to stable presentation roles, with pins,
//! provenance and capability requirements (DL-002, DL-003, DL-009).
//!
//! A recipe is pure data. Resolution turns it into per-role shape, material,
//! elevation, motion and colors, recording where each value came from and
//! which roles depend on it. Edits from guided controls, direct manipulation,
//! the graph editor and agents all go through [`Edit`], so every authoring
//! level changes the same candidate.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::canonical::{content_id, u64_string};
use crate::error::{DesignError, DesignResult};
use crate::expr::EvalContext;
use crate::geometry::Shape;
use crate::graph::{
    dependencies, evaluate, output_type, validate_graph, Graph, Node, NodeId, ParamValue, PortType,
    Value,
};
use crate::limits::Limits;
use crate::material::{resolve_elevation, ElevationLevel, Lighting, Material, ResolvedElevation};
use crate::motion::SpringSpec;
use crate::palette::{resolve_palette, ColorRole, Pin, ResolvedPaletteSet};

pub const RECIPE_SCHEMA: &str = "theorem.design-recipe/1";

/// Stable presentation roles. Patterns apply to these, never to business state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    WorkspaceGround,
    Navigation,
    Composer,
    Toolbar,
    Row,
    Status,
    Input,
    Content,
    Popover,
    TerminalHost,
    BrowserHost,
    Artifact,
    Presence,
}

impl Role {
    pub const ALL: [Role; 13] = [
        Role::WorkspaceGround,
        Role::Navigation,
        Role::Composer,
        Role::Toolbar,
        Role::Row,
        Role::Status,
        Role::Input,
        Role::Content,
        Role::Popover,
        Role::TerminalHost,
        Role::BrowserHost,
        Role::Artifact,
        Role::Presence,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::WorkspaceGround => "workspace_ground",
            Role::Navigation => "navigation",
            Role::Composer => "composer",
            Role::Toolbar => "toolbar",
            Role::Row => "row",
            Role::Status => "status",
            Role::Input => "input",
            Role::Content => "content",
            Role::Popover => "popover",
            Role::TerminalHost => "terminal_host",
            Role::BrowserHost => "browser_host",
            Role::Artifact => "artifact",
            Role::Presence => "presence",
        }
    }

    pub fn parse(text: &str) -> Option<Role> {
        Role::ALL.iter().copied().find(|r| r.as_str() == text)
    }

    /// Shape, material and motion inherit from the parent role; elevation never does.
    pub fn parent(self) -> Option<Role> {
        match self {
            Role::WorkspaceGround => None,
            Role::Input => Some(Role::Composer),
            Role::Row => Some(Role::Navigation),
            _ => Some(Role::WorkspaceGround),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    Shape,
    Material,
    Elevation,
    Motion,
}

impl Slot {
    pub fn port(self) -> PortType {
        match self {
            Slot::Shape => PortType::Shape,
            Slot::Material => PortType::Material,
            Slot::Elevation => PortType::Elevation,
            Slot::Motion => PortType::Motion,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Slot::Shape => "shape",
            Slot::Material => "material",
            Slot::Elevation => "elevation",
            Slot::Motion => "motion",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleBinding {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slots: BTreeMap<Slot, NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "role", rename_all = "snake_case")]
pub enum Scope {
    Global,
    Role(Role),
}

impl Scope {
    pub fn label(&self) -> String {
        match self {
            Scope::Global => "global".into(),
            Scope::Role(r) => format!("role:{}", r.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinRecord {
    pub scope: Scope,
    pub role: ColorRole,
    pub pin: Pin,
}

/// Provenance of an applied pattern (exact revision and bound parameters).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternApplication {
    pub pattern: String,
    pub content_id: String,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub schema: String,
    pub name: String,
    #[serde(with = "u64_string")]
    pub seed: u64,
    pub graph: Graph,
    /// Node producing the palette seed.
    pub palette: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lighting: Option<NodeId>,
    #[serde(default)]
    pub roles: BTreeMap<Role, RoleBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<PatternApplication>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub requires: BTreeSet<String>,
    /// Opaque data this version does not understand; preserved, never executed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unsupported: BTreeMap<String, Json>,
}

/// One validated change to a candidate recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum Edit {
    SetParam {
        node: NodeId,
        param: String,
        value: ParamValue,
    },
    ClearParam {
        node: NodeId,
        param: String,
    },
    AddNode {
        node: NodeId,
        value: Node,
    },
    RemoveNode {
        node: NodeId,
    },
    Bind {
        role: Role,
        slot: Slot,
        node: Option<NodeId>,
    },
    Pin {
        scope: Scope,
        role: ColorRole,
        pin: Option<Pin>,
    },
    Rename {
        name: String,
    },
}

/// Where a role's slot value came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SlotOrigin {
    Bound {
        node: NodeId,
        pattern: Option<String>,
    },
    Inherited {
        from: Role,
        node: NodeId,
        pattern: Option<String>,
    },
    Default,
    /// The bound material needs a capability that is unavailable, or reduced
    /// transparency is on; `node` is the requested material.
    Fallback {
        node: Option<NodeId>,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedRole {
    pub role: Role,
    pub shape: Shape,
    pub shape_origin: SlotOrigin,
    /// Material as requested by the recipe.
    pub material: Material,
    /// Material the renderer should draw after capability/accessibility projection.
    pub effective_material: Material,
    pub material_origin: SlotOrigin,
    pub elevation: ResolvedElevation,
    pub elevation_origin: SlotOrigin,
    pub motion: SpringSpec,
    pub motion_origin: SlotOrigin,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolveOptions {
    /// Per-role evaluation context (bounds, density, scale); missing roles use the default.
    pub contexts: BTreeMap<Role, EvalContext>,
    pub default_context: EvalContext,
    pub capabilities: BTreeSet<String>,
    pub reduced_transparency: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedDesign {
    pub program_id: String,
    pub palette: ResolvedPaletteSet,
    /// Palettes for roles that carry role-scoped pins.
    pub role_palettes: BTreeMap<Role, ResolvedPaletteSet>,
    pub roles: BTreeMap<Role, ResolvedRole>,
}

impl ResolvedDesign {
    pub fn palette_for(&self, role: Role) -> &ResolvedPaletteSet {
        self.role_palettes.get(&role).unwrap_or(&self.palette)
    }
}

/// Everything the inspector shows for one role (DL-009).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoleInspection {
    pub role: Role,
    pub recipe: String,
    pub program_id: String,
    pub resolved: ResolvedRole,
    /// Parameters of the nodes behind each slot, with literal or expression form.
    pub parameters: Vec<InspectedParam>,
    pub pins: Vec<PinRecord>,
    /// Other roles affected by editing the nodes behind this role.
    pub shared_with: BTreeSet<Role>,
    /// Color roles drawn by this role's material, with origins.
    pub colors: Vec<(ColorRole, String, crate::palette::ColorOrigin)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectedParam {
    pub slot: Slot,
    pub node: NodeId,
    pub op: String,
    pub param: String,
    pub value: ParamValue,
    pub pattern: Option<String>,
}

impl Recipe {
    /// Program identity: everything except the display name.
    pub fn program_id(&self) -> DesignResult<String> {
        let mut clone = self.normalized();
        clone.name = String::new();
        content_id(&clone)
    }

    /// Canonical normal form: drop empty pins and bindings, sort pins.
    pub fn normalized(&self) -> Recipe {
        let mut r = self.clone();
        r.pins
            .retain(|p| p.pin.light.is_some() || p.pin.dark.is_some());
        r.pins
            .sort_by(|a, b| (&a.scope, a.role).cmp(&(&b.scope, b.role)));
        r.pins
            .dedup_by(|a, b| a.scope == b.scope && a.role == b.role);
        r.roles.retain(|_, b| !b.slots.is_empty());
        for node in r.graph.values_mut() {
            for v in node.params.values_mut() {
                if let ParamValue::Number { value, .. } = v {
                    if *value == 0.0 {
                        *value = 0.0;
                    }
                }
            }
        }
        r
    }

    /// Full validation before staging or activation.
    pub fn validate(&self, limits: &Limits) -> DesignResult<()> {
        if self.schema != RECIPE_SCHEMA {
            return Err(DesignError::Schema {
                expected: RECIPE_SCHEMA.into(),
                found: self.schema.clone(),
            });
        }
        limits.check("recipe name length", self.name.len(), limits.max_text_len)?;
        limits.check("patterns", self.patterns.len(), limits.max_patterns)?;
        limits.check(
            "unsupported entries",
            self.unsupported.len(),
            limits.max_unsupported_entries,
        )?;
        validate_graph(&self.graph, limits)?;
        match output_type(&self.graph, &self.palette) {
            Some(PortType::Palette) => {}
            Some(other) => {
                return Err(DesignError::TypeMismatch {
                    node: "recipe".into(),
                    param: "palette".into(),
                    expected: "palette".into(),
                    found: other.as_str().into(),
                })
            }
            None => {
                return Err(DesignError::MissingNode {
                    from: "recipe.palette".into(),
                    target: self.palette.clone(),
                })
            }
        }
        if let Some(l) = &self.lighting {
            if output_type(&self.graph, l) != Some(PortType::Lighting) {
                return Err(DesignError::MissingNode {
                    from: "recipe.lighting".into(),
                    target: l.clone(),
                });
            }
        }
        for (role, binding) in &self.roles {
            for (slot, node) in &binding.slots {
                match output_type(&self.graph, node) {
                    Some(t) if t == slot.port() => {}
                    found => {
                        return Err(DesignError::RoleBinding {
                            role: role.as_str().into(),
                            slot: slot.as_str().into(),
                            node: node.clone(),
                            expected: slot.port().as_str().into(),
                            found: found.map_or("missing node", |t| t.as_str()).into(),
                        })
                    }
                }
            }
        }
        for pin in &self.pins {
            for text in [&pin.pin.light, &pin.pin.dark].into_iter().flatten() {
                crate::color::parse_color(text)?;
            }
        }
        Ok(())
    }

    /// Apply one edit, returning the validated new candidate.
    pub fn apply(&self, edit: &Edit, limits: &Limits) -> DesignResult<Recipe> {
        let mut next = self.clone();
        match edit {
            Edit::SetParam { node, param, value } => {
                let n = next
                    .graph
                    .get_mut(node)
                    .ok_or_else(|| DesignError::MissingNode {
                        from: "edit".into(),
                        target: node.clone(),
                    })?;
                n.params.insert(param.clone(), value.clone());
            }
            Edit::ClearParam { node, param } => {
                if let Some(n) = next.graph.get_mut(node) {
                    n.params.remove(param);
                }
            }
            Edit::AddNode { node, value } => {
                next.graph.insert(node.clone(), value.clone());
            }
            Edit::RemoveNode { node } => {
                next.graph.remove(node);
                for b in next.roles.values_mut() {
                    b.slots.retain(|_, n| n != node);
                }
            }
            Edit::Bind { role, slot, node } => {
                let b = next.roles.entry(*role).or_default();
                match node {
                    Some(n) => {
                        b.slots.insert(*slot, n.clone());
                    }
                    None => {
                        b.slots.remove(slot);
                    }
                }
            }
            Edit::Pin { scope, role, pin } => {
                next.pins
                    .retain(|p| !(p.scope == *scope && p.role == *role));
                if let Some(pin) = pin {
                    next.pins.push(PinRecord {
                        scope: scope.clone(),
                        role: *role,
                        pin: pin.clone(),
                    });
                }
            }
            Edit::Rename { name } => next.name = name.clone(),
        }
        let next = next.normalized();
        next.validate(limits)?;
        Ok(next)
    }

    fn pins_for(&self, scope: &Scope) -> BTreeMap<ColorRole, Pin> {
        let mut out = BTreeMap::new();
        for p in self.pins.iter().filter(|p| p.scope == Scope::Global) {
            out.insert(p.role, p.pin.clone());
        }
        if let Scope::Role(_) = scope {
            for p in self.pins.iter().filter(|p| &p.scope == scope) {
                out.insert(p.role, p.pin.clone());
            }
        }
        out
    }

    /// The node bound for a role slot, following inheritance (never for elevation).
    pub fn binding(&self, role: Role, slot: Slot) -> Option<(NodeId, Option<Role>)> {
        let mut current = Some(role);
        while let Some(r) = current {
            if let Some(n) = self.roles.get(&r).and_then(|b| b.slots.get(&slot)) {
                return Some((n.clone(), (r != role).then_some(r)));
            }
            if slot == Slot::Elevation {
                return None;
            }
            current = r.parent();
        }
        None
    }

    /// Resolve every role. The recipe must validate.
    pub fn resolve(
        &self,
        options: &ResolveOptions,
        limits: &Limits,
    ) -> DesignResult<ResolvedDesign> {
        self.validate(limits)?;
        let program_id = self.program_id()?;
        let base_values = evaluate(&self.graph, &options.default_context)?;
        let seed = match base_values.get(&self.palette) {
            Some(Value::Palette { seed }) => seed.clone(),
            _ => {
                return Err(DesignError::MissingNode {
                    from: "recipe.palette".into(),
                    target: self.palette.clone(),
                })
            }
        };
        let palette = resolve_palette(&seed, &self.pins_for(&Scope::Global), "global")?;
        let mut role_palettes = BTreeMap::new();
        let scoped: BTreeSet<Role> = self
            .pins
            .iter()
            .filter_map(|p| match p.scope {
                Scope::Role(r) => Some(r),
                Scope::Global => None,
            })
            .collect();
        for role in scoped {
            let scope = Scope::Role(role);
            role_palettes.insert(
                role,
                resolve_palette(&seed, &self.pins_for(&scope), &scope.label())?,
            );
        }
        let default_lighting = match self.lighting.as_ref().and_then(|l| base_values.get(l)) {
            Some(Value::Lighting { lighting }) => *lighting,
            _ => Lighting::default(),
        };

        let mut roles = BTreeMap::new();
        for role in Role::ALL {
            let ctx = options
                .contexts
                .get(&role)
                .copied()
                .unwrap_or(options.default_context);
            let values = if ctx == options.default_context {
                base_values.clone()
            } else {
                evaluate(&self.graph, &ctx)?
            };
            let origin_of = |slot: Slot| -> (Option<NodeId>, SlotOrigin) {
                match self.binding(role, slot) {
                    Some((node, None)) => {
                        let pattern = self.graph.get(&node).and_then(|n| n.pattern.clone());
                        (Some(node.clone()), SlotOrigin::Bound { node, pattern })
                    }
                    Some((node, Some(from))) => {
                        let pattern = self.graph.get(&node).and_then(|n| n.pattern.clone());
                        (
                            Some(node.clone()),
                            SlotOrigin::Inherited {
                                from,
                                node,
                                pattern,
                            },
                        )
                    }
                    None => (None, SlotOrigin::Default),
                }
            };
            let (shape_node, shape_origin) = origin_of(Slot::Shape);
            let shape = match shape_node.and_then(|n| values.get(&n).cloned()) {
                Some(Value::Shape { shape }) => shape,
                _ => Shape::Rect,
            };
            let (material_node, mut material_origin) = origin_of(Slot::Material);
            let material = match material_node.as_ref().and_then(|n| values.get(n).cloned()) {
                Some(Value::Material { material }) => material,
                _ => Material::Pigment {
                    role: if role == Role::WorkspaceGround {
                        ColorRole::Canvas
                    } else {
                        ColorRole::Panel
                    },
                },
            };
            let mut effective_material = material.clone();
            if options.reduced_transparency {
                let projected = material.reduced_transparency();
                if projected != material {
                    effective_material = projected;
                    material_origin = SlotOrigin::Fallback {
                        node: material_node.clone(),
                        reason: "reduced transparency".into(),
                    };
                }
            } else if let Some(cap) = material.required_capability() {
                if !options.capabilities.contains(cap) {
                    effective_material = material.fallback();
                    material_origin = SlotOrigin::Fallback {
                        node: material_node.clone(),
                        reason: format!("renderer lacks `{cap}`"),
                    };
                }
            }
            let (elevation_node, elevation_origin) = origin_of(Slot::Elevation);
            let elevation = match elevation_node.and_then(|n| values.get(&n).cloned()) {
                Some(Value::Elevation { elevation }) => elevation,
                _ => resolve_elevation(ElevationLevel::Ground, None, &default_lighting)?,
            };
            let (motion_node, motion_origin) = origin_of(Slot::Motion);
            let motion = match motion_node.and_then(|n| values.get(&n).cloned()) {
                Some(Value::Motion { spring }) => spring,
                _ => SpringSpec::default(),
            };
            roles.insert(
                role,
                ResolvedRole {
                    role,
                    shape,
                    shape_origin,
                    material,
                    effective_material,
                    material_origin,
                    elevation,
                    elevation_origin,
                    motion,
                    motion_origin,
                },
            );
        }
        Ok(ResolvedDesign {
            program_id,
            palette,
            role_palettes,
            roles,
        })
    }

    /// Roles whose resolved values change when `node` changes (transitively).
    pub fn dependents(&self, node: &str) -> BTreeSet<Role> {
        let deps = dependencies(&self.graph);
        let mut affected: BTreeSet<NodeId> = BTreeSet::from([node.to_string()]);
        loop {
            let before = affected.len();
            for (id, ins) in &deps {
                if ins.iter().any(|i| affected.contains(i)) {
                    affected.insert(id.clone());
                }
            }
            if affected.len() == before {
                break;
            }
        }
        let mut roles = BTreeSet::new();
        if affected.contains(&self.palette) {
            roles.extend(Role::ALL);
        }
        for role in Role::ALL {
            for slot in [Slot::Shape, Slot::Material, Slot::Elevation, Slot::Motion] {
                if let Some((n, _)) = self.binding(role, slot) {
                    if affected.contains(&n) {
                        roles.insert(role);
                    }
                }
            }
        }
        roles
    }

    pub fn inspect(&self, design: &ResolvedDesign, role: Role) -> DesignResult<RoleInspection> {
        let resolved =
            design
                .roles
                .get(&role)
                .cloned()
                .ok_or_else(|| DesignError::MissingNode {
                    from: "inspect".into(),
                    target: role.as_str().into(),
                })?;
        let mut parameters = Vec::new();
        let mut shared_with = BTreeSet::new();
        for slot in [Slot::Shape, Slot::Material, Slot::Elevation, Slot::Motion] {
            if let Some((node_id, _)) = self.binding(role, slot) {
                if let Some(node) = self.graph.get(&node_id) {
                    for (param, value) in &node.params {
                        parameters.push(InspectedParam {
                            slot,
                            node: node_id.clone(),
                            op: node.op.clone(),
                            param: param.clone(),
                            value: value.clone(),
                            pattern: node.pattern.clone(),
                        });
                    }
                }
                shared_with.extend(self.dependents(&node_id));
            }
        }
        shared_with.remove(&role);
        let palette = design.palette_for(role);
        let mut colors = Vec::new();
        let mut color_roles: Vec<ColorRole> = vec![resolved.effective_material.base_role()];
        if let Material::Gradient { to, .. } = resolved.effective_material {
            color_roles.push(to);
        }
        for cr in color_roles {
            for scheme in [&palette.light, &palette.dark] {
                if let Some(c) = scheme.colors.get(&cr) {
                    colors.push((cr, c.hex.clone(), c.origin.clone()));
                }
            }
        }
        let pins = self
            .pins
            .iter()
            .filter(|p| p.scope == Scope::Global || p.scope == Scope::Role(role))
            .cloned()
            .collect();
        Ok(RoleInspection {
            role,
            recipe: self.name.clone(),
            program_id: design.program_id.clone(),
            resolved,
            parameters,
            pins,
            shared_with,
            colors,
        })
    }

    /// The shipped Calm expression: continuous ground, one raised functional
    /// composer surface with continuous corners, quiet flat rows, floating
    /// popovers. A default, not a restriction.
    pub fn calm() -> Recipe {
        let px = ParamValue::px;
        let text = ParamValue::text;
        let mut graph = Graph::new();
        let mut add = |id: &str, node: Node| {
            graph.insert(id.to_string(), node);
        };
        add(
            "palette",
            Node::new("palette.oklch")
                .with("canvas", text("#f5f2eb"))
                .with("accent", text("#7b3a2c"))
                .with("dark_canvas", text("#1d1b19"))
                .with("icon_mode", text("harmonized")),
        );
        add("light", Node::new("lighting"));
        add("ground.shape", Node::new("shape.rect"));
        add(
            "ground.material",
            Node::new("material.pigment").with("role", text("canvas")),
        );
        add(
            "surface.shape",
            Node::new("shape.continuous_rect")
                .with("radius", px(14.0))
                .with("smoothing", ParamValue::number(0.6)),
        );
        add(
            "surface.material",
            Node::new("material.pigment").with("role", text("elevated")),
        );
        add(
            "surface.elevation",
            Node::new("elevation")
                .with("level", text("raised"))
                .with("lighting", ParamValue::reference("light")),
        );
        add(
            "control.shape",
            Node::new("shape.continuous_rect")
                .with("radius", px(8.0))
                .with("smoothing", ParamValue::number(0.6)),
        );
        add(
            "inner.shape",
            Node::new("shape.inset")
                .with("base", ParamValue::reference("surface.shape"))
                .with("amount", px(6.0)),
        );
        add(
            "panel.material",
            Node::new("material.pigment").with("role", text("panel")),
        );
        add(
            "popover.elevation",
            Node::new("elevation")
                .with("level", text("floating"))
                .with("lighting", ParamValue::reference("light")),
        );
        add("motion", Node::new("motion.spring"));
        let mut roles = BTreeMap::new();
        let mut bind = |role: Role, slots: &[(Slot, &str)]| {
            roles.insert(
                role,
                RoleBinding {
                    slots: slots.iter().map(|(s, n)| (*s, n.to_string())).collect(),
                },
            );
        };
        bind(
            Role::WorkspaceGround,
            &[
                (Slot::Shape, "ground.shape"),
                (Slot::Material, "ground.material"),
                (Slot::Motion, "motion"),
            ],
        );
        bind(
            Role::Composer,
            &[
                (Slot::Shape, "surface.shape"),
                (Slot::Material, "surface.material"),
                (Slot::Elevation, "surface.elevation"),
            ],
        );
        bind(Role::Input, &[(Slot::Shape, "inner.shape")]);
        bind(Role::Toolbar, &[(Slot::Shape, "control.shape")]);
        bind(Role::Row, &[(Slot::Shape, "control.shape")]);
        bind(Role::Navigation, &[(Slot::Material, "ground.material")]);
        bind(
            Role::Popover,
            &[
                (Slot::Shape, "surface.shape"),
                (Slot::Material, "surface.material"),
                (Slot::Elevation, "popover.elevation"),
            ],
        );
        bind(
            Role::TerminalHost,
            &[
                (Slot::Shape, "control.shape"),
                (Slot::Material, "panel.material"),
            ],
        );
        bind(
            Role::BrowserHost,
            &[
                (Slot::Shape, "control.shape"),
                (Slot::Material, "panel.material"),
            ],
        );
        Recipe {
            schema: RECIPE_SCHEMA.into(),
            name: "Calm".into(),
            seed: 1,
            graph,
            palette: "palette".into(),
            lighting: Some("light".into()),
            roles,
            pins: Vec::new(),
            patterns: Vec::new(),
            requires: BTreeSet::new(),
            unsupported: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calm_resolves_with_origins() {
        let r = Recipe::calm();
        let d = r
            .resolve(&ResolveOptions::default(), &Limits::default())
            .unwrap();
        let input = &d.roles[&Role::Input];
        assert!(matches!(input.shape, Shape::Inset { .. }));
        assert!(matches!(
            &input.material_origin,
            SlotOrigin::Inherited {
                from: Role::Composer,
                ..
            }
        ));
        // Elevation is not inherited: the input inside the raised composer stays flat.
        assert_eq!(input.elevation.level, ElevationLevel::Ground);
        assert!(input.elevation.contact.is_none());
        assert_eq!(
            d.roles[&Role::Composer].elevation.level,
            ElevationLevel::Raised
        );
    }

    #[test]
    fn program_id_ignores_name_and_order() {
        let a = Recipe::calm();
        let mut b = a.clone();
        b.name = "Renamed".into();
        assert_eq!(a.program_id().unwrap(), b.program_id().unwrap());
        let c = a
            .apply(
                &Edit::SetParam {
                    node: "surface.shape".into(),
                    param: "radius".into(),
                    value: ParamValue::px(20.0),
                },
                &Limits::default(),
            )
            .unwrap();
        assert_ne!(a.program_id().unwrap(), c.program_id().unwrap());
    }

    #[test]
    fn dependents_follow_references() {
        let r = Recipe::calm();
        let deps = r.dependents("surface.shape");
        assert!(
            deps.contains(&Role::Composer)
                && deps.contains(&Role::Input)
                && deps.contains(&Role::Popover)
        );
        assert!(!deps.contains(&Role::Row));
    }

    #[test]
    fn glass_without_backdrop_falls_back_with_reason() {
        let r = Recipe::calm()
            .apply(
                &Edit::AddNode {
                    node: "glass".into(),
                    value: Node::new("material.glass").with("tint", ParamValue::text("panel")),
                },
                &Limits::default(),
            )
            .unwrap()
            .apply(
                &Edit::Bind {
                    role: Role::Composer,
                    slot: Slot::Material,
                    node: Some("glass".into()),
                },
                &Limits::default(),
            )
            .unwrap();
        let d = r
            .resolve(&ResolveOptions::default(), &Limits::default())
            .unwrap();
        let c = &d.roles[&Role::Composer];
        assert!(matches!(c.effective_material, Material::Frost { .. }));
        assert!(
            matches!(&c.material_origin, SlotOrigin::Fallback { reason, .. } if reason.contains("backdrop"))
        );
        let with_cap = ResolveOptions {
            capabilities: BTreeSet::from(["backdrop".to_string()]),
            ..Default::default()
        };
        let d2 = r.resolve(&with_cap, &Limits::default()).unwrap();
        assert!(matches!(
            d2.roles[&Role::Composer].effective_material,
            Material::Glass { .. }
        ));
        let reduced = ResolveOptions {
            reduced_transparency: true,
            ..with_cap
        };
        let d3 = r.resolve(&reduced, &Limits::default()).unwrap();
        assert!(matches!(
            d3.roles[&Role::Composer].effective_material,
            Material::Pigment { .. }
        ));
    }

    #[test]
    fn role_scoped_pin_stays_in_scope() {
        let r = Recipe::calm()
            .apply(
                &Edit::Pin {
                    scope: Scope::Role(Role::Composer),
                    role: ColorRole::ActionAccent,
                    pin: Some(Pin::both("#226688")),
                },
                &Limits::default(),
            )
            .unwrap();
        let d = r
            .resolve(&ResolveOptions::default(), &Limits::default())
            .unwrap();
        assert_eq!(
            d.palette_for(Role::Composer)
                .light
                .hex(ColorRole::ActionAccent),
            "#226688"
        );
        assert_ne!(
            d.palette_for(Role::Row).light.hex(ColorRole::ActionAccent),
            "#226688"
        );
    }
}
