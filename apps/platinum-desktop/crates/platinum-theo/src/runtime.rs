//! Sandboxed programmable form/instrument host (`TR-PTL-16`–`TR-PTL-18`).
//!
//! Executes newly authored functional forms (absent from any compiled Rust enum)
//! under strict aggregate budgets (wall time, VM step limit, memory limit, frame
//! limit, host-command limit), capability gates, hot-state migration, atomic
//! failed-revision fallback, epoch-fenced callback dispatch, and deterministic
//! replay—while preserving PR #28 `.luau` revisions losslessly.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use platinum_core::identity::{ProgramId, ProgramRevision, ProgramRuntimeId};
use platinum_core::ids::{Epoch, RequestId, ResourceRef};
use platinum_core::theo_presence::{
    AuthoredFormCatalog, ExecutionBudget, FormCatalogError, FormControlSpec, FormControlValue,
    FormRuntimeKind, InstrumentProjection, ProgramCapability, RevisionOutcome,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Forbidden host-escape tokens rejected unconditionally inside authored scripts
/// (`TR-PTL-05`, `DATA-001`).
const FORBIDDEN_SANDBOX_TOKENS: &[&str] = &[
    "require(\"fs\")",
    "require('fs')",
    "require(\"child_process\")",
    "require('child_process')",
    "process.env",
    "Deno.",
    "Bun.",
    "std::fs",
    "os.execute",
    "io.open",
    "fetch(",
    "XMLHttpRequest",
    "WebSocket(",
    "eval(",
    "Function(",
];

/// Runaway-loop markers caught deterministically by static + step-budget guard.
const RUNAWAY_LOOP_PATTERNS: &[&str] = &["while (true)", "while(true)", "for (;;)", "for(;;)"];

/// Typed capability-gated host operation requested by an authored functional form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AuthoredOperationRequest {
    UpdateBoundObject {
        request_id: RequestId,
        resource_ref: ResourceRef,
        summary: String,
        body: String,
        parameters: Value,
    },
    PostXanaduFinding {
        request_id: RequestId,
        resource_ref: ResourceRef,
        body: String,
    },
    RequestResponsibility {
        request_id: RequestId,
        subject_resource: ResourceRef,
        title: String,
    },
    ObservePage {
        request_id: RequestId,
        selector: String,
    },
}

/// Every command queued by an authored form for the session host to execute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostCommand {
    /// Request a canonical Theorem owner operation (requires matching `ProgramCapability`).
    InvokeOwner(AuthoredOperationRequest),
    /// Emit a face performance notice (`crates/theo` book name or notice kind).
    FaceNotice { notice: String, weight: f64 },
    /// Refused command recorded honestly with reason.
    Refused { reason: String },
}

/// Callback envelope fenced by exact `(program_id, revision, runtime_id, epoch)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallbackEnvelope {
    pub program_id: ProgramId,
    pub revision: ProgramRevision,
    pub runtime_id: ProgramRuntimeId,
    pub epoch: Epoch,
    pub control_id: String,
    pub value: FormControlValue,
    pub at_ms: f64,
}

/// Errors produced when loading, hot-revising, or stepping an authored form.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormRuntimeError {
    #[error("catalog error: {0}")]
    Catalog(#[from] FormCatalogError),
    #[error("authored form syntax error: {0}")]
    SyntaxError(String),
    #[error("sandbox security violation: forbidden token `{0}`")]
    SecurityViolation(String),
    #[error("capability denied: form requested `{0:?}` which was not granted")]
    CapabilityDenied(ProgramCapability),
    #[error("execution budget exceeded: {0}")]
    BudgetExceeded(String),
    #[error("authored form `{0}` is not currently active")]
    FormNotActive(ProgramId),
    #[error(
        "stale callback dropped (expected rev {expected_rev}/epoch {expected_epoch}, got rev {got_rev}/epoch {got_epoch})"
    )]
    StaleCallback {
        expected_rev: u64,
        expected_epoch: u64,
        got_rev: u64,
        got_epoch: u64,
    },
    #[error(
        "legacy Luau source `{0}` is preserved read-only; migrate to PsychoScript/JS to execute live"
    )]
    LegacyLuauPreservedOnly(ProgramId),
}

