//! Native projection of Theorem's RustyWeb HTTP contract at 1ac03b549d.
//! The host's ranked window and canonical resource keys are authoritative.

use platinum_core::ids::{PrincipalId, TenantId};
use reqwest::Url;
use serde::{Deserialize, Serialize};

#[path = "rustyweb_replay.rs"]
mod replay;
pub use replay::{
    AnswerStatus, EvidenceStatus, ExplainTarget, ExplanationReason, ReplayAction, ReplayAnswer,
    ReplayCoverage, ReplayEvidence, ReplayExplanation, ReplayRanking, ReplayResult, RevisionChange,
    VerifiedExcerpt,
};
pub(super) use replay::{RefreshedRun, ReplayEnvelope};

#[path = "rustyweb_progress.rs"]
mod progress;
pub use progress::SearchPreview;
pub(super) use progress::{ProgressCursor, ProgressReply, ProgressRequest, ProgressStatus};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchIdentity {
    tenant: TenantId,
    principal: PrincipalId,
}

impl SearchIdentity {
    pub fn new(tenant: TenantId, principal: PrincipalId) -> Self {
        Self { tenant, principal }
    }

    pub(super) fn tenant(&self) -> &str {
        self.tenant.as_str()
    }

    pub(super) fn principal(&self) -> &str {
        self.principal.as_str()
    }
}

// A device-only intent cannot enter the host transport.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HostSearchScope {
    #[default]
    Saved,
    Web,
    Both,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchQuery {
    text: String,
    scope: HostSearchScope,
    request_id: String,
    limit: u8,
    provider_limit: u8,
}

