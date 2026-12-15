//! Public storage and owner extension seams (`ObjectOwner`, `CanvasStore`, `ExecutionOwner`)
//! plus atomic per-file (`File*Store`) and in-memory (`Memory*Store`) implementations.
//!
//! Each individual store commits a complete candidate snapshot before [`crate::WorkbenchOwner`]
//! updates its authoritative in-memory state, guaranteeing that a failed write never leaks into
//! memory or silently becomes durable during a later unrelated save.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::ids::{CanvasId, ObjectId, ResultId, RunId, StepId};
use crate::model::{CanvasRecord, ExecutionRecord, MaterialObject, ResultRecord, StepDefinition};
use crate::owner::WorkbenchError;

/// Canonical material-object collection snapshot persisted by an [`ObjectOwner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectsState {
    pub schema_version: u32,
    pub next_seq: u64,
    pub objects: BTreeMap<ObjectId, MaterialObject>,
}

impl Default for ObjectsState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            next_seq: 0,
            objects: BTreeMap::new(),
        }
    }
}

/// Saved canvases, placements, steps, and connections snapshot persisted by a [`CanvasStore`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasesState {
    pub schema_version: u32,
    pub next_seq: u64,
    pub canvases: BTreeMap<CanvasId, CanvasRecord>,
    pub steps: BTreeMap<StepId, StepDefinition>,
}

impl Default for CanvasesState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            next_seq: 0,
            canvases: BTreeMap::new(),
            steps: BTreeMap::new(),
        }
    }
}

/// Execution ledger, canonical saved results, and durable `dispatch_count` persisted by an [`ExecutionOwner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionsState {
    pub schema_version: u32,
    pub dispatch_count: u64,
    pub next_seq: u64,
    pub runs: BTreeMap<RunId, ExecutionRecord>,
    pub results: BTreeMap<ResultId, ResultRecord>,
    pub latest_result_by_step: BTreeMap<StepId, ResultId>,
}

impl Default for ExecutionsState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            dispatch_count: 0,
            next_seq: 0,
            runs: BTreeMap::new(),
            results: BTreeMap::new(),
            latest_result_by_step: BTreeMap::new(),
        }
    }
}

/// Pluggable persistence seam for canonical material objects (`GWB-FND-003`, `EXT-010`).
pub trait ObjectOwner: Send + Sync {
    fn load(&self) -> Result<ObjectsState, WorkbenchError>;
    fn save(&self, candidate: &ObjectsState) -> Result<(), WorkbenchError>;
}

/// Pluggable persistence seam for saved canvases, placements, and authored steps.
pub trait CanvasStore: Send + Sync {
    fn load(&self) -> Result<CanvasesState, WorkbenchError>;
    fn save(&self, candidate: &CanvasesState) -> Result<(), WorkbenchError>;
}

/// Pluggable persistence seam for execution runs and canonical saved results.
pub trait ExecutionOwner: Send + Sync {
    fn load(&self) -> Result<ExecutionsState, WorkbenchError>;
    fn save(&self, candidate: &ExecutionsState) -> Result<(), WorkbenchError>;
}

/// In-memory [`ObjectOwner`] suitable for ephemeral hosts and tests.
#[derive(Debug, Default)]
pub struct MemoryObjectStore {
    inner: Mutex<ObjectsState>,
}

impl MemoryObjectStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl ObjectOwner for MemoryObjectStore {
    fn load(&self) -> Result<ObjectsState, WorkbenchError> {
        self.inner
            .lock()
            .map(|g| g.clone())
            .map_err(|_| WorkbenchError::Storage("object store lock poisoned".to_string()))
    }

    fn save(&self, candidate: &ObjectsState) -> Result<(), WorkbenchError> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| WorkbenchError::Storage("object store lock poisoned".to_string()))?;
        *g = candidate.clone();
        Ok(())
    }
}

/// In-memory [`CanvasStore`] suitable for ephemeral hosts and tests.
#[derive(Debug, Default)]
pub struct MemoryCanvasStore {
    inner: Mutex<CanvasesState>,
}

impl MemoryCanvasStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CanvasStore for MemoryCanvasStore {
    fn load(&self) -> Result<CanvasesState, WorkbenchError> {
        self.inner
            .lock()
            .map(|g| g.clone())
            .map_err(|_| WorkbenchError::Storage("canvas store lock poisoned".to_string()))
    }

    fn save(&self, candidate: &CanvasesState) -> Result<(), WorkbenchError> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| WorkbenchError::Storage("canvas store lock poisoned".to_string()))?;
        *g = candidate.clone();
        Ok(())
    }
}

/// In-memory [`ExecutionOwner`] suitable for ephemeral hosts and tests.
#[derive(Debug, Default)]
pub struct MemoryExecutionStore {
    inner: Mutex<ExecutionsState>,
}

impl MemoryExecutionStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl ExecutionOwner for MemoryExecutionStore {
    fn load(&self) -> Result<ExecutionsState, WorkbenchError> {
        self.inner
            .lock()
            .map(|g| g.clone())
            .map_err(|_| WorkbenchError::Storage("execution store lock poisoned".to_string()))
    }

    fn save(&self, candidate: &ExecutionsState) -> Result<(), WorkbenchError> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| WorkbenchError::Storage("execution store lock poisoned".to_string()))?;
        *g = candidate.clone();
        Ok(())
    }
}

/// File-backed [`ObjectOwner`] writing `<dir>/objects.json` via atomic temp-file rename.
#[derive(Debug, Clone)]
pub struct FileObjectStore {
    path: PathBuf,
}

impl FileObjectStore {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            path: dir.as_ref().join("objects.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ObjectOwner for FileObjectStore {
    fn load(&self) -> Result<ObjectsState, WorkbenchError> {
        read_json_or_default(&self.path)
    }

    fn save(&self, candidate: &ObjectsState) -> Result<(), WorkbenchError> {
        write_json_atomic(&self.path, candidate)
    }
}

/// File-backed [`CanvasStore`] writing `<dir>/canvases.json` via atomic temp-file rename.
#[derive(Debug, Clone)]
pub struct FileCanvasStore {
    path: PathBuf,
}

impl FileCanvasStore {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            path: dir.as_ref().join("canvases.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl CanvasStore for FileCanvasStore {
    fn load(&self) -> Result<CanvasesState, WorkbenchError> {
        read_json_or_default(&self.path)
    }

    fn save(&self, candidate: &CanvasesState) -> Result<(), WorkbenchError> {
        write_json_atomic(&self.path, candidate)
    }
}

/// File-backed [`ExecutionOwner`] writing `<dir>/executions.json` via atomic temp-file rename.
#[derive(Debug, Clone)]
pub struct FileExecutionStore {
    path: PathBuf,
}

impl FileExecutionStore {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            path: dir.as_ref().join("executions.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ExecutionOwner for FileExecutionStore {
    fn load(&self) -> Result<ExecutionsState, WorkbenchError> {
        read_json_or_default(&self.path)
    }

    fn save(&self, candidate: &ExecutionsState) -> Result<(), WorkbenchError> {
        write_json_atomic(&self.path, candidate)
    }
}

pub(crate) fn read_json_or_default<T: Default + for<'de> Deserialize<'de>>(
    path: &Path,
) -> Result<T, WorkbenchError> {
    if !path.exists() {
        return Ok(T::default());
    }
    let bytes = fs::read(path).map_err(|e| WorkbenchError::Storage(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| WorkbenchError::Storage(e.to_string()))
}

pub(crate) fn write_json_atomic<T: Serialize>(
    path: &Path,
    value: &T,
) -> Result<(), WorkbenchError> {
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
