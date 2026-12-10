//! Canonical thread/message projection, stream recovery, partial-snapshot safety,
//! multi-repository projects, and lossless unknown-part preservation
//! (`PTD-009`, `PTD-010`, `PTD-017`, `PTD-035`, `PTD-AT-06`, `PTD-AT-07`, `PTD-AT-15`).

use crate::drafts::ExecutionPermissionMode;
use crate::ids::{
    AccountId, AttemptId, EnvironmentId, MessageId, ModelId, PartId, ProjectId, ProviderDriverId,
    RepositoryId, RequestId, ResourceRef, Revision, RunId, ScopedThreadKey, SequenceCursor,
    ThreadId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Truthful run lifecycle phase distinguishing provider completion from settlement (`PTD-010`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    #[default]
    Idle,
    Accepted,
    ProviderActive,
    WaitingForUser,
    ProviderFinished,
    SettlementPending,
    Completed,
    Failed,
    Interrupted,
    Cancelled,
    UnknownOutcome,
}

impl RunPhase {
    /// Whether this phase represents live in-flight work.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Accepted
                | Self::ProviderActive
                | Self::WaitingForUser
                | Self::ProviderFinished
                | Self::SettlementPending
        )
    }

    /// Whether a run in this phase has ended, so its events will not change it further.
    #[must_use]
    pub const fn is_settled(self) -> bool {
        !self.is_active() && !matches!(self, Self::Idle)
    }
}

/// Speaker/actor for a conversation message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

/// Verbatim unknown rich message part preserved without flattening or loss (`PTD-009`, `PTD-AT-15`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownRichPart {
    pub kind: String,
    pub schema_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_ref: Option<String>,
    pub payload: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Explicit owner-confirmed delivery lifecycle for interactive approvals and questions (`P4-01`, `F06`, `F07`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "delivery_state", rename_all = "snake_case")]
pub enum RequestDeliveryState {
    /// Awaiting user action.
    #[default]
    Pending,
    /// Submitted to the owning Theorem environment; awaiting owner acknowledgement.
    Submitting {
        submitted_value: String,
        idempotency_key: String,
    },
    /// Submission failed, timed out, or disconnected before owner confirmation;
    /// preserves the exact `idempotency_key` so retrying the same choice is deduplicated.
    RetryableFailure {
        attempted_value: String,
        error: String,
        idempotency_key: String,
        attempt_count: u32,
    },
    /// Confirmed by the owning Theorem environment.
    Acknowledged {
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt_seq: Option<u64>,
    },
    /// Request expired on the owner before it could be decided.
    Expired { reason: String },
    /// Request was cancelled on the owner.
    Cancelled { reason: String },
}

impl RequestDeliveryState {
    #[must_use]
    pub const fn is_submitting(&self) -> bool {
        matches!(self, Self::Submitting { .. })
    }

    #[must_use]
    pub const fn is_resolved(&self) -> bool {
        matches!(
            self,
            Self::Acknowledged { .. } | Self::Expired { .. } | Self::Cancelled { .. }
        )
    }

    /// Return the preserved idempotency key when retrying the exact same value.
    #[must_use]
    pub fn retry_idempotency_key_for(&self, value: &str) -> Option<&str> {
        match self {
            Self::RetryableFailure {
                attempted_value,
                idempotency_key,
                ..
            } if attempted_value == value => Some(idempotency_key.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn failure_count(&self) -> u32 {
        match self {
            Self::RetryableFailure { attempt_count, .. } => *attempt_count,
            _ => 0,
        }
    }
}

/// One choice an owner decision request offers.
///
/// The owner answers a choice by `option_id` (its ACP `optionId`); `name` is what the user
/// reads and `kind` is the owner's classification (for example `allow_once`, `reject_once`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionOption {
    pub option_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl DecisionOption {
    /// A choice whose display name is its id, for sources that offer no separate label.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            option_id: name.clone(),
            name,
            kind: None,
        }
    }
}

/// Typed message parts supporting both T3-derived workflows and forward-compatible Theorem parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessagePart {
    Text {
        part_id: PartId,
        text: String,
    },
    Reasoning {
        part_id: PartId,
        summary: String,
        text: String,
    },
    ToolActivity {
        part_id: PartId,
        tool_name: String,
        status: String,
        detail: String,
    },
    CommandActivity {
        part_id: PartId,
        command: String,
        exit_code: Option<i32>,
        output_preview: String,
    },
    FileActivity {
        part_id: PartId,
        repository_id: Option<RepositoryId>,
        path: String,
        summary: String,
    },
    Plan {
        part_id: PartId,
        title: String,
        steps: Vec<String>,
    },
    Question {
        part_id: PartId,
        request_id: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
        prompt: String,
        options: Vec<DecisionOption>,
        answered: Option<String>,
        #[serde(default)]
        delivery: RequestDeliveryState,
    },
    Approval {
        part_id: PartId,
        request_id: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
        action_summary: String,
        status: String,
        #[serde(default)]
        delivery: RequestDeliveryState,
    },
    SubagentActivity {
        part_id: PartId,
        agent_name: String,
        status: String,
        summary: String,
    },
    Attachment {
        part_id: PartId,
        name: String,
        mime_type: String,
        resource_ref: Option<ResourceRef>,
    },
    ErrorNotice {
        part_id: PartId,
        code: String,
        message: String,
        recoverable: bool,
    },
    /// Unrecognized rich part retained losslessly with original schema/payload/resource_ref.
    Unknown(UnknownRichPart),
}

impl MessagePart {
    /// Return plain text if this is a `Text` part.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    /// Return the preserved unknown rich part if unrecognized.
    pub fn as_unknown(&self) -> Option<&UnknownRichPart> {
        match self {
            Self::Unknown(part) => Some(part),
            _ => None,
        }
    }

    /// Fold a later owner part with the same `part_id` over this one.
    ///
    /// The owner replaces a part by `partId`, except that it persists a decision by
    /// extending the request's fields (`fold_decided_part`): what the decided part omits
    /// survives. A decided part omits a question's `options`, so an option question stays
    /// a question and its selected option id reads back as the option's name.
    #[must_use]
    pub fn fold(&self, later: MessagePart) -> MessagePart {
        let (
            Self::Question {
                run_id: asked_run,
                options,
                ..
            },
            Self::Approval {
                part_id,
                request_id,
                run_id,
                action_summary,
                delivery,
                ..
            },
        ) = (self, &later)
        else {
            return later;
        };
        let delivery = match delivery {
            RequestDeliveryState::Acknowledged {
                outcome,
                receipt_seq,
            } => RequestDeliveryState::Acknowledged {
                outcome: options
                    .iter()
                    .find(|option| option.option_id == *outcome)
                    .map_or_else(|| outcome.clone(), |option| option.name.clone()),
                receipt_seq: *receipt_seq,
            },
            other => other.clone(),
        };
        let answered = match &delivery {
            RequestDeliveryState::Acknowledged { outcome, .. } => Some(outcome.clone()),
            _ => None,
        };
        Self::Question {
            part_id: part_id.clone(),
            request_id: request_id.clone(),
            run_id: run_id.clone().or_else(|| asked_run.clone()),
            prompt: action_summary.clone(),
            options: options.clone(),
            answered,
            delivery,
        }
    }

    /// The request this part asks, with its delivery, for `Question` and `Approval` parts.
    fn request(&self) -> Option<(&RequestId, &RequestDeliveryState)> {
        match self {
            Self::Question {
                request_id,
                delivery,
                ..
            }
            | Self::Approval {
                request_id,
                delivery,
                ..
            } => Some((request_id, delivery)),
            _ => None,
        }
    }

    /// Mark this request as decided by its owner.
    ///
    /// The outcome reads as the selected option's name when the request offered options,
    /// else as approved or denied. Parts that ask nothing are unchanged.
    pub fn acknowledge(
        &mut self,
        approved: bool,
        selected_option_id: Option<&str>,
        receipt_seq: Option<u64>,
    ) {
        let verdict = if approved { "approved" } else { "denied" };
        match self {
            Self::Question {
                options,
                answered,
                delivery,
                ..
            } => {
                let outcome = selected_option_id.map_or_else(
                    || verdict.to_string(),
                    |id| {
                        options
                            .iter()
                            .find(|option| option.option_id == id)
                            .map_or(id, |option| option.name.as_str())
                            .to_string()
                    },
                );
                *answered = Some(outcome.clone());
                *delivery = RequestDeliveryState::Acknowledged {
                    outcome,
                    receipt_seq,
                };
            }
            Self::Approval {
                status, delivery, ..
            } => {
                *status = "complete".into();
                *delivery = RequestDeliveryState::Acknowledged {
                    outcome: selected_option_id.unwrap_or(verdict).to_string(),
                    receipt_seq,
                };
            }
            _ => {}
        }
    }

    /// The request id this part asks, for `Question` and `Approval` parts.
    #[must_use]
    pub fn request_id(&self) -> Option<&RequestId> {
        self.request().map(|(request_id, _)| request_id)
    }

