//! Design recipes held by the appearance owner (SPEC-THEOREM-DESIGN-LAB-1.0
//! `DL-001`, `DL-010`, `DL-012`, `PL-008`).
//!
//! A design recipe is a [`dl::Recipe`] from the vendored renderer-neutral
//! `theorem-design-language` crate. Platinum keeps three things here:
//!
//! - the [`DesignLibrary`]: immutable named revisions and saved patterns, in
//!   its own file beside `appearance.json`. Publishing only adds to it.
//! - the [`DesignSelection`] inside [`crate::appearance::AppearanceConfig`]:
//!   which revision is active, the last-good revision and the activation
//!   receipts. It is written in the same atomic write as the rest of the
//!   appearance, so an activation and its receipt land together or not at all.
//! - [`EffectiveDesign`]: the resolved design the workbench paints, attached to
//!   the effective config by [`crate::appearance::AppearanceStore`].
//!
//! Inspecting, staging and publishing never change what is active. Activation
//! and restore are separate operations that name their authority and the base
//! they expect, and are refused when the base is stale.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
pub use theorem_design_language as dl;

use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use dl::bundle::Revision;
use dl::pattern::Pattern;
use dl::{Limits, Recipe, ResolveOptions, ResolvedDesign};

/// Schema of the design library file.
pub const DESIGN_LIBRARY_SCHEMA: &str = "platinum.design-library/1";

/// Activation receipts kept in the appearance file (oldest dropped first).
pub const MAX_RECEIPTS: usize = 64;

/// Which design the appearance owner shows. Revision ids only; the revisions
/// themselves live in the [`DesignLibrary`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignSelection {
    /// The active revision. `None` is the built-in theme path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// Shown when the active revision cannot be resolved. `None` falls back
    /// to the built-in theme path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_good: Option<String>,
    /// When set, activation leaves `last_good` where the person put it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_good_pinned: bool,
    /// Activation and restore receipts, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<ActivationReceipt>,
}

impl DesignSelection {
    /// True when nothing about designs has been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_none()
            && self.last_good.is_none()
            && !self.last_good_pinned
            && self.receipts.is_empty()
    }
}

/// Who authorized an activation or restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivationAuthority {
    /// A person's explicit gesture on a named Platinum control.
    User { control: String },
    /// An agent acting on a grant the person gave for this activation. A
    /// missing or empty grant is refused.
    Agent {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<String>,
    },
    /// An activation Theorem's Pattern Language service made in a shared scope after
    /// verifying the person's approval, applied here by the appearance owner. It names the
    /// service's receipt and the approver, never a credential.
    Service {
        scope: String,
        /// The service's activation receipt.
        receipt: String,
        /// The principal whose approval the service verified.
        approved_by: String,
    },
}

impl ActivationAuthority {
    /// A user gesture on the named control.
    pub fn user(control: impl Into<String>) -> Self {
        Self::User {
            control: control.into(),
        }
    }

    pub(crate) fn check(&self) -> Result<(), DesignRefusal> {
        match self {
            Self::User { control } if !control.trim().is_empty() => Ok(()),
            Self::User { .. } => Err(DesignRefusal::Unauthorized(
                "a user activation must name the control it came from".into(),
            )),
            Self::Agent { grant: Some(g), .. } if !g.trim().is_empty() => Ok(()),
            Self::Agent { agent, .. } => Err(DesignRefusal::Unauthorized(format!(
                "agent `{agent}` has no grant from the person to change the active design"
            ))),
            Self::Service {
                scope,
                receipt,
                approved_by,
            } if [scope, receipt, approved_by]
                .iter()
                .all(|field| !field.trim().is_empty()) =>
            {
                Ok(())
            }
            Self::Service { .. } => Err(DesignRefusal::Unauthorized(
                "a shared activation must name its scope, the service's receipt and the approver"
                    .into(),
            )),
        }
    }
}

/// A revision a shared scope selected under an approval the service verified, with the
/// program read back from the service.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthorizedDesign {
    pub scope: String,
    /// The service's revision id (the local library keeps its own id for the same program).
    pub revision_id: String,
    /// The program the selection names.
    pub program_id: String,
    /// The service's activation receipt.
    pub receipt_id: String,
    pub approved_by: String,
    /// The revision's program as the service returned it.
    pub recipe: Recipe,
}

impl AuthorizedDesign {
    /// The authority a local commit of this design records.
    pub fn authority(&self) -> ActivationAuthority {
        ActivationAuthority::Service {
            scope: self.scope.clone(),
            receipt: self.receipt_id.clone(),
            approved_by: self.approved_by.clone(),
        }
    }

