//! Regression tests for every concrete core defect identified in the PR #32 review.
//!
//! Written TDD-first (`ub-mode`: reproduce the failure before fixing the root cause).

use gpui_graph_workbench::{
    CanvasPoint, ConnectionEndpoint, ConnectionTarget, CurrencyCode, DependencyAvailability,
    MoneyAmount, OP_CURRENCY_EXCHANGE, OP_SUBTRACT_CURRENCY, OP_TOTAL_CURRENCY_LIST,
    OperationKindId, OperationRegistry, PortId, RelationshipKind, ResultFreshness, StepReadiness,
    TypedValue, WorkbenchOwner, parse_numeric_list_to_cents, register_reference_host_operations,
};
use tempfile::tempdir;

fn make_owner(dir: &std::path::Path) -> WorkbenchOwner {
    let mut reg = OperationRegistry::new();
    let mut deps = DependencyAvailability::new();
    register_reference_host_operations(&mut reg, &mut deps);
    WorkbenchOwner::open(dir, reg, deps).expect("open workbench owner")
}

#[test]
fn regression_1a_admitted_run_executes_captured_inputs_even_if_plan_edited_before_completion() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());
    let canvas = owner.create_canvas("Admission isolation", None).unwrap();

    let (items, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Estimate items",
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: parse_numeric_list_to_cents("120, 80, 50").unwrap(),
            },
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();
    let (total_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            None,
            CanvasPoint::new(360.0, 20.0),
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: items.object_id.clone(),
            },
            ConnectionTarget::StepInput {
                step_id: total_step.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .unwrap();

    // 1. Admit calculation with 120, 80, 50 (expected total = 250 USD).
    let admitted = owner
        .admit_step_execution(&canvas.canvas_id, &total_step.step_id)
        .expect("admit run");

    // 2. Edit the live input object to 120, 100, 50 BEFORE completing the admitted run.
    owner
        .update_object_value(
            &items.object_id,
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: parse_numeric_list_to_cents("120, 100, 50").unwrap(),
            },
        )
        .expect("edit live object while run is pending");

    // 3. Complete the admitted run: must execute its admitted snapshot (250 USD) so the run
    //    record and result record agree on what was executed, and immediately report Stale
    //    against the newer live input (120, 100, 50).
    let result = owner
        .complete_step_execution(&canvas.canvas_id, &admitted.run_id)
        .expect("complete admitted run");
    let finished_run = owner.run(&admitted.run_id).expect("run record");

    assert_eq!(
        result.value.summary_text(),
        "250 USD",
        "admitted run must execute the inputs captured at admission, not silently drift to later edits"
    );
    assert_eq!(
        result.input_basis, finished_run.input_basis,
        "execution record and result record must agree on input_basis"
    );
    assert!(
        matches!(
            owner.result_freshness(&result.result_id, Some(&canvas.canvas_id)),
            ResultFreshness::Stale { .. }
        ),
        "result from pre-edit admission must immediately read as stale against newer live input"
    );
}

#[test]
fn regression_1b_completing_same_run_twice_is_idempotent_and_creates_one_result() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());
    let canvas = owner.create_canvas("Idempotent completion", None).unwrap();

    let (items, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Items",
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: vec![10_000, 15_000],
            },
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();
    let (total_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            None,
            CanvasPoint::new(360.0, 20.0),
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: items.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: total_step.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .unwrap();

    let admitted = owner
        .admit_step_execution(&canvas.canvas_id, &total_step.step_id)
        .unwrap();
    let first = owner
        .complete_step_execution(&canvas.canvas_id, &admitted.run_id)
        .expect("first completion");
    let second = owner
        .complete_step_execution(&canvas.canvas_id, &admitted.run_id)
        .expect("second completion must be idempotent");

    assert_eq!(first.result_id, second.result_id);
    assert_eq!(owner.dispatch_count(), 1);
    assert_eq!(owner.all_results().len(), 1);
}

