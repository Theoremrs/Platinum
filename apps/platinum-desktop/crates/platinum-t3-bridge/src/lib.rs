//! Development-only T3 Code oracle bridge (`PTD-008`, `PTD-AT-03`).
//!
//! This crate is intentionally isolated from `platinum-desktop`'s default
//! production build. It drives the pinned real T3 Code `devReplay` ACP agent
//! (`apps/server/scripts/dev-replay-agent.ts` at commit
//! `f6c4ee5e39181f11af4b1154c89312e40b581d75`) over real NDJSON JSON-RPC 2.0,
//! and can also connect to a live pinned T3 server via `tools/t3-bridge/bridge.ts`
//! when `packages/client-runtime` is installed.

use platinum_core::parity::T3_ORACLE_PIN;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::Command as TokioCommand;

/// Normalized semantic item produced by running an exchange through a T3 path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct T3TraceItem {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Complete trace recorded from a real pinned T3 `devReplay` exchange (`PTD-AT-03`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct T3ExchangeTrace {
    pub source_commit: String,
    pub provider: String,
    pub replay_model: String,
    pub provider_invocations: u64,
    pub stop_reason: String,
    pub items: Vec<T3TraceItem>,
}

/// Errors produced by the development T3 oracle bridge.
#[derive(Debug, thiserror::Error)]
pub enum T3BridgeError {
    #[error("pinned T3 checkout not found at `{0}`")]
    RepoNotFound(String),
    #[error("T3 checkout commit mismatch: expected `{expected}`, actual `{actual}`")]
    CommitMismatch { expected: String, actual: String },
    #[error("node executable unavailable or failed to launch dev-replay-agent.ts: {0}")]
    Launch(String),
    #[error("T3 ACP protocol error: {0}")]
    Protocol(String),
}

/// Verify that `t3_repo_path` is checked out at the pinned oracle commit
/// `f6c4ee5e39181f11af4b1154c89312e40b581d75`.
pub fn verify_pinned_t3_checkout(t3_repo_path: &Path) -> Result<String, T3BridgeError> {
    if !t3_repo_path.is_dir() {
        return Err(T3BridgeError::RepoNotFound(
            t3_repo_path.display().to_string(),
        ));
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(t3_repo_path)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|err| T3BridgeError::Launch(err.to_string()))?;
    if !out.status.success() {
        return Err(T3BridgeError::RepoNotFound(
            t3_repo_path.display().to_string(),
        ));
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if commit != T3_ORACLE_PIN {
        return Err(T3BridgeError::CommitMismatch {
            expected: T3_ORACLE_PIN.to_string(),
            actual: commit,
        });
    }
    Ok(commit)
}

/// Run a real exchange against the pinned T3 Code `devReplay` ACP agent subprocess
/// (`apps/server/scripts/dev-replay-agent.ts`) inside an isolated workspace `cwd`.
///
/// Both Configuration A (reference trace collector) and Configuration B (native
/// Platinum GPUI projection through the bridge) execute the REAL pinned Node
/// subprocess in separate isolated directories — never returning fabricated fixtures.
pub async fn run_dev_replay_exchange(
    t3_repo_path: &Path,
    isolated_workspace: &Path,
    replay_model: &str,
    prompt_text: &str,
) -> Result<T3ExchangeTrace, T3BridgeError> {
    let commit = verify_pinned_t3_checkout(t3_repo_path)?;
    let agent_script = t3_repo_path.join("apps/server/scripts/dev-replay-agent.ts");
    if !agent_script.is_file() {
        return Err(T3BridgeError::Launch(format!(
            "missing {}",
            agent_script.display()
        )));
    }

    let mut child = TokioCommand::new("node")
        .arg(&agent_script)
        .current_dir(isolated_workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| T3BridgeError::Launch(err.to_string()))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| T3BridgeError::Launch("missing child stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| T3BridgeError::Launch("missing child stdout".into()))?;
    let mut lines = BufReader::new(stdout).lines();

    // 1. initialize
    write_rpc(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": 1 } }),
    )
    .await?;
    let _init_resp = read_until_response(&mut lines, &mut stdin, 1, &mut Vec::new()).await?;

    // 2. session/new
    write_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "cwd": isolated_workspace.display().to_string(), "mcpServers": [] }
        }),
    )
    .await?;
    let new_resp = read_until_response(&mut lines, &mut stdin, 2, &mut Vec::new()).await?;
    let session_id = new_resp
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(Value::as_str)
        .ok_or_else(|| T3BridgeError::Protocol("session/new missing sessionId".into()))?
        .to_string();

    // 3. session/set_model
    write_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/set_model",
            "params": { "sessionId": session_id, "modelId": replay_model }
        }),
    )
    .await?;
    let _model_resp = read_until_response(&mut lines, &mut stdin, 3, &mut Vec::new()).await?;

    // 4. session/prompt
    let mut items = vec![T3TraceItem {
        id: format!("user-{session_id}"),
        kind: "user_message".into(),
        text: Some(prompt_text.to_string()),
        status: Some("completed".into()),
        title: None,
    }];

    write_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt_text }]
            }
        }),
    )
    .await?;
    let prompt_resp = read_until_response(&mut lines, &mut stdin, 4, &mut items).await?;
    let stop_reason = prompt_resp
        .get("result")
        .and_then(|r| r.get("stopReason"))
        .and_then(Value::as_str)
        .unwrap_or("end_turn")
        .to_string();

    // 5. session/close & clean shutdown
    let _ = write_rpc(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "session/close", "params": { "sessionId": session_id } }),
    )
    .await;
    drop(stdin);
    let _ = child.kill().await;

    Ok(T3ExchangeTrace {
        source_commit: commit,
        provider: "devReplay".into(),
        replay_model: replay_model.to_string(),
        provider_invocations: 1,
        stop_reason,
        items,
    })
}

