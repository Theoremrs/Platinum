//! RustyWeb methods on the existing environment-bound Theorem HTTP client.

use std::time::Duration;

use reqwest::{Method, StatusCode, header::AUTHORIZATION};
use serde::de::DeserializeOwned;

use super::TheoremChatClient;
use crate::rustyweb::{
    EvidenceStatus, ProgressCursor, ProgressReply, ProgressRequest, ProgressStatus, RefreshedRun,
    ReplayAction, ReplayAnswer, ReplayEnvelope, ReplayEvidence, ReplayRanking, ReplayResult,
    RunInspection, RunState, SearchError, SearchIdentity, SearchOperations, SearchPreview,
    SearchProblem, SearchQuery, SearchReason, SearchRun, validate_hits,
};

const OPERATIONS: &str = "/v1/rustyweb/operations";
const SEARCH: &str = "/v1/rustyweb/search";
const RUNS: &str = "/v1/rustyweb/runs";
const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;

impl TheoremChatClient {
    /// RustyWeb admission requires an authenticated environment connection.
    pub fn has_search_credential(&self) -> bool {
        !self.config.bearer_token().is_empty()
    }

    /// Check the selected host's version before sending any query.
    pub async fn rustyweb_operations(
        &self,
        identity: &SearchIdentity,
    ) -> Result<SearchOperations, SearchError> {
        let request = self.rustyweb_request(Method::GET, OPERATIONS, identity)?;
        let operations: SearchOperations = decode(request, SearchError::Unavailable).await?;
        if !operations.is_v3() {
            return Err(SearchError::Unavailable);
        }
        Ok(operations)
    }

    /// Execute a small, models-off search against the already selected host.
    /// Negotiate first, so an older host cannot reinterpret a v3 scope.
    pub async fn rustyweb_search(
        &self,
        identity: &SearchIdentity,
        query: &SearchQuery,
    ) -> Result<(SearchOperations, SearchRun), SearchError> {
        self.rustyweb_search_with_progress(identity, query, None)
            .await
    }

    /// Follow retained previews only if the selected host advertises progress.
    /// The ordinary POST stays the sole admission. The lookup key contains no
    /// query and preview batches replace a bounded watch value.
    pub async fn rustyweb_search_with_progress(
        &self,
        identity: &SearchIdentity,
        query: &SearchQuery,
        progress: Option<tokio::sync::watch::Sender<Option<SearchPreview>>>,
    ) -> Result<(SearchOperations, SearchRun), SearchError> {
        let operations = self.rustyweb_operations(identity).await?;
        let search = self.post_search(identity, query);
        let run = match progress.filter(|_| operations.supports("subscribe")) {
            Some(progress) => {
                tokio::pin!(search);
                tokio::select! {
                    biased;
                    answer = &mut search => answer?,
                    followed = self.follow_search(identity, query, progress) => {
                        match followed {
                            Ok(run) => run,
                            Err(error @ (SearchError::Access | SearchError::SourceExpired)) => return Err(error),
                            Err(SearchError::Refused(SearchReason::Cancelled)) => {
                                return Err(SearchError::Refused(SearchReason::Cancelled));
                            }
                            Err(_) => search.await?,
                        }
                    }
                }
            }
            None => search.await?,
        };
        Ok((operations, run))
    }

    async fn post_search(
        &self,
        identity: &SearchIdentity,
        query: &SearchQuery,
    ) -> Result<SearchRun, SearchError> {
        let request = self
            .rustyweb_request(Method::POST, SEARCH, identity)?
            .json(&query.wire(identity));
        let run: SearchRun = decode(request, SearchError::Unavailable).await?;
        validate_search_reply(&run, query, identity)?;
        Ok(run)
    }

    async fn follow_search(
        &self,
        identity: &SearchIdentity,
        query: &SearchQuery,
        progress: tokio::sync::watch::Sender<Option<SearchPreview>>,
    ) -> Result<SearchRun, SearchError> {
        let result = self
            .follow_admitted_search(identity, query, &progress)
            .await;
        progress.send_replace(None);
        result
    }

