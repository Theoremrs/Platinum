//! Dedicated off-UI-thread worker owning `LadybirdHubClient` for zero-copy macOS
//! `IOSurface` frame presentation, fileport accessibility queries, mouse/wheel/key/IME
//! input, and live `Keep` text capture (`SPEC-PLATINUM-THEO-LADYBIRD-1.0`, `CON-001`).

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use platinum_core::browser::KeepProvenanceRecord;
use platinum_core::identity::{
    BrowserPageId, BrowserPartitionId, BrowserSessionId, ContentSelector, NavigationGeneration,
};
use platinum_ladybird::{
    AccessibilitySnapshot, BrowserInputEvent, HubAccessibilityNode, HubKeyEventKind,
    HubMouseButton, HubMouseEventKind, HubViewMetadata, LadybirdDriverError, LadybirdHubClient,
    PresentedHubFrame,
};

pub(super) struct HubOpenOutcome {
    pub frame: PresentedHubFrame,
    pub url: String,
    pub title: String,
    pub page_id: BrowserPageId,
    pub load_count: u64,
}

enum HubCommand {
    OpenUrl {
        url: String,
        width: u32,
        height: u32,
        dpr: f64,
        reply: mpsc::SyncSender<Result<HubOpenOutcome, LadybirdDriverError>>,
    },
    Reload {
        reply: mpsc::SyncSender<Result<Option<PresentedHubFrame>, LadybirdDriverError>>,
    },
    PollNextFrame {
        timeout_ms: u32,
        reply: mpsc::SyncSender<
            Result<Option<(PresentedHubFrame, HubViewMetadata)>, LadybirdDriverError>,
        >,
    },
    QueryAccessibility {
        query: String,
        reply: mpsc::SyncSender<Result<AccessibilitySnapshot, LadybirdDriverError>>,
    },
    SendInput {
        event: BrowserInputEvent,
        reply: mpsc::SyncSender<Result<(String, Option<PresentedHubFrame>), LadybirdDriverError>>,
    },
    CaptureKeepProvenance {
        session_id: BrowserSessionId,
        page_id: BrowserPageId,
        partition_id: BrowserPartitionId,
        nav_gen: NavigationGeneration,
        fallback_css: String,
        captured_at_ms: u64,
        reply: mpsc::SyncSender<Result<KeepProvenanceRecord, LadybirdDriverError>>,
    },
    RawMouseButton {
        kind: HubMouseEventKind,
        x_px: i32,
        y_px: i32,
        button: HubMouseButton,
    },
    RawWheel {
        x_px: i32,
        y_px: i32,
        delta_x: f64,
        delta_y: f64,
    },
    RawKey {
        pressed: bool,
        key_code: u8,
        modifiers: u32,
        code_point: u32,
        insert_text: Option<String>,
    },
    ForceKill {
        reply: mpsc::SyncSender<()>,
    },
    Relaunch {
        restore_url: String,
        width: u32,
        height: u32,
        dpr: f64,
        reply: mpsc::SyncSender<Result<Option<HubOpenOutcome>, LadybirdDriverError>>,
    },
    Shutdown,
}

/// Thread-safe handle communicating with the background `LadybirdHubClient` owner thread.
#[derive(Clone)]
pub(super) struct HubWorkerHandle {
    tx: mpsc::Sender<HubCommand>,
}