    /// This request's delivery, for `Question` and `Approval` parts.
    pub fn delivery_mut(&mut self) -> Option<&mut RequestDeliveryState> {
        match self {
            Self::Question { delivery, .. } | Self::Approval { delivery, .. } => Some(delivery),
            _ => None,
        }
    }

    /// Note the owner sequence that recorded this request's decision.
    pub fn record_receipt(&mut self, seq: u64) {
        if let Some(RequestDeliveryState::Acknowledged { receipt_seq, .. }) = self.delivery_mut() {
            *receipt_seq = Some(seq);
        }
    }

    /// Keep a decision the user has in flight when the owner re-sends the same request
    /// still undecided, so a live update cannot re-open a choice being submitted or retried.
    #[must_use]
    pub fn keep_local_delivery(mut self, previous: &MessagePart) -> MessagePart {
        let Some((previous_request, local)) = previous.request() else {
            return self;
        };
        if !matches!(
            local,
            RequestDeliveryState::Submitting { .. } | RequestDeliveryState::RetryableFailure { .. }
        ) {
            return self;
        }
        if self.request_id() == Some(previous_request)
            && let Some(delivery) = self.delivery_mut()
            && matches!(delivery, RequestDeliveryState::Pending)
        {
            *delivery = local.clone();
        }
        self
    }

    /// Keep the sequence of the owner event that recorded this decision. The owner's stored
    /// part repeats the decision but not that sequence, so a refresh would otherwise lose
    /// it. Only the same request with the same outcome inherits it.
    pub fn keep_receipt(&mut self, previous: &MessagePart) {
        let Some((
            request,
            RequestDeliveryState::Acknowledged {
                outcome: seen,
                receipt_seq: Some(seq),
            },
        )) = previous.request()
        else {
            return;
        };
        if self.request_id() != Some(request) {
            return;
        }
        if let Some(RequestDeliveryState::Acknowledged {
            outcome,
            receipt_seq: receipt @ None,
        }) = self.delivery_mut()
            && outcome == seen
        {
            *receipt = Some(*seq);
        }
    }

    /// Return the effective delivery state for interactive `Question` / `Approval` parts,
    /// upgrading legacy pre-Pass-4 answered/decided JSON payloads cleanly.
    pub fn effective_delivery(&self) -> Option<RequestDeliveryState> {
        match self {
            Self::Question {
                answered, delivery, ..
            } => {
                if matches!(delivery, RequestDeliveryState::Pending)
                    && let Some(ans) = answered
                {
                    return Some(RequestDeliveryState::Acknowledged {
                        outcome: ans.clone(),
                        receipt_seq: None,
                    });
                }
                Some(delivery.clone())
            }
            Self::Approval {
                status, delivery, ..
            } => {
                if matches!(delivery, RequestDeliveryState::Pending)
                    && matches!(status.as_str(), "approved" | "denied" | "allowed")
                {
                    return Some(RequestDeliveryState::Acknowledged {
                        outcome: status.clone(),
                        receipt_seq: None,
                    });
                }
                Some(delivery.clone())
            }
            _ => None,
        }
    }
}

/// Canonical message inside a thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ThreadMessage {
    pub message_id: MessageId,
    pub role: MessageRole,
    pub run_id: Option<RunId>,
    pub attempt_id: Option<AttemptId>,
    pub created_at_unix_ms: i64,
    pub parts: Vec<MessagePart>,
}

/// The id of the message that shows a run in flight.
fn in_flight_id(run_id: &RunId) -> MessageId {
    MessageId::new(format!("stream-{}", run_id.as_str()))
}

impl ThreadMessage {
    /// The assistant message a run shows before its owner persists it: the streamed
    /// text, then the run's live parts.
    ///
    /// `shown` is the in-flight message already on screen; a choice the user is
    /// submitting there survives the owner re-sending its request undecided.
    #[must_use]
    pub fn in_flight(
        run_id: &RunId,
        assistant_text: &str,
        live_parts: Vec<MessagePart>,
        shown: Option<&ThreadMessage>,
    ) -> Option<Self> {
        let mut parts = Vec::with_capacity(live_parts.len() + 1);
        if !assistant_text.is_empty() {
            parts.push(MessagePart::Text {
                part_id: PartId::new("stream-text"),
                text: assistant_text.to_string(),
            });
        }
        parts.extend(live_parts.into_iter().map(|part| {
            let previous = shown.and_then(|message| {
                message.parts.iter().find(|earlier| {
                    earlier.request_id().is_some() && earlier.request_id() == part.request_id()
                })
            });
            match previous {
                Some(previous) => part.keep_local_delivery(previous),
                None => part,
            }
        }));
        if parts.is_empty() {
            return None;
        }
        Some(Self::new(
            in_flight_id(run_id),
            MessageRole::Assistant,
            Some(run_id.clone()),
            None,
            0,
            parts,
        ))
    }

    /// Construct a canonical thread message.
    pub fn new(
        message_id: MessageId,
        role: MessageRole,
        run_id: Option<RunId>,
        attempt_id: Option<AttemptId>,
        created_at_unix_ms: i64,
        parts: Vec<MessagePart>,
    ) -> Self {
        Self {
            message_id,
            role,
            run_id,
            attempt_id,
            created_at_unix_ms,
            parts,
        }
    }

    /// Concatenate known text parts in order without discarding unknown parts.
    pub fn known_text(&self) -> String {
        self.parts
            .iter()
            .filter_map(MessagePart::as_text)
            .collect::<Vec<_>>()
            .join("")
    }

    /// Collect all preserved unknown rich parts in original order.
    pub fn unknown_parts(&self) -> Vec<&UnknownRichPart> {
        self.parts
            .iter()
            .filter_map(MessagePart::as_unknown)
            .collect()
    }
}

/// One repository root belonging to a multi-repository project (`PTD-017`, `PTD-AT-14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryRoot {
    pub repository_id: RepositoryId,
    pub label: String,
    pub path: PathBuf,
    pub is_primary: bool,
}

/// Project workspace grouping one or more real Git repositories (`PTD-017`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub project_id: ProjectId,
    pub environment_id: EnvironmentId,
    pub title: String,
    pub repositories: Vec<RepositoryRoot>,
}

/// Lifecycle state of a thread distinct from live run execution (`P3-04 #7`).
///
/// - `Active`: visible in the main project tree and ready for sends.
/// - `Settled`: completed/folded work that remains searchable and can be reactivated.
/// - `Archived`: hidden from active shelves and blocks new sends until explicitly restored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadLifecycleState {
    #[default]
    Active,
    Settled,
    Archived,
}

/// One in-thread text match returned by [`ThreadRecord::find_matches`] (`P3-04`, `P3-AT-10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadFindMatch {
    pub message_ix: usize,
    pub part_ix: usize,
    pub excerpt: String,
}

/// Strip Theorem's `"chat-command:"` event idempotency prefix so client command keys and
/// projected owner event keys reconcile to one canonical client command identity.
#[must_use]
pub fn normalize_steering_command_key(raw: &str) -> &str {
    raw.strip_prefix("chat-command:").unwrap_or(raw)
}

/// Truthful multi-stage delivery lifecycle for steering an active agent run (`GWB-MM-T03`).
///
/// Strictly distinguishes all four post-send outcomes so sending or receiving prose is never
/// misrepresented as an achieved effect:
/// 1. `AcceptedQueued` — owner recorded the instruction (`CHAT.MESSAGE.INBOUND` / `user_input:queued`).
/// 2. `Applied` — running turn consumed it at a checkpoint (`CHAT.MESSAGE.DELIVERED` / `user_input:delivered`).
/// 3. `OutputAfterApplied` — new output arrived after `delivered_seq` (sliced strictly from the
///    post-application output offset, never pre-steering prose, and not claiming the effect succeeded).
/// 4. `EffectVerified` — an explicitly correlated owner effect/artifact confirmed the change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum SteeringStage {
    /// Submitted from client; awaiting owner acceptance receipt.
    PendingDelivery,
    /// Transport error, timeout, or `5xx` dropped response left delivery uncertain.
    /// Retrying the same text reuses the exact immutable `idempotency_key` so an already-admitted
    /// command is deduplicated at the owner instead of queued twice.
    DeliveryUncertain { error: String, attempt_count: u32 },
    /// Accepted by owner (`CHAT.MESSAGE.INBOUND`) and queued for the run's next checkpoint.
    AcceptedQueued {
        message_id: String,
        accepted_seq: u64,
    },
    /// Consumed by the running turn at its checkpoint (`CHAT.MESSAGE.DELIVERED`).
    Applied {
        message_id: String,
        delivered_seq: u64,
    },
    /// New assistant output arrived after `delivered_seq` (does not by itself claim effect success).
    OutputAfterApplied {
        message_id: String,
        delivered_seq: u64,
        output_seq: u64,
        post_delivery_preview: String,
    },
    /// Explicitly correlated owner artifact or verified effect attributed to `message_id`.
    EffectVerified {
        message_id: String,
        delivered_seq: u64,
        effect_seq: u64,
        correlation_ref: String,
        effect_summary: String,
    },
    /// Definitively rejected by the owner (`4xx`); user draft and target remain intact for recovery.
    Rejected { code: String, detail: String },
    /// Accepted by owner, but the run ended before reaching a checkpoint that read it.
    UndeliveredOnRunEnd { message_id: String },
}

