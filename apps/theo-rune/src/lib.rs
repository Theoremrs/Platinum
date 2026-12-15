//! Standalone native Rune Theo companion (`anomalyco/rune@395c7d1c` + `rune-psychoscript`).
//!
//! Combines:
//! - Authentic `crates/theo` + `crates/companion` + `crates/presence` face & overlapping activities
//! - Live `rune-psychoscript` `@rune/ui` + `@platinum/host` authored functional instruments
//!   (hot-reloaded in place with transactional compile + render + hot-state verification,
//!   last-good preservation, and real Theorem owner operation round-trips)
//! - Hardened `platinum.theo-rune-bridge/1` Unix-domain socket IPC anchoring to GPUI Platinum.

pub mod bridge;
pub mod face;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

use companion::Companion;
use presence::{Activity, Phase, Standing};
use rune::tok::TextStyle;
use rune::{AppSpec, Color, Cx, El, Tx, Waker, canvas, col, row, spacer, text};
use rune_psychoscript::{Data, Script, ScriptOptions, Sources, Val};
use serde_json::json;
use theo::engine::FaceOptions;

use crate::bridge::{AnchoredRuneAttachment, RuntimeCommand, SharedBridgeState};
use crate::face::FaceFrame;

pub const WINDOW_SIZE: (f32, f32) = (480.0, 356.0);

pub fn default_instrument_sources() -> Sources {
    Sources::new().with("init.js", include_str!("../scripts/instrument/init.js"))
}

fn build_instrument_script(bridge: Arc<Mutex<SharedBridgeState>>) -> Script {
    let options = ScriptOptions::new().setup(move |host| {
        let receipt_signal = host.signal("receipt")?;
        let bridge_for_req = bridge.clone();
        let bridge_for_receipt = bridge.clone();
        let bridge_for_session = bridge.clone();

        let ctx = host.ctx();
        let mod_obj = ctx.new_object(4);

        let request_op_fn = ctx.new_local_fn("requestOperation", move |ctx, args| {
            let op_name = ctx.as_str(args.get(0)).unwrap_or_default();
            let summary = ctx.as_str(args.get(1)).unwrap_or_default();
            let body = ctx.as_str(args.get(2)).unwrap_or_default();
            let result = bridge_for_req
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queue_operation_from_script(&op_name, &summary, &body);
            Ok(Data::from_json(&result).to_val(ctx))
        });

        let latest_receipt_fn = ctx.new_local_fn("latestReceipt", move |ctx, _| {
            let latest = bridge_for_receipt
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_receipt
                .clone();
            match latest {
                Some(r) => {
                    let val = serde_json::to_value(&r).unwrap_or(serde_json::Value::Null);
                    Ok(Data::from_json(&val).to_val(ctx))
                }
                None => Ok(Val::NULL),
            }
        });

        let session_info_fn = ctx.new_local_fn("sessionInfo", move |ctx, _| {
            let info = {
                let g = bridge_for_session.lock().unwrap_or_else(|e| e.into_inner());
                json!({
                    "connected": g.attachment.native_rune_window_connected,
                    "agent_id": g.attachment.agent_id,
                    "tenant_id": g.attachment.tenant_id,
                    "anchored_page_id": g.attachment.anchored_page_id,
                    "bound_resources": g.attachment.bound_resources,
                    "epoch": g.last_epoch,
                    "capabilities": g.granted_capabilities.iter().cloned().collect::<Vec<_>>(),
                })
            };
            Ok(Data::from_json(&info).to_val(ctx))
        });

        ctx.obj_set_str(mod_obj, "requestOperation", request_op_fn);
        ctx.obj_set_str(mod_obj, "latestReceipt", latest_receipt_fn);
        ctx.obj_set_str(mod_obj, "sessionInfo", session_info_fn);
        ctx.obj_set_str(mod_obj, "onReceipt", receipt_signal);
        host.register_module("@platinum/host", mod_obj);
        Ok(())
    });
    Script::with_options(
        "dependency-evidence-compare",
        default_instrument_sources(),
        options,
    )
}

