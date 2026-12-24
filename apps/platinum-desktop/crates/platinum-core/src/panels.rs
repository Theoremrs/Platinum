//! Panel layout persistence separating placement lifecycle from resource/process
//! lifetimes and preserving unknown future panel descriptors (`PTD-018`, `PTD-AT-10`, `PTD-P09`).

use crate::ids::{EnvironmentId, PlacementId, ResourceRef};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Minimum vertical clearance preserved for the thread composer during reflow (`BS-019`).
pub const MIN_COMPOSER_CLEARANCE_PX: f32 = 72.0;
/// Standard narrow viewport width verified during optional-panel reflow (`BS-019`).
pub const NARROW_VIEWPORT_WIDTH_PX: f32 = 640.0;
/// Standard wide viewport width verified during optional-panel reflow (`BS-019`).
pub const WIDE_VIEWPORT_WIDTH_PX: f32 = 1440.0;
/// Default viewport height used for layout geometry calculation.
pub const DEFAULT_VIEWPORT_HEIGHT_PX: f32 = 900.0;

/// Known native Layer 1 panel kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownPanelKind {
    Conversation,
    Terminal,
    DiffReview,
    Settings,
    Files,
}

/// Persisted descriptor for an unregistered / future panel kind (`PTD-018`, `PTD-AT-10`).
///
/// Field names match the serialized layout contract verbatim so unknown panels
/// survive open/save/restart without loss.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownPanelRecord {
    pub id: String,
    pub kind: String,
    pub revision: u64,
    pub payload: Value,
}

/// Active panel placement in the native dock.
///
/// Closing a placement removes only the view placement; it NEVER deletes the
/// referenced resource, stops an active run, or kills a PTY (`PTD-018`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelPlacement {
    pub placement_id: PlacementId,
    pub environment_id: EnvironmentId,
    pub resource_ref: ResourceRef,
    pub kind: KnownPanelKind,
    pub title: String,
    pub open: bool,
}

/// Declared command or operation owned by a placed panel (`V2-05`, `BS-019`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredActionDescriptor {
    pub action_id: String,
    pub label: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_chord: Option<String>,
    pub owner_placement_id: PlacementId,
    pub role_id: String,
}

/// Role, responsive layout, accessibility focus, and owned-action metadata for one placement (`BS-019`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelRoleSpec {
    pub role_id: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default = "default_min_width_px")]
    pub min_width_px: f32,
    #[serde(default = "default_preferred_width_px")]
    pub preferred_width_px: f32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default)]
    pub reading_order: u32,
    #[serde(default)]
    pub focus_destination: String,
    #[serde(default)]
    pub theme_revision: String,
    #[serde(default)]
    pub owned_actions: Vec<DeclaredActionDescriptor>,
}

fn default_min_width_px() -> f32 {
    240.0
}

fn default_preferred_width_px() -> f32 {
    420.0
}

/// Computed layout rectangle for one open panel after reflow (`BS-019`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelRect {
    pub placement_id: PlacementId,
    pub role_id: String,
    pub x_px: f32,
    pub y_px: f32,
    pub width_px: f32,
    pub height_px: f32,
    pub reading_order: u32,
    pub focus_destination: String,
    pub clipped: bool,
}

/// Reflowed viewport geometry guaranteeing non-overlap, unclipped panels, composer clearance,
/// and deterministic keyboard focus transfer (`BS-019`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReflowGeometry {
    pub viewport_width_px: f32,
    pub viewport_height_px: f32,
    pub panels: Vec<PanelRect>,
    pub composer_clearance_px: f32,
    pub focus_chain: Vec<String>,
    pub next_focus: String,
    pub has_overlap: bool,
    pub has_clipped_controls: bool,
}

/// Pending removal of a required role held in staged state until a compatible substitute is supplied (`BS-019`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPanelRemoval {
    pub placement_id: PlacementId,
    pub role_id: String,
    pub reason: String,
}

/// Outcome of requesting panel removal through [`PanelLayoutStore::remove_panel_with_policy`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RemovalOutcome {
    /// Optional panel removed (or required role atomically replaced by a compatible substitute).
    Applied {
        placement_id: PlacementId,
        retired_actions: Vec<String>,
        next_focus: String,
        geometry_narrow: ReflowGeometry,
        geometry_wide: ReflowGeometry,
    },
    /// Required role had no compatible substitute; active layout root stays untouched and removal is staged.
    Staged {
        placement_id: PlacementId,
        role_id: String,
        reason: String,
    },
    /// Placement ID was not found in the active layout.
    NotFound,
}

