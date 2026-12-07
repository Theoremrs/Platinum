//! Canonical three-domain file root identity, revision-bound agent file context,
//! and non-destructive file catalog contracts (`P3-07`, `P3-08`, `P3-AT-18`, `P3-AT-19`).
//!
//! Enforces explicit separation between:
//! - `ProjectCheckout`: Git checkout / IDE workspace owned by `theorem-ide-runtime` / host
//! - `TheoremVault`: Tenant vault / AgentFS owned by `theorem-files`
//! - `PersonalFolder`: Explicitly added ordinary OS directory (cataloged without copying
//!   or turning it into a Git repository)

use crate::ids::EnvironmentId;
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Stable opaque identity for an admitted file root (never conflated with basename).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RootId(pub String);

impl RootId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Which of the three architectural file domains owns a root (`Pass 3 §3.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRootDomain {
    ProjectCheckout,
    TheoremVault,
    PersonalFolder,
}

impl FileRootDomain {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ProjectCheckout => "Project",
            Self::TheoremVault => "Vault",
            Self::PersonalFolder => "Folder",
        }
    }
}

/// One admitted root persisted across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmittedRoot {
    pub root_id: RootId,
    pub environment_id: EnvironmentId,
    pub domain: FileRootDomain,
    pub label: String,
    pub root_path: PathBuf,
    pub read_only: bool,
    pub revoked: bool,
}

/// Explicit mode defining how a file context chip resolves at agent send admission (`P3-08 #4`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileContextMode {
    /// Resolves current live bytes from the admitted owner at send admission.
    LiveReference,
    /// Binds to an owner-retained immutable snapshot blob (exact historical bytes).
    #[default]
    PinnedSnapshot,
    /// Binds to a specific line range captured from the editor or preview.
    SelectedRange,
    /// Explicit user-initiated copy imported into workspace/vault storage.
    ImportedCopy,
}

impl FileContextMode {
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::LiveReference => "Live",
            Self::PinnedSnapshot => "Pinned",
            Self::SelectedRange => "Range",
            Self::ImportedCopy => "Copy",
        }
    }
}

/// Typed 1-based line range for selected-range file attachments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLineRange {
    pub start_line: u32,
    pub end_line: u32,
}

/// Full typed source identity carried on a composer file attachment chip (`P3-08 #3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContextBinding {
    pub environment_id: EnvironmentId,
    pub root_id: RootId,
    pub domain: FileRootDomain,
    pub relative_path: String,
    pub mode: FileContextMode,
    /// Document authority revision observed when attached (if open in document owner).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_revision: Option<u64>,
    /// Lowercase SHA-256 hex digest of bytes observed when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    /// Owner-retained blob ID for `PinnedSnapshot` / `SelectedRange` historical recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_blob_id: Option<String>,
    /// Optional line range when attaching a selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_range: Option<FileLineRange>,
    /// Canonical `theorem.resource-ref/1` key.
    pub resource_ref: String,
}

/// Owner receipt proving exactly what file bytes/revision were admitted to a Theorem run (`P3-AT-18`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmittedContextReceipt {
    pub attachment_id: String,
    pub environment_id: EnvironmentId,
    pub root_id: RootId,
    pub domain: FileRootDomain,
    pub relative_path: String,
    pub mode: FileContextMode,
    pub resolved_sha256: String,
    pub resolved_bytes_len: usize,
    pub resolved_revision: Option<u64>,
    pub line_range: Option<FileLineRange>,
    /// True if live resolution observed newer bytes than when the chip was originally created.
    pub resolved_newer_than_attached: bool,
    pub excerpt_preview: String,
    /// The exact text admitted for the turn. The owner cannot read a client file, so this
    /// travels as the context reference's excerpt; `excerpt_preview` is only for display.
    #[serde(default)]
    pub admitted_text: String,
}

/// One incrementally indexed file entry inside [`FileCatalogIndex`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub environment_id: EnvironmentId,
    pub root_id: RootId,
    pub domain: FileRootDomain,
    pub relative_path: String,
    pub size_bytes: u64,
    pub mtime_ms: u64,
    pub content_sha256: Option<String>,
    /// Bounded searchable snippet (never mutates or copies source bytes).
    pub indexed_snippet: Option<String>,
}

/// Coverage and error summary surfaced honestly in Files/Search UI (`P3-08 #2`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogRootStatus {
    pub indexed_files: usize,
    pub skipped_binary_or_large: usize,
    pub errors: Vec<String>,
    pub stale: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedRoots {
    schema_version: u32,
    roots: Vec<AdmittedRoot>,
}

/// Durable registry of admitted file roots + non-destructive incremental catalog.
#[derive(Debug, Clone, Default)]
pub struct FileRootCatalog {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    roots: BTreeMap<RootId, AdmittedRoot>,
    entries: BTreeMap<(RootId, String), CatalogEntry>,
    statuses: BTreeMap<RootId, CatalogRootStatus>,
}