impl SteeringStage {
    pub const fn badge_label(&self) -> &'static str {
        match self {
            Self::PendingDelivery => "Sending…",
            Self::DeliveryUncertain { .. } => "Delivery uncertain — retry safely",
            Self::AcceptedQueued { .. } => "Queued for next checkpoint",
            Self::Applied { .. } => "Applied to run",
            Self::OutputAfterApplied { .. } => "New output after instruction",
            Self::EffectVerified { .. } => "Verified effect in result",
            Self::Rejected { .. } => "Rejected by owner",
            Self::UndeliveredOnRunEnd { .. } => "Not read before run ended",
        }
    }

    #[must_use]
    pub fn message_id(&self) -> Option<&str> {
        match self {
            Self::AcceptedQueued { message_id, .. }
            | Self::Applied { message_id, .. }
            | Self::OutputAfterApplied { message_id, .. }
            | Self::EffectVerified { message_id, .. }
            | Self::UndeliveredOnRunEnd { message_id } => Some(message_id.as_str()),
            Self::PendingDelivery | Self::DeliveryUncertain { .. } | Self::Rejected { .. } => None,
        }
    }

    #[must_use]
    pub const fn stage_rank(&self) -> u8 {
        match self {
            Self::PendingDelivery => 1,
            Self::DeliveryUncertain { .. } | Self::Rejected { .. } => 2,
            Self::AcceptedQueued { .. } => 3,
            Self::UndeliveredOnRunEnd { .. } => 4,
            Self::Applied { .. } => 5,
            Self::OutputAfterApplied { .. } => 6,
            Self::EffectVerified { .. } => 7,
        }
    }

    #[must_use]
    pub const fn is_owner_confirmed(&self) -> bool {
        self.stage_rank() >= 3
    }
}

/// One tracked steering instruction bound to a specific named run (`GWB-MM-T03`).
///
/// `idempotency_key` holds the immutable normalized client command identity (`k`), while
/// `owner_event_key` (`chat-command:k`) and `owner_message_id` (`chatmsg_...`) are stored in
/// separate fields so HTTP receipts and SSE events reconcile into one record regardless of arrival order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSteeringRecord {
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_event_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_message_id: Option<String>,
    pub target_run_id: RunId,
    pub text: String,
    pub timing_label: String,
    #[serde(default)]
    pub applied_output_offset: usize,
    pub stage: SteeringStage,
}

/// Whether `records` currently has an in-flight `PendingDelivery` steering submission for `run_id`.
#[must_use]
pub fn has_in_flight_steering(records: &[RunSteeringRecord], run_id: &RunId) -> bool {
    records
        .iter()
        .any(|r| &r.target_run_id == run_id && matches!(r.stage, SteeringStage::PendingDelivery))
}

/// Return the preserved client `idempotency_key` when retrying the exact same steering text
/// after an uncertain transport/`5xx` delivery on `run_id`.
#[must_use]
pub fn retry_steering_idempotency_key(
    records: &[RunSteeringRecord],
    run_id: &RunId,
    text: &str,
) -> Option<String> {
    let trimmed = text.trim();
    records
        .iter()
        .rev()
        .find(|r| &r.target_run_id == run_id)
        .and_then(|r| match &r.stage {
            SteeringStage::DeliveryUncertain { .. } if r.text.trim() == trimmed => {
                Some(r.idempotency_key.clone())
            }
            _ => None,
        })
}

/// Stage or resume a client steering submission under immutable `client_key`.
pub fn begin_steering_submission(
    records: &mut Vec<RunSteeringRecord>,
    client_key: &str,
    run_id: RunId,
    text: String,
) {
    let norm = normalize_steering_command_key(client_key).to_string();
    if let Some(existing) = records
        .iter_mut()
        .find(|r| r.idempotency_key == norm && r.target_run_id == run_id)
    {
        if !existing.stage.is_owner_confirmed() {
            existing.text = text;
            existing.stage = SteeringStage::PendingDelivery;
        }
        return;
    }
    records.push(RunSteeringRecord {
        idempotency_key: norm,
        owner_event_key: None,
        owner_message_id: None,
        target_run_id: run_id,
        text,
        timing_label: "Apply to this run at its next checkpoint".to_string(),
        applied_output_offset: 0,
        stage: SteeringStage::PendingDelivery,
    });
}

/// Reconcile an HTTP `RunMessageReceipt` into `records` without duplicating an already-projected
/// SSE event or regressing a more advanced stage (`Applied`, `OutputAfterApplied`, `EffectVerified`).
pub fn reconcile_steering_http_receipt(
    records: &mut Vec<RunSteeringRecord>,
    client_key: &str,
    run_id: &RunId,
    message_id: &str,
    owner_event_key: Option<String>,
    accepted_seq: u64,
    text: &str,
) {
    let norm = normalize_steering_command_key(client_key);
    let event_norm = owner_event_key
        .as_deref()
        .map(normalize_steering_command_key);

    if let Some(existing) = records.iter_mut().find(|r| {
        &r.target_run_id == run_id
            && (r.idempotency_key == norm
                || event_norm.is_some_and(|ek| r.idempotency_key == ek)
                || (!message_id.is_empty()
                    && (r.owner_message_id.as_deref() == Some(message_id)
                        || r.stage.message_id() == Some(message_id))))
    }) {
        if !message_id.is_empty() {
            existing.owner_message_id = Some(message_id.to_string());
        }
        if owner_event_key.is_some() {
            existing.owner_event_key = owner_event_key;
        }
        if !existing.stage.is_owner_confirmed() {
            existing.stage = SteeringStage::AcceptedQueued {
                message_id: message_id.to_string(),
                accepted_seq,
            };
        } else if let SteeringStage::AcceptedQueued {
            accepted_seq: ref mut seq_slot,
            ..
        } = existing.stage
            && *seq_slot == 0
            && accepted_seq > 0
        {
            *seq_slot = accepted_seq;
        }
        return;
    }

    records.push(RunSteeringRecord {
        idempotency_key: norm.to_string(),
        owner_event_key,
        owner_message_id: (!message_id.is_empty()).then(|| message_id.to_string()),
        target_run_id: run_id.clone(),
        text: text.to_string(),
        timing_label: "Apply to this run at its next checkpoint".to_string(),
        applied_output_offset: 0,
        stage: SteeringStage::AcceptedQueued {
            message_id: message_id.to_string(),
            accepted_seq,
        },
    });
}

/// Record a failed or uncertain steering HTTP response without clobbering an SSE-confirmed stage.
pub fn reconcile_steering_failure(
    records: &mut [RunSteeringRecord],
    client_key: &str,
    run_id: &RunId,
    is_uncertain_delivery: bool,
    code: String,
    detail: String,
) -> bool {
    let norm = normalize_steering_command_key(client_key);
    let Some(existing) = records
        .iter_mut()
        .find(|r| &r.target_run_id == run_id && r.idempotency_key == norm)
    else {
        return false;
    };
    if existing.stage.is_owner_confirmed() {
        // SSE already proved the owner accepted (or applied) this exact command!
        return true;
    }
    if is_uncertain_delivery {
        let prev_attempts = match &existing.stage {
            SteeringStage::DeliveryUncertain { attempt_count, .. } => *attempt_count,
            _ => 0,
        };
        existing.stage = SteeringStage::DeliveryUncertain {
            error: format!("{code}: {detail}"),
            attempt_count: prev_attempts.saturating_add(1),
        };
    } else {
        existing.stage = SteeringStage::Rejected { code, detail };
    }
    false
}

/// Reconcile owner-projected SSE steering records into a thread's `steering_records`
/// while preserving immutable `idempotency_key`s and monotonically advancing stages.
pub fn reconcile_owner_steering_projection(
    existing: &mut Vec<RunSteeringRecord>,
    projected: &[RunSteeringRecord],
) {
    for owner_rec in projected {
        let owner_norm = normalize_steering_command_key(&owner_rec.idempotency_key);
        let owner_msg_id = owner_rec
            .owner_message_id
            .as_deref()
            .or_else(|| owner_rec.stage.message_id());

        if let Some(slot) = existing.iter_mut().find(|r| {
            r.target_run_id == owner_rec.target_run_id
                && (r.idempotency_key == owner_norm
                    || owner_rec
                        .owner_event_key
                        .as_deref()
                        .map(normalize_steering_command_key)
                        .is_some_and(|ek| r.idempotency_key == ek)
                    || owner_msg_id.is_some_and(|mid| {
                        r.owner_message_id.as_deref() == Some(mid)
                            || r.stage.message_id() == Some(mid)
                    }))
        }) {
            if owner_rec.owner_event_key.is_some() {
                slot.owner_event_key = owner_rec.owner_event_key.clone();
            }
            if owner_msg_id.is_some() {
                slot.owner_message_id = owner_msg_id.map(ToString::to_string);
            }
            if owner_rec.applied_output_offset > 0 {
                slot.applied_output_offset = owner_rec.applied_output_offset;
            }
            if owner_rec.stage.stage_rank() >= slot.stage.stage_rank() {
                slot.stage = owner_rec.stage.clone();
            }
        } else {
            existing.push(owner_rec.clone());
        }
    }
}