/// Extract the distinct visible item kinds in presentation order for oracle comparison.
pub fn visible_item_kinds(trace: &T3ExchangeTrace) -> Vec<String> {
    let mut kinds = Vec::new();
    for item in &trace.items {
        if !kinds.contains(&item.kind) {
            kinds.push(item.kind.clone());
        }
    }
    kinds
}

/// Project a T3 replay trace through Platinum's actual `platinum_core::stream` domain model
/// (`ThreadRecord`, `ThreadMessage`, `MessagePart`) so differential verification compares
/// Platinum's real domain projection against the raw T3 ACP trace (`P4-05`, `P4-AT-23`).
pub fn project_trace_into_platinum_thread(
    trace: &T3ExchangeTrace,
) -> platinum_core::stream::ThreadRecord {
    use platinum_core::ids::{EnvironmentId, MessageId, PartId, ProjectId, RequestId, ThreadId};
    use platinum_core::stream::{
        MessagePart, MessageRole, RequestDeliveryState, ThreadMessage, ThreadRecord,
        UnknownRichPart,
    };

    let mut thread = ThreadRecord::new(
        EnvironmentId::new("t3-differential"),
        ProjectId::new("proj-oracle"),
        ThreadId::new("thr-oracle"),
        format!("T3 Oracle ({})", trace.replay_model),
    );
    let mut assistant_parts = Vec::new();
    for (ix, item) in trace.items.iter().enumerate() {
        match item.kind.as_str() {
            "user_message" => {
                thread.messages.push(ThreadMessage::new(
                    MessageId::new(item.id.clone()),
                    MessageRole::User,
                    None,
                    None,
                    ix as i64,
                    vec![MessagePart::Text {
                        part_id: PartId::new(format!("p-user-{ix}")),
                        text: item.text.clone().unwrap_or_default(),
                    }],
                ));
            }
            "assistant_message" => {
                assistant_parts.push(MessagePart::Text {
                    part_id: PartId::new(format!("p-text-{ix}")),
                    text: item.text.clone().unwrap_or_default(),
                });
            }
            "reasoning" => {
                assistant_parts.push(MessagePart::Reasoning {
                    part_id: PartId::new(format!("p-reason-{ix}")),
                    summary: "Reasoning".into(),
                    text: item.text.clone().unwrap_or_default(),
                });
            }
            "tool_call" => {
                assistant_parts.push(MessagePart::ToolActivity {
                    part_id: PartId::new(format!("p-tool-{ix}")),
                    tool_name: item.title.clone().unwrap_or_else(|| item.id.clone()),
                    status: item.status.clone().unwrap_or_else(|| "completed".into()),
                    detail: item.text.clone().unwrap_or_default(),
                });
            }
            "plan" => {
                assistant_parts.push(MessagePart::Plan {
                    part_id: PartId::new(format!("p-plan-{ix}")),
                    title: item.title.clone().unwrap_or_else(|| "Plan".into()),
                    steps: Vec::new(),
                });
            }
            "approval_request" => {
                let status = item.status.clone().unwrap_or_else(|| "approved".into());
                assistant_parts.push(MessagePart::Approval {
                    part_id: PartId::new(format!("p-appr-{ix}")),
                    request_id: RequestId::new(item.id.clone()),
                    run_id: None,
                    action_summary: item
                        .title
                        .clone()
                        .unwrap_or_else(|| "Tool permission".into()),
                    status: status.clone(),
                    delivery: RequestDeliveryState::Acknowledged {
                        outcome: status,
                        receipt_seq: None,
                    },
                });
            }
            "user_input_request" => {
                let ans = item.status.clone().unwrap_or_else(|| "answered".into());
                assistant_parts.push(MessagePart::Question {
                    part_id: PartId::new(format!("p-q-{ix}")),
                    request_id: RequestId::new(item.id.clone()),
                    run_id: None,
                    prompt: item.title.clone().unwrap_or_else(|| "Question".into()),
                    options: Vec::new(),
                    answered: Some(ans.clone()),
                    delivery: RequestDeliveryState::Acknowledged {
                        outcome: ans,
                        receipt_seq: None,
                    },
                });
            }
            other => {
                assistant_parts.push(MessagePart::Unknown(UnknownRichPart {
                    kind: other.to_string(),
                    schema_version: 1,
                    resource_ref: None,
                    payload: serde_json::to_value(item).unwrap_or(Value::Null),
                    extra: serde_json::Map::new(),
                }));
            }
        }
    }
    if !assistant_parts.is_empty() {
        thread.messages.push(ThreadMessage::new(
            MessageId::new("msg-assistant-projected"),
            MessageRole::Assistant,
            None,
            None,
            trace.items.len() as i64,
            assistant_parts,
        ));
    }
    thread
}

