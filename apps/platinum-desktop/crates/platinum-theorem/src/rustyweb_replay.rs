//! Typed operations gated by the selected node's `rustyweb.operations/3` catalog.

use serde::{Deserialize, Serialize};

use super::{SearchError, SearchHit, SearchRun, SearchSpan};

#[derive(Clone, Debug)]
pub enum ReplayAction {
    PreferDomain(String),
    CompareWithoutMyWeb,
    Explain(ExplainTarget),
    Verify(String),
    Answer,
    Refresh,
}

impl ReplayAction {
    pub fn operation(&self) -> &'static str {
        match self {
            Self::PreferDomain(_) | Self::CompareWithoutMyWeb => "rerank",
            Self::Explain(_) => "explain",
            Self::Verify(_) => "verify",
            Self::Answer => "answer",
            Self::Refresh => "refresh",
        }
    }

    pub(crate) fn payload(&self, run_id: &str) -> ReplayRequest<'_> {
        let action = match self {
            Self::PreferDomain(domain) => ReplayInput::Rerank {
                prefer: vec![Preference::Domain(domain)],
                my_web: MyWebBasis::Original,
            },
            Self::CompareWithoutMyWeb => ReplayInput::Rerank {
                prefer: vec![],
                my_web: MyWebBasis::Off,
            },
            Self::Explain(target) => ReplayInput::Explain { target },
            Self::Verify(resource_key) => ReplayInput::Verify { resource_key },
            Self::Answer => ReplayInput::Answer,
            Self::Refresh => ReplayInput::Refresh {
                idempotency_key: format!("platinum-refresh-{}", uuid::Uuid::new_v4()),
            },
        };
        ReplayRequest {
            schema: "rustyweb.operations/3",
            run_id: run_id.to_owned(),
            action,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplainTarget {
    ResourceKey(String),
    Url(String),
    Domain(String),
}

#[derive(Serialize)]
pub(crate) struct ReplayRequest<'a> {
    schema: &'static str,
    run_id: String,
    #[serde(flatten)]
    action: ReplayInput<'a>,
}

#[derive(Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum ReplayInput<'a> {
    Rerank {
        prefer: Vec<Preference<'a>>,
        my_web: MyWebBasis,
    },
    Explain {
        target: &'a ExplainTarget,
    },
    Verify {
        resource_key: &'a str,
    },
    Answer,
    Refresh {
        idempotency_key: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Preference<'a> {
    Domain(&'a str),
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum MyWebBasis {
    Original,
    Off,
}

#[derive(Debug)]
pub enum ReplayResult {
    Ranking(ReplayRanking),
    Explanation(ReplayExplanation),
    Evidence(Box<ReplayEvidence>),
    Answer(ReplayAnswer),
    Refreshed(Box<SearchRun>),
}

#[derive(Debug, Deserialize)]
pub struct ReplayRanking {
    pub derivation_id: String,
    pub hits: Vec<SearchHit>,
    pub coverage: ReplayCoverage,
}

#[derive(Debug, Deserialize)]
pub struct ReplayCoverage {
    pub retained: usize,
    pub qualified: usize,
    pub truncated: bool,
    pub comparison: String,
}

#[derive(Debug, Deserialize)]
pub struct ReplayExplanation {
    pub reason: ExplanationReason,
    pub position: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplanationReason {
    Displayed,
    BelowDisplayCutoff,
    NoObservation,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
pub struct ReplayEvidence {
    pub resource_key: String,
    #[serde(flatten)]
    pub evidence: EvidenceStatus,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EvidenceStatus {
    Verified {
        original: VerifiedExcerpt,
        current_page: Option<String>,
        current_change: Option<RevisionChange>,
    },
    UnverifiedLead {
        hit: Box<SearchHit>,
        current_page: Option<String>,
    },
    EvidenceUnavailable,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionChange {
    SameRetainedRevision,
    DifferentRetainedRevision,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
pub struct VerifiedExcerpt {
    pub resource_key: String,
    pub evidence_id: String,
    pub snapshot_id: String,
    pub span: SearchSpan,
    pub excerpt: String,
}

impl VerifiedExcerpt {
    pub(crate) fn is_bound(&self, run_id: &str) -> bool {
        !self.resource_key.is_empty()
            && !self.evidence_id.is_empty()
            && !self.snapshot_id.is_empty()
            && self.snapshot_id == self.span.snapshot_id
            && self.span.query_receipt_id.as_deref() == Some(run_id)
            && self.span.byte_end.checked_sub(self.span.byte_start) == Some(self.excerpt.len())
            && !self.excerpt.is_empty()
    }
}

#[derive(Debug, Deserialize)]
pub struct ReplayAnswer {
    pub derivation_id: String,
    pub status: AnswerStatus,
    pub required_spans: usize,
    pub excerpts: Vec<VerifiedExcerpt>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerStatus {
    ModelsOff,
    ModelsUnavailable,
    InsufficientEvidence,
}

#[derive(Deserialize)]
pub(crate) struct ReplayEnvelope<T> {
    schema: String,
    run_id: String,
    #[serde(flatten)]
    payload: T,
}

impl<T> ReplayEnvelope<T> {
    pub(crate) fn check(self, run_id: &str) -> Result<T, SearchError> {
        if self.schema != "rustyweb.operations/3" || self.run_id != run_id {
            return Err(SearchError::Contract);
        }
        Ok(self.payload)
    }
}

#[derive(Deserialize)]
pub(crate) struct RefreshedRun {
    pub schema: String,
    pub parent_run_id: String,
    #[serde(flatten)]
    pub run: SearchRun,
}
