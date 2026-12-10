//! First-party reference-host deterministic operations (registered explicitly by hosts,
//! never pre-placed on any canvas or hardcoded into the standalone registry).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::ids::{DependencyId, OperationKindId, PortId};
use crate::registry::{
    DependencyAvailability, DependencySpec, ExecutionPolicy, ExecutionRefusal, OperationDescriptor,
    OperationExecutor, OperationRegistry, PortSpec,
};
use crate::types::{CurrencyCode, MoneyAmount, RelationshipKind, TypedValue, ValueType};

pub const OP_TOTAL_CURRENCY_LIST: &str = "core.total_currency_list";
pub const OP_SUBTRACT_CURRENCY: &str = "core.subtract_currency";
pub const OP_MANUAL_TASK: &str = "core.manual_task";
pub const OP_CURRENCY_EXCHANGE: &str = "core.currency_exchange";
pub const DEP_EXCHANGE_RATE_TABLE: &str = "dep.exchange_rate_table";

/// Register Platinum's reference-host deterministic operations and default dependency state.
pub fn register_reference_host_operations(
    registry: &mut OperationRegistry,
    dependencies: &mut DependencyAvailability,
) {
    registry.register(Arc::new(TotalCurrencyListOp));
    registry.register(Arc::new(SubtractCurrencyOp));
    registry.register(Arc::new(ManualTaskOp));
    registry.register(Arc::new(CurrencyExchangeOp));
    dependencies.mark_available(DependencyId::new(DEP_EXCHANGE_RATE_TABLE));
}

/// Deterministic `Total` (sum) operation accepting a currency numeric list (`Task A`).
pub struct TotalCurrencyListOp;