/// Durable layout document written atomically to disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersistedPanelLayout {
    pub schema_version: u32,
    pub placements: Vec<PanelPlacement>,
    pub unknown_panels: Vec<UnknownPanelRecord>,
    pub registered_extensions: Vec<String>,
    #[serde(default)]
    pub role_specs: BTreeMap<PlacementId, PanelRoleSpec>,
    #[serde(default)]
    pub staged_removals: Vec<StagedPanelRemoval>,
}

/// Errors produced by panel layout persistence.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PanelLayoutError {
    #[error("panel layout I/O failed: {0}")]
    Io(String),
    #[error("panel layout JSON failed: {0}")]
    Json(String),
}

/// Runtime registry and durable layout store for dock panels.
#[derive(Debug, Clone)]
pub struct PanelLayoutStore {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    placements: BTreeMap<PlacementId, PanelPlacement>,
    unknown_panels: BTreeMap<String, UnknownPanelRecord>,
    registered_extension_kinds: BTreeMap<String, String>,
    role_specs: BTreeMap<PlacementId, PanelRoleSpec>,
    staged_removals: BTreeMap<PlacementId, StagedPanelRemoval>,
    retired_actions: BTreeSet<String>,
}

impl Default for PanelLayoutStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl PanelLayoutStore {
    /// Create an in-memory panel layout store.
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            quarantined: None,
            placements: BTreeMap::new(),
            unknown_panels: BTreeMap::new(),
            registered_extension_kinds: BTreeMap::new(),
            role_specs: BTreeMap::new(),
            staged_removals: BTreeMap::new(),
            retired_actions: BTreeSet::new(),
        }
    }

    /// Open or initialize a disk-backed panel layout store. A damaged file is kept aside
    /// and the store starts empty (see [`load_or_quarantine`]).
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (persisted, quarantined) = load_or_quarantine::<PersistedPanelLayout>(&path);
        let mut store = Self::new_in_memory();
        store.storage_path = Some(path);
        store.quarantined = quarantined;
        for placement in persisted.placements {
            store
                .placements
                .insert(placement.placement_id.clone(), placement);
        }
        for unknown in persisted.unknown_panels {
            store.unknown_panels.insert(unknown.id.clone(), unknown);
        }
        for kind in persisted.registered_extensions {
            store.registered_extension_kinds.insert(kind.clone(), kind);
        }
        store.role_specs = persisted.role_specs;
        for staged in persisted.staged_removals {
            store
                .staged_removals
                .insert(staged.placement_id.clone(), staged);
        }
        store
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Register a known panel placement or reopen it if closed.
    pub fn open_placement(
        &mut self,
        mut placement: PanelPlacement,
    ) -> Result<(), PanelLayoutError> {
        placement.open = true;
        self.placements
            .insert(placement.placement_id.clone(), placement);
        self.flush()
    }

    /// Close a panel placement without affecting its backing resource, run, or PTY.
    pub fn close_placement(
        &mut self,
        placement_id: &PlacementId,
    ) -> Result<bool, PanelLayoutError> {
        let changed = if let Some(entry) = self.placements.get_mut(placement_id) {
            entry.open = false;
            true
        } else {
            false
        };
        if changed {
            self.flush()?;
        }
        Ok(changed)
    }

    /// Reopen an existing closed placement by ID.
    pub fn reopen_placement(
        &mut self,
        placement_id: &PlacementId,
    ) -> Result<bool, PanelLayoutError> {
        let changed = if let Some(entry) = self.placements.get_mut(placement_id) {
            entry.open = true;
            true
        } else {
            false
        };
        if changed {
            self.flush()?;
        }
        Ok(changed)
    }

    /// Close the first open placement of a given [`KnownPanelKind`].
    pub fn close_by_kind(&mut self, kind: &KnownPanelKind) -> Result<bool, PanelLayoutError> {
        let target = self
            .placements
            .values()
            .find(|p| &p.kind == kind && p.open)
            .map(|p| p.placement_id.clone());
        if let Some(id) = target {
            self.close_placement(&id)
        } else {
            Ok(false)
        }
    }

    /// Reopen the first placement of a given [`KnownPanelKind`].
    pub fn reopen_by_kind(&mut self, kind: &KnownPanelKind) -> Result<bool, PanelLayoutError> {
        let target = self
            .placements
            .values()
            .find(|p| &p.kind == kind)
            .map(|p| p.placement_id.clone());
        if let Some(id) = target {
            self.reopen_placement(&id)
        } else {
            Ok(false)
        }
    }

    /// Store an unknown panel descriptor verbatim for forward-compatible persistence.
    pub fn upsert_unknown_panel(
        &mut self,
        record: UnknownPanelRecord,
    ) -> Result<(), PanelLayoutError> {
        self.unknown_panels.insert(record.id.clone(), record);
        self.flush()
    }

    /// Register a dynamic panel provider kind without a central hardcoded switch (`PTD-018`).
    pub fn register_panel_provider(&mut self, kind: impl Into<String>, label: impl Into<String>) {
        self.registered_extension_kinds
            .insert(kind.into(), label.into());
    }

    /// Unregister a previously installed panel provider kind.
    pub fn unregister_panel_provider(&mut self, kind: &str) {
        self.registered_extension_kinds.remove(kind);
    }

    /// Whether an unknown panel record currently lacks a registered provider (`PTD-AT-10`).
    #[must_use]
    pub fn is_panel_unavailable(&self, panel_id: &str) -> bool {
        self.unknown_panels
            .get(panel_id)
            .is_some_and(|rec| !self.registered_extension_kinds.contains_key(&rec.kind))
    }

    /// Whether any preserved unknown panel is currently unavailable.
    #[must_use]
    pub fn has_unavailable_unknown_panels(&self) -> bool {
        self.unknown_panels
            .values()
            .any(|rec| !self.registered_extension_kinds.contains_key(&rec.kind))
    }

    /// Register a panel placement alongside its role, layout, focus, and owned-action policy (`BS-019`).
    pub fn open_placement_with_role(
        &mut self,
        mut placement: PanelPlacement,
        role_spec: PanelRoleSpec,
    ) -> Result<(), PanelLayoutError> {
        placement.open = true;
        for action in &role_spec.owned_actions {
            self.retired_actions.remove(&action.action_id);
        }
        let pid = placement.placement_id.clone();
        self.placements.insert(pid.clone(), placement);
        self.staged_removals.remove(&pid);
        self.role_specs.insert(pid, role_spec);
        self.flush()
    }

    /// Attach or update a [`PanelRoleSpec`] for an existing placement.
    pub fn set_role_spec(
        &mut self,
        placement_id: PlacementId,
        role_spec: PanelRoleSpec,
    ) -> Result<(), PanelLayoutError> {
        for action in &role_spec.owned_actions {
            self.retired_actions.remove(&action.action_id);
        }
        self.role_specs.insert(placement_id, role_spec);
        self.flush()
    }

    /// Read the role metadata attached to a placement, if any.
    pub fn role_spec(&self, placement_id: &PlacementId) -> Option<&PanelRoleSpec> {
        self.role_specs.get(placement_id)
    }

    /// Return all active declared actions owned by currently open placements (zero orphan commands).
    pub fn active_declared_actions(&self) -> Vec<DeclaredActionDescriptor> {
        let mut out = Vec::new();
        for (pid, placement) in &self.placements {
            if !placement.open {
                continue;
            }
            if let Some(spec) = self.role_specs.get(pid) {
                out.extend(spec.owned_actions.iter().cloned());
            }
        }
        out
    }

    /// Whether an action ID was explicitly retired when its owning panel was removed.
    #[must_use]
    pub fn is_action_retired(&self, action_id: &str) -> bool {
        self.retired_actions.contains(action_id)
            && !self
                .active_declared_actions()
                .iter()
                .any(|a| a.action_id == action_id)
    }

    /// Return all staged required-role removals awaiting a compatible substitute (`BS-019`).
    pub fn staged_removals(&self) -> Vec<&StagedPanelRemoval> {
        self.staged_removals.values().collect()
    }

    /// Remove a panel placement enforcing required-role protection, atomic owned-action
    /// retirement, narrow/wide responsive reflow, and deterministic focus transfer (`BS-019`).
    pub fn remove_panel_with_policy(
        &mut self,
        placement_id: &PlacementId,
        substitute: Option<(PanelPlacement, PanelRoleSpec)>,
        active_focus_id: Option<&str>,
    ) -> Result<RemovalOutcome, PanelLayoutError> {
        let Some(existing) = self.placements.get(placement_id).cloned() else {
            return Ok(RemovalOutcome::NotFound);
        };
        let existing_spec = self.role_specs.get(placement_id).cloned();

        if let Some(ref spec) = existing_spec
            && spec.required
        {
            let other_fulfills = self.placements.iter().any(|(pid, p)| {
                pid != placement_id
                    && p.open
                    && self
                        .role_specs
                        .get(pid)
                        .is_some_and(|s| s.role_id == spec.role_id)
            });
            let sub_compatible = substitute
                .as_ref()
                .is_some_and(|(_, sub_spec)| sub_spec.role_id == spec.role_id);

            if !other_fulfills && !sub_compatible {
                let reason = format!(
                    "required role `{}` cannot be removed without a compatible substitute; removal staged",
                    spec.role_id
                );
                self.staged_removals.insert(
                    placement_id.clone(),
                    StagedPanelRemoval {
                        placement_id: placement_id.clone(),
                        role_id: spec.role_id.clone(),
                        reason: reason.clone(),
                    },
                );
                self.flush()?;
                return Ok(RemovalOutcome::Staged {
                    placement_id: placement_id.clone(),
                    role_id: spec.role_id.clone(),
                    reason,
                });
            }
        }

        // Apply compatible substitute first when supplied.
        let mut retained_by_substitute: BTreeSet<String> = BTreeSet::new();
        if let Some((mut sub_placement, sub_spec)) = substitute {
            sub_placement.open = true;
            for action in &sub_spec.owned_actions {
                retained_by_substitute.insert(action.action_id.clone());
                self.retired_actions.remove(&action.action_id);
            }
            let sub_id = sub_placement.placement_id.clone();
            self.placements.insert(sub_id.clone(), sub_placement);
            self.role_specs.insert(sub_id, sub_spec);
        }

        // Remove the target placement and retire all owned actions not re-declared elsewhere.
        self.placements.remove(placement_id);
        self.role_specs.remove(placement_id);
        self.staged_removals.remove(placement_id);

        let still_active_actions: BTreeSet<String> = self
            .active_declared_actions()
            .into_iter()
            .map(|a| a.action_id)
            .collect();
        let mut retired_actions = Vec::new();
        if let Some(spec) = existing_spec {
            for action in spec.owned_actions {
                if !still_active_actions.contains(&action.action_id)
                    && !retained_by_substitute.contains(&action.action_id)
                {
                    self.retired_actions.insert(action.action_id.clone());
                    retired_actions.push(action.action_id);
                }
            }
        }

        let removed_focus = format!("panel:{}", existing.placement_id.as_str());
        let focus_hint = active_focus_id.filter(|f| *f != removed_focus);
        let geometry_narrow = self.compute_reflow_geometry(
            NARROW_VIEWPORT_WIDTH_PX,
            DEFAULT_VIEWPORT_HEIGHT_PX,
            focus_hint,
        );
        let geometry_wide = self.compute_reflow_geometry(
            WIDE_VIEWPORT_WIDTH_PX,
            DEFAULT_VIEWPORT_HEIGHT_PX,
            focus_hint,
        );
        let next_focus = geometry_wide.next_focus.clone();

        self.flush()?;
        Ok(RemovalOutcome::Applied {
            placement_id: placement_id.clone(),
            retired_actions,
            next_focus,
            geometry_narrow,
            geometry_wide,
        })
    }

    /// Compute non-overlapping, unclipped responsive panel geometry and keyboard focus
    /// order at `viewport_width_px` x `viewport_height_px`, always preserving
    /// `composer_clearance_px >= 64.0` (`BS-019`).
    #[must_use]
    pub fn compute_reflow_geometry(
        &self,
        viewport_width_px: f32,
        viewport_height_px: f32,
        active_focus: Option<&str>,
    ) -> ReflowGeometry {
        let composer_clearance_px = MIN_COMPOSER_CLEARANCE_PX;
        let usable_height = (viewport_height_px - composer_clearance_px).max(120.0);

        let mut open_entries: Vec<(&PanelPlacement, PanelRoleSpec)> = self
            .placements
            .values()
            .filter(|p| p.open)
            .map(|p| {
                let spec = self
                    .role_specs
                    .get(&p.placement_id)
                    .cloned()
                    .unwrap_or_else(|| PanelRoleSpec {
                        role_id: format!("platinum.panel.{:?}", p.kind).to_ascii_lowercase(),
                        required: matches!(p.kind, KnownPanelKind::Conversation),
                        min_width_px: 240.0,
                        preferred_width_px: 420.0,
                        priority: 10,
                        reading_order: 10,
                        focus_destination: format!("panel:{}", p.placement_id.as_str()),
                        theme_revision: "default".to_string(),
                        owned_actions: Vec::new(),
                    });
                (p, spec)
            })
            .collect();

        open_entries.sort_by(|(pa, sa), (pb, sb)| {
            sa.reading_order
                .cmp(&sb.reading_order)
                .then_with(|| pa.placement_id.cmp(&pb.placement_id))
        });

        let total_min_width: f32 = open_entries.iter().map(|(_, s)| s.min_width_px).sum();
        let use_horizontal = viewport_width_px >= 900.0 && total_min_width <= viewport_width_px;

        let mut panels = Vec::with_capacity(open_entries.len());
        if use_horizontal && !open_entries.is_empty() {
            let extra_space = (viewport_width_px - total_min_width).max(0.0);
            let pref_excess_sum: f32 = open_entries
                .iter()
                .map(|(_, s)| (s.preferred_width_px - s.min_width_px).max(0.0))
                .sum();

            let mut cursor_x = 0.0f32;
            let count = open_entries.len();
            for (ix, (placement, spec)) in open_entries.iter().enumerate() {
                let w = if ix + 1 == count {
                    (viewport_width_px - cursor_x).max(spec.min_width_px)
                } else if pref_excess_sum > 0.0 {
                    let share =
                        (spec.preferred_width_px - spec.min_width_px).max(0.0) / pref_excess_sum;
                    spec.min_width_px + extra_space * share
                } else {
                    viewport_width_px / count as f32
                };
                let focus_dest = if spec.focus_destination.is_empty() {
                    format!("panel:{}", placement.placement_id.as_str())
                } else {
                    spec.focus_destination.clone()
                };
                panels.push(PanelRect {
                    placement_id: placement.placement_id.clone(),
                    role_id: spec.role_id.clone(),
                    x_px: cursor_x,
                    y_px: 0.0,
                    width_px: w,
                    height_px: usable_height,
                    reading_order: spec.reading_order,
                    focus_destination: focus_dest,
                    clipped: w + 0.5 < spec.min_width_px.min(viewport_width_px),
                });
                cursor_x += w;
            }
        } else if !open_entries.is_empty() {
            // Narrow or constrained viewport: stack vertically in reading order so nothing clips.
            let count = open_entries.len();
            let row_height = (usable_height / count as f32).max(80.0);
            let mut cursor_y = 0.0f32;
            for (placement, spec) in &open_entries {
                let focus_dest = if spec.focus_destination.is_empty() {
                    format!("panel:{}", placement.placement_id.as_str())
                } else {
                    spec.focus_destination.clone()
                };
                panels.push(PanelRect {
                    placement_id: placement.placement_id.clone(),
                    role_id: spec.role_id.clone(),
                    x_px: 0.0,
                    y_px: cursor_y,
                    width_px: viewport_width_px,
                    height_px: row_height,
                    reading_order: spec.reading_order,
                    focus_destination: focus_dest,
                    clipped: false,
                });
                cursor_y += row_height;
            }
        }

        let mut focus_chain: Vec<String> =
            panels.iter().map(|r| r.focus_destination.clone()).collect();
        if !focus_chain.iter().any(|f| f == "composer") {
            focus_chain.push("composer".to_string());
        }
        let next_focus = active_focus
            .filter(|f| focus_chain.iter().any(|c| c == f))
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                focus_chain
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "composer".to_string())
            });

        let has_overlap = panels_overlap(&panels);
        let has_clipped_controls = panels.iter().any(|p| p.clipped);

        ReflowGeometry {
            viewport_width_px,
            viewport_height_px,
            panels,
            composer_clearance_px,
            focus_chain,
            next_focus,
            has_overlap,
            has_clipped_controls,
        }
    }

    /// Read all placements.
    pub fn placements(&self) -> impl Iterator<Item = &PanelPlacement> {
        self.placements.values()
    }

    /// Read all unknown panel records.
    pub fn unknown_panels(&self) -> impl Iterator<Item = &UnknownPanelRecord> {
        self.unknown_panels.values()
    }

    /// Read one unknown panel record by ID.
    pub fn unknown_panel(&self, id: &str) -> Option<&UnknownPanelRecord> {
        self.unknown_panels.get(id)
    }

    fn flush(&self) -> Result<(), PanelLayoutError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        let persisted = PersistedPanelLayout {
            schema_version: 1,
            placements: self.placements.values().cloned().collect(),
            unknown_panels: self.unknown_panels.values().cloned().collect(),
            registered_extensions: self.registered_extension_kinds.keys().cloned().collect(),
            role_specs: self.role_specs.clone(),
            staged_removals: self.staged_removals.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted)
            .map_err(|err| PanelLayoutError::Json(err.to_string()))?;
        atomic_write(path, &bytes).map_err(|err| PanelLayoutError::Io(err.to_string()))
    }
}

