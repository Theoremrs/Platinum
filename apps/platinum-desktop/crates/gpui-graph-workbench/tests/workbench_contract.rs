//! Behavioral contract tests for the standalone `gpui-graph-workbench` library.
//!
//! Covers cold-start Task A composition/revision/reuse/reopen (`GWB-MM-T01`),
//! incompatible connection refusal + dependency removal/restore (`GWB-MM-T02`),
//! layout-only move semantics (`GWB-MM-T04`), and cross-canvas placement/identity/lifetime
//! (`GWB-MM-T05`).

use gpui_graph_workbench::{
    CanvasPoint, ConnectionEndpoint, ConnectionTarget, CurrencyCode, DEP_EXCHANGE_RATE_TABLE,
    DependencyAvailability, DependencyId, ExecutionRunStatus, MoneyAmount, OP_CURRENCY_EXCHANGE,
    OP_MANUAL_TASK, OP_SUBTRACT_CURRENCY, OP_TOTAL_CURRENCY_LIST, OperationKindId,
    OperationRegistry, PlacementTarget, PortId, RelationshipKind, ResultFreshness, StepReadiness,
    TypedValue, WorkbenchError, WorkbenchOwner, parse_numeric_list_to_cents,
    register_reference_host_operations,
};
use tempfile::tempdir;

fn make_owner(dir: &std::path::Path) -> WorkbenchOwner {
    let mut reg = OperationRegistry::new();
    let mut deps = DependencyAvailability::new();
    register_reference_host_operations(&mut reg, &mut deps);
    WorkbenchOwner::open(dir, reg, deps).expect("open workbench owner")
}