    async fn follow_admitted_search(
        &self,
        identity: &SearchIdentity,
        query: &SearchQuery,
        progress: &tokio::sync::watch::Sender<Option<SearchPreview>>,
    ) -> Result<SearchRun, SearchError> {
        let owned = self
            .find_admitted_search(identity, query.request_id())
            .await?;
        if let RunState::Completed { result } = owned.state {
            if result.run_id != owned.run_id {
                return Err(SearchError::Contract);
            }
            validate_search_reply(&result, query, identity)?;
            return Ok(*result);
        }
        let run_id = owned.run_id;
        let mut cursor: Option<ProgressCursor> = None;
        loop {
            let request = self
                .rustyweb_request(Method::POST, OPERATIONS, identity)?
                .json(&ProgressRequest::new(&run_id, cursor.as_ref()));
            let reply: ProgressReply = decode(request, SearchError::OperationUnavailable).await?;
            let status = reply.status;
            let (next, preview) = reply.advance(&run_id, cursor.as_ref())?;
            cursor = Some(next);
            if let Some(batch) = preview {
                progress.send_replace(Some(batch));
            }
            match status {
                ProgressStatus::Running => {}
                ProgressStatus::Cancelling => {
                    progress.send_replace(None);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                ProgressStatus::Cancelled => {
                    return Err(SearchError::Refused(SearchReason::Cancelled));
                }
                ProgressStatus::Completed | ProgressStatus::Failed => {
                    let run = self.rustyweb_inspect(identity, &run_id).await?;
                    validate_search_reply(&run, query, identity)?;
                    return Ok(run);
                }
            }
        }
    }

    async fn find_admitted_search(
        &self,
        identity: &SearchIdentity,
        key: &str,
    ) -> Result<RunInspection, SearchError> {
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let request = self
                .rustyweb_request(Method::GET, RUNS, identity)?
                .query(&[("idempotency_key", key)]);
            match decode(request, SearchError::RunUnavailable).await {
                Err(SearchError::RunUnavailable) => continue,
                result => return result,
            }
        }
        Err(SearchError::RunUnavailable)
    }

