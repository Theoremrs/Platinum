//! Hardened cross-process Unix-domain socket IPC bridge (`platinum.theo-rune-bridge/1`)
//! anchoring the standalone native Rune Theo companion beside GPUI Platinum.
//!
//! Security & correctness invariants:
//! - Private user-owned socket directory (`0700`) and socket file (`0600`); refuses
//!   symlinks and non-socket existing files instead of blindly unlinking arbitrary paths.
//! - Verifies peer effective UID (`getpeereid` on macOS/BSD, `SO_PEERCRED` on Linux)
//!   and optional per-session bearer token (`PLATINUM_THEO_RUNE_TOKEN`) with constant-time
//!   comparison.
//! - Bounded framed line I/O (`MAX_IPC_FRAME_BYTES = 128 KiB`), per-socket read/write
//!   timeouts, and bounded concurrent client handlers (`MAX_CONCURRENT_CLIENTS = 8`).
//! - Strict protocol version, session identity (`tenant_id`, `agent_id`), monotonic
//!   `epoch`, and strictly advancing `revision` validation.
//! - Truthful `Queued` vs `Applied` vs `Rejected` responses: `HotReloadInstrument` is
//!   ONLY acknowledged as `Applied` after the Rune `Script` thread compiles, initializes,
//!   migrates hot state, and verifies render/state cleanly; failures preserve last-good.

use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const BRIDGE_PROTOCOL_VERSION: &str = "platinum.theo-rune-bridge/1";
pub const MAX_IPC_FRAME_BYTES: usize = 128 * 1024;
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
pub const MAX_CONCURRENT_CLIENTS: usize = 8;
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(3);
const RELOAD_APPLY_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Wire-compatible attachment descriptor sent by GPUI Platinum (`platinum-theo`).
///
/// Defaults to an honestly disconnected state (never fabricates a connected fixture).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredRuneAttachment {
    pub protocol_version: String,
    pub presentation_id: String,
    pub agent_id: String,
    pub tenant_id: String,
    pub environment_id: String,
    pub anchored_page_id: Option<String>,
    pub active_form_id: Option<String>,
    #[serde(default)]
    pub program_revision: u64,
    #[serde(default)]
    pub epoch: u64,
    pub bound_resources: Vec<String>,
    pub native_rune_window_connected: bool,
    pub status_note: String,
}

impl Default for AnchoredRuneAttachment {
    fn default() -> Self {
        Self {
            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
            presentation_id: "rune-standalone".into(),
            agent_id: String::new(),
            tenant_id: String::new(),
            environment_id: String::new(),
            anchored_page_id: None,
            active_form_id: None,
            program_revision: 0,
            epoch: 0,
            bound_resources: Vec::new(),
            native_rune_window_connected: false,
            status_note: "Disconnected; awaiting authenticated Platinum session sync".into(),
        }
    }
}

/// Request messages sent from GPUI Platinum to the standalone Rune companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeRequest {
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
        attachment: AnchoredRuneAttachment,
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

/// Truthful structured responses returned by the standalone Rune companion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeResponse {
    /// Session sync / ping / query / shutdown acknowledgement.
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot_state: Option<Value>,
    },
    /// Hot reload was handed to the Rune UI thread but has not yet finished installing.
    Queued {
        protocol_version: String,
        pid: u32,
        program_id: String,
        revision: u64,
        epoch: u64,
        preserved_revision: u64,
    },
    /// Hot reload compiled, initialized, migrated hot state, and rendered cleanly on the live VM.
    Applied {
        protocol_version: String,
        pid: u32,
        tenant_id: String,
        agent_id: String,
        program_id: String,
        revision: u64,
        epoch: u64,
        reloads_applied: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot_state: Option<Value>,
    },
    /// Explicit refusal or failed reload; last-good active state & revision are preserved.
    Rejected {
        protocol_version: String,
        code: String,
        message: String,
        preserved_revision: u64,
        epoch: u64,
    },
}

/// Command delivered from an IPC client handler to the Rune VM owner thread.
pub enum RuntimeCommand {
    ApplyReload {
        program_id: String,
        revision: u64,
        epoch: u64,
        source_js: String,
        reply: mpsc::SyncSender<Result<Option<Value>, String>>,
    },
    QuerySnapshot {
        reply: mpsc::SyncSender<Option<Value>>,
    },
}