pub struct TheoCompanion {
    pub companion: Companion,
    pub face_frame: FaceFrame,
    pub script: Script,
    pub bridge: Arc<Mutex<SharedBridgeState>>,
    cmd_rx: Option<mpsc::Receiver<RuntimeCommand>>,
    pub primary_activity_label: String,
    pub clock_ms: f64,
}

impl TheoCompanion {
    pub fn new(
        bridge: Arc<Mutex<SharedBridgeState>>,
        cmd_rx: Option<mpsc::Receiver<RuntimeCommand>>,
    ) -> Self {
        let mut companion = Companion::new(FaceOptions::default());
        let face_frame = FaceFrame::of(&mut companion, 1_000.0, true);
        let script = build_instrument_script(bridge.clone());
        let mut this = Self {
            companion,
            face_frame,
            script,
            bridge,
            cmd_rx,
            primary_activity_label: String::new(),
            clock_ms: 1_000.0,
        };
        this.sync_activity_label();
        this
    }

    pub fn headless() -> Self {
        Self::new(Arc::new(Mutex::new(SharedBridgeState::default())), None)
    }

    pub fn attachment(&self) -> AnchoredRuneAttachment {
        self.bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .attachment
            .clone()
    }

    /// Start ongoing unmetered audio boombox activity explicitly (never fabricated on idle startup).
    pub fn start_audio_boombox(&mut self, now_ms: f64) {
        let mut boombox = Activity::new("audio.playback", 1);
        boombox.revision = 1;
        boombox.agent = Some("theo-primary".into());
        boombox.phase = Phase::Active;
        boombox.standing = Standing::Ordinary;
        boombox.preferred_form = Some("boombox".into());
        self.companion.update(boombox);
        self.face_frame = FaceFrame::of(&mut self.companion, now_ms, true);
        self.sync_activity_label();
    }

    /// Complete ongoing audio boombox playback cleanly.
    pub fn stop_audio_boombox(&mut self, now_ms: f64) {
        let mut boombox = Activity::new("audio.playback", 1);
        boombox.revision = 2;
        boombox.agent = Some("theo-primary".into());
        boombox.phase = Phase::Completed;
        boombox.standing = Standing::Ordinary;
        boombox.preferred_form = Some("boombox".into());
        self.companion.update(boombox);
        self.face_frame = FaceFrame::of(&mut self.companion, now_ms, true);
        self.sync_activity_label();
    }

    pub fn start_brief_capture(&mut self, now_ms: f64) {
        let mut cap = Activity::new("capture.brief", 1);
        cap.revision = 1;
        cap.agent = Some("theo-primary".into());
        cap.phase = Phase::Active;
        cap.standing = Standing::Brief;
        cap.preferred_form = Some("camera".into());
        self.companion.update(cap);
        self.face_frame = FaceFrame::of(&mut self.companion, now_ms, true);
        self.sync_activity_label();
    }

    pub fn finish_brief_capture(&mut self, now_ms: f64) {
        let mut done = Activity::new("capture.brief", 1);
        done.revision = 2;
        done.agent = Some("theo-primary".into());
        done.phase = Phase::Completed;
        done.standing = Standing::Brief;
        done.preferred_form = Some("camera".into());
        self.companion.update(done);
        self.face_frame = FaceFrame::of(&mut self.companion, now_ms, true);
        self.sync_activity_label();
    }

    fn sync_activity_label(&mut self) {
        if let Some(primary) = self.companion.presence().primary() {
            self.primary_activity_label = format!("{} · {}", primary.form, primary.activity);
        } else {
            self.primary_activity_label = "idle".into();
        }
    }

