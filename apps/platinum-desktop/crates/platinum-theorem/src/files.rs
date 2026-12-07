//! Native multi-root filesystem, revisioned document authority, guarded atomic
//! disk publication, multi-root watching, bounded cancelable search, and
//! revision-bound agent file context resolution (`P3-07`, `P3-08`, `P3-AT-14`..`P3-AT-20`).
//!
//! Architecture & invariants:
//! - Three explicit file domains (`ProjectCheckout`, `TheoremVault`, `PersonalFolder`)
//!   are never conflated; every path is qualified by `(environment_id, root_id, rel_path)`.
//! - Every disk-mutating operation (`save_document`, `reconcile_document`, `create_file`,
//!   `rename_path`, `move_path`, `duplicate_file`) routes through ONE shared guarded
//!   atomic publication primitive (`publish_guarded`): containment + symlink check,
//!   expected disk-hash verification, sibling temp file + `sync_all()` + permission
//!   preservation + atomic rename, plus durable publish journaling for crash/restart
//!   reconciliation (`P3-AT-16`).
//! - Per-file serialized save coordination follows T3 Code `FileSaveCoordinator`
//!   invariants: never overlapping saves on one file, single retry of latest draft on
//!   transient failure, flush-on-release, and clearing optimistic text after confirmed
//!   write so subsequent external edits appear cleanly.
//! - Multi-root `notify` watching emits root-qualified events and stops immediately
//!   upon `forget_root`, never mutating source files (`P3-AT-17`, `P3-AT-19`).

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use platinum_core::file_context::{
    AdmittedContextReceipt, AdmittedRoot, CatalogEntry, CatalogRootStatus, FileContextBinding,
    FileContextMode, FileLineRange, FileRootCatalog, FileRootDomain, RootId,
};
use platinum_core::ids::EnvironmentId;
use platinum_core::profile_file::{QuarantinedFile, load_or_quarantine};
use platinum_core::settings::atomic_write;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default upper bound for bounded text file reads (2 MiB).
pub const DEFAULT_MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// Default upper bound for one lazy directory listing page.
pub const DEFAULT_DIR_LIST_LIMIT: usize = 500;
/// Bounded watch event queue capacity before signalling `RescanRequired`.
const MAX_WATCH_EVENTS: usize = 512;
/// Directories skipped by default when `show_hidden == false`.
const DEFAULT_IGNORED_DIRS: &[&str] = &[".git", "target", "node_modules", ".DS_Store"];

/// Stable composite key uniquely identifying a file inside one admitted root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DocumentKey {
    pub root_id: RootId,
    pub relative_path: String,
}

impl DocumentKey {
    pub fn new(root_id: RootId, relative_path: impl Into<String>) -> Self {
        Self {
            root_id,
            relative_path: normalize_rel_path(&relative_path.into()),
        }
    }
}

/// Fault-injection hook used to verify crash/restart reconciliation (`P3-AT-16`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FaultInjection {
    #[default]
    None,
    /// Fail after staging/fsyncing temp file and BEFORE atomic rename onto target.
    BeforeReplace,
    /// Complete atomic rename onto target, then fail BEFORE acknowledging receipt.
    AfterReplaceBeforeReceipt,
}

/// Deletion mode enforcing recoverable trash by default (`P3-AT-15`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeleteMode {
    #[default]
    Trash,
    Permanent,
}

/// User choice when resolving an external modification on a dirty open document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictResolution {
    /// Adopt the external disk contents and clear dirty state.
    KeepDisk,
    /// Force-publish the local working authority over the newer disk bytes.
    KeepAuthority,
}

/// Errors produced by [`WorkspaceFileOwner`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("file root `{0}` is not admitted or has been forgotten")]
    RootNotFound(String),
    #[error("file root `{0}` has been revoked")]
    RootRevoked(String),
    #[error("file root `{0}` is read-only")]
    ReadOnly(String),
    #[error(
        "target owner mismatch: context belongs to environment `{context_env}`, active send targets `{target_env}` (local fallback refused)"
    )]
    EnvironmentMismatch {
        context_env: String,
        target_env: String,
    },
    #[error("invalid or out-of-root path `{0}`")]
    InvalidPath(String),
    #[error("path already exists: `{0}`")]
    AlreadyExists(String),
    #[error("path not found: `{0}`")]
    NotFound(String),
    #[error(
        "guarded save conflict on `{relative_path}`: expected disk hash `{expected_hash}`, found `{actual_hash}`"
    )]
    SaveConflict {
        relative_path: String,
        expected_hash: String,
        actual_hash: String,
        external_text: Option<String>,
    },
    #[error(
        "publish receipt interrupted after disk replace on `{relative_path}` (committed hash `{committed_hash}`)"
    )]
    PublishReceiptLost {
        relative_path: String,
        committed_hash: String,
    },
    #[error("cannot delete `{0}` while it has unsaved editor edits; save or discard first")]
    DirtyDocumentDeleteRefused(String),
    #[error("retained pinned snapshot `{0}` is unavailable")]
    RetainedSnapshotUnavailable(String),
    #[error("filesystem error: {0}")]
    Io(String),
}

/// Single directory entry returned by lazy [`WorkspaceFileOwner::list_dir`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntryItem {
    pub root_id: RootId,
    pub relative_path: String,
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub mtime_ms: u64,
}

/// Bounded directory listing page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryListing {
    pub root_id: RootId,
    pub relative_dir: String,
    pub entries: Vec<DirEntryItem>,
    pub truncated: bool,
    pub total_seen: usize,
}

/// Bounded file read result distinguishing text, image, binary, and oversized files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContentKind {
    Text {
        text: String,
        sha256: String,
        size_bytes: u64,
        mtime_ms: u64,
    },
    Image {
        path: PathBuf,
        format: String,
        size_bytes: u64,
    },
    Binary {
        size_bytes: u64,
    },
    Oversized {
        actual_bytes: u64,
        limit_bytes: usize,
    },
}

/// External disk modification captured while a document has local unsaved edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalConflict {
    pub external_text: String,
    pub external_hash: String,
    pub detected_at_ms: u64,
}

/// Revisioned open document state tracked by [`WorkspaceFileOwner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenDocument {
    pub key: DocumentKey,
    pub environment_id: EnvironmentId,
    pub domain: FileRootDomain,
    pub doc_revision: u64,
    pub working_text: String,
    pub published_revision: u64,
    pub published_disk_hash: String,
    pub dirty: bool,
    pub pending_conflict: Option<ExternalConflict>,
    pub last_save_error: Option<String>,
    /// Cleared immediately once disk publication is confirmed so subsequent external
    /// changes are always visible even if a follow-up read failed (T3 scenario #7).
    pub optimistic_saved_text: Option<String>,
}

/// Result of a guarded document save or reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveReceipt {
    pub key: DocumentKey,
    pub published_revision: u64,
    pub disk_hash: String,
    pub reconciled_prior_commit: bool,
}

/// Root- and target-qualified filesystem watch event (`P3-AT-17`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootWatchEvent {
    pub environment_id: EnvironmentId,
    pub root_id: RootId,
    pub relative_path: String,
    pub kind: WatchEventKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEventKind {
    Modified,
    Created,
    Removed,
    RescanRequired,
}

/// One search match qualified by root and domain (`P3-AT-17`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSearchMatch {
    pub environment_id: EnvironmentId,
    pub root_id: RootId,
    pub domain: FileRootDomain,
    pub relative_path: String,
    pub line_number: Option<u32>,
    pub preview: Option<String>,
}

