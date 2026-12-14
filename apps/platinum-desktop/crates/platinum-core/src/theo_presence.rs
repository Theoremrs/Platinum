//! Renderer-neutral Theo continuing participant, programmable forms catalog,
//! expiring capability signals, quiet-presence anti-grind policy, and explicit
//! shared-object draft checkpoints (`TR-PTL-16`–`TR-PTL-20`, `TR-PTL-22`).
//!
//! Aligns with PR #28 (`apps/theo-rune`) while staying language- and
//! renderer-independent: preserves legacy `.luau` sources/revisions/replay
//! alongside PsychoScript/JS and declarative functional instruments.

use crate::identity::{
    AgentId, ObjectRevision, PresentationId, ProgramId, ProgramRevision, ProgramRuntimeId,
};
use crate::ids::{Epoch, ResourceRef};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum authored forms kept in one session catalog (`DOD-007`).
pub const MAX_AUTHORED_FORMS: usize = 64;
/// Maximum revisions retained per authored form (`DOD-007`).
pub const MAX_REVISIONS_PER_FORM: usize = 128;
/// Maximum byte length of a single authored form source (`DOD-007`).
pub const MAX_FORM_SOURCE_BYTES: usize = 256 * 1024;
/// Maximum namespaced capability signals in one session (`DOD-007`).
pub const MAX_SIGNALS: usize = 256;
/// Maximum passive participation records retained in memory (`DOD-007`).
pub const MAX_PARTICIPATION_RECORDS: usize = 256;

/// Supported authored form/behavior runtime kinds (`TR-PTL-17`).
///
/// Legacy `LuauLegacy` sources from PR #28 are preserved losslessly with
/// explicit compatibility metadata; new authoring targets `PsychoScriptJs`
/// or `DeclarativeInstrument`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormRuntimeKind {
    /// Sandboxed JS/PsychoScript-compatible runtime (aligned with upstream Rune `rune-psychoscript`).
    PsychoScriptJs,
    /// Legacy Luau source preserved from PR #28 (`rune-luau`); never silently overwritten.
    LuauLegacy,
    /// Pure structured declarative instrument specification.
    DeclarativeInstrument,
}

impl FormRuntimeKind {
    /// File extension used for exact source persistence on disk.
    #[must_use]
    pub const fn file_extension(self) -> &'static str {
        match self {
            Self::PsychoScriptJs => "js",
            Self::LuauLegacy => "luau",
            Self::DeclarativeInstrument => "json",
        }
    }
}

/// Explicit capability vocabulary granted to an authored form (`TR-PTL-05`).
///
/// Notice there is intentionally NO raw filesystem, shell, credential, or
/// unrestricted host-network capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramCapability {
    ReadBoundResource,
    UpdateBoundObject,
    PostXanaduFinding,
    RequestResponsibility,
    ObservePage,
    ReadSignal,
    InvokeAudio,
    InvokeCapture,
}

/// Aggregate execution limits enforced on every authored form (`TR-PTL-18`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionBudget {
    pub max_wall_ms: u64,
    pub max_steps: u64,
    pub max_memory_bytes: usize,
    pub max_frames: u64,
    pub max_host_commands: usize,
}

impl Default for ExecutionBudget {
    fn default() -> Self {
        Self {
            max_wall_ms: 50,
            max_steps: 50_000,
            max_memory_bytes: 32 * 1024 * 1024,
            max_frames: 1_000,
            max_host_commands: 64,
        }
    }
}

/// Control declared dynamically by an authored functional instrument—absent
/// from any compiled Rust form enum (`TR-PTL-16`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FormControlSpec {
    Toggle {
        control_id: String,
        label: String,
        value: bool,
    },
    Slider {
        control_id: String,
        label: String,
        min: f64,
        max: f64,
        step: f64,
        value: f64,
    },
    Select {
        control_id: String,
        label: String,
        options: Vec<String>,
        selected: String,
    },
    TextNote {
        control_id: String,
        label: String,
        text: String,
    },
    ActionButton {
        control_id: String,
        label: String,
        operation: String,
        requires_approval: bool,
    },
}

/// Typed control value sent from user UI manipulation back to the authored form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum FormControlValue {
    Bool(bool),
    Number(f64),
    Text(String),
    Trigger,
}