impl FileRootCatalog {
    pub fn new_in_memory() -> Self {
        Self::default()
    }

    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let mut catalog = Self::new_in_memory();
        let (parsed, quarantined) = load_or_quarantine::<PersistedRoots>(&path);
        catalog.storage_path = Some(path);
        catalog.quarantined = quarantined;
        for root in parsed.roots {
            if !root.revoked {
                catalog.roots.insert(root.root_id.clone(), root);
            }
        }
        catalog
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Admit or update a root (idempotent by `(environment_id, canonical_path, domain)`).
    pub fn admit_root(&mut self, root: AdmittedRoot) -> RootId {
        if let Some(existing) = self.roots.values().find(|r| {
            !r.revoked
                && r.environment_id == root.environment_id
                && r.root_path == root.root_path
                && r.domain == root.domain
        }) {
            return existing.root_id.clone();
        }
        let id = root.root_id.clone();
        self.roots.insert(id.clone(), root);
        self.flush();
        id
    }

    pub fn active_roots(&self) -> Vec<&AdmittedRoot> {
        self.roots.values().filter(|r| !r.revoked).collect()
    }

    pub fn root(&self, root_id: &RootId) -> Option<&AdmittedRoot> {
        self.roots.get(root_id).filter(|r| !r.revoked)
    }

    /// Forget/revoke a root binding and clear its catalog entries WITHOUT touching source files (`P3-AT-19`).
    pub fn forget_root(&mut self, root_id: &RootId) -> bool {
        let Some(root) = self.roots.get_mut(root_id) else {
            return false;
        };
        root.revoked = true;
        self.entries.retain(|(rid, _), _| rid != root_id);
        self.statuses.remove(root_id);
        self.flush();
        true
    }

    /// Record indexed metadata for one file in an active root.
    pub fn upsert_entry(&mut self, entry: CatalogEntry) {
        if self.root(&entry.root_id).is_none() {
            return;
        }
        let key = (entry.root_id.clone(), entry.relative_path.clone());
        self.entries.insert(key, entry);
    }

    pub fn set_root_status(&mut self, root_id: RootId, status: CatalogRootStatus) {
        if self.root(&root_id).is_some() {
            self.statuses.insert(root_id, status);
        }
    }

    pub fn root_status(&self, root_id: &RootId) -> Option<&CatalogRootStatus> {
        self.statuses.get(root_id)
    }

    /// Clear cached index entries for a root (rebuildable without touching source bytes).
    pub fn clear_index_for_root(&mut self, root_id: &RootId) {
        self.entries.retain(|(rid, _), _| rid != root_id);
        self.statuses.remove(root_id);
    }

    /// Search indexed catalog entries across active roots (distinguishing domain & root).
    pub fn search_catalog(&self, query: &str, limit: usize) -> Vec<&CatalogEntry> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.entries
            .values()
            .filter(|e| {
                self.root(&e.root_id).is_some()
                    && (e.relative_path.to_ascii_lowercase().contains(&q)
                        || e.indexed_snippet
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(&q))
            })
            .take(limit)
            .collect()
    }

    fn flush(&self) {
        let Some(ref path) = self.storage_path else {
            return;
        };
        let persisted = PersistedRoots {
            schema_version: 1,
            roots: self
                .roots
                .values()
                .filter(|r| !r.revoked)
                .cloned()
                .collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = atomic_write(path, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn admitting_and_forgetting_personal_folder_preserves_source_files() {
        let dir = tempdir().expect("tempdir");
        let source_file = dir.path().join("notes.md");
        fs::write(&source_file, "personal secret note").expect("write");

        let store_path = dir.path().join("roots.json");
        let mut catalog = FileRootCatalog::open(&store_path);
        let root_id = catalog.admit_root(AdmittedRoot {
            root_id: RootId::new("personal-notes"),
            environment_id: EnvironmentId::new("local"),
            domain: FileRootDomain::PersonalFolder,
            label: "Notes".to_string(),
            root_path: dir.path().to_path_buf(),
            read_only: false,
            revoked: false,
        });

        catalog.upsert_entry(CatalogEntry {
            environment_id: EnvironmentId::new("local"),
            root_id: root_id.clone(),
            domain: FileRootDomain::PersonalFolder,
            relative_path: "notes.md".to_string(),
            size_bytes: 20,
            mtime_ms: 1,
            content_sha256: Some("abc".to_string()),
            indexed_snippet: Some("personal secret note".to_string()),
        });
        assert_eq!(catalog.search_catalog("secret", 10).len(), 1);

        // Forget/revoke removes binding and index entries, never source bytes.
        assert!(catalog.forget_root(&root_id));
        assert!(catalog.root(&root_id).is_none());
        assert!(catalog.search_catalog("secret", 10).is_empty());
        assert_eq!(
            fs::read_to_string(&source_file).expect("source intact"),
            "personal secret note"
        );
    }
}
