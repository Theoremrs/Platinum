//! Pure connection validation, cycle checks, step readiness, and result freshness logic.

use std::collections::{BTreeMap, BTreeSet};

use crate::ids::{ObjectId, PortId, ResultId, RunId, StepId};
use crate::model::{
    CanvasRecord, ConnectionEndpoint, ConnectionRefusal, ConnectionTarget, ExecutionRecord,
    ExecutionRunStatus, GraphConnection, InputBasisSnapshot, MaterialObject, ReadinessBlocker,
    ResultFreshness, ResultRecord, StepDefinition, StepReadiness,
};
use crate::registry::{DependencyAvailability, ExecutionPolicy, OperationRegistry};
use crate::types::{RelationshipKind, TypedValue, ValueType};

/// Resolved source metadata for connection validation and execution basis capture.
#[derive(Debug, Clone)]
pub struct ResolvedSource {
    pub source_id: String,
    pub label: String,
    pub value_type: ValueType,
    pub value: Option<TypedValue>,
    pub revision: crate::ids::Revision,
    pub digest: String,
}

/// Borrowed read-only view of authoritative workbench state for pure validation queries.
#[derive(Clone, Copy)]
pub struct ValidationContext<'a> {
    pub objects: &'a BTreeMap<ObjectId, MaterialObject>,
    pub steps: &'a BTreeMap<StepId, StepDefinition>,
    pub results: &'a BTreeMap<ResultId, ResultRecord>,
    pub runs: &'a BTreeMap<RunId, ExecutionRecord>,
    pub latest_result_by_step: &'a BTreeMap<StepId, ResultId>,
    pub registry: &'a OperationRegistry,
    pub dependencies: &'a DependencyAvailability,
}

/// Resolve the type, label, and optional current value of a [`ConnectionEndpoint`].
pub fn resolve_endpoint(
    endpoint: &ConnectionEndpoint,
    ctx: &ValidationContext<'_>,
) -> Option<ResolvedSource> {
    match endpoint {
        ConnectionEndpoint::ObjectOutput { object_id } => {
            let obj = ctx.objects.get(object_id)?;
            Some(ResolvedSource {
                source_id: format!("object:{}", obj.object_id),
                label: obj.title.clone(),
                value_type: obj.value.value_type(),
                value: Some(obj.value.clone()),
                revision: obj.revision,
                digest: obj.digest.clone(),
            })
        }
        ConnectionEndpoint::ResultOutput { result_id } => {
            let res = ctx.results.get(result_id)?;
            Some(ResolvedSource {
                source_id: format!("result:{}", res.result_id),
                label: format!(
                    "{} result ({})",
                    res.producer_title,
                    res.value.summary_text()
                ),
                value_type: res.value.value_type(),
                value: Some(res.value.clone()),
                revision: crate::ids::Revision(res.produced_seq),
                digest: res.value.content_digest(),
            })
        }
        ConnectionEndpoint::StepOutput { step_id, port_id } => {
            let step = ctx.steps.get(step_id)?;
            let desc = ctx.registry.descriptor(&step.kind_id)?;
            let port = desc.output_port(port_id)?;
            let latest = ctx
                .latest_result_by_step
                .get(step_id)
                .and_then(|rid| ctx.results.get(rid));
            let port_value = latest.and_then(|r| r.value_for_port(port_id)).cloned();
            let digest = port_value
                .as_ref()
                .map(TypedValue::content_digest)
                .unwrap_or_else(|| "unexecuted".to_string());
            Some(ResolvedSource {
                source_id: format!("step:{}:{}", step.step_id, port.port_id),
                label: format!("{} ({})", step.title, port.label),
                value_type: port.value_type.clone(),
                value: port_value,
                revision: latest
                    .map(|r| crate::ids::Revision(r.produced_seq))
                    .unwrap_or(step.revision),
                digest,
            })
        }
        ConnectionEndpoint::MachineNode { .. } | ConnectionEndpoint::ActiveRunNode { .. } => None,
    }
}

