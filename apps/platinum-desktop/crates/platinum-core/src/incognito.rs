//! Incognito session isolation, external-action boundary warnings, and ephemeral teardown
//! (`SPEC-THEOREM-MEMORY-AND-DISCOVERY-1.0` §9.2, `TR-MD-21`, `TR-MD-26`, `M09`).
//!
//! Incognito sessions keep zero personal context, prevent conversation text, drafts,
//! review drafts, and pending turn records from touching disk (`drafts.json`,
//! `review_drafts.json`, `connections.json`), disclose external-action retention
//! boundaries before external actions, destroy transient state on close, and never
//! queue post-close catch-up.

use crate::ids::ScopedThreadKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Categories of external actions that can outlive an Incognito session (§9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalActionKind {
    SaveFile,
    ExternalServiceRequest,
    ThirdPartyProvider,
}

impl ExternalActionKind {
    const CODES: [&'static str; 3] = [
        "save_file",
        "external_service_request",
        "third_party_provider",
    ];

    pub const fn code(self) -> &'static str {
        Self::CODES[self as usize]
    }
}

fn insert_if_active<T: Ord>(active: bool, set: &mut BTreeSet<T>, value: T) {
    if active {
        set.insert(value);
    }
}

/// Boundary warning shown before performing an external action from Incognito (§9.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalActionWarning {
    pub kind: ExternalActionKind,
    pub title: String,
    pub detail: String,
    pub outlives_session: bool,
}

/// Receipt emitted when an Incognito session closes and destroys transient state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncognitoTeardownReceipt {
    pub closed_session_id: Option<String>,
    pub destroyed_threads: usize,
    pub destroyed_drafts: usize,
    pub destroyed_connections: usize,
    pub post_close_catchup_queued: u64,
}

/// Pure in-memory state machine for an Incognito session.
///
/// Intentionally NOT persisted to disk; closing destroys all transient tracking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncognitoSessionState {
    active: bool,
    session_id: Option<String>,
    ephemeral_threads: BTreeSet<ScopedThreadKey>,
    acknowledged_warnings: BTreeSet<ExternalActionKind>,
    post_close_catchup_queued: u64,
}

