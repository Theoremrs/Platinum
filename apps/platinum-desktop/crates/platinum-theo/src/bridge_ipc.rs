//! Hardened cross-process Unix-domain socket IPC client & companion lifecycle manager
//! (`platinum.theo-rune-bridge/1`) connecting GPUI Platinum (`platinum-theo`) to the
//! standalone native Rune Theo companion (`apps/theo-rune`).

use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use platinum_core::identity::{PresentationId, ProgramId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{AnchoredRuneAttachment, TheoParticipantSession};

/// Wire protocol version shared between GPUI Platinum (`platinum-theo`) and
/// the standalone native Rune companion (`apps/theo-rune`).
pub const RUNE_BRIDGE_PROTOCOL_VERSION: &str = "platinum.theo-rune-bridge/1";
pub const MAX_BRIDGE_FRAME_BYTES: usize = 128 * 1024;
const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(3);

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
    pub program_revision: u64,
    pub epoch: u64,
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
            program_revision: a.program_revision,
            epoch: a.epoch,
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
    Ping {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
    },
    QueryState {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
    },
    SyncAttachment {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
        attachment: WireRuneAttachment,
    },
    HotReloadInstrument {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
        tenant_id: String,
        agent_id: String,
        program_id: String,
        revision: u64,
        epoch: u64,
        #[serde(default)]
        declared_capabilities: Vec<String>,
        source_js: String,
    },
    Shutdown {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
    },
}

/// Truthful structured acknowledgement returned by the standalone Rune Theo companion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuneBridgeResponse {
    Ack {
        protocol_version: String,
        pid: u32,
        tenant_id: String,
        agent_id: String,
        anchored_page_id: Option<String>,
        active_form_id: Option<String>,
        installed_revision: u64,
        epoch: u64,
        native_rune_window_connected: bool,
        reloads_applied: u64,
        #[serde(default)]
        snapshot_state: Option<Value>,
    },
    Queued {
        protocol_version: String,
        pid: u32,
        program_id: String,
        revision: u64,
        epoch: u64,
        preserved_revision: u64,
    },
    Applied {
        protocol_version: String,
        pid: u32,
        tenant_id: String,
        agent_id: String,
        program_id: String,
        revision: u64,
        epoch: u64,
        reloads_applied: u64,
        #[serde(default)]
        snapshot_state: Option<Value>,
    },
    Rejected {
        protocol_version: String,
        code: String,
        message: String,
        preserved_revision: u64,
        epoch: u64,
    },
}

/// Low-level bounded, authenticated Unix-domain socket client for `platinum.theo-rune-bridge/1`.
#[derive(Debug, Clone)]
pub struct RuneBridgeClient {
    socket_path: PathBuf,
    auth_token: Option<String>,
}

