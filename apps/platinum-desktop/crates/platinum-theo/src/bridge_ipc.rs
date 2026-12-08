//! Real cross-process Unix-domain socket IPC client (`platinum.theo-rune-bridge/1`)
//! connecting GPUI Platinum (`platinum-theo`) to the standalone native Rune Theo
//! companion (`apps/theo-rune`).

use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::session::AnchoredRuneAttachment;

/// Wire protocol version shared between GPUI Platinum (`platinum-theo`) and
/// the standalone native Rune companion (`apps/theo-rune`).
pub const RUNE_BRIDGE_PROTOCOL_VERSION: &str = "platinum.theo-rune-bridge/1";

/// Wire-serialized form of [`AnchoredRuneAttachment`] sent to `apps/theo-rune`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRuneAttachment {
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

impl From<&AnchoredRuneAttachment> for WireRuneAttachment {
    fn from(a: &AnchoredRuneAttachment) -> Self {
        Self {
            protocol_version: a.protocol_version.clone(),
            presentation_id: a.presentation_id.to_string(),
            agent_id: a.agent_id.to_string(),
            tenant_id: a.tenant_id.to_string(),
            environment_id: a.environment_id.to_string(),
            anchored_page_id: a.anchored_page_id.as_ref().map(ToString::to_string),
            active_form_id: a.active_form_id.as_ref().map(ToString::to_string),
            bound_resources: a.bound_resources.iter().map(ToString::to_string).collect(),
            native_rune_window_connected: a.native_rune_window_connected,
            status_note: a.status_note.clone(),
        }
    }
}

/// Request message sent over `platinum.theo-rune-bridge/1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuneBridgeRequest {
    Ping,
    SyncAttachment { attachment: WireRuneAttachment },
    HotReloadInstrument { source_js: String },
    Shutdown,
}

/// Acknowledgement returned by the standalone Rune Theo companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuneBridgeResponse {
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

/// Client for anchoring a live standalone Rune Theo companion process beside
/// GPUI Platinum over a local Unix-domain socket.
#[derive(Debug, Clone)]
pub struct RuneBridgeClient {
    socket_path: PathBuf,
}

impl RuneBridgeClient {
    /// Construct a client targeting the given Unix-domain socket path.
    #[must_use]
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    /// Borrow the configured Unix-domain socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Send one synchronous JSON-line request over the Unix-domain socket and
    /// read the companion's structured acknowledgement.
    #[cfg(unix)]
    pub fn send(&self, request: &RuneBridgeRequest) -> std::io::Result<RuneBridgeResponse> {
        let mut stream = UnixStream::connect(&self.socket_path)?;
        let line = serde_json::to_string(request).map_err(std::io::Error::other)?;
        writeln!(stream, "{line}")?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut response_line = String::new();
        reader.read_line(&mut response_line)?;
        serde_json::from_str(&response_line).map_err(std::io::Error::other)
    }