impl OperationExecutor for TotalCurrencyListOp {
    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            kind_id: OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            title: "Total".to_string(),
            search_aliases: vec![
                "total".to_string(),
                "sum".to_string(),
                "add".to_string(),
                "estimate".to_string(),
            ],
            purpose:
                "Add every amount in a numeric list to calculate one total in the same currency."
                    .to_string(),
            action_label: "Run calculation".to_string(),
            inputs: vec![PortSpec {
                port_id: PortId::new("values"),
                label: "Amounts".to_string(),
                value_type: ValueType::CurrencyList,
                required: true,
                relationship: RelationshipKind::UsesResult,
            }],
            outputs: vec![PortSpec {
                port_id: PortId::new("total"),
                label: "Total".to_string(),
                value_type: ValueType::CurrencyScalar,
                required: false,
                relationship: RelationshipKind::UsesResult,
            }],
            policy: ExecutionPolicy::DeterministicLocal {
                target_label: "Local calculation (no model or credentials)".to_string(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        let Some(TypedValue::CurrencyList {
            currency,
            values_cents,
        }) = inputs.get(&PortId::new("values"))
        else {
            return Err(ExecutionRefusal::new(
                "missing_or_incompatible_input",
                "Total requires a connected numeric list with a currency unit.",
                "Connect a numeric list input to Amounts.",
            ));
        };
        if values_cents.is_empty() {
            return Err(ExecutionRefusal::new(
                "empty_numeric_list",
                "The connected numeric list has no amounts to add.",
                "Enter at least one number in the input card.",
            ));
        }
        let mut total_cents: i64 = 0;
        for &amount in values_cents {
            total_cents = total_cents.checked_add(amount).ok_or_else(|| {
                ExecutionRefusal::new(
                    "numeric_overflow",
                    "The total exceeded the supported numeric range.",
                    "Check the entered amounts and retry.",
                )
            })?;
        }
        Ok(TypedValue::CurrencyScalar(MoneyAmount::from_cents(
            total_cents,
            currency.clone(),
        )))
    }
}

/// Deterministic `Subtract from budget` operation (`budget - amount`, `Task A` reuse leg).
pub struct SubtractCurrencyOp;

impl OperationExecutor for SubtractCurrencyOp {
    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            kind_id: OperationKindId::new(OP_SUBTRACT_CURRENCY),
            title: "Subtract from budget".to_string(),
            search_aliases: vec![
                "subtract".to_string(),
                "remaining".to_string(),
                "budget".to_string(),
                "minus".to_string(),
                "difference".to_string(),
            ],
            purpose: "Subtract an amount (such as a calculated total) from a budget in the same currency."
                .to_string(),
            action_label: "Run calculation".to_string(),
            inputs: vec![
                PortSpec {
                    port_id: PortId::new("budget"),
                    label: "Budget".to_string(),
                    value_type: ValueType::CurrencyScalar,
                    required: true,
                    relationship: RelationshipKind::UsesResult,
                },
                PortSpec {
                    port_id: PortId::new("amount"),
                    label: "Amount to subtract".to_string(),
                    value_type: ValueType::CurrencyScalar,
                    required: true,
                    relationship: RelationshipKind::UsesResult,
                },
            ],
            outputs: vec![PortSpec {
                port_id: PortId::new("remaining"),
                label: "Remaining budget".to_string(),
                value_type: ValueType::CurrencyScalar,
                required: false,
                relationship: RelationshipKind::UsesResult,
            }],
            policy: ExecutionPolicy::DeterministicLocal {
                target_label: "Local calculation (no model or credentials)".to_string(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        let Some(TypedValue::CurrencyScalar(budget)) = inputs.get(&PortId::new("budget")) else {
            return Err(ExecutionRefusal::new(
                "missing_budget",
                "Subtract from budget requires a connected Budget amount.",
                "Connect a currency amount to Budget.",
            ));
        };
        let Some(TypedValue::CurrencyScalar(amount)) = inputs.get(&PortId::new("amount")) else {
            return Err(ExecutionRefusal::new(
                "missing_amount",
                "Subtract from budget requires an Amount to subtract.",
                "Connect a calculated total or currency amount to Amount to subtract.",
            ));
        };
        let remaining = budget.checked_sub(amount).map_err(|err| {
            ExecutionRefusal::new(
                "currency_unit_mismatch",
                err.to_string(),
                "Match the currency units of Budget and Amount to subtract.",
            )
        })?;
        Ok(TypedValue::CurrencyScalar(remaining))
    }
}

/// Manual human task that never fabricates an engine execution (`GWB-DOM-005/006`).
pub struct ManualTaskOp;

impl OperationExecutor for ManualTaskOp {
    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            kind_id: OperationKindId::new(OP_MANUAL_TASK),
            title: "Manual review step".to_string(),
            search_aliases: vec![
                "manual".to_string(),
                "task".to_string(),
                "checklist".to_string(),
                "review".to_string(),
            ],
            purpose: "Track human work on the canvas without running a program or model."
                .to_string(),
            action_label: "Manual step".to_string(),
            inputs: vec![PortSpec {
                port_id: PortId::new("reference"),
                label: "Reference item".to_string(),
                value_type: ValueType::TextDocument,
                required: false,
                relationship: RelationshipKind::UsesResult,
            }],
            outputs: Vec::new(),
            policy: ExecutionPolicy::ManualOnly {
                note: "Manual task — stays manual and never runs automatically.".to_string(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(
        &self,
        _inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        Err(ExecutionRefusal::new(
            "manual_only",
            "This step is a manual task and does not run automatically.",
            "Record notes or completion directly without dispatching a run.",
        ))
    }
}

/// Deterministic USD -> EUR reference converter requiring an advertised dependency (`GWB-MM-T02`).
pub struct CurrencyExchangeOp;

impl OperationExecutor for CurrencyExchangeOp {
    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            kind_id: OperationKindId::new(OP_CURRENCY_EXCHANGE),
            title: "Convert USD to EUR".to_string(),
            search_aliases: vec![
                "convert".to_string(),
                "currency".to_string(),
                "eur".to_string(),
                "exchange".to_string(),
            ],
            purpose: "Convert a USD currency amount to EUR using the local fixed reference rate table (0.90)."
                .to_string(),
            action_label: "Run calculation".to_string(),
            inputs: vec![PortSpec {
                port_id: PortId::new("usd_amount"),
                label: "USD amount".to_string(),
                value_type: ValueType::CurrencyScalar,
                required: true,
                relationship: RelationshipKind::UsesResult,
            }],
            outputs: vec![PortSpec {
                port_id: PortId::new("eur_amount"),
                label: "EUR amount".to_string(),
                value_type: ValueType::CurrencyScalar,
                required: false,
                relationship: RelationshipKind::UsesResult,
            }],
            policy: ExecutionPolicy::DeterministicLocal {
                target_label: "Local calculation (uses reference rate table)".to_string(),
            },
            required_dependencies: vec![DependencySpec {
                dependency_id: DependencyId::new(DEP_EXCHANGE_RATE_TABLE),
                label: "Reference exchange rate table".to_string(),
                missing_reason: "Required dependency 'Reference exchange rate table' is currently unavailable."
                    .to_string(),
                remedy_label: "Restore reference exchange rate table".to_string(),
            }],
        }
    }

    fn execute(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        let Some(TypedValue::CurrencyScalar(amount)) = inputs.get(&PortId::new("usd_amount"))
        else {
            return Err(ExecutionRefusal::new(
                "missing_usd_amount",
                "Convert USD to EUR requires a connected USD amount.",
                "Connect a USD currency amount to USD amount.",
            ));
        };
        if amount.currency.as_str() != "USD" {
            return Err(ExecutionRefusal::new(
                "currency_unit_mismatch",
                format!(
                    "Convert USD to EUR expects USD, but received {}.",
                    amount.currency
                ),
                "Connect a USD amount or change the input's currency unit to USD.",
            ));
        }
        // Exact widened i128 integer arithmetic: 90 / 100 (0.90 EUR per USD) with half-up rounding,
        // preventing intermediate overflow on large valid i64 amounts.
        let scaled = i128::from(amount.cents) * 90;
        let rounded = if scaled >= 0 {
            (scaled + 50) / 100
        } else {
            (scaled - 50) / 100
        };
        let eur_cents = i64::try_from(rounded).map_err(|_| {
            ExecutionRefusal::new(
                "numeric_overflow",
                "Conversion overflowed the numeric range.",
                "Use a smaller amount.",
            )
        })?;
        let eur = CurrencyCode::try_new("EUR").expect("valid static currency code");
        Ok(TypedValue::CurrencyScalar(MoneyAmount::from_cents(
            eur_cents, eur,
        )))
    }
}