    /// Transactionally hot-reload `self.script`, validating compilation, initialization,
    /// `saveHotState`/`loadHotState` migration, render execution, and `snapshotState`.
    /// On ANY error, restores the previous last-good source and returns `Err`.
    pub fn apply_validated_reload(
        &mut self,
        source_js: String,
    ) -> Result<Option<serde_json::Value>, String> {
        let prev_sources = self.script.sources();
        if let Err(err) = self.script.reload(Sources::single(source_js)) {
            return Err(err.message);
        }

        let log_before = self.script.log().len();
        let _ = self.script.render_uncached::<TheoCompanion>("render", true);
        if let Some(err) = self.script.error() {
            let _ = self.script.reload(prev_sources);
            return Err(format!("render failed after reload: {}", err.message));
        }
        let log_after = self.script.log();
        if let Some(err_line) = log_after
            .iter()
            .skip(log_before)
            .find(|l| matches!(l.level, rune_psychoscript::LogLevel::Error))
        {
            let _ = self.script.reload(prev_sources);
            return Err(format!(
                "render runtime error after reload: {}",
                err_line.message
            ));
        }

        match self.script.query("snapshotState", []) {
            Ok(data) => Ok(Some(data.to_json())),
            Err(err) => {
                let _ = self.script.reload(prev_sources);
                Err(format!(
                    "snapshotState verification failed after reload: {}",
                    err.message
                ))
            }
        }
    }

    /// Drain pending commands from the Unix-socket IPC bridge on the VM owner thread.
    pub fn process_bridge_commands(&mut self) -> bool {
        let mut commands = Vec::new();
        if let Some(ref rx) = self.cmd_rx {
            while let Ok(cmd) = rx.try_recv() {
                commands.push(cmd);
            }
        }
        let changed = !commands.is_empty();
        for cmd in commands {
            match cmd {
                RuntimeCommand::ApplyReload {
                    program_id,
                    revision,
                    epoch,
                    declared_capabilities,
                    source_js,
                    reply,
                } => {
                    let prev_caps = {
                        let mut g = self.bridge.lock().unwrap_or_else(|e| e.into_inner());
                        std::mem::replace(
                            &mut g.granted_capabilities,
                            declared_capabilities.into_iter().collect(),
                        )
                    };
                    let outcome = self.apply_validated_reload(source_js);
                    match &outcome {
                        Ok(_) => {
                            let mut g = self.bridge.lock().unwrap_or_else(|e| e.into_inner());
                            g.last_epoch = g.last_epoch.max(epoch);
                            g.installed_revision = revision;
                            g.reloads_applied = g.reloads_applied.saturating_add(1);
                            g.attachment.active_form_id = Some(program_id);
                            g.attachment.program_revision = revision;
                            g.attachment.epoch = g.last_epoch;
                        }
                        Err(_) => {
                            let mut g = self.bridge.lock().unwrap_or_else(|e| e.into_inner());
                            g.granted_capabilities = prev_caps;
                        }
                    }
                    let _ = reply.send(outcome);
                }
                RuntimeCommand::DeliverReceipt { receipt } => {
                    let val = serde_json::to_value(&receipt).unwrap_or(serde_json::Value::Null);
                    let data = Data::from_json(&val);
                    let _ = self.script.fire("receipt", [data.clone()]);
                    let _ = self.script.query("onHostReceipt", [data]);
                }
                RuntimeCommand::QuerySnapshot { reply } => {
                    let snap = self
                        .script
                        .query("snapshotState", [])
                        .ok()
                        .map(|d| d.to_json());
                    let _ = reply.send(snap);
                }
            }
        }
        changed
    }

    pub fn poll(&mut self, now_sec: f64, tx: &mut Tx) -> bool {
        self.clock_ms = 1_000.0 + now_sec * 1_000.0;
        self.face_frame = FaceFrame::of(&mut self.companion, self.clock_ms, true);
        let bridge_changed = self.process_bridge_commands();
        let script_changed = self.script.poll(now_sec, tx);
        if self
            .bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown_requested
        {
            tx.quit();
            return true;
        }
        script_changed || bridge_changed
    }
}

fn hex_color(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::WHITE)
}

