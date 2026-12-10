//! Typed domain identifiers for the standalone Graph Workbench library (`DOD-005`).
//!
//! Each identity kind is a distinct newtype so canvases, placements, canonical objects,
//! authored steps, connections, results, runs, ports, and operation kinds can never be
//! confused at compile time.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Error returned when a boundary attempts to construct an empty identifier.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("identifier `{kind}` must not be empty")]
pub struct EmptyIdError {
    pub kind: &'static str,
}

macro_rules! domain_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Validate and construct a non-empty identifier at a system boundary.
            pub fn try_new(value: impl Into<String>) -> Result<Self, EmptyIdError> {
                let raw = value.into();
                if raw.trim().is_empty() {
                    return Err(EmptyIdError {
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

            /// Generate a fresh unique identifier with a readable prefix.
            pub fn generate(prefix: &str) -> Self {
                Self(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()))
            }

            /// Borrow the underlying string slice.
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

domain_id!(
    /// Stable identity of a saved canvas composition (may be free or linked to a Space).
    CanvasId
);
domain_id!(
    /// Optional organizational Space identity; standalone library never requires Spaces.
    SpaceId
);
domain_id!(
    /// Stable identity of one placement on a canvas (distinct from the underlying object/result).
    PlacementId
);
domain_id!(
    /// Canonical identity of an independently owned material object (input/document/etc.).
    ObjectId
);
domain_id!(
    /// Canonical identity of an authored operation step instance.
    StepId
);
domain_id!(
    /// Canonical identity of a typed relationship/connection on a canvas.
    ConnectionId
);
domain_id!(
    /// Canonical identity of a persisted execution result (reusable by reference across canvases).
    ResultId
);
domain_id!(
    /// Canonical identity of one admitted execution run.
    RunId
);
domain_id!(
    /// Named input or output port on an operation descriptor.
    PortId
);
domain_id!(
    /// Registered operation kind identifier (e.g. `core.total_currency_list`, `consumer.custom`).
    OperationKindId
);
domain_id!(
    /// Advertised dependency identifier required by an operation.
    DependencyId
);

/// Monotonic owner-assigned revision for freshness and stale-result detection.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Revision(pub u64);

impl Revision {
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}
