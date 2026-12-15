//! Typed domain identifiers and captured intent scopes (`DOD-005`, `PTD-006`).
//!
//! References that survive reorder, asynchronous completion, deletion, or
//! multi-environment collisions use explicit domain newtypes instead of raw
//! strings or positional indexes.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Construct a validated non-empty identifier.
            pub fn try_new(value: impl Into<String>) -> Result<Self, $crate::ids::EmptyIdError> {
                let raw = value.into();
                if raw.trim().is_empty() {
                    return Err($crate::ids::EmptyIdError {
                        kind: stringify!($name),
                    });
                }
                Ok(Self(raw))
            }

            /// Construct an identifier from a trusted internal value.
            pub fn new(value: impl Into<String>) -> Self {
                let raw = value.into();
                debug_assert!(!raw.trim().is_empty(), "{} must not be empty", stringify!($name));
                Self(raw)
            }

            /// Borrow the raw string identifier.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self::new(value)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self::new(value)
            }
        }
    };
}

pub(crate) use string_id;

/// Error returned when a boundary attempts to build an empty identifier.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("identifier `{kind}` must not be empty")]
pub struct EmptyIdError {
    /// Name of the domain ID type that failed validation.
    pub kind: &'static str,
}

string_id!(
    /// Stable identity of a local or remote execution machine/environment.
    EnvironmentId
);
string_id!(
    /// Canonical Theorem tenant identifier from bootstrap.
    TenantId
);
string_id!(
    /// Canonical Theorem principal identifier from bootstrap.
    PrincipalId
);
string_id!(
    /// Provider account instance identifier (distinct from provider driver name).
    AccountId
);
string_id!(
    /// Provider driver identifier (e.g. `openai`, `anthropic`, `devReplay`).
    ProviderDriverId
);
string_id!(
    /// Model identifier within a provider driver.
    ModelId
);
string_id!(
    /// Canonical project identifier.
    ProjectId
);
string_id!(
    /// Canonical repository root identifier within a project.
    RepositoryId
);
string_id!(
    /// Canonical thread identifier within an environment/owner.
    ThreadId
);
string_id!(
    /// Canonical run identifier within an owner.
    RunId
);
string_id!(
    /// Canonical attempt identifier within a run.
    AttemptId
);
string_id!(
    /// Canonical message identifier.
    MessageId
);
string_id!(
    /// Canonical message part identifier.
    PartId
);
string_id!(
    /// Canonical approval/question/tool request identifier.
    RequestId
);
string_id!(
    /// Stable panel placement identifier in the native dock layout.
    PlacementId
);
string_id!(
    /// Canonical terminal session identifier owned by the environment host.
    TerminalSessionId
);
string_id!(
    /// Canonical cross-resource reference (e.g. `object:1234`, `file:ws/path`).
    ResourceRef
);
string_id!(
    /// Stable client-generated idempotency key for a single send intent.
    IdempotencyKey
);

/// Monotonic revision counter owned by an authoritative store.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Revision(pub u64);

