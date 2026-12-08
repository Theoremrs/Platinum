//! Real cross-process Unix-domain socket IPC bridge (`platinum.theo-rune-bridge/1`)
//! anchoring the standalone native Rune Theo companion beside GPUI Platinum.

use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use serde::{Deserialize, Serialize};

pub const BRIDGE_PROTOCOL_VERSION: &str = "platinum.theo-rune-bridge/1";

/// Wire-compatible attachment descriptor sent by GPUI Platinum (`platinum-theo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredRuneAttachment {
    pub protocol_version: String,
    pub presentation_id: String,
    pub agent_id: String,
    pub tenant_id: String,
    pub environment_id: String,
    pub anchored_page_id: Option<String>,
    pub active_form_id: Option<String>,
    pub bound_resources: Vec<String>,
    pub native_rune_window_connected: bool,
    pub status_note: String,
}

impl Default for AnchoredRuneAttachment {
    fn default() -> Self {
        Self {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            presentation_id: "rune-standalone".into(),
            agent_id: "theo-primary".into(),
            tenant_id: "tenant-local".into(),
            environment_id: "local".into(),
            anchored_page_id: Some("lb-page-1".into()),
            active_form_id: Some("dependency-evidence-compare".into()),
            bound_resources: vec!["object:ladybird-2026".into()],
            native_rune_window_connected: true,
            status_note:
                "Standalone native Rune companion (anomalyco/rune@395c7d1c + rune-psychoscript)"
                    .into(),
        }
    }
}

/// Request messages sent from GPUI Platinum to the standalone Rune companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeRequest {
    Ping,
    SyncAttachment { attachment: AnchoredRuneAttachment },
    HotReloadInstrument { source_js: String },
    Shutdown,
}

/// Response acknowledgements returned by the standalone Rune companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeResponse {
    Ack {
        protocol_version: String,
        pid: u32,
        agent_id: String,
        anchored_page_id: Option<String>,
        active_form_id: Option<String>,
        native_rune_window_connected: bool,
        reloads_applied: u64,
    },
    Error {
        message: String,
    },
}

/// Shared state exchanged between the background Unix socket server thread and
/// the Rune UI event loop.
#[derive(Debug, Default)]
pub struct SharedBridgeState {
    pub attachment: AnchoredRuneAttachment,
    pub pending_reload_js: Option<String>,
    pub reloads_applied: u64,
    pub shutdown_requested: bool,
}

/// Starts a real local Unix-domain socket listener for `platinum.theo-rune-bridge/1`.
#[cfg(unix)]
pub fn spawn_bridge_listener(
    socket_path: PathBuf,
    shared: Arc<Mutex<SharedBridgeState>>,
) -> std::io::Result<thread::JoinHandle<()>> {
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(&socket_path)?;
    let handle = thread::Builder::new()
        .name("theo-rune-bridge".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else {
                    break;
                };
                let stop = handle_client(stream, &shared);
                if stop {
                    break;
                }
            }
            let _ = std::fs::remove_file(&socket_path);
        })?;
    Ok(handle)
}

#[cfg(unix)]
fn handle_client(mut stream: UnixStream, shared: &Arc<Mutex<SharedBridgeState>>) -> bool {
    let reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return false,
    });
    for line in reader.lines() {
        let Ok(raw) = line else {
            break;
        };
        if raw.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<BridgeRequest>(&raw) {
            Ok(BridgeRequest::Ping) => {
                let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    agent_id: guard.attachment.agent_id.clone(),
                    anchored_page_id: guard.attachment.anchored_page_id.clone(),
                    active_form_id: guard.attachment.active_form_id.clone(),
                    native_rune_window_connected: true,
                    reloads_applied: guard.reloads_applied,
                }
            }
            Ok(BridgeRequest::SyncAttachment { mut attachment }) => {
                attachment.native_rune_window_connected = true;
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.attachment = attachment;
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    agent_id: guard.attachment.agent_id.clone(),
                    anchored_page_id: guard.attachment.anchored_page_id.clone(),
                    active_form_id: guard.attachment.active_form_id.clone(),
                    native_rune_window_connected: true,
                    reloads_applied: guard.reloads_applied,
                }
            }
            Ok(BridgeRequest::HotReloadInstrument { source_js }) => {
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.pending_reload_js = Some(source_js);
                guard.reloads_applied += 1;
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    agent_id: guard.attachment.agent_id.clone(),
                    anchored_page_id: guard.attachment.anchored_page_id.clone(),
                    active_form_id: guard.attachment.active_form_id.clone(),
                    native_rune_window_connected: true,
                    reloads_applied: guard.reloads_applied,
                }
            }
            Ok(BridgeRequest::Shutdown) => {
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.shutdown_requested = true;
                let ack = BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    agent_id: guard.attachment.agent_id.clone(),
                    anchored_page_id: guard.attachment.anchored_page_id.clone(),
                    active_form_id: guard.attachment.active_form_id.clone(),
                    native_rune_window_connected: false,
                    reloads_applied: guard.reloads_applied,
                };
                if let Ok(json) = serde_json::to_string(&ack) {
                    let _ = writeln!(stream, "{json}");
                    let _ = stream.flush();
                }
                return true;
            }
            Err(err) => BridgeResponse::Error {
                message: err.to_string(),
            },
        };
        if let Ok(json) = serde_json::to_string(&resp)
            && (writeln!(stream, "{json}").is_err() || stream.flush().is_err())
        {
            break;
        }
    }
    false
}

/// Client helper used by GPUI Platinum or integration tests to send a single
/// synchronous request over `platinum.theo-rune-bridge/1`.
#[cfg(unix)]
pub fn send_bridge_request(
    socket_path: &Path,
    req: &BridgeRequest,
) -> std::io::Result<BridgeResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    let line = serde_json::to_string(req).map_err(std::io::Error::other)?;
    writeln!(stream, "{line}")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line)?;
    serde_json::from_str(&resp_line).map_err(std::io::Error::other)
}
