//! Real persistent OS PTY terminal session owner matching Theorem IDE host's
//! `terminal.*` semantics: process binding, epochs, process generation fencing,
//! structured ANSI/256/RGB styled screen snapshots, alternate-screen + cursor
//! state, UTF-8-boundary chunked bracketed paste, validated root-relative `cwd`,
//! real `TIOCSWINSZ`/`SIGWINCH` resize, detach-without-kill, and explicit
//! termination (`PTD-019`, `PTD-AT-12`, `P3-09`, `P3-AT-22`, `P3-AT-23`).

use platinum_core::file_context::AdmittedRoot;
use platinum_core::ids::{Epoch, TerminalSessionId};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// Bounded byte log capacity matching `apps/theorem-ide-host/src/terminal.rs` (1 MiB).
const MAX_BYTE_LOG: usize = 1024 * 1024;
/// Bounded deduplication window for `input_id` receipts.
const MAX_INPUT_RECEIPTS: usize = 256;
/// Default safe chunk size for large bracketed pastes (4 KiB, strictly UTF-8 scalar-aligned).
pub const DEFAULT_PASTE_CHUNK_BYTES: usize = 4096;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Backing runtime architecture for honest process/session labeling (`P3-09 #9`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalBackendKind {
    /// Local host OS PTY managed by Platinum's `TerminalRegistry`.
    #[default]
    HostNativePty,
    /// Durable remote/herdr-managed session (only claimed when backed by Herdr).
    HerdrDurable,
}

impl TerminalBackendKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HostNativePty => "Host PTY",
            Self::HerdrDurable => "Herdr Durable",
        }
    }
}

/// Terminal cell color mapped cleanly from `vt100::Color`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl From<vt100::Color> for TerminalColor {
    fn from(c: vt100::Color) -> Self {
        match c {
            vt100::Color::Default => Self::Default,
            vt100::Color::Idx(i) => Self::Indexed(i),
            vt100::Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
        }
    }
}

/// One coalesced styled run of cells on a single terminal row (`P3-09 #1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSpan {
    pub text: String,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

/// One styled row in the rendered terminal viewport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalRow {
    pub row_index: u16,
    pub spans: Vec<TerminalSpan>,
}

/// Public snapshot of a live or exited PTY session including structured ANSI styles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TerminalSessionSnapshot {
    pub session_id: TerminalSessionId,
    pub pid: u32,
    pub process_generation: u64,
    pub alive: bool,
    pub exit_code: Option<u32>,
    pub epoch: Epoch,
    pub rows: u16,
    pub cols: u16,
    pub screen_text: String,
    pub styled_rows: Vec<TerminalRow>,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub cursor_visible: bool,
    pub alternate_screen: bool,
    pub bracketed_paste_mode: bool,
    pub application_cursor: bool,
    pub scrollback_offset: usize,
    pub offset_start: u64,
    pub offset_end: u64,
    pub last_input: Option<String>,
    pub attachment_count: usize,
    pub command_label: String,
    pub cwd_display: Option<String>,
    pub backend_kind: TerminalBackendKind,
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
    #[error(
        "stale process generation (claimed {claimed}, current {current}): refusing delivery to replacement process"
    )]
    GenerationMismatch { claimed: u64, current: u64 },
    #[error("invalid working directory relative to admitted root: `{0}`")]
    InvalidCwd(String),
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
    scrollback_offset: usize,
    seen_input_ids: VecDeque<String>,
    seen_input_set: BTreeSet<String>,
    attachments: BTreeSet<String>,
}

struct TerminalHandle {
    session_id: TerminalSessionId,
    pid: u32,
    process_generation: u64,
    command_label: String,
    cwd_display: Option<String>,
    backend_kind: TerminalBackendKind,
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