impl HubWorkerHandle {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<HubCommand>();
        let _ = thread::Builder::new()
            .name("platinum-ladybird-hub-worker".into())
            .spawn(move || run_hub_worker(rx));
        Self { tx }
    }

    pub fn open_url(
        &self,
        url: &str,
        width: u32,
        height: u32,
        dpr: f64,
    ) -> Result<HubOpenOutcome, LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::OpenUrl {
                url: url.to_string(),
                width,
                height,
                dpr,
                reply: rtx,
            })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn reload(&self) -> Result<Option<PresentedHubFrame>, LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::Reload { reply: rtx })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn poll_next_frame(
        &self,
        timeout_ms: u32,
    ) -> Result<Option<(PresentedHubFrame, HubViewMetadata)>, LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::PollNextFrame {
                timeout_ms,
                reply: rtx,
            })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn query_accessibility(
        &self,
        query: &str,
    ) -> Result<AccessibilitySnapshot, LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::QueryAccessibility {
                query: query.to_string(),
                reply: rtx,
            })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn send_input(
        &self,
        event: BrowserInputEvent,
    ) -> Result<(String, Option<PresentedHubFrame>), LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::SendInput { event, reply: rtx })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn capture_keep_provenance(
        &self,
        session_id: BrowserSessionId,
        page_id: BrowserPageId,
        partition_id: BrowserPartitionId,
        nav_gen: NavigationGeneration,
        fallback_css: &str,
        captured_at_ms: u64,
    ) -> Result<KeepProvenanceRecord, LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::CaptureKeepProvenance {
                session_id,
                page_id,
                partition_id,
                nav_gen,
                fallback_css: fallback_css.to_string(),
                captured_at_ms,
                reply: rtx,
            })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn send_raw_mouse_button(
        &self,
        kind: HubMouseEventKind,
        x_px: i32,
        y_px: i32,
        button: HubMouseButton,
    ) {
        let _ = self.tx.send(HubCommand::RawMouseButton {
            kind,
            x_px,
            y_px,
            button,
        });
    }

    pub fn send_raw_wheel(&self, x_px: i32, y_px: i32, delta_x: f64, delta_y: f64) {
        let _ = self.tx.send(HubCommand::RawWheel {
            x_px,
            y_px,
            delta_x,
            delta_y,
        });
    }

    pub fn send_raw_key(
        &self,
        pressed: bool,
        key_code: u8,
        modifiers: u32,
        code_point: u32,
        insert_text: Option<String>,
    ) {
        let _ = self.tx.send(HubCommand::RawKey {
            pressed,
            key_code,
            modifiers,
            code_point,
            insert_text,
        });
    }

    pub fn force_kill(&self) {
        let (rtx, rrx) = mpsc::sync_channel(1);
        if self.tx.send(HubCommand::ForceKill { reply: rtx }).is_ok() {
            let _ = rrx.recv_timeout(Duration::from_secs(2));
        }
    }

    pub fn relaunch(
        &self,
        restore_url: &str,
        width: u32,
        height: u32,
        dpr: f64,
    ) -> Result<Option<HubOpenOutcome>, LadybirdDriverError> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .send(HubCommand::Relaunch {
                restore_url: restore_url.to_string(),
                width,
                height,
                dpr,
                reply: rtx,
            })
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker disconnected".into()))?;
        rrx.recv()
            .map_err(|_| LadybirdDriverError::ProcessCrashed("Hub worker dropped reply".into()))?
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(HubCommand::Shutdown);
    }
}

struct WorkerSession {
    hub: LadybirdHubClient,
    view_id: u64,
    dpr: f64,
}

fn map_hub_err(err: platinum_ladybird::SurfaceBridgeError) -> LadybirdDriverError {
    let msg = err.to_string();
    if msg.contains("origin isolation refused") {
        LadybirdDriverError::OriginRefused(msg)
    } else if msg.contains("not found") {
        LadybirdDriverError::BinaryMissing(LadybirdHubClient::default_hub_path())
    } else {
        LadybirdDriverError::ProcessCrashed(msg)
    }
}

fn ensure_session(
    slot: &mut Option<WorkerSession>,
    width: u32,
    height: u32,
    dpr: f64,
) -> Result<&mut WorkerSession, LadybirdDriverError> {
    if slot.is_none() {
        let mut hub =
            LadybirdHubClient::spawn(None, Duration::from_secs(10)).map_err(map_hub_err)?;
        let view_id = hub
            .create_view(width, height, dpr, Duration::from_secs(10))
            .map_err(map_hub_err)?;
        *slot = Some(WorkerSession { hub, view_id, dpr });
    }
    Ok(slot.as_mut().expect("session initialized"))
}