/// Bounded cancelable search outcome surfacing errors honestly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOutcome {
    pub matches: Vec<FileSearchMatch>,
    pub truncated: bool,
    pub cancelled: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingPublishJournalEntry {
    key: DocumentKey,
    expected_old_hash: Option<String>,
    target_new_hash: String,
    working_text: String,
    doc_revision: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedUnsavedDocs {
    schema_version: u32,
    docs: Vec<OpenDocument>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedPublishJournal {
    schema_version: u32,
    pending: Vec<PendingPublishJournalEntry>,
}

struct WatchQueue {
    events: VecDeque<RootWatchEvent>,
    overflowed: bool,
    root_paths: BTreeMap<RootId, (EnvironmentId, PathBuf)>,
}

/// Authoritative multi-root workspace file, document, watcher, search, and
/// context-resolution owner (`P3-07`, `P3-08`).
pub struct WorkspaceFileOwner {
    profile_dir: PathBuf,
    trash_dir: PathBuf,
    pub catalog: FileRootCatalog,
    open_docs: BTreeMap<DocumentKey, OpenDocument>,
    publish_journal: BTreeMap<DocumentKey, PendingPublishJournalEntry>,
    /// Damaged unsaved-document and publish-journal files moved aside at open.
    recovered: Vec<QuarantinedFile>,
    /// Per-file in-flight save guard preventing overlapping writes to one target.
    active_saves: BTreeMap<DocumentKey, u64>,
    watcher: Option<RecommendedWatcher>,
    watch_queue: Arc<Mutex<WatchQueue>>,
}

impl WorkspaceFileOwner {
    /// Open or recover a workspace file owner rooted at `profile_dir`.
    pub fn open(profile_dir: impl AsRef<Path>) -> Self {
        let profile_dir = profile_dir.as_ref().to_path_buf();
        let _ = fs::create_dir_all(profile_dir.join("context_blobs"));
        let trash_dir = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".Trash"))
            .unwrap_or_else(|| profile_dir.join("trash"));
        Self::open_with_trash_dir(profile_dir, trash_dir)
    }

    /// Construct with an explicit trash directory (used by isolated tests so user's
    /// real `~/.Trash` is never polluted).
    pub fn open_with_trash_dir(profile_dir: impl AsRef<Path>, trash_dir: impl AsRef<Path>) -> Self {
        let profile_dir = profile_dir.as_ref().to_path_buf();
        let trash_dir = trash_dir.as_ref().to_path_buf();
        let _ = fs::create_dir_all(profile_dir.join("context_blobs"));

        let catalog = FileRootCatalog::open(profile_dir.join("file_roots.json"));
        let watch_queue = Arc::new(Mutex::new(WatchQueue {
            events: VecDeque::new(),
            overflowed: false,
            root_paths: BTreeMap::new(),
        }));

        let queue_for_cb = Arc::clone(&watch_queue);
        let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let mut q = match queue_for_cb.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            match res {
                Ok(event) => {
                    let kind = match event.kind {
                        EventKind::Create(_) => WatchEventKind::Created,
                        EventKind::Remove(_) => WatchEventKind::Removed,
                        EventKind::Modify(_) => WatchEventKind::Modified,
                        _ => return,
                    };
                    for path in event.paths {
                        let canonical_or_raw = fs::canonicalize(&path).unwrap_or(path);
                        let matched = q.root_paths.iter().find_map(|(rid, (eid, root_p))| {
                            canonical_or_raw.strip_prefix(root_p).ok().map(|rel| {
                                (
                                    eid.clone(),
                                    rid.clone(),
                                    normalize_rel_path(&rel.to_string_lossy()),
                                )
                            })
                        });
                        if let Some((environment_id, root_id, relative_path)) = matched {
                            if relative_path.is_empty() || is_temp_staging_name(&relative_path) {
                                continue;
                            }
                            if q.events.len() >= MAX_WATCH_EVENTS {
                                q.overflowed = true;
                                q.events.pop_front();
                            }
                            q.events.push_back(RootWatchEvent {
                                environment_id,
                                root_id,
                                relative_path,
                                kind,
                            });
                        }
                    }
                }
                Err(_) => {
                    q.overflowed = true;
                }
            }
        })
        .ok();

        let mut owner = Self {
            profile_dir,
            trash_dir,
            catalog,
            open_docs: BTreeMap::new(),
            publish_journal: BTreeMap::new(),
            recovered: Vec::new(),
            active_saves: BTreeMap::new(),
            watcher,
            watch_queue,
        };

        owner.load_persisted_state();
        owner.reconcile_publish_journal_on_startup();

        // Start watching all active local roots restored from disk.
        let active_roots: Vec<AdmittedRoot> =
            owner.catalog.active_roots().into_iter().cloned().collect();
        for root in active_roots {
            owner.register_watch_for_root(&root);
        }
        owner
    }

    /// Admit a root (`ProjectCheckout`, `TheoremVault`, or `PersonalFolder`),
    /// start watching it if local and accessible, and persist the root binding.
    pub fn admit_root(&mut self, mut root: AdmittedRoot) -> RootId {
        if let Ok(canon) = fs::canonicalize(&root.root_path) {
            root.root_path = canon;
        }
        let id = self.catalog.admit_root(root);
        if let Some(active) = self.catalog.root(&id).cloned() {
            self.register_watch_for_root(&active);
        }
        id
    }

    /// Forget/revoke a root binding, stop watching it, close its open buffers, and
    /// drop catalog entries WITHOUT ever touching source files on disk (`P3-AT-19`).
    pub fn forget_root(&mut self, root_id: &RootId) -> bool {
        let removed_path = {
            let mut q = self.watch_queue.lock().expect("watch queue poisoned");
            q.events.retain(|ev| &ev.root_id != root_id);
            q.root_paths.remove(root_id).map(|(_, p)| p)
        };
        if let (Some(w), Some(path)) = (self.watcher.as_mut(), removed_path) {
            let _ = w.unwatch(&path);
        }
        self.open_docs.retain(|k, _| &k.root_id != root_id);
        self.publish_journal.retain(|k, _| &k.root_id != root_id);
        self.persist_unsaved_docs();
        self.persist_publish_journal();
        self.catalog.forget_root(root_id)
    }

    fn register_watch_for_root(&mut self, root: &AdmittedRoot) {
        if root.revoked || !root.root_path.exists() {
            return;
        }
        let canon = fs::canonicalize(&root.root_path).unwrap_or_else(|_| root.root_path.clone());
        {
            let mut q = self.watch_queue.lock().expect("watch queue poisoned");
            q.root_paths.insert(
                root.root_id.clone(),
                (root.environment_id.clone(), canon.clone()),
            );
        }
        if let Some(w) = self.watcher.as_mut() {
            let _ = w.watch(&canon, RecursiveMode::Recursive);
        }
    }

    /// Drain queued root-qualified watch events and reconcile open documents:
    /// - Clean open documents auto-adopt external disk updates.
    /// - Dirty open documents NEVER drop local edits; they record `pending_conflict`.
    pub fn drain_watch_events(&mut self) -> Vec<RootWatchEvent> {
        let (mut drained, overflowed) = {
            let mut q = self.watch_queue.lock().expect("watch queue poisoned");
            let evs: Vec<RootWatchEvent> = q.events.drain(..).collect();
            let ov = q.overflowed;
            q.overflowed = false;
            (evs, ov)
        };
        if overflowed {
            for root in self.catalog.active_roots() {
                drained.push(RootWatchEvent {
                    environment_id: root.environment_id.clone(),
                    root_id: root.root_id.clone(),
                    relative_path: String::new(),
                    kind: WatchEventKind::RescanRequired,
                });
            }
        }
        for ev in &drained {
            if matches!(ev.kind, WatchEventKind::RescanRequired) {
                self.recheck_all_open_documents_for_root(&ev.root_id);
            } else {
                let key = DocumentKey::new(ev.root_id.clone(), &ev.relative_path);
                self.recheck_open_document(&key);
            }
        }
        drained
    }

    /// Explicitly re-check all open documents in a root (also useful after watcher gap/rescan).
    pub fn recheck_all_open_documents_for_root(&mut self, root_id: &RootId) {
        let keys: Vec<DocumentKey> = self
            .open_docs
            .keys()
            .filter(|k| &k.root_id == root_id)
            .cloned()
            .collect();
        for key in keys {
            self.recheck_open_document(&key);
        }
    }

    /// Re-check one open document against current disk state (`P3-AT-14`).
    pub fn recheck_open_document(&mut self, key: &DocumentKey) {
        let Some(root) = self.catalog.root(&key.root_id).cloned() else {
            return;
        };
        let Ok(abs) = resolve_contained_path(&root.root_path, &key.relative_path, false) else {
            return;
        };
        let Ok(disk_bytes) = fs::read(&abs) else {
            return;
        };
        let disk_hash = sha256_hex(&disk_bytes);
        let Some(doc) = self.open_docs.get_mut(key) else {
            return;
        };
        if disk_hash == doc.published_disk_hash {
            doc.pending_conflict = None;
            return;
        }
        let Ok(disk_text) = String::from_utf8(disk_bytes) else {
            return;
        };
        if !doc.dirty {
            // Clean buffer adopts external change seamlessly (`P3-AT-14`).
            doc.working_text = disk_text;
            doc.published_disk_hash = disk_hash;
            doc.doc_revision = doc.doc_revision.saturating_add(1);
            doc.published_revision = doc.doc_revision;
            doc.pending_conflict = None;
            doc.optimistic_saved_text = None;
        } else {
            // Dirty buffer preserves local edits and records explicit conflict.
            doc.pending_conflict = Some(ExternalConflict {
                external_text: disk_text,
                external_hash: disk_hash,
                detected_at_ms: now_ms(),
            });
            self.persist_unsaved_docs();
        }
    }

    /// Bounded lazy directory listing inside an admitted root (`P3-07 #1`).
    pub fn list_dir(
        &self,
        root_id: &RootId,
        relative_dir: &str,
        show_hidden: bool,
        limit: usize,
    ) -> Result<DirectoryListing, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?;
        let norm_dir = normalize_rel_path(relative_dir);
        let abs_dir = resolve_contained_path(&root.root_path, &norm_dir, false)?;
        let read_dir = fs::read_dir(&abs_dir).map_err(|e| FileError::Io(e.to_string()))?;

        let mut items = Vec::new();
        let mut total_seen = 0usize;
        for entry_res in read_dir {
            let entry = match entry_res {
                Ok(e) => e,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().to_string();
            if is_temp_staging_name(&name) {
                continue;
            }
            if !show_hidden
                && (name.starts_with('.') || DEFAULT_IGNORED_DIRS.contains(&name.as_str()))
            {
                continue;
            }
            total_seen += 1;
            let meta = match fs::symlink_metadata(entry.path()) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let is_symlink = meta.file_type().is_symlink();
            let target_meta = if is_symlink {
                fs::metadata(entry.path()).unwrap_or(meta)
            } else {
                meta
            };
            let rel_path = if norm_dir.is_empty() {
                name.clone()
            } else {
                format!("{norm_dir}/{name}")
            };
            items.push(DirEntryItem {
                root_id: root_id.clone(),
                relative_path: rel_path,
                name,
                is_dir: target_meta.is_dir(),
                is_symlink,
                size_bytes: target_meta.len(),
                mtime_ms: mtime_ms(&target_meta),
            });
        }

        // Folders first, then lexicographical case-insensitive sort.
        items.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });
        let truncated = items.len() > limit;
        if truncated {
            items.truncate(limit);
        }
        Ok(DirectoryListing {
            root_id: root_id.clone(),
            relative_dir: norm_dir,
            entries: items,
            truncated,
            total_seen,
        })
    }

    /// Bounded read classifying text, image, binary, or oversized files (`P3-07 #2`).
    pub fn read_file(
        &self,
        root_id: &RootId,
        relative_path: &str,
        max_bytes: usize,
    ) -> Result<FileContentKind, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?;
        let norm = normalize_rel_path(relative_path);
        let abs = resolve_contained_path(&root.root_path, &norm, false)?;
        let meta = fs::metadata(&abs).map_err(|e| FileError::Io(e.to_string()))?;
        let size_bytes = meta.len();

        if let Some(ext) = abs.extension().and_then(|s| s.to_str()) {
            let lower = ext.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg"
            ) {
                return Ok(FileContentKind::Image {
                    path: abs,
                    format: lower,
                    size_bytes,
                });
            }
        }

        if size_bytes as usize > max_bytes {
            return Ok(FileContentKind::Oversized {
                actual_bytes: size_bytes,
                limit_bytes: max_bytes,
            });
        }

        let bytes = fs::read(&abs).map_err(|e| FileError::Io(e.to_string()))?;
        if looks_binary(&bytes) {
            return Ok(FileContentKind::Binary { size_bytes });
        }

        match String::from_utf8(bytes) {
            Ok(text) => {
                let sha256 = sha256_hex(text.as_bytes());
                Ok(FileContentKind::Text {
                    text,
                    sha256,
                    size_bytes,
                    mtime_ms: mtime_ms(&meta),
                })
            }
            Err(_) => Ok(FileContentKind::Binary { size_bytes }),
        }
    }

    /// Open a text file into the revisioned document authority (returning existing
    /// dirty buffer if already open).
    pub fn open_document(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
    ) -> Result<OpenDocument, FileError> {
        let key = DocumentKey::new(root_id.clone(), relative_path);
        if self.open_docs.contains_key(&key) {
            self.recheck_open_document(&key);
            return Ok(self.open_docs.get(&key).expect("checked").clone());
        }
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?
            .clone();
        match self.read_file(root_id, &key.relative_path, DEFAULT_MAX_TEXT_BYTES)? {
            FileContentKind::Text { text, sha256, .. } => {
                let doc = OpenDocument {
                    key: key.clone(),
                    environment_id: root.environment_id,
                    domain: root.domain,
                    doc_revision: 1,
                    working_text: text,
                    published_revision: 1,
                    published_disk_hash: sha256,
                    dirty: false,
                    pending_conflict: None,
                    last_save_error: None,
                    optimistic_saved_text: None,
                };
                self.open_docs.insert(key, doc.clone());
                Ok(doc)
            }
            FileContentKind::Image { .. } => Err(FileError::Io(
                "image files open in preview mode, not text editor".into(),
            )),
            FileContentKind::Binary { .. } => Err(FileError::Io(
                "binary file cannot be opened in the text editor".into(),
            )),
            FileContentKind::Oversized {
                actual_bytes,
                limit_bytes,
            } => Err(FileError::Io(format!(
                "file is {actual_bytes} bytes (exceeds bounded editor limit of {limit_bytes} bytes)"
            ))),
        }
    }

    /// Read an open document snapshot if open.
    pub fn document(&self, key: &DocumentKey) -> Option<&OpenDocument> {
        self.open_docs.get(key)
    }

    /// List all currently open documents.
    pub fn open_documents(&self) -> Vec<&OpenDocument> {
        self.open_docs.values().collect()
    }

    /// Update working text in the revisioned document authority (`P3-07 #3`).
    pub fn edit_document(
        &mut self,
        key: &DocumentKey,
        new_text: impl Into<String>,
    ) -> Result<OpenDocument, FileError> {
        let doc = self
            .open_docs
            .get_mut(key)
            .ok_or_else(|| FileError::NotFound(key.relative_path.clone()))?;
        let new_text = new_text.into();
        if doc.working_text != new_text {
            doc.working_text = new_text;
            doc.doc_revision = doc.doc_revision.saturating_add(1);
            doc.dirty = sha256_hex(doc.working_text.as_bytes()) != doc.published_disk_hash;
            doc.last_save_error = None;
            let snapshot = doc.clone();
            self.persist_unsaved_docs();
            return Ok(snapshot);
        }
        Ok(doc.clone())
    }

    /// Guarded save of an open document using the shared atomic publisher (`P3-AT-14`, `P3-AT-16`).
    pub fn save_document(&mut self, key: &DocumentKey) -> Result<SaveReceipt, FileError> {
        self.save_document_with_fault(key, FaultInjection::None)
    }

    /// Guarded save with optional controlled fault injection for crash/restart verification (`P3-AT-16`).
    pub fn save_document_with_fault(
        &mut self,
        key: &DocumentKey,
        fault: FaultInjection,
    ) -> Result<SaveReceipt, FileError> {
        let doc = self
            .open_docs
            .get(key)
            .cloned()
            .ok_or_else(|| FileError::NotFound(key.relative_path.clone()))?;

        // Serialize per-file save ownership (never two concurrent publishes to one target).
        if self.active_saves.contains_key(key) {
            return Err(FileError::Io(
                "a save is already in progress for this file".into(),
            ));
        }
        self.active_saves.insert(key.clone(), doc.doc_revision);

        let result = self.save_document_inner(&doc, fault);
        self.active_saves.remove(key);
        result
    }

    fn save_document_inner(
        &mut self,
        doc: &OpenDocument,
        fault: FaultInjection,
    ) -> Result<SaveReceipt, FileError> {
        let key = &doc.key;
        let new_bytes = doc.working_text.as_bytes();
        let target_new_hash = sha256_hex(new_bytes);

        // Idempotent retry reconciliation (`P3-AT-16`): if an earlier save committed
        // these exact bytes on disk before the receipt was lost, reconcile cleanly
        // without flagging a false external conflict or rewriting disk!
        if let Some(pending) = self.publish_journal.get(key).cloned()
            && pending.target_new_hash == target_new_hash
            && let Ok(current_disk_hash) = self.current_disk_hash(&key.root_id, &key.relative_path)
            && current_disk_hash == target_new_hash
        {
            self.publish_journal.remove(key);
            self.persist_publish_journal();
            if let Some(live) = self.open_docs.get_mut(key) {
                live.published_disk_hash = target_new_hash.clone();
                live.published_revision = live.doc_revision;
                live.dirty = false;
                live.pending_conflict = None;
                live.last_save_error = None;
                live.optimistic_saved_text = None;
            }
            self.persist_unsaved_docs();
            return Ok(SaveReceipt {
                key: key.clone(),
                published_revision: doc.doc_revision,
                disk_hash: target_new_hash,
                reconciled_prior_commit: true,
            });
        }

        // Write durable intent into publish journal BEFORE disk publication.
        self.publish_journal.insert(
            key.clone(),
            PendingPublishJournalEntry {
                key: key.clone(),
                expected_old_hash: Some(doc.published_disk_hash.clone()),
                target_new_hash,
                working_text: doc.working_text.clone(),
                doc_revision: doc.doc_revision,
            },
        );
        self.persist_publish_journal();

        let published = self.publish_guarded(
            &key.root_id,
            &key.relative_path,
            new_bytes,
            Some(doc.published_disk_hash.as_str()),
            false,
            fault,
        );

        match published {
            Ok(disk_hash) => {
                self.publish_journal.remove(key);
                self.persist_publish_journal();
                if let Some(live) = self.open_docs.get_mut(key) {
                    live.published_disk_hash = disk_hash.clone();
                    live.published_revision = doc.doc_revision;
                    // Only clear dirty if no newer edits arrived during save!
                    live.dirty = sha256_hex(live.working_text.as_bytes()) != disk_hash;
                    live.pending_conflict = None;
                    live.last_save_error = None;
                    // Clear optimistic saved cache upon confirmed save so future external
                    // edits are never hidden (T3 scenario #7).
                    live.optimistic_saved_text = None;
                }
                self.persist_unsaved_docs();
                Ok(SaveReceipt {
                    key: key.clone(),
                    published_revision: doc.doc_revision,
                    disk_hash,
                    reconciled_prior_commit: false,
                })
            }
            Err(FileError::SaveConflict {
                relative_path,
                expected_hash,
                actual_hash,
                external_text,
            }) => {
                self.publish_journal.remove(key);
                self.persist_publish_journal();
                if let Some(live) = self.open_docs.get_mut(key) {
                    if let Some(ext) = external_text.clone() {
                        live.pending_conflict = Some(ExternalConflict {
                            external_text: ext,
                            external_hash: actual_hash.clone(),
                            detected_at_ms: now_ms(),
                        });
                    }
                    live.last_save_error = Some("File changed on disk before save.".to_string());
                }
                self.persist_unsaved_docs();
                Err(FileError::SaveConflict {
                    relative_path,
                    expected_hash,
                    actual_hash,
                    external_text,
                })
            }
            Err(err) => {
                if let Some(live) = self.open_docs.get_mut(key) {
                    live.last_save_error = Some(err.to_string());
                }
                self.persist_unsaved_docs();
                Err(err)
            }
        }
    }

    /// Reconcile a dirty-document external conflict explicitly (`P3-AT-14`).
    pub fn reconcile_document(
        &mut self,
        key: &DocumentKey,
        resolution: ConflictResolution,
    ) -> Result<OpenDocument, FileError> {
        let doc = self
            .open_docs
            .get(key)
            .cloned()
            .ok_or_else(|| FileError::NotFound(key.relative_path.clone()))?;
        match resolution {
            ConflictResolution::KeepDisk => {
                let root = self
                    .catalog
                    .root(&key.root_id)
                    .ok_or_else(|| FileError::RootNotFound(key.root_id.as_str().to_string()))?;
                let abs = resolve_contained_path(&root.root_path, &key.relative_path, false)?;
                let disk_text =
                    fs::read_to_string(&abs).map_err(|e| FileError::Io(e.to_string()))?;
                let disk_hash = sha256_hex(disk_text.as_bytes());
                let live = self.open_docs.get_mut(key).expect("checked");
                live.working_text = disk_text;
                live.published_disk_hash = disk_hash;
                live.doc_revision = live.doc_revision.saturating_add(1);
                live.published_revision = live.doc_revision;
                live.dirty = false;
                live.pending_conflict = None;
                live.last_save_error = None;
                live.optimistic_saved_text = None;
                let snap = live.clone();
                self.persist_unsaved_docs();
                Ok(snap)
            }
            ConflictResolution::KeepAuthority => {
                // Force-publish over current disk bytes through the SAME guarded atomic primitive
                // by verifying against the latest observed disk hash (`P3-07 #3`).
                let current_hash = self.current_disk_hash(&key.root_id, &key.relative_path)?;
                let new_hash = self.publish_guarded(
                    &key.root_id,
                    &key.relative_path,
                    doc.working_text.as_bytes(),
                    Some(current_hash.as_str()),
                    false,
                    FaultInjection::None,
                )?;
                let live = self.open_docs.get_mut(key).expect("checked");
                live.published_disk_hash = new_hash;
                live.published_revision = live.doc_revision;
                live.dirty = false;
                live.pending_conflict = None;
                live.last_save_error = None;
                live.optimistic_saved_text = None;
                let snap = live.clone();
                self.persist_unsaved_docs();
                Ok(snap)
            }
        }
    }

    /// Close an open document tab. When `flush_if_dirty` is true, flushes pending
    /// edits through guarded save first (T3 `FileSaveCoordinator` flush-on-release).
    pub fn close_document(
        &mut self,
        key: &DocumentKey,
        flush_if_dirty: bool,
    ) -> Result<(), FileError> {
        if flush_if_dirty && self.open_docs.get(key).is_some_and(|d| d.dirty) {
            let _ = self.save_document(key)?;
        }
        self.open_docs.remove(key);
        self.persist_unsaved_docs();
        Ok(())
    }

    /// Create a brand-new file through the shared guarded atomic publication primitive (`P3-AT-15`).
    pub fn create_file(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
        initial_content: &str,
    ) -> Result<DocumentKey, FileError> {
        let norm = normalize_rel_path(relative_path);
        if norm.is_empty() {
            return Err(FileError::InvalidPath("empty file path".into()));
        }
        let _hash = self.publish_guarded(
            root_id,
            &norm,
            initial_content.as_bytes(),
            None,
            true,
            FaultInjection::None,
        )?;
        Ok(DocumentKey::new(root_id.clone(), norm))
    }

    /// Create a new directory inside an admitted root (`P3-AT-15`).
    pub fn create_dir(&self, root_id: &RootId, relative_path: &str) -> Result<String, FileError> {
        let root = self.writable_root(root_id)?;
        let norm = normalize_rel_path(relative_path);
        if norm.is_empty() {
            return Err(FileError::InvalidPath("empty directory path".into()));
        }
        let abs = resolve_contained_path(&root.root_path, &norm, true)?;
        if abs.exists() {
            return Err(FileError::AlreadyExists(norm));
        }
        fs::create_dir_all(&abs).map_err(|e| FileError::Io(e.to_string()))?;
        Ok(norm)
    }

    /// Duplicate an existing file via the shared guarded atomic publisher (refusing collision, `P3-AT-15`).
    pub fn duplicate_file(
        &mut self,
        root_id: &RootId,
        source_rel: &str,
        dest_rel: &str,
    ) -> Result<DocumentKey, FileError> {
        let root = self.writable_root(root_id)?;
        let src_norm = normalize_rel_path(source_rel);
        let dst_norm = normalize_rel_path(dest_rel);
        let src_abs = resolve_contained_path(&root.root_path, &src_norm, false)?;
        let bytes = fs::read(&src_abs).map_err(|e| FileError::Io(e.to_string()))?;
        let _ =
            self.publish_guarded(root_id, &dst_norm, &bytes, None, true, FaultInjection::None)?;
        Ok(DocumentKey::new(root_id.clone(), dst_norm))
    }

    /// Rename or move a file/directory within an admitted root, refusing collisions
    /// and symlink escapes, and updating open document keys (`P3-AT-15`).
    pub fn rename_or_move(
        &mut self,
        root_id: &RootId,
        from_rel: &str,
        to_rel: &str,
    ) -> Result<String, FileError> {
        let root = self.writable_root(root_id)?;
        let from_norm = normalize_rel_path(from_rel);
        let to_norm = normalize_rel_path(to_rel);
        if from_norm.is_empty() || to_norm.is_empty() {
            return Err(FileError::InvalidPath("empty rename path".into()));
        }
        let src_abs = resolve_contained_path(&root.root_path, &from_norm, false)?;
        if !src_abs.exists() {
            return Err(FileError::NotFound(from_norm));
        }
        let dst_abs = resolve_contained_path(&root.root_path, &to_norm, true)?;
        if dst_abs.exists() {
            return Err(FileError::AlreadyExists(to_norm));
        }
        if let Some(parent) = dst_abs.parent() {
            fs::create_dir_all(parent).map_err(|e| FileError::Io(e.to_string()))?;
        }
        fs::rename(&src_abs, &dst_abs).map_err(|e| FileError::Io(e.to_string()))?;

        // Re-key any open document moved along with the file.
        let old_key = DocumentKey::new(root_id.clone(), &from_norm);
        if let Some(mut doc) = self.open_docs.remove(&old_key) {
            let new_key = DocumentKey::new(root_id.clone(), &to_norm);
            doc.key = new_key.clone();
            self.open_docs.insert(new_key, doc);
            self.persist_unsaved_docs();
        }
        Ok(to_norm)
    }

    /// Delete a file or directory using recoverable Trash by default, refusing
    /// dirty open documents unless `force_dirty` is explicitly set (`P3-AT-15`).
    pub fn delete_path(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
        mode: DeleteMode,
        force_dirty: bool,
    ) -> Result<Option<PathBuf>, FileError> {
        let root = self.writable_root(root_id)?;
        let norm = normalize_rel_path(relative_path);
        if norm.is_empty() {
            return Err(FileError::InvalidPath(
                "refusing to delete the admitted root directory itself".into(),
            ));
        }
        let key = DocumentKey::new(root_id.clone(), &norm);
        if !force_dirty && self.open_docs.get(&key).is_some_and(|d| d.dirty) {
            return Err(FileError::DirtyDocumentDeleteRefused(norm));
        }
        let abs = resolve_contained_path(&root.root_path, &norm, false)?;
        if !abs.exists() {
            return Err(FileError::NotFound(norm));
        }

        let trashed_path = match mode {
            DeleteMode::Trash => {
                fs::create_dir_all(&self.trash_dir).map_err(|e| FileError::Io(e.to_string()))?;
                let base_name = abs
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("deleted-item");
                let mut candidate = self.trash_dir.join(base_name);
                if candidate.exists() {
                    candidate = self
                        .trash_dir
                        .join(format!("{base_name}-{}", uuid::Uuid::new_v4()));
                }
                if fs::rename(&abs, &candidate).is_err() {
                    // Cross-volume fallback: copy + remove.
                    copy_recursively(&abs, &candidate).map_err(|e| FileError::Io(e.to_string()))?;
                    remove_path_any(&abs).map_err(|e| FileError::Io(e.to_string()))?;
                }
                Some(candidate)
            }
            DeleteMode::Permanent => {
                remove_path_any(&abs).map_err(|e| FileError::Io(e.to_string()))?;
                None
            }
        };

        self.open_docs.remove(&key);
        self.persist_unsaved_docs();
        Ok(trashed_path)
    }

    /// **Shared guarded atomic publication primitive** (`P3-07 #3`, `P3-AT-14`, `P3-AT-15`, `P3-AT-16`).
    ///
    /// Guarantees:
    /// 1. Root is admitted, not revoked, and writable.
    /// 2. Target path stays strictly within root (no traversal, no symlink escape).
    /// 3. Existing disk hash matches `expected_disk_hash` (or returns `SaveConflict`
    ///    without touching disk).
    /// 4. Complete bytes are staged to a same-directory sibling temp file, flushed
    ///    with `sync_all()`, permissions preserved, then atomically renamed.
    fn publish_guarded(
        &self,
        root_id: &RootId,
        relative_path: &str,
        bytes: &[u8],
        expected_disk_hash: Option<&str>,
        allow_create_only: bool,
        fault: FaultInjection,
    ) -> Result<String, FileError> {
        let root = self.writable_root(root_id)?;
        let norm = normalize_rel_path(relative_path);
        let target = resolve_contained_path(&root.root_path, &norm, true)?;

        let existing_meta = fs::symlink_metadata(&target).ok();
        if let Some(ref meta) = existing_meta {
            if meta.file_type().is_symlink() {
                return Err(FileError::InvalidPath(format!(
                    "refusing to write through symlink `{norm}`"
                )));
            }
            if allow_create_only {
                return Err(FileError::AlreadyExists(norm));
            }
            if let Some(expected) = expected_disk_hash {
                let current_bytes = fs::read(&target).map_err(|e| FileError::Io(e.to_string()))?;
                let actual = sha256_hex(&current_bytes);
                if actual != expected {
                    return Err(FileError::SaveConflict {
                        relative_path: norm,
                        expected_hash: expected.to_string(),
                        actual_hash: actual,
                        external_text: String::from_utf8(current_bytes).ok(),
                    });
                }
            }
        }

        let parent = target
            .parent()
            .ok_or_else(|| FileError::InvalidPath(norm.clone()))?;
        fs::create_dir_all(parent).map_err(|e| FileError::Io(e.to_string()))?;

        let tmp_name = format!(".platinum-tmp-{}", uuid::Uuid::new_v4());
        let tmp_path = parent.join(tmp_name);
        {
            let mut f = fs::File::create(&tmp_path).map_err(|e| FileError::Io(e.to_string()))?;
            f.write_all(bytes)
                .map_err(|e| FileError::Io(e.to_string()))?;
            f.sync_all().map_err(|e| FileError::Io(e.to_string()))?;
        }
        if let Some(meta) = existing_meta {
            let _ = fs::set_permissions(&tmp_path, meta.permissions());
        }

        if fault == FaultInjection::BeforeReplace {
            let _ = fs::remove_file(&tmp_path);
            return Err(FileError::Io(
                "injected fault before atomic replace (target left untouched)".into(),
            ));
        }

        // Re-check disk hash right before rename to close TOCTOU window.
        if let Some(expected) = expected_disk_hash
            && target.exists()
        {
            let current_bytes = fs::read(&target).map_err(|e| {
                let _ = fs::remove_file(&tmp_path);
                FileError::Io(e.to_string())
            })?;
            let actual = sha256_hex(&current_bytes);
            if actual != expected {
                let _ = fs::remove_file(&tmp_path);
                return Err(FileError::SaveConflict {
                    relative_path: norm,
                    expected_hash: expected.to_string(),
                    actual_hash: actual,
                    external_text: String::from_utf8(current_bytes).ok(),
                });
            }
        }

        if let Err(err) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(FileError::Io(err.to_string()));
        }
        let new_hash = sha256_hex(bytes);

        if fault == FaultInjection::AfterReplaceBeforeReceipt {
            return Err(FileError::PublishReceiptLost {
                relative_path: norm,
                committed_hash: new_hash,
            });
        }
        Ok(new_hash)
    }

    /// Incrementally index an active root without copying or mutating source files (`P3-AT-19`).
    pub fn index_root(&mut self, root_id: &RootId) -> Result<CatalogRootStatus, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?
            .clone();
        self.catalog.clear_index_for_root(root_id);

        let mut status = CatalogRootStatus::default();
        let mut stack = vec![(root.root_path.clone(), String::new())];
        while let Some((dir, rel_prefix)) = stack.pop() {
            let rd = match fs::read_dir(&dir) {
                Ok(r) => r,
                Err(e) => {
                    status.errors.push(format!("{rel_prefix}: {e}"));
                    continue;
                }
            };
            for entry_res in rd {
                let Ok(entry) = entry_res else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.')
                    || DEFAULT_IGNORED_DIRS.contains(&name.as_str())
                    || is_temp_staging_name(&name)
                {
                    continue;
                }
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                let rel = if rel_prefix.is_empty() {
                    name
                } else {
                    format!("{rel_prefix}/{name}")
                };
                if meta.is_dir() {
                    stack.push((path, rel));
                    continue;
                }
                if meta.len() > 256 * 1024 {
                    status.skipped_binary_or_large += 1;
                    continue;
                }
                match fs::read(&path) {
                    Ok(bytes) => {
                        if looks_binary(&bytes) {
                            status.skipped_binary_or_large += 1;
                            continue;
                        }
                        let sha = sha256_hex(&bytes);
                        let snippet = String::from_utf8(bytes)
                            .ok()
                            .map(|s| s.chars().take(1_024).collect::<String>());
                        self.catalog.upsert_entry(CatalogEntry {
                            environment_id: root.environment_id.clone(),
                            root_id: root.root_id.clone(),
                            domain: root.domain,
                            relative_path: rel,
                            size_bytes: meta.len(),
                            mtime_ms: mtime_ms(&meta),
                            content_sha256: Some(sha),
                            indexed_snippet: snippet,
                        });
                        status.indexed_files += 1;
                    }
                    Err(e) => status.errors.push(format!("{rel}: {e}")),
                }
            }
        }
        self.catalog
            .set_root_status(root_id.clone(), status.clone());
        Ok(status)
    }

    /// Bounded cancelable filename search across active roots (root- & domain-qualified, `P3-AT-17`).
    pub fn search_files(
        &self,
        query: &str,
        root_filter: Option<&RootId>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> SearchOutcome {
        self.search_impl(query, root_filter, limit, false, cancel)
    }

    /// Bounded cancelable text content search across active roots (root- & domain-qualified, `P3-AT-17`).
    pub fn search_content(
        &self,
        query: &str,
        root_filter: Option<&RootId>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> SearchOutcome {
        self.search_impl(query, root_filter, limit, true, cancel)
    }

    fn search_impl(
        &self,
        query: &str,
        root_filter: Option<&RootId>,
        limit: usize,
        search_content: bool,
        cancel: &AtomicBool,
    ) -> SearchOutcome {
        let mut out = SearchOutcome::default();
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return out;
        }
        let roots: Vec<&AdmittedRoot> = self
            .catalog
            .active_roots()
            .into_iter()
            .filter(|r| root_filter.is_none_or(|fid| &r.root_id == fid))
            .collect();

        for root in roots {
            let mut stack = vec![(root.root_path.clone(), String::new())];
            while let Some((dir, prefix)) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    out.cancelled = true;
                    return out;
                }
                if out.matches.len() >= limit {
                    out.truncated = true;
                    return out;
                }
                let rd = match fs::read_dir(&dir) {
                    Ok(r) => r,
                    Err(e) => {
                        out.errors.push(format!("{}/{prefix}: {e}", root.label));
                        continue;
                    }
                };
                for entry_res in rd {
                    if cancel.load(Ordering::Relaxed) {
                        out.cancelled = true;
                        return out;
                    }
                    let Ok(entry) = entry_res else {
                        continue;
                    };
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.')
                        || DEFAULT_IGNORED_DIRS.contains(&name.as_str())
                        || is_temp_staging_name(&name)
                    {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    let rel = if prefix.is_empty() {
                        name
                    } else {
                        format!("{prefix}/{name}")
                    };
                    if meta.is_dir() {
                        stack.push((path, rel));
                        continue;
                    }
                    if !search_content {
                        if rel.to_ascii_lowercase().contains(&needle) {
                            out.matches.push(FileSearchMatch {
                                environment_id: root.environment_id.clone(),
                                root_id: root.root_id.clone(),
                                domain: root.domain,
                                relative_path: rel,
                                line_number: None,
                                preview: None,
                            });
                            if out.matches.len() >= limit {
                                out.truncated = true;
                                return out;
                            }
                        }
                    } else {
                        if meta.len() > 512 * 1024 {
                            continue;
                        }
                        match fs::read(&path) {
                            Ok(bytes) => {
                                if looks_binary(&bytes) {
                                    continue;
                                }
                                let Ok(text) = String::from_utf8(bytes) else {
                                    continue;
                                };
                                for (idx, line) in text.lines().enumerate() {
                                    if line.to_ascii_lowercase().contains(&needle) {
                                        out.matches.push(FileSearchMatch {
                                            environment_id: root.environment_id.clone(),
                                            root_id: root.root_id.clone(),
                                            domain: root.domain,
                                            relative_path: rel,
                                            line_number: Some((idx + 1) as u32),
                                            preview: Some(line.trim().chars().take(160).collect()),
                                        });
                                        if out.matches.len() >= limit {
                                            out.truncated = true;
                                            return out;
                                        }
                                        break;
                                    }
                                }
                            }
                            Err(e) => out.errors.push(format!("{}/{rel}: {e}", root.label)),
                        }
                    }
                }
            }
        }
        out
    }

    /// Create a typed [`FileContextBinding`] for composer attachment (`P3-08 #3`, `P3-AT-18`).
    ///
    /// For `PinnedSnapshot`, `SelectedRange`, and `ImportedCopy`, persists an
    /// immutable blob under `profile_dir/context_blobs/` so future edits or deletion
    /// of the source file preserve the exact pinned bytes.
    pub fn create_file_context_binding(
        &self,
        root_id: &RootId,
        relative_path: &str,
        mode: FileContextMode,
        line_range: Option<FileLineRange>,
    ) -> Result<FileContextBinding, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?;
        let norm = normalize_rel_path(relative_path);
        let key = DocumentKey::new(root_id.clone(), &norm);

        let (full_text, doc_rev) = if let Some(doc) = self.open_docs.get(&key) {
            (doc.working_text.clone(), Some(doc.doc_revision))
        } else {
            let abs = resolve_contained_path(&root.root_path, &norm, false)?;
            let text = fs::read_to_string(&abs).map_err(|e| FileError::Io(e.to_string()))?;
            (text, None)
        };

        let slice_text = extract_line_range(&full_text, line_range);
        let sha = sha256_hex(slice_text.as_bytes());
        let retained_blob_id = match mode {
            FileContextMode::LiveReference => None,
            FileContextMode::PinnedSnapshot
            | FileContextMode::SelectedRange
            | FileContextMode::ImportedCopy => {
                let blob_id = format!("blob-{sha}");
                let blob_path = self.blob_path(&blob_id);
                if !blob_path.exists() {
                    atomic_write(&blob_path, slice_text.as_bytes())
                        .map_err(|e| FileError::Io(e.to_string()))?;
                }
                Some(blob_id)
            }
        };

        let resource_ref = format!(
            "theorem.resource-ref/1/file/{}/{}/{}",
            root.environment_id.as_str(),
            root.root_id.as_str(),
            norm
        );

        Ok(FileContextBinding {
            environment_id: root.environment_id.clone(),
            root_id: root.root_id.clone(),
            domain: root.domain,
            relative_path: norm,
            mode,
            document_revision: doc_rev,
            content_sha256: Some(sha),
            retained_blob_id,
            line_range,
            resource_ref,
        })
    }

    /// Resolve a [`FileContextBinding`] at Theorem send admission (`P3-08`, `P3-AT-18`, `P3-AT-20`).
    ///
    /// Enforces:
    /// - Target environment isolation (`binding.environment_id == target_environment_id`):
    ///   NEVER falls back to a same-named local file (`P3-AT-20`).
    /// - `PinnedSnapshot` / `SelectedRange` / `ImportedCopy` read exact retained historical
    ///   bytes and fail honestly if the blob is missing (never silently substituting live bytes).
    /// - `LiveReference` reads current live bytes from the admitted root/open buffer and
    ///   fails honestly if the root was forgotten/revoked (`P3-AT-18`).
    pub fn resolve_context_for_send(
        &self,
        target_environment_id: &EnvironmentId,
        attachment_id: &str,
        binding: &FileContextBinding,
    ) -> Result<AdmittedContextReceipt, FileError> {
        if &binding.environment_id != target_environment_id {
            return Err(FileError::EnvironmentMismatch {
                context_env: binding.environment_id.as_str().to_string(),
                target_env: target_environment_id.as_str().to_string(),
            });
        }

        match binding.mode {
            FileContextMode::PinnedSnapshot
            | FileContextMode::SelectedRange
            | FileContextMode::ImportedCopy => {
                let blob_id = binding.retained_blob_id.as_deref().ok_or_else(|| {
                    FileError::RetainedSnapshotUnavailable(binding.relative_path.clone())
                })?;
                let blob_path = self.blob_path(blob_id);
                let bytes = fs::read(&blob_path)
                    .map_err(|_| FileError::RetainedSnapshotUnavailable(blob_id.to_string()))?;
                let resolved_sha = sha256_hex(&bytes);
                if let Some(expected_sha) = binding.content_sha256.as_deref()
                    && resolved_sha != expected_sha
                {
                    return Err(FileError::RetainedSnapshotUnavailable(format!(
                        "integrity mismatch for {blob_id}"
                    )));
                }
                let admitted_text = String::from_utf8_lossy(&bytes).into_owned();
                let preview = admitted_text.chars().take(200).collect();
                Ok(AdmittedContextReceipt {
                    attachment_id: attachment_id.to_string(),
                    environment_id: binding.environment_id.clone(),
                    root_id: binding.root_id.clone(),
                    domain: binding.domain,
                    relative_path: binding.relative_path.clone(),
                    mode: binding.mode,
                    resolved_sha256: resolved_sha,
                    resolved_bytes_len: bytes.len(),
                    resolved_revision: binding.document_revision,
                    line_range: binding.line_range,
                    resolved_newer_than_attached: false,
                    excerpt_preview: preview,
                    admitted_text,
                })
            }
            FileContextMode::LiveReference => {
                let root = self
                    .catalog
                    .root(&binding.root_id)
                    .ok_or_else(|| FileError::RootRevoked(binding.root_id.as_str().to_string()))?;
                if &root.environment_id != target_environment_id {
                    return Err(FileError::EnvironmentMismatch {
                        context_env: root.environment_id.as_str().to_string(),
                        target_env: target_environment_id.as_str().to_string(),
                    });
                }
                let key = DocumentKey::new(binding.root_id.clone(), &binding.relative_path);
                let (full_text, rev) = if let Some(doc) = self.open_docs.get(&key) {
                    (doc.working_text.clone(), Some(doc.doc_revision))
                } else {
                    let abs =
                        resolve_contained_path(&root.root_path, &binding.relative_path, false)?;
                    let text =
                        fs::read_to_string(&abs).map_err(|e| FileError::Io(e.to_string()))?;
                    (text, None)
                };
                let slice_text = extract_line_range(&full_text, binding.line_range);
                let resolved_sha = sha256_hex(slice_text.as_bytes());
                let newer = binding
                    .content_sha256
                    .as_deref()
                    .is_some_and(|attached| attached != resolved_sha);
                Ok(AdmittedContextReceipt {
                    attachment_id: attachment_id.to_string(),
                    environment_id: binding.environment_id.clone(),
                    root_id: binding.root_id.clone(),
                    domain: binding.domain,
                    relative_path: binding.relative_path.clone(),
                    mode: binding.mode,
                    resolved_sha256: resolved_sha,
                    resolved_bytes_len: slice_text.len(),
                    resolved_revision: rev,
                    line_range: binding.line_range,
                    resolved_newer_than_attached: newer,
                    excerpt_preview: slice_text.chars().take(200).collect(),
                    admitted_text: slice_text,
                })
            }
        }
    }

    /// Resolve a safe absolute local OS path strictly for a local environment root
    /// (used for macOS Reveal in Finder / Open With, NEVER for remote roots, `P3-11`).
    pub fn local_os_path(
        &self,
        root_id: &RootId,
        relative_path: &str,
        local_env_id: &EnvironmentId,
    ) -> Result<PathBuf, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?;
        if &root.environment_id != local_env_id {
            return Err(FileError::EnvironmentMismatch {
                context_env: root.environment_id.as_str().to_string(),
                target_env: local_env_id.as_str().to_string(),
            });
        }
        resolve_contained_path(&root.root_path, &normalize_rel_path(relative_path), false)
    }

    fn writable_root(&self, root_id: &RootId) -> Result<AdmittedRoot, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?;
        if root.read_only {
            return Err(FileError::ReadOnly(root.label.clone()));
        }
        Ok(root.clone())
    }

    fn current_disk_hash(
        &self,
        root_id: &RootId,
        relative_path: &str,
    ) -> Result<String, FileError> {
        let root = self
            .catalog
            .root(root_id)
            .ok_or_else(|| FileError::RootNotFound(root_id.as_str().to_string()))?;
        let abs = resolve_contained_path(&root.root_path, relative_path, false)?;
        let bytes = fs::read(&abs).map_err(|e| FileError::Io(e.to_string()))?;
        Ok(sha256_hex(&bytes))
    }

    fn blob_path(&self, blob_id: &str) -> PathBuf {
        self.profile_dir
            .join("context_blobs")
            .join(format!("{blob_id}.blob"))
    }

    fn unsaved_docs_path(&self) -> PathBuf {
        self.profile_dir.join("unsaved_docs.json")
    }

    fn publish_journal_path(&self) -> PathBuf {
        self.profile_dir.join("publish_journal.json")
    }

    fn persist_unsaved_docs(&self) {
        let docs: Vec<OpenDocument> = self
            .open_docs
            .values()
            .filter(|d| d.dirty || d.pending_conflict.is_some())
            .cloned()
            .collect();
        let persisted = PersistedUnsavedDocs {
            schema_version: 1,
            docs,
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = atomic_write(&self.unsaved_docs_path(), &bytes);
        }
    }

    fn persist_publish_journal(&self) {
        let persisted = PersistedPublishJournal {
            schema_version: 1,
            pending: self.publish_journal.values().cloned().collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = atomic_write(&self.publish_journal_path(), &bytes);
        }
    }

    fn load_persisted_state(&mut self) {
        let (unsaved, unsaved_recovery) =
            load_or_quarantine::<PersistedUnsavedDocs>(&self.unsaved_docs_path());
        let (journal, journal_recovery) =
            load_or_quarantine::<PersistedPublishJournal>(&self.publish_journal_path());
        self.recovered
            .extend(unsaved_recovery.into_iter().chain(journal_recovery));
        for doc in unsaved.docs {
            if self.catalog.root(&doc.key.root_id).is_some() {
                self.open_docs.insert(doc.key.clone(), doc);
            }
        }
        for entry in journal.pending {
            self.publish_journal.insert(entry.key.clone(), entry);
        }
    }

    /// The damaged files this owner could not read at open, kept aside for diagnosis.
    pub fn quarantined(&self) -> impl Iterator<Item = &QuarantinedFile> {
        self.catalog
            .quarantined()
            .into_iter()
            .chain(&self.recovered)
    }

    /// Reconcile any interrupted publish journal entries upon restart (`P3-AT-16`).
    fn reconcile_publish_journal_on_startup(&mut self) {
        let pending: Vec<PendingPublishJournalEntry> =
            self.publish_journal.values().cloned().collect();
        let mut changed = false;
        for entry in pending {
            if let Ok(disk_hash) =
                self.current_disk_hash(&entry.key.root_id, &entry.key.relative_path)
            {
                if disk_hash == entry.target_new_hash {
                    // Atomic replace succeeded right before crash/receipt loss -> mark clean!
                    if let Some(doc) = self.open_docs.get_mut(&entry.key) {
                        doc.published_disk_hash = disk_hash;
                        doc.published_revision = doc.doc_revision;
                        doc.dirty =
                            sha256_hex(doc.working_text.as_bytes()) != doc.published_disk_hash;
                        doc.pending_conflict = None;
                        doc.last_save_error = None;
                    }
                    self.publish_journal.remove(&entry.key);
                    changed = true;
                } else if entry.expected_old_hash.as_deref() == Some(disk_hash.as_str()) {
                    // Crash happened before replace -> disk still holds old bytes, unsaved doc stays dirty and ready for clean retry!
                    self.publish_journal.remove(&entry.key);
                    changed = true;
                }
            }
        }
        if changed {
            self.persist_publish_journal();
            self.persist_unsaved_docs();
        }
    }
}

