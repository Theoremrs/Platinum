//! Data-oriented records for canvases, placements, canonical objects, steps,
//! typed connections, execution runs, saved results, and readiness/freshness (`DOD-001..007`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{
    CanvasId, ConnectionId, DependencyId, ObjectId, OperationKindId, PlacementId, PortId, ResultId,
    Revision, RunId, SpaceId, StepId,
};
use crate::types::{RelationshipKind, TypedValue};

/// Explicit bounded capacity limits (`DOD-007`).
pub const MAX_CANVASES: usize = 256;
pub const MAX_PLACEMENTS_PER_CANVAS: usize = 2048;
pub const MAX_CONNECTIONS_PER_CANVAS: usize = 4096;
pub const MAX_EXECUTION_HISTORY: usize = 1024;

/// 2D logical canvas coordinate (layout-only; never changes object or program identity).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasPoint {
    pub x: f32,
    pub y: f32,
}

impl CanvasPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Active workbench context preserving Plan / Operate / History semantics (`GWB-MM-007`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkbenchContextMode {
    #[default]
    Plan,
    Operate,
    History,
}

impl WorkbenchContextMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Operate => "Operate",
            Self::History => "History",
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::Plan => "Author inputs, steps, and connections without starting runs.",
            Self::Operate => "Run calculations and steer active work with explicit scope.",
            Self::History => "Inspect saved results and input lineage without re-running.",
        }
    }
}

/// Independently owned material object (input list, budget amount, document, or custom data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialObject {
    pub object_id: ObjectId,
    pub title: String,
    pub value: TypedValue,
    pub revision: Revision,
    pub digest: String,
    pub created_seq: u64,
    pub updated_seq: u64,
}

/// Authored operation step instance on a canvas (references a registered `OperationKindId`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepDefinition {
    pub step_id: StepId,
    pub kind_id: OperationKindId,
    pub title: String,
    pub revision: Revision,
    #[serde(default)]
    pub notes: String,
}

/// What canonical entity a placement on a canvas refers to.
///
/// Placement is NOT duplication: multiple placements across canvases may reference the same
/// canonical `ObjectId` or `ResultId`. Removing a placement leaves the underlying owner intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target_kind", rename_all = "snake_case")]
pub enum PlacementTarget {
    Object {
        object_id: ObjectId,
    },
    Step {
        step_id: StepId,
    },
    Result {
        result_id: ResultId,
    },
    Machine {
        resource_id: String,
        label: String,
    },
    ActiveRun {
        run_id: String,
        thread_title: String,
    },
}

/// One placed card on a canvas with layout-only coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasPlacement {
    pub placement_id: PlacementId,
    pub target: PlacementTarget,
    pub position: CanvasPoint,
}

/// Source endpoint of a typed connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "endpoint_kind", rename_all = "snake_case")]
pub enum ConnectionEndpoint {
    ObjectOutput { object_id: ObjectId },
    StepOutput { step_id: StepId, port_id: PortId },
    ResultOutput { result_id: ResultId },
    MachineNode { resource_id: String },
    ActiveRunNode { run_id: String },
}

/// Target endpoint of a typed connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target_kind", rename_all = "snake_case")]
pub enum ConnectionTarget {
    StepInput { step_id: StepId, port_id: PortId },
    StepSchedule { step_id: StepId },
    WorkAssignment { work_id: String },
    Container { placement_id: PlacementId },
}

/// Named, typed relationship between two items on a canvas (`GWB-MM-003`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphConnection {
    pub connection_id: ConnectionId,
    pub relationship: RelationshipKind,
    pub from: ConnectionEndpoint,
    pub to: ConnectionTarget,
}

/// Saved canvas composition — exists independently of any program, model, runtime, or trigger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasRecord {
    pub canvas_id: CanvasId,
    pub title: String,
    /// Optional Space membership; canvases may be free (`None`) or belong to a Space (`Some`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<SpaceId>,
    #[serde(default)]
    pub placements: Vec<CanvasPlacement>,
    #[serde(default)]
    pub connections: Vec<GraphConnection>,
    #[serde(default)]
    pub context_mode: WorkbenchContextMode,
    pub revision: Revision,
    pub created_seq: u64,
    pub updated_seq: u64,
}