#[test]
fn regression_2_failed_save_never_leaks_into_memory_or_later_unrelated_saves() {
    let tmp = tempdir().expect("tempdir");
    let owner_dir = tmp.path().join("workbench");
    let mut owner = make_owner(&owner_dir);
    let canvas = owner.create_canvas("Write atomicity", None).unwrap();

    let (obj_250, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Original amount",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(250, CurrencyCode::usd()).unwrap()),
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();

    // Inject write failure and attempt to update 250 -> 270.
    owner.inject_next_write_failure("simulated I/O failure");
    let err = owner
        .update_object_value(
            &obj_250.object_id,
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(270, CurrencyCode::usd()).unwrap()),
        )
        .expect_err("injected write failure must fail update");
    assert!(err.to_string().contains("simulated I/O failure"));

    // In-memory authoritative state must still be 250 USD at revision 1!
    assert_eq!(
        owner
            .object(&obj_250.object_id)
            .unwrap()
            .value
            .summary_text(),
        "250 USD"
    );

    // Perform a subsequent unrelated successful save.
    let _unrelated = owner
        .create_object(
            "Unrelated",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(99, CurrencyCode::usd()).unwrap()),
        )
        .expect("unrelated save succeeds");

    // Read directly from disk: original object MUST still be 250 USD, NOT 270 USD!
    let disk = WorkbenchOwner::read_disk_snapshot(&owner_dir).expect("read disk");
    assert_eq!(
        disk.objects
            .get(&obj_250.object_id)
            .unwrap()
            .value
            .summary_text(),
        "250 USD",
        "failed update must never silently become durable during a later unrelated save"
    );
}

#[test]
fn regression_5_must_finish_before_blocks_downstream_readiness_and_admission_until_predecessor_completes()
 {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());
    let canvas = owner.create_canvas("Schedule order", None).unwrap();

    let (list_a, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "List A",
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: vec![10_000, 5_000],
            },
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();
    let (budget_b, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Budget B",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(300, CurrencyCode::usd()).unwrap()),
            CanvasPoint::new(20.0, 180.0),
        )
        .unwrap();
    let (cost_b, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Cost B",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(100, CurrencyCode::usd()).unwrap()),
            CanvasPoint::new(20.0, 320.0),
        )
        .unwrap();

    let (step_a, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            Some("First calculation".into()),
            CanvasPoint::new(360.0, 20.0),
        )
        .unwrap();
    let (step_b, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_SUBTRACT_CURRENCY),
            Some("Second calculation".into()),
            CanvasPoint::new(360.0, 240.0),
        )
        .unwrap();

    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: list_a.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: step_a.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: budget_b.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: step_b.step_id.clone(),
                port_id: PortId::new("budget"),
            },
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: cost_b.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: step_b.step_id.clone(),
                port_id: PortId::new("amount"),
            },
        )
        .unwrap();

    // Connect MustFinishBefore: step_a must finish before step_b.
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::MustFinishBefore,
            ConnectionEndpoint::StepOutput {
                step_id: step_a.step_id.clone(),
                port_id: PortId::new("total"),
            },
            ConnectionTarget::StepSchedule {
                step_id: step_b.step_id.clone(),
            },
        )
        .expect("connect MustFinishBefore");

    // Before step_a runs, step_b MUST be Blocked and refuse admission!
    assert!(
        matches!(
            owner.step_readiness(&canvas.canvas_id, &step_b.step_id),
            StepReadiness::Blocked { .. }
        ),
        "downstream scheduled step must be Blocked before predecessor finishes"
    );
    assert!(
        owner
            .admit_step_execution(&canvas.canvas_id, &step_b.step_id)
            .is_err(),
        "admit_step_execution must enforce MustFinishBefore"
    );

    // Once step_a completes, step_b becomes Ready and executes cleanly.
    owner
        .execute_step_now(&canvas.canvas_id, &step_a.step_id)
        .expect("execute predecessor step_a");
    assert!(matches!(
        owner.step_readiness(&canvas.canvas_id, &step_b.step_id),
        StepReadiness::Ready { .. }
    ));
    let (_, res_b) = owner
        .execute_step_now(&canvas.canvas_id, &step_b.step_id)
        .expect("execute downstream step_b after step_a");
    assert_eq!(res_b.value.summary_text(), "200 USD");
}