/// Derive canonical visible item kinds from Platinum's projected `ThreadRecord` (`P4-AT-23`).
pub fn projected_visible_kinds(thread: &platinum_core::stream::ThreadRecord) -> Vec<String> {
    use platinum_core::stream::{MessagePart, MessageRole};

    let mut kinds = Vec::new();
    for msg in &thread.messages {
        if msg.role == MessageRole::User {
            kinds.push("user_message".to_string());
            continue;
        }
        for part in &msg.parts {
            let kind = match part {
                MessagePart::Text { .. } => "assistant_message".to_string(),
                MessagePart::Reasoning { .. } => "reasoning".to_string(),
                MessagePart::ToolActivity { .. } => "tool_call".to_string(),
                MessagePart::Plan { .. } => "plan".to_string(),
                MessagePart::Approval { .. } => "approval_request".to_string(),
                MessagePart::Question { .. } => "user_input_request".to_string(),
                MessagePart::CommandActivity { .. } => "command".to_string(),
                MessagePart::FileActivity { .. } => "file_edit".to_string(),
                MessagePart::SubagentActivity { .. } => "subagent".to_string(),
                MessagePart::Attachment { .. } => "attachment".to_string(),
                MessagePart::ErrorNotice { .. } => "error".to_string(),
                MessagePart::ContextManifest(_) => "context_manifest".to_string(),
                MessagePart::RecordChangeProposal(_) => "record_change_proposal".to_string(),
                MessagePart::BeliefChange(_) => "belief_change".to_string(),
                MessagePart::Unknown(u) => u.kind.clone(),
            };
            kinds.push(kind);
        }
    }
    kinds
}