/// Immutable snapshot of one upstream input that produced a [`ResultRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputBasisSnapshot {
    pub port_id: PortId,
    pub port_label: String,
    pub source_id: String,
    pub source_label: String,
    pub source_revision: Revision,
    pub source_digest: String,
    pub value_summary: String,
}

/// Canonical saved output produced by an admitted execution (`GWB-MM-006`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultRecord {
    pub result_id: ResultId,
    pub producer_step_id: StepId,
    pub producer_title: String,
    pub run_id: RunId,
    /// Primary output value (the first declared output port, or sole output value).
    pub value: TypedValue,
    /// Per-port output values for operations declaring one or more named output ports.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub port_values: BTreeMap<PortId, TypedValue>,
    pub input_basis: Vec<InputBasisSnapshot>,
    pub produced_seq: u64,
}

impl ResultRecord {
    /// Resolve the typed value produced for a specific named output port.
    ///
    /// Legacy single-output records with empty `port_values` fall back to `self.value`;
    /// records with explicit `port_values` resolve strictly by `port_id`.
    pub fn value_for_port(&self, port_id: &PortId) -> Option<&TypedValue> {
        if self.port_values.is_empty() {
            Some(&self.value)
        } else {
            self.port_values.get(port_id)
        }
    }
}

/// Honest freshness status of a saved result against current live upstream inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "freshness", rename_all = "snake_case")]
pub enum ResultFreshness {
    /// All upstream inputs still match the exact revision and digest recorded in `input_basis`.
    Current,
    /// One or more upstream inputs changed or were disconnected after this result was produced.
    Stale { reasons: Vec<String> },
}

impl ResultFreshness {
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::Stale { .. })
    }
}

/// Lifecycle state of one execution run (distinguishing Pending from Completed honestly).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "run_status", rename_all = "snake_case")]
pub enum ExecutionRunStatus {
    Pending,
    Running,
    Completed { result_id: ResultId },
    Failed { code: String, reason: String },
    Cancelled { reason: String },
}

impl ExecutionRunStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Completed { .. } => "Completed",
            Self::Failed { .. } => "Failed",
            Self::Cancelled { .. } => "Cancelled",
        }
    }
}

/// Durable execution ledger entry maintained by the execution owner.
///
/// Captures the exact `step_kind_id`, `step_revision`, `admitted_inputs`, and `input_basis`
/// at admission so completion executes the admitted snapshot rather than drifting if the
/// plan or live objects are edited while the run is in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionRecord {
    pub run_id: RunId,
    pub step_id: StepId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_kind_id: Option<OperationKindId>,
    #[serde(default)]
    pub step_revision: Revision,
    pub step_title: String,
    pub target_summary: String,
    pub status: ExecutionRunStatus,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub admitted_inputs: BTreeMap<PortId, TypedValue>,
    pub input_basis: Vec<InputBasisSnapshot>,
    pub dispatch_seq: u64,
}

/// Local explanation and recovery guidance when a connection is rejected (`GWB-MM-T02`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{reason}")]
pub struct ConnectionRefusal {
    pub source_label: String,
    pub source_type_label: String,
    pub target_step_label: String,
    pub target_port_label: String,
    pub expected_type_label: String,
    pub reason: String,
    pub remedy: String,
}

/// One actionable blocking condition on an operation step (`GWB-MM-005`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessBlocker {
    pub code: String,
    pub message: String,
    pub remedy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_dependency: Option<DependencyId>,
}

/// Pre-execution readiness summary shown beside a step's scoped action (`GWB-MM-004/005`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "readiness", rename_all = "snake_case")]
pub enum StepReadiness {
    Ready {
        action_label: String,
        target_summary: String,
        connected_inputs: Vec<String>,
    },
    Blocked {
        blockers: Vec<ReadinessBlocker>,
    },
    ManualOnly {
        note: String,
    },
    Unsupported {
        reason: String,
        remedy: String,
    },
}

/// Independent owner readback snapshot for verification and persistence checks (`GWB-MM-T01/T05`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnerReadbackSnapshot {
    pub dispatch_count: u64,
    pub canvas_count: usize,
    pub object_count: usize,
    pub step_count: usize,
    pub result_count: usize,
    pub run_count: usize,
    pub canvases: BTreeMap<CanvasId, CanvasRecord>,
    pub objects: BTreeMap<ObjectId, MaterialObject>,
    pub results: BTreeMap<ResultId, ResultRecord>,
    pub runs: BTreeMap<RunId, ExecutionRecord>,
}
