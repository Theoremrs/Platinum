//! Renderer-neutral continuing Theo session (`AppSession` above windows/views)
//! reusing `crates/theo`, `crates/presence`, and `crates/companion` (`TR-PTL-19`).
//!
//! Coordinates:
//! - Recognizable default face/motion (`companion::Companion` + `theo::engine::Face`)
//! - Overlapping activities via `presence::Presence` (e.g. `boombox` audio keeps
//!   playing while brief `camera`/capture takes foreground priority, then returns
//!   automatically to `boombox`)
//! - Honest hardware capability status (never fabricates amplitude or fake
//!   camera/audio success)
//! - Sandboxed newly authored functional instruments (`ProgrammableFormHost`)
//! - Anchored Rune companion window IPC attachment metadata bound to canonical
//!   `AgentId`, `BrowserPageId`, and `ResourceRef`.

use platinum_core::identity::{AgentId, BrowserPageId, PresentationId, ProgramId};
use platinum_core::ids::{EnvironmentId, ResourceRef, TenantId};
use platinum_core::theo_presence::{
    AuthoredFormCatalog, ExecutionBudget, QuietPresenceController, SignalOwner, SignalRegistry,
};
use presence::{Activity, Phase, Signal, Standing};
use serde::{Deserialize, Serialize};
use theo::engine::FaceOptions;

use crate::runtime::ProgrammableFormHost;

/// Sample newly authored functional instrument loaded dynamically at runtime
/// and executed inside the confined pure-Rust `psychoscript` VM
/// (absent from any compiled Rust form enum — `TR-PTL-16`, `PTL-AT-07`).
pub const DEPENDENCY_EVIDENCE_COMPARE_JS: &str = r#"
// Authored at runtime in PsychoScript/JS (executed in confined psychoscript VM).
function tierForWeight(weight) {
  if (weight >= 0.85) return "high";
  if (weight >= 0.50) return "medium";
  return "low";
}

export default defineForm({
  title: "Dependency Evidence Compare",
  subtitle: "Compare captured passages and revise shared evidence note",
  declared_capabilities: [
    "read_bound_resource",
    "update_bound_object",
    "post_xanadu_finding",
    "request_responsibility",
    "read_signal"
  ],
  hot_state_keys: ["claim_link", "confidence_weight", "confidence_tier", "evidence_note"],
  initial_state: {
    claim_link: "Ladybird SharedImageBuffer vs GPUI Surface",
    confidence_weight: 0.75,
    confidence_tier: tierForWeight(0.75),
    evidence_note: "Verified IOSurface BGRA top-down orientation and GPU completion fence."
  },
  controls: [
    {
      kind: "select",
      control_id: "claim_link",
      label: "Evidence Link",
      options: [
        "Ladybird SharedImageBuffer vs GPUI Surface",
        "W3C Accessibility vs Pixel Targeting",
        "Process Isolation on SIGKILL"
      ],
      selected: "Ladybird SharedImageBuffer vs GPUI Surface"
    },
    {
      kind: "slider",
      control_id: "confidence_weight",
      label: "Confidence Weight",
      min: 0.0,
      max: 1.0,
      step: 0.05,
      value: 0.75
    },
    {
      kind: "text_note",
      control_id: "evidence_note",
      label: "Shared Evidence Note",
      text: "Verified IOSurface BGRA top-down orientation and GPU completion fence."
    },
    {
      kind: "action_button",
      control_id: "save_note",
      label: "Save to Theorem Object",
      operation: "update_bound_object",
      requires_approval: false
    },
    {
      kind: "action_button",
      control_id: "share_finding",
      label: "Leave Xanadu Finding",
      operation: "post_xanadu_finding",
      requires_approval: false
    },
    {
      kind: "action_button",
      control_id: "watch_dep",
      label: "Keep Dependency Current",
      operation: "request_responsibility",
      requires_approval: false
    }
  ],
  migrate(prev) {
    const w = typeof prev.confidence_weight === "number" ? prev.confidence_weight : 0.75;
    return {
      claim_link: prev.claim_link ?? "Ladybird SharedImageBuffer vs GPUI Surface",
      confidence_weight: w,
      confidence_tier: tierForWeight(w),
      evidence_note: prev.evidence_note ?? ""
    };
  },
  onControl(id, value, state) {
    if (id === "confidence_weight" && typeof value === "number") {
      return {
        state: { confidence_tier: tierForWeight(value) },
        notice: "authored.confidence_changed",
        weight: Math.min(1.0, Math.max(0.1, value))
      };
    }
    return null;
  }
});
"#;

/// Honest hardware availability status—never fabricates fake camera/audio success (`TR-PTL-19`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HardwareCapabilityStatus {
    Available,
    Unmetered { reason: String },
    PermissionDenied { reason: String },
    Unavailable { reason: String },
}