/// Shared state coordinated between the Unix socket bridge and the Rune UI runtime.
pub struct SharedBridgeState {
    pub attachment: AnchoredRuneAttachment,
    pub expected_auth_token: Option<String>,
    pub bound_tenant_id: Option<String>,
    pub bound_agent_id: Option<String>,
    pub last_epoch: u64,
    pub installed_revision: u64,
    pub reloads_applied: u64,
    pub shutdown_requested: bool,
    cmd_tx: Option<mpsc::SyncSender<RuntimeCommand>>,
}

impl Default for SharedBridgeState {
    fn default() -> Self {
        Self {
            attachment: AnchoredRuneAttachment::default(),
            expected_auth_token: None,
            bound_tenant_id: None,
            bound_agent_id: None,
            last_epoch: 0,
            installed_revision: 1,
            reloads_applied: 0,
            shutdown_requested: false,
            cmd_tx: None,
        }
    }
}

impl SharedBridgeState {
    /// Construct bridge state wired to a bounded Rune VM command channel and optional auth token.
    #[must_use]
    pub fn with_runtime(
        expected_auth_token: Option<String>,
    ) -> (Arc<Mutex<Self>>, mpsc::Receiver<RuntimeCommand>) {
        let (tx, rx) = mpsc::sync_channel(16);
        let state = Self {
            expected_auth_token: expected_auth_token.filter(|t| !t.trim().is_empty()),
            cmd_tx: Some(tx),
            ..Self::default()
        };
        (Arc::new(Mutex::new(state)), rx)
    }

    pub fn attach_command_sender(&mut self, tx: mpsc::SyncSender<RuntimeCommand>) {
        self.cmd_tx = Some(tx);
    }