pub fn view(s: &TheoCompanion, cx: &mut Cx<TheoCompanion>) -> El {
    let attachment = s.attachment();
    let frame = s.face_frame.clone();
    let face_shape = face::face(rune::shape::Shape::new(), &frame, (78.0, 52.0), 0.92);
    let instrument = s.script.view(cx);

    let bg = hex_color("#111318");
    let card_bg = hex_color("#191d26");
    let card_border = hex_color("#272d38");
    let muted = hex_color("#98a2b3");
    let gold = hex_color("#eab308");
    let fg = hex_color("#f2f4f8");

    let agent_display = if attachment.agent_id.is_empty() {
        "unattached".to_string()
    } else {
        attachment.agent_id.clone()
    };
    let conn_label = if attachment.native_rune_window_connected {
        format!(
            "Bridge: {} (epoch {})",
            attachment.protocol_version, attachment.epoch
        )
    } else {
        "Bridge: disconnected (awaiting sync)".to_string()
    };
    let resources_label = if attachment.bound_resources.is_empty() {
        "Resources: none bound".to_string()
    } else {
        format!("Resources: {}", attachment.bound_resources.join(", "))
    };

    col()
        .key("theo-rune-root")
        .w_full()
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .fill(bg)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text(format!("Theo · {agent_display}"))
                        .font(TextStyle::new(14.0, 600.0))
                        .color(fg),
                )
                .child(spacer())
                .child(
                    text(s.primary_activity_label.clone())
                        .font(TextStyle::new(11.0, 500.0))
                        .color(gold),
                ),
        )
        .child(
            row()
                .w_full()
                .h(120.0)
                .padding(12.0)
                .radius(12.0)
                .fill(card_bg)
                .border(1.0, card_border)
                .items_center()
                .gap(14.0)
                .child(canvas(face_shape).w(156.0).h(104.0))
                .child(
                    col()
                        .gap(4.0)
                        .child(
                            text(conn_label)
                                .font(TextStyle::new(11.0, 500.0))
                                .color(muted),
                        )
                        .child(
                            text(format!(
                                "Page: {}",
                                attachment
                                    .anchored_page_id
                                    .as_deref()
                                    .unwrap_or("unanchored")
                            ))
                            .font(TextStyle::new(11.5, 500.0))
                            .color(fg),
                        )
                        .child(
                            text(resources_label)
                                .font(TextStyle::new(11.0, 400.0))
                                .color(muted),
                        )
                        .child(
                            text("Native Rune + rune-psychoscript")
                                .font(TextStyle::new(11.0, 400.0))
                                .color(muted),
                        ),
                ),
        )
        .child(instrument)
}

fn setup(s: &mut TheoCompanion, waker: Waker) {
    s.script.set_waker(waker.clone());
    s.bridge
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_waker(waker);
}

fn poll(s: &mut TheoCompanion, now: f64, tx: &mut Tx) -> bool {
    s.poll(now, tx)
}

/// Build the Rune `AppSpec` fail-closed when listening on `PLATINUM_THEO_RUNE_SOCKET`.
pub fn try_spec(
    socket_path: Option<PathBuf>,
    auth_token: Option<String>,
) -> Result<AppSpec<TheoCompanion>, String> {
    let (shared, cmd_rx) = SharedBridgeState::try_with_runtime(auth_token)?;
    #[cfg(unix)]
    if let Some(path) = socket_path {
        bridge::spawn_bridge_listener(path, shared.clone())
            .map_err(|e| format!("failed to bind platinum.theo-rune-bridge/1 socket: {e}"))?;
    }
    if let Some(slot) = INIT_SLOT.get() {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((shared, cmd_rx));
    } else {
        let _ = INIT_SLOT.set(Mutex::new(Some((shared, cmd_rx))));
    }
    Ok(AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Theo (Rune)", WINDOW_SIZE, init_from_slot, view)
    })
}

/// Build the Rune `AppSpec` optionally listening on `PLATINUM_THEO_RUNE_SOCKET`.
pub fn spec(socket_path: Option<PathBuf>, auth_token: Option<String>) -> AppSpec<TheoCompanion> {
    try_spec(socket_path, auth_token).expect("Theo (Rune) AppSpec bridge initialization failed")
}

type InitSlotPayload = (
    Arc<Mutex<SharedBridgeState>>,
    mpsc::Receiver<RuntimeCommand>,
);

static INIT_SLOT: std::sync::OnceLock<Mutex<Option<InitSlotPayload>>> = std::sync::OnceLock::new();

fn init_from_slot() -> TheoCompanion {
    if let Some(slot) = INIT_SLOT.get()
        && let Some((shared, rx)) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        return TheoCompanion::new(shared, Some(rx));
    }
    TheoCompanion::headless()
}