/// Real audio playback activity status (boombox).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioPlaybackState {
    pub active: bool,
    pub track_label: String,
    pub generation: u64,
    pub revision: u64,
    /// Only `Some` when backed by a real metered audio level; never invented!
    pub metered_amplitude: Option<f64>,
    pub capability: HardwareCapabilityStatus,
}

/// Real capture activity status (camera / screen capture).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureHardwareState {
    pub active: bool,
    pub generation: u64,
    pub revision: u64,
    pub capability: HardwareCapabilityStatus,
}

/// Versioned attachment descriptor for anchoring an external native Rune Theo
/// window beside GPUI Platinum while sharing the exact same canonical session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredRuneAttachment {
    pub protocol_version: String,
    pub presentation_id: PresentationId,
    pub agent_id: AgentId,
    pub tenant_id: TenantId,
    pub environment_id: EnvironmentId,
    pub anchored_page_id: Option<BrowserPageId>,
    pub active_form_id: Option<ProgramId>,
    #[serde(default)]
    pub program_revision: u64,
    #[serde(default)]
    pub epoch: u64,
    pub bound_resources: Vec<ResourceRef>,
    /// Honest runtime status of the standalone Rune native window binary.
    pub native_rune_window_connected: bool,
    pub status_note: String,
}

/// One continuing Theo session above windows and renderers.
pub struct TheoParticipantSession {
    pub agent_id: AgentId,
    pub tenant_id: TenantId,
    pub environment_id: EnvironmentId,
    pub companion: companion::Companion,
    pub forms: ProgrammableFormHost,
    pub signals: SignalRegistry,
    pub quiet: QuietPresenceController,
    pub audio: AudioPlaybackState,
    pub capture: CaptureHardwareState,
    pub anchored_page_id: Option<BrowserPageId>,
    pub active_form_id: Option<ProgramId>,
    pub bound_resources: Vec<ResourceRef>,
    pub still: bool,
}

impl TheoParticipantSession {
    /// Construct a continuing Theo session bound to canonical Theorem identity.
    pub fn new(
        tenant_id: TenantId,
        agent_id: AgentId,
        environment_id: EnvironmentId,
        catalog: AuthoredFormCatalog,
        now_ms: f64,
        seed: u32,
    ) -> Self {
        let mut companion = companion::Companion::new(FaceOptions {
            now: now_ms,
            seed,
            ..FaceOptions::default()
        });
        companion.show(companion::Scope::default());

        let mut signals = SignalRegistry::default();
        let _ = signals.register("theo.form", &SignalOwner("theo".into()), 5_000.0);
        let _ = signals.register("audio.level", &SignalOwner("audio".into()), 1_000.0);

        Self {
            agent_id,
            tenant_id,
            environment_id,
            companion,
            forms: ProgrammableFormHost::new(catalog, ExecutionBudget::default()),
            signals,
            quiet: QuietPresenceController::default(),
            audio: AudioPlaybackState {
                active: false,
                track_label: String::new(),
                generation: 0,
                revision: 0,
                metered_amplitude: None,
                capability: HardwareCapabilityStatus::Unmetered {
                    reason: "No hardware audio meter attached; level is never fabricated".into(),
                },
            },
            capture: CaptureHardwareState {
                active: false,
                generation: 0,
                revision: 0,
                capability: HardwareCapabilityStatus::Unavailable {
                    reason: "Camera/screen capture requires explicit macOS device authorization"
                        .into(),
                },
            },
            anchored_page_id: None,
            active_form_id: None,
            bound_resources: Vec::new(),
            still: false,
        }
    }

    /// Start background audio playback (`boombox` form, Ordinary standing).
    ///
    /// Notice: if `metered_amplitude` is `None`, NO fake audio level signal is
    /// written (`TR-PTL-19`: never invent amplitude).
    pub fn start_audio_boombox(
        &mut self,
        track_label: impl Into<String>,
        metered_amplitude: Option<f64>,
        capability: HardwareCapabilityStatus,
        now_ms: f64,
    ) {
        self.audio.active = true;
        self.audio.track_label = track_label.into();
        self.audio.generation = self.audio.generation.saturating_add(1);
        self.audio.revision = 1;
        self.audio.metered_amplitude = metered_amplitude;
        self.audio.capability = capability;

        let mut activity = Activity::new("audio.playback", self.audio.generation);
        activity.revision = self.audio.revision;
        activity.agent = Some(self.agent_id.to_string());
        activity.phase = Phase::Active;
        activity.standing = Standing::Ordinary;
        activity.preferred_form = Some("boombox".into());
        if let Some(level) = metered_amplitude {
            let _ = self
                .signals
                .set("audio.level", &SignalOwner("audio".into()), level, now_ms);
            activity.signals.push(Signal {
                name: "audio.level".into(),
                value: level,
                unit: "unit".into(),
                source: "audio.meter".into(),
                at: now_ms,
                fresh_for: 1_000.0,
            });
        }
        self.companion.update(activity);
    }