/// Detect whether adding a data/schedule edge `from_step -> to_step` would create a cycle.
fn creates_step_cycle(
    connections: &[GraphConnection],
    from_step: &StepId,
    to_step: &StepId,
) -> bool {
    if from_step == to_step {
        return true;
    }
    let mut visited = BTreeSet::new();
    let mut stack = vec![to_step.clone()];
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        for conn in connections {
            if !matches!(
                conn.relationship,
                RelationshipKind::UsesResult | RelationshipKind::MustFinishBefore
            ) {
                continue;
            }
            let src_step = match &conn.from {
                ConnectionEndpoint::StepOutput { step_id, .. } => Some(step_id),
                _ => None,
            };
            let dst_step = match &conn.to {
                ConnectionTarget::StepInput { step_id, .. }
                | ConnectionTarget::StepSchedule { step_id } => Some(step_id),
                _ => None,
            };
            if src_step == Some(&cur)
                && let Some(next) = dst_step
            {
                if next == from_step {
                    return true;
                }
                stack.push(next.clone());
            }
        }
    }
    false
}

/// Validate a proposed typed connection locally before admitting it to a canvas (`GWB-MM-T02`).
pub fn validate_connection(
    canvas: &CanvasRecord,
    relationship: RelationshipKind,
    from: &ConnectionEndpoint,
    to: &ConnectionTarget,
    ctx: &ValidationContext<'_>,
) -> Result<(), Box<ConnectionRefusal>> {
    match (relationship, to) {
        (RelationshipKind::UsesResult, ConnectionTarget::StepInput { step_id, port_id }) => {
            let Some(step) = ctx.steps.get(step_id) else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: "Source".to_string(),
                    source_type_label: "Unknown".to_string(),
                    target_step_label: step_id.to_string(),
                    target_port_label: port_id.to_string(),
                    expected_type_label: "Unknown".to_string(),
                    reason: format!("Target step `{step_id}` does not exist."),
                    remedy: "Add or select an existing step before connecting.".to_string(),
                }));
            };
            let Some(desc) = ctx.registry.descriptor(&step.kind_id) else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: "Source".to_string(),
                    source_type_label: "Unknown".to_string(),
                    target_step_label: step.title.clone(),
                    target_port_label: port_id.to_string(),
                    expected_type_label: "Unknown".to_string(),
                    reason: format!(
                        "Operation `{}` is not registered in this host.",
                        step.kind_id
                    ),
                    remedy: "Choose a registered operation or install the missing extension."
                        .to_string(),
                }));
            };
            let Some(port) = desc.input_port(port_id) else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: "Source".to_string(),
                    source_type_label: "Unknown".to_string(),
                    target_step_label: step.title.clone(),
                    target_port_label: port_id.to_string(),
                    expected_type_label: "Unknown".to_string(),
                    reason: format!("`{}` has no input named `{}`.", step.title, port_id),
                    remedy: "Choose one of the named input ports on this step.".to_string(),
                }));
            };
            let Some(resolved) = resolve_endpoint(from, ctx) else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: "Selected source".to_string(),
                    source_type_label: "Non-data item".to_string(),
                    target_step_label: step.title.clone(),
                    target_port_label: port.label.clone(),
                    expected_type_label: port.value_type.human_label().to_string(),
                    reason: format!(
                        "Selected item does not provide a {} value for `{}` -> `{}`.",
                        port.value_type.human_label(),
                        step.title,
                        port.label
                    ),
                    remedy: format!(
                        "Select a {} input or compatible saved result instead.",
                        port.value_type.human_label()
                    ),
                }));
            };

            if !resolved.value_type.is_compatible_with(&port.value_type) {
                return Err(Box::new(ConnectionRefusal {
                    source_label: resolved.label.clone(),
                    source_type_label: resolved.value_type.human_label().to_string(),
                    target_step_label: step.title.clone(),
                    target_port_label: port.label.clone(),
                    expected_type_label: port.value_type.human_label().to_string(),
                    reason: format!(
                        "Cannot connect `{}` ({}) to `{}` ({}) — expected {}.",
                        resolved.label,
                        resolved.value_type.human_label(),
                        step.title,
                        port.label,
                        port.value_type.human_label()
                    ),
                    remedy: format!(
                        "Choose a compatible {} source; your existing cards and values stay intact.",
                        port.value_type.human_label()
                    ),
                }));
            }

            if let ConnectionEndpoint::StepOutput {
                step_id: src_step, ..
            } = from
                && creates_step_cycle(&canvas.connections, src_step, step_id)
            {
                return Err(Box::new(ConnectionRefusal {
                    source_label: resolved.label,
                    source_type_label: resolved.value_type.human_label().to_string(),
                    target_step_label: step.title.clone(),
                    target_port_label: port.label.clone(),
                    expected_type_label: port.value_type.human_label().to_string(),
                    reason:
                        "Connecting this output back into an upstream step would create a loop."
                            .to_string(),
                    remedy: "Connect to a separate downstream step instead.".to_string(),
                }));
            }

            Ok(())
        }
        (
            RelationshipKind::MustFinishBefore,
            ConnectionTarget::StepSchedule { step_id: target },
        ) => {
            let Some(target_step) = ctx.steps.get(target) else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: "Source".to_string(),
                    source_type_label: "Step".to_string(),
                    target_step_label: target.to_string(),
                    target_port_label: "Schedule".to_string(),
                    expected_type_label: "Target step".to_string(),
                    reason: format!("Target step `{target}` does not exist."),
                    remedy: "Select an existing target step.".to_string(),
                }));
            };
            let ConnectionEndpoint::StepOutput { step_id: src, .. } = from else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: "Selected source".to_string(),
                    source_type_label: "Non-step item".to_string(),
                    target_step_label: target_step.title.clone(),
                    target_port_label: "Schedule".to_string(),
                    expected_type_label: "Upstream step".to_string(),
                    reason: format!(
                        "`{}` requires an upstream step, not a static input or result.",
                        relationship.human_label()
                    ),
                    remedy: "Connect from an operation step that must finish first.".to_string(),
                }));
            };
            let Some(src_step) = ctx.steps.get(src) else {
                return Err(Box::new(ConnectionRefusal {
                    source_label: src.to_string(),
                    source_type_label: "Step".to_string(),
                    target_step_label: target_step.title.clone(),
                    target_port_label: "Schedule".to_string(),
                    expected_type_label: "Upstream step".to_string(),
                    reason: format!("Upstream step `{src}` does not exist."),
                    remedy: "Choose an existing upstream step.".to_string(),
                }));
            };
            if creates_step_cycle(&canvas.connections, src, target) {
                return Err(Box::new(ConnectionRefusal {
                    source_label: src_step.title.clone(),
                    source_type_label: "Step".to_string(),
                    target_step_label: target_step.title.clone(),
                    target_port_label: "Schedule".to_string(),
                    expected_type_label: "Upstream step".to_string(),
                    reason: "Scheduling dependency would create a cycle.".to_string(),
                    remedy: "Choose a step that does not already depend on this target."
                        .to_string(),
                }));
            }
            Ok(())
        }
        (RelationshipKind::AssignedTo, ConnectionTarget::WorkAssignment { .. })
        | (RelationshipKind::Contains, ConnectionTarget::Container { .. }) => Ok(()),
        _ => Err(Box::new(ConnectionRefusal {
            source_label: "Source".to_string(),
            source_type_label: relationship.human_label().to_string(),
            target_step_label: "Target".to_string(),
            target_port_label: "Target".to_string(),
            expected_type_label: relationship.human_label().to_string(),
            reason: format!(
                "Relationship `{}` does not match the selected target kind.",
                relationship.human_label()
            ),
            remedy: "Choose a target that supports this relationship.".to_string(),
        })),
    }
}

