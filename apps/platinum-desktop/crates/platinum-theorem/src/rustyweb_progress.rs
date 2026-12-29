//! Owner-scoped RustyWeb progress events. A preview is a replaceable retained
//! window, with no verified evidence or authority to fetch another source.

use serde::{Deserialize, Serialize};

use super::SearchError;

#[derive(Clone, Debug)]
pub struct SearchPreview {
    pub hits: Vec<SearchPreviewHit>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SearchPreviewHit {
    pub resource_key: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ProgressCursor {
    run_id: String,
    attempt: u64,
    sequence: u64,
}

#[derive(Serialize)]
pub(crate) struct ProgressRequest<'a> {
    schema: &'static str,
    operation: &'static str,
    run_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a ProgressCursor>,
    wait_ms: u64,
}

impl<'a> ProgressRequest<'a> {
    pub(crate) fn new(run_id: &'a str, after: Option<&'a ProgressCursor>) -> Self {
        Self {
            schema: "rustyweb.operations/3",
            operation: "subscribe",
            run_id,
            after,
            wait_ms: 1_000,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProgressStatus {
    Running,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Deserialize)]
pub(crate) struct ProgressReply {
    schema: String,
    cursor: ProgressCursor,
    pub status: ProgressStatus,
    events: Vec<ProgressEvent>,
    snapshot: Option<ProgressEvent>,
}

#[derive(Deserialize)]
struct ProgressEvent {
    run_id: String,
    attempt: u64,
    sequence: u64,
    result_revision: u64,
    #[serde(flatten)]
    event: ProgressEventKind,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ProgressEventKind {
    Accepted,
    Batch { hits: Vec<SearchPreviewHit> },
    Cancelling,
    Completed,
    Failed,
    Cancelled,
}

impl ProgressReply {
    pub(crate) fn advance(
        self,
        run_id: &str,
        prior: Option<&ProgressCursor>,
    ) -> Result<(ProgressCursor, Option<SearchPreview>), SearchError> {
        let cursor = self.cursor;
        if self.schema != "rustyweb.events/1"
            || cursor.run_id != run_id
            || self.events.len() > 1
            || (self.snapshot.is_some() && !self.events.is_empty())
        {
            return Err(SearchError::Contract);
        }
        if let Some(prior) = prior
            && cursor.attempt == prior.attempt
            && cursor.sequence < prior.sequence
        {
            return Err(SearchError::Contract);
        }
        let event = self.snapshot.or_else(|| self.events.into_iter().next());
        let Some(event) = event else {
            return Ok((cursor, None));
        };
        if event.run_id != run_id
            || event.attempt != cursor.attempt
            || event.sequence != cursor.sequence
            || event.result_revision != cursor.sequence
        {
            return Err(SearchError::Contract);
        }
        let preview = match (self.status, event.event) {
            (ProgressStatus::Running, ProgressEventKind::Batch { hits }) => {
                let mut keys = std::collections::HashSet::new();
                if hits.len() > 20
                    || hits
                        .iter()
                        .any(|hit| hit.resource_key.is_empty() || !keys.insert(&hit.resource_key))
                {
                    return Err(SearchError::Contract);
                }
                Some(SearchPreview { hits })
            }
            _ => None,
        };
        Ok((cursor, preview))
    }
}
