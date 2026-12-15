//! Xanadu shared attention & canonical maintained responsibilities (`TR-PTL-21`, `TR-PTL-22`).
//!
//! Aligns with Theorem's real `origin/feat/xanadu-1.0` (`/api/xanadu/v1/*`) and
//! `SPEC-THEOREM-AGENT-OBJECT-1.0` (`AOM-001`–`AOM-034`) contracts:
//! - Addressable pointers carry stable resource identity, pinned revision,
//!   selector, optional browser page generation, and truthful resolution status.
//! - Concurrent findings attribute authorship and attach alongside user work
//!   without globally locking the conversation.
//! - Maintained responsibilities track watched source basis, lifecycle
//!   generation, deterministic-vs-semantic method choice, and owner-fenced
//!   publication across closed views.

use crate::identity::{
    AgentId, BrowserPageId, ContentSelector, NavigationGeneration, ObjectRevision, ResponsibilityId,
};
use crate::ids::{RequestId, ResourceRef, ThreadId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Truthful resolution state of a Xanadu pointer against its live/pinned target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XanaduResolutionStatus {
    /// Selector and pinned revision/generation resolved cleanly.
    Resolved,
    /// Target page navigated past the pointer's `page_generation`.
    StaleGeneration,
    /// Resource exists, but selector no longer matches current content.
    Unresolved,
    /// Caller lacks permission to resolve this target (`DATA-001`).
    Denied,
}

/// Addressable shared-attention pointer to a source passage or contribution (`TR-PTL-21`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XanaduPointer {
    pub pointer_id: String,
    pub resource_ref: ResourceRef,
    pub pinned_revision: ObjectRevision,
    pub selector: ContentSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<BrowserPageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_generation: Option<NavigationGeneration>,
    pub resolution_status: XanaduResolutionStatus,
    pub excerpt: String,
}

impl XanaduPointer {
    /// Revalidate a browser-targeted pointer against the live page's current
    /// `NavigationGeneration` without losing its pinned provenance.
    pub fn revalidate_page_generation(&mut self, current_nav_gen: NavigationGeneration) {
        if let Some(pinned_gen) = self.page_generation {
            if pinned_gen == current_nav_gen {
                if self.resolution_status == XanaduResolutionStatus::StaleGeneration {
                    self.resolution_status = XanaduResolutionStatus::Resolved;
                }
            } else {
                self.resolution_status = XanaduResolutionStatus::StaleGeneration;
            }
        }
    }
}

/// Attributable concurrent contribution placed alongside a person's active work
/// without acquiring an exclusive conversation lock (`TR-PTL-21`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XanaduFinding {
    pub annotation_id: String,
    pub thread_id: ThreadId,
    pub author_agent: AgentId,
    pub author_label: String,
    pub pointer: XanaduPointer,
    pub body: String,
    pub placement: String,
    pub created_at_ms: u64,
}

/// Execution method selected for a maintained responsibility update (`AOM-021`, `AOM-022`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsibilityMethodKind {
    /// Structured diff/comparison computed deterministically with zero model call.
    Deterministic,
    /// Admitted bounded semantic/RLM method over scoped evidence.
    SemanticRlm,
    /// Required method is unavailable/blocked (honest status, never fake success).
    Unavailable,
}

/// Owner-qualified input basis fenced on every responsibility publication (`AOM-015`, `AOM-018`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponsibilityInputBasis {
    pub watched_sources: BTreeMap<ResourceRef, ObjectRevision>,
    pub responsibility_generation: u64,
    pub method_kind: ResponsibilityMethodKind,
    pub method_version: String,
}

/// Status of a canonical maintained responsibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsibilityStatus {
    Current,
    Due,
    Updating,
    Unavailable,
    Paused,
}

/// Owner-verified publication receipt for a maintained responsibility update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponsibilityPublicationReceipt {
    pub receipt_id: RequestId,
    pub responsibility_id: ResponsibilityId,
    pub published_revision: ObjectRevision,
    pub input_basis: ResponsibilityInputBasis,
    pub summary: String,
    pub published_at_ms: u64,
}

/// Canonical projection of a durable maintained responsibility (`TR-PTL-22`, `AOM-006`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintainedResponsibility {
    pub responsibility_id: ResponsibilityId,
    pub agent_id: AgentId,
    pub subject_resource: ResourceRef,
    pub title: String,
    pub lifecycle_generation: u64,
    pub status: ResponsibilityStatus,
    pub current_revision: ObjectRevision,
    pub watched_sources: BTreeMap<ResourceRef, ObjectRevision>,
    pub last_receipt: Option<ResponsibilityPublicationReceipt>,
}

/// Error returned when a stale or unauthorized responsibility publication is attempted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResponsibilityError {
    #[error("stale responsibility generation: candidate {candidate} != owner {owner}")]
    StaleResponsibilityGeneration { candidate: u64, owner: u64 },
    #[error("stale source revision for `{resource}`: candidate {candidate} != owner {owner}")]
    StaleSourceRevision {
        resource: ResourceRef,
        candidate: u64,
        owner: u64,
    },
}

