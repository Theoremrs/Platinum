//! Per-thread native prompt drafts, IME composition fencing, and captured voice
//! completion routing (`PTD-011`, `PTD-AT-08`, `PTD-P05`).

use crate::ids::ScopedThreadKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Active text selection range (character offsets) inside a draft.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSelection {
    pub start: usize,
    pub end: usize,
}

impl TextSelection {
    /// Create a normalized selection range.
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// Native prompt attachment bound to one draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub attachment_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

/// State of a single thread's unsent native prompt draft.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDraft {
    pub text: String,
    pub selection: TextSelection,
    pub ime_preedit: Option<String>,
    pub attachments: Vec<DraftAttachment>,
}

impl ThreadDraft {
    /// Whether pressing Enter should submit the draft.
    ///
    /// Enter MUST NOT submit while IME composition is active (`PTD-011`, `PTD-AT-08`).
    #[must_use]
    pub fn allows_enter_send(&self) -> bool {
        self.ime_preedit.is_none() && !self.text.trim().is_empty()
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

/// Owns all per-thread drafts, IME composition state, and voice capture routing.
#[derive(Debug, Clone, Default)]
pub struct DraftStore {
    drafts: BTreeMap<ScopedThreadKey, ThreadDraft>,
    active_thread: Option<ScopedThreadKey>,
    next_capture_id: u64,
    voice_captures: BTreeMap<u64, VoiceCaptureHandle>,
}

impl DraftStore {
    /// Create an empty draft store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the currently focused/selected thread in the UI.
    pub fn set_active_thread(&mut self, target: ScopedThreadKey) {
        self.drafts.entry(target.clone()).or_default();
        self.active_thread = Some(target);
    }

    /// Return the currently active thread key, if any.
    pub fn active_thread(&self) -> Option<&ScopedThreadKey> {
        self.active_thread.as_ref()
    }

    /// Read a thread's draft.
    pub fn draft(&self, target: &ScopedThreadKey) -> Option<&ThreadDraft> {
        self.drafts.get(target)
    }

    /// Read all drafts.
    pub fn all_drafts(&self) -> &BTreeMap<ScopedThreadKey, ThreadDraft> {
        &self.drafts
    }

    /// Replace a thread's draft text (clamping selection to valid bounds).
    pub fn set_text(&mut self, target: &ScopedThreadKey, text: impl Into<String>) {
        let text = text.into();
        let len = text.chars().count();
        let entry = self.drafts.entry(target.clone()).or_default();
        entry.text = text;
        entry.selection.start = entry.selection.start.min(len);
        entry.selection.end = entry.selection.end.min(len);
    }

    /// Update the selection range for a draft without disturbing text.
    pub fn set_selection(&mut self, target: &ScopedThreadKey, selection: TextSelection) {
        let entry = self.drafts.entry(target.clone()).or_default();
        let len = entry.text.chars().count();
        entry.selection = TextSelection::new(selection.start.min(len), selection.end.min(len));
    }

    /// Begin or update IME preedit composition on `target`.
    pub fn begin_ime(&mut self, target: &ScopedThreadKey, preedit: impl Into<String>) {
        let entry = self.drafts.entry(target.clone()).or_default();
        entry.ime_preedit = Some(preedit.into());
    }

    /// Commit active IME composition text into `target`'s draft.
    pub fn commit_ime(&mut self, target: &ScopedThreadKey) -> Option<String> {
        let entry = self.drafts.entry(target.clone()).or_default();
        let committed = entry.ime_preedit.take()?;
        entry.text.push_str(&committed);
        let len = entry.text.chars().count();
        entry.selection = TextSelection::new(len, len);
        Some(committed)
    }

    /// Cancel active IME composition without modifying committed draft text.
    pub fn cancel_ime(&mut self, target: &ScopedThreadKey) {
        if let Some(entry) = self.drafts.get_mut(target) {
            entry.ime_preedit = None;
        }
    }

    /// Handle an Enter key press on `target`.
    ///
    /// Returns `Some(text)` if and only if IME composition is inactive and the draft is
    /// non-empty, leaving the caller to accept the send intent and clear the draft once
    /// admitted. Never sends while `ime_preedit` is active.
    pub fn evaluate_enter(&self, target: &ScopedThreadKey) -> Option<String> {
        let entry = self.drafts.get(target)?;
        if entry.allows_enter_send() {
            Some(entry.text.clone())
        } else {
            None
        }
    }

    /// Take and clear the draft text/attachments on confirmed send acceptance.
    pub fn take_for_send(
        &mut self,
        target: &ScopedThreadKey,
    ) -> Option<(String, Vec<DraftAttachment>)> {
        let entry = self.drafts.get_mut(target)?;
        if !entry.allows_enter_send() {
            return None;
        }
        let text = std::mem::take(&mut entry.text);
        let attachments = std::mem::take(&mut entry.attachments);
        entry.selection = TextSelection::default();
        Some((text, attachments))
    }

    /// Attach a file to a specific thread's draft.
    pub fn add_attachment(&mut self, target: &ScopedThreadKey, attachment: DraftAttachment) {
        self.drafts
            .entry(target.clone())
            .or_default()
            .attachments
            .push(attachment);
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
        let draft = self.drafts.entry(target.clone()).or_default();
        draft.text.push_str(transcript);
        let len = draft.text.chars().count();
        draft.selection = TextSelection::new(len, len);
        VoiceDeliveryOutcome::InsertedInto { target }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{EnvironmentId, ThreadId};

    fn key(name: &str) -> ScopedThreadKey {
        ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new(name))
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
}