impl RuneBridgeClient {
    /// Construct a client targeting the given Unix-domain socket path with optional session token.
    #[must_use]
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            auth_token: None,
        }
    }

    /// Attach the per-session bearer token expected by the companion listener.
    #[must_use]
    pub fn with_auth_token(mut self, token: impl Into<String>) -> Self {
        let tok = token.into();
        self.auth_token = if tok.trim().is_empty() {
            None
        } else {
            Some(tok)
        };
        self
    }

    /// Borrow the configured Unix-domain socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Send one bounded, timed JSON-line request over the Unix-domain socket and
    /// decode the companion's structured response.
    #[cfg(unix)]
    pub fn send(&self, request: &RuneBridgeRequest) -> std::io::Result<RuneBridgeResponse> {
        let mut stream = UnixStream::connect(&self.socket_path)?;
        let _ = stream.set_read_timeout(Some(CLIENT_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(CLIENT_IO_TIMEOUT));

        let line = serde_json::to_string(request).map_err(std::io::Error::other)?;
        if line.len() + 1 > MAX_BRIDGE_FRAME_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("IPC request exceeds max frame size ({MAX_BRIDGE_FRAME_BYTES} bytes)"),
            ));
        }
        writeln!(stream, "{line}")?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        let mut limited = (&mut reader).take((MAX_BRIDGE_FRAME_BYTES + 1) as u64);
        let n = limited.read_until(b'\n', &mut buf)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "companion closed socket without response",
            ));
        }
        if buf.len() > MAX_BRIDGE_FRAME_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "companion response exceeded max frame size",
            ));
        }
        serde_json::from_slice(&buf).map_err(std::io::Error::other)
    }

    /// Check liveness of the standalone Rune Theo companion.
    #[cfg(unix)]
    pub fn ping(&self) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::Ping {
            protocol_version: RUNE_BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: self.auth_token.clone(),
        })
    }

    /// Query active state & VM snapshot from the standalone Rune companion.
    #[cfg(unix)]
    pub fn query_state(&self) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::QueryState {
            protocol_version: RUNE_BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: self.auth_token.clone(),
        })
    }

    /// Push the canonical GPUI session's [`AnchoredRuneAttachment`] to the
    /// standalone Rune companion window.
    #[cfg(unix)]
    pub fn sync_attachment(
        &self,
        attachment: &AnchoredRuneAttachment,
    ) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::SyncAttachment {
            protocol_version: RUNE_BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: self.auth_token.clone(),
            attachment: WireRuneAttachment::from(attachment),
        })
    }

    /// Push an authenticated, epoch- and revision-fenced `rune-psychoscript` hot reload.
    #[cfg(unix)]
    #[allow(clippy::too_many_arguments)]
    pub fn hot_reload_instrument(
        &self,
        tenant_id: impl Into<String>,
        agent_id: impl Into<String>,
        program_id: impl Into<String>,
        revision: u64,
        epoch: u64,
        declared_capabilities: Vec<String>,
        source_js: impl Into<String>,
    ) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::HotReloadInstrument {
            protocol_version: RUNE_BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: self.auth_token.clone(),
            tenant_id: tenant_id.into(),
            agent_id: agent_id.into(),
            program_id: program_id.into(),
            revision,
            epoch,
            declared_capabilities,
            source_js: source_js.into(),
        })
    }

    /// Ask the standalone Rune companion daemon to shut down cleanly.
    #[cfg(unix)]
    pub fn shutdown(&self) -> std::io::Result<RuneBridgeResponse> {
        self.send(&RuneBridgeRequest::Shutdown {
            protocol_version: RUNE_BRIDGE_PROTOCOL_VERSION.into(),
            auth_token: self.auth_token.clone(),
        })
    }
}

/// Generate a fresh per-session random hex token from OS entropy.
#[cfg(unix)]
fn generate_session_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 24];
    let mut f = std::fs::File::open("/dev/urandom")?;
    f.read_exact(&mut bytes)?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Owned lifecycle manager for an opt-in standalone native Rune Theo companion
/// process anchored beside GPUI Platinum (`platinum.theo-rune-bridge/1`).
///
/// Shares the exact canonical [`TheoParticipantSession`] identity (`tenant_id`,
/// `agent_id`, `environment_id`, `anchored_page_id`, `active_form_id`, `bound_resources`),
/// enforces monotonic epochs & per-session authentication tokens, manages private `0700`
/// runtime socket directories, and handles launch, sync, validated hot reload, crash
/// detection, reconnect, and clean shutdown without creating a duplicate agent session.
pub struct RuneCompanionManager {
    binary_path: PathBuf,
    daemon_mode: bool,
    runtime_dir: PathBuf,
    socket_path: PathBuf,
    auth_token: String,
    child: Option<Child>,
    epoch: u64,
    installed_revision: u64,
    connected_pid: Option<u32>,
    last_snapshot: Option<Value>,
    last_error: Option<String>,
}

impl RuneCompanionManager {
    /// Discover a compiled standalone `apps/theo-rune` binary on disk when no explicit
    /// path is configured (checks `PLATINUM_THEO_RUNE_BIN` env var, then sibling workspace path).
    #[must_use]
    pub fn discover_binary() -> Option<PathBuf> {
        if let Some(env_path) = std::env::var_os("PLATINUM_THEO_RUNE_BIN") {
            let p = PathBuf::from(env_path);
            if p.is_file() {
                return Some(p);
            }
        }
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for rel in [
            "../../../theo-rune/target/debug/theo-rune",
            "../../../theo-rune/target/release/theo-rune",
        ] {
            if let Ok(canon) = manifest_dir.join(rel).canonicalize()
                && canon.is_file()
            {
                return Some(canon);
            }
        }
        None
    }

