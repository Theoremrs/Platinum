//! Canonical thread/message projection, stream recovery, partial-snapshot safety,
//! multi-repository projects, and lossless unknown-part preservation
//! (`PTD-009`, `PTD-010`, `PTD-017`, `PTD-035`, `PTD-AT-06`, `PTD-AT-07`, `PTD-AT-15`).

use crate::drafts::ExecutionPermissionMode;
use crate::ids::{
    AccountId, AttemptId, EnvironmentId, MessageId, ModelId, PartId, ProjectId, ProviderDriverId,
    RepositoryId, RequestId, ResourceRef, Revision, RunId, ScopedThreadKey, SequenceCursor,
    ThreadId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Truthful run lifecycle phase distinguishing provider completion from settlement (`PTD-010`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    #[default]
    Idle,
    Accepted,
    ProviderActive,
    WaitingForUser,
    ProviderFinished,
    SettlementPending,
    Completed,
    Failed,
    Interrupted,
    Cancelled,
    UnknownOutcome,
}

impl RunPhase {
    /// Whether this phase represents live in-flight work.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Accepted
                | Self::ProviderActive
                | Self::WaitingForUser
                | Self::ProviderFinished
                | Self::SettlementPending
        )
    }
}

/// Speaker/actor for a conversation message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

/// Verbatim unknown rich message part preserved without flattening or loss (`PTD-009`, `PTD-AT-15`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownRichPart {
    pub kind: String,
    pub schema_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_ref: Option<String>,
    pub payload: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Explicit owner-confirmed delivery lifecycle for interactive approvals and questions (`P4-01`, `F06`, `F07`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "delivery_state", rename_all = "snake_case")]
pub enum RequestDeliveryState {
    /// Awaiting user action.
    #[default]
    Pending,
    /// Submitted to the owning Theorem environment; awaiting owner acknowledgement.
    Submitting {
        submitted_value: String,
        idempotency_key: String,
    },
    /// Submission failed, timed out, or disconnected before owner confirmation;
    /// preserves the exact `idempotency_key` so retrying the same choice is deduplicated.
    RetryableFailure {
        attempted_value: String,
        error: String,
        idempotency_key: String,
        attempt_count: u32,
    },
    /// Confirmed by the owning Theorem environment.
    Acknowledged {
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt_seq: Option<u64>,
    },
    /// Request expired on the owner before it could be decided.
    Expired { reason: String },
    /// Request was cancelled on the owner.
    Cancelled { reason: String },
}

impl RequestDeliveryState {
    #[must_use]
    pub const fn is_submitting(&self) -> bool {
        matches!(self, Self::Submitting { .. })
    }

    #[must_use]
    pub const fn is_resolved(&self) -> bool {
        matches!(
            self,
            Self::Acknowledged { .. } | Self::Expired { .. } | Self::Cancelled { .. }
        )
    }

