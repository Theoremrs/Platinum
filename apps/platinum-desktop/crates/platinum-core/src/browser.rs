//! Platform-neutral Ladybird Three Contracts domain (`LB-C1`, `LB-C2`, `LB-C3`).
//!
//! 1. **Frame import (`FrameSurfaceDescriptor`, `FrameLeasePool`)**: bounded SDR
//!    pixel formats, explicit orientation/alpha/color space/scale, generation
//!    fencing, multi-reader GPU-completion lease exclusion, and truthful copy
//!    accounting.
//! 2. **Interaction & co-browse (`CoBrowseCoordinator`)**: Watch/Pair/Drive
//!    mapped to `AgentDrive`/`Pair`/`HumanDrive`, telegraphed intent, dispatch
//!    generation revalidation, immediate human takeover, honest in-flight
//!    settlement without implied rollback, fresh-observation resume, and
//!    approval-gated receipts (no raw JSON on user routes).
//! 3. **Object binding & continuity (`BrowserContinuityRegistry`)**: live page
//!    identity separated from presentation/input lease, pane-to-detached move
//!    without reload, single canonical viewport owner with read-only mirrors,
//!    and canonical Keep provenance records.

use crate::identity::{
    AgentId, BrowserPageId, BrowserPartitionId, BrowserSessionId, ContentSelector,
    ControlGeneration, InputLease, NavigationGeneration, PresentationId, ProcessGeneration,
    ResizeGeneration, ViewGeneration,
};
use crate::ids::{RequestId, ResourceRef, RunId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

/// Maximum physical width/height accepted by bounded SDR frame import (`TR-PTL-06`).
pub const MAX_SURFACE_DIMENSION: u32 = 8192;
/// Fixed ring capacity of frame lease slots per live page (`DOD-007`).
pub const MAX_FRAME_SLOTS: usize = 4;
/// Maximum retained intent/receipt entries per page (`DOD-007`).
pub const MAX_COBROWSE_HISTORY: usize = 128;
/// Maximum live browser pages tracked simultaneously in a continuity registry (`DOD-007`).
pub const MAX_TRACKED_PAGES: usize = 64;

// ---------------------------------------------------------------------------
// Contract 1: Frame Import
// ---------------------------------------------------------------------------

/// Bounded SDR pixel formats accepted by the frame import contract (`TR-PTL-06`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    /// 32-bit BGRA (`kCVPixelFormatType_32BGRA`), premultiplied alpha.
    Bgra8Premultiplied,
    /// 32-bit BGRA (`kCVPixelFormatType_32BGRA`), straight alpha.
    Bgra8Straight,
    /// Bi-planar 4:2:0 YpCbCr (`kCVPixelFormatType_420YpCbCr8BiPlanarFullRange`).
    Nv12BiPlanar,
}

/// Explicit alpha convention carried alongside every imported frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    Premultiplied,
    Straight,
    Opaque,
}

/// Explicit row orientation so Ladybird (top-down) and legacy Servo/OpenGL
/// (bottom-up) never collide or rely on pixel-format guessing (`TR-PTL-07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameOrientation {
    TopDown,
    BottomUp,
}

/// Bounded SDR color space metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    Srgb,
    DisplayP3,
}

/// Producer readiness state of a shared frame slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProducerState {
    Empty,
    Writing,
    Ready,
}

/// Complete generation fence carried on every imported browser frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameGeneration {
    pub view_generation: ViewGeneration,
    pub process_generation: ProcessGeneration,
    pub resize_generation: ResizeGeneration,
    pub frame_seq: u64,
}

/// Honest transfer/copy accounting for every imported frame (`TR-PTL-09`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameTransferTelemetry {
    pub cpu_copies: u32,
    pub gpu_copies: u32,
    pub bytes_transferred: u64,
    pub decode_us: u64,
}

/// Complete descriptor for one imported browser frame (`LB-C1`, `TR-PTL-06`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameSurfaceDescriptor {
    pub page_id: BrowserPageId,
    pub format: PixelFormat,
    pub alpha: AlphaMode,
    pub orientation: FrameOrientation,
    pub color_space: ColorSpace,
    pub physical_width: u32,
    pub physical_height: u32,
    pub device_scale: f32,
    pub generation: FrameGeneration,
    pub producer_state: ProducerState,
    pub telemetry: FrameTransferTelemetry,
}

/// Validation or synchronization error on frame import/lease operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameImportError {
    #[error("invalid physical dimensions {width}x{height} (max {MAX_SURFACE_DIMENSION})")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("invalid device scale factor")]
    InvalidScale,
    #[error("pixel format {format:?} incompatible with alpha mode {alpha:?}")]
    IncompatibleFormatAlpha {
        format: PixelFormat,
        alpha: AlphaMode,
    },
    #[error("producer frame is not ready for sampling ({state:?})")]
    ProducerNotReady { state: ProducerState },
    #[error(
        "stale frame rejected: frame gen ({frame_view}/{frame_proc}/{frame_resize}) < expected ({exp_view}/{exp_proc}/{exp_resize})"
    )]
    StaleGeneration {
        frame_view: u64,
        frame_proc: u64,
        frame_resize: u64,
        exp_view: u64,
        exp_proc: u64,
        exp_resize: u64,
    },
    #[error(
        "no writable frame slot available: all {MAX_FRAME_SLOTS} slots are held by active readers"
    )]
    AllSlotsLeased,
    #[error("slot {slot_id} cannot be written while {active_readers} reader(s) hold GPU leases")]
    SlotBusyWithReaders {
        slot_id: usize,
        active_readers: usize,
    },
    #[error("unknown or already released lease token {0}")]
    UnknownLease(u64),
    #[error("no ready frame available for sampling")]
    NoReadyFrame,
}

impl FrameSurfaceDescriptor {
    /// Validate bounded SDR metadata, dimensions, scale, and format/alpha compatibility.
    pub fn validate(&self) -> Result<(), FrameImportError> {
        if self.physical_width == 0
            || self.physical_height == 0
            || self.physical_width > MAX_SURFACE_DIMENSION
            || self.physical_height > MAX_SURFACE_DIMENSION
        {
            return Err(FrameImportError::InvalidDimensions {
                width: self.physical_width,
                height: self.physical_height,
            });
        }
        if !self.device_scale.is_finite() || self.device_scale <= 0.0 || self.device_scale > 8.0 {
            return Err(FrameImportError::InvalidScale);
        }
        match (self.format, self.alpha) {
            (PixelFormat::Bgra8Premultiplied, AlphaMode::Straight)
            | (PixelFormat::Bgra8Straight, AlphaMode::Premultiplied)
            | (PixelFormat::Nv12BiPlanar, AlphaMode::Premultiplied | AlphaMode::Straight) => {
                return Err(FrameImportError::IncompatibleFormatAlpha {
                    format: self.format,
                    alpha: self.alpha,
                });
            }
            _ => {}
        }
        Ok(())
    }
}

/// Active reader lease token held until GPU sampling finishes (`TR-PTL-08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReaderLeaseToken {
    pub lease_id: u64,
    pub slot_id: usize,
    pub frame_seq: u64,
}