impl IncognitoSessionState {
    /// Start an active Incognito session with an ephemeral session identifier.
    pub fn enter(session_id: impl Into<String>) -> Self {
        Self {
            active: true,
            session_id: Some(session_id.into()),
            ephemeral_threads: BTreeSet::new(),
            acknowledged_warnings: BTreeSet::new(),
            post_close_catchup_queued: 0,
        }
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Number of post-close catch-up jobs queued (invariant: always 0 for Incognito).
    #[must_use]
    pub const fn post_close_catchup_queued(&self) -> u64 {
        self.post_close_catchup_queued
    }

    /// Register a thread as ephemeral for the duration of the Incognito session.
    pub fn register_ephemeral_thread(&mut self, key: ScopedThreadKey) {
        insert_if_active(self.active, &mut self.ephemeral_threads, key);
    }

    /// Whether persistence stores must refuse writing `key` to disk.
    #[must_use]
    pub fn blocks_disk_persistence(&self, key: &ScopedThreadKey) -> bool {
        self.active || self.ephemeral_threads.contains(key)
    }

    /// Whether writing review drafts (`review_drafts.json`) is blocked right now.
    #[must_use]
    pub const fn blocks_review_draft_persistence(&self) -> bool {
        self.active
    }

    #[must_use]
    pub fn ephemeral_threads(&self) -> &BTreeSet<ScopedThreadKey> {
        &self.ephemeral_threads
    }

    /// Return the §9.2 boundary disclosure required before performing an external action.
    #[must_use]
    pub fn external_action_warning(kind: ExternalActionKind) -> ExternalActionWarning {
        match kind {
            ExternalActionKind::SaveFile => ExternalActionWarning {
                kind,
                title: "Saved files outlive Incognito".into(),
                detail: "Files you explicitly save to disk remain after this Incognito session closes.".into(),
                outlives_session: true,
            },
            ExternalActionKind::ExternalServiceRequest => ExternalActionWarning {
                kind,
                title: "External service requests outlive Incognito".into(),
                detail: "Requests sent to external services are subject to that service's retention and cannot be erased by closing Incognito.".into(),
                outlives_session: true,
            },
            ExternalActionKind::ThirdPartyProvider => ExternalActionWarning {
                kind,
                title: "Third-party provider retention".into(),
                detail: "An external model provider's retention policy applies independently of Theorem's Incognito mode.".into(),
                outlives_session: true,
            },
        }
    }

    /// Check whether an external action requires showing its boundary warning first.
    #[must_use]
    pub fn pending_external_warning(&self, kind: ExternalActionKind) -> Option<ExternalActionWarning> {
        if !self.active || self.acknowledged_warnings.contains(&kind) {
            return None;
        }
        Some(Self::external_action_warning(kind))
    }

    /// Acknowledge a boundary warning for this ephemeral session only.
    pub fn acknowledge_external_warning(&mut self, kind: ExternalActionKind) {
        insert_if_active(self.active, &mut self.acknowledged_warnings, kind);
    }

    /// Close the Incognito session, destroying all transient session state and queueing
    /// zero post-close catch-up (`§9.2`, `M09`).
    pub fn close(
        &mut self,
        destroyed_drafts: usize,
        destroyed_connections: usize,
    ) -> IncognitoTeardownReceipt {
        let closed_session_id = self.session_id.take();
        let destroyed_threads = self.ephemeral_threads.len();
        self.ephemeral_threads.clear();
        self.acknowledged_warnings.clear();
        self.active = false;
        self.post_close_catchup_queued = 0;
        IncognitoTeardownReceipt {
            closed_session_id,
            destroyed_threads,
            destroyed_drafts,
            destroyed_connections,
            post_close_catchup_queued: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{EnvironmentId, ThreadId};

    #[test]
    fn incognito_session_discloses_external_boundaries_and_destroys_state_on_close() {
        let key = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-ephemeral"));
        let mut session = IncognitoSessionState::enter("incog-1");
        assert!(session.is_active());
        assert_eq!(session.session_id(), Some("incog-1"));
        assert!(session.blocks_review_draft_persistence());

        assert_eq!(session.post_close_catchup_queued(), 0);
        let unregistered = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("other"));
        assert!(
            session.blocks_disk_persistence(&unregistered),
            "active incognito blocks disk persistence even for unregistered threads"
        );
        session.register_ephemeral_thread(key.clone());
        assert!(session.blocks_disk_persistence(&key));

        let warning = session
            .pending_external_warning(ExternalActionKind::ExternalServiceRequest)
            .expect("external service warning must display before external action");
        assert!(warning.outlives_session);
        assert_eq!(warning.kind.code(), "external_service_request");

        session.acknowledge_external_warning(ExternalActionKind::ExternalServiceRequest);
        assert!(
            session
                .pending_external_warning(ExternalActionKind::ExternalServiceRequest)
                .is_none()
        );

        let save_warn = IncognitoSessionState::external_action_warning(ExternalActionKind::SaveFile);
        assert!(save_warn.outlives_session);
        let provider_warn =
            IncognitoSessionState::external_action_warning(ExternalActionKind::ThirdPartyProvider);
        assert!(provider_warn.outlives_session);

        let receipt = session.close(1, 1);
        assert!(!session.is_active());
        assert_eq!(session.session_id(), None);
        assert!(session.ephemeral_threads().is_empty());
        assert!(!session.blocks_disk_persistence(&key));
        assert!(!session.blocks_review_draft_persistence());
        assert_eq!(receipt.closed_session_id.as_deref(), Some("incog-1"));
        assert_eq!(receipt.destroyed_threads, 1);
        assert_eq!(receipt.post_close_catchup_queued, 0);
        assert_eq!(session.post_close_catchup_queued(), 0);
    }
}
