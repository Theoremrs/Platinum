//! Per-thread native prompt drafts, IME composition fencing, captured voice
//! completion routing, execution permission modes, queued follow-up prompts,
//! prompt recall, and typed file context bindings (`PTD-011`, `PTD-AT-08`,
//! `P3-05`, `P3-08`).

use crate::file_context::FileContextBinding;
use crate::ids::{AccountId, EnvironmentId, ModelId, ScopedThreadKey};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Execution & permission mode for a thread or queued turn (`T3-MODES`, `P3-05 #10`).
///
/// Model selection, permission mode, and individual approval prompts are distinct
/// controls. Pending/queued turns capture their mode at admission and never inherit
/// a later change on another thread.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionPermissionMode {
    /// Ask before commands and file edits (safest default).
    #[default]
    Supervised,
    /// Automatically accept file edits; still ask before running shell commands.
    AutoAcceptEdits,
    /// Provider risk-reviewed execution (falls back to Supervised if unsupported).
    Auto,
    /// Execute without approval prompts when permitted by policy ceiling.
    FullAccess,
}

impl ExecutionPermissionMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Supervised => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Supervised => "Supervised",
            Self::AutoAcceptEdits => "Auto edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub const fn all() -> [Self; 4] {
        [
            Self::Supervised,
            Self::AutoAcceptEdits,
            Self::Auto,
            Self::FullAccess,
        ]
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Supervised => Self::AutoAcceptEdits,
            Self::AutoAcceptEdits => Self::Auto,
            Self::Auto => Self::FullAccess,
            Self::FullAccess => Self::Supervised,
        }
    }

    /// Clamp a requested mode against an environment/policy ceiling (`T3-Mode-Limit`).
    pub fn clamp_to_ceiling(self, ceiling: Self) -> Self {
        if self > ceiling { ceiling } else { self }
    }
}

/// Reasoning effort chosen in the composer footer (`PTD-011`). The owner settles it
/// against the bound model: applied, the nearest level the model lists, or unsupported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Low,
    #[default]
    Medium,
    High,
}

impl ReasoningEffort {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }

    /// The level's name in the owner's turn `effort` option (`theorem_surface_contracts::Effort`).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Low,
        }
    }
}

/// Active text selection range (character offsets) inside a draft.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSelection {
    pub start: usize,
    pub end: usize,
}

impl TextSelection {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// Native prompt attachment bound to one draft (ordinary file/image OR typed file context).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub attachment_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    /// Optional revision- and root-bound file context metadata (`P3-08`).
    /// Legacy label-only chips keep `None` without claiming revision guarantees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_binding: Option<FileContextBinding>,
}

impl DraftAttachment {
    pub fn simple(
        attachment_id: impl Into<String>,
        file_name: impl Into<String>,
        mime_type: impl Into<String>,
        size_bytes: u64,
    ) -> Self {
        Self {
            attachment_id: attachment_id.into(),
            file_name: file_name.into(),
            mime_type: mime_type.into(),
            size_bytes,
            context_binding: None,
        }
    }

    pub fn with_context_binding(mut self, binding: FileContextBinding) -> Self {
        self.context_binding = Some(binding);
        self
    }
}

/// A queued follow-up prompt captured with its exact execution target, model, account,
/// permission mode, and typed attachments (`P3-05 #9`, `P3-05 #10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    pub queue_id: String,
    pub text: String,
    pub attachments: Vec<DraftAttachment>,
    pub target_environment: EnvironmentId,
    pub model_id: ModelId,
    pub account_id: AccountId,
    pub permission_mode: ExecutionPermissionMode,
    pub created_at_unix_ms: i64,
}

/// State of a single thread's unsent native prompt draft.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDraft {
    pub text: String,
    pub selection: TextSelection,
    pub ime_preedit: Option<String>,
    pub attachments: Vec<DraftAttachment>,
    /// Queued follow-up prompts waiting for the current turn to settle (or explicit steer).
    #[serde(default)]
    pub queued_prompts: Vec<QueuedPrompt>,
    /// Recently sent prompt texts for `ArrowUp` prompt recall inside this thread.
    #[serde(default)]
    pub recall_history: Vec<String>,
}