    /// Launch a standalone `theo-rune` companion process inside a private `0700` runtime
    /// directory with a fresh per-session random auth token, and sync `session` immediately.
    #[cfg(unix)]
    pub fn launch_for_session(
        binary_path: PathBuf,
        runtime_root: &Path,
        daemon_mode: bool,
        session: &TheoParticipantSession,
    ) -> std::io::Result<Self> {
        let auth_token = generate_session_token()?;
        let dir_name = format!("theo-rune-{}-{}", std::process::id(), &auth_token[..12]);
        let runtime_dir = runtime_root.join(dir_name);
        std::fs::create_dir_all(&runtime_dir)?;
        std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700))?;
        let socket_path = runtime_dir.join("bridge.sock");

        let mut mgr = Self {
            binary_path,
            daemon_mode,
            runtime_dir,
            socket_path,
            auth_token,
            child: None,
            epoch: 0,
            installed_revision: 1,
            connected_pid: None,
            last_snapshot: None,
            last_error: None,
        };
        mgr.spawn_and_sync(session)?;
        Ok(mgr)
    }

    #[cfg(unix)]
    fn spawn_and_sync(
        &mut self,
        session: &TheoParticipantSession,
    ) -> std::io::Result<RuneBridgeResponse> {
        let mut cmd = Command::new(&self.binary_path);
        if self.daemon_mode {
            cmd.arg("--bridge-daemon");
        }
        cmd.env("PLATINUM_THEO_RUNE_SOCKET", &self.socket_path)
            .env("PLATINUM_THEO_RUNE_TOKEN", &self.auth_token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn()?;
        let pid = child.id();
        self.child = Some(child);

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ready = false;
        while Instant::now() < deadline {
            if let Some(ch) = self.child.as_mut()
                && let Ok(Some(status)) = ch.try_wait()
            {
                let msg = format!("theo-rune exited prematurely with status {status}");
                self.last_error = Some(msg.clone());
                self.connected_pid = None;
                return Err(std::io::Error::other(msg));
            }
            if self.client().ping().is_ok() {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !ready {
            let msg = "timed out waiting for theo-rune private Unix socket".to_string();
            self.last_error = Some(msg.clone());
            self.connected_pid = None;
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, msg));
        }

        self.connected_pid = Some(pid);
        self.sync_session(session)
    }

    /// Borrow a configured [`RuneBridgeClient`] targeting this companion's private socket.
    #[must_use]
    pub fn client(&self) -> RuneBridgeClient {
        RuneBridgeClient::new(&self.socket_path).with_auth_token(&self.auth_token)
    }

    /// Honest connection state: true ONLY when a live child PID has acknowledged sync.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected_pid.is_some()
    }

    /// PID of the currently connected standalone Rune companion, if running.
    #[must_use]
    pub fn connected_pid(&self) -> Option<u32> {
        self.connected_pid
    }

    /// Current monotonic bridge epoch.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Last revision actually confirmed `Applied` by the companion VM.
    #[must_use]
    pub fn installed_revision(&self) -> u64 {
        self.installed_revision
    }

    /// Last verified `snapshotState` returned by the companion VM.
    #[must_use]
    pub fn last_snapshot(&self) -> Option<&Value> {
        self.last_snapshot.as_ref()
    }

    /// Most recent error or refusal note, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Synchronize the canonical [`TheoParticipantSession`] state onto the live companion
    /// under an advancing monotonic epoch.
    #[cfg(unix)]
    pub fn sync_session(
        &mut self,
        session: &TheoParticipantSession,
    ) -> std::io::Result<RuneBridgeResponse> {
        self.epoch = self.epoch.saturating_add(1);
        let mut attachment =
            session.anchored_rune_attachment(PresentationId::new("rune-standalone"));
        attachment.epoch = self.epoch;
        attachment.program_revision = self.installed_revision;
        attachment.status_note = format!("Synced from GPUI Platinum at epoch {}", self.epoch);

        let resp = self.client().sync_attachment(&attachment)?;
        match &resp {
            RuneBridgeResponse::Ack {
                pid,
                installed_revision,
                native_rune_window_connected,
                ..
            } => {
                self.connected_pid = native_rune_window_connected.then_some(*pid);
                self.installed_revision = *installed_revision;
                self.last_error = None;
            }
            RuneBridgeResponse::Rejected { code, message, .. } => {
                self.last_error = Some(format!("{code}: {message}"));
            }
            _ => {}
        }
        Ok(resp)
    }

    /// Push a validated, revision- and epoch-fenced hot reload from the canonical session.
    /// ONLY advances `installed_revision` when the companion confirms `Applied` after
    /// compile + render + migration succeeded!
    #[cfg(unix)]
    pub fn hot_reload_instrument(
        &mut self,
        session: &TheoParticipantSession,
        program_id: &ProgramId,
        declared_capabilities: Vec<String>,
        source_js: impl Into<String>,
    ) -> std::io::Result<RuneBridgeResponse> {
        let next_rev = self.installed_revision.saturating_add(1);
        let resp = self.client().hot_reload_instrument(
            session.tenant_id.as_str(),
            session.agent_id.as_str(),
            program_id.as_str(),
            next_rev,
            self.epoch.max(1),
            declared_capabilities,
            source_js,
        )?;
        match &resp {
            RuneBridgeResponse::Applied {
                revision,
                snapshot_state,
                ..
            } => {
                self.installed_revision = *revision;
                self.last_snapshot = snapshot_state.clone();
                self.last_error = None;
            }
            RuneBridgeResponse::Rejected {
                code,
                message,
                preserved_revision,
                ..
            } => {
                self.installed_revision = *preserved_revision;
                self.last_error = Some(format!("{code}: {message}"));
            }
            RuneBridgeResponse::Queued {
                preserved_revision, ..
            } => {
                self.installed_revision = *preserved_revision;
                self.last_error = Some("reload queued; awaiting Rune UI frame".into());
            }
            _ => {}
        }
        Ok(resp)
    }

    /// Query live companion state & VM snapshot.
    #[cfg(unix)]
    pub fn query_state(&mut self) -> std::io::Result<RuneBridgeResponse> {
        let resp = self.client().query_state()?;
        if let RuneBridgeResponse::Ack {
            installed_revision,
            snapshot_state,
            native_rune_window_connected,
            pid,
            ..
        } = &resp
        {
            self.installed_revision = *installed_revision;
            self.last_snapshot = snapshot_state.clone();
            self.connected_pid = native_rune_window_connected.then_some(*pid);
        }
        Ok(resp)
    }

    /// Check whether the standalone companion process is still alive; if it crashed,
    /// cleanly reap it, respawn a fresh process, and re-sync canonical session state
    /// under an incremented epoch!
    #[cfg(unix)]
    pub fn ensure_alive_or_reconnect(
        &mut self,
        session: &TheoParticipantSession,
    ) -> std::io::Result<bool> {
        let alive = match self.child.as_mut() {
            Some(ch) => ch.try_wait()?.is_none() && self.client().ping().is_ok(),
            None => false,
        };
        if alive {
            return Ok(false);
        }
        if let Some(mut ch) = self.child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        self.connected_pid = None;
        self.spawn_and_sync(session)?;
        Ok(true)
    }

    /// Simulate an unexpected companion crash (`SIGKILL`) for crash/reconnect tests.
    pub fn simulate_crash_for_test(&mut self) {
        if let Some(mut ch) = self.child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        self.connected_pid = None;
        self.last_error = Some("Standalone Rune companion terminated unexpectedly".into());
    }

    /// Gracefully shut down the standalone companion and clean up its private socket dir.
    #[cfg(unix)]
    pub fn disconnect(&mut self) {
        if self.connected_pid.is_some() {
            let _ = self.client().shutdown();
        }
        if let Some(mut ch) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if matches!(ch.try_wait(), Ok(Some(_))) {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        self.connected_pid = None;
        let _ = std::fs::remove_dir_all(&self.runtime_dir);
    }
}

