//! Appearance, semantic theme selection, preview/cancel/commit, and lossless
//! web-CSS import/export (`PTD-013`, `PTD-AT-05`, `PTD-P05`).

use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Light, dark, or system-following appearance preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    Light,
    #[default]
    Dark,
    System,
}

impl AppearanceMode {
    /// Parse a case-insensitive mode name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "system" | "match_system" => Some(Self::System),
            _ => None,
        }
    }

    /// Canonical wire/UI identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }
}

/// Application density tier (`gpui-kit-design-guides`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DensityTier {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

/// Semantic token subset supported natively by GPUI Kit themes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SemanticTokenOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_px: Option<u16>,
}

fn default_terminal_font_family() -> String {
    "Menlo".to_string()
}

fn default_terminal_font_size_px() -> f32 {
    12.5
}

/// Durable appearance configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AppearanceConfig {
    pub schema_version: u32,
    pub mode: AppearanceMode,
    pub theme_name: String,
    pub font_family: String,
    pub font_size_px: f32,
    pub mono_font_family: String,
    pub mono_font_size_px: f32,
    #[serde(default = "default_terminal_font_family")]
    pub terminal_font_family: String,
    #[serde(default = "default_terminal_font_size_px")]
    pub terminal_font_size_px: f32,
    pub density: DensityTier,
    pub reduced_motion: bool,
    #[serde(default)]
    pub semantic_overrides: SemanticTokenOverrides,
    /// Unsupported web/T3 CSS fields preserved verbatim for round-trip export (`PTD-013`).
    #[serde(default)]
    pub preserved_web_payload: Map<String, Value>,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            mode: AppearanceMode::Dark,
            theme_name: "Asciinema".to_string(),
            font_family: ".SystemUIFont".to_string(),
            font_size_px: 14.0,
            mono_font_family: "Menlo".to_string(),
            mono_font_size_px: 13.0,
            terminal_font_family: default_terminal_font_family(),
            terminal_font_size_px: default_terminal_font_size_px(),
            density: DensityTier::Standard,
            reduced_motion: false,
            semantic_overrides: SemanticTokenOverrides::default(),
            preserved_web_payload: Map::new(),
        }
    }
}

/// Errors produced when importing, validating, or saving appearance configs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppearanceError {
    #[error("invalid theme JSON: {0}")]
    InvalidJson(String),
    #[error("theme payload must be a JSON object with a non-empty `name`")]
    InvalidSchema,
    #[error("invalid font size `{0}` (must be between 10 and 32)")]
    InvalidFontSize(String),
    #[error("appearance persistence I/O failed: {0}")]
    Io(String),
}

/// Outcome of importing a theme file, reporting both rendered semantic tokens
/// and preserved unsupported web/CSS fields (`PTD-013`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeImportOutcome {
    pub applied_theme_name: String,
    pub rendered_semantic_keys: Vec<String>,
    pub preserved_unsupported_keys: Vec<String>,
}

/// Preview / cancel / commit controller around a durable [`AppearanceConfig`].
#[derive(Debug, Clone)]
pub struct AppearanceStore {
    storage_path: Option<PathBuf>,
    committed: AppearanceConfig,
    preview: Option<AppearanceConfig>,
}

impl Default for AppearanceStore {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl AppearanceStore {
    /// Create an in-memory appearance store with defaults.
    pub fn new_in_memory() -> Self {
        Self {
            storage_path: None,
            committed: AppearanceConfig::default(),
            preview: None,
        }
    }

    /// Open or initialize a disk-backed appearance store.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AppearanceError> {
        let path = path.as_ref().to_path_buf();
        let committed = if path.exists() {
            let bytes = fs::read(&path).map_err(|err| AppearanceError::Io(err.to_string()))?;
            serde_json::from_slice(&bytes)
                .map_err(|err| AppearanceError::InvalidJson(err.to_string()))?
        } else {
            AppearanceConfig::default()
        };
        Ok(Self {
            storage_path: Some(path),
            committed,
            preview: None,
        })
    }

    /// Return the currently effective appearance (active preview if present, else committed).
    pub fn active(&self) -> &AppearanceConfig {
        self.preview.as_ref().unwrap_or(&self.committed)
    }

    /// Return the last durably committed appearance.
    pub fn committed(&self) -> &AppearanceConfig {
        &self.committed
    }

    /// Return whether an uncommitted preview is currently active.
    pub fn is_previewing(&self) -> bool {
        self.preview.is_some()
    }

