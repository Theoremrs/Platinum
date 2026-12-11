//! Shared zero-GUI wire protocol, bounded framing, peer-UID/token authentication,
//! and confinement checks for `platinum.theo-rune-bridge/1`.
//!
//! Shared between GPUI Platinum (`platinum-theo`) and the standalone native Rune
//! Theo companion (`apps/theo-rune`) without introducing any GUI, browser, winit,
//! wgpu, or parley dependencies into either workspace.

use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical wire protocol identifier for anchored Rune <-> GPUI Platinum sessions.
pub const BRIDGE_PROTOCOL_VERSION: &str = "platinum.theo-rune-bridge/1";
/// Maximum newline-delimited JSON frame size accepted over the Unix-domain socket.
pub const MAX_IPC_FRAME_BYTES: usize = 128 * 1024;
/// Maximum JS/PsychoScript source bytes accepted in a hot-reload message.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
/// Maximum concurrent client handlers accepted on one companion listener.
pub const MAX_CONCURRENT_CLIENTS: usize = 8;
/// Maximum outbound Theorem owner operations queued by the companion awaiting drain.
pub const MAX_PENDING_OPERATIONS: usize = 32;
/// Per-socket read/write I/O deadline.
pub const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(3);

/// Allowed `ProgramCapability` wire identifiers (`TR-PTL-05`).
pub const ALLOWED_CAPABILITY_NAMES: &[&str] = &[
    "read_bound_resource",
    "update_bound_object",
    "post_xanadu_finding",
    "request_responsibility",
    "observe_page",
    "read_signal",
    "invoke_audio",
    "invoke_capture",
];

/// Wire-serialized attachment descriptor shared by GPUI Platinum and `apps/theo-rune`.
///
/// Defaults to an honestly disconnected state (never fabricates a connected fixture).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRuneAttachment {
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

impl Default for WireRuneAttachment {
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

/// Canonical Theorem owner operations an authored Rune instrument may request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeOperationKind {
    UpdateBoundObject,
    PostXanaduFinding,
    RequestResponsibility,
}

impl BridgeOperationKind {
    /// Required capability name for this host operation.
    #[must_use]
    pub const fn required_capability(self) -> &'static str {
        match self {
            Self::UpdateBoundObject => "update_bound_object",
            Self::PostXanaduFinding => "post_xanadu_finding",
            Self::RequestResponsibility => "request_responsibility",
        }
    }

    /// Parse a snake_case operation identifier from JS `@platinum/host`.
    #[must_use]
    pub fn from_wire_name(name: &str) -> Option<Self> {
        match name {
            "update_bound_object" => Some(Self::UpdateBoundObject),
            "post_xanadu_finding" => Some(Self::PostXanaduFinding),
            "request_responsibility" => Some(Self::RequestResponsibility),
            _ => None,
        }
    }
}

/// Outbound Theorem owner operation emitted by an interactive Rune instrument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeOperationRequest {
    pub request_id: String,
    pub operation: BridgeOperationKind,
    pub resource_ref: String,
    pub summary: String,
    pub body: String,
    pub epoch: u64,
}

/// Canonical owner receipt delivered from GPUI Platinum back to the Rune companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeOperationReceipt {
    pub request_id: String,
    pub outcome: String,
    pub summary: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_ref: Option<String>,
    pub epoch: u64,
}

/// Request messages sent over `platinum.theo-rune-bridge/1`.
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
    DrainPendingOperations {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
    },
    DeliverOperationReceipt {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
        receipt: BridgeOperationReceipt,
    },
    Shutdown {
        protocol_version: String,
        #[serde(default)]
        auth_token: Option<String>,
    },
}

impl BridgeRequest {
    /// Extract `(protocol_version, auth_token)` from any request variant.
    #[must_use]
    pub fn auth_header(&self) -> (&str, Option<&str>) {
        match self {
            Self::Ping {
                protocol_version,
                auth_token,
            }
            | Self::QueryState {
                protocol_version,
                auth_token,
            }
            | Self::SyncAttachment {
                protocol_version,
                auth_token,
                ..
            }
            | Self::HotReloadInstrument {
                protocol_version,
                auth_token,
                ..
            }
            | Self::DrainPendingOperations {
                protocol_version,
                auth_token,
            }
            | Self::DeliverOperationReceipt {
                protocol_version,
                auth_token,
                ..
            }
            | Self::Shutdown {
                protocol_version,
                auth_token,
            } => (protocol_version.as_str(), auth_token.as_deref()),
        }
    }
}

