//! Standalone native Rune Theo companion (`anomalyco/rune@395c7d1c` + `rune-psychoscript`).
//!
//! Combines:
//! - Authentic `crates/theo` + `crates/companion` + `crates/presence` face & overlapping activities
//! - Live `rune-psychoscript` `@rune/ui` authored functional instruments (hot-reloaded in place)
//! - Live `platinum.theo-rune-bridge/1` Unix-domain socket IPC anchoring to GPUI Platinum.

pub mod bridge;
pub mod face;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use companion::Companion;
use presence::{Activity, Phase, Standing};
use rune::tok::TextStyle;
use rune::{AppSpec, Color, Cx, El, Tx, Waker, canvas, col, row, spacer, text};
use rune_psychoscript::{Script, Sources};
use theo::engine::FaceOptions;

use crate::bridge::{AnchoredRuneAttachment, SharedBridgeState};
use crate::face::FaceFrame;

pub const WINDOW_SIZE: (f32, f32) = (480.0, 356.0);

pub fn default_instrument_sources() -> Sources {
    Sources::new().with("init.js", include_str!("../scripts/instrument/init.js"))
}

pub struct TheoCompanion {
    pub companion: Companion,
    pub face_frame: FaceFrame,
    pub script: Script,
    pub bridge: Arc<Mutex<SharedBridgeState>>,
    pub primary_activity_label: String,
    pub clock_ms: f64,
}

impl TheoCompanion {
    pub fn new(bridge: Arc<Mutex<SharedBridgeState>>) -> Self {
        let mut companion = Companion::new(FaceOptions::default());
        // Seed ongoing boombox activity (unmetered, matching PTL-AT-10 honest hardware contract).
        let mut boombox = Activity::new("audio.playback", 1);
        boombox.revision = 1;
        boombox.agent = Some("theo-primary".into());
        boombox.phase = Phase::Active;
        boombox.standing = Standing::Ordinary;
        boombox.preferred_form = Some("boombox".into());
        companion.update(boombox);

        let face_frame = FaceFrame::of(&mut companion, 1_000.0, true);
        let script = Script::new("dependency-evidence-compare", default_instrument_sources());
        let mut this = Self {
            companion,
            face_frame,
            script,
            bridge,
            primary_activity_label: String::new(),
            clock_ms: 1_000.0,
        };
        this.sync_activity_label();
        this
    }

    pub fn headless() -> Self {
        Self::new(Arc::new(Mutex::new(SharedBridgeState::default())))
    }

    pub fn attachment(&self) -> AnchoredRuneAttachment {
        self.bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .attachment
            .clone()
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

    pub fn poll(&mut self, now_sec: f64, tx: &mut Tx) -> bool {
        self.clock_ms = 1_000.0 + now_sec * 1_000.0;
        self.face_frame = FaceFrame::of(&mut self.companion, self.clock_ms, true);

        let pending_reload = {
            let mut guard = self.bridge.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending_reload_js.take()
        };
        if let Some(js) = pending_reload {
            let _ = self.script.reload(Sources::single(js));
        }

        self.script.poll(now_sec, tx)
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
                    text(format!("Theo · {}", attachment.agent_id))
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
                            text(format!("Bridge: {}", attachment.protocol_version))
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
                            text(format!(
                                "Resources: {}",
                                attachment.bound_resources.join(", ")
                            ))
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
    s.script.set_waker(waker);
}

fn poll(s: &mut TheoCompanion, now: f64, tx: &mut Tx) -> bool {
    s.poll(now, tx)
}

/// Build the Rune `AppSpec` optionally listening on `PLATINUM_THEO_RUNE_SOCKET`.
pub fn spec(socket_path: Option<PathBuf>) -> AppSpec<TheoCompanion> {
    let shared = Arc::new(Mutex::new(SharedBridgeState::default()));
    #[cfg(unix)]
    if let Some(path) = socket_path {
        let _ = bridge::spawn_bridge_listener(path, shared.clone());
    }
    BRIDGE_SLOT.get_or_init(|| shared);
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Theo (Rune)", WINDOW_SIZE, init_from_slot, view)
    }
}

static BRIDGE_SLOT: std::sync::OnceLock<Arc<Mutex<SharedBridgeState>>> = std::sync::OnceLock::new();

fn init_from_slot() -> TheoCompanion {
    let shared = BRIDGE_SLOT
        .get()
        .cloned()
        .unwrap_or_else(|| Arc::new(Mutex::new(SharedBridgeState::default())));
    TheoCompanion::new(shared)
}
