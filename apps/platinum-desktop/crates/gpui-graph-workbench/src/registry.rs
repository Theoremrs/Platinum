//! Extensible operation descriptors, execution policy contracts, and registry (`GWB-MM-T08`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ids::{DependencyId, OperationKindId, PortId};
use crate::types::{RelationshipKind, TypedValue, ValueType};

/// Named input or output port on an operation descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSpec {
    pub port_id: PortId,
    pub label: String,
    pub value_type: ValueType,
    pub required: bool,
    pub relationship: RelationshipKind,
}

/// Advertised dependency required by an operation before it can execute (`GWB-MM-T02`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencySpec {
    pub dependency_id: DependencyId,
    pub label: String,
    pub missing_reason: String,
    pub remedy_label: String,
}

/// How an operation executes — keeping deterministic, manual, external, and unsupported honest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "policy", rename_all = "snake_case")]
pub enum ExecutionPolicy {
    /// Runs locally and deterministically on request with zero model credentials.
    DeterministicLocal { target_label: String },
    /// Manual human work; never fabricates an execution run.
    ManualOnly { note: String },
    /// Requires an external provider / runtime owner (must be explicitly configured).
    ExternalProvider {
        provider_label: String,
        requires_credentials: bool,
    },
    /// Truthfully unsupported in the current host/consumer environment (`GWB-MM-T08`).
    Unsupported { reason: String, remedy: String },
}

impl ExecutionPolicy {
    pub fn target_summary(&self) -> &str {
        match self {
            Self::DeterministicLocal { target_label } => target_label.as_str(),
            Self::ManualOnly { note } => note.as_str(),
            Self::ExternalProvider { provider_label, .. } => provider_label.as_str(),
            Self::Unsupported { reason, .. } => reason.as_str(),
        }
    }
}

/// User-facing specification of a registered operation kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationDescriptor {
    pub kind_id: OperationKindId,
    pub title: String,
    pub search_aliases: Vec<String>,
    pub purpose: String,
    pub action_label: String,
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
    pub policy: ExecutionPolicy,
    #[serde(default)]
    pub required_dependencies: Vec<DependencySpec>,
}

impl OperationDescriptor {
    pub fn input_port(&self, port_id: &PortId) -> Option<&PortSpec> {
        self.inputs.iter().find(|p| &p.port_id == port_id)
    }

    pub fn output_port(&self, port_id: &PortId) -> Option<&PortSpec> {
        self.outputs.iter().find(|p| &p.port_id == port_id)
    }

    pub fn primary_output(&self) -> Option<&PortSpec> {
        self.outputs.first()
    }

    pub fn matches_search(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.title.to_ascii_lowercase().contains(&q)
            || self.purpose.to_ascii_lowercase().contains(&q)
            || self
                .search_aliases
                .iter()
                .any(|alias| alias.to_ascii_lowercase().contains(&q))
    }
}

/// Structured refusal returned when an operation executor cannot complete cleanly.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{reason}")]
pub struct ExecutionRefusal {
    pub code: String,
    pub reason: String,
    pub remedy: String,
}

impl ExecutionRefusal {
    pub fn new(
        code: impl Into<String>,
        reason: impl Into<String>,
        remedy: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            reason: reason.into(),
            remedy: remedy.into(),
        }
    }
}

/// Extension trait implemented by host-provided and consumer-owned operations (`GWB-MM-T08`).
pub trait OperationExecutor: Send + Sync {
    fn descriptor(&self) -> OperationDescriptor;

    /// Execute a single-output operation. Multi-output operations (`descriptor.outputs.len() > 1`)
    /// should override [`OperationExecutor::execute_outputs`] to return distinct values keyed by port.
    fn execute(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal>;

    /// Execute an operation returning values keyed by each declared output [`PortId`].
    fn execute_outputs(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<BTreeMap<PortId, TypedValue>, ExecutionRefusal> {
        let desc = self.descriptor();
        if desc.outputs.len() > 1 {
            return Err(ExecutionRefusal::new(
                "multi_output_executor_required",
                format!(
                    "Operation `{}` declares {} output ports and must implement `execute_outputs`.",
                    desc.title,
                    desc.outputs.len()
                ),
                "Implement `OperationExecutor::execute_outputs` returning a value for each declared output port.",
            ));
        }
        let val = self.execute(inputs)?;
        let mut out = BTreeMap::new();
        if let Some(primary) = desc.outputs.first() {
            out.insert(primary.port_id.clone(), val);
        } else {
            out.insert(PortId::new("result"), val);
        }
        Ok(out)
    }
}

/// Availability state of advertised runtime dependencies (for `GWB-MM-T02` remove/restore checks).
#[derive(Debug, Clone, Default)]
pub struct DependencyAvailability {
    available: BTreeSet<DependencyId>,
}

impl DependencyAvailability {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_available(&mut self, id: DependencyId) {
        self.available.insert(id);
    }

    pub fn mark_unavailable(&mut self, id: &DependencyId) {
        self.available.remove(id);
    }

    pub fn is_available(&self, id: &DependencyId) -> bool {
        self.available.contains(id)
    }

    pub fn all_available(&self) -> &BTreeSet<DependencyId> {
        &self.available
    }
}

/// Standalone operation registry allowing independent consumers to add kinds without core edits.
#[derive(Default, Clone)]
pub struct OperationRegistry {
    executors: BTreeMap<OperationKindId, Arc<dyn OperationExecutor>>,
}

impl OperationRegistry {
    /// Create an empty registry (no operations forced on external library consumers).
    pub fn new() -> Self {
        Self::default()
    }

    /// Register any host-provided or consumer-owned operation executor.
    pub fn register(&mut self, executor: Arc<dyn OperationExecutor>) {
        let desc = executor.descriptor();
        self.executors.insert(desc.kind_id, executor);
    }

    /// Look up an executor by operation kind ID.
    pub fn get(&self, kind_id: &OperationKindId) -> Option<Arc<dyn OperationExecutor>> {
        self.executors.get(kind_id).cloned()
    }

    /// Look up an operation's descriptor by kind ID.
    pub fn descriptor(&self, kind_id: &OperationKindId) -> Option<OperationDescriptor> {
        self.executors.get(kind_id).map(|e| e.descriptor())
    }

    /// Search registered operations in plain task language (title, aliases, purpose).
    pub fn search(&self, query: &str) -> Vec<OperationDescriptor> {
        self.executors
            .values()
            .map(|e| e.descriptor())
            .filter(|d| d.matches_search(query))
            .collect()
    }

    /// List all registered operation descriptors.
    pub fn all_descriptors(&self) -> Vec<OperationDescriptor> {
        self.executors.values().map(|e| e.descriptor()).collect()
    }
}