#[derive(Debug, Clone)]
struct FrameSlot {
    slot_id: usize,
    state: ProducerState,
    descriptor: Option<FrameSurfaceDescriptor>,
    active_readers: BTreeMap<u64, PresentationId>,
}

/// Synchronized fixed-ring frame lease pool separating surface retention from
/// producer-write exclusion (`TR-PTL-08`).
///
/// A slot may have multiple concurrent readers (canonical viewport + read-only
/// mirrors). Producer acquisition refuses any slot with `active_readers > 0`
/// until every reader's GPU completion callback releases its lease token.
#[derive(Debug, Clone)]
pub struct FrameLeasePool {
    slots: Vec<FrameSlot>,
    expected_view_gen: ViewGeneration,
    expected_process_gen: ProcessGeneration,
    expected_resize_gen: ResizeGeneration,
    latest_ready_slot: Option<usize>,
    next_lease_id: u64,
    rejected_stale_frames: u64,
}

impl FrameLeasePool {
    /// Construct a bounded ring of `slot_count` slots (clamped to `1..=MAX_FRAME_SLOTS`).
    pub fn new(slot_count: usize) -> Self {
        let count = slot_count.clamp(1, MAX_FRAME_SLOTS);
        let slots = (0..count)
            .map(|slot_id| FrameSlot {
                slot_id,
                state: ProducerState::Empty,
                descriptor: None,
                active_readers: BTreeMap::new(),
            })
            .collect();
        Self {
            slots,
            expected_view_gen: ViewGeneration(1),
            expected_process_gen: ProcessGeneration(1),
            expected_resize_gen: ResizeGeneration(1),
            latest_ready_slot: None,
            next_lease_id: 1,
            rejected_stale_frames: 0,
        }
    }

    /// Current generation fence enforced by this pool.
    #[must_use]
    pub fn expected_generation(&self) -> (ViewGeneration, ProcessGeneration, ResizeGeneration) {
        (
            self.expected_view_gen,
            self.expected_process_gen,
            self.expected_resize_gen,
        )
    }

    /// Advance expected resize generation (invalidating older in-flight frames).
    pub fn bump_resize_generation(&mut self) -> ResizeGeneration {
        self.expected_resize_gen = self.expected_resize_gen.next();
        self.expected_resize_gen
    }

    /// Advance expected process generation on browser crash/relaunch.
    pub fn bump_process_generation(&mut self) -> ProcessGeneration {
        self.expected_process_gen = self.expected_process_gen.next();
        self.latest_ready_slot = None;
        self.expected_process_gen
    }

    /// Advance expected view generation on remount/detach.
    pub fn bump_view_generation(&mut self) -> ViewGeneration {
        self.expected_view_gen = self.expected_view_gen.next();
        self.expected_view_gen
    }

    /// Acquire a free slot for producer writing. Never hands out a slot that
    /// still has active reader leases (`TR-PTL-08`).
    pub fn begin_producer_write(&mut self) -> Result<usize, FrameImportError> {
        let chosen = self
            .slots
            .iter()
            .find(|s| {
                s.active_readers.is_empty()
                    && s.state != ProducerState::Writing
                    && Some(s.slot_id) != self.latest_ready_slot
            })
            .or_else(|| {
                self.slots
                    .iter()
                    .find(|s| s.active_readers.is_empty() && s.state != ProducerState::Writing)
            })
            .map(|s| s.slot_id)
            .ok_or(FrameImportError::AllSlotsLeased)?;

        let slot = &mut self.slots[chosen];
        if !slot.active_readers.is_empty() {
            return Err(FrameImportError::SlotBusyWithReaders {
                slot_id: chosen,
                active_readers: slot.active_readers.len(),
            });
        }
        slot.state = ProducerState::Writing;
        Ok(chosen)
    }

    fn abort_writing_slot(&mut self, slot_id: usize) {
        if let Some(slot) = self.slots.get_mut(slot_id)
            && slot.state == ProducerState::Writing
        {
            slot.descriptor = None;
            slot.state = ProducerState::Empty;
            if self.latest_ready_slot == Some(slot_id) {
                self.latest_ready_slot = None;
            }
        }
    }

    /// Commit a producer-written frame after validating format, readiness, and
    /// generation freshness. Stale frames are rejected and counted.
    pub fn commit_producer_frame(
        &mut self,
        slot_id: usize,
        mut descriptor: FrameSurfaceDescriptor,
    ) -> Result<(), FrameImportError> {
        if let Err(err) = descriptor.validate() {
            self.abort_writing_slot(slot_id);
            return Err(err);
        }
        if descriptor.producer_state != ProducerState::Ready {
            let state = descriptor.producer_state;
            self.abort_writing_slot(slot_id);
            return Err(FrameImportError::ProducerNotReady { state });
        }
        let g = descriptor.generation;
        if g.view_generation < self.expected_view_gen
            || g.process_generation < self.expected_process_gen
            || g.resize_generation < self.expected_resize_gen
        {
            self.abort_writing_slot(slot_id);
            self.rejected_stale_frames = self.rejected_stale_frames.saturating_add(1);
            return Err(FrameImportError::StaleGeneration {
                frame_view: g.view_generation.value(),
                frame_proc: g.process_generation.value(),
                frame_resize: g.resize_generation.value(),
                exp_view: self.expected_view_gen.value(),
                exp_proc: self.expected_process_gen.value(),
                exp_resize: self.expected_resize_gen.value(),
            });
        }

        let slot = self
            .slots
            .get_mut(slot_id)
            .ok_or(FrameImportError::AllSlotsLeased)?;
        if !slot.active_readers.is_empty() {
            return Err(FrameImportError::SlotBusyWithReaders {
                slot_id,
                active_readers: slot.active_readers.len(),
            });
        }
        descriptor.producer_state = ProducerState::Ready;
        slot.descriptor = Some(descriptor);
        slot.state = ProducerState::Ready;
        self.latest_ready_slot = Some(slot_id);
        Ok(())
    }

    /// Acquire a GPU-sampling reader lease for the latest ready frame.
    /// Multiple readers (e.g., canonical viewport + read-only mirror) each get
    /// an independent [`ReaderLeaseToken`].
    pub fn acquire_reader_lease(
        &mut self,
        reader_presentation: PresentationId,
    ) -> Result<(ReaderLeaseToken, FrameSurfaceDescriptor), FrameImportError> {
        let slot_id = self
            .latest_ready_slot
            .ok_or(FrameImportError::NoReadyFrame)?;
        let slot = &mut self.slots[slot_id];
        if slot.state != ProducerState::Ready {
            return Err(FrameImportError::ProducerNotReady { state: slot.state });
        }
        let descriptor = slot
            .descriptor
            .clone()
            .ok_or(FrameImportError::NoReadyFrame)?;
        let g = descriptor.generation;
        if g.view_generation < self.expected_view_gen
            || g.process_generation < self.expected_process_gen
            || g.resize_generation < self.expected_resize_gen
        {
            return Err(FrameImportError::StaleGeneration {
                frame_view: g.view_generation.value(),
                frame_proc: g.process_generation.value(),
                frame_resize: g.resize_generation.value(),
                exp_view: self.expected_view_gen.value(),
                exp_proc: self.expected_process_gen.value(),
                exp_resize: self.expected_resize_gen.value(),
            });
        }

        let lease_id = self.next_lease_id;
        self.next_lease_id = self.next_lease_id.saturating_add(1);
        slot.active_readers.insert(lease_id, reader_presentation);
        Ok((
            ReaderLeaseToken {
                lease_id,
                slot_id,
                frame_seq: descriptor.generation.frame_seq,
            },
            descriptor,
        ))
    }