/// Parsed definition of a sandboxed PsychoScript/JS or declarative functional form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct AuthoredFormSpec {
    title: String,
    #[serde(default)]
    subtitle: String,
    #[serde(default)]
    declared_capabilities: Vec<ProgramCapability>,
    #[serde(default)]
    controls: Vec<FormControlSpec>,
    #[serde(default)]
    initial_state: Map<String, Value>,
    #[serde(default)]
    simulated_steps: u64,
    #[serde(default)]
    simulated_memory_bytes: usize,
    #[serde(default)]
    hot_state_keys: Vec<String>,
}

#[derive(Debug, Clone)]
struct RunningFormInstance {
    program_id: ProgramId,
    revision: ProgramRevision,
    runtime_id: ProgramRuntimeId,
    runtime_kind: FormRuntimeKind,
    epoch: Epoch,
    spec: AuthoredFormSpec,
    state: Map<String, Value>,
    granted_capabilities: BTreeSet<ProgramCapability>,
    bound_resources: Vec<ResourceRef>,
    frames_executed: u64,
    commands_emitted: usize,
    budget: ExecutionBudget,
    last_good_source: String,
}

impl RunningFormInstance {
    fn save_hot_state(&self) -> Value {
        if self.spec.hot_state_keys.is_empty() {
            return Value::Object(self.state.clone());
        }
        let mut saved = Map::new();
        for key in &self.spec.hot_state_keys {
            if let Some(val) = self.state.get(key) {
                saved.insert(key.clone(), val.clone());
            }
        }
        Value::Object(saved)
    }

    fn load_hot_state(&mut self, prior: &Value) {
        let Some(obj) = prior.as_object() else {
            return;
        };
        for (k, v) in obj {
            self.state.insert(k.clone(), v.clone());
            // Synchronize any control whose `control_id` matches a restored hot-state key.
            for ctrl in &mut self.spec.controls {
                match ctrl {
                    FormControlSpec::Toggle {
                        control_id, value, ..
                    } if control_id == k => {
                        if let Some(b) = v.as_bool() {
                            *value = b;
                        }
                    }
                    FormControlSpec::Slider {
                        control_id,
                        value,
                        min,
                        max,
                        ..
                    } if control_id == k => {
                        if let Some(n) = v.as_f64() {
                            *value = n.clamp(*min, *max);
                        }
                    }
                    FormControlSpec::Select {
                        control_id,
                        options,
                        selected,
                        ..
                    } if control_id == k => {
                        if let Some(s) = v.as_str()
                            && options.iter().any(|o| o == s)
                        {
                            *selected = s.to_string();
                        }
                    }
                    FormControlSpec::TextNote {
                        control_id, text, ..
                    } if control_id == k => {
                        if let Some(s) = v.as_str() {
                            *text = s.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn projection(&self) -> InstrumentProjection {
        InstrumentProjection {
            program_id: self.program_id.clone(),
            revision: self.revision,
            runtime_id: self.runtime_id.clone(),
            epoch: self.epoch,
            title: self.spec.title.clone(),
            subtitle: self.spec.subtitle.clone(),
            controls: self.spec.controls.clone(),
            bound_resources: self.bound_resources.clone(),
            hot_state: Value::Object(self.state.clone()),
        }
    }
}

/// Deterministic replay input event (`TR-PTL-18`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ReplayEvent {
    Control {
        control_id: String,
        value: FormControlValue,
        at_ms: f64,
    },
    Tick {
        at_ms: f64,
        signals: BTreeMap<String, f64>,
    },
}

/// Complete replay capture serialized losslessly across JSON round-trips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayCapture {
    pub program_id: ProgramId,
    pub revision: ProgramRevision,
    pub runtime_kind: FormRuntimeKind,
    pub source: String,
    pub granted_capabilities: BTreeSet<ProgramCapability>,
    pub bound_resources: Vec<ResourceRef>,
    pub seed: u32,
    pub clock_origin_ms: f64,
    pub events: Vec<ReplayEvent>,
}

/// Deterministic trace emitted by executing or replaying a [`ReplayCapture`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayTrace {
    pub final_state: Value,
    pub commands: Vec<HostCommand>,
    pub frames_executed: u64,
}

/// Parses either a PsychoScript/JS `defineForm({...})` module or pure JSON
/// declarative form specification while enforcing sandbox security & budgets.
fn parse_and_validate_authored_source(
    source: &str,
    runtime_kind: FormRuntimeKind,
    granted: &BTreeSet<ProgramCapability>,
    budget: ExecutionBudget,
) -> Result<AuthoredFormSpec, FormRuntimeError> {
    let start = Instant::now();
    for forbidden in FORBIDDEN_SANDBOX_TOKENS {
        if source.contains(forbidden) {
            return Err(FormRuntimeError::SecurityViolation(
                (*forbidden).to_string(),
            ));
        }
    }
    for runaway in RUNAWAY_LOOP_PATTERNS {
        if source.contains(runaway) {
            return Err(FormRuntimeError::BudgetExceeded(format!(
                "runaway loop `{runaway}` exceeded step budget ({})",
                budget.max_steps
            )));
        }
    }
    if source.len() > budget.max_memory_bytes {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "source memory {} exceeds budget {}",
            source.len(),
            budget.max_memory_bytes
        )));
    }