/// Truthful structured responses returned by the standalone Rune companion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeResponse {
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot_state: Option<Value>,
    },
    PendingOperations {
        protocol_version: String,
        pid: u32,
        epoch: u64,
        operations: Vec<BridgeOperationRequest>,
    },
    Rejected {
        protocol_version: String,
        code: String,
        message: String,
        preserved_revision: u64,
        epoch: u64,
    },
}

/// Fail-closed bearer-token authentication policy.
///
/// Setting `PLATINUM_THEO_RUNE_TOKEN=""` or whitespace-only is rejected as an explicit
/// configuration error instead of silently disabling authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthTokenPolicy {
    RequireToken(String),
    UnauthenticatedLocalDev,
}

impl AuthTokenPolicy {
    /// Parse an optional environment token value fail-closed.
    pub fn from_optional_env(raw: Option<String>) -> Result<Self, String> {
        match raw {
            None => Ok(Self::UnauthenticatedLocalDev),
            Some(tok) if tok.trim().is_empty() => Err(
                "PLATINUM_THEO_RUNE_TOKEN must not be empty or whitespace-only (fail-closed)"
                    .into(),
            ),
            Some(tok) => Ok(Self::RequireToken(tok)),
        }
    }

    /// Verify a request token in constant time.
    #[must_use]
    pub fn verify(&self, provided: Option<&str>) -> bool {
        match (self, provided) {
            (Self::UnauthenticatedLocalDev, _) => true,
            (Self::RequireToken(expected), Some(actual)) => {
                constant_time_eq(expected.as_bytes(), actual.as_bytes())
            }
            (Self::RequireToken(_), None) => false,
        }
    }
}

/// Constant-time byte slice equality check.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Validate that every declared capability belongs to the bounded [`ALLOWED_CAPABILITY_NAMES`] set.
pub fn validate_declared_capabilities(caps: &[String]) -> Result<(), String> {
    for cap in caps {
        if !ALLOWED_CAPABILITY_NAMES.contains(&cap.as_str()) {
            return Err(format!("unsupported or unpermitted capability `{cap}`"));
        }
    }
    Ok(())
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
    // Collapse ASCII whitespace so `require ( 'fs' )` or `eval (` cannot bypass substring checks.
    let compact: String = source_js
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    const FORBIDDEN_COMPACT: &[(&str, &str)] = &[
        ("require(\"fs\")", "filesystem module escape forbidden"),
        ("require('fs')", "filesystem module escape forbidden"),
        ("require(`fs`)", "filesystem module escape forbidden"),
        ("require(\"node:fs\")", "filesystem module escape forbidden"),
        ("require('node:fs')", "filesystem module escape forbidden"),
        (
            "require(\"child_process\")",
            "process spawn escape forbidden",
        ),
        ("require('child_process')", "process spawn escape forbidden"),
        ("require(\"net\")", "network socket escape forbidden"),
        ("require('net')", "network socket escape forbidden"),
        ("require(\"http\")", "network http escape forbidden"),
        ("require('http')", "network http escape forbidden"),
        ("require(\"https\")", "network https escape forbidden"),
        ("require('https')", "network https escape forbidden"),
        ("process.env", "host environment access forbidden"),
        ("Deno.", "host runtime escape forbidden"),
        ("Bun.", "host runtime escape forbidden"),
        ("XMLHttpRequest", "untrusted network access forbidden"),
        ("WebSocket", "untrusted network access forbidden"),
        ("fetch(", "untrusted network fetch forbidden"),
        ("eval(", "dynamic code evaluation forbidden"),
        ("Function(", "dynamic Function constructor forbidden"),
    ];
    for (pat, reason) in FORBIDDEN_COMPACT {
        if compact.contains(pat) {
            return Err(format!("confinement refused script: {reason} (`{pat}`)"));
        }
    }
    Ok(())
}

/// Categorized frame-reading failure so rejection codes never mislabel timeouts or UTF-8
/// errors as `frame_too_large`.
#[derive(Debug)]
pub enum FrameReadError {
    FrameTooLarge { max_bytes: usize },
    InvalidUtf8(String),
    IoTimeout(String),
    Io(std::io::Error),
}

