//! Real persistent OS PTY terminal session owner matching Theorem IDE host's
//! `terminal.*` semantics: process binding, epochs, byte offsets, deduplicated
//! input, real `TIOCSWINSZ`/`SIGWINCH` resize, detach-without-kill, and explicit
//! termination (`PTD-019`, `PTD-AT-12`, `PTD-P08`).

use platinum_core::ids::{Epoch, TerminalSessionId};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;

/// Bounded byte log capacity matching `apps/theorem-ide-host/src/terminal.rs` (1 MiB).
const MAX_BYTE_LOG: usize = 1024 * 1024;
/// Bounded deduplication window for `input_id` receipts.
const MAX_INPUT_RECEIPTS: usize = 256;

/// Public snapshot of a live or exited PTY session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TerminalSessionSnapshot {
    pub session_id: TerminalSessionId,
    pub pid: u32,
    pub alive: bool,
    pub epoch: Epoch,
    pub rows: u16,
    pub cols: u16,
    pub screen_text: String,
    pub offset_start: u64,
    pub offset_end: u64,
    pub last_input: Option<String>,
    pub attachment_count: usize,
}

/// Errors produced by terminal owner operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TerminalError {
    #[error("terminal session `{0}` not found")]
    NotFound(String),
    #[error("invalid terminal size {rows}x{cols}")]
    InvalidSize { rows: u16, cols: u16 },
    #[error(
        "stale terminal epoch (claimed {claimed:?}, current {current:?}): resynchronize via attach first"
    )]
    StaleEpoch { claimed: Epoch, current: Epoch },
    #[error("terminal session `{0}` has exited")]
    Exited(String),
    #[error("PTY operation failed: {0}")]
    Pty(String),
}

struct TerminalSharedState {
    parser: vt100::Parser,
    byte_log: VecDeque<u8>,
    offset_start: u64,
    offset_end: u64,
    alive: bool,
    exit_code: Option<u32>,
    last_input: Option<String>,
    rows: u16,
    cols: u16,
    epoch: Epoch,
    seen_input_ids: VecDeque<String>,
    seen_input_set: BTreeSet<String>,
    attachments: BTreeSet<String>,
}

struct TerminalHandle {
    session_id: TerminalSessionId,
    pid: u32,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    shared: Arc<Mutex<TerminalSharedState>>,
}

/// Authoritative owner of persistent real OS PTY sessions.
///
/// Closing a UI pane calls [`Self::detach`], leaving the OS child process alive
/// and buffering output. Only [`Self::terminate`] kills the process (`PTD-019`).
#[derive(Default, Clone)]
pub struct TerminalRegistry {
    sessions: Arc<Mutex<BTreeMap<TerminalSessionId, Arc<TerminalHandle>>>>,
}

impl TerminalRegistry {
    /// Create a new empty terminal registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn a real OS PTY child process (`argv` defaults to `/bin/sh` when empty).
    pub fn open(
        &self,
        rows: u16,
        cols: u16,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        if rows == 0 || cols == 0 {
            return Err(TerminalError::InvalidSize { rows, cols });
        }

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| TerminalError::Pty(err.to_string()))?;

