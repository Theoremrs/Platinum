//! Durable, separated authoritative owners for Graph Workbench objects, saved canvases,
//! and execution/result lineage (`DOD-002`, `DOD-003`, `GWB-FND-003`, `GWB-PGM-005..007`).
//!
//! Persistence contract:
//! - Delegates to pluggable [`ObjectOwner`], [`CanvasStore`], and [`ExecutionOwner`] backends.
//! - File-backed defaults (`FileObjectStore`, `FileCanvasStore`, `FileExecutionStore`) perform
//!   atomic temp-file + `fsync` + `rename` replacement of each individual file (`objects.json`,
//!   `canvases.json`, `executions.json`). There is no cross-file filesystem transaction; instead,
//!   every mutation stages a candidate snapshot, persists it through the backing store(s) first
//!   (rolling back `objects` if a paired `canvases` write fails), and publishes the candidate to
//!   in-memory authoritative state ONLY after persistence succeeds. A failed save therefore never
//!   corrupts in-memory state or leaks into a later unrelated save.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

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
use crate::store::{
    CanvasStore, CanvasesState, ExecutionOwner, ExecutionsState, FileCanvasStore,
    FileExecutionStore, FileObjectStore, MemoryCanvasStore, MemoryExecutionStore,
    MemoryObjectStore, ObjectOwner, ObjectsState,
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

/// Authoritative Graph Workbench owner coordinating objects, canvases, and executions
/// through pluggable [`ObjectOwner`], [`CanvasStore`], and [`ExecutionOwner`] backends.
pub struct WorkbenchOwner {
    object_store: Box<dyn ObjectOwner>,
    canvas_store: Box<dyn CanvasStore>,
    execution_store: Box<dyn ExecutionOwner>,
    objects: ObjectsState,
    canvases: CanvasesState,
    executions: ExecutionsState,
    registry: OperationRegistry,
    dependencies: DependencyAvailability,
    /// Optional fault injection: fail next save before committing candidate state.
    fail_next_write: Option<String>,
}

impl WorkbenchOwner {
    /// Create an empty in-memory owner with the supplied operation registry and dependency state.
    pub fn new_in_memory(
        registry: OperationRegistry,
        dependencies: DependencyAvailability,
    ) -> Self {
        Self {
            object_store: Box::new(MemoryObjectStore::new()),
            canvas_store: Box::new(MemoryCanvasStore::new()),
            execution_store: Box::new(MemoryExecutionStore::new()),
            objects: ObjectsState::default(),
            canvases: CanvasesState::default(),
            executions: ExecutionsState::default(),
            registry,
            dependencies,
            fail_next_write: None,
        }
    }

    /// Construct a [`WorkbenchOwner`] backed by consumer-supplied [`ObjectOwner`],
    /// [`CanvasStore`], and [`ExecutionOwner`] implementations (`EXT-010`, `GWB-MM-T08`).
    ///
    /// Attaching existing stores is strictly read-only and never dispatches runs.
    pub fn with_stores(
        object_store: Box<dyn ObjectOwner>,
        canvas_store: Box<dyn CanvasStore>,
        execution_store: Box<dyn ExecutionOwner>,
        registry: OperationRegistry,
        dependencies: DependencyAvailability,
    ) -> Result<Self, WorkbenchError> {
        let objects = object_store.load()?;
        let canvases = canvas_store.load()?;
        let executions = execution_store.load()?;
        Ok(Self {
            object_store,
            canvas_store,
            execution_store,
            objects,
            canvases,
            executions,
            registry,
            dependencies,
            fail_next_write: None,
        })
    }

    /// Open or initialize durable per-domain files under `storage_dir`.
    ///
    /// Reading/reopening NEVER dispatches any execution (`dispatch_count` is preserved verbatim).
    pub fn open(
        storage_dir: impl AsRef<Path>,
        registry: OperationRegistry,
        dependencies: DependencyAvailability,
    ) -> Result<Self, WorkbenchError> {
        let dir = storage_dir.as_ref();
        fs::create_dir_all(dir).map_err(|e| WorkbenchError::Storage(e.to_string()))?;
        Self::with_stores(
            Box::new(FileObjectStore::new(dir)),
            Box::new(FileCanvasStore::new(dir)),
            Box::new(FileExecutionStore::new(dir)),
            registry,
            dependencies,
        )
    }

    /// Read an independent snapshot straight from disk (oracle verification for `GWB-MM-T01/T05`).
    pub fn read_disk_snapshot(
        storage_dir: impl AsRef<Path>,
    ) -> Result<OwnerReadbackSnapshot, WorkbenchError> {
        let dir = storage_dir.as_ref();
        let objects = FileObjectStore::new(dir).load()?;
        let canvases = FileCanvasStore::new(dir).load()?;
        let executions = FileExecutionStore::new(dir).load()?;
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
            runs: &self.executions.runs,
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

    /// Inject a one-shot storage write error (used by recovery and transactional commit tests).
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
        let mut candidate = self.canvases.clone();
        candidate.next_seq += 1;
        let seq = candidate.next_seq;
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
        candidate
            .canvases
            .insert(canvas.canvas_id.clone(), canvas.clone());
        self.commit_canvases(candidate)?;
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
        let mut candidate = self.canvases.clone();
        let canvas = candidate
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        canvas.context_mode = mode;
        self.commit_canvases(candidate)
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
        let mut candidate = self.canvases.clone();
        candidate.next_seq += 1;
        let seq = candidate.next_seq;
        let canvas = candidate
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        canvas.title = title;
        canvas.revision = canvas.revision.next();
        canvas.updated_seq = seq;
        self.commit_canvases(candidate)
    }

    /// Layout-only move: updates ONLY the placement's position, never object/program identity
    /// or execution bindings (`GWB-MM-T04`, `GWB-FND-003`).
    pub fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
    ) -> Result<(), WorkbenchError> {
        let mut candidate = self.canvases.clone();
        let canvas = candidate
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
        self.commit_canvases(candidate)
    }

    /// Remove a placement from one canvas WITHOUT deleting the underlying object or saved result
    /// (`GWB-MM-T05`, Amendment §2 "Remove from this canvas").
    pub fn remove_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
    ) -> Result<bool, WorkbenchError> {
        let mut candidate = self.canvases.clone();
        let canvas = candidate
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        let before = canvas.placements.len();
        canvas
            .placements
            .retain(|p| &p.placement_id != placement_id);
        let removed = canvas.placements.len() != before;
        if removed {
            candidate.next_seq += 1;
            let seq = candidate.next_seq;
            if let Some(c) = candidate.canvases.get_mut(canvas_id) {
                c.revision = c.revision.next();
                c.updated_seq = seq;
            }
            self.commit_canvases(candidate)?;
        }
        Ok(removed)
    }

    // -------------------------------------------------------------------------
    // Canonical Material Objects (Inputs)
    // -------------------------------------------------------------------------

    /// Create an independently owned typed material object via [`ObjectOwner`].
    pub fn create_object(
        &mut self,
        title: impl Into<String>,
        value: TypedValue,
    ) -> Result<MaterialObject, WorkbenchError> {
        let mut candidate = self.objects.clone();
        candidate.next_seq += 1;
        let seq = candidate.next_seq;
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
        candidate.objects.insert(obj.object_id.clone(), obj.clone());
        self.commit_objects(candidate)?;
        Ok(obj)
    }

    /// Create an object and place a reference to it on `canvas_id` with rollback if placement fails.
    pub fn add_object_to_canvas(
        &mut self,
        canvas_id: &CanvasId,
        title: impl Into<String>,
        value: TypedValue,
        position: CanvasPoint,
    ) -> Result<(MaterialObject, PlacementId), WorkbenchError> {
        let mut cand_objects = self.objects.clone();
        cand_objects.next_seq += 1;
        let obj_seq = cand_objects.next_seq;
        let digest = value.content_digest();
        let obj = MaterialObject {
            object_id: ObjectId::generate("obj"),
            title: title.into(),
            value,
            revision: Revision(1),
            digest,
            created_seq: obj_seq,
            updated_seq: obj_seq,
        };
        cand_objects
            .objects
            .insert(obj.object_id.clone(), obj.clone());

        let mut cand_canvases = self.canvases.clone();
        let placement_id = Self::stage_placement(
            &mut cand_canvases,
            canvas_id,
            PlacementTarget::Object {
                object_id: obj.object_id.clone(),
            },
            position,
        )?;

        self.commit_objects_and_canvases(cand_objects, cand_canvases)?;
        Ok((obj, placement_id))
    }

    /// Update a canonical object's value in place (bumps `Revision`, preserves connections,
    /// NEVER auto-executes, leaves prior saved results visibly stale until explicit rerun).
    ///
    /// Stages a candidate [`ObjectsState`] first so a failed write never mutates memory.
    pub fn update_object_value(
        &mut self,
        object_id: &ObjectId,
        new_value: TypedValue,
    ) -> Result<MaterialObject, WorkbenchError> {
        let mut candidate = self.objects.clone();
        candidate.next_seq += 1;
        let seq = candidate.next_seq;
        let obj = candidate
            .objects
            .get_mut(object_id)
            .ok_or_else(|| WorkbenchError::ObjectNotFound(object_id.clone()))?;
        obj.digest = new_value.content_digest();
        obj.value = new_value;
        obj.revision = obj.revision.next();
        obj.updated_seq = seq;
        let updated = obj.clone();
        self.commit_objects(candidate)?;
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
        let mut candidate = self.canvases.clone();
        candidate.steps.insert(step.step_id.clone(), step.clone());
        let placement_id = Self::stage_placement(
            &mut candidate,
            canvas_id,
            PlacementTarget::Step {
                step_id: step.step_id.clone(),
            },
            position,
        )?;
        self.commit_canvases(candidate)?;
        Ok((step, placement_id))
    }

    pub fn step(&self, step_id: &StepId) -> Option<&StepDefinition> {
        self.canvases.steps.get(step_id)
    }

    pub fn steps(&self) -> &BTreeMap<StepId, StepDefinition> {
        &self.canvases.steps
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

    fn stage_placement(
        candidate: &mut CanvasesState,
        canvas_id: &CanvasId,
        target: PlacementTarget,
        position: CanvasPoint,
    ) -> Result<PlacementId, WorkbenchError> {
        candidate.next_seq += 1;
        let seq = candidate.next_seq;
        let canvas = candidate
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
        Ok(placement_id)
    }

    fn place_target(
        &mut self,
        canvas_id: &CanvasId,
        target: PlacementTarget,
        position: CanvasPoint,
    ) -> Result<PlacementId, WorkbenchError> {
        let mut candidate = self.canvases.clone();
        let placement_id = Self::stage_placement(&mut candidate, canvas_id, target, position)?;
        self.commit_canvases(candidate)?;
        Ok(placement_id)
    }

    /// Validate and connect a typed relationship on `canvas_id`.
    ///
    /// For `UsesResult` targeting a step input port, replaces any prior connection to that exact
    /// input port cleanly after the new connection passes validation; if validation or storage
    /// fails, existing connections and authored values remain completely untouched (`GWB-MM-T02`).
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

        let mut candidate = self.canvases.clone();
        candidate.next_seq += 1;
        let seq = candidate.next_seq;
        let canvas_mut = candidate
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
            canvas_mut.connections.retain(|c| {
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
        canvas_mut.connections.push(conn.clone());
        canvas_mut.revision = canvas_mut.revision.next();
        canvas_mut.updated_seq = seq;
        self.commit_canvases(candidate)?;
        Ok(conn)
    }

    pub fn disconnect(
        &mut self,
        canvas_id: &CanvasId,
        connection_id: &ConnectionId,
    ) -> Result<bool, WorkbenchError> {
        let mut candidate = self.canvases.clone();
        let canvas = candidate
            .canvases
            .get_mut(canvas_id)
            .ok_or_else(|| WorkbenchError::CanvasNotFound(canvas_id.clone()))?;
        let before = canvas.connections.len();
        canvas
            .connections
            .retain(|c| &c.connection_id != connection_id);
        let removed = canvas.connections.len() != before;
        if removed {
            candidate.next_seq += 1;
            let seq = candidate.next_seq;
            if let Some(c) = candidate.canvases.get_mut(canvas_id) {
                c.revision = c.revision.next();
                c.updated_seq = seq;
            }
            self.commit_canvases(candidate)?;
        }
        Ok(removed)
    }

    // -------------------------------------------------------------------------
    // Readiness, Execution (Captured-Input Admission -> Idempotent Completion), & Freshness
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

    /// Phase 1 of execution: validate readiness, capture the immutable typed input values,
    /// step kind/revision, and `input_basis`, and persist a `Pending` run in the execution ledger.
    ///
    /// Subsequent edits to live objects or the canvas plan before [`Self::complete_step_execution`]
    /// do NOT mutate this admitted run (`GWB-PGM-005..006`, `GWB-MM-004`).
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

        let (admitted_inputs, basis) = resolve_step_inputs(canvas, step, &ctx);

        let mut candidate = self.executions.clone();
        candidate.dispatch_count = candidate.dispatch_count.saturating_add(1);
        candidate.next_seq = candidate.next_seq.saturating_add(1);
        let record = ExecutionRecord {
            run_id: RunId::generate("run"),
            step_id: step.step_id.clone(),
            step_kind_id: Some(step.kind_id.clone()),
            step_revision: step.revision,
            step_title: step.title.clone(),
            target_summary,
            status: ExecutionRunStatus::Pending,
            admitted_inputs,
            input_basis: basis,
            dispatch_seq: candidate.dispatch_count,
        };
        candidate.runs.insert(record.run_id.clone(), record.clone());
        Self::prune_excess_runs_in(&mut candidate);
        self.commit_executions(candidate)?;
        Ok(record)
    }

    /// Phase 2 of execution: invoke the registered [`OperationExecutor`] against the exact
    /// `admitted_inputs` captured when `run_id` was admitted, and persist the canonical [`ResultRecord`].
    ///
    /// Idempotent state-transition guard:
    /// - If `run_id` is already `Completed`, returns the existing [`ResultRecord`] without
    ///   re-executing or creating a duplicate result.
    /// - If `run_id` already `Failed` or was `Cancelled`, returns the corresponding refusal
    ///   without re-executing.
    pub fn complete_step_execution(
        &mut self,
        canvas_id: &CanvasId,
        run_id: &RunId,
    ) -> Result<ResultRecord, WorkbenchError> {
        if !self.canvases.canvases.contains_key(canvas_id) {
            return Err(WorkbenchError::CanvasNotFound(canvas_id.clone()));
        }
        let run = self
            .executions
            .runs
            .get(run_id)
            .cloned()
            .ok_or_else(|| WorkbenchError::RunNotFound(run_id.clone()))?;

        match &run.status {
            ExecutionRunStatus::Completed { result_id } => {
                return self
                    .executions
                    .results
                    .get(result_id)
                    .cloned()
                    .ok_or_else(|| WorkbenchError::ResultNotFound(result_id.clone()));
            }
            ExecutionRunStatus::Failed { code, reason } => {
                return Err(WorkbenchError::ExecutionRefused(Box::new(
                    ExecutionRefusal::new(
                        code.clone(),
                        reason.clone(),
                        "Resolve the error and admit a new calculation run.",
                    ),
                )));
            }
            ExecutionRunStatus::Cancelled { reason } => {
                return Err(WorkbenchError::StepBlocked(format!(
                    "Run `{}` was cancelled: {reason}",
                    run.run_id
                )));
            }
            ExecutionRunStatus::Pending | ExecutionRunStatus::Running => {}
        }

        let kind_id = match run.step_kind_id.clone() {
            Some(k) => k,
            None => self
                .canvases
                .steps
                .get(&run.step_id)
                .map(|s| s.kind_id.clone())
                .ok_or_else(|| WorkbenchError::StepNotFound(run.step_id.clone()))?,
        };
        let executor = self
            .registry
            .get(&kind_id)
            .ok_or_else(|| WorkbenchError::UnknownOperation(kind_id.clone()))?;
        let desc = executor.descriptor();

        let execution_outcome = executor
            .execute_outputs(&run.admitted_inputs)
            .and_then(|map| validate_output_ports(&desc, map));

        let mut candidate = self.executions.clone();
        match execution_outcome {
            Ok((primary_value, port_values)) => {
                candidate.next_seq = candidate.next_seq.saturating_add(1);
                let result = ResultRecord {
                    result_id: ResultId::generate("res"),
                    producer_step_id: run.step_id.clone(),
                    producer_title: run.step_title.clone(),
                    run_id: run_id.clone(),
                    value: primary_value,
                    port_values,
                    input_basis: run.input_basis.clone(),
                    produced_seq: candidate.next_seq,
                };
                candidate
                    .results
                    .insert(result.result_id.clone(), result.clone());
                candidate
                    .latest_result_by_step
                    .insert(run.step_id, result.result_id.clone());
                if let Some(entry) = candidate.runs.get_mut(run_id) {
                    entry.status = ExecutionRunStatus::Completed {
                        result_id: result.result_id.clone(),
                    };
                }
                self.commit_executions(candidate)?;
                Ok(result)
            }
            Err(refusal) => {
                if let Some(entry) = candidate.runs.get_mut(run_id) {
                    entry.status = ExecutionRunStatus::Failed {
                        code: refusal.code.clone(),
                        reason: refusal.reason.clone(),
                    };
                }
                self.commit_executions(candidate)?;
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
    // Candidate-First Transactional Persistence Helpers
    // -------------------------------------------------------------------------

    fn prune_excess_runs_in(executions: &mut ExecutionsState) {
        if executions.runs.len() <= MAX_EXECUTION_HISTORY {
            return;
        }
        let excess = executions.runs.len() - MAX_EXECUTION_HISTORY;
        let mut by_seq: Vec<(u64, RunId)> = executions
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
            executions.runs.remove(&rid);
        }
    }

    fn take_injected_failure(&mut self) -> Result<(), WorkbenchError> {
        if let Some(reason) = self.fail_next_write.take() {
            return Err(WorkbenchError::Storage(reason));
        }
        Ok(())
    }

    fn commit_objects(&mut self, candidate: ObjectsState) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        self.object_store.save(&candidate)?;
        self.objects = candidate;
        Ok(())
    }

    fn commit_canvases(&mut self, candidate: CanvasesState) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        self.canvas_store.save(&candidate)?;
        self.canvases = candidate;
        Ok(())
    }

    fn commit_executions(&mut self, candidate: ExecutionsState) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        self.execution_store.save(&candidate)?;
        self.executions = candidate;
        Ok(())
    }

    fn commit_objects_and_canvases(
        &mut self,
        cand_objects: ObjectsState,
        cand_canvases: CanvasesState,
    ) -> Result<(), WorkbenchError> {
        self.take_injected_failure()?;
        self.object_store.save(&cand_objects)?;
        if let Err(err) = self.canvas_store.save(&cand_canvases) {
            let _ = self.object_store.save(&self.objects);
            return Err(err);
        }
        self.objects = cand_objects;
        self.canvases = cand_canvases;
        Ok(())
    }
}