    /// Begin or update an uncommitted preview without touching disk.
    pub fn begin_preview(&mut self, candidate: AppearanceConfig) -> Result<(), AppearanceError> {
        validate_config(&candidate)?;
        self.preview = Some(candidate);
        Ok(())
    }

    /// Discard any active preview, reverting to the committed appearance.
    pub fn cancel_preview(&mut self) {
        self.preview = None;
    }

    /// Commit the current preview (or an explicit config) durably to disk.
    pub fn commit(&mut self, next: AppearanceConfig) -> Result<(), AppearanceError> {
        validate_config(&next)?;
        self.committed = next;
        self.preview = None;
        self.flush()
    }

    /// Commit the currently active preview, if one exists.
    pub fn commit_preview(&mut self) -> Result<(), AppearanceError> {
        if let Some(candidate) = self.preview.take() {
            self.commit(candidate)?;
        }
        Ok(())
    }

    /// Select mode and theme name immediately and persist durably.
    pub fn select_theme(
        &mut self,
        mode: AppearanceMode,
        theme_name: impl Into<String>,
    ) -> Result<(), AppearanceError> {
        let mut next = self.committed.clone();
        next.mode = mode;
        next.theme_name = theme_name.into();
        self.commit(next)
    }

    /// Reset appearance to built-in defaults and persist.
    pub fn reset_to_defaults(&mut self) -> Result<(), AppearanceError> {
        self.commit(AppearanceConfig::default())
    }

    /// Import a theme JSON payload (supporting T3/web JSON with CSS fields).
    ///
    /// Supported semantic tokens are mapped into `semantic_overrides`; unsupported
    /// CSS or web-specific fields are preserved verbatim in `preserved_web_payload`
    /// and never falsely claimed as rendered (`PTD-013`, `PTD-P05`).
    pub fn import_theme_json(
        &mut self,
        raw_json: &str,
    ) -> Result<ThemeImportOutcome, AppearanceError> {
        let parsed: Value = serde_json::from_str(raw_json)
            .map_err(|err| AppearanceError::InvalidJson(err.to_string()))?;
        let obj = parsed.as_object().ok_or(AppearanceError::InvalidSchema)?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or(AppearanceError::InvalidSchema)?
            .to_string();

        let mut next = self.committed.clone();
        next.theme_name = name.clone();
        if let Some(mode) = obj
            .get("appearance")
            .or_else(|| obj.get("mode"))
            .and_then(Value::as_str)
            .and_then(AppearanceMode::parse)
        {
            next.mode = mode;
        }

        let mut rendered_semantic_keys = Vec::new();
        let mut preserved_unsupported_keys = Vec::new();
        let mut preserved_map = Map::new();

        if let Some(colors) = obj.get("colors").and_then(Value::as_object) {
            let mut overrides = SemanticTokenOverrides::default();
            for (k, v) in colors {
                match (k.as_str(), v.as_str()) {
                    ("background", Some(val)) => {
                        overrides.background = Some(val.to_string());
                        rendered_semantic_keys.push(k.clone());
                    }
                    ("foreground", Some(val)) => {
                        overrides.foreground = Some(val.to_string());
                        rendered_semantic_keys.push(k.clone());
                    }
                    ("primary", Some(val)) => {
                        overrides.primary = Some(val.to_string());
                        rendered_semantic_keys.push(k.clone());
                    }
                    ("accent", Some(val)) => {
                        overrides.accent = Some(val.to_string());
                        rendered_semantic_keys.push(k.clone());
                    }
                    ("border", Some(val)) => {
                        overrides.border = Some(val.to_string());
                        rendered_semantic_keys.push(k.clone());
                    }
                    _ => {
                        preserved_unsupported_keys.push(format!("colors.{k}"));
                        preserved_map.insert(format!("colors.{k}"), v.clone());
                    }
                }
            }
            next.semantic_overrides = overrides;
        }

        for (k, v) in obj {
            if matches!(k.as_str(), "name" | "appearance" | "mode" | "colors") {
                continue;
            }
            preserved_unsupported_keys.push(k.clone());
            preserved_map.insert(k.clone(), v.clone());
        }

        next.preserved_web_payload = preserved_map;
        self.commit(next)?;

        Ok(ThemeImportOutcome {
            applied_theme_name: name,
            rendered_semantic_keys,
            preserved_unsupported_keys,
        })
    }

