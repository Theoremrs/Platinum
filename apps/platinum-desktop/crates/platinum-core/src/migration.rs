//! Atomic, idempotent legacy preference migration preserving browser/profile/note data
//! byte-for-byte (`PTD-023`, `PTD-P04`).

use crate::appearance::AppearanceMode;
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Current Platinum Desktop namespace directory under Application Support/Platinum.
pub const DESKTOP_NAMESPACE: &str = "platinum-desktop-v1";

/// Legacy browser/profile files that MUST NEVER be modified or deleted by Desktop migration.
pub const PRESERVED_LEGACY_ENTRIES: &[&str] = &[
    "profile/session.json",
    "profile/pins.json",
    "profile/recents.json",
    "profile/history.sqlite",
    "profile/bookmarks.json",
];

/// Receipt written atomically when preference migration completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReceipt {
    pub schema_version: u32,
    pub migrated_keys: Vec<String>,
    pub preserved_legacy_hashes: BTreeMap<String, String>,
    pub run_count: u64,
}

/// Errors produced during migration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MigrationError {
    #[error("unsupported newer desktop schema version {found} (max supported: {max_supported})")]
    NewerSchemaUnsupported { found: u32, max_supported: u32 },
    #[error("migration I/O failed: {0}")]
    Io(String),
    #[error("migration parse failed: {0}")]
    Json(String),
}

/// Result of running legacy migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationOutcome {
    pub destination_dir: PathBuf,
    pub receipt: MigrationReceipt,
    pub already_migrated: bool,
}

/// Run idempotent, atomic preference migration from `legacy_app_root` into
/// `legacy_app_root/platinum-desktop-v1/`.
///
/// Legacy browser profiles, session trees, pins, recents, and notes are ONLY read
/// for integrity hashing and NEVER modified, reinterpreted as provider accounts, or
/// deleted (`PTD-023`).
pub fn migrate_legacy_preferences(
    legacy_app_root: impl AsRef<Path>,
) -> Result<MigrationOutcome, MigrationError> {
    let root = legacy_app_root.as_ref();
    let dest = root.join(DESKTOP_NAMESPACE);
    let receipt_path = dest.join("migration-receipt.json");

    if receipt_path.exists() {
        let bytes = fs::read(&receipt_path).map_err(|err| MigrationError::Io(err.to_string()))?;
        let existing: MigrationReceipt =
            serde_json::from_slice(&bytes).map_err(|err| MigrationError::Json(err.to_string()))?;
        if existing.schema_version > 1 {
            return Err(MigrationError::NewerSchemaUnsupported {
                found: existing.schema_version,
                max_supported: 1,
            });
        }
        return Ok(MigrationOutcome {
            destination_dir: dest,
            receipt: existing,
            already_migrated: true,
        });
    }

    fs::create_dir_all(&dest).map_err(|err| MigrationError::Io(err.to_string()))?;

    let mut migrated_keys = Vec::new();
    let legacy_prefs_path = root.join("preferences.json");
    if legacy_prefs_path.exists()
        && let Ok(bytes) = fs::read(&legacy_prefs_path)
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(mode_str) = val.get("appearance").and_then(serde_json::Value::as_str)
        && let Some(mode) = AppearanceMode::parse(mode_str)
    {
        let migrated_appearance = serde_json::json!({
            "schema_version": 1,
            "mode": mode.as_str(),
            "theme_name": if mode == AppearanceMode::Light { "GitHub Sharp" } else { "Asciinema" },
            "font_family": ".SystemUIFont",
            "font_size_px": 14.0,
            "mono_font_family": "Menlo",
            "mono_font_size_px": 13.0,
            "density": "standard",
            "reduced_motion": false
        });
        let appearance_bytes = serde_json::to_vec_pretty(&migrated_appearance)
            .map_err(|err| MigrationError::Json(err.to_string()))?;
        atomic_write(&dest.join("appearance.json"), &appearance_bytes)
            .map_err(|err| MigrationError::Io(err.to_string()))?;
        migrated_keys.push("appearance.mode".to_string());
    }

    let mut preserved_legacy_hashes = BTreeMap::new();
    for rel in PRESERVED_LEGACY_ENTRIES {
        let candidate = root.join(rel);
        if candidate.is_file() {
            let bytes = fs::read(&candidate).map_err(|err| MigrationError::Io(err.to_string()))?;
            let hash = hex_sha256(&bytes);
            preserved_legacy_hashes.insert((*rel).to_string(), hash);
        }
    }

    let receipt = MigrationReceipt {
        schema_version: 1,
        migrated_keys,
        preserved_legacy_hashes,
        run_count: 1,
    };
    let receipt_bytes =
        serde_json::to_vec_pretty(&receipt).map_err(|err| MigrationError::Json(err.to_string()))?;
    atomic_write(&receipt_path, &receipt_bytes)
        .map_err(|err| MigrationError::Io(err.to_string()))?;

    Ok(MigrationOutcome {
        destination_dir: dest,
        receipt,
        already_migrated: false,
    })
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn migration_preserves_legacy_browser_data_and_is_idempotent() {
        let dir = tempdir().expect("tempdir");
        let profile_dir = dir.path().join("profile");
        fs::create_dir_all(&profile_dir).expect("mkdir");
        let session_bytes = b"{\"tabs\":[{\"url\":\"https://example.com\"}]}";
        fs::write(profile_dir.join("session.json"), session_bytes).expect("write session");
        fs::write(
            dir.path().join("preferences.json"),
            br#"{"appearance":"light"}"#,
        )
        .expect("write prefs");

        let first = migrate_legacy_preferences(dir.path()).expect("first migration");
        assert!(!first.already_migrated);
        assert_eq!(first.receipt.migrated_keys, vec!["appearance.mode"]);
        assert_eq!(
            first
                .receipt
                .preserved_legacy_hashes
                .get("profile/session.json"),
            Some(&hex_sha256(session_bytes))
        );
        assert_eq!(
            fs::read(profile_dir.join("session.json")).expect("read session"),
            session_bytes
        );

        let second = migrate_legacy_preferences(dir.path()).expect("second migration");
        assert!(second.already_migrated);
        assert_eq!(second.receipt, first.receipt);
    }

    #[test]
    fn newer_unsupported_schema_returns_explicit_error_without_downgrading() {
        let dir = tempdir().expect("tempdir");
        let dest = dir.path().join(DESKTOP_NAMESPACE);
        fs::create_dir_all(&dest).expect("mkdir");
        fs::write(
            dest.join("migration-receipt.json"),
            br#"{"schema_version":99,"migrated_keys":[],"preserved_legacy_hashes":{},"run_count":1}"#,
        )
        .expect("write newer");

        let err = migrate_legacy_preferences(dir.path()).expect_err("must reject newer schema");
        assert!(matches!(
            err,
            MigrationError::NewerSchemaUnsupported { found: 99, .. }
        ));
    }
}
