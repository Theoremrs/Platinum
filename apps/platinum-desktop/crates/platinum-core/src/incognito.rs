//! Incognito session state (`SPEC-THEOREM-MEMORY-AND-DISCOVERY-1.0` §9.2, `M09`).
//!
//! A session is numbered so a callback from an ended session can be told apart from
//! the one in use, and remembers which threads hold a session on their owner so
//! each can be destroyed there before the person leaves.

use crate::ids::ScopedThreadKey;
use std::collections::BTreeSet;

/// Shown beside the composer while a session is open.
pub const INCOGNITO_BOUNDARY: &str = "Nothing from this chat is saved or remembered by Theorem. \
     Files you save and services you call keep their own copy.";

/// In memory only. Closing forgets everything about the session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncognitoSessionState {
    active: Option<u64>,
    last_session: u64,
    threads: BTreeSet<ScopedThreadKey>,
    external_acknowledged: bool,
}

impl IncognitoSessionState {
    pub fn open(&mut self) {
        if self.active.is_none() {
            self.last_session += 1;
            self.active = Some(self.last_session);
        }
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// The session in use, or none outside Incognito.
    #[must_use]
    pub const fn session(&self) -> Option<u64> {
        self.active
    }

    /// Record that a private turn was sent on `key`: its owner now holds a session.
    pub fn note_thread(&mut self, key: ScopedThreadKey) {
        if self.is_active() {
            self.threads.insert(key);
        }
    }

    /// Threads whose owner sessions are still to be destroyed.
    #[must_use]
    pub const fn threads(&self) -> &BTreeSet<ScopedThreadKey> {
        &self.threads
    }

    /// The owner destroyed the session of `key`.
    pub fn thread_destroyed(&mut self, key: &ScopedThreadKey) {
        self.threads.remove(key);
    }

    /// Whether an action that outlives the session still has to be explained first.
    #[must_use]
    pub const fn must_warn_external(&self) -> bool {
        self.active.is_some() && !self.external_acknowledged
    }

    pub fn acknowledge_external(&mut self) {
        self.external_acknowledged = self.active.is_some();
    }

    pub fn close(&mut self) {
        self.active = None;
        self.threads.clear();
        self.external_acknowledged = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{EnvironmentId, ThreadId};

    #[test]
    fn a_session_is_numbered_warns_once_and_forgets_on_close() {
        let key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("t"));
        let mut state = IncognitoSessionState::default();
        state.note_thread(key.clone());
        assert!(state.threads().is_empty() && !state.must_warn_external());

        state.open();
        let first = state.session();
        state.note_thread(key.clone());
        assert!(state.must_warn_external());
        state.acknowledge_external();
        assert!(!state.must_warn_external());

        state.close();
        assert!(!state.is_active() && state.threads().is_empty());
        state.open();
        assert_ne!(state.session(), first);
        assert!(state.must_warn_external());
    }
}
