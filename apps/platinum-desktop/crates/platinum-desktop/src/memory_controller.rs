//! Memory, sources, review, archive and paired computers on [`DesktopController`].
//!
//! Every call to an owner goes through [`DesktopController::run_memory`]: it runs off
//! the UI thread, a failure keeps the action so it can be retried, and nothing is
//! read or written while an Incognito session is open.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc::{TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use gpui_kit::Context;
use platinum_core::ids::{EnvironmentId, ProjectId, ScopedThreadKey};
use platinum_core::onboarding::{IntakeStartingChoice, ProcessingMode};
use platinum_core::operations::OperationJournal;
use platinum_core::sources::{
    ActionableSourceError, CoverageGap, CoverageInterval, RemovalProgress, SourceConnectionSummary,
    SourceStatus, SourcesState, StageCounts,
};
use platinum_theorem::memory::NEEDS_PERSON;
use platinum_theorem::memory::*;
use platinum_theorem::memory::{ArchiveManifest, ErasureView};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::controller::{ActiveSurface, DesktopController};
use crate::counted;
use crate::local_node::{LocalNodeView, NodeState, StoppedNode};
use crate::recognition::Standing;

/// The adapter that reads export files the person uploads.
pub const CHAT_EXPORT: &str = "chat-export";

/// Said after connecting, until the first import ends.
const REMOVAL_CHECKS: u32 = 3;
const IMPORT_RUNNING: &str = "Connected. The import is running.";

/// How often a running import, a removal and a paired computer are asked again.
const RUN_POLL: Duration = Duration::from_millis(500);
/// The longest wait between two previews sent to an owner that is still starting.
const STORE_WAIT_MAX: u64 = 10;
const NODE_HEARTBEAT: Duration = Duration::from_secs(20);

/// Something the person (or the screen on their behalf) asked of an owner. It is
/// plain data so that Retry and Confirm run exactly what was asked.
#[derive(Debug, Clone, PartialEq)]
pub enum MemoryAction {
    LoadSources,
    LoadAdapters,
    LoadReviews,
    LoadSettings,
    SaveModels {
        disabled: bool,
    },
    CheckNode,
    StopNode,
    StartNode,
    ListSourcePairings {
        target: SourcePairingTarget,
    },
    IssueSourcePairing {
        target: SourcePairingTarget,
        origin: String,
    },
    RevokeSourcePairing {
        target: SourcePairingTarget,
        id: String,
    },
    Preview,
    /// Ask how far the owner's reading has got.
    PollPreview,
    CancelPreview {
        preview_id: String,
    },
    Connect,
    /// Connect although not everything has been checked, as the person accepted.
    ConnectUnchecked,
    Sync {
        source: String,
    },
    ObserveRun {
        source: String,
        run_id: String,
    },
    Control {
        source: String,
        command: SourceCommand,
    },
    CheckRemoval {
        source: String,
    },
    Decide(Decision),
    Explain {
        issue_key: String,
    },
    /// Why one item of a source's last run ended up where it did.
    WhyItem {
        explain_id: String,
    },
    PreviewFork {
        issue_key: String,
    },
    CreateFork {
        issue_key: String,
    },
    CompareFork {
        fork_id: String,
    },
    DiscardFork,
    ApplyFromFork {
        issue_keys: Vec<String>,
    },
    /// Take up the comparison this profile was in when the app last closed.
    ReopenFork {
        fork_id: String,
    },
    Discover {
        question: String,
    },
    Export {
        path: PathBuf,
        passphrase: Option<String>,
    },
    PreviewRestore {
        path: PathBuf,
        passphrase: Option<String>,
    },
    Restore,
}