    /// Return the preserved idempotency key when retrying the exact same value.
    #[must_use]
    pub fn retry_idempotency_key_for(&self, value: &str) -> Option<&str> {
        match self {
            Self::RetryableFailure {
                attempted_value,
                idempotency_key,
                ..
            } if attempted_value == value => Some(idempotency_key.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn failure_count(&self) -> u32 {
        match self {
            Self::RetryableFailure { attempt_count, .. } => *attempt_count,
            _ => 0,
        }
    }
}

/// Typed message parts supporting both T3-derived workflows and forward-compatible Theorem parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessagePart {
    Text {
        part_id: PartId,
        text: String,
    },
    Reasoning {
        part_id: PartId,
        summary: String,
        text: String,
    },
    ToolActivity {
        part_id: PartId,
        tool_name: String,
        status: String,
        detail: String,
    },
    CommandActivity {
        part_id: PartId,
        command: String,
        exit_code: Option<i32>,
        output_preview: String,
    },
    FileActivity {
        part_id: PartId,
        repository_id: Option<RepositoryId>,
        path: String,
        summary: String,
    },
    Plan {
        part_id: PartId,
        title: String,
        steps: Vec<String>,
    },
    Question {
        part_id: PartId,
        request_id: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
        prompt: String,
        options: Vec<String>,
        answered: Option<String>,
        #[serde(default)]
        delivery: RequestDeliveryState,
    },
    Approval {
        part_id: PartId,
        request_id: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
        action_summary: String,
        status: String,
        #[serde(default)]
        delivery: RequestDeliveryState,
    },
    SubagentActivity {
        part_id: PartId,
        agent_name: String,
        status: String,
        summary: String,
    },
    Attachment {
        part_id: PartId,
        name: String,
        mime_type: String,
        resource_ref: Option<ResourceRef>,
    },
    ErrorNotice {
        part_id: PartId,
        code: String,
        message: String,
        recoverable: bool,
    },
    /// Unrecognized rich part retained losslessly with original schema/payload/resource_ref.
    Unknown(UnknownRichPart),
}

impl MessagePart {
    /// Return plain text if this is a `Text` part.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    /// Return the preserved unknown rich part if unrecognized.
    pub fn as_unknown(&self) -> Option<&UnknownRichPart> {
        match self {
            Self::Unknown(part) => Some(part),
            _ => None,
        }
    }

    /// Return the effective delivery state for interactive `Question` / `Approval` parts,
    /// upgrading legacy pre-Pass-4 answered/decided JSON payloads cleanly.
    pub fn effective_delivery(&self) -> Option<RequestDeliveryState> {
        match self {
            Self::Question {
                answered, delivery, ..
            } => {
                if matches!(delivery, RequestDeliveryState::Pending)
                    && let Some(ans) = answered
                {
                    return Some(RequestDeliveryState::Acknowledged {
                        outcome: ans.clone(),
                        receipt_seq: None,
                    });
                }
                Some(delivery.clone())
            }
            Self::Approval {
                status, delivery, ..
            } => {
                if matches!(delivery, RequestDeliveryState::Pending)
                    && matches!(status.as_str(), "approved" | "denied" | "allowed")
                {
                    return Some(RequestDeliveryState::Acknowledged {
                        outcome: status.clone(),
                        receipt_seq: None,
                    });
                }
                Some(delivery.clone())
            }
            _ => None,
        }
    }
}

/// Canonical message inside a thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ThreadMessage {
    pub message_id: MessageId,
    pub role: MessageRole,
    pub run_id: Option<RunId>,
    pub attempt_id: Option<AttemptId>,
    pub created_at_unix_ms: i64,
    pub parts: Vec<MessagePart>,
}

impl ThreadMessage {
    /// Construct a canonical thread message.
    pub fn new(
        message_id: MessageId,
        role: MessageRole,
        run_id: Option<RunId>,
        attempt_id: Option<AttemptId>,
        created_at_unix_ms: i64,
        parts: Vec<MessagePart>,
    ) -> Self {
        Self {
            message_id,
            role,
            run_id,
            attempt_id,
            created_at_unix_ms,
            parts,
        }
    }

    /// Concatenate known text parts in order without discarding unknown parts.
    pub fn known_text(&self) -> String {
        self.parts
            .iter()
            .filter_map(MessagePart::as_text)
            .collect::<Vec<_>>()
            .join("")
    }

    /// Collect all preserved unknown rich parts in original order.
    pub fn unknown_parts(&self) -> Vec<&UnknownRichPart> {
        self.parts
            .iter()
            .filter_map(MessagePart::as_unknown)
            .collect()
    }
}

/// One repository root belonging to a multi-repository project (`PTD-017`, `PTD-AT-14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryRoot {
    pub repository_id: RepositoryId,
    pub label: String,
    pub path: PathBuf,
    pub is_primary: bool,
}

/// Project workspace grouping one or more real Git repositories (`PTD-017`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub project_id: ProjectId,
    pub environment_id: EnvironmentId,
    pub title: String,
    pub repositories: Vec<RepositoryRoot>,
}