    /// Release a reader lease ONLY after GPU sampling completes (`TR-PTL-08`).
    pub fn release_reader_lease(
        &mut self,
        token: ReaderLeaseToken,
    ) -> Result<usize, FrameImportError> {
        let slot = self
            .slots
            .get_mut(token.slot_id)
            .ok_or(FrameImportError::UnknownLease(token.lease_id))?;
        if slot.active_readers.remove(&token.lease_id).is_none() {
            return Err(FrameImportError::UnknownLease(token.lease_id));
        }
        Ok(slot.active_readers.len())
    }

    /// Total active reader leases across all slots.
    #[must_use]
    pub fn total_active_readers(&self) -> usize {
        self.slots.iter().map(|s| s.active_readers.len()).sum()
    }

    /// Active reader count on a specific slot.
    #[must_use]
    pub fn slot_reader_count(&self, slot_id: usize) -> usize {
        self.slots
            .get(slot_id)
            .map_or(0, |s| s.active_readers.len())
    }

    /// Number of stale frames rejected by generation fencing.
    #[must_use]
    pub fn rejected_stale_frames(&self) -> u64 {
        self.rejected_stale_frames
    }
}

// ---------------------------------------------------------------------------
// Contract 2: Interaction & Co-Browse (Watch / Pair / Drive)
// ---------------------------------------------------------------------------

/// Co-browse participation modes preserving Watch / Pair / Drive mapping
/// (`HANDOFF-COBROWSE-PRESENCE`, `TR-PTL-11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoBrowseMode {
    /// "Watch" — agent drives within approved scope while person watches and can interrupt anytime.
    AgentDrive,
    /// "Pair" — shared focus; agent proposes & performs bounded safe actions, yields instantly on human input.
    Pair,
    /// "Drive" — human holds exclusive input; agent observes only and cannot dispatch browser actions.
    HumanDrive,
}

impl CoBrowseMode {
    /// User-facing short label preserving Watch / Pair / Drive vocabulary.
    #[must_use]
    pub const fn user_label(self) -> &'static str {
        match self {
            Self::AgentDrive => "Watch",
            Self::Pair => "Pair",
            Self::HumanDrive => "Drive",
        }
    }
}

/// Semantic target metadata resolved separately from pixels (`LB-C2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetDescriptor {
    pub target_id: String,
    pub role: String,
    pub label: String,
    pub selector: ContentSelector,
    pub bounding_box: Option<(i32, i32, i32, i32)>,
}

/// Present-tense intent telegraphed before any agent browser dispatch (`TR-PTL-11`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegraphedIntent {
    pub intent_id: RequestId,
    pub agent_id: AgentId,
    pub page_id: BrowserPageId,
    pub target: TargetDescriptor,
    pub present_tense_summary: String,
    pub requires_approval: bool,
    pub fence: DispatchFence,
    pub created_at_ms: u64,
}

/// Exact generation fence captured during observation and revalidated at dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchFence {
    pub navigation_generation: NavigationGeneration,
    pub control_generation: ControlGeneration,
    pub resize_generation: ResizeGeneration,
    pub process_generation: ProcessGeneration,
}

/// Explicit outcome of an action or receipt—never raw JSON, never implied rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptOutcome {
    Succeeded,
    Failed,
    Denied,
    PendingApproval,
    Uncertain,
    RejectedStale,
}

/// Collapsed/expandable user-facing receipt for a browser or Theo operation (`TR-PTL-12`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionReceipt {
    pub receipt_id: RequestId,
    pub summary: String,
    pub detail: String,
    pub outcome: ReceiptOutcome,
    pub resource_ref: Option<ResourceRef>,
    pub atomic_effect_completed_after_takeover: bool,
    pub expanded: bool,
    pub recorded_at_ms: u64,
}

/// Reason an agent dispatch was refused at the revalidation boundary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DispatchRefusal {
    #[error("mode is HumanDrive (Drive); agent may observe only")]
    HumanDriveMode,
    #[error(
        "human took over control (fence {fence_gen} != current {current_gen}); fresh observation required"
    )]
    ControlGenerationStale { fence_gen: u64, current_gen: u64 },
    #[error("page navigated since observation (fence {fence_gen} != current {current_gen})")]
    NavigationGenerationStale { fence_gen: u64, current_gen: u64 },
    #[error("viewport resized since observation (fence {fence_gen} != current {current_gen})")]
    ResizeGenerationStale { fence_gen: u64, current_gen: u64 },
    #[error(
        "browser process restarted since observation (fence {fence_gen} != current {current_gen})"
    )]
    ProcessGenerationStale { fence_gen: u64, current_gen: u64 },
    #[error("fresh observation required after human takeover before agent may resume")]
    FreshObservationRequired,
    #[error("action requires explicit user approval before dispatch")]
    ApprovalRequired,
    #[error("intent `{0}` was not telegraphed before dispatch")]
    NotTelegraphed(RequestId),
}

/// Tracks an already in-flight atomic browser effect so human takeover stops
/// subsequent dispatches while settling the in-flight effect honestly without
/// implying rollback (`TR-PTL-11`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlightAtomicEffect {
    pub intent_id: RequestId,
    pub summary: String,
    pub dispatched_under_control_gen: ControlGeneration,
    pub human_took_over_mid_flight: bool,
}

/// Co-browse state machine for a single live browser page (`LB-C2`).
#[derive(Debug, Clone)]
pub struct CoBrowseCoordinator {
    pub page_id: BrowserPageId,
    pub mode: CoBrowseMode,
    pub lease: InputLease,
    pub current_nav_gen: NavigationGeneration,
    pub current_resize_gen: ResizeGeneration,
    pub current_process_gen: ProcessGeneration,
    pub fresh_observation_needed: bool,
    pub active_telegraph: Option<TelegraphedIntent>,
    pub approved_intents: BTreeMap<RequestId, bool>,
    approved_order: VecDeque<RequestId>,
    pub in_flight: Option<InFlightAtomicEffect>,
    pub receipts: VecDeque<ActionReceipt>,
}