    /// Export the current appearance including both supported semantic tokens and
    /// any preserved unsupported web/CSS payload without data loss.
    pub fn export_theme_json(&self) -> Result<String, AppearanceError> {
        let cfg = self.active();
        let mut root = Map::new();
        root.insert("name".into(), Value::String(cfg.theme_name.clone()));
        root.insert(
            "appearance".into(),
            Value::String(cfg.mode.as_str().to_string()),
        );

        let mut colors = Map::new();
        if let Some(bg) = &cfg.semantic_overrides.background {
            colors.insert("background".into(), Value::String(bg.clone()));
        }
        if let Some(fg) = &cfg.semantic_overrides.foreground {
            colors.insert("foreground".into(), Value::String(fg.clone()));
        }
        if let Some(primary) = &cfg.semantic_overrides.primary {
            colors.insert("primary".into(), Value::String(primary.clone()));
        }
        if let Some(accent) = &cfg.semantic_overrides.accent {
            colors.insert("accent".into(), Value::String(accent.clone()));
        }
        if let Some(border) = &cfg.semantic_overrides.border {
            colors.insert("border".into(), Value::String(border.clone()));
        }

        for (k, v) in &cfg.preserved_web_payload {
            if let Some(color_key) = k.strip_prefix("colors.") {
                colors.insert(color_key.to_string(), v.clone());
            } else {
                root.insert(k.clone(), v.clone());
            }
        }
        if !colors.is_empty() {
            root.insert("colors".into(), Value::Object(colors));
        }

        serde_json::to_string_pretty(&Value::Object(root))
            .map_err(|err| AppearanceError::InvalidJson(err.to_string()))
    }

    fn flush(&self) -> Result<(), AppearanceError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.committed)
            .map_err(|err| AppearanceError::Io(err.to_string()))?;
        atomic_write(path, &bytes).map_err(|err| AppearanceError::Io(err.to_string()))
    }
}

fn validate_config(cfg: &AppearanceConfig) -> Result<(), AppearanceError> {
    if !(10.0..=32.0).contains(&cfg.font_size_px) {
        return Err(AppearanceError::InvalidFontSize(
            cfg.font_size_px.to_string(),
        ));
    }
    if !(10.0..=32.0).contains(&cfg.mono_font_size_px) {
        return Err(AppearanceError::InvalidFontSize(
            cfg.mono_font_size_px.to_string(),
        ));
    }
    if !(10.0..=32.0).contains(&cfg.terminal_font_size_px) {
        return Err(AppearanceError::InvalidFontSize(
            cfg.terminal_font_size_px.to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn import_preserves_unsupported_css_without_claiming_it_rendered() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("appearance.json");
        let mut store = AppearanceStore::open(&path).expect("open");

        let raw = r##"{
            "name": "acceptance-dark",
            "appearance": "dark",
            "colors": {
                "background": "#101214",
                "foreground": "#f0f2f4",
                "custom-gradient-stop": "linear-gradient(90deg, red, blue)"
            },
            "css": ".t3-sidebar { backdrop-filter: blur(18px); }"
        }"##;

        let outcome = store.import_theme_json(raw).expect("import valid theme");
        assert_eq!(outcome.applied_theme_name, "acceptance-dark");
        assert!(
            outcome
                .rendered_semantic_keys
                .contains(&"background".to_string())
        );
        assert!(
            outcome
                .preserved_unsupported_keys
                .contains(&"css".to_string())
        );
        assert!(
            outcome
                .preserved_unsupported_keys
                .contains(&"colors.custom-gradient-stop".to_string())
        );

        // Reopen from disk and export: unsupported CSS must survive unchanged.
        let reopened = AppearanceStore::open(&path).expect("reopen");
        assert_eq!(reopened.active().theme_name, "acceptance-dark");
        let exported: Value =
            serde_json::from_str(&reopened.export_theme_json().expect("export")).expect("json");
        assert_eq!(
            exported["css"].as_str(),
            Some(".t3-sidebar { backdrop-filter: blur(18px); }")
        );
        assert_eq!(
            exported["colors"]["custom-gradient-stop"].as_str(),
            Some("linear-gradient(90deg, red, blue)")
        );
    }

    #[test]
    fn invalid_import_and_preview_cancel_retain_prior_usable_theme() {
        let mut store = AppearanceStore::new_in_memory();
        store
            .select_theme(AppearanceMode::Dark, "Asciinema")
            .expect("select");
        assert!(store.import_theme_json("{not json").is_err());
        assert_eq!(store.active().theme_name, "Asciinema");

        let mut preview = store.committed().clone();
        preview.theme_name = "Temporary".to_string();
        store.begin_preview(preview).expect("preview");
        assert_eq!(store.active().theme_name, "Temporary");

        store.cancel_preview();
        assert_eq!(store.active().theme_name, "Asciinema");
    }
}