fn open_url_on_session(
    sess: &mut WorkerSession,
    url: &str,
) -> Result<HubOpenOutcome, LadybirdDriverError> {
    if !platinum_core::browser::is_allowed_browser_http_url(url) {
        return Err(LadybirdDriverError::OriginRefused(url.to_string()));
    }
    sess.hub.load_url(sess.view_id, url).map_err(map_hub_err)?;
    let frame = sess
        .hub
        .recv_next_presented_frame(sess.view_id, true, Duration::from_secs(15))
        .map_err(map_hub_err)?;
    let _ = sess.hub.poll_presented_frame(sess.view_id, 0);
    let mut meta = sess.hub.view_metadata(sess.view_id);
    if meta.title.trim().is_empty()
        && let Ok(nodes) = sess
            .hub
            .request_accessibility_tree(sess.view_id, Duration::from_secs(3))
        && let Some(doc) = nodes.iter().find(|n| !n.name.trim().is_empty())
    {
        meta.title = doc.name.clone();
    }
    let resolved_url = if meta.url.trim().is_empty() {
        url.to_string()
    } else {
        meta.url
    };
    let resolved_title = if meta.title.trim().is_empty() {
        resolved_url.clone()
    } else {
        meta.title
    };
    Ok(HubOpenOutcome {
        page_id: BrowserPageId::new(format!("lb-hub-view-{}", sess.view_id)),
        frame,
        url: resolved_url,
        title: resolved_title,
        load_count: meta.load_count.max(1),
    })
}

fn find_matching_ax_node<'a>(
    nodes: &'a [HubAccessibilityNode],
    query: &str,
) -> Option<&'a HubAccessibilityNode> {
    let raw = query.trim();
    if raw.is_empty() {
        return nodes.first();
    }
    let needle = raw.trim_start_matches('#').to_ascii_lowercase();
    // 1. Direct case-insensitive match on accessible name or role.
    if let Some(exact) = nodes
        .iter()
        .find(|n| n.name.eq_ignore_ascii_case(&needle) || n.role.eq_ignore_ascii_case(&needle))
    {
        return Some(exact);
    }
    // 2. Editable input target (`#scratch`, `#note-input`, `input`).
    if (needle.contains("input") || needle.contains("scratch") || needle.contains("text"))
        && let Some(ed) = nodes.iter().find(|n| n.is_editable)
    {
        return Some(ed);
    }
    // 3. Button target (`#expand-btn`, `#btn`, etc.): match button containing stem token or unique button.
    let stems: Vec<&str> = needle
        .split(['-', '_', ' '])
        .filter(|t| !t.is_empty() && *t != "btn" && *t != "button")
        .collect();
    if needle.contains("btn") || needle.contains("button") {
        if let Some(btn) = nodes.iter().find(|n| {
            n.role.eq_ignore_ascii_case("button")
                && (stems.is_empty()
                    || stems
                        .iter()
                        .any(|s| n.name.to_ascii_lowercase().contains(s)))
        }) {
            return Some(btn);
        }
        if let Some(btn) = nodes.iter().find(|n| n.role.eq_ignore_ascii_case("button")) {
            return Some(btn);
        }
    }
    // 4. Substring match on accessible name.
    if let Some(sub) = nodes
        .iter()
        .find(|n| !n.name.is_empty() && n.name.to_ascii_lowercase().contains(&needle))
    {
        return Some(sub);
    }
    for stem in &stems {
        if stem.len() >= 3
            && let Some(sub) = nodes
                .iter()
                .find(|n| n.name.to_ascii_lowercase().contains(stem))
        {
            return Some(sub);
        }
    }
    // 5. Prose/paragraph fallback (`#passage`).
    nodes.iter().find(|n| {
        let r = n.role.to_ascii_lowercase();
        (r.contains("paragraph") || r.contains("text")) && !n.name.trim().is_empty()
    })
}