fn validate_output_ports(
    desc: &OperationDescriptor,
    mut port_values: BTreeMap<PortId, TypedValue>,
) -> Result<(TypedValue, BTreeMap<PortId, TypedValue>), ExecutionRefusal> {
    if desc.outputs.is_empty() {
        let primary = port_values.values().next().cloned().ok_or_else(|| {
            ExecutionRefusal::new(
                "missing_output_value",
                format!("Operation `{}` produced no output value.", desc.title),
                "Return an output value from the operation executor.",
            )
        })?;
        return Ok((primary, port_values));
    }

    let mut validated = BTreeMap::new();
    let mut primary_opt: Option<TypedValue> = None;
    for port in &desc.outputs {
        let Some(val) = port_values.remove(&port.port_id) else {
            if port.required || desc.outputs.len() == 1 || primary_opt.is_none() {
                return Err(ExecutionRefusal::new(
                    "missing_declared_output_port",
                    format!(
                        "Operation `{}` did not return a value for declared output port `{}`.",
                        desc.title, port.label
                    ),
                    format!(
                        "Ensure `execute_outputs` inserts a `{}` value for `{}`.",
                        port.value_type.human_label(),
                        port.port_id
                    ),
                ));
            }
            continue;
        };
        if !val.value_type().is_compatible_with(&port.value_type) {
            return Err(ExecutionRefusal::new(
                "output_port_type_mismatch",
                format!(
                    "Operation `{}` returned {} for output port `{}`, expected {}.",
                    desc.title,
                    val.value_type().human_label(),
                    port.label,
                    port.value_type.human_label()
                ),
                "Return a value matching each output port's declared ValueType.",
            ));
        }
        if primary_opt.is_none() {
            primary_opt = Some(val.clone());
        }
        validated.insert(port.port_id.clone(), val);
    }

    let primary = primary_opt.ok_or_else(|| {
        ExecutionRefusal::new(
            "missing_primary_output",
            format!("Operation `{}` produced no primary output.", desc.title),
            "Provide a value for at least the primary output port.",
        )
    })?;
    Ok((primary, validated))
}