/// Summary and live state of a conversation thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ThreadRecord {
    pub key: ScopedThreadKey,
    pub project_id: ProjectId,
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    #[serde(default)]
    pub lifecycle: ThreadLifecycleState,
    #[serde(default)]
    pub permission_mode: ExecutionPermissionMode,
    pub unread: bool,
    pub revision: Revision,
    pub run_phase: RunPhase,
    pub active_run_id: Option<RunId>,
    pub selected_account_id: Option<AccountId>,
    pub selected_provider_driver: Option<ProviderDriverId>,
    pub selected_model_id: Option<ModelId>,
    /// The owner branch new turns extend (`ChatThread.selectedBranchId`), once known.
    #[serde(default)]
    pub selected_branch_id: Option<String>,
    pub applied_cursor: SequenceCursor,
    pub messages: Vec<ThreadMessage>,
    /// Tracked mid-run steering instructions and their truthful delivery/application stages.
    #[serde(default)]
    pub steering_records: Vec<RunSteeringRecord>,
}

impl ThreadRecord {
    /// Create an empty thread record in an environment and project.
    pub fn new(
        environment_id: EnvironmentId,
        project_id: ProjectId,
        thread_id: ThreadId,
        title: impl Into<String>,
    ) -> Self {
        Self {
            key: ScopedThreadKey::new(environment_id, thread_id),
            project_id,
            title: title.into(),
            pinned: false,
            archived: false,
            lifecycle: ThreadLifecycleState::Active,
            permission_mode: ExecutionPermissionMode::Supervised,
            unread: false,
            revision: Revision(0),
            run_phase: RunPhase::Idle,
            active_run_id: None,
            selected_account_id: None,
            selected_provider_driver: None,
            selected_model_id: None,
            selected_branch_id: None,
            applied_cursor: SequenceCursor(0),
            messages: Vec::new(),
            steering_records: Vec::new(),
        }
    }

    /// The message showing `run_id` in flight, when one is on screen.
    fn in_flight_message(&self, run_id: &RunId) -> Option<&ThreadMessage> {
        let id = in_flight_id(run_id);
        self.messages
            .iter()
            .find(|message| message.message_id == id)
    }

    /// Show `run_id` in flight as its projector now stands (see [`ThreadMessage::in_flight`]).
    pub fn show_in_flight(
        &mut self,
        run_id: &RunId,
        assistant_text: &str,
        live_parts: Vec<MessagePart>,
    ) {
        let id = in_flight_id(run_id);
        let at = self
            .messages
            .iter()
            .position(|message| message.message_id == id);
        let shown = at.map(|index| &self.messages[index]);
        match (
            at,
            ThreadMessage::in_flight(run_id, assistant_text, live_parts, shown),
        ) {
            (Some(index), Some(message)) => self.messages[index] = message,
            (None, Some(message)) => self.messages.push(message),
            (Some(index), None) => {
                self.messages.remove(index);
            }
            (None, None) => {}
        }
    }

    /// Whether this thread accepts new user sends (archived threads must be restored first).
    #[must_use]
    pub const fn accepts_new_sends(&self) -> bool {
        !self.archived && !matches!(self.lifecycle, ThreadLifecycleState::Archived)
    }

    /// Return all preserved unknown parts across this thread's messages.
    pub fn all_unknown_parts(&self) -> Vec<UnknownRichPart> {
        self.messages
            .iter()
            .flat_map(|msg| msg.unknown_parts().into_iter().cloned())
            .collect()
    }

    /// Return all known text concatenated across messages.
    pub fn combined_known_text(&self) -> String {
        self.messages
            .iter()
            .map(ThreadMessage::known_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Search inside all messages (including off-viewport / older messages) with
    /// case- and basic-accent-tolerant matching (`P3-AT-10`).
    pub fn find_matches(&self, query: &str) -> Vec<ThreadFindMatch> {
        let needle = fold_search_text(query);
        if needle.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for (message_ix, msg) in self.messages.iter().enumerate() {
            for (part_ix, part) in msg.parts.iter().enumerate() {
                let text = match part {
                    MessagePart::Text { text, .. } => text.as_str(),
                    MessagePart::Reasoning { text, .. } => text.as_str(),
                    MessagePart::ToolActivity { detail, .. } => detail.as_str(),
                    MessagePart::CommandActivity { output_preview, .. } => output_preview.as_str(),
                    MessagePart::FileActivity { path, .. } => path.as_str(),
                    MessagePart::Question { prompt, .. } => prompt.as_str(),
                    MessagePart::Approval { action_summary, .. } => action_summary.as_str(),
                    _ => "",
                };
                if !text.is_empty() && fold_search_text(text).contains(&needle) {
                    let excerpt = text.chars().take(120).collect::<String>();
                    matches.push(ThreadFindMatch {
                        message_ix,
                        part_ix,
                        excerpt,
                    });
                }
            }
        }
        matches
    }
}

/// Case- and common-diacritic-folding helper so accented history searches work reliably (`P3-AT-10`).
pub fn fold_search_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.trim().chars().flat_map(char::to_lowercase) {
        let mapped = match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// One ordered event delivered on a run stream (`PTD-010`, `PTD-AT-07`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamChunkEvent {
    /// 1-based monotonic stream sequence number owned by the server.
    pub sequence: u64,
    pub run_id: RunId,
    pub kind: StreamEventKind,
}

/// Semantic payload of a run stream event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEventKind {
    AssistantDelta {
        text: String,
    },
    /// A rich owner part (tool activity, decision request, decision outcome, artifact)
    /// created or replaced live; later events for the same `part_id` replace it.
    PartUpserted {
        part_id: PartId,
        part: Box<MessagePart>,
    },
    /// Owner accepted a mid-run steering message (`CHAT.MESSAGE.INBOUND` or `user_input:queued`) for the next checkpoint.
    SteeringAccepted {
        message_id: String,
        text: String,
        idempotency_key: Option<String>,
    },
    /// Running turn consumed a previously accepted steering message (`CHAT.MESSAGE.DELIVERED` or `user_input:delivered`).
    SteeringApplied {
        message_id: String,
    },
    /// Owner recorded an explicit artifact or verified effect correlated to `message_id`.
    SteeringEffectVerified {
        message_id: String,
        correlation_ref: String,
        effect_summary: String,
    },
    /// Owner settled a queued input as `not_delivered` before the run ended.
    SteeringUndelivered {
        message_id: String,
        reason: Option<String>,
    },
    /// A sequenced owner event with nothing to render. It still occupies its
    /// sequence number, so the contiguous cursor must advance past it.
    Sequenced,
    PhaseChanged {
        phase: RunPhase,
    },
    Completed,
    Failed {
        message: String,
    },
    Cancelled,
}

/// Ordered, idempotent stream reassembler that advances `applied_cursor` ONLY in
/// lockstep with contiguous applied data (`PTD-010`, `PTD-AT-07`).
///
/// Duplicates and already-applied sequences are ignored; out-of-order future events
/// are buffered until missing preceding sequences arrive (via replay/reconnect).
#[derive(Debug, Clone, Default)]
pub struct StreamProjector {
    expected_run_id: Option<RunId>,
    applied_cursor: SequenceCursor,
    buffered: BTreeMap<u64, StreamChunkEvent>,
    seen_sequences: BTreeSet<u64>,
    assistant_text: String,
    live_parts: Vec<(PartId, MessagePart)>,
    steering_records: Vec<RunSteeringRecord>,
    phase: RunPhase,
    generation: u64,
}

impl StreamProjector {
    /// Create a fresh projector bound to a run and generation fence.
    pub fn for_run(run_id: RunId, generation: u64) -> Self {
        Self {
            expected_run_id: Some(run_id),
            applied_cursor: SequenceCursor(0),
            buffered: BTreeMap::new(),
            seen_sequences: BTreeSet::new(),
            assistant_text: String::new(),
            live_parts: Vec::new(),
            steering_records: Vec::new(),
            phase: RunPhase::Accepted,
            generation,
        }
    }

    /// Return the highest contiguously applied sequence cursor.
    #[must_use]
    pub fn applied_cursor(&self) -> SequenceCursor {
        self.applied_cursor
    }

    /// Return the next sequence needed to resume cleanly (`after_seq = applied_cursor`).
    #[must_use]
    pub fn resume_after_seq(&self) -> u64 {
        self.applied_cursor.value()
    }

    /// Return the generation fence of this observer.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Return assembled assistant text applied contiguously so far.
    pub fn assistant_text(&self) -> &str {
        &self.assistant_text
    }

    /// Rich parts received live, in first-arrival order, each at its latest state.
    pub fn live_parts(&self) -> Vec<MessagePart> {
        self.live_parts
            .iter()
            .map(|(_, part)| part.clone())
            .collect()
    }