/// Live UI projection produced by an authored functional instrument.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstrumentProjection {
    pub program_id: ProgramId,
    pub revision: ProgramRevision,
    pub runtime_id: ProgramRuntimeId,
    pub epoch: Epoch,
    pub title: String,
    pub subtitle: String,
    pub controls: Vec<FormControlSpec>,
    pub bound_resources: Vec<ResourceRef>,
    pub hot_state: Value,
}

/// Lifecycle outcome recorded for each persisted authored revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RevisionOutcome {
    Active,
    Superseded,
    Rejected { reason: String },
    PreservedLegacy { migration_note: String },
}

/// Durable record of one exact authored revision (`revisions.json`, `TR-PTL-17`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormRevisionRecord {
    pub program_id: ProgramId,
    pub revision: ProgramRevision,
    pub runtime_kind: FormRuntimeKind,
    pub author: String,
    pub summary: String,
    #[serde(skip)]
    pub source: String,
    pub source_sha256: String,
    pub granted_capabilities: BTreeSet<ProgramCapability>,
    pub bound_resources: Vec<ResourceRef>,
    pub outcome: RevisionOutcome,
    pub recorded_at_ms: u64,
}

/// Errors returned by [`AuthoredFormCatalog`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormCatalogError {
    #[error("invalid form name `{0}`: must be lowercase ASCII letters, digits, `-` or `_`")]
    InvalidName(String),
    #[error("form source exceeds maximum size ({MAX_FORM_SOURCE_BYTES} bytes)")]
    SourceTooLarge,
    #[error("authored form catalog capacity exceeded ({MAX_AUTHORED_FORMS})")]
    CatalogFull,
    #[error("revisions capacity exceeded for `{0}` ({MAX_REVISIONS_PER_FORM})")]
    RevisionsFull(ProgramId),
    #[error("source SHA-256 mismatch for `{program_id}` revision {}", revision.value())]
    IntegrityMismatch {
        program_id: ProgramId,
        revision: ProgramRevision,
    },
    #[error("catalog persistence I/O error: {0}")]
    Io(String),
    #[error("catalog persistence JSON error: {0}")]
    Json(String),
}

/// Validate a safe authored form identifier (`wave`, `wave.v1`, `dependency-evidence-compare`).
/// Matches PR #28 `apps/theo-rune` naming while forbidding leading `.` or `..` traversal.
pub fn validate_form_name(name: &str) -> Result<ProgramId, FormCatalogError> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('.')
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
    {
        return Err(FormCatalogError::InvalidName(name.to_string()));
    }
    Ok(ProgramId::new(name))
}