impl SearchQuery {
    pub fn new(text: String, scope: HostSearchScope) -> Self {
        Self {
            text,
            scope,
            request_id: format!("platinum-search-{}", uuid::Uuid::new_v4()),
            limit: 40,
            provider_limit: 10,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn scope(&self) -> HostSearchScope {
        self.scope
    }

    pub fn broaden(&self) -> Option<Self> {
        if self.scope == HostSearchScope::Saved || self.provider_limit == 50 {
            return None;
        }
        let mut next = Self::new(self.text.clone(), self.scope);
        next.limit = 100;
        next.provider_limit = 50;
        Some(next)
    }

    pub fn refresh(&self) -> Self {
        Self {
            request_id: format!("platinum-search-{}", uuid::Uuid::new_v4()),
            ..self.clone()
        }
    }

    pub(super) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(super) fn wire<'a>(&'a self, identity: &'a SearchIdentity) -> SearchRequest<'a> {
        let saved = self.scope == HostSearchScope::Saved;
        SearchRequest {
            version: 3,
            tenant: identity.tenant(),
            query: self.text(),
            mode: match self.scope {
                HostSearchScope::Web => SearchMode::AcquisitionOnly,
                HostSearchScope::Saved | HostSearchScope::Both => SearchMode::Spine,
            },
            providers: saved.then_some(&[]),
            local_only: saved,
            models_off: true,
            request_id: &self.request_id,
            idempotency_key: &self.request_id,
            limit: self.limit,
            provider_limit: self.provider_limit,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum SearchMode {
    Spine,
    AcquisitionOnly,
}

#[derive(Serialize)]
pub(super) struct SearchRequest<'a> {
    version: u8,
    tenant: &'a str,
    query: &'a str,
    mode: SearchMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    providers: Option<&'a [&'a str]>,
    local_only: bool,
    models_off: bool,
    request_id: &'a str,
    idempotency_key: &'a str,
    limit: u8,
    provider_limit: u8,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchOperations {
    schema: String,
    operations: Vec<SearchOperation>,
}

#[derive(Clone, Debug, Deserialize)]
struct SearchOperation {
    operation: String,
    supported: bool,
}

impl SearchOperations {
    pub(super) fn is_v3(&self) -> bool {
        self.schema == "rustyweb.operations/3"
    }

    pub fn supports_inspect(&self) -> bool {
        self.supports("inspect")
    }

    pub fn supports(&self, name: &str) -> bool {
        self.operations
            .iter()
            .any(|operation| operation.operation == name && operation.supported)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchRun {
    pub run_id: String,
    pub tenant: String,
    pub request_id: Option<String>,
    pub hits: Vec<SearchHit>,
    pub receipt: SearchReceipt,
    pub observation: SearchObservation,
}

impl SearchRun {
    pub(super) fn validate(&self, identity: &SearchIdentity) -> Result<(), SearchError> {
        if self.tenant != identity.tenant() {
            return Err(SearchError::Access);
        }
        if self.run_id.is_empty() {
            return Err(SearchError::Contract);
        }
        validate_hits(&self.hits)
    }
}

pub(super) fn validate_hits(hits: &[SearchHit]) -> Result<(), SearchError> {
    let mut keys = std::collections::HashSet::new();
    if hits.len() > 100
        || hits
            .iter()
            .any(|hit| hit.resource_key.is_empty() || !keys.insert(&hit.resource_key))
    {
        return Err(SearchError::Contract);
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchHit {
    pub resource_key: String,
    pub typed: Option<SearchCandidate>,
    pub evidence_span: Option<SearchSpan>,
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub providers: Vec<String>,
    pub published_at: Option<String>,
    pub lane: SearchLane,
}

impl SearchHit {
    /// A source is opened only after an explicit action. Never pass other URL
    /// schemes, authority credentials, or an opaque resource ID to LaunchServices.
    pub fn web_url(&self) -> Option<Url> {
        safe_web_url(&self.url)
    }

    pub fn kind(&self) -> SearchKind {
        self.typed
            .as_ref()
            .map_or(SearchKind::Unknown, |candidate| candidate.payload.kind)
    }
}

pub fn safe_web_url(locator: &str) -> Option<Url> {
    let url = Url::parse(locator).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    WebPage,
    NewsArticle,
    SocialPost,
    Video,
    Entity,
    Event,
    Place,
    Product,
    Record,
    Passage,
    #[serde(other)]
    Unknown,
}

impl SearchKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::WebPage => "Web page",
            Self::NewsArticle => "News article",
            Self::SocialPost => "Social post",
            Self::Video => "Video",
            Self::Entity => "Entity",
            Self::Event => "Event",
            Self::Place => "Place",
            Self::Product => "Product",
            Self::Record => "Record",
            Self::Passage => "Passage",
            Self::Unknown => "Other",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchCandidate {
    pub language: Option<String>,
    payload: SearchCandidatePayload,
}

#[derive(Clone, Debug, Deserialize)]
struct SearchCandidatePayload {
    kind: SearchKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SearchLane {
    Warm,
    Fresh,
    Federated,
    #[serde(other)]
    Unknown,
}

impl SearchLane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Warm => "Saved source",
            Self::Fresh => "Web result",
            Self::Federated => "Connected source",
            Self::Unknown => "Source",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchSpan {
    pub snapshot_id: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub query_receipt_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchReceipt {
    pub query_receipt_id: Option<String>,
    pub index_generation: Option<String>,
    pub coverage: Option<SearchWindow>,
    #[serde(default)]
    pub rank_explanations: Vec<SearchRank>,
    #[serde(default)]
    pub graph_derivations: Vec<SearchGraphPath>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchGraphPath {
    pub resource_id: String,
    pub node_path: Vec<String>,
    pub relationships: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchWindow {
    pub ranked: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchRank {
    pub resource_id: String,
    pub baseline_rank: usize,
    pub personalized_rank: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchObservation {
    pub reason: SearchReason,
    pub coverage: SearchCoverage,
    #[serde(default)]
    pub attempted_providers: Vec<String>,
    #[serde(default)]
    pub specialized_sources: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SearchCoverage {
    GeneralWeb,
    SpecializedSources,
    RetainedOnly,
    Hybrid,
    Partial,
    None,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SearchReason {
    Matched,
    CompleteEmpty,
    Partial,
    NoProvider,
    ProviderNotAllowed,
    IndexMissing,
    IndexPending,
    IndexBuildFailed,
    SourceExpired,
    AuthorityChanged,
    AllProvidersFailed,
    Deadline,
    Cancelled,
    InvalidRequest,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SearchError {
    #[error("The search host could not be reached")]
    Offline,
    #[error("This Theorem host does not expose RustyWeb 3.0 search")]
    Unavailable,
    #[error("Search access changed or was refused")]
    Access,
    #[error("Search source access expired")]
    SourceExpired,
    #[error("This search run expired or is no longer available")]
    RunUnavailable,
    #[error("The search host no longer has a replayable candidate pool for this run")]
    ReplayUnavailable,
    #[error("This operation is unavailable on the selected search host")]
    OperationUnavailable,
    #[error("The search host returned search data this client cannot use")]
    Contract,
    #[error("The search host could not finish the request")]
    Host,
    #[error("The host stopped this search")]
    Refused(SearchReason),
}

#[derive(Deserialize)]
pub(super) struct SearchProblem {
    pub reason: Option<SearchReason>,
    pub observation: Option<SearchObservation>,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum RunState {
    Running,
    Cancelling,
    Completed { result: Box<SearchRun> },
    Failed { error: SearchProblem },
    Cancelled { error: SearchProblem },
}

#[derive(Deserialize)]
pub(super) struct RunInspection {
    pub run_id: String,
    #[serde(flatten)]
    pub state: RunState,
}