impl MaintainedResponsibility {
    /// Record an observed source revision change, marking work due without
    /// requiring any UI view to be mounted (`AOM-014`, `AOM-017`).
    pub fn on_source_changed(&mut self, source: ResourceRef, new_revision: ObjectRevision) {
        let changed = self
            .watched_sources
            .get(&source)
            .copied()
            .is_none_or(|prev| prev < new_revision);
        if changed {
            self.watched_sources.insert(source, new_revision);
            self.status = ResponsibilityStatus::Due;
        }
    }

    /// Validate input basis & responsibility generation before publishing a
    /// current result (`AOM-018`).
    pub fn try_publish(
        &mut self,
        receipt_id: RequestId,
        basis: ResponsibilityInputBasis,
        summary: impl Into<String>,
        now_ms: u64,
    ) -> Result<ResponsibilityPublicationReceipt, ResponsibilityError> {
        if basis.responsibility_generation != self.lifecycle_generation {
            return Err(ResponsibilityError::StaleResponsibilityGeneration {
                candidate: basis.responsibility_generation,
                owner: self.lifecycle_generation,
            });
        }
        for (source, owner_rev) in &self.watched_sources {
            let candidate_rev = basis
                .watched_sources
                .get(source)
                .copied()
                .unwrap_or(ObjectRevision(0));
            if candidate_rev != *owner_rev {
                return Err(ResponsibilityError::StaleSourceRevision {
                    resource: source.clone(),
                    candidate: candidate_rev.value(),
                    owner: owner_rev.value(),
                });
            }
        }
        self.current_revision = self.current_revision.next();
        self.status = ResponsibilityStatus::Current;
        let receipt = ResponsibilityPublicationReceipt {
            receipt_id,
            responsibility_id: self.responsibility_id.clone(),
            published_revision: self.current_revision,
            input_basis: basis,
            summary: summary.into(),
            published_at_ms: now_ms,
        };
        self.last_receipt = Some(receipt.clone());
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsibility_rejects_stale_source_and_publishes_on_current_basis() {
        let source = ResourceRef::new("object:dep-changelog");
        let mut resp = MaintainedResponsibility {
            responsibility_id: ResponsibilityId::new("resp-dep-1"),
            agent_id: AgentId::new("theo"),
            subject_resource: ResourceRef::new("object:dep-brief"),
            title: "Keep Ladybird dependency brief current".into(),
            lifecycle_generation: 1,
            status: ResponsibilityStatus::Current,
            current_revision: ObjectRevision(1),
            watched_sources: BTreeMap::from([(source.clone(), ObjectRevision(1))]),
            last_receipt: None,
        };

        // Source mutates while views are closed.
        resp.on_source_changed(source.clone(), ObjectRevision(2));
        assert_eq!(resp.status, ResponsibilityStatus::Due);

        // Candidate built against stale revision 1 MUST be rejected.
        let stale_basis = ResponsibilityInputBasis {
            watched_sources: BTreeMap::from([(source.clone(), ObjectRevision(1))]),
            responsibility_generation: 1,
            method_kind: ResponsibilityMethodKind::Deterministic,
            method_version: "diff-v1".into(),
        };
        assert!(matches!(
            resp.try_publish(RequestId::new("pub-stale"), stale_basis, "stale", 100),
            Err(ResponsibilityError::StaleSourceRevision { .. })
        ));
        assert_eq!(resp.status, ResponsibilityStatus::Due);

        // Candidate built against current revision 2 succeeds deterministically.
        let fresh_basis = ResponsibilityInputBasis {
            watched_sources: BTreeMap::from([(source, ObjectRevision(2))]),
            responsibility_generation: 1,
            method_kind: ResponsibilityMethodKind::Deterministic,
            method_version: "diff-v1".into(),
        };
        let receipt = resp
            .try_publish(
                RequestId::new("pub-ok"),
                fresh_basis,
                "Detected minor version 2026.49.2 changelog entry",
                200,
            )
            .expect("publish succeeds");
        assert_eq!(resp.status, ResponsibilityStatus::Current);
        assert_eq!(receipt.published_revision, ObjectRevision(2));
    }

    #[test]
    fn xanadu_pointer_marks_stale_on_page_navigation() {
        let mut ptr = XanaduPointer {
            pointer_id: "ptr-1".into(),
            resource_ref: ResourceRef::new("page:dep-spec"),
            pinned_revision: ObjectRevision(1),
            selector: ContentSelector::TextQuote {
                exact: "SharedImageBuffer".into(),
                prefix: None,
                suffix: None,
            },
            page_id: Some(BrowserPageId::new("page-1")),
            page_generation: Some(NavigationGeneration(1)),
            resolution_status: XanaduResolutionStatus::Resolved,
            excerpt: "SharedImageBuffer".into(),
        };
        ptr.revalidate_page_generation(NavigationGeneration(2));
        assert_eq!(
            ptr.resolution_status,
            XanaduResolutionStatus::StaleGeneration
        );
    }
}