impl Revision {
    /// Return the next sequential revision.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Monotonic host/session epoch used to fence stale terminal or connection events.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Epoch(pub u64);

impl Epoch {
    /// Advance to the next epoch.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Monotonic event stream cursor (`after_seq`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct SequenceCursor(pub u64);

impl SequenceCursor {
    /// Return the raw sequence number.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Globally disambiguated thread key combining environment and thread identity.
///
/// Prevents aliasing when two environments/accounts contain colliding thread IDs
/// (`PTD-006`, `PTD-AT-09`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScopedThreadKey {
    pub environment_id: EnvironmentId,
    pub thread_id: ThreadId,
}

impl ScopedThreadKey {
    /// Create a scoped thread key.
    pub fn new(environment_id: EnvironmentId, thread_id: ThreadId) -> Self {
        Self {
            environment_id,
            thread_id,
        }
    }
}

/// Immutable scope captured when an asynchronous user intent is accepted (`PTD-006`).
///
/// Switching active selection in the UI never mutates or retargets an accepted
/// `IntentScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct IntentScope {
    pub environment_id: EnvironmentId,
    pub tenant_id: Option<TenantId>,
    pub principal_id: Option<PrincipalId>,
    pub project_id: Option<ProjectId>,
    pub repository_id: Option<RepositoryId>,
    pub account_id: Option<AccountId>,
    pub provider_driver: Option<ProviderDriverId>,
    pub model_id: Option<ModelId>,
    pub thread_id: Option<ThreadId>,
    pub expected_revision: Option<Revision>,
    pub epoch: Epoch,
    pub idempotency_key: IdempotencyKey,
}

impl IntentScope {
    /// Capture a new intent scope for an environment with a fresh idempotency key.
    pub fn capture(environment_id: EnvironmentId) -> Self {
        Self {
            environment_id,
            tenant_id: None,
            principal_id: None,
            project_id: None,
            repository_id: None,
            account_id: None,
            provider_driver: None,
            model_id: None,
            thread_id: None,
            expected_revision: None,
            epoch: Epoch(0),
            idempotency_key: IdempotencyKey::new(uuid::Uuid::new_v4().to_string()),
        }
    }

    /// Attach canonical tenant and principal identities.
    #[must_use]
    pub fn with_principal(mut self, tenant_id: TenantId, principal_id: PrincipalId) -> Self {
        self.tenant_id = Some(tenant_id);
        self.principal_id = Some(principal_id);
        self
    }

    /// Attach project and optional repository identity.
    #[must_use]
    pub fn with_project(
        mut self,
        project_id: ProjectId,
        repository_id: Option<RepositoryId>,
    ) -> Self {
        self.project_id = Some(project_id);
        self.repository_id = repository_id;
        self
    }

    /// Attach provider account, driver, and model selection.
    #[must_use]
    pub fn with_provider(
        mut self,
        account_id: AccountId,
        driver: ProviderDriverId,
        model_id: ModelId,
    ) -> Self {
        self.account_id = Some(account_id);
        self.provider_driver = Some(driver);
        self.model_id = Some(model_id);
        self
    }

    /// Attach target thread and expected revision.
    #[must_use]
    pub fn with_thread(mut self, thread_id: ThreadId, expected_revision: Revision) -> Self {
        self.thread_id = Some(thread_id);
        self.expected_revision = Some(expected_revision);
        self
    }

    /// Attach an explicit host epoch.
    #[must_use]
    pub fn with_epoch(mut self, epoch: Epoch) -> Self {
        self.epoch = epoch;
        self
    }

    /// Return the scoped thread key if a thread was captured.
    pub fn scoped_thread(&self) -> Option<ScopedThreadKey> {
        self.thread_id
            .as_ref()
            .map(|tid| ScopedThreadKey::new(self.environment_id.clone(), tid.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colliding_thread_ids_in_distinct_environments_do_not_alias() {
        let key_a = ScopedThreadKey::new(EnvironmentId::new("env-a"), ThreadId::new("same-id"));
        let key_b = ScopedThreadKey::new(EnvironmentId::new("env-b"), ThreadId::new("same-id"));
        assert_ne!(key_a, key_b);
    }

    #[test]
    fn empty_id_rejected_at_boundary() {
        assert!(EnvironmentId::try_new("   ").is_err());
        assert!(ThreadId::try_new("").is_err());
        assert_eq!(
            ThreadId::try_new("thr-1")
                .expect("valid thread id")
                .as_str(),
            "thr-1"
        );
    }

    #[test]
    fn captured_intent_scope_preserves_distinct_idempotency_keys() {
        let s1 = IntentScope::capture(EnvironmentId::new("env-a"))
            .with_thread(ThreadId::new("same-id"), Revision(3));
        let s2 = IntentScope::capture(EnvironmentId::new("env-a"))
            .with_thread(ThreadId::new("same-id"), Revision(3));
        assert_ne!(s1.idempotency_key, s2.idempotency_key);
        assert_eq!(s1.expected_revision, Some(Revision(3)));
    }
}