impl ThreadDraft {
    /// Whether pressing Enter should submit the draft.
    ///
    /// Enter MUST NOT submit while IME composition is active (`PTD-011`, `PTD-AT-08`).
    #[must_use]
    pub fn allows_enter_send(&self) -> bool {
        self.ime_preedit.is_none() && (!self.text.trim().is_empty() || !self.attachments.is_empty())
    }
}

/// Captured voice dictation session bound to its originating draft scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceCaptureHandle {
    pub capture_id: u64,
    pub target_thread: ScopedThreadKey,
    pub cancelled: bool,
    pub completed: bool,
}

/// Outcome of releasing or delivering a voice completion callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceDeliveryOutcome {
    /// Appended text to the captured original draft (never the active selection).
    InsertedInto { target: ScopedThreadKey },
    /// Discarded because the capture was explicitly cancelled before completion.
    DiscardedCancelled,
    /// Ignored because the capture handle was unknown or already finished.
    IgnoredStale,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedDrafts {
    schema_version: u32,
    entries: Vec<(ScopedThreadKey, ThreadDraft)>,
}

/// Owns all per-thread drafts, IME composition state, queued prompts, prompt recall,
/// and captured voice/async-attachment routing.
#[derive(Debug, Clone, Default)]
pub struct DraftStore {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    drafts: BTreeMap<ScopedThreadKey, ThreadDraft>,
    ephemeral_mode: bool,
    ephemeral_threads: BTreeSet<ScopedThreadKey>,
    active_thread: Option<ScopedThreadKey>,
    next_capture_id: u64,
    voice_captures: BTreeMap<u64, VoiceCaptureHandle>,
    recall_cursors: BTreeMap<ScopedThreadKey, usize>,
}

impl DraftStore {
    /// Create an empty in-memory draft store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open or initialize a disk-backed draft store preserving unsent drafts and queues across restart.
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let mut store = Self::new();
        let (parsed, quarantined) = load_or_quarantine::<PersistedDrafts>(&path);
        store.storage_path = Some(path);
        store.quarantined = quarantined;
        for (key, mut draft) in parsed.entries {
            draft.ime_preedit = None;
            store.drafts.insert(key, draft);
        }
        store
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Enable or disable ephemeral (Incognito) mode (`§9.2`, `M09`).
    ///
    /// While active, no operation writes to `drafts.json`, and every thread touched
    /// during the session is tracked for clean in-memory teardown on close.
    pub fn set_ephemeral_mode(&mut self, active: bool) {
        self.ephemeral_mode = active;
    }

    fn note_ephemeral_if_active(&mut self, target: &ScopedThreadKey) {
        if self.ephemeral_mode {
            self.ephemeral_threads.insert(target.clone());
        }
    }

    /// Mark a thread as ephemeral (Incognito) so its drafts, queues, and recall history
    /// NEVER flush to `drafts.json` (`§9.2`, `M09`).
    pub fn mark_ephemeral_thread(&mut self, target: ScopedThreadKey) {
        self.ephemeral_threads.insert(target);
        if !self.ephemeral_mode {
            self.flush();
        }
    }

    /// Remove all ephemeral (Incognito) thread drafts, queues, and recall cursors from memory
    /// without touching `drafts.json` when no durable state changed.
    pub fn purge_ephemeral_threads(&mut self) -> usize {
        let keys: Vec<ScopedThreadKey> = self.ephemeral_threads.iter().cloned().collect();
        let mut purged = 0;
        for key in &keys {
            let removed_draft = self.drafts.remove(key).is_some();
            self.recall_cursors.remove(key);
            if self.active_thread.as_ref() == Some(key) {
                self.active_thread = None;
            }
            if removed_draft {
                purged += 1;
            }
        }
        self.ephemeral_threads.clear();
        self.ephemeral_mode = false;
        purged
    }

    /// Set the currently focused/selected thread in the UI.
    pub fn set_active_thread(&mut self, target: ScopedThreadKey) {
        self.note_ephemeral_if_active(&target);
        self.drafts.entry(target.clone()).or_default();
        self.active_thread = Some(target);
    }

    pub fn active_thread(&self) -> Option<&ScopedThreadKey> {
        self.active_thread.as_ref()
    }

