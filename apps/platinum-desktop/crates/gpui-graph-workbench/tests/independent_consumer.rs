//! Independent consumer extension test (`GWB-MM-T08`, `EXT-010`, `PKG-003`, `DEM-005`).
//!
//! Uses ONLY `gpui-graph-workbench`'s public API (zero core edits, zero Theorem dependency)
//! to register two consumer-owned domain operation kinds:
//! 1. `acme.thermal.celsius_to_kelvin` — custom typed input/output, deterministic execution
//! 2. `acme.thermal.cloud_cfd_solver` — truthful `ExecutionPolicy::Unsupported` state

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_graph_workbench::{
    CanvasPoint, ConnectionEndpoint, ConnectionTarget, DependencyAvailability, ExecutionPolicy,
    ExecutionRefusal, OperationDescriptor, OperationExecutor, OperationKindId, OperationRegistry,
    PortId, PortSpec, RelationshipKind, StepReadiness, TypedValue, ValueType, WorkbenchOwner,
};
use serde_json::json;

const TYPE_TEMP_C: &str = "acme.temperature.celsius";
const TYPE_TEMP_K: &str = "acme.temperature.kelvin";

struct CelsiusToKelvinOp;

impl OperationExecutor for CelsiusToKelvinOp {
    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            kind_id: OperationKindId::new("acme.thermal.celsius_to_kelvin"),
            title: "Convert °C to Kelvin".to_string(),
            search_aliases: vec!["kelvin".into(), "temperature".into(), "thermal".into()],
            purpose: "Convert a measured Celsius temperature into absolute Kelvin.".to_string(),
            action_label: "Run conversion".to_string(),
            inputs: vec![PortSpec {
                port_id: PortId::new("celsius"),
                label: "Temperature (°C)".to_string(),
                value_type: ValueType::Custom {
                    type_id: TYPE_TEMP_C.into(),
                    label: "Temperature (°C)".into(),
                },
                required: true,
                relationship: RelationshipKind::UsesResult,
            }],
            outputs: vec![PortSpec {
                port_id: PortId::new("kelvin"),
                label: "Temperature (K)".to_string(),
                value_type: ValueType::Custom {
                    type_id: TYPE_TEMP_K.into(),
                    label: "Temperature (K)".into(),
                },
                required: false,
                relationship: RelationshipKind::UsesResult,
            }],
            policy: ExecutionPolicy::DeterministicLocal {
                target_label: "Local consumer thermal calculation".to_string(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(
        &self,
        inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        let Some(TypedValue::Custom {
            type_id, payload, ..
        }) = inputs.get(&PortId::new("celsius"))
        else {
            return Err(ExecutionRefusal::new(
                "missing_temp",
                "Connect a Celsius temperature reading.",
                "Select a Temperature (°C) input.",
            ));
        };
        if type_id != TYPE_TEMP_C {
            return Err(ExecutionRefusal::new(
                "wrong_temp_type",
                format!("Expected {TYPE_TEMP_C}, got {type_id}"),
                "Connect a Celsius reading.",
            ));
        }
        let c = payload
            .get("celsius")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| {
                ExecutionRefusal::new(
                    "bad_payload",
                    "Missing numeric `celsius` field.",
                    "Provide a valid Celsius temperature.",
                )
            })?;
        let k = c + 273.15;
        Ok(TypedValue::Custom {
            type_id: TYPE_TEMP_K.into(),
            label: "Temperature (K)".into(),
            preview: format!("{k:.2} K"),
            payload: json!({ "kelvin": k }),
        })
    }
}

struct UnsupportedCloudCfdOp;

impl OperationExecutor for UnsupportedCloudCfdOp {
    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            kind_id: OperationKindId::new("acme.thermal.cloud_cfd_solver"),
            title: "Cloud CFD Solver".to_string(),
            search_aliases: vec!["cfd".into(), "simulation".into()],
            purpose: "Run a remote 3D fluid dynamics simulation.".to_string(),
            action_label: "Run simulation".to_string(),
            inputs: vec![PortSpec {
                port_id: PortId::new("kelvin"),
                label: "Boundary temperature (K)".to_string(),
                value_type: ValueType::Custom {
                    type_id: TYPE_TEMP_K.into(),
                    label: "Temperature (K)".into(),
                },
                required: true,
                relationship: RelationshipKind::UsesResult,
            }],
            outputs: Vec::new(),
            policy: ExecutionPolicy::Unsupported {
                reason: "Remote CFD solver cluster is not connected in this consumer host.".into(),
                remedy: "Configure a CFD backend adapter or export the Kelvin boundary value."
                    .into(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(
        &self,
        _inputs: &BTreeMap<PortId, TypedValue>,
    ) -> Result<TypedValue, ExecutionRefusal> {
        Err(ExecutionRefusal::new(
            "unsupported_solver",
            "Remote CFD solver is not available in this host.",
            "Configure a CFD backend adapter.",
        ))
    }
}

#[test]
fn gwb_mm_t08_independent_consumer_registers_custom_domain_and_truthful_unsupported_kind() {
    // Notice: starts from a completely empty OperationRegistry (no built-ins forced, zero Theorem).
    let mut registry = OperationRegistry::new();
    registry.register(Arc::new(CelsiusToKelvinOp));
    registry.register(Arc::new(UnsupportedCloudCfdOp));

    let mut owner = WorkbenchOwner::new_in_memory(registry, DependencyAvailability::new());
    let canvas = owner.create_canvas("Thermal Study", None).expect("canvas");

    // Custom typed input + incompatible text document to verify type checking transfers cleanly.
    let (temp_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Chamber sensor",
            TypedValue::Custom {
                type_id: TYPE_TEMP_C.into(),
                label: "Temperature (°C)".into(),
                preview: "25 °C".into(),
                payload: json!({ "celsius": 25.0 }),
            },
            CanvasPoint::new(60.0, 80.0),
        )
        .expect("add custom temp");

    let (note_obj, _) = owner
        .add_object_to_canvas(
            &canvas.canvas_id,
            "Lab log",
            TypedValue::TextDocument {
                title: "Log".into(),
                body: "Baseline".into(),
            },
            CanvasPoint::new(60.0, 240.0),
        )
        .expect("add text note");

    // Discover consumer operation by domain alias.
    let found = owner.search_operations("kelvin");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Convert °C to Kelvin");

    let (conv_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &found[0].kind_id,
            None,
            CanvasPoint::new(360.0, 80.0),
        )
        .expect("add consumer step");

    // Incompatible connection refused locally naming custom expected type.
    let err = owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: note_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: conv_step.step_id.clone(),
                port_id: PortId::new("celsius"),
            },
        )
        .expect_err("TextDocument must not connect to custom Temperature (°C) port");
    assert!(err.to_string().contains("Temperature (°C)"));

