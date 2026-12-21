//! Editable, conflict-aware application keybindings with focus-context rules
//! (`P3-06`, `T3-KEYS`).
//!
//! Preserves user customizations across schema upgrades by merging newly added
//! default bindings without overwriting customized or unassigned actions.
//! Context expressions prevent global single-key or workbench shortcuts from
//! hijacking terminal TUIs, editors, or active IME composition.

use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Focus context where a keybinding is permitted to trigger.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BindingContext {
    /// Active across the workbench except when suppressed by IME or TUI key isolation.
    #[default]
    Global,
    /// Active only inside the top-level workbench (not while typing in terminal/editor).
    Workbench,
    /// Active when the composer has focus.
    Composer,
    /// Active when the files/editor view has focus.
    Editor,
    /// Active when a live terminal canvas has focus.
    Terminal,
}

impl BindingContext {
    pub const fn as_gpui_context(self) -> Option<&'static str> {
        match self {
            Self::Global => None,
            Self::Workbench => Some("PlatinumWorkbench"),
            Self::Composer => Some("PlatinumComposer"),
            Self::Editor => Some("PlatinumEditor"),
            Self::Terminal => Some("PlatinumTerminal"),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Workbench => "Workbench",
            Self::Composer => "Composer",
            Self::Editor => "Editor",
            Self::Terminal => "Terminal",
        }
    }
}

/// Built-in default specification for a bindable desktop command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingDefinition {
    pub action_id: String,
    pub label: String,
    pub category: String,
    pub default_chord: String,
    pub context: BindingContext,
}

/// Resolved binding entry (merging default + optional user override).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveKeybinding {
    pub action_id: String,
    pub label: String,
    pub category: String,
    pub default_chord: String,
    /// `None` means explicitly unassigned by the user.
    pub chord: Option<String>,
    pub context: BindingContext,
    pub customized: bool,
}

/// User override persisted in `keybindings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingOverride {
    /// `None` represents an explicit unassignment.
    pub chord: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<BindingContext>,
}

