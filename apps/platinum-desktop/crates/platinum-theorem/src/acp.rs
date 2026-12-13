//! Agent runtime sessions (`/api/chat/v1/acp/*`): which external runtimes the owner offers,
//! and the one session each thread runs a runtime in.
//!
//! A turn to Codex or Claude is an ordinary thread turn that also names a session and its
//! workspace, so a thread must hold a session before its first such turn.
//! [`AcpSessionBroker::ensure`] makes that exactly once per thread and runtime.

use crate::chat_client::{TheoremChatClient, TheoremChatError, WireAcpSession};
use platinum_core::connections::AcpSessionBinding;
use platinum_core::ids::{IdempotencyKey, ProjectId, ScopedThreadKey};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Why a runtime cannot be used, in plain words, from the owner's reason code.
#[must_use]
pub fn unavailable_in_words(label: &str, reason: Option<&str>) -> String {
    match reason {
        Some("provider_login_unavailable_on_host") => {
            format!("{label} is not signed in on the machine that runs agents.")
        }
        Some("agent_binary_unavailable") => {
            format!("{label} is not installed on the machine that runs agents.")
        }
        Some(other) if !other.trim().is_empty() => {
            format!(
                "{label} is unavailable: {}.",
                other.trim().replace('_', " ")
            )
        }
        _ => format!("{label} is not available right now."),
    }
}

/// What one thread and runtime have settled so far.
#[derive(Default)]
struct Slot {
    binding: Option<AcpSessionBinding>,
    /// Sent with every attempt to start a session, so a start whose answer was lost is the
    /// same request when the next send tries again, and the owner does not start two.
    start_key: Option<String>,
}

type SlotKey = (ScopedThreadKey, String);

/// Starts or finds a thread's agent session once, however many sends ask at the same time.
#[derive(Default)]
pub struct AcpSessionBroker {
    slots: Mutex<HashMap<SlotKey, Arc<tokio::sync::Mutex<Slot>>>>,
}

impl AcpSessionBroker {
    /// The session `thread` runs `agent_id` in.
    ///
    /// In order: the binding the caller already holds, then one this broker settled, then
    /// an available session the owner lists for this thread and runtime, and only then a
    /// new session in `project` run in `folder` (`None` is the owner's own workspace; it is
    /// sent only when a new session starts). Concurrent calls for the same thread and runtime wait for
    /// the first and share its outcome. A failed start is not remembered.
    pub async fn ensure(
        &self,
        client: &TheoremChatClient,
        thread: &ScopedThreadKey,
        agent_id: &str,
        project: &ProjectId,
        folder: Option<&Path>,
        stored: Option<AcpSessionBinding>,
    ) -> Result<AcpSessionBinding, TheoremChatError> {
        let slot = {
            let mut slots = self.slots.lock().expect("session slots lock poisoned");
            Arc::clone(
                slots
                    .entry((thread.clone(), agent_id.to_string()))
                    .or_default(),
            )
        };
        let mut slot = slot.lock().await;
        if let Some(binding) = &slot.binding {
            return Ok(binding.clone());
        }
        if let Some(binding) = stored {
            slot.binding = Some(binding.clone());
            return Ok(binding);
        }
        let listed = client.list_acp_sessions().await?;
        let adopted = listed.iter().find(|session| {
            session.available
                && session.agent_id == agent_id
                && session.thread_id.as_deref() == Some(thread.thread_id.as_str())
        });
        let binding = match adopted {
            Some(session) => binding_of(session),
            None => {
                let key = slot
                    .start_key
                    .get_or_insert_with(|| format!("acp-session-{}", uuid::Uuid::new_v4()))
                    .clone();
                let session = client
                    .create_acp_session(agent_id, project, folder, &IdempotencyKey::new(key))
                    .await?;
                binding_of(&session)
            }
        };
        slot.binding = Some(binding.clone());
        Ok(binding)
    }

    /// Forget what was settled for a thread and runtime, as when the owner reports its
    /// session closed, so the next send finds or starts another.
    pub fn forget(&self, thread: &ScopedThreadKey, agent_id: &str) {
        let slot = self
            .slots
            .lock()
            .expect("session slots lock poisoned")
            .remove(&(thread.clone(), agent_id.to_string()));
        drop(slot);
    }
}

fn binding_of(session: &WireAcpSession) -> AcpSessionBinding {
    AcpSessionBinding {
        session_id: session.session_id.clone(),
        workspace_id: session.workspace_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::unavailable_in_words;

    #[test]
    fn an_unavailable_runtime_is_explained_in_plain_words() {
        assert_eq!(
            unavailable_in_words("Codex", Some("provider_login_unavailable_on_host")),
            "Codex is not signed in on the machine that runs agents."
        );
        assert_eq!(
            unavailable_in_words("Claude", Some("agent_binary_unavailable")),
            "Claude is not installed on the machine that runs agents."
        );
        assert_eq!(
            unavailable_in_words("Codex", Some("quota_exhausted")),
            "Codex is unavailable: quota exhausted."
        );
        assert_eq!(
            unavailable_in_words("Codex", None),
            "Codex is not available right now."
        );
    }
}