    /// The program read back must be the program the selection names, so what is shown
    /// and applied is what was approved.
    pub fn check(&self) -> Result<(), DesignRefusal> {
        self.authority().check()?;
        let program = self
            .recipe
            .program_id()
            .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
        if program != self.program_id {
            return Err(DesignRefusal::Invalid(format!(
                "the program read back ({program}) is not the program the {} scope selected ({})",
                self.scope, self.program_id
            )));
        }
        Ok(())
    }
}

/// A role whose material this host draws differently from what the design asks for (for
/// example glass drawn as frost without a backdrop, or under reduced transparency).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleProjection {
    pub role: dl::Role,
    pub requested: &'static str,
    pub effective: &'static str,
}

/// The roles of `resolved` whose effective material differs from the requested one.
pub fn projected_roles(resolved: &ResolvedDesign) -> Vec<RoleProjection> {
    resolved
        .roles
        .values()
        .filter(|r| r.material != r.effective_material)
        .map(|r| RoleProjection {
            role: r.role,
            requested: r.material.kind_name(),
            effective: r.effective_material.kind_name(),
        })
        .collect()
}

/// What the persisted appearance holds after an apply, read from storage rather than
/// from memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readback {
    /// False for an in-memory store: nothing was written, so memory is what was read.
    pub persisted: bool,
    pub active: Option<String>,
    /// The program of the active revision in the persisted library.
    pub program_id: Option<String>,
    /// The newest persisted receipt.
    pub last_receipt: Option<ActivationReceipt>,
    /// Why storage could not be read back, if it could not.
    pub error: Option<String>,
}

/// What applying an authorized design did.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyReceipt {
    /// The local receipt, written atomically with the selection.
    pub local: ActivationReceipt,
    /// The local library revision holding the program.
    pub revision: String,
    pub scope: String,
    /// The service's revision and activation receipt.
    pub service_revision: String,
    pub service_receipt: String,
    pub program_id: String,
    pub readback: Readback,
    /// True when storage holds this revision as active, with this program and this receipt.
    pub read_back_as_written: bool,
    /// Roles this host draws differently from the design's request.
    pub projected: Vec<RoleProjection>,
}

/// How the design a shared scope wants compares with what the workbench paints.
#[derive(Debug, Clone, PartialEq)]
pub struct DesiredVsEffective {
    pub desired_program: String,
    /// The committed design's program; `None` is the built-in theme path.
    pub effective_program: Option<String>,
    /// The workbench paints the desired program.
    pub applied: bool,
    /// Roles of the desired design this host would draw differently.
    pub projected: Vec<RoleProjection>,
}

/// What a receipt records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationAction {
    Activate,
    Restore,
}

/// Durable, independently readable record of one change of the active design.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationReceipt {
    /// Strictly increasing within one appearance file.
    pub sequence: u64,
    pub action: ActivationAction,
    /// The revision made active; `None` is the built-in theme path.
    pub revision: Option<String>,
    pub name: Option<String>,
    pub program_id: Option<String>,
    /// The revision that was active before (the checked base).
    pub base: Option<String>,
    pub authority: ActivationAuthority,
}

/// Why a design operation did not happen. A refusal never changes state.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DesignRefusal {
    #[error("no design revision `{0}` in the library")]
    UnknownRevision(String),
    #[error("the design does not compile: {0}")]
    Invalid(String),
    #[error("the active design changed: expected {expected:?}, found {current:?}")]
    StaleBase {
        expected: Option<String>,
        current: Option<String>,
    },
    #[error("not authorized: {0}")]
    Unauthorized(String),
    #[error("the design could not be imported: {0}")]
    Import(String),
    #[error("the design could not be saved: {0}")]
    Io(String),
}

/// Immutable revisions and saved patterns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignLibrary {
    pub schema: String,
    /// Every published revision by id.
    #[serde(default)]
    pub revisions: BTreeMap<String, Revision>,
    /// Revision ids in publication order.
    #[serde(default)]
    pub history: Vec<String>,
    /// Saved patterns by content id.
    #[serde(default)]
    pub patterns: BTreeMap<String, Pattern>,
}

impl Default for DesignLibrary {
    fn default() -> Self {
        Self {
            schema: DESIGN_LIBRARY_SCHEMA.to_string(),
            revisions: BTreeMap::new(),
            history: Vec::new(),
            patterns: BTreeMap::new(),
        }
    }
}