impl CoBrowseCoordinator {
    /// Construct a new coordinator starting in `Pair` mode with human lease.
    pub fn new(page_id: BrowserPageId, presentation_id: PresentationId, now_ms: u64) -> Self {
        Self {
            page_id,
            mode: CoBrowseMode::Pair,
            lease: InputLease::human(presentation_id, now_ms),
            current_nav_gen: NavigationGeneration(1),
            current_resize_gen: ResizeGeneration(1),
            current_process_gen: ProcessGeneration(1),
            fresh_observation_needed: false,
            active_telegraph: None,
            approved_intents: BTreeMap::new(),
            approved_order: VecDeque::new(),
            in_flight: None,
            receipts: VecDeque::new(),
        }
    }

    /// Snapshot the current dispatch fence from a fresh observation.
    pub fn observe_fresh(&mut self) -> DispatchFence {
        self.fresh_observation_needed = false;
        self.current_fence()
    }

    /// Current generation fence without clearing `fresh_observation_needed`.
    #[must_use]
    pub fn current_fence(&self) -> DispatchFence {
        DispatchFence {
            navigation_generation: self.current_nav_gen,
            control_generation: self.lease.control_generation,
            resize_generation: self.current_resize_gen,
            process_generation: self.current_process_gen,
        }
    }

    /// Explicitly switch co-browse mode (Watch / Pair / Drive).
    pub fn set_mode(
        &mut self,
        mode: CoBrowseMode,
        actor_agent: Option<(AgentId, Option<RunId>)>,
        human_presentation: PresentationId,
        now_ms: u64,
    ) {
        self.mode = mode;
        match mode {
            CoBrowseMode::HumanDrive => {
                self.lease.takeover_by_human(human_presentation, now_ms);
                self.active_telegraph = None;
            }
            CoBrowseMode::AgentDrive | CoBrowseMode::Pair => {
                if let Some((agent_id, run_id)) = actor_agent {
                    self.lease.grant_to_agent(agent_id, run_id, now_ms);
                }
            }
        }
    }

    /// Telegraph an agent's target and present-tense intent before dispatch.
    pub fn telegraph_intent(&mut self, intent: TelegraphedIntent) {
        self.active_telegraph = Some(intent);
    }

    /// Record explicit user approval or denial for a gated intent.
    pub fn decide_approval(
        &mut self,
        intent_id: RequestId,
        approved: bool,
        now_ms: u64,
    ) -> ActionReceipt {
        if !self.approved_intents.contains_key(&intent_id) {
            while self.approved_intents.len() >= MAX_COBROWSE_HISTORY {
                let Some(oldest) = self.approved_order.pop_front() else {
                    break;
                };
                self.approved_intents.remove(&oldest);
            }
            self.approved_order.push_back(intent_id.clone());
        }
        self.approved_intents.insert(intent_id.clone(), approved);
        let receipt = ActionReceipt {
            receipt_id: intent_id,
            summary: if approved {
                "Approved browser action".into()
            } else {
                "Denied browser action".into()
            },
            detail: if approved {
                "User explicitly authorized gated effect.".into()
            } else {
                "User declined gated effect; nothing was dispatched.".into()
            },
            outcome: if approved {
                ReceiptOutcome::Succeeded
            } else {
                ReceiptOutcome::Denied
            },
            resource_ref: None,
            atomic_effect_completed_after_takeover: false,
            expanded: false,
            recorded_at_ms: now_ms,
        };
        if !approved {
            self.active_telegraph = None;
        }
        self.push_receipt(receipt.clone());
        receipt
    }

    /// Revalidate fence, mode, observation freshness, and approval at dispatch time.
    /// On success, records an [`InFlightAtomicEffect`] ready for real execution.
    pub fn begin_agent_dispatch(
        &mut self,
        intent_id: &RequestId,
        now_ms: u64,
    ) -> Result<TelegraphedIntent, DispatchRefusal> {
        if self.mode == CoBrowseMode::HumanDrive {
            return Err(DispatchRefusal::HumanDriveMode);
        }
        if self.fresh_observation_needed {
            return Err(DispatchRefusal::FreshObservationRequired);
        }
        let intent = self
            .active_telegraph
            .as_ref()
            .filter(|t| &t.intent_id == intent_id)
            .cloned()
            .ok_or_else(|| DispatchRefusal::NotTelegraphed(intent_id.clone()))?;

        if intent.fence.control_generation != self.lease.control_generation {
            self.record_stale_rejection(&intent, "control generation changed", now_ms);
            return Err(DispatchRefusal::ControlGenerationStale {
                fence_gen: intent.fence.control_generation.value(),
                current_gen: self.lease.control_generation.value(),
            });
        }
        if intent.fence.navigation_generation != self.current_nav_gen {
            self.record_stale_rejection(&intent, "page navigated", now_ms);
            return Err(DispatchRefusal::NavigationGenerationStale {
                fence_gen: intent.fence.navigation_generation.value(),
                current_gen: self.current_nav_gen.value(),
            });
        }
        if intent.fence.resize_generation != self.current_resize_gen {
            self.record_stale_rejection(&intent, "viewport resized", now_ms);
            return Err(DispatchRefusal::ResizeGenerationStale {
                fence_gen: intent.fence.resize_generation.value(),
                current_gen: self.current_resize_gen.value(),
            });
        }
        if intent.fence.process_generation != self.current_process_gen {
            self.record_stale_rejection(&intent, "browser process restarted", now_ms);
            return Err(DispatchRefusal::ProcessGenerationStale {
                fence_gen: intent.fence.process_generation.value(),
                current_gen: self.current_process_gen.value(),
            });
        }
        if intent.requires_approval && self.approved_intents.get(intent_id) != Some(&true) {
            return Err(DispatchRefusal::ApprovalRequired);
        }

        self.in_flight = Some(InFlightAtomicEffect {
            intent_id: intent.intent_id.clone(),
            summary: intent.present_tense_summary.clone(),
            dispatched_under_control_gen: intent.fence.control_generation,
            human_took_over_mid_flight: false,
        });
        Ok(intent)
    }

    /// Immediate human takeover on any pointer/keyboard/IME input (`TR-PTL-11`).
    ///
    /// Immediately advances `control_generation`, takes `InputLease`, stops
    /// subsequent agent dispatches, clears pending telegraph, and marks any
    /// in-flight atomic effect honestly without pretending it rolled back.
    pub fn human_input_interrupt(
        &mut self,
        presentation_id: PresentationId,
        now_ms: u64,
    ) -> ControlGeneration {
        self.lease.takeover_by_human(presentation_id, now_ms);
        self.mode = CoBrowseMode::HumanDrive;
        self.fresh_observation_needed = true;
        self.active_telegraph = None;
        if let Some(in_flight) = self.in_flight.as_mut() {
            in_flight.human_took_over_mid_flight = true;
        }
        self.lease.control_generation
    }