impl Drop for RuneCompanionManager {
    fn drop(&mut self) {
        #[cfg(unix)]
        self.disconnect();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    use platinum_core::identity::{AgentId, BrowserPageId, PresentationId, ProgramId};
    use platinum_core::ids::{EnvironmentId, ResourceRef, TenantId};
    use platinum_core::theo_presence::AuthoredFormCatalog;

    use crate::session::TheoParticipantSession;

    #[test]
    fn wire_attachment_round_trips_over_authenticated_local_unix_socket() {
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
                RuneBridgeRequest::SyncAttachment {
                    protocol_version,
                    auth_token,
                    attachment,
                } if protocol_version == RUNE_BRIDGE_PROTOCOL_VERSION
                    && auth_token.as_deref() == Some("tok-123") =>
                {
                    RuneBridgeResponse::Ack {
                        protocol_version,
                        pid: std::process::id(),
                        tenant_id: attachment.tenant_id,
                        agent_id: attachment.agent_id,
                        anchored_page_id: attachment.anchored_page_id,
                        active_form_id: attachment.active_form_id,
                        installed_revision: attachment.program_revision,
                        epoch: attachment.epoch,
                        native_rune_window_connected: true,
                        reloads_applied: 0,
                        snapshot_state: None,
                    }
                }
                other => RuneBridgeResponse::Rejected {
                    protocol_version: RUNE_BRIDGE_PROTOCOL_VERSION.into(),
                    code: "unexpected".into(),
                    message: format!("unexpected request: {other:?}"),
                    preserved_revision: 0,
                    epoch: 0,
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
        let client = RuneBridgeClient::new(&sock).with_auth_token("tok-123");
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
    fn gpui_platinum_theo_manager_launches_reloads_rejects_bad_js_and_recovers_crash_live() {
        let Some(bin) = RuneCompanionManager::discover_binary() else {
            // Standalone apps/theo-rune workspace is built independently.
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");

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

        let mut mgr = RuneCompanionManager::launch_for_session(bin, dir.path(), true, &session)
            .expect("launch standalone theo-rune companion");
        assert!(mgr.is_connected());
        assert_eq!(mgr.epoch(), 1);
        let first_pid = mgr.connected_pid().expect("pid");

        // Invalid script MUST be Rejected and preserve installed_revision == 1!
        let rejected = mgr
            .hot_reload_instrument(
                &session,
                &ProgramId::new("dependency-evidence-compare"),
                vec![],
                "const broken = {{{;",
            )
            .expect("send invalid js");
        assert!(matches!(
            rejected,
            RuneBridgeResponse::Rejected {
                preserved_revision: 1,
                ..
            }
        ));
        assert_eq!(mgr.installed_revision(), 1);

        // Valid `@rune/ui` script MUST be Applied after real compile + render + snapshotState!
        let valid_js = r#"
            const ui = require("@rune/ui");
            let confidence = 88;
            module.exports = {
                render() {
                    return ui.col({ pad: 12 }, [ui.text("Verified v2")]);
                },
                saveHotState() { return { confidence }; },
                loadHotState(s) { if (s && typeof s.confidence === "number") confidence = s.confidence; },
                snapshotState() { return { confidence, version: 2 }; }
            };
        "#;
        let applied = mgr
            .hot_reload_instrument(
                &session,
                &ProgramId::new("dependency-evidence-compare"),
                vec!["read_bound_resource".into()],
                valid_js,
            )
            .expect("send valid js");
        assert!(matches!(
            applied,
            RuneBridgeResponse::Applied {
                revision: 2,
                reloads_applied: 1,
                snapshot_state: Some(ref snap),
                ..
            } if snap["version"] == 2
        ));
        assert_eq!(mgr.installed_revision(), 2);

        // Simulate crash -> ensure_alive_or_reconnect respawns & re-syncs under epoch 2!
        mgr.simulate_crash_for_test();
        assert!(!mgr.is_connected());
        let reconnected = mgr
            .ensure_alive_or_reconnect(&session)
            .expect("reconnect after crash");
        assert!(reconnected);
        assert!(mgr.is_connected());
        assert_ne!(mgr.connected_pid(), Some(first_pid));
        assert!(mgr.epoch() >= 2);

        mgr.disconnect();
        assert!(!mgr.is_connected());
    }
}