    /// Tracked steering instructions projected from owner events on this run.
    pub fn steering_records(&self) -> &[RunSteeringRecord] {
        &self.steering_records
    }

    /// Return current run phase.
    #[must_use]
    pub fn phase(&self) -> RunPhase {
        self.phase
    }

    /// Whether there are buffered out-of-order events waiting on a missing earlier sequence.
    #[must_use]
    pub fn has_gap(&self) -> bool {
        !self.buffered.is_empty()
    }

    /// Ingest a stream event tagged with its observer `generation`.
    ///
    /// Stale generations, mismatched runs, and duplicate sequences are ignored cleanly.
    /// Returns the number of contiguous events applied in this call.
    pub fn ingest(&mut self, generation: u64, event: StreamChunkEvent) -> usize {
        if generation != self.generation {
            return 0;
        }
        if let Some(expected) = &self.expected_run_id
            && &event.run_id != expected
        {
            return 0;
        }
        if event.sequence == 0 || event.sequence <= self.applied_cursor.value() {
            return 0;
        }
        if !self.seen_sequences.insert(event.sequence) {
            return 0;
        }
        self.buffered.insert(event.sequence, event);
        self.drain_contiguous()
    }

    fn drain_contiguous(&mut self) -> usize {
        let mut applied = 0;
        loop {
            let next_seq = self.applied_cursor.value().saturating_add(1);
            let Some(event) = self.buffered.remove(&next_seq) else {
                break;
            };
            match event.kind {
                StreamEventKind::AssistantDelta { text } => {
                    self.phase = RunPhase::ProviderActive;
                    self.assistant_text.push_str(&text);
                    for rec in &mut self.steering_records {
                        let maybe_applied = match &rec.stage {
                            SteeringStage::Applied {
                                message_id,
                                delivered_seq,
                            }
                            | SteeringStage::OutputAfterApplied {
                                message_id,
                                delivered_seq,
                                ..
                            } if next_seq > *delivered_seq => {
                                Some((message_id.clone(), *delivered_seq))
                            }
                            _ => None,
                        };
                        if let Some((message_id, delivered_seq)) = maybe_applied {
                            let start = rec.applied_output_offset.min(self.assistant_text.len());
                            let post_slice = self.assistant_text[start..].trim_start();
                            if !post_slice.is_empty() {
                                let preview: String = post_slice.chars().take(160).collect();
                                rec.stage = SteeringStage::OutputAfterApplied {
                                    message_id,
                                    delivered_seq,
                                    output_seq: next_seq,
                                    post_delivery_preview: preview,
                                };
                            }
                        }
                    }
                }
                StreamEventKind::PartUpserted { part_id, part } => {
                    match self.live_parts.iter_mut().find(|(id, _)| *id == part_id) {
                        Some(slot) => slot.1 = slot.1.fold(*part),
                        None => self.live_parts.push((part_id, *part)),
                    }
                    self.phase = if self.awaits_user() {
                        RunPhase::WaitingForUser
                    } else {
                        RunPhase::ProviderActive
                    };
                }
                StreamEventKind::SteeringAccepted {
                    message_id,
                    text,
                    idempotency_key,
                } => {
                    let norm_key = idempotency_key
                        .as_deref()
                        .map(normalize_steering_command_key)
                        .unwrap_or(message_id.as_str())
                        .to_string();
                    let run_id = self
                        .expected_run_id
                        .clone()
                        .unwrap_or_else(|| event.run_id.clone());
                    let stage = SteeringStage::AcceptedQueued {
                        message_id: message_id.clone(),
                        accepted_seq: next_seq,
                    };
                    if let Some(existing) = self.steering_records.iter_mut().find(|r| {
                        r.idempotency_key == norm_key
                            || r.owner_message_id.as_deref() == Some(message_id.as_str())
                            || r.stage.message_id() == Some(message_id.as_str())
                    }) {
                        if idempotency_key.is_some() {
                            existing.owner_event_key = idempotency_key;
                        }
                        existing.owner_message_id = Some(message_id);
                        if !existing.stage.is_owner_confirmed() {
                            existing.stage = stage;
                        }
                    } else {
                        self.steering_records.push(RunSteeringRecord {
                            idempotency_key: norm_key,
                            owner_event_key: idempotency_key,
                            owner_message_id: Some(message_id),
                            target_run_id: run_id,
                            text,
                            timing_label: "Apply to this run at its next checkpoint".to_string(),
                            applied_output_offset: 0,
                            stage,
                        });
                    }
                }
                StreamEventKind::SteeringApplied { message_id } => {
                    let current_offset = self.assistant_text.len();
                    if let Some(existing) = self.steering_records.iter_mut().find(|r| {
                        r.owner_message_id.as_deref() == Some(message_id.as_str())
                            || r.stage.message_id() == Some(message_id.as_str())
                    }) && existing.stage.stage_rank() < 5
                    {
                        existing.owner_message_id = Some(message_id.clone());
                        existing.applied_output_offset = current_offset;
                        existing.stage = SteeringStage::Applied {
                            message_id,
                            delivered_seq: next_seq,
                        };
                    }
                }
                StreamEventKind::SteeringEffectVerified {
                    message_id,
                    correlation_ref,
                    effect_summary,
                } => {
                    if let Some(existing) = self.steering_records.iter_mut().find(|r| {
                        r.owner_message_id.as_deref() == Some(message_id.as_str())
                            || r.stage.message_id() == Some(message_id.as_str())
                    }) {
                        let delivered_seq = match &existing.stage {
                            SteeringStage::Applied { delivered_seq, .. }
                            | SteeringStage::OutputAfterApplied { delivered_seq, .. }
                            | SteeringStage::EffectVerified { delivered_seq, .. } => *delivered_seq,
                            _ => next_seq,
                        };
                        existing.owner_message_id = Some(message_id.clone());
                        existing.stage = SteeringStage::EffectVerified {
                            message_id,
                            delivered_seq,
                            effect_seq: next_seq,
                            correlation_ref,
                            effect_summary,
                        };
                    }
                }
                StreamEventKind::SteeringUndelivered { message_id, .. } => {
                    if let Some(existing) = self.steering_records.iter_mut().find(|r| {
                        r.owner_message_id.as_deref() == Some(message_id.as_str())
                            || r.stage.message_id() == Some(message_id.as_str())
                    }) && matches!(existing.stage, SteeringStage::AcceptedQueued { .. })
                    {
                        existing.stage = SteeringStage::UndeliveredOnRunEnd { message_id };
                    }
                }
                StreamEventKind::Sequenced => {}
                StreamEventKind::PhaseChanged { phase } => {
                    self.phase = phase;
                }
                StreamEventKind::Completed => {
                    self.phase = RunPhase::Completed;
                    self.mark_unapplied_steering_undelivered();
                }
                StreamEventKind::Failed { .. } => {
                    self.phase = RunPhase::Failed;
                    self.mark_unapplied_steering_undelivered();
                }
                StreamEventKind::Cancelled => {
                    self.phase = RunPhase::Cancelled;
                    self.mark_unapplied_steering_undelivered();
                }
            }
            self.applied_cursor = SequenceCursor(next_seq);
            applied += 1;
        }
        applied
    }

    fn awaits_user(&self) -> bool {
        self.live_parts.iter().any(|(_, part)| {
            part.effective_delivery()
                .is_some_and(|delivery| !delivery.is_resolved())
        })
    }

    fn mark_unapplied_steering_undelivered(&mut self) {
        for rec in &mut self.steering_records {
            if let SteeringStage::AcceptedQueued { message_id, .. } = &rec.stage {
                rec.stage = SteeringStage::UndeliveredOnRunEnd {
                    message_id: message_id.clone(),
                };
            }
        }
    }
}

/// Client projection of threads and projects enforcing partial-snapshot safety (`PTD-010`, `PTD-AT-06`).
///
/// Applying a bounded/partial shell snapshot NEVER deletes threads absent from that
/// snapshot; only explicit owner-confirmed deletion removes a thread.
#[derive(Debug, Clone, Default)]
pub struct ThreadCatalog {
    projects: BTreeMap<ProjectId, ProjectRecord>,
    threads: BTreeMap<ScopedThreadKey, ThreadRecord>,
    shell_visible_keys: BTreeSet<ScopedThreadKey>,
}

impl ThreadCatalog {
    /// Create an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Upsert a project record (retaining multi-repository roots).
    pub fn upsert_project(&mut self, project: ProjectRecord) {
        self.projects.insert(project.project_id.clone(), project);
    }

    /// Read all known projects.
    pub fn projects(&self) -> impl Iterator<Item = &ProjectRecord> {
        self.projects.values()
    }

    /// Read one project by ID.
    pub fn project(&self, project_id: &ProjectId) -> Option<&ProjectRecord> {
        self.projects.get(project_id)
    }

    /// Apply a potentially partial shell snapshot (`PTD-010`, `PTD-AT-06`).
    ///
    /// Threads omitted from `snapshot_threads` remain preserved in the catalog so
    /// search/open can still reach them and no false deletion occurs.
    pub fn apply_partial_snapshot(&mut self, snapshot_threads: Vec<ThreadRecord>) {
        self.shell_visible_keys.clear();
        for thread in snapshot_threads {
            self.shell_visible_keys.insert(thread.key.clone());
            self.replace_thread(thread);
        }
    }