#[test]
fn task_a_cold_start_create_run_revise_reuse_and_reopen_without_redispatch() {
    let tmp = tempdir().expect("tempdir");
    let owner_dir = tmp.path().join("workbench-owner");

    // 1. Start completely empty (zero pre-created canvases, inputs, steps, links, or results).
    let (canvas_id, total_step_id, sub_step_id, total_250_id, total_270_id, rem_30_id) = {
        let mut owner = make_owner(&owner_dir);
        assert!(owner.list_canvases().is_empty());
        assert_eq!(owner.dispatch_count(), 0);

        // 2. Create saved canvas independent of any program, model, runtime, or trigger.
        let canvas = owner
            .create_canvas("Quarterly Estimate", None)
            .expect("create saved canvas");
        assert!(canvas.space_id.is_none());
        assert_eq!(owner.dispatch_count(), 0);

        // 3. Add numeric list input 120, 80, 50 in USD.
        let cents = parse_numeric_list_to_cents("120, 80, 50").expect("parse numeric list");
        let (items_obj, _) = owner
            .add_object_to_canvas(
                &canvas.canvas_id,
                "Estimate items",
                TypedValue::CurrencyList {
                    currency: CurrencyCode::usd(),
                    values_cents: cents,
                },
                CanvasPoint::new(80.0, 120.0),
            )
            .expect("add numeric list input");

        // 4. Discover Total operation via task language ("sum" and "total").
        let by_sum = owner.search_operations("sum");
        assert!(
            by_sum
                .iter()
                .any(|d| d.kind_id.as_str() == OP_TOTAL_CURRENCY_LIST),
            "searching 'sum' must discover Total"
        );
        let by_total = owner.search_operations("total");
        assert!(
            by_total
                .iter()
                .any(|d| d.kind_id.as_str() == OP_TOTAL_CURRENCY_LIST),
            "searching 'total' must discover Total"
        );

        let (total_step, _) = owner
            .add_step_to_canvas(
                &canvas.canvas_id,
                &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
                None,
                CanvasPoint::new(380.0, 120.0),
            )
            .expect("add Total step");

        // Authoring dispatches nothing; unconnected step clearly reports missing input.
        assert_eq!(owner.dispatch_count(), 0);
        assert!(matches!(
            owner.step_readiness(&canvas.canvas_id, &total_step.step_id),
            StepReadiness::Blocked { .. }
        ));

        // 5. Connect numeric list -> Total.values.
        owner
            .connect(
                &canvas.canvas_id,
                RelationshipKind::UsesResult,
                ConnectionEndpoint::ObjectOutput {
                    object_id: items_obj.object_id.clone(),
                },
                ConnectionTarget::StepInput {
                    step_id: total_step.step_id.clone(),
                    port_id: PortId::new("values"),
                },
            )
            .expect("connect numeric input to Total");

        assert!(matches!(
            owner.step_readiness(&canvas.canvas_id, &total_step.step_id),
            StepReadiness::Ready { .. }
        ));

        // 6. Execute through owner observing Pending distinct from Completed -> 250 USD.
        let pending = owner
            .admit_step_execution(&canvas.canvas_id, &total_step.step_id)
            .expect("admit run 1");
        assert_eq!(pending.status, ExecutionRunStatus::Pending);
        assert_eq!(owner.dispatch_count(), 1);

        let res_250 = owner
            .complete_step_execution(&canvas.canvas_id, &pending.run_id)
            .expect("complete run 1");
        assert_eq!(res_250.value.summary_text(), "250 USD");
        assert_eq!(
            owner.result_freshness(&res_250.result_id, Some(&canvas.canvas_id)),
            ResultFreshness::Current
        );

        // 7. Revise 80 -> 100: old 250 result becomes visibly stale; no silent auto-rerun.
        let updated_cents = parse_numeric_list_to_cents("120, 100, 50").expect("parse revised");
        owner
            .update_object_value(
                &items_obj.object_id,
                TypedValue::CurrencyList {
                    currency: CurrencyCode::usd(),
                    values_cents: updated_cents,
                },
            )
            .expect("edit input 80 -> 100");
        assert_eq!(
            owner.dispatch_count(),
            1,
            "editing input must not silently dispatch a run"
        );
        let freshness = owner.result_freshness(&res_250.result_id, Some(&canvas.canvas_id));
        assert!(
            freshness.is_stale(),
            "old 250 result must be visibly stale after input edit: {freshness:?}"
        );

        // 8. Explicit rerun -> 270 USD; prior 250 record preserved in history.
        let (_, res_270) = owner
            .execute_step_now(&canvas.canvas_id, &total_step.step_id)
            .expect("rerun for 270");
        assert_eq!(res_270.value.summary_text(), "270 USD");
        assert_eq!(owner.dispatch_count(), 2);
        assert_eq!(
            owner.result_freshness(&res_270.result_id, Some(&canvas.canvas_id)),
            ResultFreshness::Current
        );
        assert_eq!(owner.results_for_step(&total_step.step_id).len(), 2);

        // 9. Reuse canonical 270 result reference in budget subtraction 300 - 270 = 30 USD.
        let (budget_obj, _) = owner
            .add_object_to_canvas(
                &canvas.canvas_id,
                "Budget",
                TypedValue::CurrencyScalar(
                    MoneyAmount::from_whole(300, CurrencyCode::usd()).expect("300 USD"),
                ),
                CanvasPoint::new(380.0, 320.0),
            )
            .expect("add 300 budget");

        let (sub_step, _) = owner
            .add_step_to_canvas(
                &canvas.canvas_id,
                &OperationKindId::new(OP_SUBTRACT_CURRENCY),
                None,
                CanvasPoint::new(680.0, 220.0),
            )
            .expect("add Subtract step");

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
            .expect("connect 300 budget");

        owner
            .reuse_result_in_step(
                &canvas.canvas_id,
                &res_270.result_id,
                &sub_step.step_id,
                &PortId::new("amount"),
            )
            .expect("connect canonical 270 result reference");

        let (_, res_30) = owner
            .execute_step_now(&canvas.canvas_id, &sub_step.step_id)
            .expect("run 300 - 270");
        assert_eq!(res_30.value.summary_text(), "30 USD");
        assert_eq!(owner.dispatch_count(), 3);
        assert!(
            res_30
                .input_basis
                .iter()
                .any(|b| b.source_id == format!("result:{}", res_270.result_id)),
            "subtraction must reference actual canonical output result_id, not retyped value"
        );

        (
            canvas.canvas_id,
            total_step.step_id,
            sub_step.step_id,
            res_250.result_id,
            res_270.result_id,
            res_30.result_id,
        )
    };

    // 10. Close & reopen from disk: composition & results return; dispatch_count stays 3!
    let reopened = make_owner(&owner_dir);
    assert_eq!(reopened.dispatch_count(), 3, "reopen must never redispatch");
    let canvas = reopened.canvas(&canvas_id).expect("saved canvas restored");
    assert_eq!(canvas.title, "Quarterly Estimate");
    assert_eq!(
        reopened
            .result(&total_250_id)
            .expect("historical 250 preserved")
            .value
            .summary_text(),
        "250 USD"
    );
    assert_eq!(
        reopened
            .latest_result_for_step(&total_step_id)
            .expect("270 restored")
            .result_id,
        total_270_id
    );
    assert_eq!(
        reopened
            .latest_result_for_step(&sub_step_id)
            .expect("30 restored")
            .result_id,
        rem_30_id
    );

    // Independent disk readback oracle agrees.
    let disk = WorkbenchOwner::read_disk_snapshot(&owner_dir).expect("read disk oracle");
    assert_eq!(disk.dispatch_count, 3);
    assert_eq!(disk.canvas_count, 1);
    assert_eq!(disk.result_count, 3);
}