/// Evaluate whether a step is ready to run, blocked (with local remedies), manual-only, or unsupported.
pub fn evaluate_step_readiness(
    canvas: &CanvasRecord,
    step: &StepDefinition,
    ctx: &ValidationContext<'_>,
) -> StepReadiness {
    let Some(desc) = ctx.registry.descriptor(&step.kind_id) else {
        return StepReadiness::Unsupported {
            reason: format!("Operation `{}` is not registered.", step.kind_id),
            remedy: "Remove this step or install the provider for this kind.".to_string(),
        };
    };

    match &desc.policy {
        ExecutionPolicy::ManualOnly { note } => {
            return StepReadiness::ManualOnly { note: note.clone() };
        }
        ExecutionPolicy::Unsupported { reason, remedy } => {
            return StepReadiness::Unsupported {
                reason: reason.clone(),
                remedy: remedy.clone(),
            };
        }
        ExecutionPolicy::DeterministicLocal { .. } | ExecutionPolicy::ExternalProvider { .. } => {}
    }

    let mut blockers = Vec::new();
    for dep in &desc.required_dependencies {
        if !ctx.dependencies.is_available(&dep.dependency_id) {
            blockers.push(ReadinessBlocker {
                code: format!("missing_dependency:{}", dep.dependency_id),
                message: dep.missing_reason.clone(),
                remedy: dep.remedy_label.clone(),
                missing_dependency: Some(dep.dependency_id.clone()),
            });
        }
    }

    let mut connected_inputs = Vec::new();
    for port in &desc.inputs {
        let conn = canvas.connections.iter().find(|c| {
            c.relationship == RelationshipKind::UsesResult
                && matches!(
                    &c.to,
                    ConnectionTarget::StepInput { step_id, port_id }
                        if step_id == &step.step_id && port_id == &port.port_id
                )
        });
        match conn {
            None if port.required => {
                blockers.push(ReadinessBlocker {
                    code: format!("missing_input:{}", port.port_id),
                    message: format!(
                        "Missing required input `{}` ({}).",
                        port.label,
                        port.value_type.human_label()
                    ),
                    remedy: format!(
                        "Connect a {} input or saved result to `{}`.",
                        port.value_type.human_label(),
                        port.label
                    ),
                    missing_dependency: None,
                });
            }
            None => {}
            Some(c) => match resolve_endpoint(&c.from, ctx) {
                Some(src) if !src.value_type.is_compatible_with(&port.value_type) => {
                    blockers.push(ReadinessBlocker {
                        code: format!("incompatible_input:{}", port.port_id),
                        message: format!(
                            "Connected source `{}` has type {}, which is incompatible with `{}` (expected {}).",
                            src.label,
                            src.value_type.human_label(),
                            port.label,
                            port.value_type.human_label()
                        ),
                        remedy: format!(
                            "Connect a compatible {} source to `{}` or restore `{}`'s type.",
                            port.value_type.human_label(),
                            port.label,
                            src.label
                        ),
                        missing_dependency: None,
                    });
                }
                Some(src) if src.value.is_some() => {
                    let summary = src
                        .value
                        .as_ref()
                        .map(TypedValue::summary_text)
                        .unwrap_or_default();
                    connected_inputs.push(format!("{}: {} ({summary})", port.label, src.label));
                }
                Some(src) => {
                    blockers.push(ReadinessBlocker {
                        code: format!("upstream_unexecuted:{}", port.port_id),
                        message: format!(
                            "Upstream `{}` has not produced a saved result yet.",
                            src.label
                        ),
                        remedy: format!("Run `{}` first so its result is available.", src.label),
                        missing_dependency: None,
                    });
                }
                None => {
                    blockers.push(ReadinessBlocker {
                        code: format!("missing_source:{}", port.port_id),
                        message: format!(
                            "The source connected to `{}` is no longer available.",
                            port.label
                        ),
                        remedy: format!(
                            "Reconnect `{}` to an existing compatible input.",
                            port.label
                        ),
                        missing_dependency: None,
                    });
                }
            },
        }
    }

    // Enforce scheduling dependencies (`RelationshipKind::MustFinishBefore`).
    for conn in &canvas.connections {
        if conn.relationship != RelationshipKind::MustFinishBefore {
            continue;
        }
        let ConnectionTarget::StepSchedule {
            step_id: ref target_step,
        } = conn.to
        else {
            continue;
        };
        if target_step != &step.step_id {
            continue;
        }
        let ConnectionEndpoint::StepOutput {
            step_id: ref pred_id,
            ..
        } = conn.from
        else {
            blockers.push(ReadinessBlocker {
                code: "invalid_schedule_predecessor".to_string(),
                message: "Scheduling dependency does not reference a valid upstream step."
                    .to_string(),
                remedy: "Remove or reconnect the Must finish before relationship.".to_string(),
                missing_dependency: None,
            });
            continue;
        };
        let Some(pred_step) = ctx.steps.get(pred_id) else {
            blockers.push(ReadinessBlocker {
                code: format!("missing_schedule_predecessor:{pred_id}"),
                message: format!("Scheduled predecessor step `{pred_id}` is no longer present."),
                remedy: "Remove the Must finish before connection or restore the upstream step."
                    .to_string(),
                missing_dependency: None,
            });
            continue;
        };
        let has_completed_run = ctx.runs.values().any(|r| {
            &r.step_id == pred_id && matches!(r.status, ExecutionRunStatus::Completed { .. })
        }) || ctx.latest_result_by_step.contains_key(pred_id);
        if !has_completed_run {
            blockers.push(ReadinessBlocker {
                code: format!("schedule_predecessor_unexecuted:{pred_id}"),
                message: format!(
                    "Step `{}` must finish before `{}` can run.",
                    pred_step.title, step.title
                ),
                remedy: format!(
                    "Run `{}` first so its Must finish before dependency is satisfied.",
                    pred_step.title
                ),
                missing_dependency: None,
            });
            continue;
        }
        if let Some(latest_rid) = ctx.latest_result_by_step.get(pred_id)
            && let Some(latest_res) = ctx.results.get(latest_rid)
            && evaluate_result_freshness(latest_res, Some(canvas), ctx).is_stale()
        {
            blockers.push(ReadinessBlocker {
                code: format!("schedule_predecessor_stale:{pred_id}"),
                message: format!(
                    "Scheduled predecessor `{}` has stale output from earlier inputs.",
                    pred_step.title
                ),
                remedy: format!(
                    "Rerun `{}` first so it finishes with current inputs.",
                    pred_step.title
                ),
                missing_dependency: None,
            });
        }
    }

    if blockers.is_empty() {
        StepReadiness::Ready {
            action_label: desc.action_label,
            target_summary: desc.policy.target_summary().to_string(),
            connected_inputs,
        }
    } else {
        StepReadiness::Blocked { blockers }
    }
}