    /// Reauthorize and inspect one admitted run, without acquiring new data.
    pub async fn rustyweb_inspect(
        &self,
        identity: &SearchIdentity,
        run_id: &str,
    ) -> Result<SearchRun, SearchError> {
        if run_id.is_empty()
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(SearchError::Contract);
        }
        let request = self.rustyweb_request(Method::GET, &format!("{RUNS}/{run_id}"), identity)?;
        let inspection: RunInspection = decode(request, SearchError::RunUnavailable).await?;
        if inspection.run_id != run_id {
            return Err(SearchError::Contract);
        }
        match inspection.state {
            RunState::Completed { result } if result.run_id == run_id => {
                result.validate(identity)?;
                Ok(*result)
            }
            RunState::Failed { error } | RunState::Cancelled { error } => {
                Err(refusal(error).unwrap_or(SearchError::RunUnavailable))
            }
            _ => Err(SearchError::RunUnavailable),
        }
    }

    /// Explicit operations on an already admitted run. A successful lookup
    /// or projection is never an authorization to substitute a fresh search.
    pub async fn rustyweb_replay(
        &self,
        identity: &SearchIdentity,
        run_id: &str,
        intent: &ReplayAction,
    ) -> Result<ReplayResult, SearchError> {
        let operations = self.rustyweb_operations(identity).await?;
        if !operations.supports(intent.operation()) {
            return Err(SearchError::OperationUnavailable);
        }
        let request = self
            .rustyweb_request(Method::POST, OPERATIONS, identity)?
            .json(&intent.payload(run_id));
        match intent {
            ReplayAction::PreferDomain(_) | ReplayAction::CompareWithoutMyWeb => {
                let ranking: ReplayRanking = replay_result(request, run_id).await?;
                validate_hits(&ranking.hits)?;
                if ranking.derivation_id.is_empty() {
                    return Err(SearchError::Contract);
                }
                Ok(ReplayResult::Ranking(ranking))
            }
            ReplayAction::Explain(_) => Ok(ReplayResult::Explanation(
                replay_result(request, run_id).await?,
            )),
            ReplayAction::Verify(key) => {
                let evidence: ReplayEvidence = replay_result(request, run_id).await?;
                let valid = match &evidence.evidence {
                    EvidenceStatus::Verified { original, .. } => {
                        original.resource_key == *key && original.is_bound(run_id)
                    }
                    EvidenceStatus::UnverifiedLead { hit, .. } => hit.resource_key == *key,
                    EvidenceStatus::EvidenceUnavailable => true,
                };
                if evidence.resource_key != *key || !valid {
                    return Err(SearchError::Contract);
                }
                Ok(ReplayResult::Evidence(Box::new(evidence)))
            }
            ReplayAction::Answer => {
                let answer: ReplayAnswer = replay_result(request, run_id).await?;
                if answer.derivation_id.is_empty()
                    || answer.excerpts.len() > 8
                    || answer
                        .excerpts
                        .iter()
                        .any(|excerpt| !excerpt.is_bound(run_id))
                {
                    return Err(SearchError::Contract);
                }
                Ok(ReplayResult::Answer(answer))
            }
            ReplayAction::Refresh => {
                let refresh: RefreshedRun = decode(request, SearchError::RunUnavailable).await?;
                if refresh.schema != "rustyweb.operations/3"
                    || refresh.parent_run_id != run_id
                    || refresh.run.run_id == run_id
                {
                    return Err(SearchError::Contract);
                }
                refresh.run.validate(identity)?;
                Ok(ReplayResult::Refreshed(Box::new(refresh.run)))
            }
        }
    }

    fn rustyweb_request(
        &self,
        method: Method,
        path: &str,
        identity: &SearchIdentity,
    ) -> Result<reqwest::RequestBuilder, SearchError> {
        if !self.has_search_credential() {
            return Err(SearchError::Access);
        }
        let mut headers = self
            .common_headers(None, None, false)
            .map_err(|_| SearchError::Contract)?;
        if !headers.contains_key(AUTHORIZATION) {
            return Err(SearchError::Access);
        }
        self.record_path(if path.starts_with("/v1/rustyweb/runs/") {
            RUNS
        } else {
            path
        });
        headers.insert(
            "x-theorem-expected-tenant",
            identity
                .tenant()
                .parse()
                .map_err(|_| SearchError::Contract)?,
        );
        headers.insert(
            "x-theorem-expected-principal",
            identity
                .principal()
                .parse()
                .map_err(|_| SearchError::Contract)?,
        );
        Ok(self
            .http
            .request(method, format!("{}{path}", self.config.base_url))
            .headers(headers)
            .timeout(Duration::from_secs(65)))
    }
}

fn validate_search_reply(
    run: &SearchRun,
    query: &SearchQuery,
    identity: &SearchIdentity,
) -> Result<(), SearchError> {
    run.validate(identity)?;
    if run.request_id.as_deref() != Some(query.request_id()) {
        return Err(SearchError::Contract);
    }
    Ok(())
}

async fn replay_result<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    run_id: &str,
) -> Result<T, SearchError> {
    let reply: ReplayEnvelope<T> = decode(request, SearchError::RunUnavailable).await?;
    reply.check(run_id)
}

async fn decode<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    missing: SearchError,
) -> Result<T, SearchError> {
    let response = request.send().await.map_err(|err| {
        if err.is_timeout() {
            SearchError::Refused(SearchReason::Deadline)
        } else {
            SearchError::Offline
        }
    })?;
    let status = response.status();
    if status.is_success() {
        return read_reply(response).await;
    }
    match status {
        StatusCode::NOT_FOUND => return Err(missing),
        StatusCode::NOT_IMPLEMENTED => return Err(SearchError::OperationUnavailable),
        StatusCode::GONE => return Err(SearchError::ReplayUnavailable),
        _ => {}
    }
    if let Ok(problem) = read_reply::<SearchProblem>(response).await
        && let Some(refused) = refusal(problem)
    {
        return Err(refused);
    }
    Err(match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => SearchError::Access,
        _ => SearchError::Host,
    })
}