/// Normalize a root-relative path to forward slashes without leading `./` or `/`.
pub fn normalize_rel_path(input: &str) -> String {
    let trimmed = input.trim().replace('\\', "/");
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    parts.join("/")
}

/// Strict root containment + symlink escape check.
fn resolve_contained_path(
    root_path: &Path,
    rel_path: &str,
    allow_missing_leaf: bool,
) -> Result<PathBuf, FileError> {
    if rel_path.contains('\0') {
        return Err(FileError::InvalidPath(rel_path.to_string()));
    }
    let rel = Path::new(rel_path);
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FileError::InvalidPath(rel_path.to_string()));
            }
        }
    }
    let canon_root = fs::canonicalize(root_path).map_err(|e| FileError::Io(e.to_string()))?;
    if rel_path.is_empty() {
        return Ok(canon_root);
    }
    let candidate = canon_root.join(rel);
    if candidate.exists() || fs::symlink_metadata(&candidate).is_ok() {
        let meta = fs::symlink_metadata(&candidate).map_err(|e| FileError::Io(e.to_string()))?;
        if meta.file_type().is_symlink() {
            let resolved =
                fs::canonicalize(&candidate).map_err(|e| FileError::Io(e.to_string()))?;
            if !resolved.starts_with(&canon_root) {
                return Err(FileError::InvalidPath(format!(
                    "symlink `{rel_path}` escapes admitted root"
                )));
            }
            return Ok(resolved);
        }
        let resolved = fs::canonicalize(&candidate).map_err(|e| FileError::Io(e.to_string()))?;
        if !resolved.starts_with(&canon_root) {
            return Err(FileError::InvalidPath(rel_path.to_string()));
        }
        return Ok(resolved);
    }
    if !allow_missing_leaf {
        return Err(FileError::NotFound(rel_path.to_string()));
    }
    // Verify deepest existing ancestor stays inside `canon_root`.
    let mut ancestor = candidate.parent();
    while let Some(dir) = ancestor {
        if dir.exists() {
            let canon_ancestor = fs::canonicalize(dir).map_err(|e| FileError::Io(e.to_string()))?;
            if !canon_ancestor.starts_with(&canon_root) {
                return Err(FileError::InvalidPath(rel_path.to_string()));
            }
            break;
        }
        ancestor = dir.parent();
    }
    Ok(candidate)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn looks_binary(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(8_192);
    bytes[..sample_len].contains(&0)
}

