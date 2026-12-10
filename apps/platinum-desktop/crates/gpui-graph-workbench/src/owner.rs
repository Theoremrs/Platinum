//! Durable, separated authoritative owners for Graph Workbench objects, saved canvases,
//! and execution/result lineage (`DOD-002`, `DOD-003`, `GWB-FND-003`, `GWB-PGM-005..007`).
//!
//! Three independent files live under the owner directory so canvas/placement edits,
//! canonical material objects, and execution history/results never collapse into one blob:
//! - `objects.json` — canonical typed inputs & material objects (`ObjectId`, `Revision`)
//! - `canvases.json` — saved canvases, placements, layout positions, steps, connections
//! - `executions.json` — execution runs, canonical saved results, and durable `dispatch_count`

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ids::{
    CanvasId, ConnectionId, DependencyId, ObjectId, OperationKindId, PlacementId, PortId, ResultId,
    Revision, RunId, SpaceId, StepId,
};
use crate::model::{
    CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionEndpoint, ConnectionRefusal,
    ConnectionTarget, ExecutionRecord, ExecutionRunStatus, GraphConnection, MAX_CANVASES,
    MAX_CONNECTIONS_PER_CANVAS, MAX_EXECUTION_HISTORY, MAX_PLACEMENTS_PER_CANVAS, MaterialObject,
    OwnerReadbackSnapshot, PlacementTarget, ResultFreshness, ResultRecord, StepDefinition,
    StepReadiness, WorkbenchContextMode,
};
use crate::registry::{
    DependencyAvailability, ExecutionRefusal, OperationDescriptor, OperationRegistry,
};
use crate::types::{RelationshipKind, TypedValue};
use crate::validation::{
    ValidationContext, evaluate_result_freshness, evaluate_step_readiness, resolve_step_inputs,
    validate_connection,
};