async fn read_reply<T: DeserializeOwned>(
    mut response: reqwest::Response,
) -> Result<T, SearchError> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_REPLY_BYTES as u64)
    {
        return Err(SearchError::Contract);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| SearchError::Offline)? {
        if chunk.len() > MAX_REPLY_BYTES - bytes.len() {
            return Err(SearchError::Contract);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| SearchError::Contract)
}

fn refusal(problem: SearchProblem) -> Option<SearchError> {
    let reason = problem
        .observation
        .map(|obs| obs.reason)
        .or(problem.reason)?;
    Some(match reason {
        SearchReason::AuthorityChanged => SearchError::Access,
        SearchReason::SourceExpired => SearchError::SourceExpired,
        other => SearchError::Refused(other),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{
        Json, Router,
        extract::State,
        http::HeaderMap,
        response::Redirect,
        routing::{get, post},
    };
    use platinum_core::ids::{EnvironmentId, PrincipalId, TenantId};
    use serde_json::{Value, json};

    use super::*;
    use crate::chat_client::TheoremChatConfig;
    use crate::rustyweb::HostSearchScope;

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
    }

    fn client(url: String) -> TheoremChatClient {
        TheoremChatClient::new(TheoremChatConfig::new(
            EnvironmentId::new("search-test"),
            url,
            "synthetic-loopback-token",
        ))
        .unwrap()
    }

    fn identity() -> SearchIdentity {
        SearchIdentity::new(TenantId::new("fixture"), PrincipalId::new("reader"))
    }

    async fn capabilities() -> Json<Value> {
        Json(json!({
            "schema": "rustyweb.operations/3",
            "operations": [
                {"operation": "inspect", "supported": true},
                {"operation": "answer", "supported": false}
            ]
        }))
    }

    fn hit(key: &str, url: &str, lane: &str) -> Value {
        json!({
            "resource_key": key, "url": url, "title": key, "snippet": "sample passage",
            "providers": [], "lane": lane
        })
    }

    #[tokio::test]
    async fn rw30_native_search_keeps_wire_scope_literals_and_ranked_keys() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(OPERATIONS, get(capabilities))
            .route(SEARCH, post(search_response))
            .with_state(Arc::clone(&calls));
        let client = client(serve(app).await);
        let literal = r#""E0308" v1.2.0-rc.1 ResultExt"#;

        for scope in [
            HostSearchScope::Saved,
            HostSearchScope::Web,
            HostSearchScope::Both,
        ] {
            let query = SearchQuery::new(literal.into(), scope);
            let (operations, run) = client.rustyweb_search(&identity(), &query).await.unwrap();
            assert!(operations.supports_inspect());
            assert_eq!(
                run.hits
                    .iter()
                    .map(|hit| hit.resource_key.as_str())
                    .collect::<Vec<_>>(),
                ["post:1", "page:2", "record:3"]
            );
            assert!(run.hits[2].web_url().is_none());
        }

        let bodies = calls.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        for body in bodies.iter() {
            assert_eq!(body["tenant"], "fixture");
            assert_eq!(body["query"], literal);
            assert_eq!(body["version"], 3);
            assert_eq!(body["models_off"], true);
            assert_eq!(body["request_id"], body["idempotency_key"]);
            assert!(body.get("profile").is_none());
        }
        assert_eq!(bodies[0]["providers"], json!([]));
        assert_eq!(bodies[0]["local_only"], true);
        assert_eq!(bodies[0]["mode"], "spine");
        assert_eq!(bodies[1]["mode"], "acquisition_only");
        assert_eq!(bodies[2]["mode"], "spine");
        assert!(
            bodies[1..]
                .iter()
                .all(|body| body.get("providers").is_none())
        );
    }

    async fn search_response(
        State(calls): State<Arc<Mutex<Vec<Value>>>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        assert_eq!(headers["x-theorem-expected-tenant"], "fixture");
        assert_eq!(headers["x-theorem-expected-principal"], "reader");
        assert_eq!(headers["authorization"], "Bearer synthetic-loopback-token");
        let request_id = body["request_id"].clone();
        calls.lock().unwrap().push(body);

        Json(json!({
            "run_id": "searchrun_fixture", "request_id": request_id, "tenant": "fixture",
            "observation": {"reason": "matched", "coverage": "hybrid"},
            "receipt": {},
            "hits": [
                hit("post:1", "https://example.test/page", "fresh"),
                hit("page:2", "https://example.test/page", "warm"),
                hit("record:3", "", "warm")
            ]
        }))
    }

    #[tokio::test]
    async fn rw30_native_search_never_sends_the_query_to_an_unnegotiated_host() {
        let app = Router::new()
            .route(
                OPERATIONS,
                get(|| async {
                    Json(json!({"schema": "rustyweb.operations/2", "operations": []}))
                }),
            )
            .route(
                SEARCH,
                post(|| async { panic!("unnegotiated query reached host") }),
            );
        let result = client(serve(app).await)
            .rustyweb_search(
                &identity(),
                &SearchQuery::new("private phrase".into(), HostSearchScope::Saved),
            )
            .await;
        assert!(matches!(result, Err(SearchError::Unavailable)));
    }

    #[tokio::test]
    async fn rw30_native_search_does_not_follow_a_redirect() {
        let received = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let receiver = {
            let received = Arc::clone(&received);
            Router::new().route(
                "/capture",
                post(move || async move {
                    received.store(true, std::sync::atomic::Ordering::SeqCst);
                }),
            )
        };
        let destination = format!("{}/capture", serve(receiver).await);
        let app = Router::new().route(OPERATIONS, get(capabilities)).route(
            SEARCH,
            post(move || async move { Redirect::temporary(&destination) }),
        );
        let result = client(serve(app).await)
            .rustyweb_search(
                &identity(),
                &SearchQuery::new("private phrase".into(), HostSearchScope::Saved),
            )
            .await;
        assert!(matches!(result, Err(SearchError::Host)));
        assert!(!received.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn rw30_native_run_inspect_marks_authority_loss_without_returning_hits() {
        let app = Router::new().route(
            "/v1/rustyweb/runs/searchrun_fixture",
            get(|| async {
                Json(json!({
                    "run_id":"searchrun_fixture", "status":"failed",
                    "error":{"reason":"authority_changed"}
                }))
            }),
        );
        let result = client(serve(app).await)
            .rustyweb_inspect(&identity(), "searchrun_fixture")
            .await;
        assert!(matches!(result, Err(SearchError::Access)));
    }
    #[tokio::test]
    async fn rw30_native_replay_checks_advertisement_and_returns_the_host_ranking() {
        let replay_calls = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::clone(&replay_calls);
        let app = Router::new()
            .route(SEARCH, post(|| async { panic!("replay must never issue another search") }))
            .route(OPERATIONS, get(|| async { Json(json!({
                "schema": "rustyweb.operations/3",
                "operations": [
                    {"operation": "rerank", "supported": true},
                    {"operation": "answer", "supported": false}
                ]
            })) }).post(move |Json(body): Json<Value>| async move {
                calls.lock().unwrap().push(body.clone());
                Json(json!({
                    "schema":"rustyweb.operations/3","run_id":body["run_id"],"derivation_id":"replay1",
                    "hits":[hit("page:4","https://example.test/four","warm"),hit("page:1","https://example.test/one","warm")],
                    "coverage":{"retained":5,"qualified":5,"truncated":false,"comparison":"original"}
                }))
            }));
        let client = client(serve(app).await);
        let run = "searchrun_source";
        let refused = client
            .rustyweb_replay(&identity(), run, &ReplayAction::Answer)
            .await;
        assert!(matches!(refused, Err(SearchError::OperationUnavailable)));
        let replay = client
            .rustyweb_replay(
                &identity(),
                run,
                &ReplayAction::PreferDomain("example.test".into()),
            )
            .await
            .unwrap();
        let ReplayResult::Ranking(ranking) = replay else {
            panic!("expected ranking")
        };
        assert_eq!(ranking.hits[0].resource_key, "page:4");
        assert_eq!(ranking.hits[1].resource_key, "page:1");
        let calls = replay_calls.lock().unwrap();
        assert_eq!(
            calls.as_slice(),
            &[json!({
                "schema":"rustyweb.operations/3","operation":"rerank","run_id":run,
                "prefer":[{"domain":"example.test"}],"my_web":"original"
            })]
        );
    }

    #[tokio::test]
    async fn rw30_native_evidence_rejects_a_span_bound_to_another_run() {
        let app = Router::new().route(OPERATIONS, get(|| async {
            Json(json!({"schema":"rustyweb.operations/3","operations":[{"operation":"verify","supported":true}]}))
        }).post(|| async {
            Json(json!({
                "schema":"rustyweb.operations/3","run_id":"searchrun_own","resource_key":"record:1",
                "status":"verified",
                "original":{
                    "snapshot_id":"snapshot:1","resource_key":"record:1","evidence_id":"evidence:1",
                    "excerpt":"Evidence","span":{"snapshot_id":"snapshot:1","query_receipt_id":"searchrun_else","byte_start":0,"byte_end":8}
                }
            }))
        }));
        let found = client(serve(app).await)
            .rustyweb_replay(
                &identity(),
                "searchrun_own",
                &ReplayAction::Verify("record:1".into()),
            )
            .await;
        assert!(matches!(found, Err(SearchError::Contract)));
    }

    #[tokio::test]
    async fn rw30_native_progress_applies_replacement_before_the_final_rank() {
        let permit = Arc::new(tokio::sync::Notify::new());
        let server_permit = Arc::clone(&permit);
        let app = Router::new()
            .route(RUNS, get(|| async { Json(json!({"run_id":"searchrun_1","status":"running"})) }))
            .route(SEARCH, post(move |Json(body): Json<Value>| async move {
                permit.notified().await;
                Json(json!({"run_id":"searchrun_1","request_id":body["request_id"],"tenant":"fixture",
                    "hits":[hit("page:web","https://example.test/web","fresh"),hit("page:saved","","warm")],
                    "receipt":{}, "observation":{"reason":"matched","coverage":"hybrid"}}))
            }))
            .route(OPERATIONS, get(|| async {
                Json(json!({"schema":"rustyweb.operations/3","operations":[{"operation":"subscribe","supported":true}]}))
            }).post(|Json(body): Json<Value>| async move {
                assert_eq!(body["operation"], "subscribe");
                let snapshot = if body.get("after").is_none() {
                    json!({
                        "run_id":"searchrun_1","attempt":1,"sequence":4,"result_revision":4,"kind":"batch",
                        "hits":[{"resource_key":"page:saved","title":"Saved arrival","snippet":"Retained passage"}]
                    })
                } else {
                    assert_eq!(body["after"]["sequence"],4);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    Value::Null
                };
                Json(json!({"schema":"rustyweb.events/1","cursor":{"run_id":"searchrun_1","attempt":1,"sequence":4},
                    "status":"running","events":[],"snapshot":snapshot}))
            }));
        let client = client(serve(app).await);
        let (tx, mut rx) = tokio::sync::watch::channel(None);
        let search = tokio::spawn(async move {
            client
                .rustyweb_search_with_progress(
                    &identity(),
                    &SearchQuery::new("sensor".into(), HostSearchScope::Both),
                    Some(tx),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rx.borrow_and_update().as_ref().unwrap().hits[0].resource_key,
            "page:saved"
        );
        assert!(!search.is_finished());
        server_permit.notify_one();
        let (_, final_run) = search.await.unwrap().unwrap();
        assert_eq!(final_run.hits[0].resource_key, "page:web");
        assert_eq!(final_run.hits[1].resource_key, "page:saved");
    }
    #[tokio::test]
    async fn rw30_native_bad_bearer_does_not_send_a_search_or_probe() {
        let app = Router::new().route(OPERATIONS, get(capabilities));
        let url = serve(app).await;
        let client = TheoremChatClient::new(TheoremChatConfig::new(
            EnvironmentId::new("search-test"),
            url,
            "bad\nheader",
        ))
        .unwrap();
        let found = client
            .rustyweb_search(
                &identity(),
                &SearchQuery::new("private phrase".into(), HostSearchScope::Saved),
            )
            .await;
        assert!(matches!(found, Err(SearchError::Access)));
        assert!(client.audit_snapshot().source_paths.is_empty());
    }
}
