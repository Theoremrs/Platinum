//! Owner-derived native notifications and in-app attention center (`P3-11`, `P3-AT-28`).
//!
//! Core guarantees:
//! - Notifications derive strictly from real owner run/request settlement events
//!   (never from local send acks or elapsed timers).
//! - Deduplicated by durable `(environment_id, run_id, request_id, event_id)`.
//! - Suppressed for OS alert banners when the user is already focused on the
//!   originating thread (`window_focused && active_thread == target`).
//! - Strictly isolated by `AccountId` / `PrincipalId` so switching or signing out
//!   of an account never exposes prior account text or routes to another account.

use crate::ids::{AccountId, EnvironmentId, RequestId, RunId, ScopedThreadKey};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Category of an owner-derived notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategory {
    RunCompleted,
    NeedsInput,
    RunFailed,
}

impl NotificationCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RunCompleted => "Completed",
            Self::NeedsInput => "Needs input",
            Self::RunFailed => "Failed",
        }
    }
}

/// User-configurable notification preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPreferences {
    pub os_notifications_enabled: bool,
    pub notify_completed: bool,
    pub notify_needs_input: bool,
    pub notify_failed: bool,
    /// When enabled, OS banner hides sensitive thread/message content.
    pub private_text: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            os_notifications_enabled: true,
            notify_completed: true,
            notify_needs_input: true,
            notify_failed: true,
            private_text: false,
        }
    }
}

impl NotificationPreferences {
    pub const fn allows(&self, category: NotificationCategory) -> bool {
        match category {
            NotificationCategory::RunCompleted => self.notify_completed,
            NotificationCategory::NeedsInput => self.notify_needs_input,
            NotificationCategory::RunFailed => self.notify_failed,
        }
    }
}

/// Durable identity preventing duplicate notification bursts across SSE reconnect/replay.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NotificationEventKey {
    pub environment_id: EnvironmentId,
    pub run_id: Option<RunId>,
    pub request_id: Option<RequestId>,
    pub event_id: String,
}

/// Deep-link navigation destination carried by a notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationTarget {
    pub account_id: AccountId,
    pub thread_key: ScopedThreadKey,
    pub request_id: Option<RequestId>,
}

/// One in-app attention record retained in the notification center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub id: String,
    pub key: NotificationEventKey,
    pub category: NotificationCategory,
    pub target: NotificationTarget,
    pub title: String,
    pub body: String,
    pub created_at_unix_ms: i64,
    pub read: bool,
    pub os_dispatched: bool,
}

