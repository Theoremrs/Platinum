//! Hardened cross-process Unix-domain socket IPC bridge (`platinum.theo-rune-bridge/1`)
//! anchoring the standalone native Rune Theo companion beside GPUI Platinum.

use std::collections::{BTreeSet, VecDeque};
use std::io::{BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
pub use theo_bridge_protocol::{
    ALLOWED_CAPABILITY_NAMES, AuthTokenPolicy, BRIDGE_PROTOCOL_VERSION, BridgeOperationKind,
    BridgeOperationReceipt, BridgeOperationRequest, BridgeRequest, BridgeResponse, FrameReadError,
    MAX_CONCURRENT_CLIENTS, MAX_IPC_FRAME_BYTES, MAX_PENDING_OPERATIONS, MAX_SOURCE_BYTES,
    SOCKET_IO_TIMEOUT, WireRuneAttachment as AnchoredRuneAttachment, prepare_secure_socket_path,
    read_bounded_line, send_bridge_request, validate_declared_capabilities,
    validate_instrument_source, verify_peer_same_uid,
};

const RELOAD_APPLY_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Command delivered from an IPC client handler to the Rune VM owner thread.
pub enum RuntimeCommand {
    ApplyReload {
        program_id: String,
        revision: u64,
        epoch: u64,
        declared_capabilities: Vec<String>,
        source_js: String,
        reply: mpsc::SyncSender<Result<Option<Value>, String>>,
    },
    DeliverReceipt {
        receipt: BridgeOperationReceipt,
    },
    QuerySnapshot {
        reply: mpsc::SyncSender<Option<Value>>,
    },
}

/// Shared state coordinated between the Unix socket bridge and the Rune UI runtime.
pub struct SharedBridgeState {
    pub attachment: AnchoredRuneAttachment,
    pub auth_policy: AuthTokenPolicy,
    pub bound_tenant_id: Option<String>,
    pub bound_agent_id: Option<String>,
    pub last_epoch: u64,
    pub installed_revision: u64,
    pub reloads_applied: u64,
    pub granted_capabilities: BTreeSet<String>,
    pub pending_operations: VecDeque<BridgeOperationRequest>,
    pub last_receipt: Option<BridgeOperationReceipt>,
    pub next_operation_seq: u64,
    pub shutdown_requested: bool,
    waker: Option<rune::Waker>,
    cmd_tx: Option<mpsc::SyncSender<RuntimeCommand>>,
}

impl Default for SharedBridgeState {
    fn default() -> Self {
        Self {
            attachment: AnchoredRuneAttachment::default(),
            auth_policy: AuthTokenPolicy::UnauthenticatedLocalDev,
            bound_tenant_id: None,
            bound_agent_id: None,
            last_epoch: 0,
            installed_revision: 1,
            reloads_applied: 0,
            granted_capabilities: BTreeSet::new(),
            pending_operations: VecDeque::new(),
            last_receipt: None,
            next_operation_seq: 0,
            shutdown_requested: false,
            waker: None,
            cmd_tx: None,
        }
    }
}

impl SharedBridgeState {
    /// Construct bridge state wired to a bounded Rune VM command channel with fail-closed
    /// validation of `expected_auth_token`.
    pub fn try_with_runtime(
        expected_auth_token: Option<String>,
    ) -> Result<(Arc<Mutex<Self>>, mpsc::Receiver<RuntimeCommand>), String> {
        let auth_policy = AuthTokenPolicy::from_optional_env(expected_auth_token)?;
        let (tx, rx) = mpsc::sync_channel(16);
        let state = Self {
            auth_policy,
            cmd_tx: Some(tx),
            ..Self::default()
        };
        Ok((Arc::new(Mutex::new(state)), rx))
    }

    /// Construct bridge state wired to a bounded Rune VM command channel, panicking fail-closed
    /// if an empty/whitespace auth token was supplied.
    #[must_use]
    pub fn with_runtime(
        expected_auth_token: Option<String>,
    ) -> (Arc<Mutex<Self>>, mpsc::Receiver<RuntimeCommand>) {
        Self::try_with_runtime(expected_auth_token)
            .expect("invalid PLATINUM_THEO_RUNE_TOKEN configuration")
    }

    pub fn attach_command_sender(&mut self, tx: mpsc::SyncSender<RuntimeCommand>) {
        self.cmd_tx = Some(tx);
    }

    pub fn set_waker(&mut self, waker: rune::Waker) {
        self.waker = Some(waker);
    }

    pub fn wake(&self) {
        if let Some(ref waker) = self.waker {
            waker();
        }
    }

    /// Queue a capability- and attachment-gated Theorem owner operation requested by `@platinum/host`.
    pub fn queue_operation_from_script(
        &mut self,
        op_name: &str,
        summary: &str,
        body: &str,
    ) -> Value {
        let Some(kind) = BridgeOperationKind::from_wire_name(op_name) else {
            return json!({
                "accepted": false,
                "code": "unknown_operation",
                "message": format!("unsupported host operation `{op_name}`"),
            });
        };
        if self.bound_tenant_id.is_none() || !self.attachment.native_rune_window_connected {
            return json!({
                "accepted": false,
                "code": "unattached_session",
                "message": "companion must be synced with GPUI Platinum before invoking Theorem operations",
            });
        }
        let Some(resource_ref) = self.attachment.bound_resources.first().cloned() else {
            return json!({
                "accepted": false,
                "code": "unbound_resource",
                "message": "no Theorem resource is bound to the active companion session",
            });
        };
        let req_cap = kind.required_capability();
        if !self.granted_capabilities.contains(req_cap) {
            return json!({
                "accepted": false,
                "code": "capability_denied",
                "message": format!("capability `{req_cap}` is not granted to this instrument"),
            });
        }
        if self.pending_operations.len() >= MAX_PENDING_OPERATIONS {
            return json!({
                "accepted": false,
                "code": "queue_full",
                "message": "outbound operation queue is full",
            });
        }

        self.next_operation_seq = self.next_operation_seq.saturating_add(1);
        let request_id = format!("rune-op-{}-{}", self.last_epoch, self.next_operation_seq);
        let op = BridgeOperationRequest {
            request_id: request_id.clone(),
            operation: kind,
            resource_ref: resource_ref.clone(),
            summary: summary.to_string(),
            body: body.to_string(),
            epoch: self.last_epoch,
        };
        self.pending_operations.push_back(op);
        self.wake();
        json!({
            "accepted": true,
            "request_id": request_id,
            "resource_ref": resource_ref,
            "epoch": self.last_epoch,
        })
    }
}

#[cfg(unix)]
struct ClientSlotGuard(Arc<AtomicUsize>);

#[cfg(unix)]
impl Drop for ClientSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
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
                        // macOS/BSD inherit O_NONBLOCK from the listening socket onto accepted
                        // streams; restore blocking mode so SO_RCVTIMEO/SO_SNDTIMEO govern framing.
                        let _ = stream.set_nonblocking(false);
                        let current = active_clients.fetch_add(1, Ordering::AcqRel);
                        let slot_guard = ClientSlotGuard(active_clients.clone());
                        if current >= MAX_CONCURRENT_CLIENTS {
                            drop(slot_guard);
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
                        let _ = thread::Builder::new()
                            .name("theo-rune-bridge-client".into())
                            .spawn(move || {
                                let _slot = slot_guard;
                                let should_stop = handle_client(stream, &shared_c);
                                if should_stop {
                                    stop_c.store(true, Ordering::Release);
                                }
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
                        code: err.wire_code().into(),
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

    let (proto, token) = req.auth_header();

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
        if !g.auth_policy.verify(token) {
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
            let (cmd_tx, waker) = {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                (g.cmd_tx.clone(), g.waker.clone())
            };
            let snapshot_state = if let Some(tx) = cmd_tx {
                let (rtx, rrx) = mpsc::sync_channel(1);
                if tx
                    .try_send(RuntimeCommand::QuerySnapshot { reply: rtx })
                    .is_ok()
                {
                    if let Some(w) = waker {
                        w();
                    }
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
            g.wake();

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
            declared_capabilities,
            source_js,
            ..
        } => {
            if let Err(reason) = validate_instrument_source(&source_js) {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                return (rejected("confinement_refused", reason, &g), false);
            }
            if let Err(reason) = validate_declared_capabilities(&declared_capabilities) {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                return (rejected("invalid_capabilities", reason, &g), false);
            }

            let (cmd_tx, waker) = {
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
                (g.cmd_tx.clone(), g.waker.clone())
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
                    declared_capabilities,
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
            if let Some(w) = waker {
                w();
            }

            match reply_rx.recv_timeout(RELOAD_APPLY_TIMEOUT) {
                Ok(Ok(snapshot_state)) => {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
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
        BridgeRequest::DrainPendingOperations { .. } => {
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            let operations: Vec<BridgeOperationRequest> = g.pending_operations.drain(..).collect();
            (
                BridgeResponse::PendingOperations {
                    protocol_version: BRIDGE_PROTOCOL_VERSION.into(),
                    pid: std::process::id(),
                    epoch: g.last_epoch,
                    operations,
                },
                false,
            )
        }
        BridgeRequest::DeliverOperationReceipt { receipt, .. } => {
            let (cmd_tx, waker, resp) = {
                let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                if g.bound_tenant_id.is_none() {
                    return (
                        rejected(
                            "unattached_session",
                            "must SyncAttachment before DeliverOperationReceipt".into(),
                            &g,
                        ),
                        false,
                    );
                }
                if receipt.epoch == 0 || receipt.epoch > g.last_epoch {
                    return (
                        rejected(
                            "invalid_epoch",
                            format!(
                                "receipt epoch {} outside active session epoch {}",
                                receipt.epoch, g.last_epoch
                            ),
                            &g,
                        ),
                        false,
                    );
                }
                g.last_receipt = Some(receipt.clone());
                let ack = BridgeResponse::Ack {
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
                };
                (g.cmd_tx.clone(), g.waker.clone(), ack)
            };
            if let Some(tx) = cmd_tx {
                let _ = tx.try_send(RuntimeCommand::DeliverReceipt { receipt });
            }
            if let Some(w) = waker {
                w();
            }
            (resp, false)
        }
        BridgeRequest::Shutdown { .. } => {
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            g.shutdown_requested = true;
            g.attachment.native_rune_window_connected = false;
            g.wake();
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