    /// Upsert a single thread fetched via search, open, or create.
    pub fn upsert_thread(&mut self, thread: ThreadRecord) {
        self.shell_visible_keys.insert(thread.key.clone());
        self.replace_thread(thread);
    }

    /// Store a thread read from its owner. While the same run is still live, the run's
    /// in-flight message stays: the owner's thread view names the live run but carries
    /// none of its parts, which only the run's events deliver.
    fn replace_thread(&mut self, mut thread: ThreadRecord) {
        if let Some(previous) = self.threads.get(&thread.key) {
            if let Some(run_id) = &thread.active_run_id
                && previous.active_run_id.as_ref() == Some(run_id)
                && let Some(in_flight) = previous.in_flight_message(run_id)
                && thread.in_flight_message(run_id).is_none()
            {
                thread.messages.push(in_flight.clone());
            }
            let shown: Vec<&MessagePart> = previous
                .messages
                .iter()
                .flat_map(|message| &message.parts)
                .filter(|part| part.request_id().is_some())
                .collect();
            for part in thread.messages.iter_mut().flat_map(|m| m.parts.iter_mut()) {
                if let Some(previous_part) = shown
                    .iter()
                    .find(|shown| shown.request_id() == part.request_id())
                {
                    part.keep_receipt(previous_part);
                }
            }
        }
        self.threads.insert(thread.key.clone(), thread);
    }

    /// Remove a thread ONLY after an explicit owner deletion confirmation (`PTD-AT-06`).
    pub fn remove_deleted_thread(&mut self, key: &ScopedThreadKey) -> Option<ThreadRecord> {
        self.shell_visible_keys.remove(key);
        self.threads.remove(key)
    }

    /// Archive or unarchive a thread without stopping active work or deleting it (`PTD-017`, `P3-04 #7`).
    pub fn set_archived(&mut self, key: &ScopedThreadKey, archived: bool) -> bool {
        if let Some(thread) = self.threads.get_mut(key) {
            thread.archived = archived;
            thread.lifecycle = if archived {
                ThreadLifecycleState::Archived
            } else {
                ThreadLifecycleState::Active
            };
            true
        } else {
            false
        }
    }

    /// Settle or reactivate a thread distinct from archiving (`P3-04 #7`).
    /// Settled history stays searchable; reactivating brings it back to Active.
    pub fn set_settled(&mut self, key: &ScopedThreadKey, settled: bool) -> bool {
        if let Some(thread) = self.threads.get_mut(key) {
            if thread.archived {
                return false;
            }
            thread.lifecycle = if settled {
                ThreadLifecycleState::Settled
            } else {
                ThreadLifecycleState::Active
            };
            true
        } else {
            false
        }
    }

    /// Rename a thread in place while preserving its stable [`ScopedThreadKey`].
    pub fn rename_thread(&mut self, key: &ScopedThreadKey, title: impl Into<String>) -> bool {
        let title = title.into();
        if title.trim().is_empty() {
            return false;
        }
        if let Some(thread) = self.threads.get_mut(key) {
            thread.title = title;
            true
        } else {
            false
        }
    }

    /// Pin or unpin a thread.
    pub fn set_pinned(&mut self, key: &ScopedThreadKey, pinned: bool) -> bool {
        if let Some(thread) = self.threads.get_mut(key) {
            thread.pinned = pinned;
            true
        } else {
            false
        }
    }

    /// Update a project's display title without changing its stable [`ProjectId`].
    pub fn rename_project(&mut self, project_id: &ProjectId, title: impl Into<String>) -> bool {
        let title = title.into();
        if title.trim().is_empty() {
            return false;
        }
        if let Some(project) = self.projects.get_mut(project_id) {
            project.title = title;
            true
        } else {
            false
        }
    }

    /// Read one thread by scoped key.
    pub fn thread(&self, key: &ScopedThreadKey) -> Option<&ThreadRecord> {
        self.threads.get(key)
    }

    /// Mutably access one thread by scoped key.
    pub fn thread_mut(&mut self, key: &ScopedThreadKey) -> Option<&mut ThreadRecord> {
        self.threads.get_mut(key)
    }

    /// Return threads currently listed in the sidebar shell snapshot.
    pub fn shell_threads(&self) -> Vec<&ThreadRecord> {
        self.threads
            .values()
            .filter(|t| self.shell_visible_keys.contains(&t.key) && !t.archived)
            .collect()
    }

    /// Search across all known threads (including settled/omitted history AND message content,
    /// with case- and diacritic-tolerant matching, `P3-04 #4`, `P3-AT-10`).
    pub fn search_threads(&self, query: &str) -> Vec<&ThreadRecord> {
        let needle = fold_search_text(query);
        self.threads
            .values()
            .filter(|t| {
                needle.is_empty()
                    || fold_search_text(&t.title).contains(&needle)
                    || fold_search_text(t.key.thread_id.as_str()).contains(&needle)
                    || !t.find_matches(query).is_empty()
            })
            .collect()
    }

    /// Return all known threads.
    pub fn all_threads(&self) -> impl Iterator<Item = &ThreadRecord> {
        self.threads.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decision_part(request: &str, status: &str, delivery: RequestDeliveryState) -> MessagePart {
        MessagePart::Approval {
            part_id: PartId::new(request),
            request_id: RequestId::new(request),
            run_id: Some(RunId::new("run-live")),
            action_summary: "Allow shell to continue?".into(),
            status: status.into(),
            delivery,
        }
    }

    fn decision_part_with_summary(
        request: &str,
        summary: &str,
        delivery: RequestDeliveryState,
    ) -> MessagePart {
        MessagePart::Approval {
            part_id: PartId::new(request),
            request_id: RequestId::new(request),
            run_id: Some(RunId::new("run-live")),
            action_summary: summary.into(),
            status: "complete".into(),
            delivery,
        }
    }

    fn live(seq: u64, kind: StreamEventKind) -> StreamChunkEvent {
        StreamChunkEvent {
            sequence: seq,
            run_id: RunId::new("run-live"),
            kind,
        }
    }

    #[test]
    fn invisible_sequenced_events_advance_the_cursor_between_visible_ones() {
        let mut proj = StreamProjector::for_run(RunId::new("run-live"), 1);
        proj.ingest(
            1,
            live(1, StreamEventKind::AssistantDelta { text: "a".into() }),
        );
        proj.ingest(1, live(2, StreamEventKind::Sequenced));
        proj.ingest(
            1,
            live(3, StreamEventKind::AssistantDelta { text: "b".into() }),
        );
        assert_eq!(proj.assistant_text(), "ab");
        assert_eq!(proj.applied_cursor(), SequenceCursor(3));
        assert!(!proj.has_gap());
    }

    #[test]
    fn live_decision_parts_upsert_by_part_id_and_drive_waiting_phase() {
        let mut proj = StreamProjector::for_run(RunId::new("run-live"), 1);
        proj.ingest(
            1,
            live(
                1,
                StreamEventKind::PartUpserted {
                    part_id: PartId::new("ap-1"),
                    part: Box::new(decision_part(
                        "ap-1",
                        "requires_action",
                        RequestDeliveryState::Pending,
                    )),
                },
            ),
        );
        assert_eq!(proj.phase(), RunPhase::WaitingForUser);
        assert_eq!(proj.live_parts().len(), 1);

        let decided = decision_part(
            "ap-1",
            "complete",
            RequestDeliveryState::Acknowledged {
                outcome: "approved".into(),
                receipt_seq: Some(2),
            },
        );
        proj.ingest(
            1,
            live(
                2,
                StreamEventKind::PartUpserted {
                    part_id: PartId::new("ap-1"),
                    part: Box::new(decided.clone()),
                },
            ),
        );
        assert_eq!(proj.live_parts(), vec![decided]);
        assert_eq!(proj.phase(), RunPhase::ProviderActive);
    }

    #[test]
    fn a_decided_outcome_folds_over_its_option_question_like_the_owner_persists_it() {
        // The owner's CHAT.APPROVAL.DECIDED part omits `options`; it folds that part over
        // the request by object extend (`fold_decided_part`), so the options survive and
        // the selected id reads back as the option's name.
        let mut proj = StreamProjector::for_run(RunId::new("run-live"), 1);
        let asked = MessagePart::Question {
            part_id: PartId::new("ap-opt"),
            request_id: RequestId::new("ap-opt"),
            run_id: Some(RunId::new("run-live")),
            prompt: "Choose an option for deploy".into(),
            options: vec![
                DecisionOption {
                    option_id: "allow-once".into(),
                    name: "Allow once".into(),
                    kind: Some("allow_once".into()),
                },
                DecisionOption {
                    option_id: "reject-once".into(),
                    name: "Reject".into(),
                    kind: Some("reject_once".into()),
                },
            ],
            answered: None,
            delivery: RequestDeliveryState::Pending,
        };
        let upsert = |seq, part: MessagePart| {
            live(
                seq,
                StreamEventKind::PartUpserted {
                    part_id: PartId::new("ap-opt"),
                    part: Box::new(part),
                },
            )
        };
        proj.ingest(1, upsert(1, asked));
        proj.ingest(
            1,
            upsert(
                2,
                decision_part_with_summary(
                    "ap-opt",
                    "Allow deploy to continue?",
                    RequestDeliveryState::Acknowledged {
                        outcome: "allow-once".into(),
                        receipt_seq: None,
                    },
                ),
            ),
        );
        let parts = proj.live_parts();
        let [
            MessagePart::Question {
                prompt,
                options,
                answered,
                delivery,
                ..
            },
        ] = parts.as_slice()
        else {
            panic!("the request must stay a question: {parts:?}");
        };
        assert_eq!(prompt, "Allow deploy to continue?");
        assert_eq!(options.len(), 2);
        assert_eq!(answered.as_deref(), Some("Allow once"));
        assert_eq!(
            delivery,
            &RequestDeliveryState::Acknowledged {
                outcome: "Allow once".into(),
                receipt_seq: None
            }
        );
        assert_eq!(proj.phase(), RunPhase::ProviderActive);
    }

    #[test]
    fn stream_projector_handles_reordered_duplicate_chunks_and_cursor_lockstep() {
        let run = RunId::new("run-1");
        let mut proj = StreamProjector::for_run(run.clone(), 1);
        let chunks = ["[0]", "[1]", "[2]", "[3]"];

        // Deliver out of order: 3, 1, 1 (dup), 4 (complete), 2.
        assert_eq!(
            proj.ingest(
                1,
                StreamChunkEvent {
                    sequence: 3,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: chunks[2].into()
                    }
                }
            ),
            0
        );
        assert_eq!(proj.applied_cursor(), SequenceCursor(0));
        assert!(proj.has_gap());

        assert_eq!(
            proj.ingest(
                1,
                StreamChunkEvent {
                    sequence: 1,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: chunks[0].into()
                    }
                }
            ),
            1
        );
        assert_eq!(proj.applied_cursor(), SequenceCursor(1));
        assert_eq!(proj.assistant_text(), "[0]");