fn is_temp_staging_name(name: &str) -> bool {
    name.contains(".platinum-tmp-")
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn extract_line_range(text: &str, range: Option<FileLineRange>) -> String {
    let Some(r) = range else {
        return text.to_string();
    };
    let start = r.start_line.saturating_sub(1) as usize;
    let end = r.end_line.max(r.start_line) as usize;
    text.lines()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect::<Vec<_>>()
        .join("\n")
}

fn copy_recursively(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursively(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        fs::copy(src, dst)?;
    }
    Ok(())
}

fn remove_path_any(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    fn admit_local_root(
        owner: &mut WorkspaceFileOwner,
        root_id: &str,
        env_id: &str,
        domain: FileRootDomain,
        path: &Path,
    ) -> RootId {
        owner.admit_root(AdmittedRoot {
            root_id: RootId::new(root_id),
            environment_id: EnvironmentId::new(env_id),
            domain,
            label: root_id.to_string(),
            root_path: path.to_path_buf(),
            read_only: false,
            revoked: false,
        })
    }

    #[test]
    fn p3_at_14_guarded_save_conflict_resolution_and_clean_auto_adopt() {
        let prof = tempdir().expect("profile");
        let trash = tempdir().expect("trash");
        let root_dir = tempdir().expect("root");
        let file = root_dir.path().join("app.rs");
        fs::write(&file, "fn main() { println!(\"v1\"); }\n").expect("write v1");

        let mut owner = WorkspaceFileOwner::open_with_trash_dir(prof.path(), trash.path());
        let root_id = admit_local_root(
            &mut owner,
            "proj-1",
            "local",
            FileRootDomain::ProjectCheckout,
            root_dir.path(),
        );
        let key = DocumentKey::new(root_id.clone(), "app.rs");

        // Open, edit, guarded save -> persists cleanly.
        let doc = owner.open_document(&root_id, "app.rs").expect("open");
        assert!(!doc.dirty);
        owner
            .edit_document(&key, "fn main() { println!(\"v2\"); }\n")
            .expect("edit v2");
        let receipt = owner.save_document(&key).expect("save v2");
        assert!(!receipt.reconciled_prior_commit);
        assert_eq!(
            fs::read_to_string(&file).expect("read"),
            "fn main() { println!(\"v2\"); }\n"
        );

        // Concurrent external edit while clean -> recheck adopts cleanly!
        fs::write(&file, "fn main() { println!(\"external-v3\"); }\n").expect("write v3");
        owner.recheck_open_document(&key);
        let adopted = owner.document(&key).expect("doc");
        assert!(!adopted.dirty);
        assert!(adopted.working_text.contains("external-v3"));

        // Local dirty edit + concurrent external edit -> guarded save REFUSES overwrite!
        owner
            .edit_document(&key, "fn main() { println!(\"local-v4\"); }\n")
            .expect("edit v4");
        fs::write(&file, "fn main() { println!(\"external-v4\"); }\n").expect("write ext v4");
        let conflict = owner
            .save_document(&key)
            .expect_err("must refuse overwriting concurrent external change");
        assert!(matches!(conflict, FileError::SaveConflict { .. }));
        assert_eq!(
            fs::read_to_string(&file).expect("disk preserved"),
            "fn main() { println!(\"external-v4\"); }\n"
        );
        let conflicted_doc = owner.document(&key).expect("doc");
        assert!(conflicted_doc.working_text.contains("local-v4"));
        assert!(conflicted_doc.pending_conflict.is_some());

        // Explicit KeepAuthority publishes local edits safely over disk.
        let resolved = owner
            .reconcile_document(&key, ConflictResolution::KeepAuthority)
            .expect("keep authority");
        assert!(!resolved.dirty);
        assert!(resolved.pending_conflict.is_none());
        assert_eq!(
            fs::read_to_string(&file).expect("disk updated"),
            "fn main() { println!(\"local-v4\"); }\n"
        );
    }

    #[test]
    fn p3_at_15_guarded_file_ops_symlink_escape_and_trash_safety() {
        let prof = tempdir().expect("profile");
        let trash = tempdir().expect("trash");
        let root_dir = tempdir().expect("root");
        let outside_dir = tempdir().expect("outside");
        let outside_secret = outside_dir.path().join("secret.txt");
        fs::write(&outside_secret, "do not touch").expect("write outside");

        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside_secret, root_dir.path().join("escape.txt"))
            .expect("symlink");

        let mut owner = WorkspaceFileOwner::open_with_trash_dir(prof.path(), trash.path());
        let root_id = admit_local_root(
            &mut owner,
            "proj-ops",
            "local",
            FileRootDomain::ProjectCheckout,
            root_dir.path(),
        );

        // Create file & folder, duplicate, rename, refuse collisions & escapes.
        owner
            .create_dir(&root_id, "src/nested")
            .expect("create nested dir");
        let key = owner
            .create_file(&root_id, "src/nested/hello.txt", "hello world")
            .expect("create file");
        assert!(matches!(
            owner.create_file(&root_id, "src/nested/hello.txt", "overwrite"),
            Err(FileError::AlreadyExists(_))
        ));
        owner
            .duplicate_file(&root_id, "src/nested/hello.txt", "src/nested/copy.txt")
            .expect("duplicate");
        owner
            .rename_or_move(&root_id, "src/nested/copy.txt", "src/renamed.txt")
            .expect("rename/move");
        assert!(root_dir.path().join("src/renamed.txt").exists());
        assert!(!root_dir.path().join("src/nested/copy.txt").exists());

        // Path traversal & symlink escape refused.
        assert!(matches!(
            owner.create_file(&root_id, "../evil.txt", "x"),
            Err(FileError::InvalidPath(_))
        ));
        #[cfg(unix)]
        assert!(matches!(
            owner.read_file(&root_id, "escape.txt", 1024),
            Err(FileError::InvalidPath(_))
        ));

        // Dirty open document refuses delete unless forced; clean delete moves to recoverable Trash.
        owner
            .open_document(&root_id, &key.relative_path)
            .expect("open");
        owner.edit_document(&key, "unsaved draft").expect("edit");
        assert!(matches!(
            owner.delete_path(&root_id, &key.relative_path, DeleteMode::Trash, false),
            Err(FileError::DirtyDocumentDeleteRefused(_))
        ));
        owner.save_document(&key).expect("save");
        let trashed = owner
            .delete_path(&root_id, &key.relative_path, DeleteMode::Trash, false)
            .expect("trash delete")
            .expect("trash path");
        assert!(
            trashed.exists(),
            "deleted file must be recoverable in trash"
        );
        assert_eq!(
            fs::read_to_string(&trashed).expect("read trash"),
            "unsaved draft"
        );
    }

    #[test]
    fn p3_at_16_fault_injection_before_and_after_replace_reconciles_across_restart() {
        let prof = tempdir().expect("profile");
        let trash = tempdir().expect("trash");
        let root_dir = tempdir().expect("root");
        let file = root_dir.path().join("state.toml");
        fs::write(&file, "version = 1\n").expect("write v1");

        let mut owner = WorkspaceFileOwner::open_with_trash_dir(prof.path(), trash.path());
        let root_id = admit_local_root(
            &mut owner,
            "proj-crash",
            "local",
            FileRootDomain::ProjectCheckout,
            root_dir.path(),
        );
        let key = DocumentKey::new(root_id.clone(), "state.toml");
        owner.open_document(&root_id, "state.toml").expect("open");
        owner.edit_document(&key, "version = 2\n").expect("edit v2");

        // 1. Fault BEFORE replace -> target still has complete v1, zero partial bytes.
        let err_before = owner
            .save_document_with_fault(&key, FaultInjection::BeforeReplace)
            .expect_err("fault before replace");
        assert!(matches!(err_before, FileError::Io(_)));
        assert_eq!(
            fs::read_to_string(&file).expect("v1 intact"),
            "version = 1\n"
        );

        // 2. Fault AFTER replace BEFORE receipt -> disk ALREADY has v2; restart reconciles cleanly!
        let err_after = owner
            .save_document_with_fault(&key, FaultInjection::AfterReplaceBeforeReceipt)
            .expect_err("fault after replace");
        assert!(matches!(err_after, FileError::PublishReceiptLost { .. }));
        assert_eq!(
            fs::read_to_string(&file).expect("v2 on disk"),
            "version = 2\n"
        );

        // Retry before restart reconciles idempotently with zero false conflict!
        let retry_receipt = owner.save_document(&key).expect("idempotent retry");
        assert!(retry_receipt.reconciled_prior_commit);
        assert!(!owner.document(&key).expect("doc").dirty);

        // 3. Repeat AfterReplaceBeforeReceipt and simulate full app restart.
        owner.edit_document(&key, "version = 3\n").expect("edit v3");
        let _ = owner.save_document_with_fault(&key, FaultInjection::AfterReplaceBeforeReceipt);
        drop(owner);

        let mut restarted = WorkspaceFileOwner::open_with_trash_dir(prof.path(), trash.path());
        let doc_after_restart = restarted
            .open_document(&root_id, "state.toml")
            .expect("open after restart");
        assert_eq!(doc_after_restart.working_text, "version = 3\n");
        assert!(!doc_after_restart.dirty);
        assert!(doc_after_restart.pending_conflict.is_none());
    }

    #[test]
    fn p3_at_17_multi_root_watch_duplicate_rel_names_and_cancelable_search() {
        let prof = tempdir().expect("profile");
        let trash = tempdir().expect("trash");
        let root_a = tempdir().expect("root_a");
        let root_b = tempdir().expect("root_b");
        fs::write(root_a.path().join("README.md"), "Alpha unique token").expect("write a");
        fs::write(root_b.path().join("README.md"), "Beta unique token").expect("write b");

        let mut owner = WorkspaceFileOwner::open_with_trash_dir(prof.path(), trash.path());
        let id_a = admit_local_root(
            &mut owner,
            "root-a",
            "local",
            FileRootDomain::ProjectCheckout,
            root_a.path(),
        );
        let id_b = admit_local_root(
            &mut owner,
            "root-b",
            "local",
            FileRootDomain::PersonalFolder,
            root_b.path(),
        );

        // Search returns BOTH README.md files with distinct root_id and domain!
        let cancel = AtomicBool::new(false);
        let file_res = owner.search_files("readme", None, 20, &cancel);
        assert_eq!(file_res.matches.len(), 2);
        let root_ids: std::collections::BTreeSet<&str> = file_res
            .matches
            .iter()
            .map(|m| m.root_id.as_str())
            .collect();
        assert!(root_ids.contains("root-a"));
        assert!(root_ids.contains("root-b"));

        let content_res = owner.search_content("unique token", None, 20, &cancel);
        assert_eq!(content_res.matches.len(), 2);

        // Pre-cancelled search stops immediately.
        let already_cancelled = AtomicBool::new(true);
        let cancelled_res = owner.search_content("unique token", None, 20, &already_cancelled);
        assert!(cancelled_res.cancelled);
        assert!(cancelled_res.matches.is_empty());

        // Real notify watcher detects external edit in root_b; forgetting root_b stops events & keeps file!
        let key_b = DocumentKey::new(id_b.clone(), "README.md");
        owner.open_document(&id_b, "README.md").expect("open b");
        thread::sleep(Duration::from_millis(120));
        fs::write(root_b.path().join("README.md"), "Beta watcher updated").expect("ext write b");

        let mut saw_event = false;
        for _ in 0..25 {
            let evs = owner.drain_watch_events();
            if evs
                .iter()
                .any(|e| e.root_id == id_b && e.relative_path == "README.md")
            {
                saw_event = true;
                break;
            }
            thread::sleep(Duration::from_millis(60));
        }
        assert!(
            saw_event,
            "notify watcher must emit root-qualified event for root_b"
        );
        assert!(
            owner
                .document(&key_b)
                .expect("doc b")
                .working_text
                .contains("watcher updated")
        );

        // Forget root_b: stops watching, drops catalog entries, preserves source file!
        assert!(owner.forget_root(&id_b));
        let after_forget = owner.search_files("readme", None, 20, &cancel);
        assert_eq!(after_forget.matches.len(), 1);
        assert_eq!(after_forget.matches[0].root_id, id_a);
        assert_eq!(
            fs::read_to_string(root_b.path().join("README.md")).expect("source intact"),
            "Beta watcher updated"
        );
    }

    #[test]
    fn p3_at_18_19_20_pinned_vs_live_context_revocation_catalog_and_env_isolation() {
        let prof = tempdir().expect("profile");
        let trash = tempdir().expect("trash");
        let local_root = tempdir().expect("local_root");
        let remote_root = tempdir().expect("remote_root");
        fs::write(
            local_root.path().join("notes.md"),
            "line1\noriginal body\nline3\n",
        )
        .expect("write local");
        fs::write(remote_root.path().join("notes.md"), "remote host notes").expect("write remote");

        let mut owner = WorkspaceFileOwner::open_with_trash_dir(prof.path(), trash.path());
        let local_id = admit_local_root(
            &mut owner,
            "personal-local",
            "local",
            FileRootDomain::PersonalFolder,
            local_root.path(),
        );
        let remote_id = admit_local_root(
            &mut owner,
            "remote-proj",
            "mac-mini",
            FileRootDomain::ProjectCheckout,
            remote_root.path(),
        );

        // P3-AT-19: index personal folder without copying or adding `.git`.
        let status = owner.index_root(&local_id).expect("index local");
        assert_eq!(status.indexed_files, 1);
        assert!(!local_root.path().join(".git").exists());
        assert_eq!(owner.catalog.search_catalog("original body", 10).len(), 1);

        // P3-AT-18: attach both PinnedSnapshot and LiveReference before modifying file!
        let pinned = owner
            .create_file_context_binding(
                &local_id,
                "notes.md",
                FileContextMode::PinnedSnapshot,
                None,
            )
            .expect("pinned");
        let live = owner
            .create_file_context_binding(
                &local_id,
                "notes.md",
                FileContextMode::LiveReference,
                None,
            )
            .expect("live");

        // Modify file on disk after attaching.
        fs::write(
            local_root.path().join("notes.md"),
            "line1\nupdated body\nline3\n",
        )
        .expect("update local");

        let local_env = EnvironmentId::new("local");
        let pinned_receipt = owner
            .resolve_context_for_send(&local_env, "att-pinned", &pinned)
            .expect("resolve pinned");
        let live_receipt = owner
            .resolve_context_for_send(&local_env, "att-live", &live)
            .expect("resolve live");

        assert!(
            pinned_receipt.excerpt_preview.contains("original body"),
            "pinned snapshot must resolve exact historical bytes"
        );
        assert!(!pinned_receipt.resolved_newer_than_attached);
        assert!(
            live_receipt.excerpt_preview.contains("updated body"),
            "live reference must resolve updated bytes"
        );
        assert!(live_receipt.resolved_newer_than_attached);
        assert_ne!(pinned_receipt.resolved_sha256, live_receipt.resolved_sha256);

        // P3-AT-20: remote context bound to `mac-mini` MUST refuse resolving on `local`!
        let remote_binding = owner
            .create_file_context_binding(
                &remote_id,
                "notes.md",
                FileContextMode::LiveReference,
                None,
            )
            .expect("remote binding");
        let mismatch = owner
            .resolve_context_for_send(&local_env, "att-remote", &remote_binding)
            .expect_err("must refuse resolving mac-mini context on local env");
        assert!(matches!(mismatch, FileError::EnvironmentMismatch { .. }));

        // Revoking root blocks live reference cleanly while leaving source bytes untouched!
        owner.forget_root(&local_id);
        let revoked_err = owner
            .resolve_context_for_send(&local_env, "att-live-after-revoke", &live)
            .expect_err("revoked root must fail live resolution");
        assert!(matches!(revoked_err, FileError::RootRevoked(_)));
        assert!(
            fs::read_to_string(local_root.path().join("notes.md"))
                .expect("source intact")
                .contains("updated body")
        );
    }
}