/// Lifecycle state of a thread distinct from live run execution (`P3-04 #7`).
///
/// - `Active`: visible in the main project tree and ready for sends.
/// - `Settled`: completed/folded work that remains searchable and can be reactivated.
/// - `Archived`: hidden from active shelves and blocks new sends until explicitly restored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadLifecycleState {
    #[default]
    Active,
    Settled,
    Archived,
}

/// One in-thread text match returned by [`ThreadRecord::find_matches`] (`P3-04`, `P3-AT-10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadFindMatch {
    pub message_ix: usize,
    pub part_ix: usize,
    pub excerpt: String,
}

/// Summary and live state of a conversation thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ThreadRecord {
    pub key: ScopedThreadKey,
    pub project_id: ProjectId,
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    #[serde(default)]
    pub lifecycle: ThreadLifecycleState,
    #[serde(default)]
    pub permission_mode: ExecutionPermissionMode,
    pub unread: bool,
    pub revision: Revision,
    pub run_phase: RunPhase,
    pub active_run_id: Option<RunId>,
    pub selected_account_id: Option<AccountId>,
    pub selected_provider_driver: Option<ProviderDriverId>,
    pub selected_model_id: Option<ModelId>,
    pub applied_cursor: SequenceCursor,
    pub messages: Vec<ThreadMessage>,
}

impl ThreadRecord {
    /// Create an empty thread record in an environment and project.
    pub fn new(
        environment_id: EnvironmentId,
        project_id: ProjectId,
        thread_id: ThreadId,
        title: impl Into<String>,
    ) -> Self {
        Self {
            key: ScopedThreadKey::new(environment_id, thread_id),
            project_id,
            title: title.into(),
            pinned: false,
            archived: false,
            lifecycle: ThreadLifecycleState::Active,
            permission_mode: ExecutionPermissionMode::Supervised,
            unread: false,
            revision: Revision(0),
            run_phase: RunPhase::Idle,
            active_run_id: None,
            selected_account_id: None,
            selected_provider_driver: None,
            selected_model_id: None,
            applied_cursor: SequenceCursor(0),
            messages: Vec::new(),
        }
    }

    /// Whether this thread accepts new user sends (archived threads must be restored first).
    #[must_use]
    pub const fn accepts_new_sends(&self) -> bool {
        !self.archived && !matches!(self.lifecycle, ThreadLifecycleState::Archived)
    }

    /// Return all preserved unknown parts across this thread's messages.
    pub fn all_unknown_parts(&self) -> Vec<UnknownRichPart> {
        self.messages
            .iter()
            .flat_map(|msg| msg.unknown_parts().into_iter().cloned())
            .collect()
    }