#[test]
fn t02_incompatible_connection_refused_with_retained_work_and_dependency_recovery() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());
    let canvas = owner.create_canvas("Recovery check", None).expect("canvas");

    let (note_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Meeting notes",
            TypedValue::TextDocument {
                title: "Notes".into(),
                body: "Not numbers".into(),
            },
            CanvasPoint::new(40.0, 40.0),
        )
        .expect("note");
    let (nums_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Estimate items",
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: vec![12_000, 8_000, 5_000],
            },
            CanvasPoint::new(40.0, 200.0),
        )
        .expect("nums");
    let (total_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            None,
            CanvasPoint::new(360.0, 120.0),
        )
        .expect("total");

    // Attempt incompatible connection (TextDocument -> Numeric list).
    let err = owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: note_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: total_step.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .expect_err("TextDocument must be rejected for numeric list port");

    match err {
        WorkbenchError::ConnectionRefused(refusal) => {
            assert!(refusal.reason.contains("Text document"));
            assert!(refusal.reason.contains("Numeric list"));
            assert!(!refusal.remedy.is_empty());
        }
        other => panic!("expected ConnectionRefused, got {other:?}"),
    }

    // Both cards and authored values remain completely intact after refusal.
    assert_eq!(
        owner
            .object(&nums_obj.object_id)
            .expect("nums intact")
            .value
            .summary_text(),
        "120, 80, 50 (USD)"
    );
    assert!(
        owner
            .canvas(&canvas.canvas_id)
            .expect("canvas")
            .connections
            .is_empty()
    );

    // Recover by connecting the compatible numeric list -> succeeds and yields 250 USD.
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: nums_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: total_step.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .expect("compatible connection succeeds");
    let (_, res_250) = owner
        .execute_step_now(&canvas.canvas_id, &total_step.step_id)
        .expect("run succeeds");
    assert_eq!(res_250.value.summary_text(), "250 USD");

    // Second leg of GWB-MM-T02: remove an advertised required dependency, observe local blocker,
    // restore through available path, and succeed.
    let (fx_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_CURRENCY_EXCHANGE),
            None,
            CanvasPoint::new(660.0, 120.0),
        )
        .expect("add currency exchange step");
    owner
        .reuse_result_in_step(
            &canvas.canvas_id,
            &res_250.result_id,
            &fx_step.step_id,
            &PortId::new("usd_amount"),
        )
        .expect("wire 250 USD into converter");

    // Remove required dependency -> blocked with actionable local remedy.
    owner.set_dependency_available(DependencyId::new(DEP_EXCHANGE_RATE_TABLE), false);
    match owner.step_readiness(&canvas.canvas_id, &fx_step.step_id) {
        StepReadiness::Blocked { blockers } => {
            assert_eq!(blockers.len(), 1);
            assert_eq!(
                blockers[0].missing_dependency,
                Some(DependencyId::new(DEP_EXCHANGE_RATE_TABLE))
            );
            assert!(blockers[0].remedy.contains("Restore"));
        }
        other => panic!("expected Blocked on missing dependency, got {other:?}"),
    }
    assert!(
        owner
            .execute_step_now(&canvas.canvas_id, &fx_step.step_id)
            .is_err(),
        "blocked step must refuse execution cleanly"
    );

    // Restore dependency -> ready and executes to 225 EUR.
    owner.set_dependency_available(DependencyId::new(DEP_EXCHANGE_RATE_TABLE), true);
    assert!(matches!(
        owner.step_readiness(&canvas.canvas_id, &fx_step.step_id),
        StepReadiness::Ready { .. }
    ));
    let (_, eur_res) = owner
        .execute_step_now(&canvas.canvas_id, &fx_step.step_id)
        .expect("converter succeeds once dependency is restored");
    assert_eq!(eur_res.value.summary_text(), "225 EUR");

    // Manual task stays manual and never fabricates a run.
    let (manual_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new(OP_MANUAL_TASK),
            None,
            CanvasPoint::new(660.0, 300.0),
        )
        .expect("manual step");
    assert!(matches!(
        owner.step_readiness(&canvas.canvas_id, &manual_step.step_id),
        StepReadiness::ManualOnly { .. }
    ));
    let dispatches_before = owner.dispatch_count();
    assert!(
        owner
            .execute_step_now(&canvas.canvas_id, &manual_step.step_id)
            .is_err()
    );
    assert_eq!(owner.dispatch_count(), dispatches_before);
}