    fn verify_token(&self, provided: Option<&str>) -> bool {
        match (&self.expected_auth_token, provided) {
            (None, _) => true,
            (Some(expected), Some(actual)) => {
                constant_time_eq(expected.as_bytes(), actual.as_bytes())
            }
            (Some(_), None) => false,
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Static confinement check ensuring hot-reloaded UI instrument scripts never attempt
/// host/filesystem/process/network escapes (paired with `rune-psychoscript`'s zero-IO VM).
pub fn validate_instrument_source(source_js: &str) -> Result<(), String> {
    if source_js.trim().is_empty() {
        return Err("instrument source must not be empty".into());
    }
    if source_js.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "instrument source exceeds max size ({} > {MAX_SOURCE_BYTES} bytes)",
            source_js.len()
        ));
    }
    const FORBIDDEN_PATTERNS: &[(&str, &str)] = &[
        ("require(\"fs\")", "filesystem module escape forbidden"),
        ("require('fs')", "filesystem module escape forbidden"),
        (
            "require(\"child_process\")",
            "process spawn escape forbidden",
        ),
        ("require('child_process')", "process spawn escape forbidden"),
        ("require(\"net\")", "network socket escape forbidden"),
        ("require('net')", "network socket escape forbidden"),
        ("require(\"http\")", "network http escape forbidden"),
        ("require('http')", "network http escape forbidden"),
        ("process.env", "host environment access forbidden"),
        ("XMLHttpRequest", "untrusted network access forbidden"),
        ("WebSocket", "untrusted network access forbidden"),
        ("fetch(", "untrusted network fetch forbidden"),
    ];
    for (pat, reason) in FORBIDDEN_PATTERNS {
        if source_js.contains(pat) {
            return Err(format!("confinement refused script: {reason} (`{pat}`)"));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid()` is a standard POSIX query with no preconditions.
    unsafe { geteuid() }
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn verify_peer_same_uid(stream: &UnixStream) -> std::io::Result<()> {
    unsafe extern "C" {
        fn getpeereid(fd: std::ffi::c_int, euid: *mut u32, egid: *mut u32) -> std::ffi::c_int;
    }
    let mut peer_uid = u32::MAX;
    let mut peer_gid = u32::MAX;
    // SAFETY: `stream` holds a valid connected Unix domain socket FD and out pointers are stack-allocated.
    let rc = unsafe { getpeereid(stream.as_raw_fd(), &mut peer_uid, &mut peer_gid) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mine = current_euid();
    if peer_uid != mine {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("peer UID {peer_uid} does not match owner UID {mine}"),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_peer_same_uid(stream: &UnixStream) -> std::io::Result<()> {
    const SOL_SOCKET: std::ffi::c_int = 1;
    const SO_PEERCRED: std::ffi::c_int = 17;
    #[repr(C)]
    struct UCred {
        pid: i32,
        uid: u32,
        gid: u32,
    }
    unsafe extern "C" {
        fn getsockopt(
            sockfd: std::ffi::c_int,
            level: std::ffi::c_int,
            optname: std::ffi::c_int,
            optval: *mut std::ffi::c_void,
            optlen: *mut u32,
        ) -> std::ffi::c_int;
    }
    let mut cred = UCred {
        pid: -1,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<UCred>() as u32;
    // SAFETY: `stream` is a valid connected Unix socket FD and `cred` matches Linux `struct ucred`.
    let rc = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            (&mut cred as *mut UCred).cast::<std::ffi::c_void>(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mine = current_euid();
    if cred.uid != mine {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("peer UID {} does not match owner UID {mine}", cred.uid),
        ));
    }
    Ok(())
}

/// Safely prepare a private `0700` parent directory and validate that `socket_path`
/// is NOT a symlink or regular file owned by someone else before binding.
#[cfg(unix)]
fn prepare_secure_socket_path(socket_path: &Path) -> std::io::Result<()> {
    let my_uid = current_euid();
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        if parent.exists() {
            let meta = std::fs::symlink_metadata(parent)?;
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing to bind Unix socket under symlink directory",
                ));
            }
            if meta.uid() != my_uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing to bind Unix socket under directory not owned by current user",
                ));
            }
        } else {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }

    if let Ok(meta) = std::fs::symlink_metadata(socket_path) {
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to unlink symlink at Unix socket path",
            ));
        }
        if !meta.file_type().is_socket() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to unlink non-socket file at Unix socket path",
            ));
        }
        if meta.uid() != my_uid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to unlink Unix socket owned by another user",
            ));
        }
        std::fs::remove_file(socket_path)?;
    }
    Ok(())
}

/// Read a single newline-delimited frame bounded strictly to `max_bytes`.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_bytes + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("IPC frame exceeds maximum allowed size ({max_bytes} bytes)"),
        ));
    }
    let line = String::from_utf8(buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(Some(line))
}

/// Starts a hardened local Unix-domain socket listener for `platinum.theo-rune-bridge/1`.
#[cfg(unix)]
pub fn spawn_bridge_listener(
    socket_path: PathBuf,
    shared: Arc<Mutex<SharedBridgeState>>,
) -> std::io::Result<thread::JoinHandle<()>> {
    prepare_secure_socket_path(&socket_path)?;
    let listener = UnixListener::bind(&socket_path)?;
    std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let active_clients = Arc::new(AtomicUsize::new(0));
    let handle = thread::Builder::new()
        .name("theo-rune-bridge".into())
        .spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let current = active_clients.fetch_add(1, Ordering::AcqRel);
                        if current >= MAX_CONCURRENT_CLIENTS {
                            active_clients.fetch_sub(1, Ordering::AcqRel);
                            let mut s = stream;
                            let _ = write_response(
                                &mut s,
                                &BridgeResponse::Rejected {
                                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                                    code: "too_many_clients".into(),
                                    message: "concurrent bridge client limit reached".into(),
                                    preserved_revision: 0,
                                    epoch: 0,
                                },
                            );
                            continue;
                        }
                        let shared_c = shared.clone();
                        let stop_c = stop_flag.clone();
                        let active_c = active_clients.clone();
                        let _ = thread::Builder::new()
                            .name("theo-rune-bridge-client".into())
                            .spawn(move || {
                                let should_stop = handle_client(stream, &shared_c);
                                if should_stop {
                                    stop_c.store(true, Ordering::Release);
                                }
                                active_c.fetch_sub(1, Ordering::AcqRel);
                            });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        if shared
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .shutdown_requested
                        {
                            break;
                        }
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
            if let Ok(meta) = std::fs::symlink_metadata(&socket_path)
                && meta.file_type().is_socket()
            {
                let _ = std::fs::remove_file(&socket_path);
            }
        })?;
    Ok(handle)
}

#[cfg(unix)]
fn write_response(stream: &mut UnixStream, resp: &BridgeResponse) -> std::io::Result<()> {
    let json = serde_json::to_string(resp).map_err(std::io::Error::other)?;
    writeln!(stream, "{json}")?;
    stream.flush()
}

#[cfg(unix)]
fn handle_client(mut stream: UnixStream, shared: &Arc<Mutex<SharedBridgeState>>) -> bool {
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));

    if let Err(err) = verify_peer_same_uid(&stream) {
        let _ = write_response(
            &mut stream,
            &BridgeResponse::Rejected {
                protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                code: "peer_uid_mismatch".into(),
                message: err.to_string(),
                preserved_revision: 0,
                epoch: 0,
            },
        );
        return false;
    }

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return false,
    });

    loop {
        let raw = match read_bounded_line(&mut reader, MAX_IPC_FRAME_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(err) => {
                let (rev, epoch) = {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (g.installed_revision, g.last_epoch)
                };
                let _ = write_response(
                    &mut stream,
                    &BridgeResponse::Rejected {
                        protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                        code: "frame_too_large".into(),
                        message: err.to_string(),
                        preserved_revision: rev,
                        epoch,
                    },
                );
                break;
            }
        };
        if raw.trim().is_empty() {
            continue;
        }

        let req = match serde_json::from_str::<BridgeRequest>(&raw) {
            Ok(r) => r,
            Err(err) => {
                let (rev, epoch) = {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (g.installed_revision, g.last_epoch)
                };
                let _ = write_response(
                    &mut stream,
                    &BridgeResponse::Rejected {
                        protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                        code: "malformed_request".into(),
                        message: err.to_string(),
                        preserved_revision: rev,
                        epoch,
                    },
                );
                continue;
            }
        };

        let (resp, stop) = process_request(req, shared);
        if write_response(&mut stream, &resp).is_err() || stop {
            return stop;
        }
    }
    false
}

fn process_request(
    req: BridgeRequest,
    shared: &Arc<Mutex<SharedBridgeState>>,
) -> (BridgeResponse, bool) {
    let rejected = |code: &str, msg: String, g: &SharedBridgeState| BridgeResponse::Rejected {
        protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
        code: code.into(),
        message: msg,
        preserved_revision: g.installed_revision,
        epoch: g.last_epoch,
    };

    let (proto, token) = match &req {
        BridgeRequest::Ping {
            protocol_version,
            auth_token,
        }
        | BridgeRequest::QueryState {
            protocol_version,
            auth_token,
        }
        | BridgeRequest::SyncAttachment {
            protocol_version,
            auth_token,
            ..
        }
        | BridgeRequest::HotReloadInstrument {
            protocol_version,
            auth_token,
            ..
        }
        | BridgeRequest::Shutdown {
            protocol_version,
            auth_token,
        } => (protocol_version.as_str(), auth_token.as_deref()),
    };

    {
        let g = shared.lock().unwrap_or_else(|e| e.into_inner());
        if proto != BRIDGE_PROTOCOL_VERSION {
            return (
                rejected(
                    "protocol_mismatch",
                    format!("expected {BRIDGE_PROTOCOL_VERSION}, got {proto}"),
                    &g,
                ),
                false,
            );
        }
        if !g.verify_token(token) {
            return (
                rejected(
                    "unauthorized",
                    "missing or invalid session bridge token".into(),
                    &g,
                ),
                false,
            );
        }
    }

    match req {
        BridgeRequest::Ping { .. } => {
            let g = shared.lock().unwrap_or_else(|e| e.into_inner());
            (
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    tenant_id: g.attachment.tenant_id.clone(),
                    agent_id: g.attachment.agent_id.clone(),
                    anchored_page_id: g.attachment.anchored_page_id.clone(),
                    active_form_id: g.attachment.active_form_id.clone(),
                    installed_revision: g.installed_revision,
                    epoch: g.last_epoch,
                    native_rune_window_connected: g.attachment.native_rune_window_connected,
                    reloads_applied: g.reloads_applied,
                    snapshot_state: None,
                },
                false,
            )
        }
        BridgeRequest::QueryState { .. } => {
            let cmd_tx = shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cmd_tx
                .clone();
            let snapshot_state = if let Some(tx) = cmd_tx {
                let (rtx, rrx) = mpsc::sync_channel(1);
                if tx
                    .try_send(RuntimeCommand::QuerySnapshot { reply: rtx })
                    .is_ok()
                {
                    rrx.recv_timeout(Duration::from_millis(500)).ok().flatten()
                } else {
                    None
                }
            } else {
                None
            };
            let g = shared.lock().unwrap_or_else(|e| e.into_inner());
            (
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    tenant_id: g.attachment.tenant_id.clone(),
                    agent_id: g.attachment.agent_id.clone(),
                    anchored_page_id: g.attachment.anchored_page_id.clone(),
                    active_form_id: g.attachment.active_form_id.clone(),
                    installed_revision: g.installed_revision,
                    epoch: g.last_epoch,
                    native_rune_window_connected: g.attachment.native_rune_window_connected,
                    reloads_applied: g.reloads_applied,
                    snapshot_state,
                },
                false,
            )
        }
        BridgeRequest::SyncAttachment { mut attachment, .. } => {
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            if attachment.protocol_version != BRIDGE_PROTOCOL_VERSION {
                return (
                    rejected(
                        "protocol_mismatch",
                        format!(
                            "attachment protocol {} != {BRIDGE_PROTOCOL_VERSION}",
                            attachment.protocol_version
                        ),
                        &g,
                    ),
                    false,
                );
            }
            if attachment.tenant_id.trim().is_empty()
                || attachment.agent_id.trim().is_empty()
                || attachment.environment_id.trim().is_empty()
                || attachment.presentation_id.trim().is_empty()
            {
                return (
                    rejected(
                        "invalid_identity",
                        "tenant_id, agent_id, environment_id, and presentation_id are required"
                            .into(),
                        &g,
                    ),
                    false,
                );
            }
            if attachment.epoch == 0 || attachment.epoch < g.last_epoch {
                return (
                    rejected(
                        "stale_epoch",
                        format!(
                            "attachment epoch {} is stale (current {})",
                            attachment.epoch, g.last_epoch
                        ),
                        &g,
                    ),
                    false,
                );
            }
            if let Some(ref bound_tenant) = g.bound_tenant_id
                && bound_tenant != &attachment.tenant_id
            {
                return (
                    rejected(
                        "tenant_mismatch",
                        format!(
                            "companion is bound to tenant `{bound_tenant}`, refusing `{}`",
                            attachment.tenant_id
                        ),
                        &g,
                    ),
                    false,
                );
            }
            if let Some(ref bound_agent) = g.bound_agent_id
                && bound_agent != &attachment.agent_id
            {
                return (
                    rejected(
                        "agent_mismatch",
                        format!(
                            "companion is bound to agent `{bound_agent}`, refusing `{}`",
                            attachment.agent_id
                        ),
                        &g,
                    ),
                    false,
                );
            }

            g.bound_tenant_id = Some(attachment.tenant_id.clone());
            g.bound_agent_id = Some(attachment.agent_id.clone());
            g.last_epoch = attachment.epoch;
            attachment.native_rune_window_connected = true;
            g.attachment = attachment;

            (
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    tenant_id: g.attachment.tenant_id.clone(),
                    agent_id: g.attachment.agent_id.clone(),
                    anchored_page_id: g.attachment.anchored_page_id.clone(),
                    active_form_id: g.attachment.active_form_id.clone(),
                    installed_revision: g.installed_revision,
                    epoch: g.last_epoch,
                    native_rune_window_connected: true,
                    reloads_applied: g.reloads_applied,
                    snapshot_state: None,
                },
                false,
            )
        }
        BridgeRequest::HotReloadInstrument {
            tenant_id,
            agent_id,
            program_id,
            revision,
            epoch,
            declared_capabilities: _,
            source_js,
            ..
        } => {
            if let Err(reason) = validate_instrument_source(&source_js) {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                return (rejected("confinement_refused", reason, &g), false);
            }

            let cmd_tx = {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                if program_id.trim().is_empty() {
                    return (
                        rejected("invalid_program", "program_id must not be empty".into(), &g),
                        false,
                    );
                }
                let Some(ref bound_tenant) = g.bound_tenant_id else {
                    return (
                        rejected(
                            "unattached_session",
                            "must SyncAttachment before HotReloadInstrument".into(),
                            &g,
                        ),
                        false,
                    );
                };
                let Some(ref bound_agent) = g.bound_agent_id else {
                    return (
                        rejected(
                            "unattached_session",
                            "must SyncAttachment before HotReloadInstrument".into(),
                            &g,
                        ),
                        false,
                    );
                };
                if bound_tenant != &tenant_id || bound_agent != &agent_id {
                    return (
                        rejected(
                            "identity_mismatch",
                            format!(
                                "reload identity ({tenant_id}/{agent_id}) does not match bound session ({bound_tenant}/{bound_agent})"
                            ),
                            &g,
                        ),
                        false,
                    );
                }
                if epoch < g.last_epoch {
                    return (
                        rejected(
                            "stale_epoch",
                            format!("reload epoch {epoch} < current epoch {}", g.last_epoch),
                            &g,
                        ),
                        false,
                    );
                }
                if revision <= g.installed_revision {
                    return (
                        rejected(
                            "stale_revision",
                            format!(
                                "reload revision {revision} <= installed revision {}",
                                g.installed_revision
                            ),
                            &g,
                        ),
                        false,
                    );
                }
                g.cmd_tx.clone()
            };

            let Some(tx) = cmd_tx else {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                return (
                    rejected(
                        "runtime_unavailable",
                        "Rune script VM channel is not mounted".into(),
                        &g,
                    ),
                    false,
                );
            };

            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            if tx
                .try_send(RuntimeCommand::ApplyReload {
                    program_id: program_id.clone(),
                    revision,
                    epoch,
                    source_js,
                    reply: reply_tx,
                })
                .is_err()
            {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                return (
                    rejected("runtime_busy", "Rune VM reload queue is full".into(), &g),
                    false,
                );
            }

            match reply_rx.recv_timeout(RELOAD_APPLY_TIMEOUT) {
                Ok(Ok(snapshot_state)) => {
                    let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    g.last_epoch = g.last_epoch.max(epoch);
                    g.installed_revision = revision;
                    g.reloads_applied = g.reloads_applied.saturating_add(1);
                    g.attachment.active_form_id = Some(program_id.clone());
                    g.attachment.program_revision = revision;
                    g.attachment.epoch = g.last_epoch;
                    (
                        BridgeResponse::Applied {
                            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                            pid: std::process::id(),
                            tenant_id,
                            agent_id,
                            program_id,
                            revision,
                            epoch: g.last_epoch,
                            reloads_applied: g.reloads_applied,
                            snapshot_state,
                        },
                        false,
                    )
                }
                Ok(Err(err)) => {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (rejected("reload_failed", err, &g), false)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        BridgeResponse::Queued {
                            protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                            pid: std::process::id(),
                            program_id,
                            revision,
                            epoch,
                            preserved_revision: g.installed_revision,
                        },
                        false,
                    )
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        rejected(
                            "runtime_disconnected",
                            "Rune VM closed before applying reload".into(),
                            &g,
                        ),
                        false,
                    )
                }
            }
        }
        BridgeRequest::Shutdown { .. } => {
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            g.shutdown_requested = true;
            g.attachment.native_rune_window_connected = false;
            (
                BridgeResponse::Ack {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    tenant_id: g.attachment.tenant_id.clone(),
                    agent_id: g.attachment.agent_id.clone(),
                    anchored_page_id: g.attachment.anchored_page_id.clone(),
                    active_form_id: g.attachment.active_form_id.clone(),
                    installed_revision: g.installed_revision,
                    epoch: g.last_epoch,
                    native_rune_window_connected: false,
                    reloads_applied: g.reloads_applied,
                    snapshot_state: None,
                },
                true,
            )
        }
    }
}

/// Client helper used by integration tests to send a single bounded, timed request
/// over `platinum.theo-rune-bridge/1`.
#[cfg(unix)]
pub fn send_bridge_request(
    socket_path: &Path,
    req: &BridgeRequest,
) -> std::io::Result<BridgeResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
    let line = serde_json::to_string(req).map_err(std::io::Error::other)?;
    writeln!(stream, "{line}")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line(&mut reader, MAX_IPC_FRAME_BYTES)?
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "empty response"))?;
    serde_json::from_str(&resp_line).map_err(std::io::Error::other)
}