    /// Return all known text concatenated across messages.
    pub fn combined_known_text(&self) -> String {
        self.messages
            .iter()
            .map(ThreadMessage::known_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Search inside all messages (including off-viewport / older messages) with
    /// case- and basic-accent-tolerant matching (`P3-AT-10`).
    pub fn find_matches(&self, query: &str) -> Vec<ThreadFindMatch> {
        let needle = fold_search_text(query);
        if needle.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for (message_ix, msg) in self.messages.iter().enumerate() {
            for (part_ix, part) in msg.parts.iter().enumerate() {
                let text = match part {
                    MessagePart::Text { text, .. } => text.as_str(),
                    MessagePart::Reasoning { text, .. } => text.as_str(),
                    MessagePart::ToolActivity { detail, .. } => detail.as_str(),
                    MessagePart::CommandActivity { output_preview, .. } => output_preview.as_str(),
                    MessagePart::FileActivity { path, .. } => path.as_str(),
                    MessagePart::Question { prompt, .. } => prompt.as_str(),
                    MessagePart::Approval { action_summary, .. } => action_summary.as_str(),
                    _ => "",
                };
                if !text.is_empty() && fold_search_text(text).contains(&needle) {
                    let excerpt = text.chars().take(120).collect::<String>();
                    matches.push(ThreadFindMatch {
                        message_ix,
                        part_ix,
                        excerpt,
                    });
                }
            }
        }
        matches
    }
}

/// Case- and common-diacritic-folding helper so accented history searches work reliably (`P3-AT-10`).
pub fn fold_search_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.trim().chars().flat_map(char::to_lowercase) {
        let mapped = match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// One ordered event delivered on a run stream (`PTD-010`, `PTD-AT-07`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamChunkEvent {
    /// 1-based monotonic stream sequence number owned by the server.
    pub sequence: u64,
    pub run_id: RunId,
    pub kind: StreamEventKind,
}

/// Semantic payload of a run stream event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEventKind {
    AssistantDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolStatus {
        tool_name: String,
        status: String,
        detail: String,
    },
    PhaseChanged {
        phase: RunPhase,
    },
    Completed,
    Failed {
        message: String,
    },
    Cancelled,
}

/// Ordered, idempotent stream reassembler that advances `applied_cursor` ONLY in
/// lockstep with contiguous applied data (`PTD-010`, `PTD-AT-07`).
///
/// Duplicates and already-applied sequences are ignored; out-of-order future events
/// are buffered until missing preceding sequences arrive (via replay/reconnect).
#[derive(Debug, Clone, Default)]
pub struct StreamProjector {
    expected_run_id: Option<RunId>,
    applied_cursor: SequenceCursor,
    buffered: BTreeMap<u64, StreamChunkEvent>,
    seen_sequences: BTreeSet<u64>,
    assistant_text: String,
    reasoning_text: String,
    phase: RunPhase,
    generation: u64,
}

impl StreamProjector {
    /// Create a fresh projector bound to a run and generation fence.
    pub fn for_run(run_id: RunId, generation: u64) -> Self {
        Self {
            expected_run_id: Some(run_id),
            applied_cursor: SequenceCursor(0),
            buffered: BTreeMap::new(),
            seen_sequences: BTreeSet::new(),
            assistant_text: String::new(),
            reasoning_text: String::new(),
            phase: RunPhase::Accepted,
            generation,
        }
    }

    /// Resume projection from a previously applied contiguous cursor after disconnect or
    /// app relaunch without duplicating earlier sequence chunks (`P4-AT-25`).
    pub fn resume_from_cursor(
        run_id: RunId,
        applied_cursor: SequenceCursor,
        prior_assistant_text: String,
        generation: u64,
    ) -> Self {
        let mut seen_sequences = BTreeSet::new();
        for s in 1..=applied_cursor.0 {
            seen_sequences.insert(s);
        }
        Self {
            expected_run_id: Some(run_id),
            applied_cursor,
            buffered: BTreeMap::new(),
            seen_sequences,
            assistant_text: prior_assistant_text,
            reasoning_text: String::new(),
            phase: RunPhase::ProviderActive,
            generation,
        }
    }

    /// Return the highest contiguously applied sequence cursor.
    #[must_use]
    pub fn applied_cursor(&self) -> SequenceCursor {
        self.applied_cursor
    }

    /// Return the next sequence needed to resume cleanly (`after_seq = applied_cursor`).
    #[must_use]
    pub fn resume_after_seq(&self) -> u64 {
        self.applied_cursor.value()
    }

    /// Return the generation fence of this observer.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Return assembled assistant text applied contiguously so far.
    pub fn assistant_text(&self) -> &str {
        &self.assistant_text
    }

    /// Return assembled reasoning text applied contiguously so far.
    pub fn reasoning_text(&self) -> &str {
        &self.reasoning_text
    }

    /// Return current run phase.
    #[must_use]
    pub fn phase(&self) -> RunPhase {
        self.phase
    }

    /// Whether there are buffered out-of-order events waiting on a missing earlier sequence.
    #[must_use]
    pub fn has_gap(&self) -> bool {
        !self.buffered.is_empty()
    }