impl FrameReadError {
    /// Machine-readable wire rejection code.
    #[must_use]
    pub const fn wire_code(&self) -> &'static str {
        match self {
            Self::FrameTooLarge { .. } => "frame_too_large",
            Self::InvalidUtf8(_) => "invalid_utf8",
            Self::IoTimeout(_) => "io_timeout",
            Self::Io(_) => "io_error",
        }
    }

    /// Convert into `std::io::Error` for client callers.
    #[must_use]
    pub fn into_io_error(self) -> std::io::Error {
        match self {
            Self::FrameTooLarge { max_bytes } => std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("IPC frame exceeds maximum allowed size ({max_bytes} bytes)"),
            ),
            Self::InvalidUtf8(msg) => std::io::Error::new(std::io::ErrorKind::InvalidData, msg),
            Self::IoTimeout(msg) => std::io::Error::new(std::io::ErrorKind::TimedOut, msg),
            Self::Io(err) => err,
        }
    }
}

impl std::fmt::Display for FrameReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FrameTooLarge { max_bytes } => {
                write!(
                    f,
                    "IPC frame exceeds maximum allowed size ({max_bytes} bytes)"
                )
            }
            Self::InvalidUtf8(msg) | Self::IoTimeout(msg) => f.write_str(msg),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

/// Read a single newline-delimited UTF-8 frame bounded strictly to `max_bytes`.
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, FrameReadError> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_bytes + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf).map_err(|err| {
        if matches!(
            err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            FrameReadError::IoTimeout(err.to_string())
        } else {
            FrameReadError::Io(err)
        }
    })?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(FrameReadError::FrameTooLarge { max_bytes });
    }
    let line = String::from_utf8(buf).map_err(|e| FrameReadError::InvalidUtf8(e.to_string()))?;
    Ok(Some(line))
}

#[cfg(unix)]
pub fn current_euid() -> u32 {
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
pub fn verify_peer_same_uid(stream: &UnixStream) -> std::io::Result<()> {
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
pub fn verify_peer_same_uid(stream: &UnixStream) -> std::io::Result<()> {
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
/// is NOT a symlink or regular file before binding.
#[cfg(unix)]
pub fn prepare_secure_socket_path(socket_path: &Path) -> std::io::Result<()> {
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

/// Send one bounded, timed JSON-line request over a Unix-domain socket and decode the response.
#[cfg(unix)]
pub fn send_bridge_request(
    socket_path: &Path,
    req: &BridgeRequest,
) -> std::io::Result<BridgeResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));

    let line = serde_json::to_string(req).map_err(std::io::Error::other)?;
    if line.len() + 1 > MAX_IPC_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("IPC request exceeds max frame size ({MAX_IPC_FRAME_BYTES} bytes)"),
        ));
    }
    writeln!(stream, "{line}")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line(&mut reader, MAX_IPC_FRAME_BYTES)
        .map_err(FrameReadError::into_io_error)?
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "companion closed socket without response",
            )
        })?;
    serde_json::from_str(&resp_line).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_token_policy_fails_closed_on_empty_or_whitespace_token() {
        assert!(AuthTokenPolicy::from_optional_env(Some(String::new())).is_err());
        assert!(AuthTokenPolicy::from_optional_env(Some("   \t ".into())).is_err());
        assert_eq!(
            AuthTokenPolicy::from_optional_env(None).expect("unset"),
            AuthTokenPolicy::UnauthenticatedLocalDev
        );
        let policy = AuthTokenPolicy::from_optional_env(Some("secret-123".into())).expect("token");
        assert!(!policy.verify(None));
        assert!(!policy.verify(Some("wrong")));
        assert!(policy.verify(Some("secret-123")));
    }

    #[test]
    fn confinement_blocks_whitespace_spaced_escapes_and_unknown_capabilities() {
        for bad in [
            "const f = require ( 'fs' );",
            "eval ( '1 + 1' )",
            "new Function ( 'return 1' )",
            "fetch ( 'https://evil.test' )",
            "Deno.readTextFile('/etc/passwd')",
        ] {
            assert!(
                validate_instrument_source(bad).is_err(),
                "expected `{bad}` to be refused"
            );
        }
        assert!(validate_declared_capabilities(&["update_bound_object".into()]).is_ok());
        assert!(validate_declared_capabilities(&["shell_exec".into()]).is_err());
    }

    #[test]
    fn frame_read_error_distinguishes_invalid_utf8_from_frame_too_large() {
        let bad_utf8: &[u8] = &[0xff, 0xfe, b'\n'];
        let mut reader = std::io::Cursor::new(bad_utf8);
        let err = read_bounded_line(&mut reader, 64).expect_err("invalid utf8");
        assert_eq!(err.wire_code(), "invalid_utf8");

        let oversized = vec![b'a'; 80];
        let mut reader2 = std::io::Cursor::new(oversized);
        let err2 = read_bounded_line(&mut reader2, 64).expect_err("too large");
        assert_eq!(err2.wire_code(), "frame_too_large");
    }
}