    pub fn draft(&self, target: &ScopedThreadKey) -> Option<&ThreadDraft> {
        self.drafts.get(target)
    }

    pub fn all_drafts(&self) -> &BTreeMap<ScopedThreadKey, ThreadDraft> {
        &self.drafts
    }

    /// Replace a thread's draft text (clamping selection to valid bounds).
    pub fn set_text(&mut self, target: &ScopedThreadKey, text: impl Into<String>) {
        self.note_ephemeral_if_active(target);
        let text = text.into();
        let len = text.chars().count();
        let entry = self.drafts.entry(target.clone()).or_default();
        entry.text = text;
        entry.selection.start = entry.selection.start.min(len);
        entry.selection.end = entry.selection.end.min(len);
        self.recall_cursors.remove(target);
        self.flush();
    }

    pub fn set_selection(&mut self, target: &ScopedThreadKey, selection: TextSelection) {
        let entry = self.drafts.entry(target.clone()).or_default();
        let len = entry.text.chars().count();
        entry.selection = TextSelection::new(selection.start.min(len), selection.end.min(len));
    }

    pub fn begin_ime(&mut self, target: &ScopedThreadKey, preedit: impl Into<String>) {
        let entry = self.drafts.entry(target.clone()).or_default();
        entry.ime_preedit = Some(preedit.into());
    }

    pub fn commit_ime(&mut self, target: &ScopedThreadKey) -> Option<String> {
        let entry = self.drafts.entry(target.clone()).or_default();
        let committed = entry.ime_preedit.take()?;
        entry.text.push_str(&committed);
        let len = entry.text.chars().count();
        entry.selection = TextSelection::new(len, len);
        self.flush();
        Some(committed)
    }

    pub fn cancel_ime(&mut self, target: &ScopedThreadKey) {
        if let Some(entry) = self.drafts.get_mut(target) {
            entry.ime_preedit = None;
        }
    }

    pub fn evaluate_enter(&self, target: &ScopedThreadKey) -> Option<String> {
        let entry = self.drafts.get(target)?;
        if entry.allows_enter_send() {
            Some(entry.text.clone())
        } else {
            None
        }
    }

    /// Take and clear the draft text/attachments once the turn sent from it is accepted,
    /// recording the sent prompt in recall history. A draft holding other text is a later
    /// draft, not the one `sent_text` came from, and stays as the user left it.
    pub fn take_for_send(
        &mut self,
        target: &ScopedThreadKey,
        sent_text: &str,
    ) -> Option<(String, Vec<DraftAttachment>)> {
        let entry = self.drafts.get_mut(target)?;
        if !entry.allows_enter_send() || entry.text.trim() != sent_text.trim() {
            return None;
        }
        let text = std::mem::take(&mut entry.text);
        let attachments = std::mem::take(&mut entry.attachments);
        if !text.trim().is_empty() {
            entry.recall_history.push(text.clone());
            if entry.recall_history.len() > 50 {
                entry.recall_history.remove(0);
            }
        }
        entry.selection = TextSelection::default();
        self.recall_cursors.remove(target);
        self.flush();
        Some((text, attachments))
    }

    /// Attach a file/context item to a specific thread's draft (bound to `target`, never active selection).
    pub fn add_attachment(&mut self, target: &ScopedThreadKey, attachment: DraftAttachment) {
        self.note_ephemeral_if_active(target);
        self.drafts
            .entry(target.clone())
            .or_default()
            .attachments
            .push(attachment);
        self.flush();
    }

    /// Remove an attachment chip from a thread's draft without touching the source file.
    pub fn remove_attachment(&mut self, target: &ScopedThreadKey, attachment_id: &str) -> bool {
        let Some(entry) = self.drafts.get_mut(target) else {
            return false;
        };
        let before = entry.attachments.len();
        entry
            .attachments
            .retain(|a| a.attachment_id != attachment_id);
        let removed = entry.attachments.len() != before;
        if removed {
            self.flush();
        }
        removed
    }

    /// Enqueue a follow-up prompt capturing its exact model/account/mode/target/attachments (`P3-05 #9`).
    pub fn enqueue_prompt(&mut self, target: &ScopedThreadKey, queued: QueuedPrompt) {
        self.note_ephemeral_if_active(target);
        self.drafts
            .entry(target.clone())
            .or_default()
            .queued_prompts
            .push(queued);
        self.flush();
    }

