//! Panel layout persistence separating placement lifecycle from resource/process
//! lifetimes and preserving unknown future panel descriptors (`PTD-018`, `PTD-AT-10`, `PTD-P09`).

use crate::ids::{EnvironmentId, PlacementId, ResourceRef};
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Known native Layer 1 panel kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownPanelKind {
    Conversation,
    Terminal,
    DiffReview,
    Settings,
    Files,
    GraphWorkbench,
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

/// Durable layout document written atomically to disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersistedPanelLayout {
    pub schema_version: u32,
    pub placements: Vec<PanelPlacement>,
    pub unknown_panels: Vec<UnknownPanelRecord>,
    pub registered_extensions: Vec<String>,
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
        };
        let bytes = serde_json::to_vec_pretty(&persisted)
            .map_err(|err| PanelLayoutError::Json(err.to_string()))?;
        atomic_write(path, &bytes).map_err(|err| PanelLayoutError::Io(err.to_string()))
    }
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
}