#[test]
fn regression_6_changing_connected_object_type_invalidates_consumer_readiness() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());
    let canvas = owner.create_canvas("Type mutation check", None).unwrap();

    let (items, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Items",
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: vec![12_000, 8_000],
            },
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();
    let (total_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            None,
            CanvasPoint::new(360.0, 20.0),
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: items.object_id.clone(),
            },
            ConnectionTarget::StepInput {
                step_id: total_step.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .unwrap();
    assert!(matches!(
        owner.step_readiness(&canvas.canvas_id, &total_step.step_id),
        StepReadiness::Ready { .. }
    ));

    // Mutate connected object's type from CurrencyList to TextDocument.
    owner
        .update_object_value(
            &items.object_id,
            TypedValue::TextDocument {
                title: "Notes".into(),
                body: "Changed my mind".into(),
            },
        )
        .unwrap();

    match owner.step_readiness(&canvas.canvas_id, &total_step.step_id) {
        StepReadiness::Blocked { blockers } => {
            assert!(
                blockers
                    .iter()
                    .any(|b| b.code.starts_with("incompatible_input:"))
            );
        }
        other => panic!("expected Blocked after connected input changed type, got {other:?}"),
    }
    assert!(
        owner
            .admit_step_execution(&canvas.canvas_id, &total_step.step_id)
            .is_err()
    );
}

#[test]
fn regression_10_currency_conversion_rounding_never_overflows_on_large_valid_input() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());
    let canvas = owner.create_canvas("Large FX", None).unwrap();

    // 102_481_911_520_608_620 * 90 == 9_223_372_036_854_775_800 (fits in i64),
    // but adding +50 in i64 overflows i64::MAX (9_223_372_036_854_775_807)!
    let large_cents: i64 = 102_481_911_520_608_620;
    let (usd_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Large USD",
            TypedValue::CurrencyScalar(MoneyAmount::from_cents(large_cents, CurrencyCode::usd())),
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();
    let (fx_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_CURRENCY_EXCHANGE),
            None,
            CanvasPoint::new(360.0, 20.0),
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: usd_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: fx_step.step_id.clone(),
                port_id: PortId::new("usd_amount"),
            },
        )
        .unwrap();

    let (_, eur_res) = owner
        .execute_step_now(&canvas.canvas_id, &fx_step.step_id)
        .expect("large valid USD conversion must not overflow or panic");
    assert_eq!(
        eur_res.value,
        TypedValue::CurrencyScalar(MoneyAmount::from_cents(
            92_233_720_368_547_758,
            CurrencyCode::try_new("EUR").unwrap()
        ))
    );
}