impl DesignLibrary {
    /// One revision by id.
    #[must_use]
    pub fn revision(&self, id: &str) -> Option<&Revision> {
        self.revisions.get(id)
    }

    /// Revisions in publication order, newest last.
    pub fn in_order(&self) -> impl Iterator<Item = &Revision> {
        self.history.iter().filter_map(|id| self.revisions.get(id))
    }

    /// The newest revision published under `name`.
    #[must_use]
    pub fn latest_named(&self, name: &str) -> Option<&Revision> {
        self.in_order().filter(|r| r.name == name).last()
    }

    /// Saved patterns the recipe records as applied, by content id.
    #[must_use]
    pub fn patterns_for(&self, recipe: &Recipe) -> Vec<Pattern> {
        recipe
            .patterns
            .iter()
            .filter_map(|applied| self.patterns.get(&applied.content_id).cloned())
            .collect()
    }
}

/// The library file and where it lives (`None` for an in-memory store).
#[derive(Debug, Clone, Default)]
pub(crate) struct LibraryFile {
    pub(crate) path: Option<PathBuf>,
    pub(crate) library: DesignLibrary,
    pub(crate) quarantined: Option<QuarantinedFile>,
}

impl LibraryFile {
    pub(crate) fn open(path: &Path) -> Self {
        let (library, quarantined) = load_or_quarantine::<DesignLibrary>(path);
        Self {
            path: Some(path.to_path_buf()),
            library,
            quarantined,
        }
    }

    /// Replace the library with `next` once it is durably written.
    pub(crate) fn replace(&mut self, next: DesignLibrary) -> Result<(), DesignRefusal> {
        if let Some(path) = &self.path {
            let bytes =
                serde_json::to_vec_pretty(&next).map_err(|e| DesignRefusal::Io(e.to_string()))?;
            atomic_write(path, &bytes).map_err(|e| DesignRefusal::Io(e.to_string()))?;
        }
        self.library = next;
        Ok(())
    }
}

/// Where the shown design came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignSource {
    /// The selection's active revision.
    Active,
    /// The last-good revision, shown because the active one failed.
    LastGood,
    /// A staged candidate in a workbench preview.
    Candidate,
}

/// A resolved design ready to paint, with its identity.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveDesign {
    /// The revision, or `None` for an unsaved candidate.
    pub revision: Option<String>,
    pub name: String,
    pub source: DesignSource,
    pub recipe: Recipe,
    pub resolved: ResolvedDesign,
}

/// Where a staged candidate is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreviewScope {
    /// Only the Design Lab's specimens (the default).
    #[default]
    Specimen,
    /// The whole workbench, by explicit choice.
    Workbench,
}

/// A validated, resolved candidate that is not saved or active.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignCandidate {
    pub scope: PreviewScope,
    /// The active revision when the candidate was staged.
    pub base: Option<String>,
    pub design: EffectiveDesign,
}

/// The active revision failed to resolve when it was loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignRecovery {
    pub failed: String,
    pub reason: String,
    /// What is shown instead: a revision id, or `None` for the built-in theme.
    pub showing: Option<String>,
}

/// Resolve `recipe` with the host's environment, as a refusal on failure.
pub fn resolve_recipe(
    recipe: &Recipe,
    options: &ResolveOptions,
) -> Result<ResolvedDesign, DesignRefusal> {
    recipe
        .resolve(options, &Limits::default())
        .map_err(|e| DesignRefusal::Invalid(e.to_string()))
}

/// Resolve a stored revision after checking its content id.
pub fn resolve_revision(
    revision: &Revision,
    options: &ResolveOptions,
) -> Result<ResolvedDesign, DesignRefusal> {
    revision
        .verify()
        .map_err(|e| DesignRefusal::Invalid(e.to_string()))?;
    resolve_recipe(&revision.recipe, options)
}

/// Corner radius in logical pixels for shapes that have one.
#[must_use]
pub fn corner_radius(shape: &dl::geometry::Shape) -> Option<f64> {
    use dl::geometry::Shape;
    match shape {
        Shape::RoundedRect { radius }
        | Shape::ContinuousRect { radius, .. }
        | Shape::TruncatedSuperellipse { radius, .. } => Some(*radius),
        Shape::Inset { base, amount } => corner_radius(base).map(|r| (r - amount).max(0.0)),
        Shape::Transform { base, .. } => corner_radius(base),
        _ => None,
    }
}