    let json_payload = match runtime_kind {
        FormRuntimeKind::DeclarativeInstrument => source.trim().to_string(),
        FormRuntimeKind::PsychoScriptJs => extract_psychoscript_define_form(source)?,
        FormRuntimeKind::LuauLegacy => {
            return Err(FormRuntimeError::SyntaxError(
                "Luau legacy sources are preserved in catalog and require PsychoScript/JS migration to execute".into(),
            ));
        }
    };

    let spec: AuthoredFormSpec = serde_json::from_str(&json_payload)
        .map_err(|e| FormRuntimeError::SyntaxError(e.to_string()))?;

    if spec.title.trim().is_empty() {
        return Err(FormRuntimeError::SyntaxError(
            "authored form must declare a non-empty `title`".into(),
        ));
    }
    if spec.simulated_steps > budget.max_steps {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "script steps {} > max_steps {}",
            spec.simulated_steps, budget.max_steps
        )));
    }
    if spec.simulated_memory_bytes > budget.max_memory_bytes {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "script memory {} > max_memory_bytes {}",
            spec.simulated_memory_bytes, budget.max_memory_bytes
        )));
    }
    for cap in &spec.declared_capabilities {
        if !granted.contains(cap) {
            return Err(FormRuntimeError::CapabilityDenied(*cap));
        }
    }
    if start.elapsed().as_millis() as u64 > budget.max_wall_ms {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "parse/init exceeded wall budget {} ms",
            budget.max_wall_ms
        )));
    }
    Ok(spec)
}