    /// Ingest a stream event tagged with its observer `generation`.
    ///
    /// Stale generations, mismatched runs, and duplicate sequences are ignored cleanly.
    /// Returns the number of contiguous events applied in this call.
    pub fn ingest(&mut self, generation: u64, event: StreamChunkEvent) -> usize {
        if generation != self.generation {
            return 0;
        }
        if let Some(expected) = &self.expected_run_id
            && &event.run_id != expected
        {
            return 0;
        }
        if event.sequence == 0 || event.sequence <= self.applied_cursor.value() {
            return 0;
        }
        if !self.seen_sequences.insert(event.sequence) {
            return 0;
        }
        self.buffered.insert(event.sequence, event);
        self.drain_contiguous()
    }

    fn drain_contiguous(&mut self) -> usize {
        let mut applied = 0;
        loop {
            let next_seq = self.applied_cursor.value().saturating_add(1);
            let Some(event) = self.buffered.remove(&next_seq) else {
                break;
            };
            match event.kind {
                StreamEventKind::AssistantDelta { text } => {
                    self.phase = RunPhase::ProviderActive;
                    self.assistant_text.push_str(&text);
                }
                StreamEventKind::ReasoningDelta { text } => {
                    self.phase = RunPhase::ProviderActive;
                    self.reasoning_text.push_str(&text);
                }
                StreamEventKind::ToolStatus { .. } => {
                    self.phase = RunPhase::ProviderActive;
                }
                StreamEventKind::PhaseChanged { phase } => {
                    self.phase = phase;
                }
                StreamEventKind::Completed => {
                    self.phase = RunPhase::Completed;
                }
                StreamEventKind::Failed { .. } => {
                    self.phase = RunPhase::Failed;
                }
                StreamEventKind::Cancelled => {
                    self.phase = RunPhase::Cancelled;
                }
            }
            self.applied_cursor = SequenceCursor(next_seq);
            applied += 1;
        }
        applied
    }
}

/// Client projection of threads and projects enforcing partial-snapshot safety (`PTD-010`, `PTD-AT-06`).
///
/// Applying a bounded/partial shell snapshot NEVER deletes threads absent from that
/// snapshot; only explicit owner-confirmed deletion removes a thread.
#[derive(Debug, Clone, Default)]
pub struct ThreadCatalog {
    projects: BTreeMap<ProjectId, ProjectRecord>,
    threads: BTreeMap<ScopedThreadKey, ThreadRecord>,
    shell_visible_keys: BTreeSet<ScopedThreadKey>,
}

impl ThreadCatalog {
    /// Create an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Upsert a project record (retaining multi-repository roots).
    pub fn upsert_project(&mut self, project: ProjectRecord) {
        self.projects.insert(project.project_id.clone(), project);
    }

    /// Read all known projects.
    pub fn projects(&self) -> impl Iterator<Item = &ProjectRecord> {
        self.projects.values()
    }

    /// Read one project by ID.
    pub fn project(&self, project_id: &ProjectId) -> Option<&ProjectRecord> {
        self.projects.get(project_id)
    }

    /// Apply a potentially partial shell snapshot (`PTD-010`, `PTD-AT-06`).
    ///
    /// Threads omitted from `snapshot_threads` remain preserved in the catalog so
    /// search/open can still reach them and no false deletion occurs.
    pub fn apply_partial_snapshot(&mut self, snapshot_threads: Vec<ThreadRecord>) {
        self.shell_visible_keys.clear();
        for thread in snapshot_threads {
            self.shell_visible_keys.insert(thread.key.clone());
            self.threads.insert(thread.key.clone(), thread);
        }
    }

    /// Upsert a single thread fetched via search, open, or create.
    pub fn upsert_thread(&mut self, thread: ThreadRecord) {
        self.shell_visible_keys.insert(thread.key.clone());
        self.threads.insert(thread.key.clone(), thread);
    }

