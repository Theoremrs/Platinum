//! Renderer-neutral Theo continuing participant and sandboxed programmable
//! functional forms runtime (`TR-PTL-16`–`TR-PTL-19`).
//!
//! Reuses Platinum's shared pure-Rust `theo`, `presence`, and `companion`
//! engines directly while hosting newly authored interactive instruments
//! beyond any shipped form enum, preserving PR #28 `.luau` sources/revisions
//! losslessly, enforcing sandbox budgets and capability gates, and exposing
//! the anchored Rune companion bridge contract.

pub mod bridge_ipc;
pub mod runtime;
pub mod session;

pub use bridge_ipc::{
    BridgeOperationKind, BridgeOperationReceipt, BridgeOperationRequest, MAX_BRIDGE_FRAME_BYTES,
    RUNE_BRIDGE_PROTOCOL_VERSION, RuneBridgeClient, RuneBridgeRequest, RuneBridgeResponse,
    RuneCompanionManager, WireRuneAttachment,
};

pub use runtime::{
    AuthoredOperationRequest, CallbackEnvelope, FormRuntimeError, HostCommand,
    ProgrammableFormHost, ReplayCapture, ReplayEvent, ReplayTrace,
};
pub use session::{
    AnchoredRuneAttachment, AudioPlaybackState, CaptureHardwareState, HardwareCapabilityStatus,
    TheoParticipantSession,
};