    /// Edit a queued prompt's text IN PLACE without replacing the active draft (`P3-AT-12`).
    pub fn edit_queued_prompt(
        &mut self,
        target: &ScopedThreadKey,
        queue_id: &str,
        new_text: impl Into<String>,
    ) -> bool {
        let Some(entry) = self.drafts.get_mut(target) else {
            return false;
        };
        if let Some(q) = entry
            .queued_prompts
            .iter_mut()
            .find(|q| q.queue_id == queue_id)
        {
            q.text = new_text.into();
            self.flush();
            true
        } else {
            false
        }
    }

    /// Remove a queued prompt without touching the active draft (`P3-AT-12`).
    pub fn remove_queued_prompt(
        &mut self,
        target: &ScopedThreadKey,
        queue_id: &str,
    ) -> Option<QueuedPrompt> {
        let entry = self.drafts.get_mut(target)?;
        let pos = entry
            .queued_prompts
            .iter()
            .position(|q| q.queue_id == queue_id)?;
        let removed = entry.queued_prompts.remove(pos);
        self.flush();
        Some(removed)
    }

    /// Pop the oldest queued prompt when a running turn settles or is explicitly steered.
    pub fn pop_next_queued(&mut self, target: &ScopedThreadKey) -> Option<QueuedPrompt> {
        let entry = self.drafts.get_mut(target)?;
        if entry.queued_prompts.is_empty() {
            return None;
        }
        let next = entry.queued_prompts.remove(0);
        self.flush();
        Some(next)
    }

    pub fn queued_prompts(&self, target: &ScopedThreadKey) -> &[QueuedPrompt] {
        self.drafts
            .get(target)
            .map(|d| d.queued_prompts.as_slice())
            .unwrap_or(&[])
    }