    // Valid custom connection -> Ready -> executes deterministically to 298.15 K.
    owner
        .connect(
            &canvas.canvas_id,
            RelationshipKind::UsesResult,
            ConnectionEndpoint::ObjectOutput {
                object_id: temp_obj.object_id,
            },
            ConnectionTarget::StepInput {
                step_id: conv_step.step_id.clone(),
                port_id: PortId::new("celsius"),
            },
        )
        .expect("connect custom temp");

    assert!(matches!(
        owner.step_readiness(&canvas.canvas_id, &conv_step.step_id),
        StepReadiness::Ready { .. }
    ));

    let (_, res) = owner
        .execute_step_now(&canvas.canvas_id, &conv_step.step_id)
        .expect("execute custom consumer operation");
    assert_eq!(res.value.summary_text(), "298.15 K");

    // Second consumer operation truthfully reports Unsupported and refuses execution.
    let (cfd_step, _) = owner
        .add_step_to_canvas(
            &canvas.canvas_id,
            &OperationKindId::new("acme.thermal.cloud_cfd_solver"),
            None,
            CanvasPoint::new(660.0, 80.0),
        )
        .expect("add unsupported cfd step");

    owner
        .reuse_result_in_step(
            &canvas.canvas_id,
            &res.result_id,
            &cfd_step.step_id,
            &PortId::new("kelvin"),
        )
        .expect("wire Kelvin result to CFD boundary");

    match owner.step_readiness(&canvas.canvas_id, &cfd_step.step_id) {
        StepReadiness::Unsupported { reason, remedy } => {
            assert!(reason.contains("not connected"));
            assert!(!remedy.is_empty());
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
    let dispatches_before = owner.dispatch_count();
    assert!(
        owner
            .execute_step_now(&canvas.canvas_id, &cfd_step.step_id)
            .is_err()
    );
    assert_eq!(owner.dispatch_count(), dispatches_before);
}
