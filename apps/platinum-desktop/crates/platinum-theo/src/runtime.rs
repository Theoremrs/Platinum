//! Sandboxed programmable form/instrument host (`TR-PTL-16`–`TR-PTL-18`).
//!
//! Executes newly authored functional forms (absent from any compiled Rust enum)
//! inside the pure-Rust [`psychoscript`] VM (`anomalyco/psychoscript`, the same
//! engine powering upstream `anomalyco/rune` `rune-psychoscript`) under strict
//! aggregate budgets (wall/slice time, reachable heap memory, source bytes,
//! value depth, frame limit, host-command limit), capability gates, hot-state
//! migration (`migrate(prev)`), live control execution (`onControl(...)`),
//! atomic failed-revision fallback, epoch-fenced callback dispatch, and
//! deterministic replay—while preserving PR #28 `.luau` revisions losslessly.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use platinum_core::identity::{ProgramId, ProgramRevision, ProgramRuntimeId};
use platinum_core::ids::{Epoch, RequestId, ResourceRef};
use platinum_core::theo_presence::{
    AuthoredFormCatalog, ExecutionBudget, FormCatalogError, FormControlSpec, FormControlValue,
    FormRuntimeKind, InstrumentProjection, MAX_FORM_SOURCE_BYTES, ProgramCapability,
    RevisionOutcome,
};
use psychoscript::{
    Clock, Data, Diagnostic, DiagnosticKind, Limits, ProgramOptions, Runtime as PsychoRuntime,
    Translate, TranslateFunctions, TranslatePromises,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Defense-in-depth forbidden host-escape tokens rejected unconditionally inside
/// authored scripts (`TR-PTL-05`, `DATA-001`). Even if obfuscated past static
/// checks, the confined [`psychoscript`] VM exposes ZERO filesystem, process,
/// shell, or network globals.
const FORBIDDEN_SANDBOX_TOKENS: &[&str] = &[
    "require(\"fs\")",
    "require('fs')",
    "require(`fs`)",
    "require(\"node:fs\")",
    "require('node:fs')",
    "require(\"child_process\")",
    "require('child_process')",
    "require(\"net\")",
    "require('net')",
    "require(\"http\")",
    "require('http')",
    "require(\"https\")",
    "require('https')",
    "process.env",
    "Deno.",
    "Bun.",
    "std::fs",
    "os.execute",
    "io.open",
    "fetch(",
    "XMLHttpRequest",
    "WebSocket",
    "eval(",
    "Function(",
];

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
    /// Queue a consequential owner operation for explicit human approval (`requires_approval: true`).
    RequireApproval(AuthoredOperationRequest),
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
    #[error("unbound resource: operation `{0}` requires at least one bound Theorem resource")]
    UnboundResource(String),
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
    body_field: Option<String>,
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
    has_js_on_control: bool,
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

#[derive(Debug, Clone)]
struct LoadedAuthoredForm {
    spec: AuthoredFormSpec,
    has_js_migrate: bool,
    has_js_on_control: bool,
}

fn psychoscript_runtime(budget: ExecutionBudget) -> PsychoRuntime {
    let wall_ms = budget.max_wall_ms.max(1);
    let max_heap = (budget.max_memory_bytes.max(64 * 1024)) as u64;
    PsychoRuntime::make()
        .limits(Limits {
            timeout_ms: Some(wall_ms),
            slice_ms: Some(wall_ms),
            max_heap_bytes: Some(max_heap),
            max_source_bytes: Some(MAX_FORM_SOURCE_BYTES + 8 * 1024),
            max_value_depth: Some(24),
            max_output_bytes: Some(128 * 1024),
            clock: Clock::Wall,
        })
        .translate(Translate {
            functions: TranslateFunctions::Drop,
            promises: TranslatePromises::Error,
        })
}

fn map_psychoscript_diagnostic(diag: &Diagnostic) -> FormRuntimeError {
    let msg = diag.message_lossy();
    match &diag.kind {
        DiagnosticKind::ParseError | DiagnosticKind::UnsupportedSyntax => {
            FormRuntimeError::SyntaxError(msg)
        }
        DiagnosticKind::TimeoutExceeded
        | DiagnosticKind::SliceExceeded
        | DiagnosticKind::MemoryLimitExceeded => {
            FormRuntimeError::BudgetExceeded(format!("psychoscript VM {}: {msg}", diag.kind.name()))
        }
        DiagnosticKind::ExecutionFailure => {
            if msg.contains("process")
                || msg.contains("require")
                || msg.contains("fetch")
                || msg.contains("WebSocket")
                || msg.contains("Deno")
                || msg.contains("Bun")
            {
                FormRuntimeError::SecurityViolation(msg)
            } else {
                FormRuntimeError::SyntaxError(format!("psychoscript runtime error: {msg}"))
            }
        }
        _ => FormRuntimeError::SyntaxError(format!("psychoscript {}: {msg}", diag.kind.name())),
    }
}

/// Normalizes ES-module `export default` syntax into an expression captured in
/// the confined PsychoScript script wrapper, while defining `defineForm(spec)`.
fn wrap_psychoscript_module(source: &str, epilogue: &str) -> String {
    let normalized = source.replacen("export default ", "const __platinum_export = ", 1);
    format!(
        "let __platinum_defined_form = null;\n\
         function defineForm(spec) {{ __platinum_defined_form = spec; return spec; }}\n\
         {normalized}\n\
         const __platinum_form = __platinum_defined_form ?? (typeof __platinum_export !== 'undefined' ? __platinum_export : null);\n\
         {epilogue}"
    )
}

/// Evaluates an authored PsychoScript/JS module inside the real confined
/// [`psychoscript::Runtime`] VM and extracts its declarative spec + hook flags.
fn eval_psychoscript_form(
    source: &str,
    budget: ExecutionBudget,
) -> Result<LoadedAuthoredForm, FormRuntimeError> {
    let wrapped = wrap_psychoscript_module(
        source,
        "if (!__platinum_form || typeof __platinum_form !== 'object') { throw new Error('PsychoScript/JS form must call defineForm({...})'); }\n\
         ({ spec: __platinum_form, has_migrate: typeof __platinum_form.migrate === 'function', has_on_control: typeof __platinum_form.onControl === 'function' });",
    );
    let rt = psychoscript_runtime(budget);
    let outcome = rt.execute(&wrapped);
    let value = outcome
        .json()
        .map_err(|diag| map_psychoscript_diagnostic(&diag))?;

    let spec_val = value.get("spec").cloned().ok_or_else(|| {
        FormRuntimeError::SyntaxError("PsychoScript/JS form did not return a spec object".into())
    })?;
    let spec: AuthoredFormSpec = serde_json::from_value(spec_val)
        .map_err(|e| FormRuntimeError::SyntaxError(e.to_string()))?;
    let has_js_migrate = value
        .get("has_migrate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_js_on_control = value
        .get("has_on_control")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(LoadedAuthoredForm {
        spec,
        has_js_migrate,
        has_js_on_control,
    })
}

/// Executes a form's JS `migrate(prevState)` hook inside the real confined
/// [`psychoscript::Runtime`] VM during hot revision.
fn eval_psychoscript_migrate(
    source: &str,
    prior_hot_state: &Value,
    budget: ExecutionBudget,
) -> Result<Value, FormRuntimeError> {
    let wrapped = wrap_psychoscript_module(
        source,
        "(__platinum_form && typeof __platinum_form.migrate === 'function') ? __platinum_form.migrate(__platinum_prev_state) : __platinum_prev_state;",
    );
    let rt = psychoscript_runtime(budget);
    let opts = ProgramOptions::new()
        .bindings([("__platinum_prev_state", Data::from_json(prior_hot_state))]);
    let outcome = rt.execute_with(&wrapped, &opts);
    outcome
        .json()
        .map_err(|diag| map_psychoscript_diagnostic(&diag))
}

/// Executes a form's JS `onControl(controlId, value, state)` hook inside the
/// real confined [`psychoscript::Runtime`] VM.
fn eval_psychoscript_on_control(
    source: &str,
    control_id: &str,
    control_value: &FormControlValue,
    current_state: &Map<String, Value>,
    budget: ExecutionBudget,
) -> Result<Value, FormRuntimeError> {
    let val_json = match control_value {
        FormControlValue::Bool(b) => json!(b),
        FormControlValue::Number(n) => json!(n),
        FormControlValue::Text(s) => json!(s),
        FormControlValue::Trigger => Value::Null,
    };
    let wrapped = wrap_psychoscript_module(
        source,
        "(__platinum_form && typeof __platinum_form.onControl === 'function') ? __platinum_form.onControl(__platinum_ctrl_id, __platinum_ctrl_val, __platinum_state) : null;",
    );
    let rt = psychoscript_runtime(budget);
    let opts = ProgramOptions::new().bindings([
        ("__platinum_ctrl_id", Data::from_json(&json!(control_id))),
        ("__platinum_ctrl_val", Data::from_json(&val_json)),
        (
            "__platinum_state",
            Data::from_json(&Value::Object(current_state.clone())),
        ),
    ]);
    let outcome = rt.execute_with(&wrapped, &opts);
    outcome
        .json()
        .map_err(|diag| map_psychoscript_diagnostic(&diag))
}

/// Parses and executes either a PsychoScript/JS `defineForm({...})` module in
/// the real confined [`psychoscript::Runtime`] VM or a pure JSON declarative
/// form specification while enforcing sandbox security & budgets.
fn parse_and_validate_authored_source(
    source: &str,
    runtime_kind: FormRuntimeKind,
    granted: &BTreeSet<ProgramCapability>,
    budget: ExecutionBudget,
) -> Result<LoadedAuthoredForm, FormRuntimeError> {
    let start = Instant::now();
    let compact: String = source
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    for forbidden in FORBIDDEN_SANDBOX_TOKENS {
        if source.contains(forbidden) || compact.contains(forbidden) {
            return Err(FormRuntimeError::SecurityViolation(
                (*forbidden).to_string(),
            ));
        }
    }
    if source.len() > budget.max_memory_bytes {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "source memory {} exceeds budget {}",
            source.len(),
            budget.max_memory_bytes
        )));
    }

    let loaded = match runtime_kind {
        FormRuntimeKind::DeclarativeInstrument => {
            let spec: AuthoredFormSpec = serde_json::from_str(source.trim())
                .map_err(|e| FormRuntimeError::SyntaxError(e.to_string()))?;
            LoadedAuthoredForm {
                spec,
                has_js_migrate: false,
                has_js_on_control: false,
            }
        }
        FormRuntimeKind::PsychoScriptJs => eval_psychoscript_form(source, budget)?,
        FormRuntimeKind::LuauLegacy => {
            return Err(FormRuntimeError::SyntaxError(
                "Luau legacy sources are preserved in catalog and require PsychoScript/JS migration to execute".into(),
            ));
        }
    };

    if loaded.spec.title.trim().is_empty() {
        return Err(FormRuntimeError::SyntaxError(
            "authored form must declare a non-empty `title`".into(),
        ));
    }
    if loaded.spec.simulated_steps > budget.max_steps {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "script steps {} > max_steps {}",
            loaded.spec.simulated_steps, budget.max_steps
        )));
    }
    if loaded.spec.simulated_memory_bytes > budget.max_memory_bytes {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "script memory {} > max_memory_bytes {}",
            loaded.spec.simulated_memory_bytes, budget.max_memory_bytes
        )));
    }
    for cap in &loaded.spec.declared_capabilities {
        if !granted.contains(cap) {
            return Err(FormRuntimeError::CapabilityDenied(*cap));
        }
    }
    if start.elapsed().as_millis() as u64 > budget.max_wall_ms.saturating_mul(4) {
        return Err(FormRuntimeError::BudgetExceeded(format!(
            "parse/init exceeded wall budget {} ms",
            budget.max_wall_ms
        )));
    }
    Ok(loaded)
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

        let loaded = match parse_and_validate_authored_source(
            &source,
            runtime_kind,
            &granted_capabilities,
            self.budget,
        ) {
            Ok(loaded) => loaded,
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

        // If the new PsychoScript/JS revision supplies a `migrate(prevState)` hook,
        // execute it inside the confined `psychoscript` VM BEFORE committing the
        // revision—so a failing/runaway migration leaves the prior active revision intact!
        let migrated_hot_state = match (prior_hot_state, loaded.has_js_migrate) {
            (Some(hot), true) if runtime_kind == FormRuntimeKind::PsychoScriptJs => {
                match eval_psychoscript_migrate(&source, &hot, self.budget) {
                    Ok(migrated) => Some(migrated),
                    Err(err) => {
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
                }
            }
            (other, _) => other,
        };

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

        let initial_state = loaded.spec.initial_state.clone();
        let mut instance = RunningFormInstance {
            program_id: program_id.clone(),
            revision: record.revision,
            runtime_id,
            runtime_kind,
            epoch: self.epoch,
            spec: loaded.spec,
            has_js_on_control: loaded.has_js_on_control,
            state: initial_state,
            granted_capabilities,
            bound_resources,
            frames_executed: 0,
            commands_emitted: 0,
            budget: self.budget,
            last_good_source: source,
        };
        if let Some(hot) = migrated_hot_state {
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
        let mut matched_action: Option<(String, bool)> = None;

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
                        requires_approval,
                        ..
                    },
                    FormControlValue::Trigger,
                ) if control_id == &envelope.control_id => {
                    matched_action = Some((operation.clone(), *requires_approval));
                }
                _ => {}
            }
        }

        if inst.has_js_on_control && inst.runtime_kind == FormRuntimeKind::PsychoScriptJs {
            let hook_result = eval_psychoscript_on_control(
                &inst.last_good_source,
                &envelope.control_id,
                &envelope.value,
                &inst.state,
                inst.budget,
            )?;
            if let Some(obj) = hook_result.as_object() {
                if let Some(patch) = obj.get("state") {
                    inst.load_hot_state(patch);
                } else if !obj.contains_key("notice") {
                    inst.load_hot_state(&hook_result);
                }
                if let Some(notice) = obj.get("notice").and_then(Value::as_str) {
                    let weight = obj
                        .get("weight")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.5)
                        .clamp(0.0, 1.0);
                    commands.push(HostCommand::FaceNotice {
                        notice: notice.to_string(),
                        weight,
                    });
                }
            }
        }

        if let Some((op_name, requires_approval)) = matched_action {
            if inst.commands_emitted >= inst.budget.max_host_commands {
                return Err(FormRuntimeError::BudgetExceeded(format!(
                    "host command budget {} exceeded",
                    inst.budget.max_host_commands
                )));
            }
            let note_body = inst
                .spec
                .body_field
                .as_deref()
                .and_then(|field| inst.state.get(field).and_then(Value::as_str))
                .or_else(|| {
                    inst.spec.controls.iter().find_map(|ctrl| match ctrl {
                        FormControlSpec::TextNote {
                            control_id, text, ..
                        } => inst
                            .state
                            .get(control_id)
                            .and_then(Value::as_str)
                            .or(Some(text.as_str())),
                        _ => None,
                    })
                })
                .unwrap_or("")
                .to_string();

            let wrap_owner_cmd = |req: AuthoredOperationRequest| {
                if requires_approval {
                    HostCommand::RequireApproval(req)
                } else {
                    HostCommand::InvokeOwner(req)
                }
            };

            match op_name.as_str() {
                "update_bound_object" => {
                    let Some(target_ref) = inst.bound_resources.first().cloned() else {
                        return Err(FormRuntimeError::UnboundResource(op_name));
                    };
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
                    commands.push(wrap_owner_cmd(
                        AuthoredOperationRequest::UpdateBoundObject {
                            request_id: next_req_id,
                            resource_ref: target_ref,
                            summary: format!("Updated via authored form {}", inst.spec.title),
                            body: note_body,
                            parameters: Value::Object(inst.state.clone()),
                        },
                    ));
                    if !requires_approval {
                        commands.push(HostCommand::FaceNotice {
                            notice: "authored.update_object".into(),
                            weight: 0.6,
                        });
                    }
                }
                "post_xanadu_finding" => {
                    let Some(target_ref) = inst.bound_resources.first().cloned() else {
                        return Err(FormRuntimeError::UnboundResource(op_name));
                    };
                    if !inst
                        .granted_capabilities
                        .contains(&ProgramCapability::PostXanaduFinding)
                    {
                        return Err(FormRuntimeError::CapabilityDenied(
                            ProgramCapability::PostXanaduFinding,
                        ));
                    }
                    inst.commands_emitted += 1;
                    commands.push(wrap_owner_cmd(
                        AuthoredOperationRequest::PostXanaduFinding {
                            request_id: next_req_id,
                            resource_ref: target_ref,
                            body: note_body,
                        },
                    ));
                }
                "request_responsibility" => {
                    let Some(target_ref) = inst.bound_resources.first().cloned() else {
                        return Err(FormRuntimeError::UnboundResource(op_name));
                    };
                    if !inst
                        .granted_capabilities
                        .contains(&ProgramCapability::RequestResponsibility)
                    {
                        return Err(FormRuntimeError::CapabilityDenied(
                            ProgramCapability::RequestResponsibility,
                        ));
                    }
                    inst.commands_emitted += 1;
                    commands.push(wrap_owner_cmd(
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

    /// Promote a previously gated [`HostCommand::RequireApproval`] request into an
    /// executable [`HostCommand::InvokeOwner`] command after explicit user approval,
    /// re-checking that `program_id` remains active, bound, and capability-authorized.
    pub fn approve_pending_operation(
        &self,
        program_id: &ProgramId,
        request: AuthoredOperationRequest,
    ) -> Result<HostCommand, FormRuntimeError> {
        let inst = self
            .active
            .get(program_id)
            .ok_or_else(|| FormRuntimeError::FormNotActive(program_id.clone()))?;
        let (required_cap, target_ref) = match &request {
            AuthoredOperationRequest::UpdateBoundObject { resource_ref, .. } => {
                (ProgramCapability::UpdateBoundObject, Some(resource_ref))
            }
            AuthoredOperationRequest::PostXanaduFinding { resource_ref, .. } => {
                (ProgramCapability::PostXanaduFinding, Some(resource_ref))
            }
            AuthoredOperationRequest::RequestResponsibility {
                subject_resource, ..
            } => (
                ProgramCapability::RequestResponsibility,
                Some(subject_resource),
            ),
            AuthoredOperationRequest::ObservePage { .. } => (ProgramCapability::ObservePage, None),
        };
        if !inst.granted_capabilities.contains(&required_cap) {
            return Err(FormRuntimeError::CapabilityDenied(required_cap));
        }
        if let Some(target) = target_ref
            && !inst.bound_resources.contains(target)
        {
            return Err(FormRuntimeError::UnboundResource(target.to_string()));
        }
        Ok(HostCommand::InvokeOwner(request))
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
        host.next_request_seq = u64::from(capture.seed).saturating_mul(1_000).max(1);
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
