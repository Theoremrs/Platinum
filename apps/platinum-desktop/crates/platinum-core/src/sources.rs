//! Connected sources, their controls and coverage, and paired computers
//! (`SPEC-THEOREM-MEMORY-AND-DISCOVERY-1.0` §1, §10, `M14`).
//!
//! Platinum never reads the person's files itself: the Theorem node on the
//! person's own computer does, over the roots the person chose.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Lifecycle state of one connected source (`api-contract.md` §2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    #[default]
    Active,
    Paused,
    Disconnected,
    Stopped,
    Erasing,
    Error,
    /// A state this build does not know. Never shown as working.
    Unknown,
}

impl SourceStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Paused => "Paused",
            Self::Disconnected => "Disconnected",
            Self::Stopped => "Stopped",
            Self::Erasing => "Erasing",
            Self::Error => "Needs attention",
            Self::Unknown => "Unknown state",
        }
    }
}

/// Control commands applicable to a source connection (`api-contract.md` §2, §1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum SourceControlCommand {
    Pause,
    Resume,
    Retry,
    NarrowScope { narrowed_partitions: Vec<String> },
    Disconnect { retain_allowed_history: bool },
    StopUsing,
    RemoveImportedData,
}

/// Half-open covered date/time interval for a source (`api-contract.md` §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageInterval {
    pub start: String,
    pub end: String,
}

/// Known coverage gap with explicit reason (`api-contract.md` §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageGap {
    pub start: String,
    pub end: String,
    pub reason: String,
}

/// Per-stage intake counters kept strictly separate (`TR-MD-07`, `api-contract.md` §2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageCounts {
    #[serde(default)]
    pub read: u64,
    #[serde(default)]
    pub filed: u64,
    #[serde(default)]
    pub searchable: u64,
    #[serde(default)]
    pub hypotheses_pending: u64,
    #[serde(default)]
    pub applied: u64,
    #[serde(default)]
    pub duplicate: u64,
    #[serde(default)]
    pub excluded: u64,
    #[serde(default)]
    pub held: u64,
    #[serde(default)]
    pub quarantined: u64,
    #[serde(default)]
    pub failed: u64,
}

/// Actionable error attached to a source connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionableSourceError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_ref: Option<String>,
}

/// Client-side projection of a connected source with offline last-known coverage (§1, §10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConnectionSummary {
    pub id: String,
    pub adapter: String,
    pub preset: String,
    pub account_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_ref: Option<String>,
    pub status: SourceStatus,
    #[serde(default)]
    pub keep_up_to_date: bool,
    #[serde(default)]
    pub grant_revision: u64,
    #[serde(default)]
    pub policy_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<String>,
    #[serde(default)]
    pub covered_intervals: Vec<CoverageInterval>,
    #[serde(default)]
    pub gaps: Vec<CoverageGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<String>,
    pub processing_location: String,
    #[serde(default)]
    pub counts: StageCounts,
    #[serde(default)]
    pub actionable_errors: Vec<ActionableSourceError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    /// What a removal has done so far; kept across refreshes while it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal: Option<RemovalProgress>,
}

/// What the owner reports about removing a source's material. A count nobody has
/// taken is absent, and is shown as unknown rather than zero.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalProgress {
    pub erasure_scheduled: bool,
    pub local_cleared: Option<bool>,
    pub derivatives_cleared: Option<bool>,
    pub pending_backups: Option<u64>,
    /// `running`, `done` or `failed`, once the owner has reported it.
    pub state: Option<String>,
    pub error: Option<String>,
    pub surviving_records: Vec<String>,
}

/// A connected Theorem node on another of the person's computers, as its last
/// answer showed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairedNodeStatus {
    Connected,
    Unreachable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedNode {
    pub environment_id: String,
    pub label: String,
    pub status: PairedNodeStatus,
}

/// Sources and paired computers as their owners last described them.
#[derive(Debug, Clone, Default)]
pub struct SourcesState {
    sources: BTreeMap<String, SourceConnectionSummary>,
    paired: BTreeMap<String, PairedNode>,
    /// The list could not be refreshed; what is shown is the last known.
    pub offline: bool,
}

impl SourcesState {
    pub fn upsert_source(&mut self, mut source: SourceConnectionSummary) {
        if source.removal.is_none()
            && let Some(previous) = self.sources.get(&source.id)
        {
            source.removal = previous.removal.clone();
        }
        self.sources.insert(source.id.clone(), source);
    }

    /// Take the owner's full list. A source the owner no longer lists is gone.
    pub fn replace_sources(&mut self, sources: Vec<SourceConnectionSummary>) {
        let ids: std::collections::BTreeSet<String> =
            sources.iter().map(|source| source.id.clone()).collect();
        self.sources.retain(|id, _| ids.contains(id));
        for source in sources {
            self.upsert_source(source);
        }
        self.offline = false;
    }

    pub fn clear(&mut self) {
        self.sources.clear();
        self.offline = false;
    }

    pub fn source(&self, id: &str) -> Option<&SourceConnectionSummary> {
        self.sources.get(id)
    }

    pub fn source_mut(&mut self, id: &str) -> Option<&mut SourceConnectionSummary> {
        self.sources.get_mut(id)
    }

    pub fn all_sources(&self) -> impl Iterator<Item = &SourceConnectionSummary> {
        self.sources.values()
    }

    /// The highest policy epoch any source carries: it advances when access stops.
    pub fn policy_epoch(&self) -> u64 {
        self.sources
            .values()
            .map(|s| s.policy_epoch)
            .max()
            .unwrap_or(0)
    }

    pub fn upsert_paired(&mut self, node: PairedNode) {
        self.paired.insert(node.environment_id.clone(), node);
    }

    pub fn remove_paired(&mut self, environment_id: &str) {
        self.paired.remove(environment_id);
    }

    pub fn paired(&self, environment_id: &str) -> Option<&PairedNode> {
        self.paired.get(environment_id)
    }

    pub fn paired_nodes(&self) -> impl Iterator<Item = &PairedNode> {
        self.paired.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &str, epoch: u64) -> SourceConnectionSummary {
        SourceConnectionSummary {
            id: id.into(),
            adapter: "codex".into(),
            preset: "coding_history".into(),
            account_ref: "local".into(),
            device_ref: None,
            status: SourceStatus::Active,
            keep_up_to_date: false,
            grant_revision: 1,
            policy_epoch: epoch,
            last_success_at: None,
            covered_intervals: Vec::new(),
            gaps: Vec::new(),
            next_check_at: None,
            processing_location: "local".into(),
            counts: StageCounts::default(),
            actionable_errors: Vec::new(),
            last_run_id: None,
            removal: None,
        }
    }

    #[test]
    fn a_refresh_drops_revoked_sources_and_keeps_what_a_removal_reported() {
        let mut state = SourcesState::default();
        let mut first = summary("a", 1);
        first.removal = Some(RemovalProgress {
            surviving_records: vec!["commitment".into()],
            ..RemovalProgress::default()
        });
        state.upsert_source(first);
        state.upsert_source(summary("b", 4));
        assert_eq!(state.policy_epoch(), 4);

        state.replace_sources(vec![summary("a", 2)]);
        assert!(state.source("b").is_none());
        let kept = state.source("a").and_then(|s| s.removal.as_ref());
        assert_eq!(kept.map(|r| r.surviving_records.len()), Some(1));
    }
}