/// Compute SHA-256 hex digest of an authored form's exact source.
#[must_use]
pub fn sha256_hex(source: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(source.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Durable versioned catalog of authored Theo forms and legacy Luau behaviors (`TR-PTL-17`).
///
/// Layout on disk mirrors PR #28 `apps/theo-rune/src/behavior/store.rs`:
/// ```text
/// <root>/
///   <program_id>/
///     1.luau | 1.js | 1.json
///     2.js
///     revisions.json
/// ```
#[derive(Debug, Clone, Default)]
pub struct AuthoredFormCatalog {
    root_dir: Option<PathBuf>,
    forms: BTreeMap<ProgramId, Vec<FormRevisionRecord>>,
}

/// Legacy PR #28 (`apps/theo-rune/src/behavior/mod.rs`) `revisions.json` status schema.
#[derive(Debug, Clone, Deserialize)]
enum LegacyPr28Status {
    Pending,
    Active,
    Superseded,
    Failed(String),
    Stopped,
}

/// Legacy PR #28 (`apps/theo-rune/src/behavior/mod.rs`) `revisions.json` record schema.
#[derive(Debug, Clone, Deserialize)]
struct LegacyPr28Revision {
    number: u32,
    by: String,
    runtime: String,
    status: LegacyPr28Status,
}

impl AuthoredFormCatalog {
    /// Create an in-memory catalog.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Open or initialize a disk-backed catalog, loading exact sources and revisions.
    ///
    /// Losslessly imports existing PR #28 `apps/theo-rune` `behaviors/<name>/revisions.json`
    /// + `<number>.luau` directories alongside newer PsychoScript/JS revisions (`TR-PTL-17`).
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self, FormCatalogError> {
        let root = root_dir.as_ref().to_path_buf();
        let mut catalog = Self {
            root_dir: Some(root.clone()),
            forms: BTreeMap::new(),
        };
        if !root.exists() {
            return Ok(catalog);
        }
        let entries = fs::read_dir(&root).map_err(|e| FormCatalogError::Io(e.to_string()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(program_id) = validate_form_name(name) else {
                continue;
            };
            let manifest_path = path.join("revisions.json");
            if !manifest_path.exists() {
                continue;
            }
            if catalog.forms.len() >= MAX_AUTHORED_FORMS {
                return Err(FormCatalogError::CatalogFull);
            }
            let manifest_meta =
                fs::metadata(&manifest_path).map_err(|e| FormCatalogError::Io(e.to_string()))?;
            if manifest_meta.len() > (MAX_FORM_SOURCE_BYTES * 4) as u64 {
                return Err(FormCatalogError::SourceTooLarge);
            }
            let raw = fs::read_to_string(&manifest_path)
                .map_err(|e| FormCatalogError::Io(e.to_string()))?;
            let revisions = match serde_json::from_str::<Vec<FormRevisionRecord>>(&raw) {
                Ok(mut native) => {
                    if native.len() > MAX_REVISIONS_PER_FORM {
                        return Err(FormCatalogError::RevisionsFull(program_id));
                    }
                    for rev in &mut native {
                        let src_path = path.join(format!(
                            "{}.{}",
                            rev.revision.value(),
                            rev.runtime_kind.file_extension()
                        ));
                        let meta = fs::metadata(&src_path).map_err(|e| {
                            FormCatalogError::Io(format!("{}: {e}", src_path.display()))
                        })?;
                        if meta.len() > MAX_FORM_SOURCE_BYTES as u64 {
                            return Err(FormCatalogError::SourceTooLarge);
                        }
                        rev.source = fs::read_to_string(&src_path).map_err(|e| {
                            FormCatalogError::Io(format!("{}: {e}", src_path.display()))
                        })?;
                        if rev.source.len() > MAX_FORM_SOURCE_BYTES {
                            return Err(FormCatalogError::SourceTooLarge);
                        }
                        if sha256_hex(&rev.source) != rev.source_sha256 {
                            return Err(FormCatalogError::IntegrityMismatch {
                                program_id,
                                revision: rev.revision,
                            });
                        }
                    }
                    native
                }
                Err(native_err) => {
                    let legacy: Vec<LegacyPr28Revision> = serde_json::from_str(&raw)
                        .map_err(|_| FormCatalogError::Json(native_err.to_string()))?;
                    if legacy.len() > MAX_REVISIONS_PER_FORM {
                        return Err(FormCatalogError::RevisionsFull(program_id));
                    }
                    let mut imported = Vec::with_capacity(legacy.len());
                    for item in legacy {
                        let src_path = path.join(format!("{}.luau", item.number));
                        let meta = fs::metadata(&src_path).map_err(|e| {
                            FormCatalogError::Io(format!("{}: {e}", src_path.display()))
                        })?;
                        if meta.len() > MAX_FORM_SOURCE_BYTES as u64 {
                            return Err(FormCatalogError::SourceTooLarge);
                        }
                        let source = fs::read_to_string(&src_path).map_err(|e| {
                            FormCatalogError::Io(format!("{}: {e}", src_path.display()))
                        })?;
                        if source.len() > MAX_FORM_SOURCE_BYTES {
                            return Err(FormCatalogError::SourceTooLarge);
                        }
                        let outcome = match item.status {
                            LegacyPr28Status::Failed(reason) => RevisionOutcome::Rejected {
                                reason: format!("PR #28 legacy Luau failed: {reason}"),
                            },
                            LegacyPr28Status::Pending
                            | LegacyPr28Status::Active
                            | LegacyPr28Status::Superseded
                            | LegacyPr28Status::Stopped => RevisionOutcome::PreservedLegacy {
                                migration_note: format!(
                                    "Imported losslessly from PR #28 ({}); migrate to PsychoScript/JS to execute live",
                                    item.runtime
                                ),
                            },
                        };
                        imported.push(FormRevisionRecord {
                            program_id: program_id.clone(),
                            revision: ProgramRevision(u64::from(item.number)),
                            runtime_kind: FormRuntimeKind::LuauLegacy,
                            author: item.by,
                            summary: format!("PR #28 legacy Luau ({})", item.runtime),
                            source_sha256: sha256_hex(&source),
                            source,
                            granted_capabilities: BTreeSet::new(),
                            bound_resources: Vec::new(),
                            outcome,
                            recorded_at_ms: 0,
                        });
                    }
                    imported
                }
            };
            catalog.forms.insert(program_id, revisions);
        }
        Ok(catalog)
    }

    /// Record a new authored revision. If `outcome` is `Active`, marks any prior
    /// active revision as `Superseded`; if `Rejected`, preserves the previous active
    /// revision untouched (`TR-PTL-18`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_revision(
        &mut self,
        program_id: ProgramId,
        runtime_kind: FormRuntimeKind,
        author: impl Into<String>,
        summary: impl Into<String>,
        source: impl Into<String>,
        granted_capabilities: BTreeSet<ProgramCapability>,
        bound_resources: Vec<ResourceRef>,
        outcome: RevisionOutcome,
        now_ms: u64,
    ) -> Result<FormRevisionRecord, FormCatalogError> {
        validate_form_name(program_id.as_str())?;
        let source = source.into();
        if source.len() > MAX_FORM_SOURCE_BYTES {
            return Err(FormCatalogError::SourceTooLarge);
        }
        if !self.forms.contains_key(&program_id) && self.forms.len() >= MAX_AUTHORED_FORMS {
            return Err(FormCatalogError::CatalogFull);
        }
        let history = self.forms.entry(program_id.clone()).or_default();
        if history.len() >= MAX_REVISIONS_PER_FORM {
            return Err(FormCatalogError::RevisionsFull(program_id));
        }

        // Never reuse deleted revision numbers: strictly monotonic over highest seen.
        let next_rev = history
            .iter()
            .map(|r| r.revision.value())
            .max()
            .unwrap_or(0)
            .saturating_add(1);

        if matches!(outcome, RevisionOutcome::Active) {
            for existing in history.iter_mut() {
                if matches!(existing.outcome, RevisionOutcome::Active) {
                    existing.outcome = RevisionOutcome::Superseded;
                }
            }
        }

        let record = FormRevisionRecord {
            program_id: program_id.clone(),
            revision: ProgramRevision(next_rev),
            runtime_kind,
            author: author.into(),
            summary: summary.into(),
            source_sha256: sha256_hex(&source),
            source,
            granted_capabilities,
            bound_resources,
            outcome,
            recorded_at_ms: now_ms,
        };
        history.push(record.clone());
        self.flush_program(&program_id)?;
        Ok(record)
    }

    /// Return the currently active revision for `program_id`, if any.
    #[must_use]
    pub fn active_revision(&self, program_id: &ProgramId) -> Option<&FormRevisionRecord> {
        self.forms.get(program_id).and_then(|revs| {
            revs.iter()
                .rev()
                .find(|r| matches!(r.outcome, RevisionOutcome::Active))
        })
    }

    /// Return full revision history (including preserved legacy Luau and rejected revisions).
    #[must_use]
    pub fn revisions(&self, program_id: &ProgramId) -> &[FormRevisionRecord] {
        self.forms.get(program_id).map_or(&[], Vec::as_slice)
    }

    /// List all known program IDs.
    #[must_use]
    pub fn program_ids(&self) -> Vec<ProgramId> {
        self.forms.keys().cloned().collect()
    }

    fn flush_program(&self, program_id: &ProgramId) -> Result<(), FormCatalogError> {
        let Some(root) = &self.root_dir else {
            return Ok(());
        };
        let Some(revisions) = self.forms.get(program_id) else {
            return Ok(());
        };
        let folder = root.join(program_id.as_str());
        fs::create_dir_all(&folder).map_err(|e| FormCatalogError::Io(e.to_string()))?;
        for rev in revisions {
            let src_path = folder.join(format!(
                "{}.{}",
                rev.revision.value(),
                rev.runtime_kind.file_extension()
            ));
            atomic_write(&src_path, rev.source.as_bytes())
                .map_err(|e| FormCatalogError::Io(e.to_string()))?;
        }
        let manifest_bytes = serde_json::to_vec_pretty(revisions)
            .map_err(|e| FormCatalogError::Json(e.to_string()))?;
        atomic_write(&folder.join("revisions.json"), &manifest_bytes)
            .map_err(|e| FormCatalogError::Io(e.to_string()))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Expiring Namespaced Capability Signals (reused from PR #28 design)
// ---------------------------------------------------------------------------

/// Exclusive writer identity for a registered capability signal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SignalOwner(pub String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignalError {
    #[error("signal `{0}` must be namespaced as `capability.measure`")]
    NotNamespaced(String),
    #[error("signal `{name}` is already owned by `{owner}`")]
    AlreadyOwned { name: String, owner: String },
    #[error("owner `{owner}` may not write signal `{name}`")]
    NotOwner { name: String, owner: String },
    #[error("signal registry capacity exceeded ({MAX_SIGNALS})")]
    CapacityExceeded,
    #[error("signal measurement and lifetime values must be finite numbers")]
    InvalidNumber,
}

#[derive(Debug, Clone)]
struct SignalEntry {
    owner: SignalOwner,
    lifetime_ms: f64,
    value: Option<(f64, f64)>,
}

/// Bounded registry of owner-exclusive, TTL-expiring capability signals.
#[derive(Debug, Clone, Default)]
pub struct SignalRegistry {
    entries: BTreeMap<String, SignalEntry>,
    last_observed_ms: Option<f64>,
}

fn is_valid_namespaced_signal(name: &str) -> bool {
    let mut parts = name.split('.');
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    };
    matches!((parts.next(), parts.next()), (Some(a), Some(b)) if valid_part(a) && valid_part(b))
        && parts.all(valid_part)
}

impl SignalRegistry {
    /// Evict signals whose latest measurement has expired as of `now_ms`.
    pub fn prune_expired(&mut self, now_ms: f64) -> usize {
        if !now_ms.is_finite() {
            return 0;
        }
        let before = self.entries.len();
        self.entries.retain(|_, entry| match entry.value {
            Some((_, at)) => now_ms < at || (now_ms - at) <= entry.lifetime_ms,
            None => true,
        });
        before.saturating_sub(self.entries.len())
    }

    /// Register a namespaced signal owned exclusively by `owner`.
    pub fn register(
        &mut self,
        name: &str,
        owner: &SignalOwner,
        lifetime_ms: f64,
    ) -> Result<(), SignalError> {
        if !lifetime_ms.is_finite() || lifetime_ms <= 0.0 {
            return Err(SignalError::InvalidNumber);
        }
        if !is_valid_namespaced_signal(name) {
            return Err(SignalError::NotNamespaced(name.to_string()));
        }
        if let Some(existing) = self.entries.get(name) {
            if &existing.owner != owner {
                return Err(SignalError::AlreadyOwned {
                    name: name.to_string(),
                    owner: existing.owner.0.clone(),
                });
            }
            return Ok(());
        }
        if self.entries.len() >= MAX_SIGNALS
            && let Some(now_ms) = self.last_observed_ms
        {
            self.prune_expired(now_ms);
        }
        if self.entries.len() >= MAX_SIGNALS {
            return Err(SignalError::CapacityExceeded);
        }
        self.entries.insert(
            name.to_string(),
            SignalEntry {
                owner: owner.clone(),
                lifetime_ms: lifetime_ms.max(1.0),
                value: None,
            },
        );
        Ok(())
    }

    /// Record a measurement at timestamp `now_ms`.
    pub fn set(
        &mut self,
        name: &str,
        owner: &SignalOwner,
        value: f64,
        now_ms: f64,
    ) -> Result<(), SignalError> {
        if !value.is_finite() || !now_ms.is_finite() {
            return Err(SignalError::InvalidNumber);
        }
        self.last_observed_ms = Some(
            self.last_observed_ms
                .map_or(now_ms, |prev| prev.max(now_ms)),
        );
        let Some(entry) = self.entries.get_mut(name) else {
            return Err(SignalError::NotOwner {
                name: name.to_string(),
                owner: owner.0.clone(),
            });
        };
        if &entry.owner != owner {
            return Err(SignalError::NotOwner {
                name: name.to_string(),
                owner: owner.0.clone(),
            });
        }
        entry.value = Some((value, now_ms));
        Ok(())
    }

    /// Read a fresh measurement, returning `None` once expired (`now_ms - at > lifetime_ms`).
    #[must_use]
    pub fn read(&self, name: &str, now_ms: f64) -> Option<f64> {
        if !now_ms.is_finite() {
            return None;
        }
        let entry = self.entries.get(name)?;
        let (value, at) = entry.value?;
        if now_ms >= at && (now_ms - at) <= entry.lifetime_ms {
            Some(value)
        } else {
            None
        }
    }

    /// Snapshot all currently fresh signals.
    #[must_use]
    pub fn snapshot_fresh(&self, now_ms: f64) -> BTreeMap<String, f64> {
        if !now_ms.is_finite() {
            return BTreeMap::new();
        }
        self.entries
            .iter()
            .filter_map(|(k, entry)| {
                let (v, at) = entry.value?;
                if now_ms >= at && (now_ms - at) <= entry.lifetime_ms {
                    Some((k.clone(), v))
                } else {
                    None
                }
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Quiet, Non-Grinding Participation & Anti-Grind Distinctions (`TR-PTL-22`)
// ---------------------------------------------------------------------------

/// Distinct participation records so passive observation never quietly turns
/// into unsolicited delegation or a background model call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParticipationRecord {
    /// Permissioned local/external observation recorded quietly (zero model call).
    PermissionedObservation {
        observation_id: String,
        source_label: String,
        summary: String,
        recorded_at_ms: u64,
    },
    /// Pattern inferred locally without taking autonomous action.
    InferredProcedure {
        procedure_id: String,
        description: String,
        requires_user_confirmation: bool,
    },
    /// Explicit, optional offer to delegate ongoing work (never auto-accepted).
    DelegationOffer {
        offer_id: String,
        prompt: String,
        accepted: bool,
    },
    /// Explicitly user-accepted ongoing canonical responsibility.
    AcceptedResponsibility {
        responsibility_id: String,
        agent_id: AgentId,
        summary: String,
    },
}

/// Posture of Theo's continuing presence—supports quiet/playful/accompanying
/// presence without requiring an active productivity task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresencePosture {
    Quiet,
    Accompanying,
    Exploratory,
    Playful,
    FocusedWork,
}

/// Local anti-grind controller ensuring observations stay quiet unless the
/// person explicitly asks for help or accepts a responsibility (`TR-PTL-22`).
#[derive(Debug, Clone)]
pub struct QuietPresenceController {
    pub posture: PresencePosture,
    pub model_calls_triggered: u64,
    pub unsolicited_interventions: u64,
    pub records: Vec<ParticipationRecord>,
}

impl Default for QuietPresenceController {
    fn default() -> Self {
        Self {
            posture: PresencePosture::Quiet,
            model_calls_triggered: 0,
            unsolicited_interventions: 0,
            records: Vec::new(),
        }
    }
}

impl QuietPresenceController {
    fn push_bounded_record(&mut self, record: ParticipationRecord) {
        if self.records.len() >= MAX_PARTICIPATION_RECORDS
            && let Some(evict_idx) = self
                .records
                .iter()
                .position(|r| !matches!(r, ParticipationRecord::AcceptedResponsibility { .. }))
        {
            self.records.remove(evict_idx);
        }
        self.records.push(record);
    }

    /// Record a permissioned observation quietly: NEVER increments model calls
    /// or unsolicited interventions.
    pub fn record_observation(
        &mut self,
        observation_id: impl Into<String>,
        source_label: impl Into<String>,
        summary: impl Into<String>,
        now_ms: u64,
    ) {
        self.push_bounded_record(ParticipationRecord::PermissionedObservation {
            observation_id: observation_id.into(),
            source_label: source_label.into(),
            summary: summary.into(),
            recorded_at_ms: now_ms,
        });
    }

    /// Record an inferred procedure without executing it.
    pub fn record_inferred_procedure(
        &mut self,
        procedure_id: impl Into<String>,
        description: impl Into<String>,
    ) {
        self.push_bounded_record(ParticipationRecord::InferredProcedure {
            procedure_id: procedure_id.into(),
            description: description.into(),
            requires_user_confirmation: true,
        });
    }

    /// Offer delegation without auto-accepting it.
    pub fn offer_delegation(&mut self, offer_id: impl Into<String>, prompt: impl Into<String>) {
        self.push_bounded_record(ParticipationRecord::DelegationOffer {
            offer_id: offer_id.into(),
            prompt: prompt.into(),
            accepted: false,
        });
    }

    /// Explicitly record a user-accepted canonical responsibility.
    pub fn accept_responsibility(
        &mut self,
        responsibility_id: impl Into<String>,
        agent_id: AgentId,
        summary: impl Into<String>,
    ) {
        self.push_bounded_record(ParticipationRecord::AcceptedResponsibility {
            responsibility_id: responsibility_id.into(),
            agent_id,
            summary: summary.into(),
        });
    }
}

// ---------------------------------------------------------------------------
// Explicit Unsaved Local Draft Checkpoints Across Shared Views (`TR-PTL-20`)
// ---------------------------------------------------------------------------

/// Unsaved local edit checkpoint bound to a canonical object & base revision.
///
/// Survives collapse/reopen/restart and requires explicit adoption or discard
/// if the canonical Theorem owner moved ahead concurrently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedDraftCheckpoint {
    pub resource_ref: ResourceRef,
    pub base_revision: ObjectRevision,
    pub presentation_id: PresentationId,
    pub unsaved_body: String,
    pub updated_at_ms: u64,
}

/// Resolution outcome when adopting an unsaved local draft against owner state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftAdoptionOutcome {
    /// Owner revision still matches `base_revision`; safe to publish cleanly.
    ReadyToPublish {
        resource_ref: ResourceRef,
        expected_revision: ObjectRevision,
        body: String,
    },
    /// Owner revision advanced; requires explicit user conflict resolution (never silent clobber).
    RevisionConflict {
        resource_ref: ResourceRef,
        base_revision: ObjectRevision,
        owner_revision: ObjectRevision,
        unsaved_body: String,
    },
}

impl SharedDraftCheckpoint {
    /// Evaluate whether this local checkpoint can adopt cleanly onto `current_owner_revision`.
    #[must_use]
    pub fn evaluate_adoption(
        &self,
        current_owner_revision: ObjectRevision,
    ) -> DraftAdoptionOutcome {
        if current_owner_revision == self.base_revision {
            DraftAdoptionOutcome::ReadyToPublish {
                resource_ref: self.resource_ref.clone(),
                expected_revision: self.base_revision,
                body: self.unsaved_body.clone(),
            }
        } else {
            DraftAdoptionOutcome::RevisionConflict {
                resource_ref: self.resource_ref.clone(),
                base_revision: self.base_revision,
                owner_revision: current_owner_revision,
                unsaved_body: self.unsaved_body.clone(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn catalog_preserves_legacy_luau_and_keeps_last_good_on_rejected_revision() {
        let dir = TempDir::new().expect("tempdir");
        let mut catalog = AuthoredFormCatalog::open(dir.path()).expect("open");
        let prog = ProgramId::new("dependency-compare");

        // Preserve a legacy PR #28 Luau revision losslessly.
        catalog
            .record_revision(
                prog.clone(),
                FormRuntimeKind::LuauLegacy,
                "travis",
                "Original Luau behavior",
                "local theo = require('@theo/host')\n",
                BTreeSet::from([ProgramCapability::ReadSignal]),
                vec![],
                RevisionOutcome::PreservedLegacy {
                    migration_note: "Retained from PR #28 during PsychoScript/JS upgrade".into(),
                },
                100,
            )
            .expect("luau rev");

        // Record an active PsychoScript/JS revision.
        let r2 = catalog
            .record_revision(
                prog.clone(),
                FormRuntimeKind::PsychoScriptJs,
                "theo",
                "Interactive comparison instrument v1",
                "export const title = 'Compare';",
                BTreeSet::from([ProgramCapability::ReadBoundResource]),
                vec![ResourceRef::new("object:dep-1")],
                RevisionOutcome::Active,
                200,
            )
            .expect("js active");
        assert_eq!(r2.revision, ProgramRevision(2));

        // Record a malformed/rejected revision -> last-good (rev 2) MUST stay Active!
        let r3 = catalog
            .record_revision(
                prog.clone(),
                FormRuntimeKind::PsychoScriptJs,
                "theo",
                "Broken revision",
                "{{{ invalid",
                BTreeSet::new(),
                vec![],
                RevisionOutcome::Rejected {
                    reason: "syntax error".into(),
                },
                300,
            )
            .expect("rejected recorded");
        assert_eq!(r3.revision, ProgramRevision(3));

        // Reload from disk and verify exact lossless persistence.
        let reloaded = AuthoredFormCatalog::open(dir.path()).expect("reopen");
        let active = reloaded.active_revision(&prog).expect("active rev");
        assert_eq!(active.revision, ProgramRevision(2));
        assert_eq!(reloaded.revisions(&prog).len(), 3);
        assert_eq!(
            reloaded.revisions(&prog)[0].runtime_kind,
            FormRuntimeKind::LuauLegacy
        );
        assert!(reloaded.revisions(&prog)[0].source.contains("@theo/host"));
    }

    #[test]
    fn signal_registry_enforces_ownership_and_expiration() {
        let mut reg = SignalRegistry::default();
        let audio = SignalOwner("audio".into());
        let rogue = SignalOwner("other".into());
        reg.register("audio.level", &audio, 500.0).expect("reg");
        assert!(matches!(
            reg.register("audio.level", &rogue, 500.0),
            Err(SignalError::AlreadyOwned { .. })
        ));
        assert!(matches!(
            reg.set("audio.level", &rogue, 0.9, 100.0),
            Err(SignalError::NotOwner { .. })
        ));
        reg.set("audio.level", &audio, 0.75, 100.0).expect("set");
        assert_eq!(reg.read("audio.level", 550.0), Some(0.75));
        assert_eq!(reg.read("audio.level", 601.0), None);
    }

    #[test]
    fn quiet_presence_never_triggers_model_calls_on_observations() {
        let mut quiet = QuietPresenceController::default();
        quiet.record_observation("obs-1", "Ladybird", "User opened dependency changelog", 10);
        quiet.record_observation("obs-2", "Editor", "User scrolled to breaking changes", 20);
        quiet.record_inferred_procedure("proc-1", "Compare release notes against Cargo.toml");
        quiet.offer_delegation("offer-1", "Want me to watch this dependency for updates?");

        assert_eq!(quiet.posture, PresencePosture::Quiet);
        assert_eq!(quiet.model_calls_triggered, 0);
        assert_eq!(quiet.unsolicited_interventions, 0);
        assert_eq!(quiet.records.len(), 4);
    }

    #[test]
    fn catalog_open_verifies_sha256_integrity_and_size_bounds() {
        let dir = TempDir::new().expect("tempdir");
        let prog = ProgramId::new("integrity-check");
        {
            let mut catalog = AuthoredFormCatalog::open(dir.path()).expect("open");
            catalog
                .record_revision(
                    prog.clone(),
                    FormRuntimeKind::PsychoScriptJs,
                    "theo",
                    "v1",
                    "export const ok = true;",
                    BTreeSet::new(),
                    vec![],
                    RevisionOutcome::Active,
                    100,
                )
                .expect("record");
        }

        let src_file = dir.path().join(prog.as_str()).join("1.js");
        fs::write(&src_file, "export const ok = false; // tampered").expect("tamper");
        assert!(
            AuthoredFormCatalog::open(dir.path()).is_err(),
            "tampered source with mismatched sha256 must fail on open"
        );

        let oversized = "x".repeat(MAX_FORM_SOURCE_BYTES + 16);
        fs::write(&src_file, &oversized).expect("write oversized");
        assert!(
            matches!(
                AuthoredFormCatalog::open(dir.path()),
                Err(FormCatalogError::SourceTooLarge)
            ),
            "oversized source on disk must fail with SourceTooLarge"
        );
    }

    #[test]
    fn signal_registry_rejects_non_finite_numbers_and_reclaims_expired_slots() {
        let mut reg = SignalRegistry::default();
        let owner = SignalOwner("sensor".into());
        assert!(reg.register("sensor.bad", &owner, f64::NAN).is_err());
        assert!(reg.register("sensor.bad", &owner, f64::INFINITY).is_err());

        for idx in 0..MAX_SIGNALS {
            let name = format!("sensor.sig-{idx}");
            reg.register(&name, &owner, 50.0).expect("reg");
            reg.set(&name, &owner, 1.0, 10.0).expect("set");
        }
        assert!(reg.set("sensor.sig-0", &owner, f64::NAN, 20.0).is_err());
        assert!(reg.set("sensor.sig-0", &owner, 1.0, f64::INFINITY).is_err());

        // Advance observed clock past 10.0 + 50.0 so prior entries are expired.
        reg.set("sensor.sig-0", &owner, 2.0, 200.0)
            .expect("advance clock");
        reg.register("sensor.reclaimed", &owner, 50.0)
            .expect("expired signal slots must be reclaimed instead of wedging registry");
    }

    #[test]
    fn quiet_presence_controller_bounds_passive_observations_while_preserving_accepted_responsibilities()
     {
        let mut quiet = QuietPresenceController::default();
        quiet.accept_responsibility(
            "resp-keep",
            AgentId::new("theo"),
            "Monitor security advisories",
        );
        for idx in 0..400 {
            quiet.record_observation(format!("obs-{idx}"), "Ladybird", "Passive scroll", idx);
        }
        assert!(
            quiet.records.len() <= 256,
            "passive observation log must stay bounded, got {}",
            quiet.records.len()
        );
        assert!(
            quiet.records.iter().any(|r| matches!(
                r,
                ParticipationRecord::AcceptedResponsibility { responsibility_id, .. }
                    if responsibility_id == "resp-keep"
            )),
            "accepted responsibilities must never be silently evicted"
        );
    }
}