/// Collect live inputs and immutable basis snapshots for a step right before execution.
pub fn resolve_step_inputs(
    canvas: &CanvasRecord,
    step: &StepDefinition,
    ctx: &ValidationContext<'_>,
) -> (BTreeMap<PortId, TypedValue>, Vec<InputBasisSnapshot>) {
    let mut values = BTreeMap::new();
    let mut basis = Vec::new();
    let Some(desc) = ctx.registry.descriptor(&step.kind_id) else {
        return (values, basis);
    };
    for port in &desc.inputs {
        let Some(conn) = canvas.connections.iter().find(|c| {
            c.relationship == RelationshipKind::UsesResult
                && matches!(
                    &c.to,
                    ConnectionTarget::StepInput { step_id, port_id }
                        if step_id == &step.step_id && port_id == &port.port_id
                )
        }) else {
            continue;
        };
        if let Some(src) = resolve_endpoint(&conn.from, ctx)
            && src.value_type.is_compatible_with(&port.value_type)
            && let Some(val) = src.value
        {
            basis.push(InputBasisSnapshot {
                port_id: port.port_id.clone(),
                port_label: port.label.clone(),
                source_id: src.source_id,
                source_label: src.label,
                source_revision: src.revision,
                source_digest: src.digest,
                value_summary: val.summary_text(),
            });
            values.insert(port.port_id.clone(), val);
        }
    }
    (values, basis)
}