fn collect_prose_from_ax(nodes: &[HubAccessibilityNode]) -> String {
    let mut parts = Vec::new();
    for n in nodes {
        let r = n.role.to_ascii_lowercase();
        if (r.contains("static") || r.contains("text") || r.contains("paragraph"))
            && !n.is_editable
            && !n.name.trim().is_empty()
            && !parts
                .iter()
                .any(|existing: &String| existing.contains(n.name.trim()))
        {
            parts.push(n.name.trim().to_string());
        }
    }
    parts.join(" ")
}

fn select_document_prose(sess: &mut WorkerSession) -> Result<String, LadybirdDriverError> {
    let nodes = sess
        .hub
        .request_accessibility_tree(sess.view_id, Duration::from_secs(4))
        .map_err(map_hub_err)?;
    if nodes.iter().any(|n| n.is_focused && n.is_editable)
        && let Some(non_edit) = nodes
            .iter()
            .find(|n| !n.is_editable && n.role.eq_ignore_ascii_case("button"))
    {
        let _ = sess
            .hub
            .perform_accessibility_action(sess.view_id, non_edit.node_id, "focus");
    }
    sess.hub.select_all(sess.view_id).map_err(map_hub_err)?;
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if let Ok(sel) = sess
            .hub
            .request_selected_text(sess.view_id, Duration::from_millis(300))
            && !sel.trim().is_empty()
        {
            return Ok(sel);
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(collect_prose_from_ax(&nodes))
}

fn run_hub_worker(rx: mpsc::Receiver<HubCommand>) {
    let mut session: Option<WorkerSession> = None;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            HubCommand::OpenUrl {
                url,
                width,
                height,
                dpr,
                reply,
            } => {
                let res = ensure_session(&mut session, width, height, dpr)
                    .and_then(|sess| open_url_on_session(sess, &url));
                let _ = reply.send(res);
            }
            HubCommand::Reload { reply } => {
                let res = match session.as_mut() {
                    Some(sess) => sess
                        .hub
                        .reload_view(sess.view_id, false)
                        .and_then(|()| {
                            sess.hub.recv_next_presented_frame(
                                sess.view_id,
                                true,
                                Duration::from_secs(10),
                            )
                        })
                        .map(Some)
                        .map_err(map_hub_err),
                    None => Err(LadybirdDriverError::ProcessCrashed(
                        "Ladybird Hub session not started".into(),
                    )),
                };
                let _ = reply.send(res);
            }
            HubCommand::PollNextFrame { timeout_ms, reply } => {
                let res = match session.as_mut() {
                    Some(sess) => sess
                        .hub
                        .poll_presented_frame(sess.view_id, timeout_ms)
                        .map(|opt| opt.map(|f| (f, sess.hub.view_metadata(sess.view_id))))
                        .map_err(map_hub_err),
                    None => Ok(None),
                };
                let _ = reply.send(res);
            }
            HubCommand::QueryAccessibility { query, reply } => {
                let res = match session.as_mut() {
                    Some(sess) => sess
                        .hub
                        .request_accessibility_tree(sess.view_id, Duration::from_secs(5))
                        .map_err(map_hub_err)
                        .and_then(|nodes| {
                            let focused_id = nodes
                                .iter()
                                .find(|n| n.is_focused)
                                .map(|n| format!("ax-node-{}", n.node_id));
                            let active_selection = sess
                                .hub
                                .request_selected_text(sess.view_id, Duration::from_millis(400))
                                .unwrap_or_default();
                            let node = find_matching_ax_node(&nodes, &query).ok_or_else(|| {
                                LadybirdDriverError::WebDriverProtocol {
                                    status: 404,
                                    body: format!("no accessibility node matched `{query}`"),
                                }
                            })?;
                            Ok(AccessibilitySnapshot {
                                css_selector: query,
                                role: node.role.to_ascii_lowercase(),
                                label: node.name.clone(),
                                text_content: node
                                    .value
                                    .clone()
                                    .unwrap_or_else(|| node.name.clone()),
                                active_selection,
                                focused_element_id: focused_id,
                            })
                        }),
                    None => Err(LadybirdDriverError::ProcessCrashed(
                        "Ladybird Hub session not started".into(),
                    )),
                };
                let _ = reply.send(res);
            }
            HubCommand::SendInput { event, reply } => {
                let res = match session.as_mut() {
                    Some(sess) => handle_hub_input(sess, event),
                    None => Err(LadybirdDriverError::ProcessCrashed(
                        "Ladybird Hub session not started".into(),
                    )),
                };
                let _ = reply.send(res);
            }
            HubCommand::CaptureKeepProvenance {
                session_id,
                page_id,
                partition_id,
                nav_gen,
                fallback_css,
                captured_at_ms,
                reply,
            } => {
                let res = match session.as_mut() {
                    Some(sess) => (|| -> Result<KeepProvenanceRecord, LadybirdDriverError> {
                        let mut text = sess
                            .hub
                            .request_selected_text(sess.view_id, Duration::from_millis(600))
                            .unwrap_or_default();
                        if text.trim().is_empty() {
                            text = select_document_prose(sess)?;
                        }
                        if text.trim().is_empty() && !fallback_css.trim().is_empty() {
                            let nodes = sess
                                .hub
                                .request_accessibility_tree(sess.view_id, Duration::from_secs(3))
                                .map_err(map_hub_err)?;
                            if let Some(n) = find_matching_ax_node(&nodes, &fallback_css) {
                                text = n.name.clone();
                            }
                        }
                        let meta = sess.hub.view_metadata(sess.view_id);
                        let trimmed = text.trim().to_string();
                        Ok(KeepProvenanceRecord {
                            session_id,
                            page_id,
                            partition_id,
                            url: meta.url,
                            title: meta.title,
                            navigation_generation: nav_gen,
                            selected_text: trimmed.clone(),
                            selector: ContentSelector::TextQuote {
                                exact: trimmed,
                                prefix: None,
                                suffix: None,
                            },
                            captured_at_ms,
                        })
                    })(),
                    None => Err(LadybirdDriverError::ProcessCrashed(
                        "Ladybird Hub session not started".into(),
                    )),
                };
                let _ = reply.send(res);
            }
            HubCommand::RawMouseButton {
                kind,
                x_px,
                y_px,
                button,
            } => {
                if let Some(sess) = session.as_mut() {
                    let _ = sess.hub.set_system_focus(sess.view_id, true);
                    let buttons = if kind == HubMouseEventKind::Down {
                        button as u8
                    } else {
                        0
                    };
                    let _ = sess.hub.enqueue_mouse_event(
                        sess.view_id,
                        kind,
                        x_px,
                        y_px,
                        button,
                        buttons,
                        0,
                        0.0,
                        0.0,
                        1,
                    );
                }
            }
            HubCommand::RawWheel {
                x_px,
                y_px,
                delta_x,
                delta_y,
            } => {
                if let Some(sess) = session.as_mut() {
                    let _ = sess
                        .hub
                        .wheel_scroll_at(sess.view_id, x_px, y_px, delta_x, delta_y);
                }
            }
            HubCommand::RawKey {
                pressed,
                key_code,
                modifiers,
                code_point,
                insert_text,
            } => {
                if let Some(sess) = session.as_mut() {
                    let _ = sess.hub.set_system_focus(sess.view_id, true);
                    let kind = if pressed {
                        HubKeyEventKind::Down
                    } else {
                        HubKeyEventKind::Up
                    };
                    let _ = sess.hub.enqueue_key_event(
                        sess.view_id,
                        kind,
                        key_code,
                        modifiers,
                        code_point,
                        pressed && code_point > 0,
                    );
                    if pressed
                        && let Some(txt) = insert_text
                        && !txt.is_empty()
                    {
                        let _ = sess.hub.commit_text_ime(sess.view_id, &txt);
                    }
                }
            }
            HubCommand::ForceKill { reply } => {
                session = None;
                let _ = reply.send(());
            }
            HubCommand::Relaunch {
                restore_url,
                width,
                height,
                dpr,
                reply,
            } => {
                session = None;
                let res = ensure_session(&mut session, width, height, dpr).and_then(|sess| {
                    if restore_url.trim().is_empty() {
                        Ok(None)
                    } else {
                        open_url_on_session(sess, &restore_url).map(Some)
                    }
                });
                let _ = reply.send(res);
            }
            HubCommand::Shutdown => break,
        }
    }
}