    /// Remove a thread ONLY after an explicit owner deletion confirmation (`PTD-AT-06`).
    pub fn remove_deleted_thread(&mut self, key: &ScopedThreadKey) -> Option<ThreadRecord> {
        self.shell_visible_keys.remove(key);
        self.threads.remove(key)
    }

    /// Archive or unarchive a thread without stopping active work or deleting it (`PTD-017`, `P3-04 #7`).
    pub fn set_archived(&mut self, key: &ScopedThreadKey, archived: bool) -> bool {
        if let Some(thread) = self.threads.get_mut(key) {
            thread.archived = archived;
            thread.lifecycle = if archived {
                ThreadLifecycleState::Archived
            } else {
                ThreadLifecycleState::Active
            };
            true
        } else {
            false
        }
    }

    /// Settle or reactivate a thread distinct from archiving (`P3-04 #7`).
    /// Settled history stays searchable; reactivating brings it back to Active.
    pub fn set_settled(&mut self, key: &ScopedThreadKey, settled: bool) -> bool {
        if let Some(thread) = self.threads.get_mut(key) {
            if thread.archived {
                return false;
            }
            thread.lifecycle = if settled {
                ThreadLifecycleState::Settled
            } else {
                ThreadLifecycleState::Active
            };
            true
        } else {
            false
        }
    }

    /// Rename a thread in place while preserving its stable [`ScopedThreadKey`].
    pub fn rename_thread(&mut self, key: &ScopedThreadKey, title: impl Into<String>) -> bool {
        let title = title.into();
        if title.trim().is_empty() {
            return false;
        }
        if let Some(thread) = self.threads.get_mut(key) {
            thread.title = title;
            true
        } else {
            false
        }
    }

    /// Pin or unpin a thread.
    pub fn set_pinned(&mut self, key: &ScopedThreadKey, pinned: bool) -> bool {
        if let Some(thread) = self.threads.get_mut(key) {
            thread.pinned = pinned;
            true
        } else {
            false
        }
    }

    /// Update a project's display title without changing its stable [`ProjectId`].
    pub fn rename_project(&mut self, project_id: &ProjectId, title: impl Into<String>) -> bool {
        let title = title.into();
        if title.trim().is_empty() {
            return false;
        }
        if let Some(project) = self.projects.get_mut(project_id) {
            project.title = title;
            true
        } else {
            false
        }
    }

    /// Read one thread by scoped key.
    pub fn thread(&self, key: &ScopedThreadKey) -> Option<&ThreadRecord> {
        self.threads.get(key)
    }

    /// Mutably access one thread by scoped key.
    pub fn thread_mut(&mut self, key: &ScopedThreadKey) -> Option<&mut ThreadRecord> {
        self.threads.get_mut(key)
    }

    /// Return threads currently listed in the sidebar shell snapshot.
    pub fn shell_threads(&self) -> Vec<&ThreadRecord> {
        self.threads
            .values()
            .filter(|t| self.shell_visible_keys.contains(&t.key) && !t.archived)
            .collect()
    }

    /// Search across all known threads (including settled/omitted history AND message content,
    /// with case- and diacritic-tolerant matching, `P3-04 #4`, `P3-AT-10`).
    pub fn search_threads(&self, query: &str) -> Vec<&ThreadRecord> {
        let needle = fold_search_text(query);
        self.threads
            .values()
            .filter(|t| {
                needle.is_empty()
                    || fold_search_text(&t.title).contains(&needle)
                    || fold_search_text(t.key.thread_id.as_str()).contains(&needle)
                    || !t.find_matches(query).is_empty()
            })
            .collect()
    }