    /// Settle a previously dispatched atomic effect with its real outcome.
    /// If human took over mid-flight, records `atomic_effect_completed_after_takeover = true`
    /// so the UI reports truthfully that the already-dispatched atomic step finished
    /// without implying rollback.
    pub fn finish_in_flight_effect(
        &mut self,
        intent_id: &RequestId,
        outcome: ReceiptOutcome,
        detail: impl Into<String>,
        resource_ref: Option<ResourceRef>,
        now_ms: u64,
    ) -> Option<ActionReceipt> {
        let in_flight = self.in_flight.take()?;
        if &in_flight.intent_id != intent_id {
            self.in_flight = Some(in_flight);
            return None;
        }
        let detail_str = if in_flight.human_took_over_mid_flight {
            format!(
                "{} (in-flight atomic action finished after human takeover; not rolled back)",
                detail.into()
            )
        } else {
            detail.into()
        };
        let receipt = ActionReceipt {
            receipt_id: in_flight.intent_id,
            summary: in_flight.summary,
            detail: detail_str,
            outcome,
            resource_ref,
            atomic_effect_completed_after_takeover: in_flight.human_took_over_mid_flight,
            expanded: false,
            recorded_at_ms: now_ms,
        };
        self.active_telegraph = None;
        self.push_receipt(receipt.clone());
        Some(receipt)
    }

    /// Record a navigation transition, advancing `navigation_generation`.
    pub fn on_navigation(&mut self) -> NavigationGeneration {
        self.current_nav_gen = self.current_nav_gen.next();
        self.current_nav_gen
    }

    /// Record a canonical viewport resize, advancing `resize_generation`.
    pub fn on_viewport_resize(&mut self) -> ResizeGeneration {
        self.current_resize_gen = self.current_resize_gen.next();
        self.current_resize_gen
    }

    /// Record a browser crash/relaunch, advancing `process_generation` and
    /// requiring a fresh observation.
    pub fn on_process_restart(&mut self) -> ProcessGeneration {
        self.current_process_gen = self.current_process_gen.next();
        self.fresh_observation_needed = true;
        self.active_telegraph = None;
        self.in_flight = None;
        self.current_process_gen
    }

    /// Append a bounded receipt record.
    pub fn push_receipt(&mut self, receipt: ActionReceipt) {
        if self.receipts.len() >= MAX_COBROWSE_HISTORY {
            self.receipts.pop_front();
        }
        self.receipts.push_back(receipt);
    }

    /// Toggle a receipt's collapsed/expanded presentation state.
    pub fn toggle_receipt_expanded(&mut self, receipt_id: &RequestId) -> bool {
        if let Some(entry) = self
            .receipts
            .iter_mut()
            .find(|r| &r.receipt_id == receipt_id)
        {
            entry.expanded = !entry.expanded;
            entry.expanded
        } else {
            false
        }
    }

    fn record_stale_rejection(&mut self, intent: &TelegraphedIntent, reason: &str, now_ms: u64) {
        self.push_receipt(ActionReceipt {
            receipt_id: intent.intent_id.clone(),
            summary: format!("Stopped stale action: {}", intent.present_tense_summary),
            detail: format!("Dispatch refused because {reason}."),
            outcome: ReceiptOutcome::RejectedStale,
            resource_ref: None,
            atomic_effect_completed_after_takeover: false,
            expanded: false,
            recorded_at_ms: now_ms,
        });
    }
}

// ---------------------------------------------------------------------------
// Contract 3: Object Binding & Continuity
// ---------------------------------------------------------------------------

/// Presentation attachment role for a live browser page (`TR-PTL-13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PagePresentationRole {
    /// Docked pane owning canonical viewport sizing and input focus.
    CanonicalPane,
    /// Detached native window owning canonical viewport sizing and input focus.
    CanonicalDetached,
    /// Read-only visual mirror sharing frames; never emits conflicting resizes or steals input lease.
    ReadOnlyMirror,
}

impl PagePresentationRole {
    /// Whether this role owns canonical viewport resize commands.
    #[must_use]
    pub const fn owns_viewport_resize(self) -> bool {
        matches!(self, Self::CanonicalPane | Self::CanonicalDetached)
    }
}

/// Binding between one local presentation/window and a live `BrowserPageId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagePresentationBinding {
    pub presentation_id: PresentationId,
    pub page_id: BrowserPageId,
    pub role: PagePresentationRole,
}

/// Provenance payload sent to Theorem's canonical Keep ingestion endpoint (`TR-PTL-14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepProvenanceRecord {
    pub session_id: BrowserSessionId,
    pub page_id: BrowserPageId,
    pub partition_id: BrowserPartitionId,
    pub url: String,
    pub title: String,
    pub navigation_generation: NavigationGeneration,
    pub selected_text: String,
    pub selector: ContentSelector,
    pub captured_at_ms: u64,
}

/// Canonical metadata for a live browser page, independent of presentation mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePageRecord {
    pub session_id: BrowserSessionId,
    pub page_id: BrowserPageId,
    pub partition_id: BrowserPartitionId,
    pub url: String,
    pub title: String,
    pub navigation_generation: NavigationGeneration,
    pub process_generation: ProcessGeneration,
    pub canonical_viewport: (u32, u32),
    pub canonical_presentation: Option<PresentationId>,
    pub mirror_presentations: Vec<PresentationId>,
    pub crashed: bool,
}

/// Continuity errors for page moves, mirrors, and resizes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrowserContinuityError {
    #[error("browser continuity capacity reached ({MAX_TRACKED_PAGES} live pages)")]
    CapacityExceeded,
    #[error("browser page `{0}` not found")]
    PageNotFound(BrowserPageId),
    #[error("read-only mirror `{presentation_id}` cannot resize canonical viewport of `{page_id}`")]
    MirrorResizeForbidden {
        presentation_id: PresentationId,
        page_id: BrowserPageId,
    },
    #[error("read-only mirror `{presentation_id}` cannot claim input lease on `{page_id}`")]
    MirrorInputForbidden {
        presentation_id: PresentationId,
        page_id: BrowserPageId,
    },
    #[error(
        "origin isolation violation: partition `{from_partition}` cannot access `{target_origin}`"
    )]
    OriginIsolationViolation {
        from_partition: BrowserPartitionId,
        target_origin: String,
    },
}

/// Tracks live browser pages across pane, detached, and read-only mirror views
/// without ever reloading or duplicating pages (`TR-PTL-13`).
#[derive(Debug, Clone, Default)]
pub struct BrowserContinuityRegistry {
    pages: BTreeMap<BrowserPageId, LivePageRecord>,
    presentation_roles: BTreeMap<(BrowserPageId, PresentationId), PagePresentationRole>,
}

impl BrowserContinuityRegistry {
    /// Register a newly opened live page anchored in a docked pane, enforcing [`MAX_TRACKED_PAGES`].
    #[allow(clippy::too_many_arguments)]
    pub fn try_register_page(
        &mut self,
        session_id: BrowserSessionId,
        page_id: BrowserPageId,
        partition_id: BrowserPartitionId,
        url: impl Into<String>,
        title: impl Into<String>,
        pane_presentation: PresentationId,
        viewport: (u32, u32),
    ) -> Result<&LivePageRecord, BrowserContinuityError> {
        if !self.pages.contains_key(&page_id) && self.pages.len() >= MAX_TRACKED_PAGES {
            return Err(BrowserContinuityError::CapacityExceeded);
        }
        self.presentation_roles.insert(
            (page_id.clone(), pane_presentation.clone()),
            PagePresentationRole::CanonicalPane,
        );
        Ok(self
            .pages
            .entry(page_id.clone())
            .or_insert_with(|| LivePageRecord {
                session_id,
                page_id: page_id.clone(),
                partition_id,
                url: url.into(),
                title: title.into(),
                navigation_generation: NavigationGeneration(1),
                process_generation: ProcessGeneration(1),
                canonical_viewport: viewport,
                canonical_presentation: Some(pane_presentation),
                mirror_presentations: Vec::new(),
                crashed: false,
            }))
    }