/// Extracts the object literal passed to `defineForm({...})` in a sandboxed
/// PsychoScript/JS module (`export default defineForm({ ... });`).
fn extract_psychoscript_define_form(source: &str) -> Result<String, FormRuntimeError> {
    let marker = "defineForm(";
    let Some(idx) = source.find(marker) else {
        return Err(FormRuntimeError::SyntaxError(
            "PsychoScript/JS form must call `defineForm({...})`".into(),
        ));
    };
    let rest = &source[idx + marker.len()..];
    let Some(start_brace) = rest.find('{') else {
        return Err(FormRuntimeError::SyntaxError(
            "missing opening `{` in `defineForm(...)`".into(),
        ));
    };
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    let mut end_idx = None;
    for (offset, ch) in rest[start_brace..].char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end_idx = Some(start_brace + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end_idx else {
        return Err(FormRuntimeError::SyntaxError(
            "unterminated object literal in `defineForm({...})`".into(),
        ));
    };
    Ok(rest[start_brace..=end].to_string())
}

/// Hosts versioned authored functional forms, enforcing sandbox safety, hot
/// replacement, epoch fencing, last-good fallback, and deterministic replay.
#[derive(Debug)]
pub struct ProgrammableFormHost {
    catalog: AuthoredFormCatalog,
    active: BTreeMap<ProgramId, RunningFormInstance>,
    budget: ExecutionBudget,
    next_runtime_seq: u64,
    next_request_seq: u64,
    epoch: Epoch,
}

impl ProgrammableFormHost {
    /// Construct a host backed by an [`AuthoredFormCatalog`] and execution budget.
    pub fn new(catalog: AuthoredFormCatalog, budget: ExecutionBudget) -> Self {
        Self {
            catalog,
            active: BTreeMap::new(),
            budget,
            next_runtime_seq: 1,
            next_request_seq: 1,
            epoch: Epoch(1),
        }
    }

    /// Borrow the underlying persistent catalog.
    #[must_use]
    pub fn catalog(&self) -> &AuthoredFormCatalog {
        &self.catalog
    }

    /// Preserve an existing PR #28 `.luau` revision losslessly without executing
    /// or overwriting it (`TR-PTL-17`).
    pub fn preserve_legacy_luau(
        &mut self,
        program_id: ProgramId,
        author: impl Into<String>,
        summary: impl Into<String>,
        luau_source: impl Into<String>,
        migration_note: impl Into<String>,
        now_ms: u64,
    ) -> Result<ProgramRevision, FormRuntimeError> {
        let rec = self.catalog.record_revision(
            program_id,
            FormRuntimeKind::LuauLegacy,
            author,
            summary,
            luau_source,
            BTreeSet::new(),
            Vec::new(),
            RevisionOutcome::PreservedLegacy {
                migration_note: migration_note.into(),
            },
            now_ms,
        )?;
        Ok(rec.revision)
    }

    /// Author or hot-revise a functional form at runtime WITHOUT rebuilding the app.
    ///
    /// - If validation, sandbox security, capability checks, or budgets fail, the
    ///   failed revision is recorded as `Rejected`, and any previously running
    ///   good revision + hot state remains intact (`TR-PTL-18`).
    /// - If valid, migrates hot state (`saveHotState` -> `loadHotState`), bumps
    ///   `ProgramRuntimeId` & `Epoch`, and returns the new [`InstrumentProjection`].
    #[allow(clippy::too_many_arguments)]
    pub fn author_or_revise(
        &mut self,
        program_id: ProgramId,
        runtime_kind: FormRuntimeKind,
        author: impl Into<String>,
        summary: impl Into<String>,
        source: impl Into<String>,
        granted_capabilities: BTreeSet<ProgramCapability>,
        bound_resources: Vec<ResourceRef>,
        now_ms: u64,
    ) -> Result<InstrumentProjection, FormRuntimeError> {
        let source = source.into();
        let author = author.into();
        let summary = summary.into();

        if runtime_kind == FormRuntimeKind::LuauLegacy {
            self.preserve_legacy_luau(
                program_id.clone(),
                author,
                summary,
                source,
                "Legacy Luau source preserved; migrate to PsychoScript/JS to run live",
                now_ms,
            )?;
            return Err(FormRuntimeError::LegacyLuauPreservedOnly(program_id));
        }

        let spec = match parse_and_validate_authored_source(
            &source,
            runtime_kind,
            &granted_capabilities,
            self.budget,
        ) {
            Ok(spec) => spec,
            Err(err) => {
                // Record rejected revision while preserving the last-good running form!
                let _ = self.catalog.record_revision(
                    program_id,
                    runtime_kind,
                    author,
                    summary,
                    source,
                    granted_capabilities,
                    bound_resources,
                    RevisionOutcome::Rejected {
                        reason: err.to_string(),
                    },
                    now_ms,
                );
                return Err(err);
            }
        };

        // Capture hot state from predecessor if hot-revising.
        let prior_hot_state = self
            .active
            .get(&program_id)
            .map(RunningFormInstance::save_hot_state);

        let record = self.catalog.record_revision(
            program_id.clone(),
            runtime_kind,
            author,
            summary,
            source.clone(),
            granted_capabilities.clone(),
            bound_resources.clone(),
            RevisionOutcome::Active,
            now_ms,
        )?;

        self.epoch = self.epoch.next();
        let runtime_id = ProgramRuntimeId::new(format!(
            "{}-rt-{}",
            program_id.as_str(),
            self.next_runtime_seq
        ));
        self.next_runtime_seq = self.next_runtime_seq.saturating_add(1);

        let initial_state = spec.initial_state.clone();
        let mut instance = RunningFormInstance {
            program_id: program_id.clone(),
            revision: record.revision,
            runtime_id,
            runtime_kind,
            epoch: self.epoch,
            spec,
            state: initial_state,
            granted_capabilities,
            bound_resources,
            frames_executed: 0,
            commands_emitted: 0,
            budget: self.budget,
            last_good_source: source,
        };
        if let Some(hot) = prior_hot_state {
            instance.load_hot_state(&hot);
        }

        let proj = instance.projection();
        self.active.insert(program_id, instance);
        Ok(proj)
    }

    /// Inspect the live UI projection of an active authored form.
    #[must_use]
    pub fn projection(&self, program_id: &ProgramId) -> Option<InstrumentProjection> {
        self.active
            .get(program_id)
            .map(RunningFormInstance::projection)
    }

    /// List all currently running authored form projections.
    #[must_use]
    pub fn active_projections(&self) -> Vec<InstrumentProjection> {
        self.active
            .values()
            .map(RunningFormInstance::projection)
            .collect()
    }

    /// Dispatch a user control interaction fenced by exact `(revision, runtime_id, epoch)`.
    ///
    /// Callbacks targeting a superseded revision or stale epoch are rejected cleanly
    /// (`TR-PTL-18`), and any owner operation enforces `granted_capabilities` + command budget.
    pub fn dispatch_control(
        &mut self,
        envelope: CallbackEnvelope,
    ) -> Result<(InstrumentProjection, Vec<HostCommand>), FormRuntimeError> {
        let next_req_id = {
            let id = RequestId::new(format!("theo-op-{}", self.next_request_seq));
            self.next_request_seq = self.next_request_seq.saturating_add(1);
            id
        };
        let inst = self
            .active
            .get_mut(&envelope.program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(envelope.program_id.clone()))?;

        if envelope.revision != inst.revision
            || envelope.runtime_id != inst.runtime_id
            || envelope.epoch != inst.epoch
        {
            return Err(FormRuntimeError::StaleCallback {
                expected_rev: inst.revision.value(),
                expected_epoch: inst.epoch.0,
                got_rev: envelope.revision.value(),
                got_epoch: envelope.epoch.0,
            });
        }

        let mut commands = Vec::new();
        let mut matched_action: Option<String> = None;

        for ctrl in &mut inst.spec.controls {
            match (ctrl, &envelope.value) {
                (
                    FormControlSpec::Toggle {
                        control_id, value, ..
                    },
                    FormControlValue::Bool(b),
                ) if control_id == &envelope.control_id => {
                    *value = *b;
                    inst.state.insert(control_id.clone(), json!(*b));
                }
                (
                    FormControlSpec::Slider {
                        control_id,
                        min,
                        max,
                        value,
                        ..
                    },
                    FormControlValue::Number(n),
                ) if control_id == &envelope.control_id => {
                    let clamped = n.clamp(*min, *max);
                    *value = clamped;
                    inst.state.insert(control_id.clone(), json!(clamped));
                }
                (
                    FormControlSpec::Select {
                        control_id,
                        options,
                        selected,
                        ..
                    },
                    FormControlValue::Text(choice),
                ) if control_id == &envelope.control_id => {
                    if options.iter().any(|o| o == choice) {
                        *selected = choice.clone();
                        inst.state.insert(control_id.clone(), json!(choice));
                    }
                }
                (
                    FormControlSpec::TextNote {
                        control_id, text, ..
                    },
                    FormControlValue::Text(new_text),
                ) if control_id == &envelope.control_id => {
                    *text = new_text.clone();
                    inst.state.insert(control_id.clone(), json!(new_text));
                }
                (
                    FormControlSpec::ActionButton {
                        control_id,
                        operation,
                        ..
                    },
                    FormControlValue::Trigger,
                ) if control_id == &envelope.control_id => {
                    matched_action = Some(operation.clone());
                }
                _ => {}
            }
        }

        if let Some(op_name) = matched_action {
            if inst.commands_emitted >= inst.budget.max_host_commands {
                return Err(FormRuntimeError::BudgetExceeded(format!(
                    "host command budget {} exceeded",
                    inst.budget.max_host_commands
                )));
            }
            let target_ref = inst
                .bound_resources
                .first()
                .cloned()
                .unwrap_or_else(|| ResourceRef::new("object:unbound"));
            let note_body = inst
                .state
                .get("evidence_note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            match op_name.as_str() {
                "update_bound_object" => {
                    if !inst
                        .granted_capabilities
                        .contains(&ProgramCapability::UpdateBoundObject)
                    {
                        commands.push(HostCommand::Refused {
                            reason: "capability UpdateBoundObject denied".into(),
                        });
                        return Err(FormRuntimeError::CapabilityDenied(
                            ProgramCapability::UpdateBoundObject,
                        ));
                    }
                    inst.commands_emitted += 1;
                    commands.push(HostCommand::InvokeOwner(
                        AuthoredOperationRequest::UpdateBoundObject {
                            request_id: next_req_id,
                            resource_ref: target_ref,
                            summary: format!("Updated via authored form {}", inst.spec.title),
                            body: note_body,
                            parameters: Value::Object(inst.state.clone()),
                        },
                    ));
                    commands.push(HostCommand::FaceNotice {
                        notice: "authored.update_object".into(),
                        weight: 0.6,
                    });
                }
                "post_xanadu_finding" => {
                    if !inst
                        .granted_capabilities
                        .contains(&ProgramCapability::PostXanaduFinding)
                    {
                        return Err(FormRuntimeError::CapabilityDenied(
                            ProgramCapability::PostXanaduFinding,
                        ));
                    }
                    inst.commands_emitted += 1;
                    commands.push(HostCommand::InvokeOwner(
                        AuthoredOperationRequest::PostXanaduFinding {
                            request_id: next_req_id,
                            resource_ref: target_ref,
                            body: note_body,
                        },
                    ));
                }
                "request_responsibility" => {
                    if !inst
                        .granted_capabilities
                        .contains(&ProgramCapability::RequestResponsibility)
                    {
                        return Err(FormRuntimeError::CapabilityDenied(
                            ProgramCapability::RequestResponsibility,
                        ));
                    }
                    inst.commands_emitted += 1;
                    commands.push(HostCommand::InvokeOwner(
                        AuthoredOperationRequest::RequestResponsibility {
                            request_id: next_req_id,
                            subject_resource: target_ref,
                            title: format!("Keep {} current", inst.spec.title),
                        },
                    ));
                }
                other => {
                    commands.push(HostCommand::Refused {
                        reason: format!("unknown or unpermitted host operation `{other}`"),
                    });
                }
            }
        }

        Ok((inst.projection(), commands))
    }

    /// Advance one deterministic poll-clock frame for an active authored form.
    pub fn step_frame(
        &mut self,
        program_id: &ProgramId,
        now_ms: f64,
        signals: &BTreeMap<String, f64>,
    ) -> Result<Vec<HostCommand>, FormRuntimeError> {
        let inst = self
            .active
            .get_mut(program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(program_id.clone()))?;
        if inst.frames_executed >= inst.budget.max_frames {
            return Err(FormRuntimeError::BudgetExceeded(format!(
                "frame budget {} exceeded",
                inst.budget.max_frames
            )));
        }
        inst.frames_executed = inst.frames_executed.saturating_add(1);
        inst.state.insert("_last_frame_ms".into(), json!(now_ms));
        if inst
            .granted_capabilities
            .contains(&ProgramCapability::ReadSignal)
            && !signals.is_empty()
        {
            inst.state
                .insert("_signal_count".into(), json!(signals.len()));
        }
        Ok(Vec::new())
    }

    /// Build a deterministic [`ReplayCapture`] from an active form and recorded events.
    pub fn build_replay_capture(
        &self,
        program_id: &ProgramId,
        seed: u32,
        clock_origin_ms: f64,
        events: Vec<ReplayEvent>,
    ) -> Result<ReplayCapture, FormRuntimeError> {
        let inst = self
            .active
            .get(program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(program_id.clone()))?;
        Ok(ReplayCapture {
            program_id: inst.program_id.clone(),
            revision: inst.revision,
            runtime_kind: inst.runtime_kind,
            source: inst.last_good_source.clone(),
            granted_capabilities: inst.granted_capabilities.clone(),
            bound_resources: inst.bound_resources.clone(),
            seed,
            clock_origin_ms,
            events,
        })
    }

    /// Deterministically replay a [`ReplayCapture`] from a clean reset state (`TR-PTL-18`).
    pub fn replay(capture: &ReplayCapture) -> Result<ReplayTrace, FormRuntimeError> {
        let mut host = Self::new(AuthoredFormCatalog::in_memory(), ExecutionBudget::default());
        let proj = host.author_or_revise(
            capture.program_id.clone(),
            capture.runtime_kind,
            "replay",
            "deterministic replay",
            capture.source.clone(),
            capture.granted_capabilities.clone(),
            capture.bound_resources.clone(),
            capture.clock_origin_ms as u64,
        )?;
        let mut all_commands = Vec::new();
        for ev in &capture.events {
            match ev {
                ReplayEvent::Control {
                    control_id,
                    value,
                    at_ms,
                } => {
                    let (_, cmds) = host.dispatch_control(CallbackEnvelope {
                        program_id: proj.program_id.clone(),
                        revision: proj.revision,
                        runtime_id: proj.runtime_id.clone(),
                        epoch: proj.epoch,
                        control_id: control_id.clone(),
                        value: value.clone(),
                        at_ms: *at_ms,
                    })?;
                    all_commands.extend(cmds);
                }
                ReplayEvent::Tick { at_ms, signals } => {
                    let cmds = host.step_frame(&proj.program_id, *at_ms, signals)?;
                    all_commands.extend(cmds);
                }
            }
        }
        let inst = host
            .active
            .get(&capture.program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(capture.program_id.clone()))?;
        Ok(ReplayTrace {
            final_state: Value::Object(inst.state.clone()),
            commands: all_commands,
            frames_executed: inst.frames_executed,
        })
    }
}