    /// Check liveness of the standalone Rune Theo companion.
    #[cfg(unix)]
    pub fn ping(&self) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::Ping)
    }

    /// Push the canonical GPUI session's [`AnchoredRuneAttachment`] to the
    /// standalone Rune companion window.
    #[cfg(unix)]
    pub fn sync_attachment(
        &self,
        attachment: &AnchoredRuneAttachment,
    ) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::SyncAttachment {
            attachment: WireRuneAttachment::from(attachment),
        })
    }

    /// Push a hot-reloaded `rune-psychoscript` instrument source to the live
    /// standalone Rune companion window.
    #[cfg(unix)]
    pub fn hot_reload_instrument(
        &self,
        source_js: impl Into<String>,
    ) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::HotReloadInstrument {
            source_js: source_js.into(),
        })
    }

    /// Ask the standalone Rune companion daemon to shut down cleanly.
    #[cfg(unix)]
    pub fn shutdown(&self) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::Shutdown)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use platinum_core::identity::{AgentId, BrowserPageId, PresentationId, ProgramId};
    use platinum_core::ids::{EnvironmentId, ResourceRef, TenantId};
    use platinum_core::theo_presence::AuthoredFormCatalog;

    use crate::session::TheoParticipantSession;

    #[test]
    fn wire_attachment_round_trips_over_local_unix_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("bridge.sock");
        let listener = UnixListener::bind(&sock).expect("bind unix socket");

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("read req");
            let req: RuneBridgeRequest = serde_json::from_str(&line).expect("decode req");
            let resp = match req {
                RuneBridgeRequest::SyncAttachment { attachment } => RuneBridgeResponse::Ack {
                    protocol_version: attachment.protocol_version,
                    pid: std::process::id(),
                    agent_id: attachment.agent_id,
                    anchored_page_id: attachment.anchored_page_id,
                    active_form_id: attachment.active_form_id,
                    native_rune_window_connected: true,
                    reloads_applied: 0,
                },
                other => RuneBridgeResponse::Error {
                    message: format!("unexpected request: {other:?}"),
                },
            };
            writeln!(stream, "{}", serde_json::to_string(&resp).expect("encode")).expect("write");
            stream.flush().expect("flush");
        });

        let mut session = TheoParticipantSession::new(
            TenantId::new("tenant-local"),
            AgentId::new("theo-primary"),
            EnvironmentId::new("local"),
            AuthoredFormCatalog::default(),
            1_000.0,
            7,
        );
        session.anchored_page_id = Some(BrowserPageId::new("lb-hub-view-1"));
        session.active_form_id = Some(ProgramId::new("dependency-evidence-compare"));
        session.bound_resources = vec![ResourceRef::new("object:ladybird-2026")];

        let attachment = session.anchored_rune_attachment(PresentationId::new("rune-standalone"));
        let client = RuneBridgeClient::new(&sock);
        let ack = client
            .sync_attachment(&attachment)
            .expect("sync attachment");
        server.join().expect("server thread");

        assert!(matches!(
            ack,
            RuneBridgeResponse::Ack {
                ref protocol_version,
                ref agent_id,
                anchored_page_id: Some(ref page),
                active_form_id: Some(ref form),
                native_rune_window_connected: true,
                ..
            } if protocol_version == RUNE_BRIDGE_PROTOCOL_VERSION
                && agent_id == "theo-primary"
                && page == "lb-hub-view-1"
                && form == "dependency-evidence-compare"
        ));
    }

    #[test]
    fn gpui_platinum_theo_client_talks_live_to_standalone_theo_rune_binary() {
        // Locate the compiled standalone `apps/theo-rune` binary relative to this crate.
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let theo_rune_bin = manifest_dir
            .join("../../../theo-rune/target/debug/theo-rune")
            .canonicalize();
        let Ok(bin) = theo_rune_bin else {
            // Standalone workspace is built independently; skip only if not built on host.
            return;
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("live-theo-rune.sock");
        let mut child = Command::new(&bin)
            .arg("--bridge-daemon")
            .env("PLATINUM_THEO_RUNE_SOCKET", &sock)
            .spawn()
            .expect("spawn live theo-rune binary");

        let deadline = Instant::now() + Duration::from_secs(5);
        while !sock.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(sock.exists(), "theo-rune Unix socket did not appear");

        let mut session = TheoParticipantSession::new(
            TenantId::new("tenant-local"),
            AgentId::new("theo-primary"),
            EnvironmentId::new("local"),
            AuthoredFormCatalog::default(),
            1_000.0,
            42,
        );
        session.anchored_page_id = Some(BrowserPageId::new("lb-mach-iosurface-1"));
        session.active_form_id = Some(ProgramId::new("dependency-evidence-compare"));
        session.bound_resources = vec![ResourceRef::new("object:ladybird-zero-copy")];

        let attachment = session.anchored_rune_attachment(PresentationId::new("rune-standalone"));
        let client = RuneBridgeClient::new(&sock);

        let ack = client
            .sync_attachment(&attachment)
            .expect("live sync_attachment to theo-rune");
        assert!(matches!(
            ack,
            RuneBridgeResponse::Ack {
                ref protocol_version,
                ref agent_id,
                anchored_page_id: Some(ref page),
                native_rune_window_connected: true,
                ..
            } if protocol_version == RUNE_BRIDGE_PROTOCOL_VERSION
                && agent_id == "theo-primary"
                && page == "lb-mach-iosurface-1"
        ));

        let shutdown = client.shutdown().expect("live shutdown to theo-rune");
        assert!(matches!(
            shutdown,
            RuneBridgeResponse::Ack {
                native_rune_window_connected: false,
                ..
            }
        ));
        assert!(child.wait().expect("wait theo-rune").success());
    }
}