/// Locate a pinned T3 checkout via explicit override or `PLATINUM_T3_ORACLE_REPO`.
pub fn resolve_t3_repo_path(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = explicit
        && p.is_dir()
    {
        return Some(p);
    }
    if let Ok(env_path) = std::env::var("PLATINUM_T3_ORACLE_REPO") {
        let p = PathBuf::from(env_path);
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

async fn write_rpc(
    stdin: &mut tokio::process::ChildStdin,
    payload: &Value,
) -> Result<(), T3BridgeError> {
    let mut line =
        serde_json::to_string(payload).map_err(|err| T3BridgeError::Protocol(err.to_string()))?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|err| T3BridgeError::Protocol(err.to_string()))?;
    stdin
        .flush()
        .await
        .map_err(|err| T3BridgeError::Protocol(err.to_string()))
}

async fn read_until_response(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stdin: &mut tokio::process::ChildStdin,
    expected_id: u64,
    items: &mut Vec<T3TraceItem>,
) -> Result<Value, T3BridgeError> {
    let mut next_item_ix = 0_u64;
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|err| T3BridgeError::Protocol(err.to_string()))?
    {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = serde_json::from_str(&line)
            .map_err(|err| T3BridgeError::Protocol(format!("invalid JSON from T3 agent: {err}")))?;

        // Response to our request?
        if msg.get("method").is_none() {
            if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
                if let Some(err) = msg.get("error") {
                    return Err(T3BridgeError::Protocol(err.to_string()));
                }
                return Ok(msg);
            }
            continue;
        }

        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();

        // Agent-to-client interactive request (`session/request_permission`, `elicitation/create`)
        if let Some(req_id) = msg.get("id")
            && !req_id.is_null()
        {
            next_item_ix += 1;
            if method == "session/request_permission" {
                let first_opt = msg
                    .pointer("/params/options/0/optionId")
                    .and_then(Value::as_str)
                    .unwrap_or("allow")
                    .to_string();
                let title = msg
                    .pointer("/params/toolCall/title")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                items.push(T3TraceItem {
                    id: format!("approval-{next_item_ix}"),
                    kind: "approval_request".into(),
                    text: None,
                    status: Some("approved".into()),
                    title,
                });
                write_rpc(
                    stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": { "outcome": { "outcome": "selected", "optionId": first_opt } }
                    }),
                )
                .await?;
            } else {
                items.push(T3TraceItem {
                    id: format!("question-{next_item_ix}"),
                    kind: "user_input_request".into(),
                    text: None,
                    status: Some("answered".into()),
                    title: Some(method.to_string()),
                });
                write_rpc(
                    stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": { "action": "accept", "content": {} }
                    }),
                )
                .await?;
            }
            continue;
        }

        // Streaming `session/update` notification
        if method == "session/update"
            && let Some(update) = msg.pointer("/params/update")
        {
            let kind = update
                .get("sessionUpdate")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match kind {
                "agent_message_chunk" => {
                    let chunk = update
                        .pointer("/content/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Some(last) = items.last_mut()
                        && last.kind == "assistant_message"
                    {
                        last.text.get_or_insert_with(String::new).push_str(chunk);
                    } else {
                        next_item_ix += 1;
                        items.push(T3TraceItem {
                            id: format!("assistant-{next_item_ix}"),
                            kind: "assistant_message".into(),
                            text: Some(chunk.to_string()),
                            status: Some("completed".into()),
                            title: None,
                        });
                    }
                }
                "agent_thought_chunk" => {
                    let chunk = update
                        .pointer("/content/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Some(last) = items.last_mut()
                        && last.kind == "reasoning"
                    {
                        last.text.get_or_insert_with(String::new).push_str(chunk);
                    } else {
                        next_item_ix += 1;
                        items.push(T3TraceItem {
                            id: format!("reasoning-{next_item_ix}"),
                            kind: "reasoning".into(),
                            text: Some(chunk.to_string()),
                            status: Some("completed".into()),
                            title: None,
                        });
                    }
                }
                "tool_call" => {
                    let call_id = update
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let title = update
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let status = update
                        .get("status")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    items.push(T3TraceItem {
                        id: call_id,
                        kind: "tool_call".into(),
                        text: None,
                        status,
                        title,
                    });
                }
                "tool_call_update" => {
                    let call_id = update
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let status = update
                        .get("status")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    if let Some(existing) = items.iter_mut().rev().find(|i| i.id == call_id)
                        && status.is_some()
                    {
                        existing.status = status;
                    }
                }
                "plan" | "plan_update" => {
                    next_item_ix += 1;
                    items.push(T3TraceItem {
                        id: format!("plan-{next_item_ix}"),
                        kind: "plan".into(),
                        text: None,
                        status: Some("active".into()),
                        title: Some("Plan".into()),
                    });
                }
                _ => {}
            }
        }
    }
    Err(T3BridgeError::Protocol(
        "T3 dev-replay-agent exited before answering request".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn pinned_t3_dev_replay_showcase_runs_real_acp_exchange_when_repo_configured() {
        let Some(repo) = resolve_t3_repo_path(None) else {
            return;
        };
        let ws = tempdir().expect("isolated workspace");
        let trace =
            run_dev_replay_exchange(&repo, ws.path(), "showcase", "Show the reference response")
                .await
                .expect("devReplay showcase succeeds");
        assert_eq!(trace.source_commit, T3_ORACLE_PIN);
        assert_eq!(trace.provider, "devReplay");
        assert_eq!(trace.provider_invocations, 1);
        assert!(trace.items.len() >= 2);
        assert!(
            trace.items.iter().any(|i| i.kind == "assistant_message"
                && i.text.as_deref().is_some_and(|t| !t.is_empty())),
            "showcase must emit nonempty assistant_message"
        );
    }
}