#[test]
fn regression_7_multi_output_ports_resolve_distinct_values_and_custom_owner_traits_roll_back_cleanly()
 {
    use gpui_graph_workbench::{
        CanvasStore, CanvasesState, ExecutionOwner, ExecutionPolicy, ExecutionRefusal,
        ExecutionsState, MemoryExecutionStore, MemoryObjectStore, ObjectOwner, ObjectsState,
        OperationDescriptor, OperationExecutor, PortSpec, ValueType, WorkbenchError,
    };
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    struct SplitSubtotalAndTaxOp;

    impl OperationExecutor for SplitSubtotalAndTaxOp {
        fn descriptor(&self) -> OperationDescriptor {
            OperationDescriptor {
                kind_id: OperationKindId::new("custom.split_subtotal_tax"),
                title: "Split subtotal and tax".into(),
                search_aliases: vec!["tax".into(), "split".into()],
                purpose: "Emit subtotal and 10% tax on two distinct output ports.".into(),
                action_label: "Run split".into(),
                inputs: vec![PortSpec {
                    port_id: PortId::new("gross"),
                    label: "Gross".into(),
                    value_type: ValueType::CurrencyScalar,
                    required: true,
                    relationship: RelationshipKind::UsesResult,
                }],
                outputs: vec![
                    PortSpec {
                        port_id: PortId::new("net"),
                        label: "Net".into(),
                        value_type: ValueType::CurrencyScalar,
                        required: true,
                        relationship: RelationshipKind::UsesResult,
                    },
                    PortSpec {
                        port_id: PortId::new("tax_note"),
                        label: "Tax breakdown".into(),
                        value_type: ValueType::TextDocument,
                        required: true,
                        relationship: RelationshipKind::UsesResult,
                    },
                ],
                policy: ExecutionPolicy::DeterministicLocal {
                    target_label: "Local multi-port test".into(),
                },
                required_dependencies: Vec::new(),
            }
        }

        fn execute(
            &self,
            _inputs: &BTreeMap<PortId, TypedValue>,
        ) -> Result<TypedValue, ExecutionRefusal> {
            Err(ExecutionRefusal::new(
                "single_output_unused",
                "Use execute_outputs",
                "Call execute_outputs",
            ))
        }

        fn execute_outputs(
            &self,
            inputs: &BTreeMap<PortId, TypedValue>,
        ) -> Result<BTreeMap<PortId, TypedValue>, ExecutionRefusal> {
            let Some(TypedValue::CurrencyScalar(gross)) = inputs.get(&PortId::new("gross")) else {
                return Err(ExecutionRefusal::new(
                    "missing_gross",
                    "Missing gross",
                    "Connect gross",
                ));
            };
            let tax = gross.cents / 10;
            let net = gross.cents - tax;
            let mut out = BTreeMap::new();
            out.insert(
                PortId::new("net"),
                TypedValue::CurrencyScalar(MoneyAmount::from_cents(net, gross.currency.clone())),
            );
            out.insert(
                PortId::new("tax_note"),
                TypedValue::TextDocument {
                    title: "Tax note".into(),
                    body: format!("Tax withheld: {}", tax / 100),
                },
            );
            Ok(out)
        }
    }

    struct FaultyCanvasStore {
        state: Mutex<CanvasesState>,
        fail_saves: Arc<AtomicBool>,
    }

    impl CanvasStore for FaultyCanvasStore {
        fn load(&self) -> Result<CanvasesState, WorkbenchError> {
            Ok(self.state.lock().unwrap().clone())
        }

        fn save(&self, candidate: &CanvasesState) -> Result<(), WorkbenchError> {
            if self.fail_saves.load(Ordering::SeqCst) {
                return Err(WorkbenchError::Storage("canvas store offline".into()));
            }
            *self.state.lock().unwrap() = candidate.clone();
            Ok(())
        }
    }

    let fail_canvas = Arc::new(AtomicBool::new(false));
    let obj_store = Arc::new(MemoryObjectStore::new());
    struct SharedObjStore(Arc<MemoryObjectStore>);
    impl ObjectOwner for SharedObjStore {
        fn load(&self) -> Result<ObjectsState, WorkbenchError> {
            self.0.load()
        }
        fn save(&self, candidate: &ObjectsState) -> Result<(), WorkbenchError> {
            self.0.save(candidate)
        }
    }

    struct SharedExecStore(MemoryExecutionStore);
    impl ExecutionOwner for SharedExecStore {
        fn load(&self) -> Result<ExecutionsState, WorkbenchError> {
            self.0.load()
        }
        fn save(&self, candidate: &ExecutionsState) -> Result<(), WorkbenchError> {
            self.0.save(candidate)
        }
    }

    let mut reg = OperationRegistry::new();
    let mut deps = DependencyAvailability::new();
    register_reference_host_operations(&mut reg, &mut deps);
    reg.register(Arc::new(SplitSubtotalAndTaxOp));

    let mut owner = WorkbenchOwner::with_stores(
        Box::new(SharedObjStore(Arc::clone(&obj_store))),
        Box::new(FaultyCanvasStore {
            state: Mutex::new(CanvasesState::default()),
            fail_saves: Arc::clone(&fail_canvas),
        }),
        Box::new(SharedExecStore(MemoryExecutionStore::new())),
        reg,
        deps,
    )
    .expect("construct owner with custom stores");

    let canvas = owner.create_canvas("Multi-port & rollback", None).unwrap();

    // Verify cross-store rollback: if CanvasStore::save fails during add_object_to_canvas,
    // ObjectOwner rolls back too so no orphan object remains in memory or store!
    fail_canvas.store(true, Ordering::SeqCst);
    assert!(
        owner
            .add_object_to_canvas(
                &canvas.canvas_id,
                "Orphan candidate",
                TypedValue::CurrencyScalar(
                    MoneyAmount::from_whole(100, CurrencyCode::usd()).unwrap()
                ),
                CanvasPoint::new(0.0, 0.0)
            )
            .is_err()
    );
    assert!(owner.objects().is_empty());
    assert!(obj_store.load().unwrap().objects.is_empty());
    fail_canvas.store(false, Ordering::SeqCst);

    // Now wire Gross (200 USD) -> SplitSubtotalAndTax -> Subtract (Budget 500 - Net 180 = 320 USD),
    // while verifying `tax_note` port resolves as TextDocument (rejected by Subtract, accepted by Text consumer).
    let (gross_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Gross",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(200, CurrencyCode::usd()).unwrap()),
            CanvasPoint::new(20.0, 20.0),
        )
        .unwrap();
    let (budget_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Budget",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(500, CurrencyCode::usd()).unwrap()),
            CanvasPoint::new(20.0, 180.0),
        )
        .unwrap();
    let (split_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new("custom.split_subtotal_tax"),
            None,
            CanvasPoint::new(360.0, 20.0),
        )
        .unwrap();
    let (sub_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_SUBTRACT_CURRENCY),
            None,
            CanvasPoint::new(700.0, 100.0),
        )
        .unwrap();

    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: gross_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: split_step.step_id.clone(),
                port_id: PortId::new("gross"),
            },
        )
        .unwrap();
    let (_, split_res) = owner
        .execute_step_now(&canvas.canvas_id, &split_step.step_id)
        .expect("execute multi-output step");
    assert_eq!(
        split_res
            .value_for_port(&PortId::new("net"))
            .unwrap()
            .summary_text(),
        "180 USD"
    );
    assert_eq!(
        split_res
            .value_for_port(&PortId::new("tax_note"))
            .unwrap()
            .summary_text(),
        "Tax note: Tax withheld: 20"
    );

    // Connecting `tax_note` (TextDocument) into `Subtract.amount` (CurrencyScalar) must be refused!
    assert!(
        owner
            .connect(
                &canvas.canvas_id,
                RelationshipKind::UsesResult,
                ConnectionEndpoint::StepOutput {
                    step_id: split_step.step_id.clone(),
                    port_id: PortId::new("tax_note"),
                },
                ConnectionTarget::StepInput {
                    step_id: sub_step.step_id.clone(),
                    port_id: PortId::new("amount"),
                },
            )
            .is_err()
    );

    // Connecting `net` (CurrencyScalar = 180 USD) into `Subtract.amount` succeeds and yields 320 USD!
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: budget_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: sub_step.step_id.clone(),
                port_id: PortId::new("budget"),
            },
        )
        .unwrap();
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::StepOutput {
                step_id: split_step.step_id,
                port_id: PortId::new("net"),
            },
            ConnectionTarget::StepInput {
                step_id: sub_step.step_id.clone(),
                port_id: PortId::new("amount"),
            },
        )
        .unwrap();
    let (_, rem_res) = owner
        .execute_step_now(&canvas.canvas_id, &sub_step.step_id)
        .expect("run downstream subtraction from multi-port net output");
    assert_eq!(rem_res.value.summary_text(), "320 USD");
}