    /// Register a newly opened live page anchored in a docked pane.
    /// If the registry is at [`MAX_TRACKED_PAGES`], reclaims the oldest crashed or unmirrored slot.
    #[allow(clippy::too_many_arguments)]
    pub fn register_page(
        &mut self,
        session_id: BrowserSessionId,
        page_id: BrowserPageId,
        partition_id: BrowserPartitionId,
        url: impl Into<String>,
        title: impl Into<String>,
        pane_presentation: PresentationId,
        viewport: (u32, u32),
    ) -> &LivePageRecord {
        if !self.pages.contains_key(&page_id) && self.pages.len() >= MAX_TRACKED_PAGES {
            let victim = self
                .pages
                .values()
                .find(|p| p.crashed)
                .or_else(|| self.pages.values().next())
                .map(|p| p.page_id.clone());
            if let Some(vid) = victim {
                self.close_page(&vid);
            }
        }
        self.presentation_roles.insert(
            (page_id.clone(), pane_presentation.clone()),
            PagePresentationRole::CanonicalPane,
        );
        self.pages
            .entry(page_id.clone())
            .or_insert_with(|| LivePageRecord {
                session_id,
                page_id: page_id.clone(),
                partition_id,
                url: url.into(),
                title: title.into(),
                navigation_generation: NavigationGeneration(1),
                process_generation: ProcessGeneration(1),
                canonical_viewport: viewport,
                canonical_presentation: Some(pane_presentation),
                mirror_presentations: Vec::new(),
                crashed: false,
            })
    }

    /// Close and remove a live page along with all presentation/mirror role bindings (`DOD-007`).
    pub fn close_page(&mut self, page_id: &BrowserPageId) -> Option<LivePageRecord> {
        self.presentation_roles.retain(|(pid, _), _| pid != page_id);
        self.pages.remove(page_id)
    }

    /// Count currently tracked live pages.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Move the SAME live page from docked pane to detached presentation (or back)
    /// without reloading or changing `navigation_generation` (`TR-PTL-13`).
    pub fn move_canonical_presentation(
        &mut self,
        page_id: &BrowserPageId,
        new_presentation: PresentationId,
        new_role: PagePresentationRole,
    ) -> Result<&LivePageRecord, BrowserContinuityError> {
        if !new_role.owns_viewport_resize() {
            return Err(BrowserContinuityError::MirrorInputForbidden {
                presentation_id: new_presentation,
                page_id: page_id.clone(),
            });
        }
        let page = self
            .pages
            .get_mut(page_id)
            .ok_or_else(|| BrowserContinuityError::PageNotFound(page_id.clone()))?;
        if let Some(old) = page.canonical_presentation.take() {
            self.presentation_roles.remove(&(page_id.clone(), old));
        }
        page.mirror_presentations
            .retain(|id| id != &new_presentation);
        page.canonical_presentation = Some(new_presentation.clone());
        self.presentation_roles
            .insert((page_id.clone(), new_presentation), new_role);
        Ok(page)
    }

    /// Attach a read-only mirror presentation to an existing live page.
    pub fn attach_mirror(
        &mut self,
        page_id: &BrowserPageId,
        mirror_presentation: PresentationId,
    ) -> Result<(), BrowserContinuityError> {
        let page = self
            .pages
            .get_mut(page_id)
            .ok_or_else(|| BrowserContinuityError::PageNotFound(page_id.clone()))?;
        if page.canonical_presentation.as_ref() != Some(&mirror_presentation)
            && !page.mirror_presentations.contains(&mirror_presentation)
        {
            page.mirror_presentations.push(mirror_presentation.clone());
            self.presentation_roles.insert(
                (page_id.clone(), mirror_presentation),
                PagePresentationRole::ReadOnlyMirror,
            );
        }
        Ok(())
    }

    /// Unregister a previously attached read-only mirror presentation from a live page.
    pub fn detach_mirror(
        &mut self,
        page_id: &BrowserPageId,
        mirror_presentation: &PresentationId,
    ) -> Result<bool, BrowserContinuityError> {
        let page = self
            .pages
            .get_mut(page_id)
            .ok_or_else(|| BrowserContinuityError::PageNotFound(page_id.clone()))?;
        let before = page.mirror_presentations.len();
        page.mirror_presentations
            .retain(|id| id != mirror_presentation);
        self.presentation_roles
            .remove(&(page_id.clone(), mirror_presentation.clone()));
        Ok(page.mirror_presentations.len() < before)
    }

    /// Request a viewport resize; only the single canonical presentation may resize.
    pub fn request_resize(
        &mut self,
        page_id: &BrowserPageId,
        requester: &PresentationId,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32), BrowserContinuityError> {
        let role = self
            .presentation_roles
            .get(&(page_id.clone(), requester.clone()))
            .copied();
        if !matches!(
            role,
            Some(PagePresentationRole::CanonicalPane | PagePresentationRole::CanonicalDetached)
        ) {
            return Err(BrowserContinuityError::MirrorResizeForbidden {
                presentation_id: requester.clone(),
                page_id: page_id.clone(),
            });
        }
        let page = self
            .pages
            .get_mut(page_id)
            .ok_or_else(|| BrowserContinuityError::PageNotFound(page_id.clone()))?;
        page.canonical_viewport = (width, height);
        Ok(page.canonical_viewport)
    }

    /// Mark a page's backing process as crashed without dropping its durable identity.
    pub fn mark_crashed(&mut self, page_id: &BrowserPageId) -> Result<(), BrowserContinuityError> {
        let page = self
            .pages
            .get_mut(page_id)
            .ok_or_else(|| BrowserContinuityError::PageNotFound(page_id.clone()))?;
        page.crashed = true;
        Ok(())
    }

    /// Record a clean process relaunch under a new `ProcessGeneration`.
    pub fn mark_relaunched(
        &mut self,
        page_id: &BrowserPageId,
    ) -> Result<ProcessGeneration, BrowserContinuityError> {
        let page = self
            .pages
            .get_mut(page_id)
            .ok_or_else(|| BrowserContinuityError::PageNotFound(page_id.clone()))?;
        page.crashed = false;
        page.process_generation = page.process_generation.next();
        Ok(page.process_generation)
    }

    /// Look up a live page record.
    #[must_use]
    pub fn get(&self, page_id: &BrowserPageId) -> Option<&LivePageRecord> {
        self.pages.get(page_id)
    }

    /// Look up a presentation's role for a given page.
    #[must_use]
    pub fn role_of(
        &self,
        page_id: &BrowserPageId,
        presentation_id: &PresentationId,
    ) -> Option<PagePresentationRole> {
        self.presentation_roles
            .get(&(page_id.clone(), presentation_id.clone()))
            .copied()
    }
}