/// Result of recording a real owner event into [`NotificationCenter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationDispatch {
    /// Duplicate event already recorded; suppressed completely.
    Deduplicated,
    /// Category disabled in preferences; recorded in attention history only if needed, no OS alert.
    DisabledByPreference,
    /// Recorded in attention history, but OS banner suppressed because user is actively viewing target.
    SuppressedFocused { item: AttentionItem },
    /// Recorded in attention history AND ready for OS native notification dispatch.
    DeliverOs {
        item: AttentionItem,
        os_title: String,
        os_body: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedNotifications {
    schema_version: u32,
    preferences: NotificationPreferences,
    items: Vec<AttentionItem>,
    seen_keys: Vec<NotificationEventKey>,
}

/// Authoritative notification deduplication, privacy, and account-isolation controller.
#[derive(Debug, Clone)]
pub struct NotificationCenter {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    preferences: NotificationPreferences,
    items: Vec<AttentionItem>,
    seen_keys: BTreeSet<NotificationEventKey>,
    pub os_permission_denied: bool,
    pub last_os_error: Option<String>,
}

impl Default for NotificationCenter {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl NotificationCenter {
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            quarantined: None,
            preferences: NotificationPreferences::default(),
            items: Vec::new(),
            seen_keys: BTreeSet::new(),
            os_permission_denied: false,
            last_os_error: None,
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let mut center = Self::new_in_memory();
        let (parsed, quarantined) = load_or_quarantine::<PersistedNotifications>(&path);
        center.storage_path = Some(path);
        center.quarantined = quarantined;
        center.preferences = parsed.preferences;
        center.items = parsed.items;
        center.seen_keys = parsed.seen_keys.into_iter().collect();
        center
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    pub fn preferences(&self) -> &NotificationPreferences {
        &self.preferences
    }

    pub fn set_preferences(&mut self, prefs: NotificationPreferences) {
        self.preferences = prefs;
        self.flush();
    }

    /// Record a real owner event (completed, needs input, failed) and determine OS delivery.
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_owner_event(
        &mut self,
        key: NotificationEventKey,
        category: NotificationCategory,
        target: NotificationTarget,
        title: impl Into<String>,
        body: impl Into<String>,
        created_at_unix_ms: i64,
        active_thread: Option<&ScopedThreadKey>,
        window_focused: bool,
    ) -> NotificationDispatch {
        if self.seen_keys.contains(&key) {
            return NotificationDispatch::Deduplicated;
        }
        self.seen_keys.insert(key.clone());

        // Bound seen-key memory cleanly while keeping recent events deduplicated.
        while self.seen_keys.len() > 2048 {
            if let Some(first) = self.seen_keys.iter().next().cloned() {
                self.seen_keys.remove(&first);
            } else {
                break;
            }
        }

        let title = title.into();
        let body = body.into();
        let attending_target = window_focused && active_thread == Some(&target.thread_key);
        let category_allowed = self.preferences.allows(category);
        let deliver_os = self.preferences.os_notifications_enabled
            && category_allowed
            && !attending_target
            && !self.os_permission_denied;

        let item = AttentionItem {
            id: format!("notif:{}:{}", key.environment_id.as_str(), key.event_id),
            key,
            category,
            target,
            title: title.clone(),
            body: body.clone(),
            created_at_unix_ms,
            read: attending_target,
            os_dispatched: deliver_os,
        };

        self.items.insert(0, item.clone());
        if self.items.len() > 128 {
            self.items.truncate(128);
        }
        self.flush();

        if !category_allowed {
            return NotificationDispatch::DisabledByPreference;
        }
        if attending_target {
            return NotificationDispatch::SuppressedFocused { item };
        }
        if deliver_os {
            let (os_title, os_body) = if self.preferences.private_text {
                (
                    format!("Platinum — {}", category.label()),
                    "Open Platinum to review this thread.".to_string(),
                )
            } else {
                (title, body)
            };
            NotificationDispatch::DeliverOs {
                item,
                os_title,
                os_body,
            }
        } else {
            NotificationDispatch::SuppressedFocused { item }
        }
    }

    /// Return only notifications scoped to `active_account` (strict account isolation).
    pub fn items_for_account(&self, active_account: Option<&AccountId>) -> Vec<&AttentionItem> {
        match active_account {
            Some(acct) => self
                .items
                .iter()
                .filter(|item| &item.target.account_id == acct)
                .collect(),
            None => Vec::new(),
        }
    }

    /// Unread count strictly for the currently active account.
    pub fn unread_count(&self, active_account: Option<&AccountId>) -> usize {
        self.items_for_account(active_account)
            .into_iter()
            .filter(|i| !i.read)
            .count()
    }

    /// Resolve a notification click, refusing cross-account navigation (`P3-AT-28`).
    pub fn activate_item(
        &mut self,
        item_id: &str,
        active_account: Option<&AccountId>,
    ) -> Option<NotificationTarget> {
        let acct = active_account?;
        let item = self.items.iter_mut().find(|i| i.id == item_id)?;
        if &item.target.account_id != acct {
            return None;
        }
        item.read = true;
        let target = item.target.clone();
        self.flush();
        Some(target)
    }

    /// Mark every notification for `thread_key` as read when the user opens it.
    pub fn mark_thread_read(&mut self, thread_key: &ScopedThreadKey) {
        let mut changed = false;
        for item in &mut self.items {
            if &item.target.thread_key == thread_key && !item.read {
                item.read = true;
                changed = true;
            }
        }
        if changed {
            self.flush();
        }
    }

    /// Remove all cached notification content belonging to an account on sign-out/revoke.
    pub fn clear_account(&mut self, account_id: &AccountId) {
        self.items.retain(|i| &i.target.account_id != account_id);
        self.flush();
    }

    /// Record a non-fatal OS notification permission failure without breaking active runs.
    pub fn record_os_delivery_failure(
        &mut self,
        reason: impl Into<String>,
        permission_denied: bool,
    ) {
        self.os_permission_denied = permission_denied;
        self.last_os_error = Some(reason.into());
    }

    fn flush(&self) {
        let Some(ref path) = self.storage_path else {
            return;
        };
        let persisted = PersistedNotifications {
            schema_version: 1,
            preferences: self.preferences.clone(),
            items: self.items.clone(),
            seen_keys: self.seen_keys.iter().cloned().collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = atomic_write(path, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ThreadId;

    fn target(acct: &str, thread: &str) -> NotificationTarget {
        NotificationTarget {
            account_id: AccountId::new(acct),
            thread_key: ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new(thread)),
            request_id: Some(RequestId::new("req-1")),
        }
    }

    #[test]
    fn deduplicates_replays_suppresses_focused_and_isolates_accounts() {
        let mut center = NotificationCenter::new_in_memory();
        let key = NotificationEventKey {
            environment_id: EnvironmentId::new("local"),
            run_id: Some(RunId::new("run-1")),
            request_id: Some(RequestId::new("req-1")),
            event_id: "evt-42".to_string(),
        };
        let tgt_a = target("acct-a", "thread-1");
        let other_thread =
            ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thread-2"));

        // Background thread triggers OS delivery.
        let d1 = center.ingest_owner_event(
            key.clone(),
            NotificationCategory::NeedsInput,
            tgt_a.clone(),
            "Approval requested",
            "Run cargo test?",
            1000,
            Some(&other_thread),
            true,
        );
        assert!(matches!(d1, NotificationDispatch::DeliverOs { .. }));

        // Exact replay after SSE reconnect is deduplicated.
        let d2 = center.ingest_owner_event(
            key,
            NotificationCategory::NeedsInput,
            tgt_a.clone(),
            "Approval requested",
            "Run cargo test?",
            1001,
            Some(&other_thread),
            true,
        );
        assert_eq!(d2, NotificationDispatch::Deduplicated);

        // Switching to acct-b hides acct-a notifications and blocks cross-account deep link.
        let acct_a = AccountId::new("acct-a");
        let acct_b = AccountId::new("acct-b");
        assert_eq!(center.items_for_account(Some(&acct_a)).len(), 1);
        assert_eq!(center.items_for_account(Some(&acct_b)).len(), 0);
        let id = center.items_for_account(Some(&acct_a))[0].id.clone();
        assert_eq!(center.activate_item(&id, Some(&acct_b)), None);
        assert!(center.activate_item(&id, Some(&acct_a)).is_some());

        // Focused thread suppresses OS banner.
        let key_focused = NotificationEventKey {
            environment_id: EnvironmentId::new("local"),
            run_id: Some(RunId::new("run-2")),
            request_id: None,
            event_id: "evt-43".to_string(),
        };
        let d3 = center.ingest_owner_event(
            key_focused,
            NotificationCategory::RunCompleted,
            tgt_a.clone(),
            "Done",
            "Finished",
            1002,
            Some(&tgt_a.thread_key),
            true,
        );
        assert!(matches!(d3, NotificationDispatch::SuppressedFocused { .. }));
    }

    #[test]
    fn private_text_masks_os_banner_content() {
        let mut center = NotificationCenter::new_in_memory();
        let mut prefs = center.preferences().clone();
        prefs.private_text = true;
        center.set_preferences(prefs);

        let key = NotificationEventKey {
            environment_id: EnvironmentId::new("local"),
            run_id: Some(RunId::new("run-9")),
            request_id: None,
            event_id: "evt-99".to_string(),
        };
        let dispatch = center.ingest_owner_event(
            key,
            NotificationCategory::RunCompleted,
            target("acct-a", "thread-secret"),
            "Secret Payroll Refactor",
            "Sensitive details here",
            2000,
            None,
            false,
        );
        match dispatch {
            NotificationDispatch::DeliverOs {
                os_title, os_body, ..
            } => {
                assert!(!os_title.contains("Payroll"));
                assert!(!os_body.contains("Sensitive"));
            }
            other => panic!("expected DeliverOs, got {other:?}"),
        }
    }
}