impl MemoryAction {
    /// What the person was doing, for a failure message.
    pub const fn what(&self) -> &'static str {
        match self {
            Self::LoadSources => "Couldn't read your sources",
            Self::LoadAdapters => "Couldn't read which tools can be imported",
            Self::LoadReviews => "Couldn't read the questions waiting for you",
            Self::LoadSettings => "Couldn't read your memory settings",
            Self::SaveModels { .. } => "Couldn't change the model setting",
            Self::CheckNode => "Couldn't check this computer's node",
            Self::StopNode => "Couldn't stop the node",
            Self::StartNode => "Couldn't start the node",
            Self::ListSourcePairings { .. } => "Couldn't read the browser pairings",
            Self::IssueSourcePairing { .. } => "Couldn't create a Sources pairing code",
            Self::RevokeSourcePairing { .. } => "Couldn't disconnect the browser",
            Self::Preview => "Couldn't preview the import",
            Self::PollPreview => "Couldn't check how far the reading has got",
            Self::CancelPreview { .. } => "Couldn't stop the reading",
            Self::Connect | Self::ConnectUnchecked => "Couldn't connect the source",
            Self::Sync { .. } => "Couldn't sync the source",
            Self::ObserveRun { .. } => "Couldn't read the import's progress",
            Self::Control { .. } => "Couldn't change the source",
            Self::CheckRemoval { .. } => "Couldn't read the removal's progress",
            Self::Decide(_) => "Couldn't save your answer",
            Self::Explain { .. } | Self::WhyItem { .. } => "Couldn't read why",
            Self::PreviewFork { .. } | Self::CreateFork { .. } => "Couldn't start the comparison",
            Self::CompareFork { .. } => "Couldn't compare",
            Self::DiscardFork => "Couldn't discard the comparison",
            Self::ReopenFork { .. } => "Couldn\'t reopen the comparison",
            Self::ApplyFromFork { .. } => "Couldn't keep that change",
            Self::Discover { .. } => "Couldn't ask about your history",
            Self::Export { .. } => "Couldn't export your memory",
            Self::PreviewRestore { .. } => "Couldn't read that archive",
            Self::Restore => "Couldn't restore the archive",
        }
    }

    fn pairing_target(&self) -> Option<&SourcePairingTarget> {
        match self {
            Self::ListSourcePairings { target }
            | Self::IssueSourcePairing { target, .. }
            | Self::RevokeSourcePairing { target, .. } => Some(target),
            _ => None,
        }
    }

    fn busy_key(&self) -> String {
        match self.pairing_target() {
            Some(target) => format!("source-pairing:{target:?}"),
            None => format!("{self:?}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceCommand {
    Pause,
    Resume,
    Disconnect { keep_history: bool },
    StopUsing,
    Remove,
}

impl SourceCommand {
    const fn wire(&self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Disconnect { .. } => "disconnect",
            Self::StopUsing => "stop_using",
            Self::Remove => "remove_imported_data",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub issue_key: String,
    pub action: String,
    pub expected_revision: u64,
    pub new_value: Option<Value>,
    pub effective_from: Option<String>,
    /// The other fields a waiting request asks to be sent when agreed to.
    pub asked: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryFailure {
    pub message: String,
    /// Absent when trying again cannot help.
    pub retry: Option<MemoryAction>,
}

/// A destructive step waiting for the person's yes.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirmation {
    pub title: String,
    pub detail: String,
    /// The button label and what it does; a removal offers two.
    pub choices: Vec<(String, MemoryAction)>,
    /// The source it concerns, whose row shows it.
    pub about: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ChosenAdapter {
    pub roots: Vec<PathBuf>,
    pub preview: Option<SourcePreviewResponse>,
    pub excluded: BTreeSet<String>,
    pub keep_up_to_date: bool,
}

/// Choosing what to bring in: nothing is read until Preview, nothing is stored until Connect.
/// The export files already sent to the owner during one setup, by path.
pub type Uploads = Arc<Mutex<BTreeMap<PathBuf, String>>>;

#[derive(Debug, Clone)]
pub struct SourceSetup {
    pub preset: IntakeStartingChoice,
    pub environment: EnvironmentId,
    pub chosen: BTreeMap<String, ChosenAdapter>,
    pub allow_remote_model: bool,
    pub uploads: Uploads,
    /// The person agreed to connect before everything had been checked.
    pub accept_unchecked: bool,
    /// Times a preview has been put off while the owner was still starting.
    pub store_waits: u32,
}

#[derive(Debug, Clone)]
pub struct RunView {
    pub run_id: String,
    pub completed: bool,
    pub events: Vec<RunEventItem>,
    cursor: u64,
}

#[derive(Debug, Clone)]
pub struct ActiveFork {
    pub fork_id: String,
    pub(crate) environment: EnvironmentId,
    pub(crate) session: uuid::Uuid,
    pub label: String,
    pub base_graph_version: u64,
    pub isolation_mode: String,
    pub comparison: Option<ForkCompareResponse>,
    /// Records that changed since the comparison began, by issue.
    pub conflicts: BTreeMap<String, String>,
    /// What the owner holds now, outside the comparison, by issue.
    pub now: BTreeMap<String, String>,
    /// The changes the person ticked to keep.
    pub selected: BTreeSet<String>,
    /// The changes already written.
    pub kept: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct StagedRestore {
    pub file_name: String,
    pub preview: ArchivePreviewResponse,
}

#[derive(Debug, Clone, Default)]
pub struct ArchiveState {
    pub summary: Option<String>,
    pub staged: Option<StagedRestore>,
    /// Advances whenever the chosen file or passphrase changes, so a late preview is dropped.
    selection: u64,
}

/// The local connection and uninterrupted selection that own a pairing action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePairingTarget {
    environment: EnvironmentId,
    generation: u64,
}

#[derive(Debug)]
struct PendingSourcePairingCode {
    id: uuid::Uuid,
    address: String,
    value: SourcePairingCode,
    expires_at: Instant,
}

#[derive(Debug, Default)]
struct SourcePairingState {
    generation: u64,
    // Sign-out keeps the environment in the workspace catalog. Its old client
    // must stay unavailable here until the environment connects successfully.
    signed_out: BTreeSet<EnvironmentId>,
    pairings: Vec<SourcePairing>,
    code: Option<PendingSourcePairingCode>,
}

#[derive(Debug, Default)]
pub struct MemoryState {
    pub sources: SourcesState,
    /// Which owner holds each listed source.
    source_environment: BTreeMap<String, EnvironmentId>,
    journal: OperationJournal,
    busy: BTreeSet<String>,
    /// Which wait for a starting owner is current; an older one does nothing.
    store_wait: u64,
    /// Advances when what is shown stops belonging to the person looking at it.
    generation: u64,
    pub failure: Option<MemoryFailure>,
    pub notice: Option<String>,
    pub confirmation: Option<Confirmation>,
    pub adapters: Option<AdaptersResponse>,
    pub setup: Option<SourceSetup>,
    pub runs: BTreeMap<String, RunView>,
    pub reviews: Vec<ReviewQueueItem>,
    /// This computer's node, once it has been asked.
    pub node: Option<LocalNodeView>,
    pairing: SourcePairingState,
    /// "Review assumptions" narrows the questions to one source.
    pub review_source: Option<String>,
    /// The person's value and the record's, for an answer that met a change.
    pub review_conflicts: BTreeMap<String, String>,
    /// Failed checks in a row on each source's removal.
    removal_misses: BTreeMap<String, u32>,
    /// The source whose row is open, showing what its last run did.
    pub opened_source: Option<String>,
    /// Why an item ended up where it did, for those asked about.
    pub item_reasons: BTreeMap<String, BeliefAssessmentView>,
    pub explanation: Option<BeliefAssessmentView>,
    pub discovery: Option<(String, DiscoveryQueryResponse)>,
    pub fork: Option<ActiveFork>,
    pub archive: ArchiveState,
    pub settings: Option<MemorySettings>,
    heartbeat: bool,
}

impl MemoryState {
    pub fn open(journal: OperationJournal) -> Self {
        Self {
            journal,
            ..Self::default()
        }
    }

    pub fn is_busy(&self, action: &MemoryAction) -> bool {
        self.busy.contains(&action.busy_key())
    }

    pub(crate) fn forget_source_pairing(&mut self) {
        self.pairing.generation += 1;
        self.pairing.pairings.clear();
        self.pairing.code = None;
        if self
            .failure
            .as_ref()
            .and_then(|failure| failure.retry.as_ref())
            .and_then(MemoryAction::pairing_target)
            .is_some()
        {
            self.failure = None;
        }
    }

    pub(crate) fn source_pairing_signed_out(&mut self, environment: &EnvironmentId) {
        self.pairing.signed_out.insert(environment.clone());
    }

    pub(crate) fn source_pairing_connected(&mut self, environment: &EnvironmentId) {
        self.pairing.signed_out.remove(environment);
    }

    /// Drop everything derived from what an owner said; it is asked again when needed.
    pub fn forget_derived(&mut self) {
        self.generation += 1;
        self.forget_source_pairing();
        self.busy.clear();
        self.explanation = None;
        self.discovery = None;
        self.fork = None;
        self.reviews.clear();
        self.review_conflicts.clear();
        self.removal_misses.clear();
        self.opened_source = None;
        self.item_reasons.clear();
        self.confirmation = None;
        self.failure = None;
        self.setup = None;
        self.archive.staged = None;
    }
}

fn preview_requests(setup: &SourceSetup, mode: ProcessingMode) -> Vec<SourcePreviewRequest> {
    setup
        .chosen
        .iter()
        .map(|(adapter, chosen)| SourcePreviewRequest {
            adapter: adapter.clone(),
            preset: setup.preset.wire_name().to_string(),
            account_ref: None,
            device_ref: None,
            partitions: None,
            since: None,
            until: None,
            processing_mode: mode.wire_name().to_string(),
            allow_remote_model: Some(setup.allow_remote_model),
            roots: chosen
                .roots
                .iter()
                .filter(|_| adapter != CHAT_EXPORT)
                .map(|root| root.display().to_string())
                .collect(),
            upload_ids: Vec::new(),
        })
        .collect()
}

/// Ask for each preview, uploading the export files its own preview reads.
async fn run_previews(
    client: TheoremMemoryClient,
    requests: Vec<SourcePreviewRequest>,
    project: Option<ProjectId>,
    files: Vec<PathBuf>,
    uploads: Uploads,
) -> Result<Vec<SourcePreviewResponse>, MemoryClientError> {
    let mut previews = Vec::new();
    for mut request in requests {
        if request.adapter == CHAT_EXPORT {
            let project = project.as_ref().map_or("", |p| p.as_str());
            for file in &files {
                let sent = uploads
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(file)
                    .cloned();
                let id = match sent {
                    Some(id) => id,
                    None => {
                        let bytes = read_chosen(file).await?;
                        let name = file_name(file);
                        let id = client.upload_export(project, &name, bytes).await?;
                        uploads
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(file.clone(), id.clone());
                        id
                    }
                };
                request.upload_ids.push(id);
            }
        }
        previews.push(client.preview_source(&request).await?);
    }
    Ok(previews)
}

fn not_started<T>(answer: &Result<T, MemoryClientError>) -> bool {
    matches!(
        answer,
        Err(MemoryClientError::Problem { code, .. }) if code == "memory_store_unavailable"
    )
}

fn restored_words(restored: &ArchiveRestoreResponse) -> String {
    let applied = restored.answers_applied.unwrap_or_default();
    let history = restored.answers_history_only.unwrap_or_default();
    let answers = match (applied, history) {
        (0, 0) => String::new(),
        (0, kept) => format!(" Kept {} as history.", counted(kept, "earlier answer")),
        (applied, 0) => format!(" Applied {}.", counted(applied, "earlier answer")),
        (applied, kept) => format!(
            " Applied {}; kept {kept} as history.",
            counted(applied, "earlier answer")
        ),
    };
    let kept: Vec<String> = [
        (restored.skipped_newer_local, "newer edit"),
        (restored.preserved_deletions, "deletion"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, noun)| counted(count, noun))
    .collect();
    let kept = if kept.is_empty() {
        String::new()
    } else {
        format!(" Kept {}.", kept.join(" and "))
    };
    format!(
        "Restored {}.{kept}{answers} No permissions were restored.",
        counted(restored.restored_revisions, "item")
    )
}

fn stopped(action: &MemoryAction) -> MemoryFailure {
    MemoryFailure {
        message: format!("{}. The request stopped unexpectedly.", action.what()),
        retry: Some(action.clone()),
    }
}

impl ActiveFork {
    /// The conclusions that came out differently, which are the ones to keep.
    pub fn changes(&self) -> impl Iterator<Item = &BeliefAssessmentView> {
        self.comparison.iter().flat_map(|comparison| {
            comparison
                .changed_scope_or_strength
                .iter()
                .chain(&comparison.newly_appeared)
        })
    }

    /// Record what an apply wrote and what it refused, and say so.
    fn take_applied(&mut self, asked: Vec<String>, applied: ForkApplyResponse) -> String {
        for issue in &asked {
            self.selected.remove(issue);
            if !applied.conflicts.contains(issue) {
                self.kept.insert(issue.clone());
                self.conflicts.remove(issue);
            }
        }
        for issue in &applied.conflicts {
            let now = match applied.current_values.get(issue) {
                Some(Value::Null) => "nothing".to_string(),
                Some(value) => value.as_str().map_or_else(|| value.to_string(), Into::into),
                None => "something else".to_string(),
            };
            self.conflicts.insert(issue.clone(), now);
        }
        let kept = asked.len() - applied.conflicts.len().min(asked.len());
        match applied.conflicts.len() {
            0 => format!("Kept {}.", counted(kept, "change")),
            refused => format!(
                "Kept {}. Not kept: {}, changed since the comparison began.",
                counted(kept, "change"),
                counted(refused, "change")
            ),
        }
    }
}

impl ChosenAdapter {
    /// Take a later view of the preview. What it newly flags is left out, and
    /// what the person has ticked or unticked since stays as they left it.
    fn read_further(&mut self, preview: Option<SourcePreviewResponse>) {
        if let Some(preview) = &preview {
            let known: BTreeSet<&str> = self
                .preview
                .iter()
                .flat_map(|before| &before.mixed_content_warnings)
                .map(|warning| warning.item_ref.as_str())
                .collect();
            let new: Vec<String> = preview
                .mixed_content_warnings
                .iter()
                .filter(|warning| {
                    warning.suggested_exclusion && !known.contains(warning.item_ref.as_str())
                })
                .map(|warning| warning.item_ref.clone())
                .collect();
            self.excluded.extend(new);
        }
        self.preview = preview;
    }
}

impl SourceSetup {
    /// The previews the owner is still reading, with their adapters.
    pub fn unread(&self) -> Vec<(String, String)> {
        self.chosen
            .iter()
            .filter_map(|(adapter, chosen)| {
                let preview = chosen.preview.as_ref()?;
                let reading = preview.reading.as_ref()?;
                (!reading.done && !reading.stopped)
                    .then(|| (adapter.clone(), preview.preview_id.clone()))
            })
            .collect()
    }

    /// How much is unchecked, if anything chosen has not been read to its end.
    pub fn unchecked(&self) -> Option<String> {
        let (read, total) = self
            .chosen
            .values()
            .filter_map(|chosen| chosen.preview.as_ref()?.reading.as_ref())
            .filter(|reading| !reading.done)
            .fold((0, 0), |(read, total), reading| {
                (read + reading.files_read, total + reading.files_total)
            });
        (total > 0).then(|| format!("{read} of {total} files have been checked."))
    }
}

/// A typed answer as the same kind of value the belief already holds, so an edit
/// never turns a number or a yes-or-no into text.
pub fn value_like(current: &Value, text: &str) -> Result<Value, &'static str> {
    match current {
        Value::Number(_) => serde_json::from_str::<serde_json::Number>(text)
            .map(Value::Number)
            .map_err(|_| "This answer needs to be a number."),
        Value::Bool(_) => match text.to_ascii_lowercase().as_str() {
            "yes" | "true" => Ok(Value::Bool(true)),
            "no" | "false" => Ok(Value::Bool(false)),
            _ => Err("Answer yes or no."),
        },
        Value::Array(_) | Value::Object(_) => serde_json::from_str(text)
            .ok()
            .filter(|new: &Value| std::mem::discriminant(new) == std::mem::discriminant(current))
            .ok_or("Write the answer in the same form as the current one."),
        Value::String(_) | Value::Null => Ok(Value::String(text.to_string())),
    }
}

/// Where a source is read and kept, given which computer the node runs on.
pub fn processing_mode_for(
    this_computer: bool,
    remote_model: bool,
) -> Result<ProcessingMode, &'static str> {
    match (this_computer, remote_model) {
        (true, false) => Ok(ProcessingMode::LocalOnly),
        (true, true) => Ok(ProcessingMode::HostedOptIn),
        (false, _) => Err("That server is not on your computer, so it can't read files from it."),
    }
}

/// An owner's refusal in words a person can act on.
fn plain_failure(action: &MemoryAction, err: &MemoryClientError) -> MemoryFailure {
    let what = action.what();
    let mut retry = Some(action.clone());
    let why = match err {
        MemoryClientError::Transport(_) => {
            "Theorem could not be reached. Check that it is running, then retry.".to_string()
        }
        MemoryClientError::Unauthorized { .. } => {
            retry = None;
            "This account is no longer signed in or allowed to do that.".to_string()
        }
        MemoryClientError::OperationIdConflict { .. } => {
            "Theorem already holds a different request under this one. Retry to send it afresh."
                .to_string()
        }
        MemoryClientError::Decode(_) => {
            "Theorem answered in a way this version of Platinum can't read.".to_string()
        }
        MemoryClientError::Problem {
            status,
            code,
            detail,
        } => match code.as_str() {
            "revision_conflict" | "belief_revision_conflict" => {
                retry = None;
                "It changed since you saw it. Look at what it says now, then answer again."
                    .to_string()
            }
            "grant_revision_mismatch" => {
                retry = None;
                "The source changed since you saw it. Refresh, then try again.".to_string()
            }
            "memory_store_unavailable" => {
                "Theorem is not ready yet. Wait a moment, then retry.".to_string()
            }
            "preview_not_found_or_expired" => {
                retry = Some(MemoryAction::Preview);
                "The preview expired. Preview again.".to_string()
            }
            "export_expired" => "That export is no longer available. Make it again.".to_string(),
            "already_declined" => {
                retry = None;
                "You already said no to this.".to_string()
            }
            NEEDS_PERSON => {
                retry = None;
                detail.clone()
            }
            "archive_staging_not_found" => {
                retry = None;
                "Choose the file again.".to_string()
            }
            "archive_too_large" => {
                retry = None;
                "The archive is larger than this server accepts.".to_string()
            }
            "archive_decryption_failed" => "The passphrase does not open this archive.".to_string(),
            "local_only_remote_forbidden" => {
                retry = None;
                "A source kept on this computer can't be given to a remote model or stored on a \
                 server."
                    .to_string()
            }
            "fork_expired" => {
                retry = None;
                "The comparison expired. Start it again.".to_string()
            }
            _ if *status == 404 && matches!(action, MemoryAction::LoadAdapters) => {
                retry = None;
                "This Theorem server does not support imports yet.".to_string()
            }
            _ => detail.clone(),
        },
    };
    MemoryFailure {
        message: format!("{what}. {why}"),
        retry,
    }
}

/// Whether the owner has decided about an operation, so it must not be replayed.
fn is_answered(err: &MemoryClientError) -> bool {
    !matches!(
        err,
        MemoryClientError::Transport(_)
            | MemoryClientError::Decode(_)
            | MemoryClientError::Problem {
                status: 500..=599,
                ..
            }
    )
}

impl DesktopController {
    /// Do what was asked. Returns at once; the screen follows the state.
    pub fn run_memory(&mut self, action: MemoryAction, cx: &mut Context<Self>) {
        if let Some(target) = action.pairing_target()
            && (!self.is_source_pairing_target(target) || self.memory.is_busy(&action))
        {
            return;
        }
        // Only what this action answers goes away: a refresh running behind the
        // person must not clear a failure or a question they are looking at.
        if self.memory.failure.as_ref().is_some_and(|failure| {
            failure.retry.as_ref().is_none_or(|retry| {
                std::mem::discriminant(retry) == std::mem::discriminant(&action)
            })
        }) {
            self.memory.failure = None;
        }
        if self
            .memory
            .confirmation
            .as_ref()
            .is_some_and(|confirmation| {
                confirmation
                    .choices
                    .iter()
                    .any(|(_, choice)| *choice == action)
            })
        {
            self.memory.confirmation = None;
        }
        if self.incognito.is_active() {
            self.memory.failure = Some(MemoryFailure {
                message: "Memory is off in Incognito. End Incognito to use it.".into(),
                retry: None,
            });
            cx.notify();
            return;
        }
        if let Err(reason) = self.start_memory(action.clone(), cx) {
            if action == MemoryAction::Preview
                && let Some(setup) = &mut self.memory.setup
            {
                setup.store_waits = 0;
            }
            self.memory.failure = Some(MemoryFailure {
                message: format!("{}. {reason}", action.what()),
                retry: Some(action),
            });
        }
        cx.notify();
    }

    /// Record the §1 starting choice; anything but starting fresh goes on to choosing.
    pub fn choose_starting_intake(&mut self, choice: IntakeStartingChoice, cx: &mut Context<Self>) {
        if let Err(err) = self.onboarding.choose_starting_intake(choice) {
            self.last_error = Some(format!("Your choice could not be saved ({err})."));
        }
        if choice == IntakeStartingChoice::StartFresh {
            self.cancel_setup(cx);
        } else {
            self.begin_setup(choice, None, cx);
        }
    }

    /// Ask for a yes before a step that removes or replaces something.
    pub fn ask_memory(&mut self, confirmation: Confirmation, cx: &mut Context<Self>) {
        self.memory.confirmation = Some(confirmation);
        cx.notify();
    }

    pub fn dismiss_confirmation(&mut self, cx: &mut Context<Self>) {
        self.memory.confirmation = None;
        cx.notify();
    }

    pub fn memory_environment_of(&self, source: &str) -> Option<EnvironmentId> {
        self.memory
            .source_environment
            .get(source)
            .cloned()
            .or_else(|| self.active_environment.clone())
    }

    pub(crate) fn memory_client(
        &self,
        environment: &EnvironmentId,
    ) -> Result<TheoremMemoryClient, String> {
        let entry = self
            .environments
            .get(environment)
            .ok_or("Theorem is not connected.")?;
        TheoremMemoryClient::new(entry.client.config().clone()).map_err(|err| err.to_string())
    }

    fn active_client(&self) -> Result<(EnvironmentId, TheoremMemoryClient), String> {
        let environment = self
            .active_environment
            .clone()
            .ok_or("Theorem is not connected.")?;
        let client = self.memory_client(&environment)?;
        Ok((environment, client))
    }

    pub fn runs_on_this_computer(&self, environment: &EnvironmentId) -> bool {
        self.environments
            .get(environment)
            .is_some_and(|env| is_this_computer(&env.base_url))
    }

    /// Run `request` on the Tokio runtime and apply its answer on the UI entity. The
    /// answer of a request made before the memory on screen was forgotten is dropped.
    fn memory_call<T: Send + 'static>(
        &mut self,
        action: MemoryAction,
        request: impl Future<Output = Result<T, MemoryClientError>> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, MemoryClientError>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let key = action.busy_key();
        if !self.memory.busy.insert(key.clone()) {
            return;
        }
        let generation = self.memory.generation;
        let (tx, rx) = channel();
        self.runtime_handle().spawn(async move {
            let _ = tx.send(request.await);
        });
        cx.spawn(async move |this, cx| {
            let answer = loop {
                match rx.try_recv() {
                    Ok(answer) => break Some(answer),
                    Err(TryRecvError::Disconnected) => break None,
                    Err(TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.memory.generation != generation {
                    return;
                }
                ctrl.memory.busy.remove(&key);
                if action
                    .pairing_target()
                    .is_some_and(|target| !ctrl.is_source_pairing_target(target))
                {
                    return;
                }
                match answer {
                    Some(answer) => {
                        ctrl.note_failure(&action, &answer, cx);
                        done(ctrl, answer, cx);
                    }
                    None => ctrl.memory.failure = Some(stopped(&action)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What would let this app be taken for the person, when anything would.
    pub(crate) fn how_to_be_recognised(&self) -> Option<&'static str> {
        self.recognition_help(self.active_environment.as_ref()?)
    }

    fn recognition_help(&self, environment: &EnvironmentId) -> Option<&'static str> {
        self.recognition
            .standing(environment)
            .filter(|standing| standing.dismissable())
            .and_then(Standing::words)
    }

    fn note_failure<T>(
        &mut self,
        action: &MemoryAction,
        answer: &Result<T, MemoryClientError>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = answer {
            let pairing = action.pairing_target();
            let environment = pairing
                .map(|target| target.environment.clone())
                .or_else(|| self.active_environment.clone());
            if pairing.is_some() && matches!(err, MemoryClientError::Unauthorized { .. }) {
                self.memory.forget_source_pairing();
            }
            if matches!(err, MemoryClientError::Unauthorized { status: 401, .. })
                && let Some(environment) = &environment
            {
                self.recognition.refused(environment);
                self.renew_sign_in(environment, cx);
            }
            let mut failure = plain_failure(action, err);
            if let MemoryClientError::Problem { code, .. } = err {
                if code == NEEDS_PERSON
                    && let Some(how) = environment
                        .as_ref()
                        .and_then(|environment| self.recognition_help(environment))
                {
                    failure.message = format!("{} {how}", failure.message);
                }
                if code == "archive_staging_not_found" {
                    self.forget_restore_preview(cx);
                }
            }
            self.memory.failure = Some(failure);
            self.show_conflicting_value(action, err, cx);
        }
    }

    /// Send a journalled operation: the same request keeps its id and body until the
    /// owner answers, across failures and restarts.
    #[allow(clippy::too_many_arguments)]
    fn memory_operation<T: DeserializeOwned + Send + 'static>(
        &mut self,
        action: MemoryAction,
        environment: &EnvironmentId,
        intent: Value,
        path: String,
        body: impl FnOnce(&str) -> Value,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let client = self.memory_client(environment)?;
        let intent = json!([environment.as_str(), path, intent]).to_string();
        let pending = self
            .memory
            .journal
            .begin(&intent, uuid::Uuid::new_v4().to_string(), body)
            .map_err(|err| format!("It could not be recorded on this computer ({err})."))?;
        let request = async move {
            client
                .send_operation::<T>(&path, &pending.operation_id, &pending.body)
                .await
        };
        self.memory_call(
            action,
            request,
            move |ctrl, answer, cx| {
                let answered = answer.as_ref().map_or_else(is_answered, |_| true);
                if answered && let Err(err) = ctrl.memory.journal.settle(&intent) {
                    ctrl.last_error = Some(format!(
                        "Platinum could not update its operation record ({err})."
                    ));
                }
                if let Ok(value) = answer {
                    done(ctrl, value, cx);
                }
            },
            cx,
        );
        Ok(())
    }

    fn start_memory(&mut self, action: MemoryAction, cx: &mut Context<Self>) -> Result<(), String> {
        let again = action.clone();
        match action {
            MemoryAction::LoadSources => self.load_sources(cx),
            MemoryAction::LoadAdapters => {
                let environment = match &self.memory.setup {
                    Some(setup) => setup.environment.clone(),
                    None => self.active_client()?.0,
                };
                let client = self.memory_client(&environment)?;
                self.memory_call(
                    again,
                    async move { client.list_adapters().await },
                    |ctrl, answer, _| ctrl.memory.adapters = answer.ok(),
                    cx,
                );
                Ok(())
            }
            MemoryAction::LoadReviews => {
                let (_, client) = self.active_client()?;
                let source = self.memory.review_source.clone();
                self.memory_call(
                    again,
                    async move {
                        client
                            .list_reviews(None, None, Some(10), source.as_deref())
                            .await
                    },
                    |ctrl, answer, _| {
                        if let Ok(reviews) = answer {
                            ctrl.memory.reviews = reviews.items;
                        }
                    },
                    cx,
                );
                Ok(())
            }
            MemoryAction::LoadSettings => {
                let (_, client) = self.active_client()?;
                self.memory_call(
                    again,
                    async move { client.settings().await },
                    |ctrl, answer, _| {
                        if let Ok(settings) = answer {
                            ctrl.memory.settings = Some(settings);
                        }
                    },
                    cx,
                );
                Ok(())
            }
            MemoryAction::SaveModels { disabled } => {
                let (_, client) = self.active_client()?;
                self.memory_call(
                    again,
                    async move {
                        client.save_settings(disabled).await?;
                        client.settings().await
                    },
                    |ctrl, answer, _| {
                        if let Ok(settings) = answer {
                            ctrl.memory.settings = Some(settings);
                        }
                    },
                    cx,
                );
                Ok(())
            }
            MemoryAction::CheckNode => self.check_node(cx),
            MemoryAction::StopNode => self.control_node(again, cx),
            MemoryAction::StartNode => self.control_node(again, cx),
            MemoryAction::ListSourcePairings { target } => self.list_source_pairings(target, cx),
            MemoryAction::IssueSourcePairing { target, origin } => {
                self.issue_source_pairing(target, origin, cx)
            }
            MemoryAction::RevokeSourcePairing { target, id } => {
                self.revoke_source_pairing(target, id, cx)
            }
            MemoryAction::Preview => self.preview_setup(cx),
            MemoryAction::PollPreview => self.poll_preview(cx),
            MemoryAction::CancelPreview { preview_id } => self.cancel_preview(preview_id, cx),
            MemoryAction::Connect => self.connect_setup(cx),
            MemoryAction::ConnectUnchecked => {
                if let Some(setup) = &mut self.memory.setup {
                    setup.accept_unchecked = true;
                }
                self.run_memory(MemoryAction::Connect, cx);
                Ok(())
            }
            MemoryAction::Sync { source } => self.sync_source(again, source, cx),
            MemoryAction::ObserveRun { source, run_id } => {
                self.observe_run(again, source, run_id, cx)
            }
            MemoryAction::Control { source, command } => {
                self.control_source(again, source, command, cx)
            }
            MemoryAction::CheckRemoval { source } => self.check_removal(again, source, cx),
            MemoryAction::Decide(decision) => self.decide(again, decision, cx),
            MemoryAction::WhyItem { explain_id } => {
                let (_, client) = self.active_client()?;
                let asked = explain_id.clone();
                self.memory_call(
                    again,
                    async move { client.explain(&asked).await },
                    move |ctrl, answer, _| {
                        if let Ok(view) = answer {
                            ctrl.memory.item_reasons.insert(explain_id, view);
                        }
                    },
                    cx,
                );
                Ok(())
            }
            MemoryAction::Explain { issue_key } => {
                let (_, client) = self.active_client()?;
                self.memory_call(
                    again,
                    async move { client.explain(&issue_key).await },
                    |ctrl, answer, _| {
                        if let Ok(view) = answer {
                            ctrl.memory.explanation = Some(view);
                        }
                    },
                    cx,
                );
                Ok(())
            }
            MemoryAction::PreviewFork { issue_key } => self.preview_fork(again, issue_key, cx),
            MemoryAction::CreateFork { issue_key } => self.create_fork(again, issue_key, cx),
            MemoryAction::CompareFork { fork_id } => self.compare_fork(again, fork_id, cx),
            MemoryAction::DiscardFork => self.discard_fork(cx),
            MemoryAction::ApplyFromFork { issue_keys } => {
                self.apply_from_fork(again, issue_keys, cx)
            }
            MemoryAction::ReopenFork { fork_id } => self.reopen_fork(again, fork_id, cx),
            MemoryAction::Discover { question } => {
                let (_, client) = self.active_client()?;
                let asked = question.clone();
                self.memory_call(
                    again,
                    async move {
                        client
                            .discovery_query(&DiscoveryQueryRequest {
                                question,
                                scope: None,
                                project_id: None,
                                temporary_exploration: Some(true),
                            })
                            .await
                    },
                    |ctrl, answer, _| {
                        if let Ok(found) = answer {
                            ctrl.memory.discovery = Some((asked, found));
                        }
                    },
                    cx,
                );
                Ok(())
            }
            MemoryAction::Export { path, passphrase } => self.export(again, path, passphrase, cx),
            MemoryAction::PreviewRestore { path, passphrase } => {
                self.preview_restore(again, path, passphrase, cx)
            }
            MemoryAction::Restore => self.restore(cx),
        }
    }

    // ---- Sources ----

    fn load_sources(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (environment, client) = self.active_client()?;
        self.memory_call(
            MemoryAction::LoadSources,
            async move {
                let listed = client.list_sources(None, None, None).await?;
                Ok((environment, listed.sources))
            },
            |ctrl, answer, cx| match answer {
                Ok((environment, listed)) => ctrl.show_sources(environment, listed, cx),
                Err(_) => ctrl.memory.sources.offline = true,
            },
            cx,
        );
        Ok(())
    }

    fn show_sources(
        &mut self,
        environment: EnvironmentId,
        listed: Vec<SourceConnectionView>,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.memory.sources.policy_epoch();
        let before = self.memory.sources.all_sources().count();
        self.memory.source_environment = listed
            .iter()
            .map(|source| (source.id.clone(), environment.clone()))
            .collect();
        self.memory
            .sources
            .replace_sources(listed.into_iter().map(source_summary).collect());
        let after = self.memory.sources.all_sources().count();
        // Access stopped somewhere: nothing derived before it may stay on screen (§10).
        if self.memory.sources.policy_epoch() > epoch && before > 0 || after < before {
            self.memory.explanation = None;
            self.memory.discovery = None;
            if let Some(fork) = &mut self.memory.fork {
                fork.comparison = None;
            }
            self.run_memory(MemoryAction::LoadReviews, cx);
        }
        let waiting: Vec<(String, String)> = self
            .memory
            .sources
            .all_sources()
            .filter(|source| source.status == SourceStatus::Erasing)
            .map(|source| (source.id.clone(), String::new()))
            .collect();
        for (source, _) in waiting {
            self.run_memory(MemoryAction::CheckRemoval { source }, cx);
        }
    }

    /// Start choosing what to bring in, on the connected Theorem or a paired computer.
    pub fn begin_setup(
        &mut self,
        preset: IntakeStartingChoice,
        environment: Option<EnvironmentId>,
        cx: &mut Context<Self>,
    ) {
        let Some(environment) = environment.or_else(|| self.active_environment.clone()) else {
            self.memory.failure = Some(MemoryFailure {
                message: "Connect to Theorem first, then choose what to bring in.".into(),
                retry: None,
            });
            cx.notify();
            return;
        };
        self.memory.setup = Some(SourceSetup {
            preset,
            environment,
            chosen: BTreeMap::new(),
            allow_remote_model: false,
            uploads: Uploads::default(),
            accept_unchecked: false,
            store_waits: 0,
        });
        self.memory.adapters = None;
        self.run_memory(MemoryAction::LoadAdapters, cx);
    }

    pub fn cancel_setup(&mut self, cx: &mut Context<Self>) {
        self.stop_reading(cx);
        self.memory.setup = None;
        cx.notify();
    }

    /// Change the choices. Anything previewed no longer describes them.
    pub fn edit_setup(&mut self, edit: impl FnOnce(&mut SourceSetup), cx: &mut Context<Self>) {
        if let Some(setup) = &mut self.memory.setup {
            edit(setup);
        }
        cx.notify();
    }

    fn setup_mode(&self) -> Result<(SourceSetup, ProcessingMode), String> {
        let setup = self
            .memory
            .setup
            .clone()
            .ok_or("Choose what to bring in first.")?;
        let mode = processing_mode_for(
            self.runs_on_this_computer(&setup.environment),
            setup.allow_remote_model,
        )?;
        Ok((setup, mode))
    }

    /// Have the owner stop reading for a setup the person is leaving.
    pub(crate) fn stop_reading(&mut self, cx: &mut Context<Self>) {
        // Nothing waiting for the owner to start is tried again.
        self.memory.store_wait += 1;
        if let Some(setup) = &mut self.memory.setup {
            setup.store_waits = 0;
        }
        let reading = self
            .memory
            .setup
            .as_ref()
            .map(SourceSetup::unread)
            .unwrap_or_default();
        for (_, preview_id) in reading {
            self.run_memory(MemoryAction::CancelPreview { preview_id }, cx);
        }
    }

    fn poll_preview_later(&mut self, cx: &mut Context<Self>) {
        let reading = self
            .memory
            .setup
            .as_ref()
            .is_some_and(|s| !s.unread().is_empty());
        if !reading {
            return;
        }
        let generation = self.memory.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RUN_POLL).await;
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.memory.generation == generation {
                    ctrl.run_memory(MemoryAction::PollPreview, cx);
                }
            });
        })
        .detach();
    }

    fn poll_preview(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(setup) = &self.memory.setup else {
            return Ok(());
        };
        let reading = setup.unread();
        let client = self.memory_client(&setup.environment)?;
        self.memory_call(
            MemoryAction::PollPreview,
            async move {
                let mut found = Vec::new();
                for (adapter, preview_id) in reading {
                    match client.preview_status(&preview_id).await {
                        // The owner forgot it: the person makes it again.
                        Err(MemoryClientError::Problem { status: 410, .. }) => {
                            found.push((adapter, None));
                        }
                        status => found.push((adapter, Some(status?))),
                    }
                }
                Ok(found)
            },
            |ctrl, answer, cx| {
                let Ok(found) = answer else {
                    return;
                };
                if let Some(setup) = &mut ctrl.memory.setup {
                    for (adapter, preview) in found {
                        if let Some(chosen) = setup.chosen.get_mut(&adapter) {
                            chosen.read_further(preview);
                        }
                    }
                }
                ctrl.poll_preview_later(cx);
            },
            cx,
        );
        Ok(())
    }

    fn cancel_preview(&mut self, preview_id: String, cx: &mut Context<Self>) -> Result<(), String> {
        let (_, client) = self.active_client()?;
        self.memory_call(
            MemoryAction::CancelPreview {
                preview_id: preview_id.clone(),
            },
            async move { client.cancel_preview(&preview_id).await },
            |_, _, _| {},
            cx,
        );
        Ok(())
    }

    /// The project an export is uploaded into, on the owner being set up.
    fn upload_project(&self, environment: &EnvironmentId) -> Option<ProjectId> {
        self.active_project
            .clone()
            .filter(|_| self.active_environment.as_ref() == Some(environment))
            .or_else(|| {
                self.catalog
                    .projects()
                    .find(|p| &p.environment_id == environment)
                    .map(|p| p.project_id.clone())
            })
    }

    /// Show what each tool holds, with the flagged items already left out.
    fn show_previews(&mut self, answer: Result<Vec<SourcePreviewResponse>, MemoryClientError>) {
        let (Ok(previews), Some(setup)) = (answer, &mut self.memory.setup) else {
            return;
        };
        for preview in previews {
            if let Some(chosen) = setup.chosen.get_mut(&preview.adapter) {
                chosen.excluded = preview
                    .mixed_content_warnings
                    .iter()
                    .filter(|warning| warning.suggested_exclusion)
                    .map(|warning| warning.item_ref.clone())
                    .collect();
                chosen.preview = Some(preview);
            }
        }
    }

    fn preview_setup(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (setup, mode) = self.setup_mode()?;
        if setup.chosen.is_empty() {
            return Err("Choose at least one tool.".into());
        }
        let client = self.memory_client(&setup.environment)?;
        let project = self.upload_project(&setup.environment);
        if let Some(export) = setup.chosen.get(CHAT_EXPORT) {
            if export.roots.is_empty() {
                return Err("Choose the export file first.".into());
            }
            if project.is_none() {
                return Err("Create a project first; the export is uploaded into it.".into());
            }
        }
        let files = setup
            .chosen
            .get(CHAT_EXPORT)
            .map(|chosen| chosen.roots.clone())
            .unwrap_or_default();
        let requests = preview_requests(&setup, mode);
        self.memory_call(
            MemoryAction::Preview,
            run_previews(client, requests, project, files, setup.uploads),
            |ctrl, answer, cx| {
                if not_started(&answer) {
                    ctrl.preview_again_shortly(cx);
                    return;
                }
                if let Some(setup) = &mut ctrl.memory.setup {
                    setup.store_waits = 0;
                }
                ctrl.show_previews(answer);
                ctrl.poll_preview_later(cx);
            },
            cx,
        );
        Ok(())
    }

    /// The owner is still opening its store: wait, then preview again, a few times.
    fn preview_again_shortly(&mut self, cx: &mut Context<Self>) {
        let Some(setup) = &mut self.memory.setup else {
            return;
        };
        // A large memory takes minutes to open: keep asking while the setup is open.
        setup.store_waits = setup.store_waits.saturating_add(1);
        let wait = Duration::from_secs(u64::from(setup.store_waits).saturating_mul(2))
            .min(Duration::from_secs(STORE_WAIT_MAX));
        self.memory.failure = None;
        self.memory.store_wait += 1;
        let this_wait = self.memory.store_wait;
        let generation = self.memory.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.memory.generation == generation && ctrl.memory.store_wait == this_wait {
                    ctrl.run_memory(MemoryAction::Preview, cx);
                }
            });
        })
        .detach();
    }

    /// Connect the first previewed tool; each success moves on to the next.
    fn connect_setup(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (setup, mode) = self.setup_mode()?;
        let permissions = platinum_core::onboarding::SourcePermissionGrants {
            allow_remote_model: setup.allow_remote_model,
            ..Default::default()
        };
        permissions
            .validate_for_mode(mode)
            .map_err(|err| err.to_string())?;
        let Some((adapter, chosen, preview)) = setup
            .chosen
            .iter()
            .find_map(|(adapter, chosen)| Some((adapter.clone(), chosen, chosen.preview.clone()?)))
        else {
            return Err("Preview before connecting.".into());
        };
        let purposes: &[&str] = match setup.preset {
            IntakeStartingChoice::CodingHistory => &["coding_context", "engineering_practices"],
            IntakeStartingChoice::FullHistory => {
                &["personal_memory", "crm_proposals", "coding_context"]
            }
            IntakeStartingChoice::StartFresh => &["normal_use"],
        };
        let mut request = SourceConnectRequest {
            preview_id: preview.preview_id,
            operation_id: String::new(),
            grants: SourceConnectGrants {
                purposes: purposes.iter().map(ToString::to_string).collect(),
                allow_remote_model: setup.allow_remote_model,
                ..SourceConnectGrants::default()
            },
            keep_up_to_date: chosen.keep_up_to_date,
            excluded_items: Some(chosen.excluded.iter().cloned().collect()),
            retention: "standard".into(),
            accept_unchecked: setup.accept_unchecked.then_some(true),
        };
        // What was asked for, apart from the preview that described it: a retry
        // after a crash is the same connection even though it previews again.
        let intent = json!([
            adapter,
            chosen.roots,
            chosen.excluded,
            chosen.keep_up_to_date,
            setup.preset.wire_name(),
            setup.allow_remote_model,
            setup.accept_unchecked
        ]);
        let environment = setup.environment.clone();
        let owner = environment.clone();
        self.memory_operation(
            MemoryAction::Connect,
            &environment,
            intent,
            "/api/memory/v1/sources/connect".into(),
            move |id| {
                request.operation_id = id.to_string();
                json!(request)
            },
            move |ctrl, connected: SourceConnectResponse, cx| {
                let id = connected.connection.id.clone();
                ctrl.memory.source_environment.insert(id.clone(), owner);
                ctrl.memory
                    .sources
                    .upsert_source(source_summary(connected.connection));
                let more = ctrl.memory.setup.as_mut().is_some_and(|setup| {
                    setup.chosen.remove(&adapter);
                    !setup.chosen.is_empty()
                });
                ctrl.watch_run(id, connected.initial_run_id, cx);
                if more {
                    ctrl.run_memory(MemoryAction::Connect, cx);
                } else {
                    ctrl.memory.setup = None;
                    ctrl.memory.notice = Some(IMPORT_RUNNING.into());
                }
            },
            cx,
        )
    }

    /// Open a source's row, or close it. What its last run did is read if this
    /// window has not been following it.
    pub fn toggle_source(&mut self, source: &str, cx: &mut Context<Self>) {
        if self.memory.opened_source.as_deref() == Some(source) {
            self.memory.opened_source = None;
            cx.notify();
            return;
        }
        self.memory.opened_source = Some(source.to_string());
        let last_run = self
            .memory
            .sources
            .source(source)
            .and_then(|summary| summary.last_run_id.clone());
        if let Some(run_id) = last_run.filter(|_| !self.memory.runs.contains_key(source)) {
            self.watch_run(source.to_string(), run_id, cx);
        }
        cx.notify();
    }

    fn watch_run(&mut self, source: String, run_id: String, cx: &mut Context<Self>) {
        self.memory.runs.insert(
            source.clone(),
            RunView {
                run_id: run_id.clone(),
                completed: false,
                events: Vec::new(),
                cursor: 0,
            },
        );
        self.run_memory(MemoryAction::ObserveRun { source, run_id }, cx);
    }

    fn observe_run(
        &mut self,
        action: MemoryAction,
        source: String,
        run_id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let environment = self
            .memory_environment_of(&source)
            .ok_or("Theorem is not connected.")?;
        let client = self.memory_client(&environment)?;
        let cursor = self
            .memory
            .runs
            .get(&source)
            .filter(|run| run.run_id == run_id)
            .map_or(0, |run| run.cursor);
        let again = action.clone();
        let generation = self.memory.generation;
        self.memory_call(
            action,
            async move { client.observe_run_events(&run_id, cursor).await },
            move |ctrl, answer, cx| {
                let Ok(found) = answer else {
                    return;
                };
                let run = ctrl.memory.runs.entry(source.clone()).or_insert(RunView {
                    run_id: found.run_id.clone(),
                    completed: false,
                    events: Vec::new(),
                    cursor: 0,
                });
                run.cursor = found.next_cursor;
                run.completed = found.completed;
                run.events.extend(found.events);
                if found.completed {
                    if ctrl.memory.notice.as_deref() == Some(IMPORT_RUNNING) {
                        ctrl.memory.notice = None;
                    }
                    ctrl.run_memory(MemoryAction::LoadSources, cx);
                    ctrl.run_memory(MemoryAction::LoadReviews, cx);
                    return;
                }
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RUN_POLL).await;
                    let _ = this.update(cx, |ctrl, cx| {
                        if ctrl.memory.generation == generation {
                            ctrl.run_memory(again, cx);
                        }
                    });
                })
                .detach();
            },
            cx,
        );
        Ok(())
    }

    fn sync_source(
        &mut self,
        action: MemoryAction,
        source: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let environment = self
            .memory_environment_of(&source)
            .ok_or("Theorem is not connected.")?;
        let revision = self
            .memory
            .sources
            .source(&source)
            .ok_or("The source is no longer listed.")?
            .grant_revision;
        let path = format!("/api/memory/v1/sources/{}/sync", segment(&source));
        self.memory_operation(
            action,
            &environment,
            json!(revision),
            path,
            move |id| {
                json!(SourceSyncRequest {
                    operation_id: id.to_string(),
                    expected_grant_revision: revision,
                    budget: None,
                })
            },
            move |ctrl, synced: SourceSyncResponse, cx| {
                ctrl.watch_run(source, synced.run_id, cx);
            },
            cx,
        )
    }

    fn control_source(
        &mut self,
        action: MemoryAction,
        source: String,
        command: SourceCommand,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let environment = self
            .memory_environment_of(&source)
            .ok_or("Theorem is not connected.")?;
        let revision = self
            .memory
            .sources
            .source(&source)
            .ok_or("The source is no longer listed.")?
            .grant_revision;
        let keep = match command {
            SourceCommand::Disconnect { keep_history } => Some(keep_history),
            _ => None,
        };
        let wire = command.wire();
        let path = format!("/api/memory/v1/sources/{}/control", segment(&source));
        self.memory_operation(
            action,
            &environment,
            json!([wire, keep, revision]),
            path,
            move |id| {
                json!(SourceControlRequest {
                    operation_id: id.to_string(),
                    command: wire.to_string(),
                    retain_allowed_history: keep,
                    narrowed_partitions: None,
                    basis_revision: Some(revision),
                })
            },
            move |ctrl, changed: SourceControlResponse, cx| {
                let mut summary = source_summary(changed.connection);
                let replica = changed.replica_status;
                if changed.erasure_scheduled == Some(true) || replica.is_some() {
                    summary.removal = Some(RemovalProgress {
                        erasure_scheduled: changed.erasure_scheduled.unwrap_or_default(),
                        local_cleared: replica.as_ref().map(|r| r.local_cleared),
                        derivatives_cleared: replica.as_ref().map(|r| r.derivatives_cleared),
                        pending_backups: replica.as_ref().and_then(|r| r.pending_backups),
                        state: None,
                        error: None,
                        unchecked: false,
                        surviving_records: changed
                            .surviving_independent_records
                            .unwrap_or_default(),
                    });
                }
                let removing = summary.removal.is_some();
                ctrl.memory.sources.upsert_source(summary);
                ctrl.memory.explanation = None;
                ctrl.memory.discovery = None;
                if removing {
                    ctrl.run_memory(MemoryAction::CheckRemoval { source }, cx);
                }
                ctrl.run_memory(MemoryAction::LoadReviews, cx);
            },
            cx,
        )
    }

    fn check_removal(
        &mut self,
        action: MemoryAction,
        source: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let environment = self
            .memory_environment_of(&source)
            .ok_or("Theorem is not connected.")?;
        let client = self.memory_client(&environment)?;
        let asked = source.clone();
        let again = action.clone();
        let generation = self.memory.generation;
        self.memory_call(
            action,
            async move {
                match client.source_detail(&asked).await {
                    // An owner without this route has nothing more to report.
                    Err(MemoryClientError::Problem { status: 404, .. }) => {
                        Ok(SourceDetailResponse { erasure: None })
                    }
                    other => other,
                }
            },
            move |ctrl, answer, cx| {
                let erasure = match answer {
                    Ok(detail) => detail.erasure,
                    Err(_) => return ctrl.removal_check_failed(source, again, generation, cx),
                };
                ctrl.memory.removal_misses.remove(&source);
                let summary = ctrl.memory.sources.source_mut(&source);
                if let Some(removal) = summary.and_then(|s| s.removal.as_mut()) {
                    removal.unchecked = false;
                }
                if erasure.is_some_and(|erasure| ctrl.take_erasure(&source, erasure)) {
                    Self::check_removal_later(again, generation, cx);
                }
            },
            cx,
        );
        Ok(())
    }

    /// Put the owner's report on the source's row. True while it is still going.
    fn take_erasure(&mut self, source: &str, erasure: ErasureView) -> bool {
        let running = erasure.state == "running";
        if let Some(summary) = self.memory.sources.source_mut(source) {
            let removal = summary.removal.get_or_insert_default();
            removal.state = Some(erasure.state);
            removal.error = erasure.error;
            removal.pending_backups = erasure.pending_backups;
            removal.derivatives_cleared =
                erasure.derivatives_cleared.or(removal.derivatives_cleared);
        }
        running
    }

    fn check_removal_later(action: MemoryAction, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RUN_POLL * 4).await;
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.memory.generation == generation {
                    ctrl.run_memory(action, cx);
                }
            });
        })
        .detach();
    }

    /// Ask again a few times; then say on the row that it could not be checked.
    fn removal_check_failed(
        &mut self,
        source: String,
        again: MemoryAction,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        // The row says it, so the general failure notice would say it twice.
        self.memory.failure = None;
        let misses = self
            .memory
            .removal_misses
            .entry(source.clone())
            .or_default();
        *misses += 1;
        if *misses < REMOVAL_CHECKS {
            return Self::check_removal_later(again, generation, cx);
        }
        self.memory.removal_misses.remove(&source);
        if let Some(summary) = self.memory.sources.source_mut(&source) {
            summary.removal.get_or_insert_default().unchecked = true;
        }
    }

    // ---- Questions, explanations and comparisons ----

    fn decide(
        &mut self,
        action: MemoryAction,
        decision: Decision,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (environment, _) = self.active_client()?;
        let path = format!(
            "/api/memory/v1/beliefs/{}/decide",
            segment(&decision.issue_key)
        );
        let intent = json!([
            decision.action,
            decision.expected_revision,
            decision.new_value,
            decision.effective_from,
            decision.asked
        ]);
        self.memory_operation(
            action,
            &environment,
            intent,
            path,
            move |id| {
                let mut body = json!(BeliefDecideRequest {
                    operation_id: id.to_string(),
                    expected_revision: Some(decision.expected_revision),
                    effective_mode: match decision.action.as_str() {
                        "edit" => Some("correction".into()),
                        "changed_on" => Some("rescheduled".into()),
                        _ => None,
                    },
                    action: decision.action,
                    new_value: decision.new_value,
                    effective_from: decision.effective_from,
                    scope_override: None,
                    allow_personalization: None,
                    rationale: None,
                    reverts_receipt_id: None,
                });
                if let Some(fields) = body.as_object_mut() {
                    for (name, value) in decision.asked {
                        // The operation and the revision are this app's to name.
                        if !matches!(name.as_str(), "operationId" | "expectedRevision") {
                            fields.insert(name, value);
                        }
                    }
                }
                body
            },
            move |ctrl, decided: BeliefDecideResponse, cx| {
                let (receipt, assessment, stale_draft_ids) = match decided {
                    BeliefDecideResponse::Done {
                        receipt,
                        assessment,
                        stale_draft_ids,
                    } => (receipt, assessment, stale_draft_ids),
                    // Nothing happened; the list now holds what waits.
                    BeliefDecideResponse::Waiting { message, .. } => {
                        ctrl.memory.notice = Some(message);
                        ctrl.run_memory(MemoryAction::LoadReviews, cx);
                        return;
                    }
                };
                let key = receipt.issue_key;
                ctrl.memory.reviews.retain(|item| item.issue_key != key);
                ctrl.memory.review_conflicts.remove(&key);
                if ctrl
                    .memory
                    .explanation
                    .as_ref()
                    .is_some_and(|view| view.issue_key == key)
                {
                    ctrl.memory.explanation = assessment.map(|view| *view);
                }
                let drafts = stale_draft_ids.len();
                ctrl.memory.notice = Some(if drafts == 0 {
                    "Answer saved.".into()
                } else {
                    format!(
                        "Answer saved. Now out of date: {}.",
                        counted(drafts, "unsent draft")
                    )
                });
            },
            cx,
        )
    }

    /// When an answer meets a change, show both what was answered and what it says now.
    fn show_conflicting_value(
        &mut self,
        action: &MemoryAction,
        err: &MemoryClientError,
        cx: &mut Context<Self>,
    ) {
        let MemoryAction::Decide(decision) = action else {
            return;
        };
        let conflicted = matches!(
            err,
            MemoryClientError::Problem { code, .. }
                if code == "revision_conflict" || code == "belief_revision_conflict"
        );
        let Ok((_, client)) = self.active_client() else {
            return;
        };
        if !conflicted {
            return;
        }
        let issue = decision.issue_key.clone();
        let asked = issue.clone();
        let mine = decision.new_value.clone();
        self.memory_call(
            MemoryAction::Explain {
                issue_key: issue.clone(),
            },
            async move { client.explain(&asked).await },
            move |ctrl, answer, _| {
                let Ok(now) = answer else {
                    return;
                };
                let yours = mine
                    .map(|value| format!("You answered: {value}. "))
                    .unwrap_or_default();
                ctrl.memory.review_conflicts.insert(
                    issue.clone(),
                    format!("{yours}It now says: {}", now.display_value),
                );
                if let Some(item) = ctrl
                    .memory
                    .reviews
                    .iter_mut()
                    .find(|item| item.issue_key == issue)
                {
                    item.current_assessment = now;
                }
            },
            cx,
        );
    }

    fn fork_body(issue_key: &str) -> Value {
        json!({
            "label": "Try without",
            "excludeIssueKeys": [issue_key],
            "mode": "exclude_connected_evidence",
            "strict": true,
        })
    }

    fn preview_fork(
        &mut self,
        action: MemoryAction,
        issue_key: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (_, client) = self.active_client()?;
        let body = Self::fork_body(&issue_key);
        self.memory_call(
            action,
            async move { client.preview_fork(&body).await },
            move |ctrl, answer, _| {
                let Ok(preview) = answer else {
                    return;
                };
                let limited = if preview.isolation_mode == "strict" {
                    "The excluded material cannot be reached from the comparison.".to_string()
                } else {
                    format!(
                        "The comparison is limited: {}",
                        preview.untraceable_reasons.join("; ")
                    )
                };
                ctrl.memory.confirmation = Some(Confirmation {
                    about: None,
                    title: "Compare what I'd think without this?".into(),
                    detail: format!(
                        "May also change: {}. {limited}",
                        counted(
                            preview.scope_preview.indirect_dependents,
                            "other conclusion"
                        )
                    ),
                    choices: vec![("Compare".into(), MemoryAction::CreateFork { issue_key })],
                });
            },
            cx,
        );
        Ok(())
    }

    fn create_fork(
        &mut self,
        action: MemoryAction,
        issue_key: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (environment, _) = self.active_client()?;
        let fork_environment = environment.clone();
        let mut body = Self::fork_body(&issue_key);
        self.memory_operation(
            action,
            &environment,
            json!(issue_key),
            "/api/memory/v1/forks".into(),
            move |id| {
                body["operationId"] = json!(id);
                body
            },
            move |ctrl, fork: CreateForkResponse, cx| {
                let fork_id = fork.fork_id.clone();
                if ctrl.take_fork(fork_environment, fork, cx) {
                    ctrl.save_fork(&fork_id);
                    ctrl.run_memory(MemoryAction::CompareFork { fork_id }, cx);
                }
            },
            cx,
        )
    }

    fn compare_fork(
        &mut self,
        action: MemoryAction,
        fork_id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (_, client) = self.active_client()?;
        self.memory_call(
            action,
            async move {
                let comparison = client.compare_fork(&fork_id).await?;
                let now = client.query_beliefs(&BeliefsQuery::default()).await?;
                Ok((comparison, now.beliefs))
            },
            |ctrl, answer, _| {
                if let (Ok((comparison, now)), Some(fork)) = (answer, &mut ctrl.memory.fork) {
                    fork.comparison = Some(comparison);
                    fork.now = now
                        .into_iter()
                        .map(|belief| (belief.issue_key, belief.display_value))
                        .collect();
                }
            },
            cx,
        );
        Ok(())
    }

    fn discard_fork(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(fork) = &self.memory.fork else {
            return Ok(());
        };
        let fork_id = fork.fork_id.clone();
        let session = fork.session;
        let client = self.memory_client(&fork.environment)?;
        self.memory_call(
            MemoryAction::DiscardFork,
            async move {
                match client.delete_fork(&fork_id).await {
                    // Already gone on the owner: leave it here too.
                    Err(MemoryClientError::Problem {
                        status: 404 | 410, ..
                    }) => Ok(()),
                    other => other.map(|_| ()),
                }
            },
            move |ctrl, answer, _| {
                if answer.is_ok()
                    && ctrl
                        .memory
                        .fork
                        .as_ref()
                        .is_some_and(|fork| fork.session == session)
                {
                    ctrl.close_comparison_locally();
                    ctrl.forget_saved_fork();
                }
            },
            cx,
        );
        Ok(())
    }

    fn apply_from_fork(
        &mut self,
        action: MemoryAction,
        issue_keys: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (environment, _) = self.active_client()?;
        let fork = self
            .memory
            .fork
            .as_ref()
            .ok_or("The comparison is closed.")?;
        let edits: Vec<ForkReviewedEdit> = fork
            .changes()
            .filter(|view| issue_keys.contains(&view.issue_key))
            .map(|view| ForkReviewedEdit {
                issue_key: view.issue_key.clone(),
                value: view.value.clone(),
                rationale: None,
            })
            .collect();
        if edits.len() != issue_keys.len() {
            return Err("A chosen change is no longer in the comparison.".into());
        }
        // Every apply names the version the comparison was made against.
        let version = fork.base_graph_version;
        let path = format!("/api/memory/v1/forks/{}/apply", segment(&fork.fork_id));
        self.memory_operation(
            action,
            &environment,
            json!([issue_keys, version]),
            path,
            move |id| {
                json!(ForkApplyRequest {
                    operation_id: id.to_string(),
                    expected_parent_version: version,
                    reviewed_edits: edits,
                })
            },
            move |ctrl, applied: ForkApplyResponse, _| {
                if let Some(fork) = &mut ctrl.memory.fork {
                    ctrl.memory.notice = Some(fork.take_applied(issue_keys, applied));
                }
            },
            cx,
        )
    }

    fn reopen_fork(
        &mut self,
        action: MemoryAction,
        fork_id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (environment, client) = self.active_client()?;
        self.memory_call(
            action,
            async move {
                match client.fork(&fork_id).await {
                    Err(MemoryClientError::Problem {
                        status: 404 | 410, ..
                    }) => Ok(None),
                    other => other.map(Some),
                }
            },
            move |ctrl, answer, cx| match answer {
                Ok(Some(fork)) => {
                    let fork_id = fork.fork_id.clone();
                    if ctrl.take_fork(environment, fork, cx) {
                        ctrl.run_memory(MemoryAction::CompareFork { fork_id }, cx);
                    }
                }
                Ok(None) => {
                    ctrl.forget_saved_fork();
                    ctrl.memory.notice = Some("The comparison you left has expired.".to_string());
                }
                Err(_) => {}
            },
            cx,
        );
        Ok(())
    }

    fn take_fork(
        &mut self,
        environment: EnvironmentId,
        fork: CreateForkResponse,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_environment.as_ref() != Some(&environment) {
            return false;
        }
        if self.incognito.is_active()
            || !self.connections.state().active_runs.is_empty()
            || !self.connections.state().pending_sends.is_empty()
        {
            self.memory.notice =
                Some("Finish your current chat turn before opening the comparison.".into());
            return false;
        }
        self.close_comparison_locally();
        self.begin_isolated_chat();
        self.memory.fork = Some(ActiveFork {
            fork_id: fork.fork_id,
            environment,
            session: uuid::Uuid::new_v4(),
            label: "Trying without one conclusion".into(),
            base_graph_version: fork.base_graph_version,
            isolation_mode: fork.isolation_mode,
            comparison: None,
            conflicts: BTreeMap::new(),
            now: BTreeMap::new(),
            selected: BTreeSet::new(),
            kept: BTreeSet::new(),
        });
        cx.notify();
        true
    }

    pub(crate) fn close_comparison_locally(&mut self) {
        if self.memory.fork.take().is_some() {
            self.restore_isolated_chat();
        }
    }

    /// Tick or untick one change of the comparison.
    pub fn choose_change(&mut self, issue_key: &str, keep: bool, cx: &mut Context<Self>) {
        if let Some(fork) = &mut self.memory.fork {
            if keep {
                fork.selected.insert(issue_key.to_string());
            } else {
                fork.selected.remove(issue_key);
            }
            cx.notify();
        }
    }

    fn saved_fork_path(&self) -> PathBuf {
        self.profile_dir().join("memory_fork.json")
    }

    /// Note the open comparison, so it can be reopened after a relaunch.
    fn save_fork(&mut self, fork_id: &str) {
        let Some(environment) = self.active_environment.as_ref() else {
            return;
        };
        let note = json!({ "environment": environment.as_str(), "forkId": fork_id });
        if let Err(err) = std::fs::write(self.saved_fork_path(), note.to_string()) {
            self.last_error = Some(format!(
                "The comparison will not reopen after a restart ({err})."
            ));
        }
    }

    fn forget_saved_fork(&mut self) {
        match std::fs::remove_file(self.saved_fork_path()) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                self.last_error =
                    Some(format!("A closed comparison could not be cleared ({err})."));
            }
            _ => {}
        }
    }

    /// Ask the owner for the comparison left open on it, if there was one.
    pub(crate) fn reopen_saved_fork(
        &mut self,
        environment: &EnvironmentId,
        cx: &mut Context<Self>,
    ) {
        if self.memory.fork.is_some()
            || self.incognito.is_active()
            || self.active_environment.as_ref() != Some(environment)
        {
            return;
        }
        let note = std::fs::read(self.saved_fork_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let Some(note) = note.filter(|note| note["environment"] == environment.as_str()) else {
            return;
        };
        if let Some(fork_id) = note["forkId"].as_str() {
            let fork_id = fork_id.to_string();
            self.run_memory(MemoryAction::ReopenFork { fork_id }, cx);
        }
    }

    // ---- Archive ----

    fn report_export(
        &mut self,
        path: PathBuf,
        manifest: &ArchiveManifest,
        written: Result<(), String>,
    ) {
        if let Err(err) = written {
            self.memory.failure = Some(MemoryFailure {
                message: format!("Couldn't save the file ({err})."),
                retry: Some(MemoryAction::Export {
                    path,
                    passphrase: None,
                }),
            });
            return;
        }
        let kept = if manifest.encrypted {
            "encrypted"
        } else {
            "not encrypted"
        };
        let originals = if manifest.include_raw_payloads {
            "includes originals"
        } else {
            "references only"
        };
        self.memory.archive.summary =
            Some(format!("Saved {} ({kept}, {originals}).", path.display()));
    }

    fn export(
        &mut self,
        action: MemoryAction,
        path: PathBuf,
        passphrase: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (environment, client) = self.active_client()?;
        let intent = json!([environment.as_str(), "export", path]).to_string();
        let pending = self
            .memory
            .journal
            .begin(&intent, uuid::Uuid::new_v4().to_string(), |_| Value::Null)
            .map_err(|err| format!("It could not be recorded on this computer ({err})."))?;
        self.memory.archive.summary = None;
        // The passphrase is sent but never journalled.
        let request = ArchiveExportRequest {
            operation_id: pending.operation_id,
            include_raw_payloads: false,
            passphrase,
        };
        let target = path.clone();
        self.memory_call(
            action,
            async move {
                let exported = client.export_archive(&request).await?;
                let bytes = BASE64.decode(&exported.archive_base64).map_err(|err| {
                    MemoryClientError::Problem {
                        status: 200,
                        code: "invalid_archive".into(),
                        detail: format!("The archive could not be read ({err})."),
                    }
                })?;
                let written = tokio::fs::write(&target, bytes).await;
                Ok((exported.manifest, written.map_err(|err| err.to_string())))
            },
            move |ctrl, answer, _| {
                if answer.as_ref().map_or_else(is_answered, |_| true)
                    && let Err(err) = ctrl.memory.journal.settle(&intent)
                {
                    ctrl.last_error = Some(format!(
                        "Platinum could not update its operation record ({err})."
                    ));
                }
                if let Ok((manifest, written)) = answer {
                    ctrl.report_export(path, &manifest, written);
                }
            },
            cx,
        );
        Ok(())
    }

    /// The chosen file or passphrase changed: what was previewed no longer applies.
    pub fn forget_restore_preview(&mut self, cx: &mut Context<Self>) {
        self.memory.archive.selection += 1;
        self.memory.archive.staged = None;
        self.memory.confirmation = None;
        cx.notify();
    }

    fn preview_restore(
        &mut self,
        action: MemoryAction,
        path: PathBuf,
        passphrase: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (_, client) = self.active_client()?;
        self.forget_restore_preview(cx);
        self.memory.archive.summary = None;
        let selection = self.memory.archive.selection;
        let name = file_name(&path);
        self.memory_call(
            action,
            async move {
                let bytes = read_chosen(&path).await?;
                client
                    .preview_archive(&ArchivePreviewRequest {
                        archive_base64: BASE64.encode(bytes),
                        target_owner_id: String::new(),
                        passphrase,
                    })
                    .await
            },
            move |ctrl, answer, _| {
                if ctrl.memory.archive.selection != selection {
                    return;
                }
                if let Ok(preview) = answer {
                    ctrl.memory.archive.staged = Some(StagedRestore {
                        file_name: name,
                        preview,
                    });
                }
            },
            cx,
        );
        Ok(())
    }

    fn restore(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (environment, _) = self.active_client()?;
        let staging_id = self
            .memory
            .archive
            .staged
            .as_ref()
            .filter(|staged| staged.preview.valid_integrity)
            .ok_or("Choose an archive and check its preview first.")?
            .preview
            .staging_id
            .clone();
        let staged = staging_id.clone();
        self.memory_operation(
            MemoryAction::Restore,
            &environment,
            json!(staging_id),
            "/api/memory/v1/archive/restore".into(),
            move |id| {
                json!(ArchiveRestoreRequest {
                    operation_id: id.to_string(),
                    staging_id: staged,
                    confirm_principal_remap: true,
                })
            },
            |ctrl, restored: ArchiveRestoreResponse, cx| {
                ctrl.memory.archive.staged = None;
                ctrl.memory.archive.summary = Some(restored_words(&restored));
                ctrl.run_memory(MemoryAction::LoadReviews, cx);
            },
            cx,
        )
    }

    // ---- This computer's node ----

    /// The connected Theorem that runs on this computer: the active one if it does.
    pub fn local_environment(&self) -> Option<EnvironmentId> {
        self.active_environment
            .iter()
            .chain(self.environments.keys())
            .find(|environment| self.runs_on_this_computer(environment))
            .cloned()
    }

    /// Capture the current local pairing authority for a control or a request.
    pub fn source_pairing_target(&self) -> Option<SourcePairingTarget> {
        let environment = self.local_environment()?;
        if self.incognito.is_active()
            || self.connecting_environments.contains(&environment)
            || self.memory.is_busy(&MemoryAction::StopNode)
            || self.memory.pairing.signed_out.contains(&environment)
        {
            return None;
        }
        Some(SourcePairingTarget {
            environment,
            generation: self.memory.pairing.generation,
        })
    }

    fn is_source_pairing_target(&self, target: &SourcePairingTarget) -> bool {
        self.source_pairing_target().as_ref() == Some(target)
    }

    pub(crate) fn source_pairings(&self) -> &[SourcePairing] {
        &self.memory.pairing.pairings
    }

    pub(crate) fn pending_source_pairing_code(&self) -> Option<(&str, uuid::Uuid)> {
        self.memory
            .pairing
            .code
            .as_ref()
            .filter(|code| Instant::now() < code.expires_at)
            .map(|code| (code.address.as_str(), code.id))
    }

    pub(crate) fn take_source_pairing_code(
        &mut self,
        target: &SourcePairingTarget,
        id: uuid::Uuid,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if !self.is_source_pairing_target(target) || self.pending_source_pairing_code()?.1 != id {
            return None;
        }
        let code = self.memory.pairing.code.take()?;
        cx.notify();
        Some(code.value.code)
    }

    fn list_source_pairings(
        &mut self,
        target: SourcePairingTarget,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let client = self.memory_client(&target.environment)?;
        self.memory_call(
            MemoryAction::ListSourcePairings { target },
            async move { client.list_source_pairings().await },
            |ctrl, answer, _| {
                if let Ok(pairings) = answer {
                    ctrl.memory.pairing.pairings = pairings;
                }
            },
            cx,
        );
        Ok(())
    }

    fn issue_source_pairing(
        &mut self,
        target: SourcePairingTarget,
        origin: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let client = self.memory_client(&target.environment)?;
        self.memory.pairing.code = None;
        self.memory_call(
            MemoryAction::IssueSourcePairing {
                target,
                origin: origin.clone(),
            },
            async move {
                // Start the lifetime before the request so latency never extends it.
                let requested_at = Instant::now();
                let code = client.issue_source_pairing(&origin).await?;
                Ok((client.pairing_address().to_string(), code, requested_at))
            },
            |ctrl, answer, _| {
                if let Ok((address, value, requested_at)) = answer
                    && let Some(expires_at) =
                        requested_at.checked_add(Duration::from_secs(value.expires_in_seconds))
                {
                    ctrl.memory.pairing.code = Some(PendingSourcePairingCode {
                        id: uuid::Uuid::new_v4(),
                        address,
                        value,
                        expires_at,
                    });
                }
            },
            cx,
        );
        Ok(())
    }

    fn revoke_source_pairing(
        &mut self,
        target: SourcePairingTarget,
        id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self
            .source_pairings()
            .iter()
            .any(|pairing| pairing.id == id)
        {
            return Ok(());
        }
        let client = self.memory_client(&target.environment)?;
        let action = MemoryAction::RevokeSourcePairing {
            target: target.clone(),
            id: id.clone(),
        };
        let requested_id = id.clone();
        self.memory_call(
            action,
            async move { client.revoke_source_pairing(&requested_id).await },
            move |ctrl, answer, cx| {
                if answer.is_ok() {
                    ctrl.memory
                        .pairing
                        .pairings
                        .retain(|pairing| pairing.id != id);
                    ctrl.run_memory(MemoryAction::ListSourcePairings { target }, cx);
                }
            },
            cx,
        );
        Ok(())
    }

    fn local_port(&self, environment: &EnvironmentId) -> u16 {
        self.environments
            .get(environment)
            .and_then(|env| port_of(&env.base_url))
            .unwrap_or_default()
    }

    /// Ask the node on this computer how it is; its answer, or launchd, says.
    fn check_node(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let environment = self
            .local_environment()
            .ok_or("No Theorem on this computer is connected.")?;
        let client = self.memory_client(&environment)?;
        let jobs = self.node_jobs.clone();
        let port = self.local_port(&environment);
        let remembered = self.stopped_node.clone();
        self.memory_call(
            MemoryAction::CheckNode,
            async move {
                let answered = client.list_adapters().await.is_ok();
                let view = tokio::task::spawn_blocking(move || {
                    // While it answers, only the job whose process answers is it.
                    let job = jobs
                        .find(port)
                        .filter(|job| !answered || jobs.is_serving(job, port))
                        .or_else(|| (!answered).then(|| jobs.stopped(&remembered, port))?);
                    let state = match &job {
                        _ if answered => NodeState::Running,
                        Some(job) if !jobs.is_loaded(job) => NodeState::Stopped,
                        _ => NodeState::Unreachable,
                    };
                    LocalNodeView { state, job }
                });
                Ok(view.await.ok())
            },
            |ctrl, answer, cx| {
                if let Ok(Some(view)) = answer {
                    ctrl.memory.node = Some(view);
                    ctrl.keep_checking_node(cx);
                }
            },
            cx,
        );
        Ok(())
    }

    fn control_node(&mut self, action: MemoryAction, cx: &mut Context<Self>) -> Result<(), String> {
        let job = self
            .memory
            .node
            .as_ref()
            .and_then(|node| node.job.clone())
            .ok_or("Platinum did not find the job that runs it.")?;
        let jobs = self.node_jobs.clone();
        let environment = self
            .local_environment()
            .ok_or("No Theorem on this computer is connected.")?;
        let port = self.local_port(&environment);
        let stopping = action == MemoryAction::StopNode;
        if stopping {
            self.memory.forget_source_pairing();
        }
        let remember = StoppedNode(stopping.then(|| (job.clone(), port)));
        self.memory_call(
            action,
            async move {
                tokio::task::spawn_blocking(move || {
                    if stopping {
                        jobs.stop(&job, port)
                    } else {
                        jobs.start(&job, port)
                    }
                })
                .await
                .unwrap_or_else(|err| Err(err.to_string()))
                .map_err(|detail| MemoryClientError::Problem {
                    status: 500,
                    code: "launchctl".into(),
                    detail,
                })
            },
            move |ctrl, answer, cx| {
                if answer.is_ok() {
                    let path = ctrl.profile_dir().join("stopped_node.json");
                    if let Err(err) = remember.save(&path) {
                        ctrl.last_error = Some(format!("That could not be saved ({err})."));
                    }
                    ctrl.stopped_node = remember;
                    if stopping && let Some(node) = &mut ctrl.memory.node {
                        node.state = NodeState::Stopped;
                        ctrl.memory.sources.offline = true;
                    }
                    ctrl.run_memory(MemoryAction::CheckNode, cx);
                }
            },
            cx,
        );
        Ok(())
    }

    fn keep_checking_node(&mut self, cx: &mut Context<Self>) {
        if self.memory.heartbeat {
            return;
        }
        self.memory.heartbeat = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(NODE_HEARTBEAT).await;
                let asked = this.update(cx, |ctrl, cx| {
                    if !ctrl.incognito.is_active() {
                        ctrl.run_memory(MemoryAction::CheckNode, cx);
                    }
                });
                if asked.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Show Sources in Settings, where the model setting also lives.
    pub fn open_sources_settings(&mut self, cx: &mut Context<Self>) {
        self.active_surface = ActiveSurface::Settings;
        self.sources_settings_requested = true;
        cx.notify();
    }

    // ---- Models off (§10) ----

    /// Put back the text of a message the owner refused because models are off.
    pub(crate) fn keep_refused_text(&mut self, thread: &ScopedThreadKey, text: &str) {
        if self
            .drafts
            .draft(thread)
            .is_none_or(|draft| draft.text.trim().is_empty())
        {
            self.drafts.set_text(thread, text);
        }
        self.memory
            .settings
            .get_or_insert_default()
            .generative_models_disabled = true;
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

async fn read_chosen(path: &std::path::Path) -> Result<Vec<u8>, MemoryClientError> {
    tokio::fs::read(path)
        .await
        .map_err(|err| MemoryClientError::Problem {
            status: 400,
            code: "unreadable_file".into(),
            detail: format!("{} could not be read ({err}).", file_name(path)),
        })
}

fn source_summary(wire: SourceConnectionView) -> SourceConnectionSummary {
    let counts = wire.counts;
    SourceConnectionSummary {
        status: match wire.status.as_str() {
            "active" => SourceStatus::Active,
            "paused" => SourceStatus::Paused,
            "disconnected" => SourceStatus::Disconnected,
            "stopped" => SourceStatus::Stopped,
            "erasing" => SourceStatus::Erasing,
            "error" => SourceStatus::Error,
            _ => SourceStatus::Unknown,
        },
        id: wire.id,
        adapter: wire.adapter,
        preset: wire.preset,
        account_ref: wire.account_ref,
        device_ref: wire.device_ref,
        keep_up_to_date: wire.keep_up_to_date,
        grant_revision: wire.grant_revision,
        policy_epoch: wire.policy_epoch,
        last_success_at: wire.last_success_at,
        covered_intervals: wire
            .covered_intervals
            .into_iter()
            .map(|c| CoverageInterval {
                start: c.start,
                end: c.end,
            })
            .collect(),
        gaps: wire
            .gaps
            .into_iter()
            .map(|g| CoverageGap {
                start: g.start,
                end: g.end,
                reason: g.reason,
            })
            .collect(),
        next_check_at: wire.next_check_at,
        processing_location: wire.processing_location,
        counts: StageCounts {
            read: counts.read,
            filed: counts.filed,
            searchable: counts.searchable,
            hypotheses_pending: counts.hypotheses_pending,
            applied: counts.applied,
            duplicate: counts.duplicate,
            excluded: counts.excluded,
            held: counts.held,
            quarantined: counts.quarantined,
            failed: counts.failed,
        },
        actionable_errors: wire
            .actionable_errors
            .into_iter()
            .map(|e| ActionableSourceError {
                code: e.code,
                message: e.message,
                retry_ref: e.retry_ref,
            })
            .collect(),
        last_run_id: wire.last_run_id,
        removal: None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_edit_keeps_the_kind_of_value() {
        use super::value_like;
        use serde_json::json;
        assert_eq!(value_like(&json!(true), "No"), Ok(json!(false)));
        assert_eq!(value_like(&json!(1.5), "2"), Ok(json!(2)));
        assert_eq!(value_like(&json!("Friday"), "5"), Ok(json!("5")));
        assert_eq!(value_like(&json!(["a"]), r#"["b"]"#), Ok(json!(["b"])));
        assert!(value_like(&json!(3), "soon").is_err());
        assert!(value_like(&json!(true), "maybe").is_err());
        assert!(value_like(&json!([1]), "1").is_err());
    }

    use super::*;

    #[test]
    fn a_server_that_is_not_on_this_computer_is_never_local_only() {
        assert_eq!(
            processing_mode_for(true, false),
            Ok(ProcessingMode::LocalOnly)
        );
        assert_eq!(
            processing_mode_for(true, true),
            Ok(ProcessingMode::HostedOptIn)
        );
        assert!(processing_mode_for(false, false).is_err());
    }

    #[test]
    fn a_restore_says_nothing_about_answers_it_had_none_of() {
        let said = |applied: u64, history: u64| {
            super::restored_words(
                &serde_json::from_value(serde_json::json!({
                    "restoredRevisions": 1, "skippedNewerLocal": 0, "preservedDeletions": 0,
                    "grantsRestored": 0,
                    "answersApplied": applied, "answersHistoryOnly": history
                }))
                .expect("restored"),
            )
        };
        assert_eq!(said(0, 0), "Restored 1 item. No permissions were restored.");
        assert!(said(2, 0).contains("Applied 2 earlier answers."));
        assert!(said(0, 3).contains("Kept 3 earlier answers as history."));
    }
}
