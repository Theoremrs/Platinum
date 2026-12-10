//! Standalone, Theorem-independent Graph Workbench core library.
//!
//! Preserves independent lifetimes and identities for saved canvases, canvas placements,
//! canonical material objects, registered operations, typed connections, execution runs,
//! and saved results (`GWB-FND-003`, `GWB-PGM-005..007`, `GWB-MM-001..008`, `GWB-MM-T08`).

pub mod builtins;
pub mod ids;
pub mod model;
pub mod owner;
pub mod registry;
pub mod types;
pub mod validation;

pub use builtins::{
    DEP_EXCHANGE_RATE_TABLE, OP_CURRENCY_EXCHANGE, OP_MANUAL_TASK, OP_SUBTRACT_CURRENCY,
    OP_TOTAL_CURRENCY_LIST, register_reference_host_operations,
};
pub use ids::{
    CanvasId, ConnectionId, DependencyId, EmptyIdError, ObjectId, OperationKindId, PlacementId,
    PortId, ResultId, Revision, RunId, SpaceId, StepId,
};
pub use model::{
    CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionEndpoint, ConnectionRefusal,
    ConnectionTarget, ExecutionRecord, ExecutionRunStatus, GraphConnection, InputBasisSnapshot,
    MaterialObject, OwnerReadbackSnapshot, PlacementTarget, ReadinessBlocker, ResultFreshness,
    ResultRecord, StepDefinition, StepReadiness, WorkbenchContextMode,
};
pub use owner::{WorkbenchError, WorkbenchOwner};
pub use registry::{
    DependencyAvailability, DependencySpec, ExecutionPolicy, ExecutionRefusal, OperationDescriptor,
    OperationExecutor, OperationRegistry, PortSpec,
};
pub use types::{
    CurrencyCode, MoneyAmount, RelationshipKind, TypedValue, ValueParseError, ValueType,
    format_cents_plain, parse_decimal_to_cents, parse_numeric_list_to_cents,
};
pub use validation::{
    ValidationContext, evaluate_result_freshness, evaluate_step_readiness, validate_connection,
};