/// Compare a saved [`ResultRecord`]'s immutable `input_basis` against current live sources.
///
/// Editing an input marks older results visibly stale (`ResultFreshness::Stale`) without
/// deleting or silently overwriting them (`GWB-MM-006`, `GWB-MM-T01`).
pub fn evaluate_result_freshness(
    result: &ResultRecord,
    canvas: Option<&CanvasRecord>,
    ctx: &ValidationContext<'_>,
) -> ResultFreshness {
    let mut reasons = Vec::new();
    for snap in &result.input_basis {
        if let Some(raw_obj) = snap.source_id.strip_prefix("object:") {
            let oid = ObjectId::new(raw_obj);
            match ctx.objects.get(&oid) {
                Some(obj)
                    if obj.revision != snap.source_revision || obj.digest != snap.source_digest =>
                {
                    reasons.push(format!(
                        "{} changed from {} to {} (from earlier inputs)",
                        obj.title,
                        snap.value_summary,
                        obj.value.summary_text()
                    ));
                }
                None => {
                    reasons.push(format!("{} is no longer present", snap.source_label));
                }
                _ => {}
            }
        } else if let Some(raw_res) = snap.source_id.strip_prefix("result:") {
            let rid = ResultId::new(raw_res);
            if let Some(src_res) = ctx.results.get(&rid)
                && let Some(latest_id) = ctx.latest_result_by_step.get(&src_res.producer_step_id)
                && latest_id != &rid
                && let Some(latest_res) = ctx.results.get(latest_id)
            {
                reasons.push(format!(
                    "{} has a newer result ({}, earlier was {})",
                    src_res.producer_title,
                    latest_res.value.summary_text(),
                    snap.value_summary
                ));
            }
        } else if let Some(rest) = snap.source_id.strip_prefix("step:") {
            let mut parts = rest.splitn(2, ':');
            let step_str = parts.next().unwrap_or(rest);
            let port_opt = parts.next().map(PortId::new);
            let sid = StepId::new(step_str);
            if let Some(latest_id) = ctx.latest_result_by_step.get(&sid)
                && let Some(latest_res) = ctx.results.get(latest_id)
            {
                let current_val = match &port_opt {
                    Some(pid) => latest_res.value_for_port(pid),
                    None => Some(&latest_res.value),
                };
                match current_val {
                    Some(v) if v.content_digest() != snap.source_digest => {
                        reasons.push(format!(
                            "{} produced a newer result ({}, earlier was {})",
                            latest_res.producer_title,
                            v.summary_text(),
                            snap.value_summary
                        ));
                    }
                    None => {
                        reasons.push(format!(
                            "{} no longer provides output for `{}`",
                            latest_res.producer_title, snap.port_label
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(c) = canvas
        && let Some(step) = ctx.steps.get(&result.producer_step_id)
        && let Some(desc) = ctx.registry.descriptor(&step.kind_id)
    {
        for snap in &result.input_basis {
            let current_source = c
                .connections
                .iter()
                .find(|conn| {
                    conn.relationship == RelationshipKind::UsesResult
                        && matches!(
                            &conn.to,
                            ConnectionTarget::StepInput { step_id, port_id }
                                if step_id == &result.producer_step_id && port_id == &snap.port_id
                        )
                })
                .and_then(|conn| resolve_endpoint(&conn.from, ctx));
            match current_source {
                Some(cur) if cur.source_id != snap.source_id => {
                    reasons.push(format!(
                        "{} input `{}` was reconnected to {}",
                        desc.title, snap.port_label, cur.label
                    ));
                }
                None => {
                    reasons.push(format!(
                        "{} input `{}` was disconnected",
                        desc.title, snap.port_label
                    ));
                }
                _ => {}
            }
        }
    }

    if reasons.is_empty() {
        ResultFreshness::Current
    } else {
        ResultFreshness::Stale { reasons }
    }
}