#[test]
fn t05_cross_canvas_result_placement_removal_preserves_canonical_identity_without_redispatch() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());

    let canvas_a = owner.create_canvas("Estimate A", None).expect("canvas A");
    let canvas_b = owner.create_canvas("Summary B", None).expect("canvas B");

    let (items, _) = owner
        .add_object_to_canvas(
            &canvas_a.canvas_id,
            "Items",
            TypedValue::CurrencyList {
                currency: CurrencyCode::usd(),
                values_cents: vec![12_000, 10_000, 5_000],
            },
            CanvasPoint::new(40.0, 40.0),
        )
        .expect("items");
    let (total_step, _) = owner
        .add_step_to_canvas(
            &canvas_a.canvas_id,
            &OperationKindId::new(OP_TOTAL_CURRENCY_LIST),
            None,
            CanvasPoint::new(340.0, 40.0),
        )
        .expect("total");
    owner
        .connect(
            &canvas_a.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: items.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: total_step.step_id.clone(),
                port_id: PortId::new("values"),
            },
        )
        .expect("connect");

    let (_, res_270) = owner
        .execute_step_now(&canvas_a.canvas_id, &total_step.step_id)
        .expect("run 270");
    assert_eq!(owner.dispatch_count(), 1);

    // Place the canonical result on Canvas A and Canvas B — zero new results or dispatches!
    let pl_a = owner
        .place_result_on_canvas(
            &canvas_a.canvas_id,
            &res_270.result_id,
            CanvasPoint::new(620.0, 40.0),
        )
        .expect("place on A");
    let pl_b = owner
        .place_result_on_canvas(
            &canvas_b.canvas_id,
            &res_270.result_id,
            CanvasPoint::new(100.0, 100.0),
        )
        .expect("place on B");
    assert_ne!(pl_a, pl_b, "each canvas gets its own PlacementId");
    assert_eq!(
        owner.all_results().len(),
        1,
        "placement never duplicates canonical result"
    );
    assert_eq!(
        owner.dispatch_count(),
        1,
        "placing result never dispatches producer"
    );

    // Remove placement from Canvas B ("Remove from this canvas").
    assert!(
        owner
            .remove_placement(&canvas_b.canvas_id, &pl_b)
            .expect("remove placement from B")
    );
    assert!(
        owner
            .canvas(&canvas_b.canvas_id)
            .expect("B")
            .placements
            .is_empty()
    );

    // Canonical ResultId and Canvas A placement survive intact; reopening does zero dispatch.
    let reopened = make_owner(tmp.path());
    assert_eq!(reopened.dispatch_count(), 1);
    assert_eq!(
        reopened
            .result(&res_270.result_id)
            .expect("canonical result survived placement removal")
            .value
            .summary_text(),
        "270 USD"
    );
    assert!(
        reopened
            .canvas(&canvas_a.canvas_id)
            .expect("A")
            .placements
            .iter()
            .any(|p| {
                p.placement_id == pl_a
                    && p.target
                        == PlacementTarget::Result {
                            result_id: res_270.result_id.clone(),
                        }
            })
    );
}

#[test]
fn layout_move_preserves_revisions_and_storage_failure_leaves_no_orphan_canvas() {
    let tmp = tempdir().expect("tempdir");
    let mut owner = make_owner(tmp.path());

    owner.inject_next_write_failure("disk full");
    let err = owner
        .create_canvas("Should retry", None)
        .expect_err("injected write failure must propagate");
    assert!(err.to_string().contains("disk full"));
    assert!(owner.list_canvases().is_empty());

    let canvas = owner.create_canvas("Should retry", None).expect("retry");
    let (obj, pl) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Budget",
            TypedValue::CurrencyScalar(MoneyAmount::from_whole(300, CurrencyCode::usd()).unwrap()),
            CanvasPoint::new(10.0, 20.0),
        )
        .expect("add object");
    let obj_rev_before = obj.revision;
    let dispatches_before = owner.dispatch_count();

    owner
        .move_placement(&canvas.canvas_id, &pl, CanvasPoint::new(420.0, 180.0))
        .expect("move placement");
    assert_eq!(
        owner.object(&obj.object_id).unwrap().revision,
        obj_rev_before
    );
    assert_eq!(owner.dispatch_count(), dispatches_before);
    let moved = owner
        .canvas(&canvas.canvas_id)
        .unwrap()
        .placements
        .iter()
        .find(|p| p.placement_id == pl)
        .unwrap()
        .position;
    assert_eq!(moved, CanvasPoint::new(420.0, 180.0));
}