    /// Return all known threads.
    pub fn all_threads(&self) -> impl Iterator<Item = &ThreadRecord> {
        self.threads.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stream_projector_handles_reordered_duplicate_chunks_and_cursor_lockstep() {
        let run = RunId::new("run-1");
        let mut proj = StreamProjector::for_run(run.clone(), 1);
        let chunks = ["[0]", "[1]", "[2]", "[3]"];

        // Deliver out of order: 3, 1, 1 (dup), 4 (complete), 2.
        assert_eq!(
            proj.ingest(
                1,
                StreamChunkEvent {
                    sequence: 3,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: chunks[2].into()
                    }
                }
            ),
            0
        );
        assert_eq!(proj.applied_cursor(), SequenceCursor(0));
        assert!(proj.has_gap());

        assert_eq!(
            proj.ingest(
                1,
                StreamChunkEvent {
                    sequence: 1,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: chunks[0].into()
                    }
                }
            ),
            1
        );
        assert_eq!(proj.applied_cursor(), SequenceCursor(1));
        assert_eq!(proj.assistant_text(), "[0]");

        // Duplicate sequence 1 ignored.
        assert_eq!(
            proj.ingest(
                1,
                StreamChunkEvent {
                    sequence: 1,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: chunks[0].into()
                    }
                }
            ),
            0
        );
        assert_eq!(proj.assistant_text(), "[0]");

        // Stale generation ignored.
        assert_eq!(
            proj.ingest(
                99,
                StreamChunkEvent {
                    sequence: 2,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: "WRONG".into()
                    }
                }
            ),
            0
        );

        // Deliver seq 4 and seq 5 (completed), then close gap at seq 2.
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 4,
                run_id: run.clone(),
                kind: StreamEventKind::AssistantDelta {
                    text: chunks[3].into(),
                },
            },
        );
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 5,
                run_id: run.clone(),
                kind: StreamEventKind::Completed,
            },
        );
        assert_eq!(proj.applied_cursor(), SequenceCursor(1));

        let drained = proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 2,
                run_id: run,
                kind: StreamEventKind::AssistantDelta {
                    text: chunks[1].into(),
                },
            },
        );
        assert_eq!(drained, 4);
        assert_eq!(proj.applied_cursor(), SequenceCursor(5));
        assert_eq!(proj.assistant_text(), "[0][1][2][3]");
        assert_eq!(proj.phase(), RunPhase::Completed);
        assert!(!proj.has_gap());
    }

    #[test]
    fn partial_snapshot_never_deletes_omitted_threads() {
        let mut catalog = ThreadCatalog::new();
        let env = EnvironmentId::new("local");
        let project = ProjectId::new("proj-1");
        let t_vis = ThreadRecord::new(env.clone(), project.clone(), ThreadId::new("t1"), "visible");
        let t_omit = ThreadRecord::new(env, project, ThreadId::new("t2"), "omitted");
        catalog.upsert_thread(t_vis.clone());
        catalog.upsert_thread(t_omit.clone());

        catalog.apply_partial_snapshot(vec![t_vis]);
        assert_eq!(catalog.shell_threads().len(), 1);
        assert_eq!(catalog.search_threads("omitted").len(), 1);
        assert!(catalog.thread(&t_omit.key).is_some());
    }

    #[test]
    fn unknown_rich_parts_round_trip_without_loss() {
        let part = UnknownRichPart {
            kind: "future.rich.0".into(),
            schema_version: 100,
            resource_ref: Some("object:42".into()),
            payload: json!({"values": [0, null, "保留", {"unknown": true}]}),
            extra: Map::new(),
        };
        let msg = ThreadMessage {
            message_id: MessageId::new("m1"),
            role: MessageRole::Assistant,
            run_id: None,
            attempt_id: None,
            created_at_unix_ms: 0,
            parts: vec![
                MessagePart::Text {
                    part_id: PartId::new("p-text"),
                    text: "Visible known text".into(),
                },
                MessagePart::Unknown(part.clone()),
            ],
        };
        let encoded = serde_json::to_string(&msg).expect("serialize");
        let decoded: ThreadMessage = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded.known_text(), "Visible known text");
        assert_eq!(decoded.unknown_parts(), vec![&part]);
    }
}