fn handle_hub_input(
    sess: &mut WorkerSession,
    event: BrowserInputEvent,
) -> Result<(String, Option<PresentedHubFrame>), LadybirdDriverError> {
    let nodes = sess
        .hub
        .request_accessibility_tree(sess.view_id, Duration::from_secs(4))
        .map_err(map_hub_err)?;
    let out = match event {
        BrowserInputEvent::ClickSelector { css } => {
            if let Some(node) = find_matching_ax_node(&nodes, &css) {
                let (bx, by, bw, bh) = node.bounds_px;
                if bw > 0 && bh > 0 {
                    let cx_px = ((f64::from(bx) + f64::from(bw) * 0.5) * sess.dpr).round() as i32;
                    let cy_px = ((f64::from(by) + f64::from(bh) * 0.5) * sess.dpr).round() as i32;
                    sess.hub
                        .click_at(sess.view_id, cx_px, cy_px)
                        .map_err(map_hub_err)?;
                } else {
                    sess.hub
                        .perform_accessibility_action(sess.view_id, node.node_id, "press")
                        .map_err(map_hub_err)?;
                }
                node.name.clone()
            } else {
                String::new()
            }
        }
        BrowserInputEvent::FocusSelector { css } => {
            if let Some(node) = find_matching_ax_node(&nodes, &css) {
                sess.hub
                    .set_system_focus(sess.view_id, true)
                    .map_err(map_hub_err)?;
                sess.hub
                    .perform_accessibility_action(sess.view_id, node.node_id, "focus")
                    .map_err(map_hub_err)?;
                node.name.clone()
            } else {
                String::new()
            }
        }
        BrowserInputEvent::KeyText { css, text } => {
            if let Some(node) = find_matching_ax_node(&nodes, &css) {
                let _ = sess.hub.set_system_focus(sess.view_id, true);
                let _ = sess
                    .hub
                    .perform_accessibility_action(sess.view_id, node.node_id, "focus");
            }
            sess.hub
                .commit_text_ime(sess.view_id, &text)
                .map_err(map_hub_err)?;
            read_editable_value(sess).unwrap_or(text)
        }
        BrowserInputEvent::ImeComposeAndCommit {
            css,
            marked_text,
            committed_text,
        } => {
            if let Some(node) = find_matching_ax_node(&nodes, &css) {
                let _ = sess.hub.set_system_focus(sess.view_id, true);
                let _ = sess
                    .hub
                    .perform_accessibility_action(sess.view_id, node.node_id, "focus");
            }
            sess.hub
                .set_marked_text_ime(sess.view_id, &marked_text)
                .map_err(map_hub_err)?;
            sess.hub
                .commit_text_ime(sess.view_id, &committed_text)
                .map_err(map_hub_err)?;
            read_editable_value(sess).unwrap_or(committed_text)
        }
        BrowserInputEvent::WheelScroll { delta_y } => {
            sess.hub
                .wheel_scroll_at(sess.view_id, 240, 160, 0.0, f64::from(delta_y))
                .map_err(map_hub_err)?;
            delta_y.to_string()
        }
        BrowserInputEvent::SelectElementText { .. } => select_document_prose(sess)?,
    };
    let next_frame = sess
        .hub
        .poll_presented_frame(sess.view_id, 120)
        .ok()
        .flatten();
    Ok((out, next_frame))
}

fn read_editable_value(sess: &mut WorkerSession) -> Option<String> {
    let updated = sess
        .hub
        .request_accessibility_tree(sess.view_id, Duration::from_secs(3))
        .ok()?;
    updated
        .iter()
        .find(|n| n.is_editable)
        .and_then(|n| n.value.clone())
}