/// Validate that a browser URL uses an allowed `http://` or `https://` web origin
/// with a non-empty host and no whitespace/control characters (`TR-PTL-05`, `DATA-001`).
#[must_use]
pub fn is_allowed_browser_http_url(target_url: &str) -> bool {
    if target_url.is_empty()
        || target_url.trim() != target_url
        || target_url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let rest = if target_url.len() >= 7 && target_url[..7].eq_ignore_ascii_case("http://") {
        &target_url[7..]
    } else if target_url.len() >= 8 && target_url[..8].eq_ignore_ascii_case("https://") {
        &target_url[8..]
    } else {
        return false;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.starts_with(':') {
        return false;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        if let Some((ipv6, port_part)) = bracketed.split_once(']') {
            !ipv6.is_empty()
                && ipv6.chars().all(|c| c.is_ascii_hexdigit() || c == ':')
                && (port_part.is_empty()
                    || port_part
                        .strip_prefix(':')
                        .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())))
        } else {
            false
        }
    } else {
        let (host, port_ok) = match authority.split_once(':') {
            Some((h, p)) => (h, !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
            None => (authority, true),
        };
        port_ok
            && !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    }
}

/// Validate that a browser partition/profile cannot directly read another partition's data
/// or Theorem/host-local schemes (`TR-PTL-05`).
pub fn check_origin_partition_access(
    from_partition: &BrowserPartitionId,
    target_partition: &BrowserPartitionId,
    target_url: &str,
) -> Result<(), BrowserContinuityError> {
    if !is_allowed_browser_http_url(target_url) {
        return Err(BrowserContinuityError::OriginIsolationViolation {
            from_partition: from_partition.clone(),
            target_origin: target_url.to_string(),
        });
    }
    if from_partition != target_partition {
        return Err(BrowserContinuityError::OriginIsolationViolation {
            from_partition: from_partition.clone(),
            target_origin: format!("partition:{target_partition}"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_frame(generation: FrameGeneration) -> FrameSurfaceDescriptor {
        FrameSurfaceDescriptor {
            page_id: BrowserPageId::new("page-1"),
            format: PixelFormat::Bgra8Premultiplied,
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            physical_width: 1280,
            physical_height: 800,
            device_scale: 2.0,
            generation,
            producer_state: ProducerState::Ready,
            telemetry: FrameTransferTelemetry {
                cpu_copies: 1,
                gpu_copies: 0,
                bytes_transferred: 1280 * 800 * 4,
                decode_us: 900,
            },
        }
    }

    #[test]
    fn frame_lease_pool_blocks_overwrite_until_all_readers_release_and_rejects_stale() {
        let mut pool = FrameLeasePool::new(2);
        let gen1 = FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 1,
        };
        let slot0 = pool.begin_producer_write().expect("slot0");
        pool.commit_producer_frame(slot0, sample_frame(gen1))
            .expect("commit 1");

        // Two readers (canonical + mirror) lease the same slot.
        let (lease_a, _) = pool
            .acquire_reader_lease(PresentationId::new("pane"))
            .expect("lease a");
        let (lease_b, _) = pool
            .acquire_reader_lease(PresentationId::new("mirror"))
            .expect("lease b");
        assert_eq!(pool.slot_reader_count(slot0), 2);

        // Producer can write into slot 1, then acquire lease there too.
        let slot1 = pool.begin_producer_write().expect("slot1");
        assert_ne!(slot0, slot1);
        let gen2 = FrameGeneration {
            frame_seq: 2,
            ..gen1
        };
        pool.commit_producer_frame(slot1, sample_frame(gen2))
            .expect("commit 2");
        let (lease_c, _) = pool
            .acquire_reader_lease(PresentationId::new("pane"))
            .expect("lease c");

        // Both slots are now actively held by GPU readers; producer MUST be blocked.
        assert_eq!(
            pool.begin_producer_write(),
            Err(FrameImportError::AllSlotsLeased)
        );

        // Releasing only one of slot0's two readers STILL keeps slot0 protected!
        assert_eq!(pool.release_reader_lease(lease_a).expect("rel a"), 1);
        assert_eq!(
            pool.begin_producer_write(),
            Err(FrameImportError::AllSlotsLeased)
        );

        // Releasing the second reader frees slot0.
        assert_eq!(pool.release_reader_lease(lease_b).expect("rel b"), 0);
        let reused = pool.begin_producer_write().expect("reused slot0");
        assert_eq!(reused, slot0);

        // Bumping resize generation rejects a frame produced for old resize generation.
        pool.bump_resize_generation();
        let err = pool
            .commit_producer_frame(reused, sample_frame(gen1))
            .expect_err("stale rejected");
        assert!(matches!(err, FrameImportError::StaleGeneration { .. }));
        assert_eq!(pool.rejected_stale_frames(), 1);

        pool.release_reader_lease(lease_c).expect("rel c");
        assert_eq!(pool.total_active_readers(), 0);
    }

    #[test]
    fn cobrowse_human_takeover_rejects_stale_dispatch_and_settles_inflight_honestly() {
        let mut coord = CoBrowseCoordinator::new(
            BrowserPageId::new("page-1"),
            PresentationId::new("pane"),
            100,
        );
        coord.set_mode(
            CoBrowseMode::Pair,
            Some((AgentId::new("theo"), Some(RunId::new("run-1")))),
            PresentationId::new("pane"),
            110,
        );
        let fence = coord.observe_fresh();
        let intent = TelegraphedIntent {
            intent_id: RequestId::new("act-1"),
            agent_id: AgentId::new("theo"),
            page_id: BrowserPageId::new("page-1"),
            target: TargetDescriptor {
                target_id: "btn-1".into(),
                role: "button".into(),
                label: "Expand changelog".into(),
                selector: ContentSelector::DomSelector {
                    css: "#expand".into(),
                    text_offset: None,
                },
                bounding_box: Some((10, 20, 120, 32)),
            },
            present_tense_summary: "Expanding changelog section".into(),
            requires_approval: false,
            fence,
            created_at_ms: 120,
        };
        coord.telegraph_intent(intent.clone());
        coord
            .begin_agent_dispatch(&intent.intent_id, 125)
            .expect("dispatch ok");

        // Human interacts mid-flight!
        let new_gen = coord.human_input_interrupt(PresentationId::new("pane"), 130);
        assert!(new_gen > fence.control_generation);
        assert_eq!(coord.mode, CoBrowseMode::HumanDrive);

        // In-flight atomic effect finishes honestly without implying rollback.
        let receipt = coord
            .finish_in_flight_effect(
                &intent.intent_id,
                ReceiptOutcome::Succeeded,
                "Click completed",
                None,
                135,
            )
            .expect("receipt");
        assert!(receipt.atomic_effect_completed_after_takeover);
        assert!(receipt.detail.contains("not rolled back"));

        // Re-enabling Pair without fresh observation still refuses stale dispatch.
        coord.set_mode(
            CoBrowseMode::Pair,
            Some((AgentId::new("theo"), Some(RunId::new("run-1")))),
            PresentationId::new("pane"),
            140,
        );
        coord.telegraph_intent(intent.clone());
        assert_eq!(
            coord.begin_agent_dispatch(&intent.intent_id, 145),
            Err(DispatchRefusal::FreshObservationRequired)
        );

        // After fresh observation, old fence is STILL rejected; fresh fence succeeds.
        let fresh_fence = coord.observe_fresh();
        assert!(matches!(
            coord.begin_agent_dispatch(&intent.intent_id, 150),
            Err(DispatchRefusal::ControlGenerationStale { .. })
        ));
        let fresh_intent = TelegraphedIntent {
            intent_id: RequestId::new("act-2"),
            fence: fresh_fence,
            ..intent
        };
        coord.telegraph_intent(fresh_intent.clone());
        coord
            .begin_agent_dispatch(&fresh_intent.intent_id, 155)
            .expect("fresh dispatch succeeds");
    }

    #[test]
    fn pane_to_detached_move_preserves_page_and_blocks_mirror_resize() {
        let mut reg = BrowserContinuityRegistry::default();
        let page_id = BrowserPageId::new("page-live");
        let pane = PresentationId::new("pane-1");
        let detached = PresentationId::new("detached-1");
        let mirror = PresentationId::new("mirror-1");

        reg.register_page(
            BrowserSessionId::new("sess-1"),
            page_id.clone(),
            BrowserPartitionId::new("profile-default"),
            "http://127.0.0.1:9999/dep",
            "Dependency Spec",
            pane,
            (1024, 700),
        );
        reg.attach_mirror(&page_id, mirror.clone())
            .expect("attach mirror");

        // Mirror cannot emit conflicting viewport resize.
        assert!(matches!(
            reg.request_resize(&page_id, &mirror, 400, 300),
            Err(BrowserContinuityError::MirrorResizeForbidden { .. })
        ));

        // Moving page to detached preserves exact page ID and navigation generation.
        let moved = reg
            .move_canonical_presentation(
                &page_id,
                detached.clone(),
                PagePresentationRole::CanonicalDetached,
            )
            .expect("move");
        assert_eq!(moved.navigation_generation, NavigationGeneration(1));
        assert_eq!(moved.canonical_presentation, Some(detached.clone()));
        assert_eq!(
            reg.request_resize(&page_id, &detached, 1280, 820)
                .expect("detached resize"),
            (1280, 820)
        );
    }

    #[test]
    fn commit_producer_frame_resets_writing_slot_on_validation_or_not_ready_failure() {
        let mut pool = FrameLeasePool::new(1);
        let gen1 = FrameGeneration {
            view_generation: ViewGeneration(1),
            process_generation: ProcessGeneration(1),
            resize_generation: ResizeGeneration(1),
            frame_seq: 1,
        };

        let slot = pool.begin_producer_write().expect("initial slot");
        let mut bad_dim = sample_frame(gen1);
        bad_dim.physical_width = 0;
        assert!(matches!(
            pool.commit_producer_frame(slot, bad_dim),
            Err(FrameImportError::InvalidDimensions { .. })
        ));

        let slot_after_bad_dim = pool
            .begin_producer_write()
            .expect("slot must reset to Empty after validation failure");
        let mut not_ready = sample_frame(gen1);
        not_ready.producer_state = ProducerState::Writing;
        assert!(matches!(
            pool.commit_producer_frame(slot_after_bad_dim, not_ready),
            Err(FrameImportError::ProducerNotReady { .. })
        ));

        let slot_ok = pool
            .begin_producer_write()
            .expect("slot must reset to Empty after ProducerNotReady");
        pool.commit_producer_frame(slot_ok, sample_frame(gen1))
            .expect("valid commit succeeds after prior failures");
    }

    #[test]
    fn origin_partition_access_enforces_strict_http_https_allowlist() {
        let p = BrowserPartitionId::new("profile-default");
        for forbidden in [
            "file:/etc/passwd",
            " file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>1</script>",
            "about:blank",
            "http:///missing-host",
            "https://bad host/path",
            "ftp://example.test/file",
        ] {
            assert!(
                check_origin_partition_access(&p, &p, forbidden).is_err(),
                "expected `{forbidden}` to be rejected"
            );
        }
        assert!(check_origin_partition_access(&p, &p, "http://127.0.0.1:8080/dep").is_ok());
        assert!(
            check_origin_partition_access(&p, &p, "https://example.test/path?q=1#frag").is_ok()
        );
    }

    #[test]
    fn cobrowse_approved_intents_stays_bounded() {
        let mut coord = CoBrowseCoordinator::new(
            BrowserPageId::new("page-bound"),
            PresentationId::new("pane"),
            100,
        );
        for idx in 0..(MAX_COBROWSE_HISTORY + 32) {
            coord.decide_approval(RequestId::new(format!("intent-{idx}")), true, idx as u64);
        }
        assert!(
            coord.approved_intents.len() <= MAX_COBROWSE_HISTORY,
            "approved_intents grew beyond MAX_COBROWSE_HISTORY: {}",
            coord.approved_intents.len()
        );
    }

    #[test]
    fn continuity_registry_enforces_page_cap_and_close_page_cleans_roles() {
        let mut reg = BrowserContinuityRegistry::default();
        for idx in 0..MAX_TRACKED_PAGES {
            let pid = BrowserPageId::new(format!("page-{idx}"));
            let pres = PresentationId::new(format!("pane-{idx}"));
            reg.try_register_page(
                BrowserSessionId::new("sess"),
                pid.clone(),
                BrowserPartitionId::new("part"),
                "https://example.test/doc",
                "Doc",
                pres,
                (800, 600),
            )
            .expect("within MAX_TRACKED_PAGES");
            if idx == 0 {
                reg.attach_mirror(&pid, PresentationId::new("mirror-0"))
                    .expect("mirror");
            }
        }
        assert_eq!(reg.page_count(), MAX_TRACKED_PAGES);
        assert_eq!(
            reg.try_register_page(
                BrowserSessionId::new("sess"),
                BrowserPageId::new("page-overflow"),
                BrowserPartitionId::new("part"),
                "https://example.test/doc",
                "Overflow",
                PresentationId::new("pane-overflow"),
                (800, 600),
            ),
            Err(BrowserContinuityError::CapacityExceeded)
        );

        let closed_id = BrowserPageId::new("page-0");
        assert!(reg.close_page(&closed_id).is_some());
        assert_eq!(
            reg.role_of(&closed_id, &PresentationId::new("pane-0")),
            None
        );
        assert_eq!(
            reg.role_of(&closed_id, &PresentationId::new("mirror-0")),
            None
        );
        reg.try_register_page(
            BrowserSessionId::new("sess"),
            BrowserPageId::new("page-reclaimed"),
            BrowserPartitionId::new("part"),
            "https://example.test/doc",
            "Reclaimed",
            PresentationId::new("pane-reclaimed"),
            (800, 600),
        )
        .expect("close_page reclaims slot");
    }
}