        let (mut cmd, command_label) = if let Some((program, args)) = argv.split_first() {
            let mut builder = CommandBuilder::new(program);
            builder.args(args);
            let label = if args.is_empty() {
                program.clone()
            } else {
                format!("{program} {}", args.join(" "))
            };
            (builder, label)
        } else {
            (CommandBuilder::new("/bin/sh"), "/bin/sh".to_string())
        };
        if let Some(dir) = cwd {
            cmd.cwd(dir);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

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
        let process_generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        let cwd_display = cwd.map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| p.display().to_string())
        });

        let shared = Arc::new(Mutex::new(TerminalSharedState {
            parser: vt100::Parser::new(rows, cols, 4_000),
            byte_log: VecDeque::with_capacity(4096),
            offset_start: 0,
            offset_end: 0,
            alive: true,
            exit_code: None,
            last_input: None,
            rows,
            cols,
            epoch: Epoch(1),
            scrollback_offset: 0,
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
            process_generation,
            command_label,
            cwd_display,
            backend_kind: TerminalBackendKind::HostNativePty,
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

    /// Spawn a PTY inside a validated subdirectory of an admitted root (`P3-09 #8`).
    ///
    /// Refuses path traversal (`..`), absolute paths, and symlink escapes outside the root.
    pub fn open_in_root(
        &self,
        root: &AdmittedRoot,
        relative_dir: &str,
        rows: u16,
        cols: u16,
        argv: &[String],
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        let validated = resolve_root_cwd(&root.root_path, relative_dir)?;
        self.open(rows, cols, argv, Some(&validated))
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
        self.write_input_fenced(session_id, expected_epoch, None, input_id, bytes)
    }

    /// Write bytes with optional process-generation fencing so late writes cannot
    /// cross onto a replacement session/process (`P3-AT-23`).
    pub fn write_input_fenced(
        &self,
        session_id: &TerminalSessionId,
        expected_epoch: Option<Epoch>,
        expected_generation: Option<u64>,
        input_id: Option<&str>,
        bytes: &[u8],
    ) -> Result<bool, TerminalError> {
        let handle = self.get_handle(session_id)?;
        if let Some(claimed_gen) = expected_generation
            && claimed_gen != handle.process_generation
        {
            return Err(TerminalError::GenerationMismatch {
                claimed: claimed_gen,
                current: handle.process_generation,
            });
        }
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
                guard.last_input = Some(text_line.chars().take(120).collect());
            }
        }

        let mut writer = handle.writer.lock().expect("terminal writer poisoned");
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        Ok(true)
    }

    /// Write potentially large UTF-8 text via chunked bracketed paste (`T3 scenario #8`, `P3-AT-23`).
    ///
    /// - Splits strictly on valid UTF-8 character boundaries so multibyte/emoji sequences
    ///   are NEVER split across chunks.
    /// - Wraps in `ESC[200~` .. `ESC[201~` when the PTY enabled bracketed paste mode.
    /// - Re-checks `alive`, `expected_epoch`, and `expected_generation` before every chunk
    ///   so an interrupted paste stops cleanly and never reaches a replacement process.
    pub fn write_bracketed_paste(
        &self,
        session_id: &TerminalSessionId,
        expected_epoch: Option<Epoch>,
        expected_generation: Option<u64>,
        text: &str,
        max_chunk_bytes: usize,
    ) -> Result<usize, TerminalError> {
        let snap = self.snapshot(session_id)?;
        let use_brackets = snap.bracketed_paste_mode;
        if use_brackets {
            self.write_input_fenced(
                session_id,
                expected_epoch,
                expected_generation,
                None,
                b"\x1b[200~",
            )?;
        }
        let mut chunks_sent = 0usize;
        for chunk in utf8_safe_chunks(text, max_chunk_bytes.max(16)) {
            self.write_input_fenced(
                session_id,
                expected_epoch,
                expected_generation,
                None,
                chunk.as_bytes(),
            )?;
            chunks_sent += 1;
        }
        if use_brackets {
            self.write_input_fenced(
                session_id,
                expected_epoch,
                expected_generation,
                None,
                b"\x1b[201~",
            )?;
        }
        Ok(chunks_sent)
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

    /// Set scrollback viewport offset (`0` = live bottom, `N` = N lines up).
    pub fn set_scrollback(
        &self,
        session_id: &TerminalSessionId,
        offset_lines: usize,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        let handle = self.get_handle(session_id)?;
        {
            let mut guard = handle.shared.lock().expect("terminal state poisoned");
            guard.parser.screen_mut().set_scrollback(offset_lines);
            guard.scrollback_offset = guard.parser.screen().scrollback();
        }
        self.snapshot(session_id)
    }

    /// Search retained scrollback/output lines for a case-insensitive substring (`P3-09 #5`).
    pub fn search_scrollback(
        &self,
        session_id: &TerminalSessionId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<String>, TerminalError> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let handle = self.get_handle(session_id)?;
        let guard = handle.shared.lock().expect("terminal state poisoned");
        let bytes: Vec<u8> = guard.byte_log.iter().copied().collect();
        let text = strip_ansi_escape_codes(&String::from_utf8_lossy(&bytes));
        Ok(text
            .lines()
            .filter(|line| line.to_ascii_lowercase().contains(&needle))
            .map(|l| l.trim_end().to_string())
            .take(limit)
            .collect())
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

    /// Read current live styled screen, cursor, modes, offsets, pid, dimensions, and liveness.
    pub fn snapshot(
        &self,
        session_id: &TerminalSessionId,
    ) -> Result<TerminalSessionSnapshot, TerminalError> {
        let handle = self.get_handle(session_id)?;
        let guard = handle.shared.lock().expect("terminal state poisoned");
        let os_alive = guard.alive && process_is_alive(handle.pid);
        let screen = guard.parser.screen();
        let (cursor_row, cursor_col) = screen.cursor_position();
        let styled_rows = extract_styled_rows(screen, guard.rows, guard.cols);
        Ok(TerminalSessionSnapshot {
            session_id: handle.session_id.clone(),
            pid: handle.pid,
            process_generation: handle.process_generation,
            alive: os_alive,
            exit_code: guard.exit_code,
            epoch: guard.epoch,
            rows: guard.rows,
            cols: guard.cols,
            screen_text: screen.contents(),
            styled_rows,
            cursor_row,
            cursor_col,
            cursor_visible: !screen.hide_cursor(),
            alternate_screen: screen.alternate_screen(),
            bracketed_paste_mode: screen.bracketed_paste(),
            application_cursor: screen.application_cursor(),
            scrollback_offset: screen.scrollback(),
            offset_start: guard.offset_start,
            offset_end: guard.offset_end,
            last_input: guard.last_input.clone(),
            attachment_count: guard.attachments.len(),
            command_label: handle.command_label.clone(),
            cwd_display: handle.cwd_display.clone(),
            backend_kind: handle.backend_kind,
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

/// Split a UTF-8 string into non-empty chunks each `<= max_chunk_bytes` strictly on
/// Unicode scalar boundaries (NEVER splitting multibyte characters or emoji).
pub fn utf8_safe_chunks(text: &str, max_chunk_bytes: usize) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let limit = max_chunk_bytes.max(4);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut end = (start + limit).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Single scalar longer than `limit` — advance one full char.
            let ch = text[start..].chars().next().expect("non-empty slice");
            end = start + ch.len_utf8();
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
}

fn extract_styled_rows(screen: &vt100::Screen, rows: u16, cols: u16) -> Vec<TerminalRow> {
    let mut out = Vec::with_capacity(rows as usize);
    for r in 0..rows {
        let mut spans: Vec<TerminalSpan> = Vec::new();
        for c in 0..cols {
            let Some(cell) = screen.cell(r, c) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let ch_text = if cell.has_contents() {
                cell.contents()
            } else {
                " "
            };
            let fg = TerminalColor::from(cell.fgcolor());
            let bg = TerminalColor::from(cell.bgcolor());
            let bold = cell.bold();
            let dim = cell.dim();
            let italic = cell.italic();
            let underline = cell.underline();
            let inverse = cell.inverse();

            if let Some(last) = spans.last_mut()
                && last.fg == fg
                && last.bg == bg
                && last.bold == bold
                && last.dim == dim
                && last.italic == italic
                && last.underline == underline
                && last.inverse == inverse
            {
                last.text.push_str(ch_text);
            } else {
                spans.push(TerminalSpan {
                    text: ch_text.to_string(),
                    fg,
                    bg,
                    bold,
                    dim,
                    italic,
                    underline,
                    inverse,
                });
            }
        }
        // Trim trailing default-background blank spaces for clean rendering unless row has bg fill.
        while let Some(last) = spans.last_mut() {
            if last.bg == TerminalColor::Default && !last.inverse && !last.underline {
                let trimmed = last.text.trim_end_matches(' ');
                if trimmed.is_empty() {
                    spans.pop();
                    continue;
                }
                if trimmed.len() != last.text.len() {
                    last.text.truncate(trimmed.len());
                }
            }
            break;
        }
        out.push(TerminalRow {
            row_index: r,
            spans,
        });
    }
    // Trim completely empty trailing rows below the cursor so scroll layout stays tight.
    let (cursor_r, _) = screen.cursor_position();
    while out.len() > (cursor_r as usize + 1) && out.last().is_some_and(|row| row.spans.is_empty())
    {
        out.pop();
    }
    out
}

fn resolve_root_cwd(root_path: &Path, relative_dir: &str) -> Result<PathBuf, TerminalError> {
    let trimmed = relative_dir.trim();
    let canon_root =
        fs::canonicalize(root_path).map_err(|e| TerminalError::InvalidCwd(e.to_string()))?;
    if trimmed.is_empty() || trimmed == "." {
        return Ok(canon_root);
    }
    let rel = Path::new(trimmed);
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TerminalError::InvalidCwd(relative_dir.to_string()));
            }
        }
    }
    let candidate = canon_root.join(rel);
    let canon = fs::canonicalize(&candidate)
        .map_err(|e| TerminalError::InvalidCwd(format!("{relative_dir}: {e}")))?;
    if !canon.starts_with(&canon_root) || !canon.is_dir() {
        return Err(TerminalError::InvalidCwd(relative_dir.to_string()));
    }
    Ok(canon)
}

fn strip_ansi_escape_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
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
    use platinum_core::file_context::{FileRootDomain, RootId};
    use platinum_core::ids::EnvironmentId;
    use std::time::Duration;
    use tempfile::tempdir;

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

        let detached = registry
            .detach(&opened.session_id, "pane-1")
            .expect("detach");
        assert!(detached.alive);
        assert_eq!(detached.pid, opened.pid);
        assert_eq!(detached.attachment_count, 0);

        let new_epoch = registry.bump_epoch(&opened.session_id).expect("bump epoch");
        let err = registry
            .send_line(&opened.session_id, Some(opened.epoch), "stale")
            .expect_err("stale epoch rejected");
        assert!(matches!(err, TerminalError::StaleEpoch { .. }));
        assert_ne!(new_epoch, opened.epoch);

        registry.terminate(&opened.session_id).expect("terminate");
        let ended = registry.snapshot(&opened.session_id).expect("snap ended");
        assert!(!ended.alive);
    }

    #[test]
    fn p3_at_22_styled_ansi_rgb_wide_unicode_and_alternate_screen_rendering() {
        let registry = TerminalRegistry::new();
        // Print ANSI bold red, truecolor RGB green, wide CJK + emoji, and enter alternate screen.
        let script = concat!(
            "printf '\\033[1;31mRED_BOLD\\033[0m ",
            "\\033[38;2;40;200;120mRGB_OK\\033[0m ",
            "日本語🚀\\n'; ",
            "printf '\\033[?1049h\\033[2;4HALT_TUI_VIEW'; ",
            "sleep 2"
        );
        let argv = vec!["/bin/sh".into(), "-c".into(), script.into()];
        let opened = registry.open(24, 80, &argv, None).expect("open tui pty");

        let mut saw_alt = false;
        for _ in 0..40 {
            let snap = registry.snapshot(&opened.session_id).expect("snap");
            if snap.alternate_screen && snap.screen_text.contains("ALT_TUI_VIEW") {
                saw_alt = true;
                assert_eq!(snap.cursor_row, 1); // 0-indexed row 1 == ANSI row 2
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        assert!(
            saw_alt,
            "alternate screen TUI state must be truthfully projected"
        );
        registry
            .terminate(&opened.session_id)
            .expect("terminate alt");

        // Now verify ANSI colors & wide Unicode spans directly in primary screen.
        let color_script = concat!(
            "printf '\\033[1;31mRED_BOLD\\033[0m ",
            "\\033[38;2;40;200;120mRGB_OK\\033[0m ",
            "日本語🚀\\n'; sleep 2"
        );
        let argv2 = vec!["/bin/sh".into(), "-c".into(), color_script.into()];
        let opened2 = registry.open(24, 80, &argv2, None).expect("open color pty");
        let mut saw_styled = false;
        for _ in 0..40 {
            let snap = registry.snapshot(&opened2.session_id).expect("snap2");
            let has_red_bold = snap.styled_rows.iter().any(|row| {
                row.spans.iter().any(|s| {
                    s.text.contains("RED_BOLD") && s.bold && s.fg == TerminalColor::Indexed(1)
                })
            });
            let has_rgb = snap.styled_rows.iter().any(|row| {
                row.spans
                    .iter()
                    .any(|s| s.text.contains("RGB_OK") && s.fg == TerminalColor::Rgb(40, 200, 120))
            });
            let has_unicode = snap.screen_text.contains("日本語");
            if has_red_bold && has_rgb && has_unicode {
                saw_styled = true;
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        assert!(
            saw_styled,
            "structured styled_rows must preserve ANSI indexed, RGB truecolor, bold, and wide Unicode"
        );
        registry
            .terminate(&opened2.session_id)
            .expect("terminate color");
    }

    #[test]
    fn p3_at_23_chunked_utf8_bracketed_paste_generation_fence_and_root_cwd_validation() {
        // 1. 70 KiB multibyte + emoji payload splits strictly on valid UTF-8 scalar boundaries.
        let unit = "café-日本語-🚀-platinum-";
        let payload = unit.repeat(2_600); // > 70 KiB
        assert!(payload.len() > 65_536);
        let chunks = utf8_safe_chunks(&payload, 1024);
        assert!(chunks.len() > 64);
        let reassembled: String = chunks.concat();
        assert_eq!(reassembled, payload);

        // 2. Real PTY generation fencing & validated root-relative cwd.
        let dir = tempdir().expect("root");
        let sub = dir.path().join("packages");
        fs::create_dir_all(&sub).expect("sub");
        let root = AdmittedRoot {
            root_id: RootId::new("r1"),
            environment_id: EnvironmentId::new("local"),
            domain: FileRootDomain::ProjectCheckout,
            label: "Root".to_string(),
            root_path: dir.path().to_path_buf(),
            read_only: false,
            revoked: false,
        };
        let registry = TerminalRegistry::new();
        assert!(matches!(
            registry.open_in_root(&root, "../escape", 24, 80, &[]),
            Err(TerminalError::InvalidCwd(_))
        ));

        let argv = vec!["/bin/sh".into(), "-i".into()];
        let s1 = registry
            .open_in_root(&root, "packages", 24, 80, &argv)
            .expect("open in valid root subdir");
        let sent_chunks = registry
            .write_bracketed_paste(
                &s1.session_id,
                Some(s1.epoch),
                Some(s1.process_generation),
                "echo PASTE_CAFÉ_🚀\n",
                8,
            )
            .expect("chunked utf8 paste");
        assert!(sent_chunks >= 2);

        // Wrong generation is strictly rejected (cannot cross into replacement process).
        let gen_err = registry
            .write_bracketed_paste(
                &s1.session_id,
                Some(s1.epoch),
                Some(s1.process_generation + 999),
                "late chunk",
                16,
            )
            .expect_err("wrong generation refused");
        assert!(matches!(gen_err, TerminalError::GenerationMismatch { .. }));

        let mut saw_paste = false;
        for _ in 0..40 {
            let snap = registry.snapshot(&s1.session_id).expect("snap");
            if snap.screen_text.contains("PASTE_CAF") {
                saw_paste = true;
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        assert!(saw_paste, "chunked UTF-8 paste must deliver cleanly to PTY");
        registry.terminate(&s1.session_id).expect("terminate");
    }
}
