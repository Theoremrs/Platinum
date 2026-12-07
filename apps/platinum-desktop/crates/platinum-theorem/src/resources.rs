//! Typed `/api/resources/v1` (`theorem.resource-ref/1`) resource reference contract
//! (`PTD-009`, `PTD-025`, `PTD-029`, `PTD-AT-15`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical resource reference contract identifier from Theorem `origin/main`.
pub const RESOURCE_REFERENCE_CONTRACT: &str = "theorem.resource-ref/1";

/// Public wire state for resolved resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceState {
    Available,
    Deleted,
    NotFound,
    Unsupported,
    Unavailable,
}

/// Typed `ResourceRef` matching `theorem-surface-contracts/src/resource_api.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TypedResourceRef {
    File {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        path: String,
    },
    Artifact {
        #[serde(rename = "artifactId")]
        artifact_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    Message {
        #[serde(rename = "threadId")]
        thread_id: String,
        #[serde(rename = "messageId")]
        message_id: String,
    },
    Run {
        #[serde(rename = "runId")]
        run_id: String,
    },
    GraphObject {
        #[serde(rename = "objectId")]
        object_id: String,
        #[serde(
            rename = "objectType",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        object_type: Option<String>,
    },
    Record {
        #[serde(rename = "objectType")]
        object_type: String,
        #[serde(rename = "objectId")]
        object_id: String,
    },
    WorkItem {
        #[serde(rename = "itemId")]
        item_id: String,
    },
    WorkProject {
        #[serde(rename = "projectId")]
        project_id: String,
    },
    Conversation {
        #[serde(rename = "threadId")]
        thread_id: String,
    },
    Extension {
        namespace: String,
        #[serde(rename = "resourceType")]
        resource_type: String,
        id: String,
    },
}

/// Result of resolving a resource through `/api/resources/v1/resolve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedResource {
    pub identity_key: String,
    pub state: ResourceState,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub preview: Option<Value>,
}

/// HTTP client for `/api/resources/v1` (read-only facade; mutations go through owners).
#[derive(Clone)]
pub struct TheoremResourcesClient {
    http: reqwest::Client,
    base_url: String,
    bearer_token: String,
}

impl TheoremResourcesClient {
    /// Create a resource facade client bound to a Theorem server.
    pub fn new(base_url: impl Into<String>, bearer_token: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            bearer_token: bearer_token.into(),
        }
    }

    /// Resolve a `TypedResourceRef` via `POST /api/resources/v1/resolve`.
    pub async fn resolve(
        &self,
        resource: &TypedResourceRef,
    ) -> Result<ResolvedResource, reqwest::Error> {
        let mut req = self
            .http
            .post(format!("{}/api/resources/v1/resolve", self.base_url))
            .json(&serde_json::json!({ "resource": resource }));
        if !self.bearer_token.is_empty() {
            req = req.bearer_auth(&self.bearer_token);
        }
        let resp = req.send().await?.error_for_status()?;
        resp.json().await
    }
}
