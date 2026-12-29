//! RustyWeb methods on the existing environment-bound Theorem HTTP client.

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;

use super::TheoremChatClient;
use crate::rustyweb::{
    RunInspection, RunState, SearchError, SearchIdentity, SearchOperations, SearchProblem,
    SearchQuery, SearchReason, SearchRun,
};

const OPERATIONS: &str = "/v1/rustyweb/operations";
const SEARCH: &str = "/v1/rustyweb/search";
const RUNS: &str = "/v1/rustyweb/runs";

impl TheoremChatClient {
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
        let operations = self.rustyweb_operations(identity).await?;
        let request = self
            .rustyweb_request(Method::POST, SEARCH, identity)?
            .json(&query.wire(identity));
        let run: SearchRun = decode(request, SearchError::Unavailable).await?;
        run.validate(identity)?;
        if run.request_id.as_deref() != Some(query.request_id()) {
            return Err(SearchError::Contract);
        }
        Ok((operations, run))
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
            RunState::Failed { error } => {
                Err(refusal(error).unwrap_or(SearchError::RunUnavailable))
            }
            _ => Err(SearchError::RunUnavailable),
        }
    }

    fn rustyweb_request(
        &self,
        method: Method,
        path: &str,
        identity: &SearchIdentity,
    ) -> Result<reqwest::RequestBuilder, SearchError> {
        if self.config.bearer_token().is_empty() {
            return Err(SearchError::Access);
        }
        self.record_path(path);
        let headers = self
            .common_headers(None, None, false)
            .map_err(|_| SearchError::Contract)?;
        Ok(self
            .http
            .request(method, format!("{}{path}", self.config.base_url))
            .headers(headers)
            .header("X-Theorem-Expected-Tenant", identity.tenant())
            .header("X-Theorem-Expected-Principal", identity.principal())
            .timeout(Duration::from_secs(65)))
    }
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
        return response.json().await.map_err(|_| SearchError::Contract);
    }
    if matches!(status, StatusCode::NOT_FOUND | StatusCode::NOT_IMPLEMENTED) {
        return Err(missing);
    }
    if let Ok(problem) = response.json::<SearchProblem>().await
        && let Some(refused) = refusal(problem)
    {
        return Err(refused);
    }
    Err(match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => SearchError::Access,
        _ => SearchError::Host,
    })
}

fn refusal(problem: SearchProblem) -> Option<SearchError> {
    let reason = problem
        .observation
        .map(|obs| obs.reason)
        .or(problem.reason)?;
    Some(match reason {
        SearchReason::AuthorityChanged | SearchReason::SourceExpired => SearchError::Access,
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
}