/// Errors produced by [`WorkbenchOwner`] operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkbenchError {
    #[error("storage error: {0}")]
    Storage(String),
    #[error("capacity limit reached: {0}")]
    CapacityExceeded(String),
    #[error("canvas `{0}` not found")]
    CanvasNotFound(CanvasId),
    #[error("object `{0}` not found")]
    ObjectNotFound(ObjectId),
    #[error("step `{0}` not found")]
    StepNotFound(StepId),
    #[error("result `{0}` not found")]
    ResultNotFound(ResultId),
    #[error("run `{0}` not found")]
    RunNotFound(RunId),
    #[error("operation kind `{0}` is not registered")]
    UnknownOperation(OperationKindId),
    #[error(transparent)]
    ConnectionRefused(#[from] Box<ConnectionRefusal>),
    #[error(transparent)]
    ExecutionRefused(#[from] Box<ExecutionRefusal>),
    #[error("step is blocked: {0}")]
    StepBlocked(String),
    #[error("invalid title: {0}")]
    InvalidTitle(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedObjects {
    schema_version: u32,
    next_seq: u64,
    objects: BTreeMap<ObjectId, MaterialObject>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedCanvases {
    schema_version: u32,
    next_seq: u64,
    canvases: BTreeMap<CanvasId, CanvasRecord>,
    steps: BTreeMap<StepId, StepDefinition>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedExecutions {
    schema_version: u32,
    dispatch_count: u64,
    next_seq: u64,
    runs: BTreeMap<RunId, ExecutionRecord>,
    results: BTreeMap<ResultId, ResultRecord>,
    latest_result_by_step: BTreeMap<StepId, ResultId>,
}

/// Authoritative Graph Workbench owner coordinating objects, canvases, and executions.
pub struct WorkbenchOwner {
    storage_dir: Option<PathBuf>,
    objects: PersistedObjects,
    canvases: PersistedCanvases,
    executions: PersistedExecutions,
    registry: OperationRegistry,
    dependencies: DependencyAvailability,
    /// Optional fault injection: fail next canvas save to verify recovery without losing intent.
    fail_next_write: Option<String>,
}

impl WorkbenchOwner {
    /// Create an empty in-memory owner with the supplied operation registry and dependency state.
    pub fn new_in_memory(
        registry: OperationRegistry,
        dependencies: DependencyAvailability,
    ) -> Self {
        Self {
            storage_dir: None,
            objects: PersistedObjects {
                schema_version: 1,
                ..Default::default()
            },
            canvases: PersistedCanvases {
                schema_version: 1,
                ..Default::default()
            },
            executions: PersistedExecutions {
                schema_version: 1,
                ..Default::default()
            },
            registry,
            dependencies,
            fail_next_write: None,
        }
    }

    /// Open or initialize durable files under `storage_dir`.
    ///
    /// Reading/reopening NEVER dispatches any execution (`dispatch_count` is preserved verbatim).
    pub fn open(
        storage_dir: impl AsRef<Path>,
        registry: OperationRegistry,
        dependencies: DependencyAvailability,
    ) -> Result<Self, WorkbenchError> {
        let dir = storage_dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir).map_err(|e| WorkbenchError::Storage(e.to_string()))?;

        let objects: PersistedObjects = read_json_or_default(&dir.join("objects.json"))?;
        let canvases: PersistedCanvases = read_json_or_default(&dir.join("canvases.json"))?;
        let executions: PersistedExecutions = read_json_or_default(&dir.join("executions.json"))?;

        Ok(Self {
            storage_dir: Some(dir),
            objects,
            canvases,
            executions,
            registry,
            dependencies,
            fail_next_write: None,
        })
    }

    /// Read an independent snapshot straight from disk (oracle verification for `GWB-MM-T01/T05`).
    pub fn read_disk_snapshot(
        storage_dir: impl AsRef<Path>,
    ) -> Result<OwnerReadbackSnapshot, WorkbenchError> {
        let dir = storage_dir.as_ref();
        let objects: PersistedObjects = read_json_or_default(&dir.join("objects.json"))?;
        let canvases: PersistedCanvases = read_json_or_default(&dir.join("canvases.json"))?;
        let executions: PersistedExecutions = read_json_or_default(&dir.join("executions.json"))?;
        Ok(OwnerReadbackSnapshot {
            dispatch_count: executions.dispatch_count,
            canvas_count: canvases.canvases.len(),
            object_count: objects.objects.len(),
            step_count: canvases.steps.len(),
            result_count: executions.results.len(),
            run_count: executions.runs.len(),
            canvases: canvases.canvases,
            objects: objects.objects,
            results: executions.results,
            runs: executions.runs,
        })
    }

    /// Snapshot current authoritative owner state in memory.
    pub fn readback(&self) -> OwnerReadbackSnapshot {
        OwnerReadbackSnapshot {
            dispatch_count: self.executions.dispatch_count,
            canvas_count: self.canvases.canvases.len(),
            object_count: self.objects.objects.len(),
            step_count: self.canvases.steps.len(),
            result_count: self.executions.results.len(),
            run_count: self.executions.runs.len(),
            canvases: self.canvases.canvases.clone(),
            objects: self.objects.objects.clone(),
            results: self.executions.results.clone(),
            runs: self.executions.runs.clone(),
        }
    }

    fn validation_ctx(&self) -> ValidationContext<'_> {
        ValidationContext {
            objects: &self.objects.objects,
            steps: &self.canvases.steps,
            results: &self.executions.results,
            latest_result_by_step: &self.executions.latest_result_by_step,
            registry: &self.registry,
            dependencies: &self.dependencies,
        }
    }

    pub fn registry(&self) -> &OperationRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut OperationRegistry {
        &mut self.registry
    }

    pub fn dependencies(&self) -> &DependencyAvailability {
        &self.dependencies
    }

    pub fn set_dependency_available(&mut self, id: DependencyId, available: bool) {
        if available {
            self.dependencies.mark_available(id);
        } else {
            self.dependencies.mark_unavailable(&id);
        }
    }

    /// Inject a one-shot storage write error (used by recovery tests).
    pub fn inject_next_write_failure(&mut self, reason: impl Into<String>) {
        self.fail_next_write = Some(reason.into());
    }

    pub fn dispatch_count(&self) -> u64 {
        self.executions.dispatch_count
    }

    pub fn search_operations(&self, query: &str) -> Vec<OperationDescriptor> {
        self.registry.search(query)
    }

    // -------------------------------------------------------------------------
    // Saved Canvases & Placements
    // -------------------------------------------------------------------------

    /// Create an empty saved canvas without requiring a program, model, runtime, or trigger.
    pub fn create_canvas(
        &mut self,
        title: impl Into<String>,
        space_id: Option<SpaceId>,
    ) -> Result<CanvasRecord, WorkbenchError> {
        if self.canvases.canvases.len() >= MAX_CANVASES {
            return Err(WorkbenchError::CapacityExceeded(format!(
                "maximum of {MAX_CANVASES} canvases reached"
            )));
        }
        let raw_title = title.into();
        let trimmed = raw_title.trim();
        let final_title = if trimmed.is_empty() {
            format!("Untitled canvas {}", self.canvases.canvases.len() + 1)
        } else {
            trimmed.to_string()
        };
        self.canvases.next_seq += 1;
        let seq = self.canvases.next_seq;
        let canvas = CanvasRecord {
            canvas_id: CanvasId::generate("canvas"),
            title: final_title,
            space_id,
            placements: Vec::new(),
            connections: Vec::new(),
            context_mode: WorkbenchContextMode::Plan,
            revision: Revision(1),
            created_seq: seq,
            updated_seq: seq,
        };
        self.canvases
            .canvases
            .insert(canvas.canvas_id.clone(), canvas.clone());
        if let Err(err) = self.flush_canvases() {
            self.canvases.canvases.remove(&canvas.canvas_id);
            return Err(err);
        }
        Ok(canvas)
    }

    pub fn list_canvases(&self) -> Vec<&CanvasRecord> {
        let mut items: Vec<&CanvasRecord> = self.canvases.canvases.values().collect();
        items.sort_by_key(|c| c.created_seq);
        items
    }

    pub fn canvas(&self, canvas_id: &CanvasId) -> Option<&CanvasRecord> {
        self.canvases.canvases.get(canvas_id)
    }

    pub fn set_canvas_context_mode(
        &mut self,
        canvas_id: &CanvasId,
        mode: WorkbenchContextMode,
    ) -> Result<(), WorkbenchError> {
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        canvas.context_mode = mode;
        self.flush_canvases()
    }

    pub fn rename_canvas(
        &mut self,
        canvas_id: &CanvasId,
        new_title: impl Into<String>,
    ) -> Result<(), WorkbenchError> {
        let title = new_title.into().trim().to_string();
        if title.is_empty() {
            return Err(WorkbenchError::InvalidTitle(
                "Canvas title cannot be empty.".to_string(),
            ));
        }
        self.canvases.next_seq += 1;
        let seq = self.canvases.next_seq;
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        canvas.title = title;
        canvas.revision = canvas.revision.next();
        canvas.updated_seq = seq;
        self.flush_canvases()
    }

    /// Layout-only move: updates ONLY the placement's position, never object/program identity
    /// or execution bindings (`GWB-MM-T04`, `GWB-FND-003`).
    pub fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
    ) -> Result<(), WorkbenchError> {
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        if let Some(p) = canvas
            .placements
            .iter_mut()
            .find(|p| &p.placement_id == placement_id)
        {
            p.position = position;
        }
        self.flush_canvases()
    }

    /// Remove a placement from one canvas WITHOUT deleting the underlying object or saved result
    /// (`GWB-MM-T05`, Amendment §2 "Remove from this canvas").
    pub fn remove_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
    ) -> Result<bool, WorkbenchError> {
        self.canvases.next_seq += 1;
        let seq = self.canvases.next_seq;
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        let before = canvas.placements.len();
        canvas
            .placements
            .retain(|p| &p.placement_id != placement_id);
        let removed = canvas.placements.len() != before;
        if removed {
            canvas.revision = canvas.revision.next();
            canvas.updated_seq = seq;
            self.flush_canvases()?;
        }
        Ok(removed)
    }

    // -------------------------------------------------------------------------
    // Canonical Material Objects (Inputs)
    // -------------------------------------------------------------------------

    /// Create an independently owned typed material object in `objects.json`.
    pub fn create_object(
        &mut self,
        title: impl Into<String>,
        value: TypedValue,
    ) -> Result<MaterialObject, WorkbenchError> {
        self.objects.next_seq += 1;
        let seq = self.objects.next_seq;
        let digest = value.content_digest();
        let obj = MaterialObject {
            object_id: ObjectId::generate("obj"),
            title: title.into(),
            value,
            revision: Revision(1),
            digest,
            created_seq: seq,
            updated_seq: seq,
        };
        self.objects
            .objects
            .insert(obj.object_id.clone(), obj.clone());
        self.flush_objects()?;
        Ok(obj)
    }

    /// Create an object and place a reference to it on `canvas_id`.
    pub fn add_object_to_canvas(
        &mut self,
        canvas_id: &CanvasId,
        title: impl Into<String>,
        value: TypedValue,
        position: CanvasPoint,
    ) -> Result<(MaterialObject, PlacementId), WorkbenchError> {
        if !self.canvases.canvases.contains_key(canvas_id) {
            return Err(WorkbenchError::CanvasNotFound(canvas_id.clone()));
        }
        let obj = self.create_object(title, value)?;
        let placement_id = self.place_target(
            canvas_id,
            PlacementTarget::Object {
                object_id: obj.object_id.clone(),
            },
            position,
        )?;
        Ok((obj, placement_id))
    }

    /// Update a canonical object's value in place (bumps `Revision`, preserves connections,
    /// NEVER auto-executes, leaves prior saved results visibly stale until explicit rerun).
    pub fn update_object_value(
        &mut self,
        object_id: &ObjectId,
        new_value: TypedValue,
    ) -> Result<MaterialObject, WorkbenchError> {
        self.objects.next_seq += 1;
        let seq = self.objects.next_seq;
        let obj = self
            .objects
            .objects
            .get_mut(object_id)
            .ok_or_else(|| WorkbenchError::ObjectNotFound(object_id.clone()))?;
        obj.digest = new_value.content_digest();
        obj.value = new_value;
        obj.revision = obj.revision.next();
        obj.updated_seq = seq;
        let updated = obj.clone();
        self.flush_objects()?;
        Ok(updated)
    }

    pub fn object(&self, object_id: &ObjectId) -> Option<&MaterialObject> {
        self.objects.objects.get(object_id)
    }

    pub fn objects(&self) -> &BTreeMap<ObjectId, MaterialObject> {
        &self.objects.objects
    }

    // -------------------------------------------------------------------------
    // Authored Steps & Typed Connections
    // -------------------------------------------------------------------------

    /// Add a registered operation step to a canvas (authoring only; dispatches zero runs).
    pub fn add_step_to_canvas(
        &mut self,
        canvas_id: &CanvasId,
        kind_id: &OperationKindId,
        custom_title: Option<String>,
        position: CanvasPoint,
    ) -> Result<(StepDefinition, PlacementId), WorkbenchError> {
        if !self.canvases.canvases.contains_key(canvas_id) {
            return Err(WorkbenchError::CanvasNotFound(canvas_id.clone()));
        }
        let desc = self
            .registry
            .descriptor(kind_id)
            .ok_or_else(|| WorkbenchError::UnknownOperation(kind_id.clone()))?;
        let title = custom_title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(desc.title);
        let step = StepDefinition {
            step_id: StepId::generate("step"),
            kind_id: kind_id.clone(),
            title,
            revision: Revision(1),
            notes: String::new(),
        };
        self.canvases
            .steps
            .insert(step.step_id.clone(), step.clone());
        let placement_id = self.place_target(
            canvas_id,
            PlacementTarget::Step {
                step_id: step.step_id.clone(),
            },
            position,
        )?;
        Ok((step, placement_id))
    }

    pub fn step(&self, step_id: &StepId) -> Option<&StepDefinition> {
        self.canvases.steps.get(step_id)
    }

    /// Place an existing canonical saved result onto another canvas by reference (`GWB-MM-T05`).
    ///
    /// Does NOT duplicate the result and NEVER dispatches its producer!
    pub fn place_result_on_canvas(
        &mut self,
        canvas_id: &CanvasId,
        result_id: &ResultId,
        position: CanvasPoint,
    ) -> Result<PlacementId, WorkbenchError> {
        if !self.executions.results.contains_key(result_id) {
            return Err(WorkbenchError::ResultNotFound(result_id.clone()));
        }
        self.place_target(
            canvas_id,
            PlacementTarget::Result {
                result_id: result_id.clone(),
            },
            position,
        )
    }

    /// Place an existing canonical object onto another canvas by reference (no duplication).
    pub fn place_object_on_canvas(
        &mut self,
        canvas_id: &CanvasId,
        object_id: &ObjectId,
        position: CanvasPoint,
    ) -> Result<PlacementId, WorkbenchError> {
        if !self.objects.objects.contains_key(object_id) {
            return Err(WorkbenchError::ObjectNotFound(object_id.clone()));
        }
        self.place_target(
            canvas_id,
            PlacementTarget::Object {
                object_id: object_id.clone(),
            },
            position,
        )
    }

    /// Place a machine card or active run reference on a canvas (for cross-domain views).
    pub fn place_external_reference(
        &mut self,
        canvas_id: &CanvasId,
        target: PlacementTarget,
        position: CanvasPoint,
    ) -> Result<PlacementId, WorkbenchError> {
        self.place_target(canvas_id, target, position)
    }

    fn place_target(
        &mut self,
        canvas_id: &CanvasId,
        target: PlacementTarget,
        position: CanvasPoint,
    ) -> Result<PlacementId, WorkbenchError> {
        self.canvases.next_seq += 1;
        let seq = self.canvases.next_seq;
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        if canvas.placements.len() >= MAX_PLACEMENTS_PER_CANVAS {
            return Err(WorkbenchError::CapacityExceeded(format!(
                "maximum of {MAX_PLACEMENTS_PER_CANVAS} placements per canvas reached"
            )));
        }
        let placement_id = PlacementId::generate("pl");
        canvas.placements.push(CanvasPlacement {
            placement_id: placement_id.clone(),
            target,
            position,
        });
        canvas.revision = canvas.revision.next();
        canvas.updated_seq = seq;
        self.flush_canvases()?;
        Ok(placement_id)
    }

    /// Validate and connect a typed relationship on `canvas_id`.
    ///
    /// For `UsesResult` targeting a step input port, replaces any prior connection to that exact
    /// input port cleanly after the new connection passes validation; if validation fails, the
    /// existing connections and all authored values remain completely untouched (`GWB-MM-T02`).
    pub fn connect(
        &mut self,
        canvas_id: &CanvasId,
        relationship: RelationshipKind,
        from: ConnectionEndpoint,
        to: ConnectionTarget,
    ) -> Result<GraphConnection, WorkbenchError> {
        let canvas = self
            .canvases
            .canvases
            .get(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        if canvas.connections.len() >= MAX_CONNECTIONS_PER_CANVAS {
            return Err(WorkbenchError::CapacityExceeded(format!(
                "maximum of {MAX_CONNECTIONS_PER_CANVAS} connections per canvas reached"
            )));
        }
        let ctx = self.validation_ctx();
        validate_connection(canvas, relationship, &from, &to, &ctx)?;

        self.canvases.next_seq += 1;
        let seq = self.canvases.next_seq;
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;

        // Single-wire input port semantics: replace any existing UsesResult on the same input port.
        if relationship == RelationshipKind::UsesResult
            && let ConnectionTarget::StepInput {
                step_id: ref target_step,
                port_id: ref target_port,
            } = to
        {
            canvas.connections.retain(|c| {
                !(c.relationship == RelationshipKind::UsesResult
                    && matches!(
                        &c.to,
                        ConnectionTarget::StepInput { step_id, port_id }
                            if step_id == target_step && port_id == target_port
                    ))
            });
        }

        let conn = GraphConnection {
            connection_id: ConnectionId::generate("conn"),
            relationship,
            from,
            to,
        };
        canvas.connections.push(conn.clone());
        canvas.revision = canvas.revision.next();
        canvas.updated_seq = seq;
        self.flush_canvases()?;
        Ok(conn)
    }

    pub fn disconnect(
        &mut self,
        canvas_id: &CanvasId,
        connection_id: &ConnectionId,
    ) -> Result<bool, WorkbenchError> {
        self.canvases.next_seq += 1;
        let seq = self.canvases.next_seq;
        let canvas = self
            .canvases
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        let before = canvas.connections.len();
        canvas
            .connections
            .retain(|c| &c.connection_id != connection_id);
        let removed = canvas.connections.len() != before;
        if removed {
            canvas.revision = canvas.revision.next();
            canvas.updated_seq = seq;
            self.flush_canvases()?;
        }
        Ok(removed)
    }

    // -------------------------------------------------------------------------
    // Readiness, Execution (Pending -> Completed), & Freshness
    // -------------------------------------------------------------------------

    pub fn step_readiness(&self, canvas_id: &CanvasId, step_id: &StepId) -> StepReadiness {
        let (Some(canvas), Some(step)) = (
            self.canvases.canvases.get(canvas_id),
            self.canvases.steps.get(step_id),
        ) else {
            return StepReadiness::Unsupported {
                reason: "Canvas or step was not found.".to_string(),
                remedy: "Reopen the saved canvas.".to_string(),
            };
        };
        let ctx = self.validation_ctx();
        evaluate_step_readiness(canvas, step, &ctx)
    }

    /// Phase 1 of execution: validate readiness and admit a `Pending` run in the execution ledger.
    ///
    /// Keeping admission distinct from completion ensures Pending is visibly distinct from
    /// Completed and guarantees partial work and previous saved results remain intact if
    /// execution is interrupted or refused (`GWB-MM-004`, `GWB-MM-T01`).
    pub fn admit_step_execution(
        &mut self,
        canvas_id: &CanvasId,
        step_id: &StepId,
    ) -> Result<ExecutionRecord, WorkbenchError> {
        let canvas = self
            .canvases
            .canvases
            .get(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        let step = self
            .canvases
            .steps
            .get(step_id)
            .ok_or_else(|| WorkbenchError::StepNotFound(step_id.clone()))?;

        let ctx = self.validation_ctx();
        let readiness = evaluate_step_readiness(canvas, step, &ctx);
        let target_summary = match readiness {
            StepReadiness::Ready { target_summary, .. } => target_summary,
            StepReadiness::Blocked { blockers } => {
                let first = blockers
                    .first()
                    .map(|b| format!("{} {}", b.message, b.remedy))
                    .unwrap_or_else(|| "Step requirements are not met.".to_string());
                return Err(WorkbenchError::StepBlocked(first));
            }
            StepReadiness::ManualOnly { note } => {
                return Err(WorkbenchError::StepBlocked(note));
            }
            StepReadiness::Unsupported { reason, remedy } => {
                return Err(WorkbenchError::StepBlocked(format!("{reason} {remedy}")));
            }
        };

        let (_, basis) = resolve_step_inputs(canvas, step, &ctx);

        self.executions.dispatch_count = self.executions.dispatch_count.saturating_add(1);
        self.executions.next_seq = self.executions.next_seq.saturating_add(1);
        let record = ExecutionRecord {
            run_id: RunId::generate("run"),
            step_id: step.step_id.clone(),
            step_title: step.title.clone(),
            target_summary,
            status: ExecutionRunStatus::Pending,
            input_basis: basis,
            dispatch_seq: self.executions.dispatch_count,
        };
        self.executions
            .runs
            .insert(record.run_id.clone(), record.clone());
        self.prune_excess_runs();
        self.flush_executions()?;
        Ok(record)
    }

    /// Phase 2 of execution: invoke the registered [`OperationExecutor`] for an admitted `Pending`
    /// run, persist the canonical [`ResultRecord`], place a result reference on `canvas_id` if
    /// none is placed for this step yet (or add the latest result reference), and return the result.
    pub fn complete_step_execution(
        &mut self,
        canvas_id: &CanvasId,
        run_id: &RunId,
    ) -> Result<ResultRecord, WorkbenchError> {
        let run = self
            .executions
            .runs
            .get(run_id)
            .cloned()
            .ok_or_else(|| WorkbenchError::RunNotFound(run_id.clone()))?;
        let canvas = self
            .canvases
            .canvases
            .get(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?
            .clone();
        let step = self
            .canvases
            .steps
            .get(&run.step_id)
            .ok_or_else(|| WorkbenchError::StepNotFound(run.step_id.clone()))?
            .clone();
        let executor = self
            .registry
            .get(&step.kind_id)
            .ok_or_else(|| WorkbenchError::UnknownOperation(step.kind_id.clone()))?;

        let ctx = self.validation_ctx();
        let (inputs, basis) = resolve_step_inputs(&canvas, &step, &ctx);

        match executor.execute(&inputs) {
            Ok(output_value) => {
                self.executions.next_seq = self.executions.next_seq.saturating_add(1);
                let result = ResultRecord {
                    result_id: ResultId::generate("res"),
                    producer_step_id: step.step_id.clone(),
                    producer_title: step.title.clone(),
                    run_id: run_id.clone(),
                    value: output_value,
                    input_basis: basis,
                    produced_seq: self.executions.next_seq,
                };
                self.executions
                    .results
                    .insert(result.result_id.clone(), result.clone());
                self.executions
                    .latest_result_by_step
                    .insert(step.step_id.clone(), result.result_id.clone());
                if let Some(entry) = self.executions.runs.get_mut(run_id) {
                    entry.status = ExecutionRunStatus::Completed {
                        result_id: result.result_id.clone(),
                    };
                }
                self.flush_executions()?;
                Ok(result)
            }
            Err(refusal) => {
                if let Some(entry) = self.executions.runs.get_mut(run_id) {
                    entry.status = ExecutionRunStatus::Failed {
                        code: refusal.code.clone(),
                        reason: refusal.reason.clone(),
                    };
                }
                self.flush_executions()?;
                Err(WorkbenchError::ExecutionRefused(Box::new(refusal)))
            }
        }
    }

    /// Convenience synchronous execution: explicitly admits `Pending` and then completes.
    pub fn execute_step_now(
        &mut self,
        canvas_id: &CanvasId,
        step_id: &StepId,
    ) -> Result<(ExecutionRecord, ResultRecord), WorkbenchError> {
        let pending = self.admit_step_execution(canvas_id, step_id)?;
        let result = self.complete_step_execution(canvas_id, &pending.run_id)?;
        let completed_run = self
            .executions
            .runs
            .get(&pending.run_id)
            .cloned()
            .unwrap_or(pending);
        Ok((completed_run, result))
    }

    pub fn latest_result_for_step(&self, step_id: &StepId) -> Option<&ResultRecord> {
        let rid = self.executions.latest_result_by_step.get(step_id)?;
        self.executions.results.get(rid)
    }

    pub fn result(&self, result_id: &ResultId) -> Option<&ResultRecord> {
        self.executions.results.get(result_id)
    }

    pub fn results_for_step(&self, step_id: &StepId) -> Vec<&ResultRecord> {
        let mut out: Vec<&ResultRecord> = self
            .executions
            .results
            .values()
            .filter(|r| &r.producer_step_id == step_id)
            .collect();
        out.sort_by_key(|r| r.produced_seq);
        out
    }

    pub fn all_results(&self) -> Vec<&ResultRecord> {
        let mut out: Vec<&ResultRecord> = self.executions.results.values().collect();
        out.sort_by_key(|r| r.produced_seq);
        out
    }

    pub fn all_runs(&self) -> Vec<&ExecutionRecord> {
        let mut out: Vec<&ExecutionRecord> = self.executions.runs.values().collect();
        out.sort_by_key(|r| r.dispatch_seq);
        out
    }

    pub fn run(&self, run_id: &RunId) -> Option<&ExecutionRecord> {
        self.executions.runs.get(run_id)
    }

    pub fn result_freshness(
        &self,
        result_id: &ResultId,
        canvas_id: Option<&CanvasId>,
    ) -> ResultFreshness {
        let Some(res) = self.executions.results.get(result_id) else {
            return ResultFreshness::Stale {
                reasons: vec!["Saved result record was not found.".to_string()],
            };
        };
        let canvas = canvas_id.and_then(|cid| self.canvases.canvases.get(cid));
        let ctx = self.validation_ctx();
        evaluate_result_freshness(res, canvas, &ctx)
    }

    /// Connect a saved result directly into a target step's input port by canonical `ResultId`
    /// (`Task A` reuse step — never retypes or copies output).
    pub fn reuse_result_in_step(
        &mut self,
        canvas_id: &CanvasId,
        result_id: &ResultId,
        target_step_id: &StepId,
        target_port_id: &PortId,
    ) -> Result<GraphConnection, WorkbenchError> {
        if !self.executions.results.contains_key(result_id) {
            return Err(WorkbenchError::ResultNotFound(result_id.clone()));
        }
        self.connect(
            canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ResultOutput {
                result_id: result_id.clone(),
            },
            ConnectionTarget::StepInput {
                step_id: target_step_id.clone(),
                port_id: target_port_id.clone(),
            },
        )
    }

    // -------------------------------------------------------------------------
    // Durable Persistence Helpers
    // -------------------------------------------------------------------------

    fn prune_excess_runs(&mut self) {
        if self.executions.runs.len() <= MAX_EXECUTION_HISTORY {
            return;
        }
        let excess = self.executions.runs.len() - MAX_EXECUTION_HISTORY;
        let mut by_seq: Vec<(u64, RunId)> = self
            .executions
            .runs
            .values()
            .filter(|r| {
                !matches!(
                    r.status,
                    ExecutionRunStatus::Pending | ExecutionRunStatus::Running
                )
            })
            .map(|r| (r.dispatch_seq, r.run_id.clone()))
            .collect();
        by_seq.sort_by_key(|(seq, _)| *seq);
        for (_, rid) in by_seq.into_iter().take(excess) {
            self.executions.runs.remove(&rid);
        }
    }

    fn take_injected_failure(&mut self) -> Result<(), WorkbenchError> {
        if let Some(reason) = self.fail_next_write.take() {
            return Err(WorkbenchError::Storage(reason));
        }
        Ok(())
    }

    fn flush_objects(&mut self) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        let Some(ref dir) = self.storage_dir else {
            return Ok(());
        };
        write_json_atomic(&dir.join("objects.json"), &self.objects)
    }

    fn flush_canvases(&mut self) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        let Some(ref dir) = self.storage_dir else {
            return Ok(());
        };
        write_json_atomic(&dir.join("canvases.json"), &self.canvases)
    }

    fn flush_executions(&mut self) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        let Some(ref dir) = self.storage_dir else {
            return Ok(());
        };
        write_json_atomic(&dir.join("executions.json"), &self.executions)
    }
}

fn read_json_or_default<T: Default + for<'de> Deserialize<'de>>(
    path: &Path,
) -> Result<T, WorkbenchError> {
    if !path.exists() {
        return Ok(T::default());
    }
    let bytes = fs::read(path).map_err(|e| WorkbenchError::Storage(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| WorkbenchError::Storage(e.to_string()))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), WorkbenchError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| WorkbenchError::Storage(e.to_string()))?;
    }
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|e| WorkbenchError::Storage(e.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut file =
            fs::File::create(&tmp).map_err(|e| WorkbenchError::Storage(e.to_string()))?;
        file.write_all(&bytes)
            .map_err(|e| WorkbenchError::Storage(e.to_string()))?;
        file.sync_all()
            .map_err(|e| WorkbenchError::Storage(e.to_string()))?;
    }
    fs::rename(&tmp, path).map_err(|e| WorkbenchError::Storage(e.to_string()))
}