/// Detected shortcut collision between two actions active in overlapping contexts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingConflict {
    pub chord: String,
    pub action_ids: Vec<String>,
    pub context: BindingContext,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedKeybindings {
    schema_version: u32,
    overrides: BTreeMap<String, KeybindingOverride>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeybindingError {
    #[error("unknown action `{0}`")]
    UnknownAction(String),
    #[error("invalid shortcut chord `{0}`")]
    InvalidChord(String),
    #[error("keybindings persistence failed: {0}")]
    Io(String),
}

/// Authoritative editable keybinding store persisted atomically to `keybindings.json`.
#[derive(Debug, Clone)]
pub struct KeybindingStore {
    storage_path: Option<PathBuf>,
    defaults: Vec<KeybindingDefinition>,
    dynamic_definitions: BTreeMap<String, KeybindingDefinition>,
    retired_actions: BTreeSet<String>,
    overrides: BTreeMap<String, KeybindingOverride>,
    quarantined: Option<QuarantinedFile>,
}

impl Default for KeybindingStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl KeybindingStore {
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            defaults: builtin_keybinding_definitions(),
            dynamic_definitions: BTreeMap::new(),
            retired_actions: BTreeSet::new(),
            overrides: BTreeMap::new(),
            quarantined: None,
        }
    }

    /// Open `keybindings.json`. Invalid/corrupt files safely fall back to defaults
    /// without crashing (`T3-KEYS`). Valid personal overrides for dynamic/variant
    /// actions are preserved across restarts (`V2-05`).
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (parsed, quarantined) = load_or_quarantine::<PersistedKeybindings>(&path);
        let mut store = Self::new_in_memory();
        store.storage_path = Some(path);
        store.quarantined = quarantined;
        for (action_id, ov) in parsed.overrides {
            let valid_chord = ov
                .chord
                .as_deref()
                .is_none_or(|c| normalize_chord(c).is_some());
            if !action_id.trim().is_empty() && valid_chord {
                store.overrides.insert(
                    action_id,
                    KeybindingOverride {
                        chord: ov.chord.and_then(|c| normalize_chord(&c)),
                        context: ov.context,
                    },
                );
            }
        }
        store
    }

    /// Register or update a dynamically declared action (from an active panel or variant)
    /// without overwriting any user [`KeybindingOverride`] (`V2-05`).
    pub fn register_dynamic_action(&mut self, mut def: KeybindingDefinition) {
        if !def.default_chord.is_empty()
            && let Some(norm) = normalize_chord(&def.default_chord)
        {
            def.default_chord = norm;
        }
        self.retired_actions.remove(&def.action_id);
        self.dynamic_definitions.insert(def.action_id.clone(), def);
    }

    /// Retire a dynamic action when its owning panel or variant is removed (`BS-019`, `V2-05`).
    /// Preserves any personal override so re-enabling the action restores user shortcuts.
    pub fn retire_dynamic_action(&mut self, action_id: &str) -> bool {
        let removed = self.dynamic_definitions.remove(action_id).is_some();
        self.retired_actions.insert(action_id.to_string());
        removed
    }

    /// Batch-retire dynamic actions owned by a removed panel or superseded variant.
    pub fn retire_dynamic_actions(&mut self, action_ids: &[String]) {
        for id in action_ids {
            self.retire_dynamic_action(id);
        }
    }

    /// Whether `action_id` is currently registered (built-in or active dynamic operation).
    #[must_use]
    pub fn is_action_registered(&self, action_id: &str) -> bool {
        self.defaults.iter().any(|d| d.action_id == action_id)
            || self.dynamic_definitions.contains_key(action_id)
    }

    /// Whether `action_id` was explicitly retired and is not currently active.
    #[must_use]
    pub fn is_action_retired(&self, action_id: &str) -> bool {
        self.retired_actions.contains(action_id) && !self.is_action_registered(action_id)
    }

    /// List all currently active dynamic action definitions.
    pub fn dynamic_actions(&self) -> Vec<&KeybindingDefinition> {
        self.dynamic_definitions.values().collect()
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Resolve every bindable command (built-in + active dynamic) with its effective chord and customization state.
    pub fn effective_bindings(&self) -> Vec<EffectiveKeybinding> {
        self.defaults
            .iter()
            .chain(self.dynamic_definitions.values())
            .map(|def| {
                if let Some(ov) = self.overrides.get(&def.action_id) {
                    EffectiveKeybinding {
                        action_id: def.action_id.clone(),
                        label: def.label.clone(),
                        category: def.category.clone(),
                        default_chord: def.default_chord.clone(),
                        chord: ov.chord.clone(),
                        context: ov.context.unwrap_or(def.context),
                        customized: true,
                    }
                } else {
                    EffectiveKeybinding {
                        action_id: def.action_id.clone(),
                        label: def.label.clone(),
                        category: def.category.clone(),
                        default_chord: def.default_chord.clone(),
                        chord: if def.default_chord.is_empty() {
                            None
                        } else {
                            Some(def.default_chord.clone())
                        },
                        context: def.context,
                        customized: false,
                    }
                }
            })
            .collect()
    }

    /// Filter bindings by label, action ID, category, or chord.
    pub fn search(&self, query: &str) -> Vec<EffectiveKeybinding> {
        let q = query.trim().to_ascii_lowercase();
        let all = self.effective_bindings();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|b| {
                b.label.to_ascii_lowercase().contains(&q)
                    || b.action_id.to_ascii_lowercase().contains(&q)
                    || b.category.to_ascii_lowercase().contains(&q)
                    || b.chord
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(&q)
            })
            .collect()
    }

    /// Look up the effective human-friendly macOS shortcut hint (e.g. `⌘K`) for an action.
    pub fn display_shortcut(&self, action_id: &str) -> Option<String> {
        self.effective_bindings()
            .into_iter()
            .find(|b| b.action_id == action_id)
            .and_then(|b| b.chord)
            .map(|c| format_chord_macos(&c))
    }

    /// Record a new shortcut chord for an action and persist atomically.
    pub fn set_binding(
        &mut self,
        action_id: &str,
        chord: &str,
        context: Option<BindingContext>,
    ) -> Result<(), KeybindingError> {
        let Some(def) = self
            .defaults
            .iter()
            .chain(self.dynamic_definitions.values())
            .find(|d| d.action_id == action_id)
        else {
            return Err(KeybindingError::UnknownAction(action_id.to_string()));
        };
        let normalized =
            normalize_chord(chord).ok_or_else(|| KeybindingError::InvalidChord(chord.into()))?;
        let target_ctx = context.unwrap_or(def.context);
        if normalized == def.default_chord && target_ctx == def.context {
            self.overrides.remove(action_id);
        } else {
            self.overrides.insert(
                action_id.to_string(),
                KeybindingOverride {
                    chord: Some(normalized),
                    context: Some(target_ctx),
                },
            );
        }
        self.flush()
    }

    /// Explicitly unassign an action so no key triggers it.
    pub fn unassign(&mut self, action_id: &str) -> Result<(), KeybindingError> {
        if !self.is_action_registered(action_id) {
            return Err(KeybindingError::UnknownAction(action_id.to_string()));
        }
        self.overrides.insert(
            action_id.to_string(),
            KeybindingOverride {
                chord: None,
                context: None,
            },
        );
        self.flush()
    }

    /// Reset one action to its default chord and context.
    pub fn reset_action(&mut self, action_id: &str) -> Result<(), KeybindingError> {
        self.overrides.remove(action_id);
        self.flush()
    }

    /// Reset all keybindings to built-in defaults.
    pub fn reset_all(&mut self) -> Result<(), KeybindingError> {
        self.overrides.clear();
        self.flush()
    }

    /// Detect conflicting shortcuts sharing the same chord within overlapping focus contexts.
    pub fn conflicts(&self) -> Vec<KeybindingConflict> {
        let effective = self.effective_bindings();
        let mut by_chord: BTreeMap<String, Vec<&EffectiveKeybinding>> = BTreeMap::new();
        for b in &effective {
            if let Some(ref chord) = b.chord {
                by_chord.entry(chord.clone()).or_default().push(b);
            }
        }
        let mut out = Vec::new();
        for (chord, group) in by_chord {
            if group.len() < 2 {
                continue;
            }
            // Two bindings conflict if either is Global or they share the exact same context.
            for (i, a) in group.iter().enumerate() {
                for b in group.iter().skip(i + 1) {
                    let overlaps = a.context == b.context
                        || a.context == BindingContext::Global
                        || b.context == BindingContext::Global;
                    if overlaps {
                        let ctx = if a.context == b.context {
                            a.context
                        } else {
                            BindingContext::Global
                        };
                        if let Some(existing) = out
                            .iter_mut()
                            .find(|c: &&mut KeybindingConflict| c.chord == chord)
                        {
                            if !existing.action_ids.contains(&a.action_id) {
                                existing.action_ids.push(a.action_id.clone());
                            }
                            if !existing.action_ids.contains(&b.action_id) {
                                existing.action_ids.push(b.action_id.clone());
                            }
                        } else {
                            out.push(KeybindingConflict {
                                chord: chord.clone(),
                                action_ids: vec![a.action_id.clone(), b.action_id.clone()],
                                context: ctx,
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// Check whether an action's chord is allowed to fire given current focus + IME state.
    pub fn should_dispatch(
        &self,
        action_id: &str,
        current_context: BindingContext,
        ime_composing: bool,
    ) -> bool {
        if ime_composing {
            return false;
        }
        let Some(binding) = self
            .effective_bindings()
            .into_iter()
            .find(|b| b.action_id == action_id)
        else {
            return false;
        };
        if binding.chord.is_none() {
            return false;
        }
        // Terminal focus isolates unmodified/ctrl-key chords so TUI apps (`tmux` Ctrl+B, Esc, etc.) win.
        if current_context == BindingContext::Terminal
            && binding.context != BindingContext::Terminal
            && let Some(ref chord) = binding.chord
            && !chord.contains("cmd-")
        {
            return false;
        }
        binding.context == BindingContext::Global || binding.context == current_context
    }

    fn flush(&self) -> Result<(), KeybindingError> {
        let Some(ref path) = self.storage_path else {
            return Ok(());
        };
        let persisted = PersistedKeybindings {
            schema_version: 1,
            overrides: self.overrides.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted)
            .map_err(|e| KeybindingError::Io(e.to_string()))?;
        atomic_write(path, &bytes).map_err(|e| KeybindingError::Io(e.to_string()))
    }
}

/// Normalize a GPUI-style key chord (e.g. `Cmd+Shift+E` -> `cmd-shift-e`).
pub fn normalize_chord(raw: &str) -> Option<String> {
    let cleaned = raw.trim().to_ascii_lowercase().replace('+', "-");
    let parts: Vec<&str> = cleaned.split('-').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    let mut mods = Vec::new();
    let mut key: Option<&str> = None;
    for part in parts {
        match part {
            "cmd" | "super" | "meta" | "mod" => {
                if !mods.contains(&"cmd") {
                    mods.push("cmd");
                }
            }
            "ctrl" | "control" => {
                if !mods.contains(&"ctrl") {
                    mods.push("ctrl");
                }
            }
            "alt" | "opt" | "option" => {
                if !mods.contains(&"alt") {
                    mods.push("alt");
                }
            }
            "shift" => {
                if !mods.contains(&"shift") {
                    mods.push("shift");
                }
            }
            other => {
                if key.is_some() {
                    return None;
                }
                key = Some(other);
            }
        }
    }
    let key = key?;
    mods.sort_unstable();
    let mut ordered = Vec::new();
    for m in ["ctrl", "alt", "shift", "cmd"] {
        if mods.contains(&m) {
            ordered.push(m);
        }
    }
    ordered.push(key);
    Some(ordered.join("-"))
}

/// Format a normalized GPUI chord into macOS glyph display (`cmd-shift-e` -> `⇧⌘E`).
pub fn format_chord_macos(chord: &str) -> String {
    let mut out = String::new();
    for part in chord.split('-') {
        match part {
            "ctrl" => out.push('⌃'),
            "alt" => out.push('⌥'),
            "shift" => out.push('⇧'),
            "cmd" => out.push('⌘'),
            "escape" => out.push_str("Esc"),
            "enter" => out.push('↩'),
            "backspace" => out.push('⌫'),
            "tab" => out.push('⇥'),
            "up" => out.push('↑'),
            "down" => out.push('↓'),
            "left" => out.push('←'),
            "right" => out.push('→'),
            other if other.len() == 1 => out.push_str(&other.to_ascii_uppercase()),
            other => out.push_str(other),
        }
    }
    out
}

pub fn builtin_keybinding_definitions() -> Vec<KeybindingDefinition> {
    let entries = [
        (
            "app.command_palette",
            "Command Palette",
            "General",
            "cmd-k",
            BindingContext::Global,
        ),
        (
            "app.settings",
            "Open Settings",
            "General",
            "cmd-,",
            BindingContext::Global,
        ),
        (
            "app.quit",
            "Quit Platinum",
            "General",
            "cmd-q",
            BindingContext::Global,
        ),
        (
            "thread.new",
            "New Thread",
            "Threads",
            "cmd-n",
            BindingContext::Global,
        ),
        (
            "thread.focus_composer",
            "Focus Composer",
            "Threads",
            "cmd-l",
            BindingContext::Global,
        ),
        (
            "thread.find",
            "Find in Thread",
            "Threads",
            "cmd-f",
            BindingContext::Workbench,
        ),
        (
            "thread.stop",
            "Stop Active Run",
            "Threads",
            "escape",
            BindingContext::Workbench,
        ),
        (
            "thread.cycle_permission_mode",
            "Cycle Permission Mode",
            "Threads",
            "shift-cmd-a",
            BindingContext::Global,
        ),
        (
            "nav.home",
            "Go to Home",
            "Navigation",
            "shift-cmd-h",
            BindingContext::Global,
        ),
        (
            "nav.devices",
            "Devices & Runtimes Map",
            "Navigation",
            "shift-cmd-e",
            BindingContext::Global,
        ),
        (
            "view.sidebar",
            "Toggle Sidebar",
            "Panels",
            "cmd-b",
            BindingContext::Global,
        ),
        (
            "view.files",
            "Toggle Files & Editor",
            "Panels",
            "cmd-e",
            BindingContext::Global,
        ),
        (
            "view.terminal",
            "Toggle Terminal",
            "Panels",
            "cmd-j",
            BindingContext::Global,
        ),
        (
            "view.review",
            "Toggle Code Review",
            "Panels",
            "cmd-d",
            BindingContext::Global,
        ),
        (
            "view.theme_mode",
            "Toggle Light / Dark",
            "Appearance",
            "shift-cmd-t",
            BindingContext::Global,
        ),
        (
            "view.refresh",
            "Refresh Workspace",
            "General",
            "cmd-r",
            BindingContext::Global,
        ),
        (
            "view.close_panel",
            "Close Active Panel",
            "Panels",
            "cmd-w",
            BindingContext::Workbench,
        ),
        (
            "editor.save",
            "Save Active File",
            "Files",
            "cmd-s",
            BindingContext::Global,
        ),
    ];
    entries
        .into_iter()
        .map(
            |(action_id, label, category, default_chord, context)| KeybindingDefinition {
                action_id: action_id.to_string(),
                label: label.to_string(),
                category: category.to_string(),
                default_chord: normalize_chord(default_chord)
                    .unwrap_or_else(|| default_chord.to_string()),
                context,
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn keybindings_persist_detect_conflicts_and_guard_ime_and_tui() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("keybindings.json");
        let mut store = KeybindingStore::open(&path);
        assert!(store.conflicts().is_empty());
        assert_eq!(
            store.display_shortcut("app.command_palette").as_deref(),
            Some("⌘K")
        );

        // Bind view.files to cmd-k to provoke a real conflict.
        store
            .set_binding("view.files", "Cmd+K", Some(BindingContext::Global))
            .expect("set binding");
        let conflicts = store.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert!(
            conflicts[0]
                .action_ids
                .contains(&"app.command_palette".to_string())
        );
        assert!(conflicts[0].action_ids.contains(&"view.files".to_string()));

        // Reopen from disk and confirm persistence.
        let mut reopened = KeybindingStore::open(&path);
        assert_eq!(reopened.conflicts().len(), 1);

        // IME blocks all shortcuts; Terminal isolates non-Cmd bindings like Escape.
        assert!(!reopened.should_dispatch("thread.new", BindingContext::Global, true));
        assert!(!reopened.should_dispatch("thread.stop", BindingContext::Terminal, false));
        assert!(reopened.should_dispatch("thread.stop", BindingContext::Workbench, false));

        // Reset resolves conflict cleanly.
        reopened.reset_action("view.files").expect("reset");
        assert!(reopened.conflicts().is_empty());

        // Unassign works cleanly.
        reopened.unassign("view.refresh").expect("unassign");
        assert_eq!(reopened.display_shortcut("view.refresh"), None);
    }

    #[test]
    fn corrupt_keybindings_file_falls_back_safely_to_defaults() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("keybindings.json");
        fs::write(&path, b"{corrupt json").expect("write");
        let store = KeybindingStore::open(&path);
        assert!(store.quarantined().is_some());
        assert_eq!(
            store.display_shortcut("app.command_palette").as_deref(),
            Some("⌘K")
        );
    }

    #[test]
    fn dynamic_variant_actions_preserve_user_overrides_and_retire_cleanly() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("keybindings.json");
        let mut store = KeybindingStore::open(&path);

        store.register_dynamic_action(KeybindingDefinition {
            action_id: "review.attach".to_string(),
            label: "Attach Review Reference".to_string(),
            category: "Review".to_string(),
            default_chord: "shift-cmd-y".to_string(),
            context: BindingContext::Workbench,
        });
        assert!(store.is_action_registered("review.attach"));
        store
            .set_binding("review.attach", "Cmd+Shift+U", Some(BindingContext::Global))
            .expect("customize dynamic shortcut");
        assert_eq!(
            store.display_shortcut("review.attach").as_deref(),
            Some("⇧⌘U")
        );

        // Re-registering on variant update MUST preserve user override.
        store.register_dynamic_action(KeybindingDefinition {
            action_id: "review.attach".to_string(),
            label: "Attach Typed Reference".to_string(),
            category: "Review".to_string(),
            default_chord: "shift-cmd-y".to_string(),
            context: BindingContext::Workbench,
        });
        assert_eq!(
            store.display_shortcut("review.attach").as_deref(),
            Some("⇧⌘U")
        );

        // Retiring removes it from active bindings and marks it retired.
        assert!(store.retire_dynamic_action("review.attach"));
        assert!(!store.is_action_registered("review.attach"));
        assert!(store.is_action_retired("review.attach"));
        assert_eq!(store.display_shortcut("review.attach"), None);

        // Reopening from disk preserves the user override when the action returns.
        let mut reopened = KeybindingStore::open(&path);
        reopened.register_dynamic_action(KeybindingDefinition {
            action_id: "review.attach".to_string(),
            label: "Attach Typed Reference".to_string(),
            category: "Review".to_string(),
            default_chord: "shift-cmd-y".to_string(),
            context: BindingContext::Workbench,
        });
        assert_eq!(
            reopened.display_shortcut("review.attach").as_deref(),
            Some("⇧⌘U")
        );
    }
}