    /// Trigger a brief capture activity (`Brief` standing) that overlaps an
    /// ongoing `boombox` activity without stopping audio (`TR-PTL-19`).
    ///
    /// If hardware capture is unavailable/denied, reports honest `Failed` phase
    /// instead of faking a capture success!
    pub fn trigger_brief_capture(
        &mut self,
        capability: HardwareCapabilityStatus,
        now_ms: f64,
    ) -> Result<(), String> {
        self.capture.generation = self.capture.generation.saturating_add(1);
        self.capture.revision = 1;
        self.capture.capability = capability.clone();

        if !matches!(capability, HardwareCapabilityStatus::Available) {
            self.capture.active = false;
            let reason = match capability {
                HardwareCapabilityStatus::PermissionDenied { reason }
                | HardwareCapabilityStatus::Unavailable { reason }
                | HardwareCapabilityStatus::Unmetered { reason } => reason,
                HardwareCapabilityStatus::Available => unreachable!(),
            };
            let mut failed = Activity::new("capture.brief", self.capture.generation);
            failed.revision = self.capture.revision;
            failed.agent = Some(self.agent_id.to_string());
            failed.phase = Phase::Failed;
            failed.standing = Standing::Brief;
            failed.outcome = Some(format!("Capture unavailable: {reason}"));
            self.companion.update(failed);
            return Err(reason);
        }

        self.capture.active = true;
        let mut activity = Activity::new("capture.brief", self.capture.generation);
        activity.revision = self.capture.revision;
        activity.agent = Some(self.agent_id.to_string());
        activity.phase = Phase::Active;
        activity.standing = Standing::Brief;
        // Brief capture temporarily claims foreground priority over Ordinary audio!
        activity.preferred_form = Some("camera".into());
        activity.observation = Some(format!("Capture active at {now_ms:.0}ms"));
        self.companion.update(activity);
        Ok(())
    }

    /// Complete the brief capture activity so `presence::Presence` automatically
    /// returns foreground priority to still-running `boombox` audio (`TR-PTL-19`).
    pub fn finish_brief_capture(&mut self, outcome: impl Into<String>) {
        if !self.capture.active {
            return;
        }
        self.capture.active = false;
        self.capture.revision = self.capture.revision.saturating_add(1);
        let mut activity = Activity::new("capture.brief", self.capture.generation);
        activity.revision = self.capture.revision;
        activity.agent = Some(self.agent_id.to_string());
        activity.phase = Phase::Completed;
        activity.standing = Standing::Brief;
        activity.outcome = Some(outcome.into());
        self.companion.update(activity);
    }

    /// Stop background audio playback explicitly (hiding Theo NEVER stops audio).
    pub fn stop_audio_boombox(&mut self) {
        if !self.audio.active {
            return;
        }
        self.audio.active = false;
        self.audio.revision = self.audio.revision.saturating_add(1);
        let mut activity = Activity::new("audio.playback", self.audio.generation);
        activity.revision = self.audio.revision;
        activity.agent = Some(self.agent_id.to_string());
        activity.phase = Phase::Completed;
        activity.standing = Standing::Ordinary;
        self.companion.update(activity);
    }

    /// Return the currently arbitrated primary activity ID and preferred form.
    #[must_use]
    pub fn primary_activity(&self) -> Option<(String, String)> {
        self.companion
            .presence()
            .primary()
            .map(|shown| (shown.activity, shown.form))
    }

    /// Build the anchored Rune companion protocol attachment bound to this session.
    #[must_use]
    pub fn anchored_rune_attachment(
        &self,
        presentation_id: PresentationId,
    ) -> AnchoredRuneAttachment {
        let (program_revision, epoch) = self
            .active_form_id
            .as_ref()
            .and_then(|id| self.forms.projection(id))
            .map_or((0, 1), |p| (p.revision.value(), p.epoch.0.max(1)));
        AnchoredRuneAttachment {
            protocol_version: "platinum.theo-rune-bridge/1".into(),
            presentation_id,
            agent_id: self.agent_id.clone(),
            tenant_id: self.tenant_id.clone(),
            environment_id: self.environment_id.clone(),
            anchored_page_id: self.anchored_page_id.clone(),
            active_form_id: self.active_form_id.clone(),
            program_revision,
            epoch,
            bound_resources: self.bound_resources.clone(),
            native_rune_window_connected: false,
            status_note: "Disconnected; awaiting live platinum.theo-rune-bridge/1 session sync"
                .into(),
        }
    }
}