        // Duplicate sequence 1 ignored.
        assert_eq!(
            proj.ingest(
                1,
                StreamChunkEvent {
                    sequence: 1,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: chunks[0].into()
                    }
                }
            ),
            0
        );
        assert_eq!(proj.assistant_text(), "[0]");

        // Stale generation ignored.
        assert_eq!(
            proj.ingest(
                99,
                StreamChunkEvent {
                    sequence: 2,
                    run_id: run.clone(),
                    kind: StreamEventKind::AssistantDelta {
                        text: "WRONG".into()
                    }
                }
            ),
            0
        );

        // Deliver seq 4 and seq 5 (completed), then close gap at seq 2.
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 4,
                run_id: run.clone(),
                kind: StreamEventKind::AssistantDelta {
                    text: chunks[3].into(),
                },
            },
        );
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 5,
                run_id: run.clone(),
                kind: StreamEventKind::Completed,
            },
        );
        assert_eq!(proj.applied_cursor(), SequenceCursor(1));

        let drained = proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 2,
                run_id: run,
                kind: StreamEventKind::AssistantDelta {
                    text: chunks[1].into(),
                },
            },
        );
        assert_eq!(drained, 4);
        assert_eq!(proj.applied_cursor(), SequenceCursor(5));
        assert_eq!(proj.assistant_text(), "[0][1][2][3]");
        assert_eq!(proj.phase(), RunPhase::Completed);
        assert!(!proj.has_gap());
    }

    #[test]
    fn partial_snapshot_never_deletes_omitted_threads() {
        let mut catalog = ThreadCatalog::new();
        let env = EnvironmentId::new("local");
        let project = ProjectId::new("proj-1");
        let t_vis = ThreadRecord::new(env.clone(), project.clone(), ThreadId::new("t1"), "visible");
        let t_omit = ThreadRecord::new(env, project, ThreadId::new("t2"), "omitted");
        catalog.upsert_thread(t_vis.clone());
        catalog.upsert_thread(t_omit.clone());

        catalog.apply_partial_snapshot(vec![t_vis]);
        assert_eq!(catalog.shell_threads().len(), 1);
        assert_eq!(catalog.search_threads("omitted").len(), 1);
        assert!(catalog.thread(&t_omit.key).is_some());
    }

    #[test]
    fn unknown_rich_parts_round_trip_without_loss() {
        let part = UnknownRichPart {
            kind: "future.rich.0".into(),
            schema_version: 100,
            resource_ref: Some("object:42".into()),
            payload: json!({"values": [0, null, "保留", {"unknown": true}]}),
            extra: Map::new(),
        };
        let msg = ThreadMessage {
            message_id: MessageId::new("m1"),
            role: MessageRole::Assistant,
            run_id: None,
            attempt_id: None,
            created_at_unix_ms: 0,
            parts: vec![
                MessagePart::Text {
                    part_id: PartId::new("p-text"),
                    text: "Visible known text".into(),
                },
                MessagePart::Unknown(part.clone()),
            ],
        };
        let encoded = serde_json::to_string(&msg).expect("serialize");
        let decoded: ThreadMessage = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded.known_text(), "Visible known text");
        assert_eq!(decoded.unknown_parts(), vec![&part]);
    }

    fn option_question(delivery: RequestDeliveryState) -> MessagePart {
        MessagePart::Question {
            part_id: PartId::new("ap-opt"),
            request_id: RequestId::new("ap-opt"),
            run_id: Some(RunId::new("run-live")),
            prompt: "Choose an option for deploy".into(),
            options: vec![DecisionOption {
                option_id: "allow-once".into(),
                name: "Allow once".into(),
                kind: Some("allow_once".into()),
            }],
            answered: None,
            delivery,
        }
    }

    #[test]
    fn an_acknowledged_request_reads_back_as_the_owner_recorded_it() {
        let mut question = option_question(RequestDeliveryState::Pending);
        question.acknowledge(true, Some("allow-once"), Some(7));
        let MessagePart::Question {
            answered, delivery, ..
        } = &question
        else {
            panic!("still a question: {question:?}");
        };
        assert_eq!(answered.as_deref(), Some("Allow once"));
        assert_eq!(
            delivery,
            &RequestDeliveryState::Acknowledged {
                outcome: "Allow once".into(),
                receipt_seq: Some(7),
            }
        );

        let mut approval = decision_part("ap-1", "requires_action", RequestDeliveryState::Pending);
        approval.acknowledge(false, None, None);
        assert_eq!(
            approval,
            decision_part(
                "ap-1",
                "complete",
                RequestDeliveryState::Acknowledged {
                    outcome: "denied".into(),
                    receipt_seq: None,
                },
            )
        );
    }

    #[test]
    fn a_recorded_decision_keeps_the_sequence_that_recorded_it() {
        let mut approval = decision_part(
            "ap-1",
            "complete",
            RequestDeliveryState::Acknowledged {
                outcome: "approved".into(),
                receipt_seq: None,
            },
        );
        approval.record_receipt(12);
        assert_eq!(
            approval.effective_delivery(),
            Some(RequestDeliveryState::Acknowledged {
                outcome: "approved".into(),
                receipt_seq: Some(12),
            })
        );
    }

    #[test]
    fn a_live_update_cannot_reopen_a_decision_the_user_has_in_flight() {
        let submitting = RequestDeliveryState::Submitting {
            submitted_value: "allow-once".into(),
            idempotency_key: "idem-1".into(),
        };
        let shown = option_question(submitting.clone());

        let resent = option_question(RequestDeliveryState::Pending).keep_local_delivery(&shown);
        assert_eq!(resent.effective_delivery(), Some(submitting));

        let decided = RequestDeliveryState::Acknowledged {
            outcome: "Allow once".into(),
            receipt_seq: None,
        };
        let owner_answer = option_question(decided.clone()).keep_local_delivery(&shown);
        assert_eq!(owner_answer.effective_delivery(), Some(decided));

        let other_request = decision_part("ap-2", "requires_action", RequestDeliveryState::Pending)
            .keep_local_delivery(&shown);
        assert_eq!(
            other_request.effective_delivery(),
            Some(RequestDeliveryState::Pending)
        );
    }

    #[test]
    fn a_run_in_flight_shows_its_text_and_parts_and_keeps_a_choice_being_submitted() {
        let run = RunId::new("run-live");
        assert_eq!(ThreadMessage::in_flight(&run, "", Vec::new(), None), None);

        let submitting = RequestDeliveryState::Submitting {
            submitted_value: "allow-once".into(),
            idempotency_key: "idem-1".into(),
        };
        let shown = ThreadMessage::in_flight(
            &run,
            "Working",
            vec![option_question(submitting.clone())],
            None,
        )
        .expect("text and a part make a message");

        let next = ThreadMessage::in_flight(
            &run,
            "Working on it",
            vec![option_question(RequestDeliveryState::Pending)],
            Some(&shown),
        )
        .expect("message");
        assert_eq!(next.message_id, MessageId::new("stream-run-live"));
        assert_eq!(next.run_id, Some(run));
        assert_eq!(next.known_text(), "Working on it");
        assert_eq!(next.parts[1].effective_delivery(), Some(submitting));
    }

    #[test]
    fn a_refreshed_thread_keeps_its_live_runs_in_flight_message_until_the_run_ends() {
        let env = EnvironmentId::new("local");
        let project = ProjectId::new("proj-1");
        let run = RunId::new("run-live");
        let live = |messages: Vec<ThreadMessage>, active: Option<RunId>| {
            let mut thread =
                ThreadRecord::new(env.clone(), project.clone(), ThreadId::new("t1"), "live");
            thread.active_run_id = active;
            thread.messages = messages;
            thread
        };
        let mut catalog = ThreadCatalog::new();
        let mut shown = live(Vec::new(), Some(run.clone()));
        shown.show_in_flight(
            &run,
            "Working",
            vec![option_question(RequestDeliveryState::Pending)],
        );
        let in_flight = shown.messages.clone();
        assert_eq!(in_flight.len(), 1);
        catalog.upsert_thread(shown);

        // The owner's thread view names the live run but carries none of its parts.
        catalog.upsert_thread(live(Vec::new(), Some(run.clone())));
        let key = live(Vec::new(), None).key;
        assert_eq!(catalog.thread(&key).expect("thread").messages, in_flight);

        catalog.apply_partial_snapshot(vec![live(Vec::new(), Some(run.clone()))]);
        assert_eq!(catalog.thread(&key).expect("thread").messages, in_flight);

        // Once the run has ended, the owner's persisted messages are the whole story.
        catalog.upsert_thread(live(Vec::new(), None));
        assert!(catalog.thread(&key).expect("thread").messages.is_empty());
    }

    #[test]
    fn a_refreshed_thread_keeps_the_receipt_of_a_decision_the_owner_recorded() {
        let env = EnvironmentId::new("local");
        let project = ProjectId::new("proj-1");
        let with_question = |delivery: RequestDeliveryState| {
            let mut thread =
                ThreadRecord::new(env.clone(), project.clone(), ThreadId::new("t1"), "decided");
            thread.messages = vec![ThreadMessage::new(
                MessageId::new("msg-a"),
                MessageRole::Assistant,
                Some(RunId::new("run-live")),
                None,
                1,
                vec![option_question(delivery)],
            )];
            thread
        };
        let acknowledged = |receipt_seq| RequestDeliveryState::Acknowledged {
            outcome: "Allow once".into(),
            receipt_seq,
        };
        let delivery = |catalog: &ThreadCatalog| {
            let key = with_question(RequestDeliveryState::Pending).key;
            catalog.thread(&key).expect("thread").messages[0].parts[0].effective_delivery()
        };

        let mut catalog = ThreadCatalog::new();
        catalog.upsert_thread(with_question(acknowledged(Some(7))));
        // The owner's stored part records the decision but not the event that recorded it.
        catalog.upsert_thread(with_question(acknowledged(None)));
        assert_eq!(delivery(&catalog), Some(acknowledged(Some(7))));

        // A different outcome is a different decision: no receipt carries over to it.
        catalog.upsert_thread(with_question(RequestDeliveryState::Acknowledged {
            outcome: "Deny".into(),
            receipt_seq: None,
        }));
        assert_eq!(
            delivery(&catalog),
            Some(RequestDeliveryState::Acknowledged {
                outcome: "Deny".into(),
                receipt_seq: None
            })
        );
    }

    #[test]
    fn steering_projector_distinguishes_accepted_applied_post_offset_output_verified_effect_and_both_receipt_orders()
     {
        let run = RunId::new("run-steer-1");
        let mut proj = StreamProjector::for_run(run.clone(), 1);

        // 0. Pre-steering substantial output MUST NEVER leak into post-steering output previews!
        let old_header = "OLD_PRE_STEERING_HEADER ".repeat(10);
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 1,
                run_id: run.clone(),
                kind: StreamEventKind::AssistantDelta { text: old_header },
            },
        );

        // 1. Client submits with client key `k1`, then SSE arrives BEFORE HTTP with real Theorem
        //    `chat-command:k1` event prefix and opaque `chatmsg_9876` owner message ID.
        let mut client_records = Vec::new();
        begin_steering_submission(
            &mut client_records,
            "k1",
            run.clone(),
            "focus on parser errors".into(),
        );
        assert!(has_in_flight_steering(&client_records, &run));

        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 2,
                run_id: run.clone(),
                kind: StreamEventKind::SteeringAccepted {
                    message_id: "chatmsg_9876".into(),
                    text: "focus on parser errors".into(),
                    idempotency_key: Some("chat-command:k1".into()),
                },
            },
        );
        reconcile_owner_steering_projection(&mut client_records, proj.steering_records());
        assert_eq!(client_records.len(), 1);
        assert_eq!(client_records[0].idempotency_key, "k1");
        assert_eq!(
            client_records[0].owner_event_key.as_deref(),
            Some("chat-command:k1")
        );
        assert_eq!(
            client_records[0].owner_message_id.as_deref(),
            Some("chatmsg_9876")
        );

        // HTTP receipt arrives AFTER SSE -> MUST reconcile into the SAME single record!
        reconcile_steering_http_receipt(
            &mut client_records,
            "k1",
            &run,
            "chatmsg_9876",
            Some("chat-command:k1".into()),
            2,
            "focus on parser errors",
        );
        assert_eq!(
            client_records.len(),
            1,
            "SSE-before-HTTP with chat-command: prefix must never duplicate steering records"
        );

        // 2. Owner applies message at checkpoint -> Applied (captures pre-steering output offset).
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 3,
                run_id: run.clone(),
                kind: StreamEventKind::SteeringApplied {
                    message_id: "chatmsg_9876".into(),
                },
            },
        );
        reconcile_owner_steering_projection(&mut client_records, proj.steering_records());
        assert!(matches!(
            &client_records[0].stage,
            SteeringStage::Applied {
                message_id,
                delivered_seq: 3
            } if message_id == "chatmsg_9876"
        ));

        // 3. Subsequent assistant text saying "I could not make that change." -> truthful
        //    `OutputAfterApplied` (NOT `EffectVerified`!), slicing ONLY post-steering text!
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 4,
                run_id: run.clone(),
                kind: StreamEventKind::AssistantDelta {
                    text: "\nI could not make that change.".into(),
                },
            },
        );
        reconcile_owner_steering_projection(&mut client_records, proj.steering_records());
        match &client_records[0].stage {
            SteeringStage::OutputAfterApplied {
                message_id,
                delivered_seq: 3,
                output_seq: 4,
                post_delivery_preview,
            } => {
                assert_eq!(message_id, "chatmsg_9876");
                assert_eq!(post_delivery_preview, "I could not make that change.");
                assert!(
                    !post_delivery_preview.contains("OLD_PRE_STEERING_HEADER"),
                    "post-steering preview must never slice pre-steering prose"
                );
            }
            other => panic!("expected OutputAfterApplied, got {other:?}"),
        }

        // 4. Only an explicitly correlated owner effect promotes to `EffectVerified`.
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 5,
                run_id: run.clone(),
                kind: StreamEventKind::SteeringEffectVerified {
                    message_id: "chatmsg_9876".into(),
                    correlation_ref: "artifact:parser-fix".into(),
                    effect_summary: "Updated parser diagnostics filter".into(),
                },
            },
        );
        reconcile_owner_steering_projection(&mut client_records, proj.steering_records());
        assert!(matches!(
            &client_records[0].stage,
            SteeringStage::EffectVerified {
                message_id,
                correlation_ref,
                effect_summary,
                ..
            } if message_id == "chatmsg_9876"
                && correlation_ref == "artifact:parser-fix"
                && effect_summary.contains("Updated parser diagnostics")
        ));

        // 5. Transport uncertainty retains client key for idempotent retry, and second inbound
        //    accepted right before run ends without delivery settles as `UndeliveredOnRunEnd`.
        begin_steering_submission(&mut client_records, "k2", run.clone(), "too late".into());
        reconcile_steering_failure(
            &mut client_records,
            "k2",
            &run,
            true,
            "transport_dropped".into(),
            "connection reset".into(),
        );
        assert_eq!(
            retry_steering_idempotency_key(&client_records, &run, "too late").as_deref(),
            Some("k2")
        );

        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 6,
                run_id: run.clone(),
                kind: StreamEventKind::SteeringAccepted {
                    message_id: "chatmsg_late".into(),
                    text: "too late".into(),
                    idempotency_key: Some("chat-command:k2".into()),
                },
            },
        );
        proj.ingest(
            1,
            StreamChunkEvent {
                sequence: 7,
                run_id: run,
                kind: StreamEventKind::Completed,
            },
        );
        reconcile_owner_steering_projection(&mut client_records, proj.steering_records());
        assert_eq!(client_records.len(), 2);
        assert!(matches!(
            &client_records[1].stage,
            SteeringStage::UndeliveredOnRunEnd { message_id } if message_id == "chatmsg_late"
        ));
    }
}