    /// Recall the previous sent prompt for `ArrowUp` when the composer is empty (`P3-05 #9`).
    pub fn recall_previous_prompt(&mut self, target: &ScopedThreadKey) -> Option<String> {
        let history_len = self.drafts.get(target)?.recall_history.len();
        if history_len == 0 {
            return None;
        }
        let next_ix = match self.recall_cursors.get(target).copied() {
            None => history_len - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.recall_cursors.insert(target.clone(), next_ix);
        let text = self
            .drafts
            .get(target)?
            .recall_history
            .get(next_ix)?
            .clone();
        if let Some(draft) = self.drafts.get_mut(target) {
            draft.text = text.clone();
            let len = text.chars().count();
            draft.selection = TextSelection::new(len, len);
        }
        self.flush();
        Some(text)
    }

    /// Start voice capture, locking the destination draft identity at capture start (`PTD-011`).
    pub fn begin_voice_capture(&mut self, target: ScopedThreadKey) -> u64 {
        self.next_capture_id = self.next_capture_id.saturating_add(1);
        let capture_id = self.next_capture_id;
        self.drafts.entry(target.clone()).or_default();
        self.voice_captures.insert(
            capture_id,
            VoiceCaptureHandle {
                capture_id,
                target_thread: target,
                cancelled: false,
                completed: false,
            },
        );
        capture_id
    }

    /// Cancel an active voice capture so any late transcription callback is discarded (`PTD-P05`).
    pub fn cancel_voice_capture(&mut self, capture_id: u64) -> bool {
        if let Some(handle) = self.voice_captures.get_mut(&capture_id)
            && !handle.completed
        {
            handle.cancelled = true;
            return true;
        }
        false
    }

    /// Deliver a voice transcription result using the captured destination identity.
    ///
    /// Never routes to `active_thread`; never implicitly sends.
    pub fn complete_voice_capture(
        &mut self,
        capture_id: u64,
        transcript: &str,
    ) -> VoiceDeliveryOutcome {
        let Some(handle) = self.voice_captures.get_mut(&capture_id) else {
            return VoiceDeliveryOutcome::IgnoredStale;
        };
        if handle.completed {
            return VoiceDeliveryOutcome::IgnoredStale;
        }
        handle.completed = true;
        if handle.cancelled {
            return VoiceDeliveryOutcome::DiscardedCancelled;
        }
        let target = handle.target_thread.clone();
        self.note_ephemeral_if_active(&target);
        let draft = self.drafts.entry(target.clone()).or_default();
        draft.text.push_str(transcript);
        let len = draft.text.chars().count();
        draft.selection = TextSelection::new(len, len);
        self.flush();
        VoiceDeliveryOutcome::InsertedInto { target }
    }

    fn flush(&self) {
        if self.ephemeral_mode {
            return;
        }
        let Some(ref path) = self.storage_path else {
            return;
        };
        let persisted = PersistedDrafts {
            schema_version: 1,
            entries: self
                .drafts
                .iter()
                .filter(|(k, d)| {
                    !self.ephemeral_threads.contains(*k)
                        && (!d.text.is_empty()
                            || !d.attachments.is_empty()
                            || !d.queued_prompts.is_empty()
                            || !d.recall_history.is_empty())
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = atomic_write(path, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{EnvironmentId, ThreadId};
    use tempfile::tempdir;

    fn key(name: &str) -> ScopedThreadKey {
        ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new(name))
    }

    #[test]
    fn a_draft_is_consumed_only_by_the_turn_sent_from_it() {
        let mut store = DraftStore::new();
        let a = key("A");
        store.set_text(&a, "Next idea");
        // An older turn (retried after its answer was lost) carried other text.
        assert_eq!(store.take_for_send(&a, "Release with the plan"), None);
        assert_eq!(store.draft(&a).map(|d| d.text.as_str()), Some("Next idea"));

        // The turn sent from this draft consumes it and enters recall history.
        assert_eq!(
            store.take_for_send(&a, "Next idea").map(|(text, _)| text),
            Some("Next idea".to_string())
        );
        assert_eq!(store.draft(&a).map(|d| d.text.as_str()), Some(""));
    }

    #[test]
    fn ime_enter_does_not_send_and_late_voice_routes_to_original_draft() {
        let mut store = DraftStore::new();
        let a = key("A");
        let b = key("B");
        store.set_text(&a, "A:");
        store.set_text(&b, "B:");

        store.set_active_thread(a.clone());
        let capture_id = store.begin_voice_capture(a.clone());

        store.set_active_thread(b.clone());
        store.begin_ime(&b, "入力");
        assert_eq!(store.evaluate_enter(&b), None, "IME Enter must not send");

        assert_eq!(store.commit_ime(&b).as_deref(), Some("入力"));
        assert_eq!(
            store.complete_voice_capture(capture_id, "spoken"),
            VoiceDeliveryOutcome::InsertedInto { target: a.clone() }
        );

        assert_eq!(store.draft(&a).expect("A").text, "A:spoken");
        assert_eq!(store.draft(&b).expect("B").text, "B:入力");
        assert_eq!(store.evaluate_enter(&b).as_deref(), Some("B:入力"));
    }

    #[test]
    fn cancelled_voice_capture_discards_late_completion() {
        let mut store = DraftStore::new();
        let a = key("A");
        store.set_text(&a, "start:");
        let capture_id = store.begin_voice_capture(a.clone());
        assert!(store.cancel_voice_capture(capture_id));
        assert_eq!(
            store.complete_voice_capture(capture_id, "must-not-appear"),
            VoiceDeliveryOutcome::DiscardedCancelled
        );
        assert_eq!(store.draft(&a).expect("A").text, "start:");
    }

    #[test]
    fn queued_prompt_edit_and_removal_preserve_active_draft_and_persist() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("drafts.json");
        let a = key("A");

        {
            let mut store = DraftStore::open(&path);
            store.set_text(&a, "current work-in-progress draft");
            store.enqueue_prompt(
                &a,
                QueuedPrompt {
                    queue_id: "q-1".to_string(),
                    text: "follow-up one".to_string(),
                    attachments: Vec::new(),
                    target_environment: EnvironmentId::new("local"),
                    model_id: ModelId::new("claude-sonnet-4"),
                    account_id: AccountId::new("acct-1"),
                    permission_mode: ExecutionPermissionMode::AutoAcceptEdits,
                    created_at_unix_ms: 100,
                },
            );
            assert!(store.edit_queued_prompt(&a, "q-1", "follow-up edited"));
            assert_eq!(
                store.draft(&a).expect("draft").text,
                "current work-in-progress draft",
                "editing queued prompt must never clobber active draft"
            );
        }

        let mut reopened = DraftStore::open(&path);
        assert_eq!(
            reopened.draft(&a).expect("reopened draft").text,
            "current work-in-progress draft"
        );
        assert_eq!(reopened.queued_prompts(&a).len(), 1);
        assert_eq!(reopened.queued_prompts(&a)[0].text, "follow-up edited");
        assert_eq!(
            reopened.queued_prompts(&a)[0].permission_mode,
            ExecutionPermissionMode::AutoAcceptEdits
        );

        let removed = reopened.remove_queued_prompt(&a, "q-1").expect("removed");
        assert_eq!(removed.text, "follow-up edited");
        assert_eq!(
            reopened.draft(&a).expect("draft still intact").text,
            "current work-in-progress draft"
        );
    }

    #[test]
    fn permission_mode_clamps_to_policy_ceiling() {
        assert_eq!(
            ExecutionPermissionMode::FullAccess
                .clamp_to_ceiling(ExecutionPermissionMode::AutoAcceptEdits),
            ExecutionPermissionMode::AutoAcceptEdits
        );
        assert_eq!(
            ExecutionPermissionMode::Supervised
                .clamp_to_ceiling(ExecutionPermissionMode::FullAccess),
            ExecutionPermissionMode::Supervised
        );
    }

    #[test]
    fn incognito_drafts_never_persist_to_disk_and_purge_on_close() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("drafts.json");
        let normal = key("normal-thread");
        let secret = key("incognito-thread");

        let mut store = DraftStore::open(&path);
        store.set_text(&normal, "normal visible draft");
        store.mark_ephemeral_thread(secret.clone());
        store.set_text(&secret, "top-secret-incognito-prompt");
        store.enqueue_prompt(
            &secret,
            QueuedPrompt {
                queue_id: "q-incog".into(),
                text: "top-secret-queued".into(),
                attachments: Vec::new(),
                target_environment: EnvironmentId::new("local"),
                model_id: ModelId::new("theorem/default"),
                account_id: AccountId::new("acct-1"),
                permission_mode: ExecutionPermissionMode::Supervised,
                created_at_unix_ms: 42,
            },
        );
        let _ = store.take_for_send(&secret, "top-secret-incognito-prompt");

        let raw = std::fs::read_to_string(&path).expect("drafts.json exists for normal draft");
        assert!(raw.contains("normal visible draft"));
        assert!(
            !raw.contains("top-secret-incognito-prompt") && !raw.contains("top-secret-queued"),
            "incognito draft text/queue/recall must never be written to drafts.json"
        );

        let purged = store.purge_ephemeral_threads();
        assert_eq!(purged, 1);
        assert!(store.draft(&secret).is_none());

        let reopened = DraftStore::open(&path);
        assert!(reopened.draft(&secret).is_none());
        assert_eq!(
            reopened.draft(&normal).map(|d| d.text.as_str()),
            Some("normal visible draft")
        );
    }

    #[test]
    fn ephemeral_mode_blocks_all_drafts_json_writes_across_threads_and_attachments() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("drafts.json");
        let t1 = key("incog-1");
        let t2 = key("incog-2");

        let mut store = DraftStore::open(&path);
        store.set_ephemeral_mode(true);
        store.set_active_thread(t1.clone());
        store.set_text(&t1, "secret one");
        store.add_attachment(&t1, DraftAttachment::simple("a1", "secret.txt", "text/plain", 10));
        store.set_active_thread(t2.clone());
        store.set_text(&t2, "secret two");
        let cap = store.begin_voice_capture(t2.clone());
        let _ = store.complete_voice_capture(cap, " spoken-secret");

        assert!(
            !path.exists(),
            "drafts.json must never be created or modified while ephemeral_mode is active"
        );

        let purged = store.purge_ephemeral_threads();
        assert_eq!(purged, 2);
        assert!(store.draft(&t1).is_none());
        assert!(store.draft(&t2).is_none());
        assert!(
            !path.exists(),
            "purging ephemeral drafts must not flush drafts.json when no durable state changed"
        );
    }
}