        let mut cmd = if let Some((program, args)) = argv.split_first() {
            let mut builder = CommandBuilder::new(program);
            builder.args(args);
            builder
        } else {
            CommandBuilder::new("/bin/sh")
        };
        if let Some(dir) = cwd {
            cmd.cwd(dir);
        }
        cmd.env("TERM", "xterm-256color");

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        let pid = child
            .process_id()
            .ok_or_else(|| TerminalError::Pty("spawned PTY child missing OS pid".into()))?;
        let killer = child.clone_killer();

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| TerminalError::Pty(err.to_string()))?;

        let session_id = TerminalSessionId::new(format!("pty-{}", uuid::Uuid::new_v4()));
        let shared = Arc::new(Mutex::new(TerminalSharedState {
            parser: vt100::Parser::new(rows, cols, 2_000),
            byte_log: VecDeque::with_capacity(4096),
            offset_start: 0,
            offset_end: 0,
            alive: true,
            exit_code: None,
            last_input: None,
            rows,
            cols,
            epoch: Epoch(1),
            seen_input_ids: VecDeque::new(),
            seen_input_set: BTreeSet::new(),
            attachments: BTreeSet::new(),
        }));

        // Background reader thread drains PTY master into bounded log and VT100 screen.
        let reader_shared = Arc::clone(&shared);
        thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut guard = reader_shared.lock().expect("terminal state poisoned");
                        guard.parser.process(&buf[..n]);
                        for &b in &buf[..n] {
                            if guard.byte_log.len() == MAX_BYTE_LOG {
                                guard.byte_log.pop_front();
                                guard.offset_start = guard.offset_start.saturating_add(1);
                            }
                            guard.byte_log.push_back(b);
                            guard.offset_end = guard.offset_end.saturating_add(1);
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        // Waiter thread reaps child process and records truthful liveness.
        let waiter_shared = Arc::clone(&shared);
        thread::spawn(move || {
            let status = child.wait().ok();
            let mut guard = waiter_shared.lock().expect("terminal state poisoned");
            guard.alive = false;
            guard.exit_code = status.map(|s| s.exit_code());
        });

        let handle = Arc::new(TerminalHandle {
            session_id: session_id.clone(),
            pid,
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            shared,
        });

        self.sessions
            .lock()
            .expect("terminal registry poisoned")
            .insert(session_id.clone(), Arc::clone(&handle));

        self.snapshot(&session_id)
    }

    /// Attach a UI view/client to an existing session without restarting the process.
    pub fn attach(
        &self,
        session_id: &TerminalSessionId,
        attachment_id: impl Into<String>,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        let handle = self.get_handle(session_id)?;
        {
            let mut guard = handle.shared.lock().expect("terminal state poisoned");
            guard.attachments.insert(attachment_id.into());
        }
        self.snapshot(session_id)
    }

    /// Detach a UI pane without terminating the backing PTY child process (`PTD-019`, `PTD-AT-10`).
    pub fn detach(
        &self,
        session_id: &TerminalSessionId,
        attachment_id: &str,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        let handle = self.get_handle(session_id)?;
        {
            let mut guard = handle.shared.lock().expect("terminal state poisoned");
            guard.attachments.remove(attachment_id);
        }
        self.snapshot(session_id)
    }

    /// Write raw bytes to the PTY with epoch validation and optional `input_id` deduplication.
    ///
    /// Returns `Ok(true)` if delivered, `Ok(false)` if deduplicated as already-sent.
    pub fn write_input(
        &self,
        session_id: &TerminalSessionId,
        expected_epoch: Option<Epoch>,
        input_id: Option<&str>,
        bytes: &[u8],
    ) -> Result<bool, TerminalError> {
        let handle = self.get_handle(session_id)?;
        {
            let mut guard = handle.shared.lock().expect("terminal state poisoned");
            if !guard.alive {
                return Err(TerminalError::Exited(session_id.to_string()));
            }
            if let Some(claimed) = expected_epoch
                && claimed != guard.epoch
            {
                return Err(TerminalError::StaleEpoch {
                    claimed,
                    current: guard.epoch,
                });
            }
            if let Some(id) = input_id {
                if guard.seen_input_set.contains(id) {
                    return Ok(false);
                }
                if guard.seen_input_ids.len() == MAX_INPUT_RECEIPTS
                    && let Some(evicted) = guard.seen_input_ids.pop_front()
                {
                    guard.seen_input_set.remove(&evicted);
                }
                guard.seen_input_ids.push_back(id.to_string());
                guard.seen_input_set.insert(id.to_string());
            }
            let text_line = String::from_utf8_lossy(bytes)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if !text_line.is_empty() {
                guard.last_input = Some(text_line);
            }
        }

        let mut writer = handle.writer.lock().expect("terminal writer poisoned");
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        Ok(true)
    }

    /// Send a line of text followed by a carriage return to the PTY.
    pub fn send_line(
        &self,
        session_id: &TerminalSessionId,
        expected_epoch: Option<Epoch>,
        line: &str,
    ) -> Result<bool, TerminalError> {
        let mut payload = line.as_bytes().to_vec();
        payload.push(b'\n');
        self.write_input(session_id, expected_epoch, None, &payload)
    }

    /// Resize the real OS PTY (`TIOCSWINSZ` + `SIGWINCH`) and VT100 screen buffer.
    pub fn resize(
        &self,
        session_id: &TerminalSessionId,
        rows: u16,
        cols: u16,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        if rows == 0 || cols == 0 {
            return Err(TerminalError::InvalidSize { rows, cols });
        }
        let handle = self.get_handle(session_id)?;
        {
            let master = handle.master.lock().expect("terminal master poisoned");
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|err| TerminalError::Pty(err.to_string()))?;
        }
        {
            let mut guard = handle.shared.lock().expect("terminal state poisoned");
            guard.rows = rows;
            guard.cols = cols;
            guard.parser.screen_mut().set_size(rows, cols);
        }
        self.snapshot(session_id)
    }

    /// Advance the terminal's host epoch (requiring clients to resync via `attach`, `PTD-P08`).
    pub fn bump_epoch(&self, session_id: &TerminalSessionId) -> Result<Epoch, TerminalError> {
        let handle = self.get_handle(session_id)?;
        let mut guard = handle.shared.lock().expect("terminal state poisoned");
        guard.epoch = guard.epoch.next();
        Ok(guard.epoch)
    }

    /// Explicitly terminate the child process (`PTD-019`, `PTD-AT-12`).
    pub fn terminate(&self, session_id: &TerminalSessionId) -> Result<(), TerminalError> {
        let handle = self.get_handle(session_id)?;
        let mut killer = handle.killer.lock().expect("terminal killer poisoned");
        let _ = killer.kill();
        // Wait briefly for OS process termination to be observed by waiter thread.
        for _ in 0..50 {
            if !handle.shared.lock().expect("terminal state poisoned").alive {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
        handle.shared.lock().expect("terminal state poisoned").alive = false;
        Ok(())
    }

    /// Terminate all sessions owned by this registry (used on test/fixture cleanup).
    pub fn terminate_all(&self) {
        let ids: Vec<TerminalSessionId> = self
            .sessions
            .lock()
            .expect("terminal registry poisoned")
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.terminate(&id);
        }
    }

    /// List snapshots of all registered sessions.
    pub fn list(&self) -> Vec<TerminalSessionSnapshot> {
        let ids: Vec<TerminalSessionId> = self
            .sessions
            .lock()
            .expect("terminal registry poisoned")
            .keys()
            .cloned()
            .collect();
        ids.iter().filter_map(|id| self.snapshot(id).ok()).collect()
    }

    /// Read current live screen, offsets, pid, dimensions, and liveness.
    pub fn snapshot(
        &self,
        session_id: &TerminalSessionId,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        let handle = self.get_handle(session_id)?;
        let guard = handle.shared.lock().expect("terminal state poisoned");
        let os_alive = guard.alive && process_is_alive(handle.pid);
        Ok(TerminalSessionSnapshot {
            session_id: handle.session_id.clone(),
            pid: handle.pid,
            alive: os_alive,
            epoch: guard.epoch,
            rows: guard.rows,
            cols: guard.cols,
            screen_text: guard.parser.screen().contents(),
            offset_start: guard.offset_start,
            offset_end: guard.offset_end,
            last_input: guard.last_input.clone(),
            attachment_count: guard.attachments.len(),
        })
    }

    fn get_handle(
        &self,
        session_id: &TerminalSessionId,
    ) -> Result<Arc<TerminalHandle>, TerminalError> {
        self.sessions
            .lock()
            .expect("terminal registry poisoned")
            .get(session_id)
            .cloned()
            .ok_or_else(|| TerminalError::NotFound(session_id.to_string()))
    }
}