fn panels_overlap(rects: &[PanelRect]) -> bool {
    for (i, a) in rects.iter().enumerate() {
        for b in rects.iter().skip(i + 1) {
            let x_overlap =
                a.x_px < b.x_px + b.width_px - 0.5 && b.x_px < a.x_px + a.width_px - 0.5;
            let y_overlap =
                a.y_px < b.y_px + b.height_px - 0.5 && b.y_px < a.y_px + a.height_px - 0.5;
            if x_overlap && y_overlap {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn unknown_panel_survives_restart_and_reports_unavailable_until_provider_returns() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("panels.json");

        let unknown = UnknownPanelRecord {
            id: "future-1".into(),
            kind: "unity.scene.v9".into(),
            revision: 7,
            payload: json!({"resource": "object:scene", "custom": [1, {"x": "kept"}]}),
        };

        let mut store = PanelLayoutStore::open(&path);
        store
            .upsert_unknown_panel(unknown.clone())
            .expect("save unknown");
        assert!(store.is_panel_unavailable("future-1"));

        let mut reopened = PanelLayoutStore::open(&path);
        assert_eq!(reopened.unknown_panel("future-1"), Some(&unknown));
        assert!(reopened.is_panel_unavailable("future-1"));

        reopened.register_panel_provider("unity.scene.v9", "Unity Scene");
        assert!(!reopened.is_panel_unavailable("future-1"));
    }

    #[test]
    fn bs_019_optional_panel_removal_retires_actions_and_reflows_narrow_and_wide() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("panels.json");
        let mut store = PanelLayoutStore::open(&path);

        let conv_id = PlacementId::new("placement-conv");
        let review_id = PlacementId::new("placement-review");
        let inspector_id = PlacementId::new("placement-optional-inspector");

        store
            .open_placement_with_role(
                PanelPlacement {
                    placement_id: conv_id.clone(),
                    environment_id: EnvironmentId::new("local"),
                    resource_ref: ResourceRef::new("theorem.thread/main"),
                    kind: KnownPanelKind::Conversation,
                    title: "Conversation".to_string(),
                    open: true,
                },
                PanelRoleSpec {
                    role_id: "theorem.conversation".to_string(),
                    required: true,
                    min_width_px: 360.0,
                    preferred_width_px: 640.0,
                    priority: 1,
                    reading_order: 1,
                    focus_destination: "composer".to_string(),
                    theme_revision: "sunset-1".to_string(),
                    owned_actions: vec![],
                },
            )
            .expect("open conv");

        store
            .open_placement_with_role(
                PanelPlacement {
                    placement_id: review_id.clone(),
                    environment_id: EnvironmentId::new("local"),
                    resource_ref: ResourceRef::new("theorem.review/main"),
                    kind: KnownPanelKind::DiffReview,
                    title: "Review".to_string(),
                    open: true,
                },
                PanelRoleSpec {
                    role_id: "theorem.code.review".to_string(),
                    required: false,
                    min_width_px: 300.0,
                    preferred_width_px: 420.0,
                    priority: 2,
                    reading_order: 2,
                    focus_destination: "review-list".to_string(),
                    theme_revision: "sunset-1".to_string(),
                    owned_actions: vec![DeclaredActionDescriptor {
                        action_id: "review.refresh".to_string(),
                        label: "Refresh Review".to_string(),
                        category: "Review".to_string(),
                        default_chord: Some("cmd-r".to_string()),
                        owner_placement_id: review_id,
                        role_id: "theorem.code.review".to_string(),
                    }],
                },
            )
            .expect("open review");

        store
            .open_placement_with_role(
                PanelPlacement {
                    placement_id: inspector_id.clone(),
                    environment_id: EnvironmentId::new("local"),
                    resource_ref: ResourceRef::new("theorem.inspector/opt"),
                    kind: KnownPanelKind::Files,
                    title: "Inspector".to_string(),
                    open: true,
                },
                PanelRoleSpec {
                    role_id: "theorem.optional.inspector".to_string(),
                    required: false,
                    min_width_px: 240.0,
                    preferred_width_px: 320.0,
                    priority: 3,
                    reading_order: 3,
                    focus_destination: "inspector-tree".to_string(),
                    theme_revision: "sunset-1".to_string(),
                    owned_actions: vec![DeclaredActionDescriptor {
                        action_id: "inspector.pin".to_string(),
                        label: "Pin Inspector".to_string(),
                        category: "Inspector".to_string(),
                        default_chord: Some("shift-cmd-p".to_string()),
                        owner_placement_id: inspector_id.clone(),
                        role_id: "theorem.optional.inspector".to_string(),
                    }],
                },
            )
            .expect("open inspector");

        let outcome = store
            .remove_panel_with_policy(&inspector_id, None, Some("inspector-tree"))
            .expect("remove optional");
        match outcome {
            RemovalOutcome::Applied {
                retired_actions,
                next_focus,
                geometry_narrow,
                geometry_wide,
                ..
            } => {
                assert_eq!(retired_actions, vec!["inspector.pin".to_string()]);
                assert!(store.is_action_retired("inspector.pin"));
                assert!(
                    !store
                        .active_declared_actions()
                        .iter()
                        .any(|a| a.action_id == "inspector.pin"),
                    "zero orphan commands may remain"
                );
                assert_eq!(next_focus, "composer");
                assert!(!geometry_narrow.has_overlap);
                assert!(!geometry_narrow.has_clipped_controls);
                assert!(geometry_narrow.composer_clearance_px >= 64.0);
                assert!(!geometry_wide.has_overlap);
                assert!(!geometry_wide.has_clipped_controls);
                assert!(geometry_wide.composer_clearance_px >= 64.0);
                assert_eq!(geometry_wide.panels.len(), 2);
            }
            other => panic!("expected Applied removal, got {other:?}"),
        }

        // Removing required role without substitute MUST keep live root untouched and stage removal.
        let staged = store
            .remove_panel_with_policy(&conv_id, None, Some("composer"))
            .expect("stage required");
        assert!(matches!(
            staged,
            RemovalOutcome::Staged {
                ref role_id,
                ..
            } if role_id == "theorem.conversation"
        ));
        assert!(
            store
                .placements()
                .any(|p| p.placement_id == conv_id && p.open),
            "required role must remain active while staged"
        );
        assert_eq!(store.staged_removals().len(), 1);

        // Supplying a compatible substitute commits the replacement cleanly.
        let sub_id = PlacementId::new("placement-conv-v2");
        let replaced = store
            .remove_panel_with_policy(
                &conv_id,
                Some((
                    PanelPlacement {
                        placement_id: sub_id.clone(),
                        environment_id: EnvironmentId::new("local"),
                        resource_ref: ResourceRef::new("theorem.thread/main"),
                        kind: KnownPanelKind::Conversation,
                        title: "Conversation v2".to_string(),
                        open: true,
                    },
                    PanelRoleSpec {
                        role_id: "theorem.conversation".to_string(),
                        required: true,
                        min_width_px: 360.0,
                        preferred_width_px: 640.0,
                        priority: 1,
                        reading_order: 1,
                        focus_destination: "composer".to_string(),
                        theme_revision: "sunset-1".to_string(),
                        owned_actions: vec![],
                    },
                )),
                Some("composer"),
            )
            .expect("commit required substitute");
        assert!(matches!(replaced, RemovalOutcome::Applied { .. }));
        assert!(store.staged_removals().is_empty());
        assert!(
            store
                .placements()
                .any(|p| p.placement_id == sub_id && p.open)
        );
    }
}