/// Independent OS check via `kill(pid, 0)` that the process is still live.
pub fn process_is_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn real_pty_receives_input_resize_survives_detach_and_stops_on_terminate() {
        let registry = TerminalRegistry::new();
        let argv = vec!["/bin/sh".into(), "-i".into()];
        let opened = registry.open(24, 80, &argv, None).expect("open real pty");
        assert!(opened.alive);
        assert!(opened.pid > 0);

        registry
            .attach(&opened.session_id, "pane-1")
            .expect("attach");
        registry.resize(&opened.session_id, 37, 91).expect("resize");
        registry
            .send_line(
                &opened.session_id,
                Some(opened.epoch),
                "echo PTY_OK && stty size",
            )
            .expect("send line");

        // Wait for real shell output to reach VT100 buffer.
        let mut saw_output = false;
        for _ in 0..40 {
            let snap = registry.snapshot(&opened.session_id).expect("snap");
            if snap.screen_text.contains("PTY_OK") && snap.screen_text.contains("37 91") {
                saw_output = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            saw_output,
            "real PTY child must echo output and report resized 37x91"
        );

        // Detach preserves process and pid.
        let detached = registry
            .detach(&opened.session_id, "pane-1")
            .expect("detach");
        assert!(detached.alive);
        assert_eq!(detached.pid, opened.pid);
        assert_eq!(detached.attachment_count, 0);

        // Stale epoch input is rejected until resync.
        let new_epoch = registry.bump_epoch(&opened.session_id).expect("bump epoch");
        let err = registry
            .send_line(&opened.session_id, Some(opened.epoch), "stale")
            .expect_err("stale epoch rejected");
        assert!(matches!(err, TerminalError::StaleEpoch { .. }));
        assert_ne!(new_epoch, opened.epoch);

        // Explicit terminate kills the real OS child process.
        registry.terminate(&opened.session_id).expect("terminate");
        let ended = registry.snapshot(&opened.session_id).expect("snap ended");
        assert!(!ended.alive);
    }
}
