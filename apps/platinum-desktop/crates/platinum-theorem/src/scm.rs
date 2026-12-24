//! Real scoped Git, hunk staging, worktree, and anchored review operations
//! (`PTD-017`, `PTD-020`, `PTD-021`, `PTD-AT-11`, `PTD-AT-14`, `PTD-P07`).
//!
//! Operates directly via Git plumbing against explicit repository roots without
//! crossing sibling boundaries. Selected-hunk commits use an isolated temporary
//! index seeded from `HEAD` plus atomic `git update-ref` CAS against
//! `expected_head`, preserving unrelated staged patches in the real index AND
//! unselected edits in the worktree (`PTD-AT-11`).

use platinum_core::ids::{RepositoryId, RunId};
use platinum_core::profile_file::{QuarantinedFile, load_or_quarantine};
use platinum_core::settings::atomic_write;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// One changed file entry reported by `git status --porcelain=v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmFileChange {
    pub path: String,
    pub index_status: char,
    pub worktree_status: char,
    pub conflict: bool,
}

/// Authoritative status snapshot of one Git repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmStatus {
    pub repository_root: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    pub changes: Vec<ScmFileChange>,
}

/// One parsed unified diff hunk with a complete self-contained patch ready for `git apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmHunk {
    pub path: String,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub header: String,
    /// Full patch including `diff --git` / `---` / `+++` headers + this single hunk.
    pub patch: String,
}

/// Repository-grouped diff view for multi-repository projects (`PTD-017`, `PTD-AT-14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryDiffGroup {
    pub repository_id: RepositoryId,
    pub label: String,
    pub root_path: PathBuf,
    pub head: String,
    pub raw_diff: String,
    pub hunks: Vec<ScmHunk>,
}

/// Side of a diff line for anchored review comments (`PTD-021`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSide {
    Old,
    New,
}

/// Review comment anchored to exact `(repository, worktree, base_head, head_sha, path, side, line)` (`PTD-021`, `V2-03`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredReviewDraft {
    pub draft_id: String,
    pub repository_id: RepositoryId,
    pub base_head: String,
    pub head_sha: String,
    pub path: String,
    pub side: ReviewSide,
    pub line: u32,
    pub body: String,
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_content_digest: Option<String>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Registered local worktree candidate used for unambiguous project-to-checkout resolution (`V2-02`, `BS-018`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCandidate {
    pub repository_id: RepositoryId,
    pub canonical_path: PathBuf,
    pub basename: String,
    pub head: String,
    pub label: String,
}

/// Hint supplied when binding a logical project to one of the registered local checkouts (`V2-02`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutHint {
    pub repository_id: Option<RepositoryId>,
    pub canonical_path: Option<PathBuf>,
    pub basename: Option<String>,
    pub head: Option<String>,
}

/// Result of resolving a project checkout hint against registered worktrees (`V2-02`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckoutBindingDecision {
    Bound(RepositoryId),
    AmbiguousRequiresUserDecision {
        candidates: Vec<WorktreeCandidate>,
        reason: String,
    },
    Unmatched {
        reason: String,
    },
}

/// Compute a stable canonical [`RepositoryId`] from a worktree's canonical path
/// (never list index, basename alone, or `HEAD`, `V2-02`, `BS-018`).
#[must_use]
pub fn canonical_repository_id(path: &Path) -> RepositoryId {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    RepositoryId::new(format!("repo-{}", &hex[..16]))
}

/// Produce human-readable repository labels, disambiguating duplicate basenames as
/// `parent_name/basename` (and short canonical suffix if parent/basename also collide, `V2-02`).
#[must_use]
pub fn disambiguated_repo_labels(paths: &[PathBuf]) -> Vec<String> {
    let mut base_counts: BTreeMap<String, usize> = BTreeMap::new();
    let bases: Vec<String> = paths
        .iter()
        .map(|p| {
            let b = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("repo")
                .to_string();
            *base_counts.entry(b.clone()).or_insert(0) += 1;
            b
        })
        .collect();

    let mut parent_base_counts: BTreeMap<String, usize> = BTreeMap::new();
    let parent_bases: Vec<String> = paths
        .iter()
        .zip(&bases)
        .map(|(p, base)| {
            let candidate = p
                .parent()
                .and_then(|par| par.file_name())
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .map_or_else(|| base.clone(), |par| format!("{par}/{base}"));
            *parent_base_counts.entry(candidate.clone()).or_insert(0) += 1;
            candidate
        })
        .collect();

    paths
        .iter()
        .enumerate()
        .map(|(ix, path)| {
            let base = &bases[ix];
            if base_counts.get(base).copied().unwrap_or(0) <= 1 {
                return base.clone();
            }
            let pb = &parent_bases[ix];
            if parent_base_counts.get(pb).copied().unwrap_or(0) <= 1 {
                return pb.clone();
            }
            let rid = canonical_repository_id(path);
            let short = rid.as_str().trim_start_matches("repo-");
            format!("{pb} ({})", &short[..6.min(short.len())])
        })
        .collect()
}

/// Resolve a project checkout binding against registered worktree candidates (`V2-02`).
///
/// Refuses to silently pick index `0` when multiple worktrees share the same basename/HEAD.
#[must_use]
pub fn resolve_project_worktree_binding(
    candidates: &[WorktreeCandidate],
    requested_hint: &CheckoutHint,
) -> CheckoutBindingDecision {
    if let Some(ref rid) = requested_hint.repository_id {
        if let Some(found) = candidates.iter().find(|c| &c.repository_id == rid) {
            return CheckoutBindingDecision::Bound(found.repository_id.clone());
        }
        return CheckoutBindingDecision::Unmatched {
            reason: format!("repository `{rid}` is not registered in this workspace"),
        };
    }

    if let Some(ref req_path) = requested_hint.canonical_path {
        let canon = fs::canonicalize(req_path).unwrap_or_else(|_| req_path.clone());
        if let Some(found) = candidates.iter().find(|c| c.canonical_path == canon) {
            return CheckoutBindingDecision::Bound(found.repository_id.clone());
        }
        return CheckoutBindingDecision::Unmatched {
            reason: format!("no registered worktree matches path `{}`", canon.display()),
        };
    }

    let matched: Vec<WorktreeCandidate> = candidates
        .iter()
        .filter(|c| {
            let base_ok = requested_hint
                .basename
                .as_ref()
                .is_none_or(|b| c.basename == *b);
            let head_ok = requested_hint.head.as_ref().is_none_or(|h| c.head == *h);
            base_ok && head_ok
        })
        .cloned()
        .collect();

    match matched.len() {
        0 => CheckoutBindingDecision::Unmatched {
            reason: "no registered worktree matches the requested checkout hint".to_string(),
        },
        1 => CheckoutBindingDecision::Bound(matched[0].repository_id.clone()),
        n => CheckoutBindingDecision::AmbiguousRequiresUserDecision {
            candidates: matched,
            reason: format!(
                "{n} registered worktrees match the requested basename/HEAD; select an explicit canonical worktree"
            ),
        },
    }
}

/// Compute a SHA-256 content digest (`sha256:<hex>`) for one anchored source line (`V2-03`).
#[must_use]
pub fn compute_line_content_digest(line_text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(line_text.as_bytes());
    format!("sha256:{:x}", hasher.finalize())
}

/// Read one 1-based line from a file inside `repo_root`, returning `None` if absent.
#[must_use]
pub fn read_worktree_line(repo_root: &Path, rel_path: &str, line_1_based: u32) -> Option<String> {
    if line_1_based == 0 {
        return None;
    }
    let content = fs::read_to_string(repo_root.join(rel_path)).ok()?;
    content
        .lines()
        .nth((line_1_based - 1) as usize)
        .map(ToString::to_string)
}

/// Decode a Git-quoted path (stripping surrounding quotes and decoding C-octal UTF-8
/// escape sequences such as `\303\251` -> `é`, `\316\264` -> `δ`, `\"`, `\\`, `\t`, `\n`).
#[must_use]
pub fn unquote_git_path(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let inner = if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        return trimmed.to_string();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if (b'0'..=b'7').contains(&next) && i + 3 < bytes.len() {
                let d1 = bytes[i + 1];
                let d2 = bytes[i + 2];
                let d3 = bytes[i + 3];
                if (b'0'..=b'7').contains(&d2) && (b'0'..=b'7').contains(&d3) {
                    let val =
                        ((d1 - b'0') as u16) * 64 + ((d2 - b'0') as u16) * 8 + ((d3 - b'0') as u16);
                    out.push((val & 0xFF) as u8);
                    i += 4;
                    continue;
                }
            }
            match next {
                b'\\' => out.push(b'\\'),
                b'"' => out.push(b'"'),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'a' => out.push(0x07),
                b'b' => out.push(0x08),
                b'f' => out.push(0x0C),
                b'v' => out.push(0x0B),
                other => out.push(other),
            }
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Prepared selected-hunk commit capturing exact repository, HEAD, and patches (`PTD-020`, `PTD-AT-11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedHunkCommit {
    pub repository_root: PathBuf,
    pub expected_head: String,
    pub selected_hunks: Vec<ScmHunk>,
    pub message: String,
}

/// Prepared whole-file selective commit bound to exact HEAD (`P3-10`, `P3-AT-24`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedFileCommit {
    pub repository_root: PathBuf,
    pub expected_head: String,
    pub selected_paths: Vec<String>,
    pub message: String,
}

/// Local branch entry (`P3-10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    pub is_current: bool,
}

/// Linked worktree entry (`P3-10`, `PTD-020`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
    pub held_by_run: Option<RunId>,
}

/// Bounded output from a project script executed inside an explicit repository root (`P3-10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRunOutcome {
    pub repository_root: PathBuf,
    pub command: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedReviewDrafts {
    schema_version: u32,
    drafts: Vec<AnchoredReviewDraft>,
}

/// Errors produced by real Git / SCM operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScmError {
    #[error("stale HEAD precondition on `{repo}`: expected {expected}, actual {actual}")]
    StaleHead {
        repo: String,
        expected: String,
        actual: String,
    },
    #[error("no hunks selected for commit")]
    NoHunksSelected,
    #[error("no files selected for commit")]
    NoFilesSelected,
    #[error("cannot remove worktree `{path}` while held by active run `{run_id}`")]
    WorktreeHeldByActiveRun { path: String, run_id: String },
    #[error("path `{path}` escapes repository root `{root}`")]
    PathEscape { path: String, root: String },
    #[error("git command `{args}` failed: {stderr}")]
    GitCommand { args: String, stderr: String },
    #[error("review draft identity conflict for `{draft_id}`: {reason}")]
    DraftIdentityConflict { draft_id: String, reason: String },
    #[error("failed to persist review draft `{draft_id}`: {recovery}")]
    DraftPersistFailed { draft_id: String, recovery: String },
    #[error("SCM I/O failed: {0}")]
    Io(String),
}

/// Real Git plumbing engine for single- and multi-repository workspaces.
#[derive(Debug, Clone, Default)]
pub struct ScmService {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    /// Linked worktree paths currently held by active (including archived) runs (`PTD-020`).
    active_worktree_holders: BTreeMap<PathBuf, RunId>,
    /// Anchored review drafts keyed by draft ID (`PTD-021`, `P3-10`).
    review_drafts: BTreeMap<String, AnchoredReviewDraft>,
    /// Optional single-shot persistence failure injection for simulated disk-full tests (`V2-03`).
    fail_next_draft_persist: Option<String>,
}

impl ScmService {
    /// Create a new in-memory SCM service.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a durable SCM service persisting anchored review drafts across restarts (`P3-10`, `P3-AT-25`).
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (parsed, quarantined) = load_or_quarantine::<PersistedReviewDrafts>(&path);
        Self {
            storage_path: Some(path),
            quarantined,
            active_worktree_holders: BTreeMap::new(),
            review_drafts: parsed
                .drafts
                .into_iter()
                .map(|d| (d.draft_id.clone(), d))
                .collect(),
            fail_next_draft_persist: None,
        }
    }

    /// Inject a one-shot write error on the next checked review-draft flush (for `V2-03` disk-full tests).
    pub fn inject_next_draft_persist_failure(&mut self, reason: impl Into<String>) {
        self.fail_next_draft_persist = Some(reason.into());
    }

    /// The damaged review-drafts file this service could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// Atomically persist all review drafts, returning an actionable [`ScmError::DraftPersistFailed`]
    /// on failure while keeping in-memory drafts intact (`V2-03`).
    pub fn flush_review_drafts_checked(&mut self, draft_id: &str) -> Result<(), ScmError> {
        if let Some(injected) = self.fail_next_draft_persist.take() {
            return Err(ScmError::DraftPersistFailed {
                draft_id: draft_id.to_string(),
                recovery: format!(
                    "disk write failed ({injected}); your live draft remains in memory — free disk space or retry saving"
                ),
            });
        }
        let Some(ref path) = self.storage_path else {
            return Ok(());
        };
        let persisted = PersistedReviewDrafts {
            schema_version: 1,
            drafts: self.review_drafts.values().cloned().collect(),
        };
        let bytes =
            serde_json::to_vec_pretty(&persisted).map_err(|err| ScmError::DraftPersistFailed {
                draft_id: draft_id.to_string(),
                recovery: format!(
                    "failed to serialize review drafts ({err}); live draft kept in memory"
                ),
            })?;
        atomic_write(path, &bytes).map_err(|err| ScmError::DraftPersistFailed {
            draft_id: draft_id.to_string(),
            recovery: format!(
                "could not write `{}` ({err}); your live draft remains in memory — free disk space or verify folder permissions and retry",
                path.display()
            ),
        })
    }

    fn flush_review_drafts(&self) {
        let Some(ref path) = self.storage_path else {
            return;
        };
        let persisted = PersistedReviewDrafts {
            schema_version: 1,
            drafts: self.review_drafts.values().cloned().collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = atomic_write(path, &bytes);
        }
    }

    /// Record that an active run holds a worktree so removal is refused (`PTD-020`).
    pub fn hold_worktree(&mut self, worktree_path: PathBuf, run_id: RunId) {
        self.active_worktree_holders.insert(worktree_path, run_id);
    }

    /// Release a run's hold on a worktree.
    pub fn release_worktree(&mut self, worktree_path: &Path) {
        self.active_worktree_holders.remove(worktree_path);
    }

    /// Read authoritative Git status and HEAD for `repo_root`.
    pub fn status(&self, repo_root: &Path) -> Result<ScmStatus, ScmError> {
        let head = run_git_stdout(repo_root, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        let branch = run_git_stdout(repo_root, &["symbolic-ref", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let porcelain = run_git_stdout(repo_root, &["status", "--porcelain=v1"])?;
        let mut changes = Vec::new();
        for line in porcelain.lines() {
            if line.len() < 4 {
                continue;
            }
            let bytes = line.as_bytes();
            let index_status = bytes[0] as char;
            let worktree_status = bytes[1] as char;
            let raw_path = &line[3..];
            let path = parse_porcelain_path(raw_path);
            let conflict = matches!(
                (index_status, worktree_status),
                ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D')
            );
            changes.push(ScmFileChange {
                path,
                index_status,
                worktree_status,
                conflict,
            });
        }
        Ok(ScmStatus {
            repository_root: repo_root.to_path_buf(),
            branch,
            head,
            changes,
        })
    }

    /// Read unified diff (unstaged or staged) and parse into individually stageable hunks.
    pub fn diff_hunks(
        &self,
        repo_root: &Path,
        staged: bool,
    ) -> Result<(String, Vec<ScmHunk>), ScmError> {
        let args: &[&str] = if staged {
            &["diff", "--cached", "--unified=3"]
        } else {
            &["diff", "--unified=3"]
        };
        let raw = run_git_stdout(repo_root, args)?;
        let hunks = parse_unified_diff(&raw);
        Ok((raw, hunks))
    }

    /// Group real diffs across multiple repositories without leaking paths between roots (`PTD-AT-14`).
    pub fn multi_repo_diffs(
        &self,
        repos: &[(RepositoryId, String, PathBuf)],
    ) -> Result<Vec<RepositoryDiffGroup>, ScmError> {
        let mut groups = Vec::new();
        for (repo_id, label, root) in repos {
            let status = self.status(root)?;
            let (raw_diff, hunks) = self.diff_hunks(root, false)?;
            if !raw_diff.is_empty() || !status.changes.is_empty() {
                groups.push(RepositoryDiffGroup {
                    repository_id: repo_id.clone(),
                    label: label.clone(),
                    root_path: root.clone(),
                    head: status.head,
                    raw_diff,
                    hunks,
                });
            }
        }
        Ok(groups)
    }

    /// Write a file strictly contained inside `repo_root` (`PTD-AT-14`).
    pub fn write_contained_file(
        &self,
        repo_root: &Path,
        rel_path: &str,
        contents: &str,
    ) -> Result<PathBuf, ScmError> {
        let canonical_root =
            fs::canonicalize(repo_root).map_err(|err| ScmError::Io(err.to_string()))?;
        let candidate = canonical_root.join(rel_path);
        if let Some(parent) = candidate.parent() {
            fs::create_dir_all(parent).map_err(|err| ScmError::Io(err.to_string()))?;
        }
        let parent_canon = fs::canonicalize(candidate.parent().unwrap_or(&canonical_root))
            .map_err(|err| ScmError::Io(err.to_string()))?;
        if !parent_canon.starts_with(&canonical_root) {
            return Err(ScmError::PathEscape {
                path: rel_path.to_string(),
                root: canonical_root.display().to_string(),
            });
        }
        fs::write(&candidate, contents).map_err(|err| ScmError::Io(err.to_string()))?;
        Ok(candidate)
    }

    /// Stage one selected hunk into the real Git index via `git apply --cached`.
    pub fn stage_hunk(&self, repo_root: &Path, hunk: &ScmHunk) -> Result<(), ScmError> {
        run_git_with_stdin(
            repo_root,
            &["apply", "--cached", "--unidiff-zero", "-"],
            hunk.patch.as_bytes(),
            &[],
        )?;
        Ok(())
    }

    /// Prepare a selected-hunk commit bound to the current exact `HEAD`.
    pub fn prepare_hunk_commit(
        &self,
        repo_root: &Path,
        selected_hunks: Vec<ScmHunk>,
        message: impl Into<String>,
    ) -> Result<PreparedHunkCommit, ScmError> {
        if selected_hunks.is_empty() {
            return Err(ScmError::NoHunksSelected);
        }
        let head = run_git_stdout(repo_root, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        Ok(PreparedHunkCommit {
            repository_root: repo_root.to_path_buf(),
            expected_head: head,
            selected_hunks,
            message: message.into(),
        })
    }

    /// Commit ONLY the selected hunks while enforcing an exact `expected_head` CAS,
    /// preserving any unrelated already-staged patches in the real index AND any
    /// unselected edits in the worktree (`PTD-020`, `PTD-AT-11`).
    pub fn confirm_hunk_commit(&self, prepared: &PreparedHunkCommit) -> Result<String, ScmError> {
        if prepared.selected_hunks.is_empty() {
            return Err(ScmError::NoHunksSelected);
        }
        let repo = &prepared.repository_root;
        let current_head = run_git_stdout(repo, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        if current_head != prepared.expected_head {
            return Err(ScmError::StaleHead {
                repo: repo.display().to_string(),
                expected: prepared.expected_head.clone(),
                actual: current_head,
            });
        }

        // Build commit tree in an isolated temporary index seeded from expected_head.
        let tmp_dir = tempfile::tempdir().map_err(|err| ScmError::Io(err.to_string()))?;
        let tmp_index = tmp_dir.path().join("tmp-index");
        let tmp_index_str = tmp_index.to_string_lossy().into_owned();
        let env = [("GIT_INDEX_FILE", tmp_index_str.as_str())];

        run_git_env(repo, &["read-tree", &prepared.expected_head], &env)?;
        let mut touched_paths = BTreeSet::new();
        for hunk in &prepared.selected_hunks {
            run_git_with_stdin(
                repo,
                &["apply", "--cached", "-"],
                hunk.patch.as_bytes(),
                &env,
            )?;
            touched_paths.insert(hunk.path.clone());
        }

        let new_tree = run_git_env(repo, &["write-tree"], &env)?.trim().to_string();
        let new_commit = run_git_with_stdin(
            repo,
            &["commit-tree", &new_tree, "-p", &prepared.expected_head],
            prepared.message.as_bytes(),
            &env,
        )?
        .trim()
        .to_string();

        // Advance HEAD/branch atomically with compare-and-swap on expected_head.
        let head_ref = run_git_stdout(repo, &["symbolic-ref", "-q", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_string());
        run_git_stdout(
            repo,
            &[
                "update-ref",
                &head_ref,
                &new_commit,
                &prepared.expected_head,
            ],
        )
        .map_err(|_| {
            let actual = run_git_stdout(repo, &["rev-parse", "HEAD"])
                .unwrap_or_default()
                .trim()
                .to_string();
            ScmError::StaleHead {
                repo: repo.display().to_string(),
                expected: prepared.expected_head.clone(),
                actual,
            }
        })?;

        // Synchronize ONLY the committed paths' blobs into the real Git index so:
        // - Unrelated already-staged files (e.g., `kept.txt`) keep their exact staged patch
        // - Committed hunks no longer show as staged deletions against the new HEAD
        // - Worktree files on disk remain completely untouched (keeping unselected hunks!).
        for path in touched_paths {
            let ls_entry = run_git_stdout(repo, &["ls-tree", &new_commit, "--", &path])?;
            if let Some(line) = ls_entry.lines().next() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 3 {
                    let mode = parts[0];
                    let blob = parts[2];
                    let cacheinfo = format!("{mode},{blob},{path}");
                    run_git_stdout(repo, &["update-index", "--cacheinfo", &cacheinfo])?;
                }
            }
        }

        Ok(new_commit)
    }

    /// Stage one file into the repository's real Git index (`P3-10`).
    pub fn stage_file(&self, repo_root: &Path, rel_path: &str) -> Result<(), ScmError> {
        run_git_stdout(repo_root, &["add", "--", rel_path])?;
        Ok(())
    }

    /// Unstage one file from the repository's real Git index without modifying worktree (`P3-10`).
    pub fn unstage_file(&self, repo_root: &Path, rel_path: &str) -> Result<(), ScmError> {
        run_git_stdout(repo_root, &["reset", "HEAD", "--", rel_path])?;
        Ok(())
    }

    /// Prepare a whole-file selective commit bound to exact current `HEAD` (`P3-AT-24`).
    pub fn prepare_file_commit(
        &self,
        repo_root: &Path,
        selected_paths: Vec<String>,
        message: impl Into<String>,
    ) -> Result<PreparedFileCommit, ScmError> {
        if selected_paths.is_empty() {
            return Err(ScmError::NoFilesSelected);
        }
        let head = run_git_stdout(repo_root, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        Ok(PreparedFileCommit {
            repository_root: repo_root.to_path_buf(),
            expected_head: head,
            selected_paths,
            message: message.into(),
        })
    }

    /// Commit ONLY the selected whole files from the working tree using an isolated
    /// temporary index seeded from `expected_head` + atomic `update-ref` CAS (`P3-AT-24`).
    ///
    /// Excluded files retain BOTH their staged index blob (version A) AND their unstaged
    /// working-tree contents (version B) completely untouched!
    pub fn confirm_file_commit(&self, prepared: &PreparedFileCommit) -> Result<String, ScmError> {
        if prepared.selected_paths.is_empty() {
            return Err(ScmError::NoFilesSelected);
        }
        let repo = &prepared.repository_root;
        let current_head = run_git_stdout(repo, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        if current_head != prepared.expected_head {
            return Err(ScmError::StaleHead {
                repo: repo.display().to_string(),
                expected: prepared.expected_head.clone(),
                actual: current_head,
            });
        }

        let tmp_dir = tempfile::tempdir().map_err(|err| ScmError::Io(err.to_string()))?;
        let tmp_index = tmp_dir.path().join("tmp-file-index");
        let tmp_index_str = tmp_index.to_string_lossy().into_owned();
        let env = [("GIT_INDEX_FILE", tmp_index_str.as_str())];

        run_git_env(repo, &["read-tree", &prepared.expected_head], &env)?;
        for path in &prepared.selected_paths {
            let full = repo.join(path);
            if full.exists() {
                run_git_env(repo, &["add", "--", path], &env)?;
            } else {
                run_git_env(
                    repo,
                    &["rm", "--cached", "--ignore-unmatch", "--", path],
                    &env,
                )?;
            }
        }

        let new_tree = run_git_env(repo, &["write-tree"], &env)?.trim().to_string();
        let new_commit = run_git_with_stdin(
            repo,
            &["commit-tree", &new_tree, "-p", &prepared.expected_head],
            prepared.message.as_bytes(),
            &env,
        )?
        .trim()
        .to_string();

        let head_ref = run_git_stdout(repo, &["symbolic-ref", "-q", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_string());
        run_git_stdout(
            repo,
            &[
                "update-ref",
                &head_ref,
                &new_commit,
                &prepared.expected_head,
            ],
        )
        .map_err(|_| {
            let actual = run_git_stdout(repo, &["rev-parse", "HEAD"])
                .unwrap_or_default()
                .trim()
                .to_string();
            ScmError::StaleHead {
                repo: repo.display().to_string(),
                expected: prepared.expected_head.clone(),
                actual,
            }
        })?;

        // Sync ONLY the committed paths into the real index so excluded files keep
        // their exact prior staged index blobs AND unstaged worktree edits!
        for path in &prepared.selected_paths {
            let ls_entry = run_git_stdout(repo, &["ls-tree", &new_commit, "--", path])?;
            if let Some(line) = ls_entry.lines().next() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 3 {
                    let mode = parts[0];
                    let blob = parts[2];
                    let cacheinfo = format!("{mode},{blob},{path}");
                    run_git_stdout(repo, &["update-index", "--add", "--cacheinfo", &cacheinfo])?;
                }
            } else {
                let _ = run_git_stdout(repo, &["update-index", "--force-remove", "--", path]);
            }
        }
        Ok(new_commit)
    }

    /// List local branches inside one repository (`P3-10`).
    pub fn list_branches(&self, repo_root: &Path) -> Result<Vec<BranchInfo>, ScmError> {
        let out = run_git_stdout(
            repo_root,
            &[
                "for-each-ref",
                "--format=%(HEAD)%(refname:short)",
                "refs/heads",
            ],
        )?;
        Ok(out
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                let is_current = line.starts_with('*');
                let name = line.trim_start_matches(['*', ' ']).trim().to_string();
                BranchInfo { name, is_current }
            })
            .collect())
    }

    /// Create and check out a new branch inside one repository (`P3-10`).
    pub fn create_and_checkout_branch(
        &self,
        repo_root: &Path,
        branch_name: &str,
    ) -> Result<(), ScmError> {
        run_git_stdout(repo_root, &["checkout", "-b", branch_name])?;
        Ok(())
    }

    /// Check out an existing branch inside one repository (`P3-10`).
    pub fn checkout_branch(&self, repo_root: &Path, branch_name: &str) -> Result<(), ScmError> {
        run_git_stdout(repo_root, &["checkout", branch_name])?;
        Ok(())
    }

    /// List linked worktrees for a repository (`P3-10`).
    pub fn list_worktrees(&self, repo_root: &Path) -> Result<Vec<WorktreeInfo>, ScmError> {
        let raw = run_git_stdout(repo_root, &["worktree", "list", "--porcelain"])?;
        let mut items = Vec::new();
        let mut cur_path: Option<PathBuf> = None;
        let mut cur_head = String::new();
        let mut cur_branch: Option<String> = None;
        for line in raw.lines().chain(std::iter::once("")) {
            if line.is_empty() {
                if let Some(p) = cur_path.take() {
                    let held = self.active_worktree_holders.get(&p).cloned();
                    items.push(WorktreeInfo {
                        path: p,
                        head: std::mem::take(&mut cur_head),
                        branch: cur_branch.take(),
                        held_by_run: held,
                    });
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("worktree ") {
                cur_path = Some(PathBuf::from(rest.trim()));
            } else if let Some(rest) = line.strip_prefix("HEAD ") {
                cur_head = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("branch refs/heads/") {
                cur_branch = Some(rest.trim().to_string());
            }
        }
        Ok(items)
    }

    /// Create a linked worktree on a new branch (`P3-10`).
    pub fn create_worktree(
        &self,
        repo_root: &Path,
        dest_path: &Path,
        branch_name: &str,
    ) -> Result<PathBuf, ScmError> {
        run_git_stdout(
            repo_root,
            &[
                "worktree",
                "add",
                "-b",
                branch_name,
                &dest_path.to_string_lossy(),
            ],
        )?;
        Ok(dest_path.to_path_buf())
    }

    /// Execute a repository-scoped project script explicitly inside `repo_root` (`P3-10`).
    pub fn run_project_script(
        &self,
        repo_root: &Path,
        command: &str,
    ) -> Result<ScriptRunOutcome, ScmError> {
        let output = Command::new("/bin/sh")
            .arg("-lc")
            .arg(command)
            .current_dir(repo_root)
            .output()
            .map_err(|e| ScmError::Io(e.to_string()))?;
        Ok(ScriptRunOutcome {
            repository_root: repo_root.to_path_buf(),
            command: command.to_string(),
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// Stage all changes in one explicitly targeted repository and commit them (`PTD-AT-14`).
    pub fn commit_repository_all(
        &self,
        repo_root: &Path,
        message: &str,
    ) -> Result<String, ScmError> {
        run_git_stdout(repo_root, &["add", "-A"])?;
        run_git_stdout(repo_root, &["commit", "-m", message])?;
        Ok(run_git_stdout(repo_root, &["rev-parse", "HEAD"])?
            .trim()
            .to_string())
    }

    /// Remove a linked worktree, refusing if held by any active run (`PTD-020`).
    pub fn remove_worktree(&self, repo_root: &Path, worktree_path: &Path) -> Result<(), ScmError> {
        if let Some(run_id) = self.active_worktree_holders.get(worktree_path) {
            return Err(ScmError::WorktreeHeldByActiveRun {
                path: worktree_path.display().to_string(),
                run_id: run_id.to_string(),
            });
        }
        run_git_stdout(
            repo_root,
            &["worktree", "remove", &worktree_path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Create or update an anchored review draft bound to exact `(repo, worktree, base, head, path, side, line)`.
    ///
    /// Refuses cross-repository, cross-worktree, or cross-account `draft_id` overwrites (`V2-03` control),
    /// and preserves the live in-memory editing draft while returning an actionable recovery error if disk
    /// persistence fails (`V2-03`).
    pub fn upsert_review_draft_checked(
        &mut self,
        mut draft: AnchoredReviewDraft,
    ) -> Result<AnchoredReviewDraft, ScmError> {
        if let Some(existing) = self.review_drafts.get(&draft.draft_id) {
            let repo_mismatch = existing.repository_id != draft.repository_id;
            let wt_mismatch = existing.worktree_path.is_some()
                && draft.worktree_path.is_some()
                && existing.worktree_path != draft.worktree_path;
            let acct_mismatch = existing.account_id.is_some()
                && draft.account_id.is_some()
                && existing.account_id != draft.account_id;
            if repo_mismatch || wt_mismatch || acct_mismatch {
                return Err(ScmError::DraftIdentityConflict {
                    draft_id: draft.draft_id,
                    reason: format!(
                        "draft ID already belongs to repository `{}` (account {:?}, worktree {:?}); refusing overwrite",
                        existing.repository_id, existing.account_id, existing.worktree_path
                    ),
                });
            }
        }
        if draft.updated_at_ms == 0 {
            draft.updated_at_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
        }
        if draft.line_content_digest.is_none()
            && let Some(ref wt) = draft.worktree_path
            && let Some(line_text) = read_worktree_line(wt, &draft.path, draft.line)
        {
            draft.line_content_digest = Some(compute_line_content_digest(&line_text));
        }

        let id = draft.draft_id.clone();
        self.review_drafts.insert(id.clone(), draft.clone());
        self.flush_review_drafts_checked(&id)?;
        Ok(draft)
    }

    /// Create or update an anchored review draft (legacy best-effort wrapper around [`Self::upsert_review_draft_checked`]).
    pub fn upsert_review_draft(&mut self, draft: AnchoredReviewDraft) {
        let _ = self.upsert_review_draft_checked(draft);
    }

    /// Remove an anchored review draft by ID.
    pub fn remove_review_draft(&mut self, draft_id: &str) -> bool {
        let removed = self.review_drafts.remove(draft_id).is_some();
        if removed {
            self.flush_review_drafts();
        }
        removed
    }

    /// Reconcile review drafts for one repository against BOTH current `HEAD` AND live
    /// working-tree line content digest at `draft.line` (`V2-03`, `ACCEPTANCE-THEOREM-BLOCK-SYSTEM-1.0`).
    ///
    /// - Edits to unrelated files or hunks while `HEAD` stays fixed leave the draft non-stale (`stale == false`).
    /// - Editing the anchored line marks `stale = true` WITHOUT silently shifting `draft.line`.
    pub fn reconcile_review_worktree(
        &mut self,
        repository_id: &RepositoryId,
        repo_root: &Path,
    ) -> Result<(), ScmError> {
        let drafts: Vec<AnchoredReviewDraft> = self.review_drafts.values().cloned().collect();
        let staleness = self.review_draft_staleness(&drafts, repository_id, repo_root)?;
        self.apply_review_draft_staleness(&staleness);
        Ok(())
    }

    /// Which of `drafts` no longer match `repo_root`. Reads Git and the
    /// worktree but not the draft store.
    pub fn review_draft_staleness(
        &self,
        drafts: &[AnchoredReviewDraft],
        repository_id: &RepositoryId,
        repo_root: &Path,
    ) -> Result<Vec<(String, bool)>, ScmError> {
        let current_head = self.status(repo_root)?.head;
        let canonical_root =
            fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        let mut staleness = Vec::new();
        for draft in drafts {
            if &draft.repository_id != repository_id {
                continue;
            }
            if let Some(ref wt) = draft.worktree_path {
                let draft_canon = fs::canonicalize(wt).unwrap_or_else(|_| wt.clone());
                if draft_canon != canonical_root {
                    continue;
                }
            }
            let head_changed = draft.head_sha != current_head;
            let content_changed = if let Some(ref expected_digest) = draft.line_content_digest {
                let current_line = match draft.side {
                    ReviewSide::New => read_worktree_line(&canonical_root, &draft.path, draft.line),
                    ReviewSide::Old => {
                        read_head_file(&canonical_root, &draft.path)
                            .ok()
                            .and_then(|txt| {
                                draft.line.checked_sub(1).and_then(|ix| {
                                    txt.lines().nth(ix as usize).map(ToString::to_string)
                                })
                            })
                    }
                };
                match current_line {
                    Some(line_text) => compute_line_content_digest(&line_text) != *expected_digest,
                    None => true,
                }
            } else {
                false
            };
            staleness.push((draft.draft_id.clone(), head_changed || content_changed));
        }
        Ok(staleness)
    }

    /// Record the outcome of [`Self::review_draft_staleness`].
    pub fn apply_review_draft_staleness(&mut self, staleness: &[(String, bool)]) {
        let mut changed = false;
        for (draft_id, stale) in staleness {
            if let Some(draft) = self.review_drafts.get_mut(draft_id)
                && draft.stale != *stale
            {
                draft.stale = *stale;
                changed = true;
            }
        }
        if changed {
            self.flush_review_drafts();
        }
    }

    /// Validate all review drafts against a repository's current HEAD; stale drafts are preserved
    /// and marked `stale = true` rather than dropped or submitted silently (`PTD-021`).
    pub fn reconcile_review_head(&mut self, repository_id: &RepositoryId, current_head: &str) {
        let mut changed = false;
        for draft in self.review_drafts.values_mut() {
            if &draft.repository_id == repository_id {
                let next_stale = draft.head_sha != current_head;
                if draft.stale != next_stale {
                    draft.stale = next_stale;
                    changed = true;
                }
            }
        }
        if changed {
            self.flush_review_drafts();
        }
    }

    /// Re-anchor a preserved stale review draft onto a validated new HEAD.
    pub fn reanchor_review_draft(&mut self, draft_id: &str, new_head: impl Into<String>) -> bool {
        if let Some(draft) = self.review_drafts.get_mut(draft_id) {
            draft.head_sha = new_head.into();
            draft.stale = false;
            self.flush_review_drafts();
            true
        } else {
            false
        }
    }

    /// Read all review drafts.
    pub fn review_drafts(&self) -> impl Iterator<Item = &AnchoredReviewDraft> {
        self.review_drafts.values()
    }
}

/// Parse standard Git unified diff output into individually applicable [`ScmHunk`] patches.
pub fn parse_unified_diff(raw: &str) -> Vec<ScmHunk> {
    let mut hunks = Vec::new();
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let mut i = 0;
    let mut current_path = String::new();
    let mut file_header = String::new();

    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("diff --git ") {
            file_header.clear();
            file_header.push_str(line);
            current_path = parse_diff_git_b_path(line);
            i += 1;
            while i < lines.len()
                && !lines[i].starts_with("@@ ")
                && !lines[i].starts_with("diff --git ")
            {
                file_header.push_str(lines[i]);
                if let Some(rest) = lines[i].strip_prefix("+++ ") {
                    let unquoted = unquote_git_path(rest.trim_end());
                    if let Some(stripped) = unquoted.strip_prefix("b/") {
                        current_path = stripped.to_string();
                    }
                }
                i += 1;
            }
            continue;
        }

        if line.starts_with("@@ ") {
            let header = line.trim_end().to_string();
            let (old_start, old_count, new_start, new_count) = parse_hunk_header(&header);
            let mut body = String::new();
            body.push_str(line);
            i += 1;
            while i < lines.len()
                && !lines[i].starts_with("@@ ")
                && !lines[i].starts_with("diff --git ")
            {
                body.push_str(lines[i]);
                i += 1;
            }
            let patch = format!("{file_header}{body}");
            hunks.push(ScmHunk {
                path: current_path.clone(),
                old_start,
                old_count,
                new_start,
                new_count,
                header,
                patch,
            });
            continue;
        }
        i += 1;
    }

    hunks
}

fn parse_hunk_header(header: &str) -> (u32, u32, u32, u32) {
    // Format: @@ -old_start,old_count +new_start,new_count @@ ...
    let mut parts = header.split_whitespace();
    let _at = parts.next();
    let old_part = parts.next().unwrap_or("-0,0").trim_start_matches('-');
    let new_part = parts.next().unwrap_or("+0,0").trim_start_matches('+');
    let (old_start, old_count) = parse_range(old_part);
    let (new_start, new_count) = parse_range(new_part);
    (old_start, old_count, new_start, new_count)
}

fn parse_range(spec: &str) -> (u32, u32) {
    if let Some((start, count)) = spec.split_once(',') {
        (start.parse().unwrap_or(0), count.parse().unwrap_or(1))
    } else {
        (spec.parse().unwrap_or(0), 1)
    }
}

/// Read the raw staged index patch (`git diff --cached`) independently for verification.
pub fn read_index_patch(repo_root: &Path) -> Result<String, ScmError> {
    run_git_stdout(repo_root, &["diff", "--cached"])
}

/// Read a committed file's contents at `HEAD` via `git show HEAD:<path>`.
pub fn read_head_file(repo_root: &Path, path: &str) -> Result<String, ScmError> {
    run_git_stdout(repo_root, &["show", &format!("HEAD:{path}")])
}

/// Read the staged index blob for a path via `git show :<path>` (`P3-AT-24`).
pub fn read_index_file(repo_root: &Path, path: &str) -> Result<String, ScmError> {
    run_git_stdout(repo_root, &["show", &format!(":{path}")])
}

/// Run an external empty commit while preserving the existing index and worktree
/// (used in `PTD-AT-11` stale-HEAD tests).
pub fn create_external_empty_commit_preserving_index(
    repo_root: &Path,
    message: &str,
) -> Result<String, ScmError> {
    let head = run_git_stdout(repo_root, &["rev-parse", "HEAD"])?
        .trim()
        .to_string();
    let tree = run_git_stdout(repo_root, &["rev-parse", "HEAD^{tree}"])?
        .trim()
        .to_string();
    let new_commit = run_git_with_stdin(
        repo_root,
        &["commit-tree", &tree, "-p", &head],
        message.as_bytes(),
        &[],
    )?
    .trim()
    .to_string();
    let head_ref = run_git_stdout(repo_root, &["symbolic-ref", "-q", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "HEAD".to_string());
    run_git_stdout(repo_root, &["update-ref", &head_ref, &new_commit, &head])?;
    Ok(new_commit)
}

fn run_git_stdout(repo_root: &Path, args: &[&str]) -> Result<String, ScmError> {
    run_git_env(repo_root, args, &[])
}

fn parse_porcelain_path(raw: &str) -> String {
    // Handle `orig -> new` rename entries (including quoted UTF-8 paths).
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if let Some((_orig, dest)) = split_porcelain_rename(trimmed) {
        unquote_git_path(dest)
    } else {
        unquote_git_path(trimmed)
    }
}

fn split_porcelain_rename(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && in_quotes {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes && bytes[i..].starts_with(b" -> ") {
            return Some((&s[..i], &s[i + 4..]));
        }
        i += 1;
    }
    None
}

fn parse_diff_git_b_path(line: &str) -> String {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let rest = trimmed.strip_prefix("diff --git ").unwrap_or(trimmed);
    // Quoted form: `diff --git "a/..." "b/..."`
    if rest.starts_with('"') {
        let bytes = rest.as_bytes();
        let mut i = 1usize;
        let mut escaped = false;
        while i < bytes.len() {
            if escaped {
                escaped = false;
            } else if bytes[i] == b'\\' {
                escaped = true;
            } else if bytes[i] == b'"' {
                i += 1;
                break;
            }
            i += 1;
        }
        let second = rest[i..].trim_start();
        let unquoted = unquote_git_path(second);
        return unquoted.strip_prefix("b/").unwrap_or(&unquoted).to_string();
    }
    rest.rsplit(" b/")
        .next()
        .map(unquote_git_path)
        .unwrap_or_default()
}

fn run_git_env(repo_root: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String, ScmError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_root)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd.output().map_err(|err| ScmError::Io(err.to_string()))?;
    if !output.status.success() {
        return Err(ScmError::GitCommand {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_git_with_stdin(
    repo_root: &Path,
    args: &[&str],
    stdin_bytes: &[u8],
    envs: &[(&str, &str)],
) -> Result<String, ScmError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_root)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|err| ScmError::Io(err.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_bytes)
            .map_err(|err| ScmError::Io(err.to_string()))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|err| ScmError::Io(err.to_string()))?;
    if !output.status.success() {
        return Err(ScmError::GitCommand {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn init_repo(dir: &Path) {
        run_git_stdout(dir, &["init"]).expect("git init");
        run_git_stdout(dir, &["config", "user.name", "Platinum Test"]).expect("user.name");
        run_git_stdout(dir, &["config", "user.email", "test@platinum.local"]).expect("user.email");
    }

    #[test]
    fn selected_hunk_commit_enforces_stale_head_and_preserves_unrelated_index_and_worktree() {
        let dir = tempdir().expect("tempdir");
        init_repo(dir.path());

        let base = format!("old-first\n{}old-last\n", "context\n".repeat(12));
        let desired = base.replace("old-first", "new-first");
        fs::write(dir.path().join("change.txt"), &base).expect("write change");
        fs::write(dir.path().join("kept.txt"), "base\n").expect("write kept");
        run_git_stdout(dir.path(), &["add", "."]).expect("add");
        run_git_stdout(dir.path(), &["commit", "-m", "initial"]).expect("commit");

        // Unrelated staged change on kept.txt
        fs::write(dir.path().join("kept.txt"), "unrelated staged\n").expect("stage kept");
        run_git_stdout(dir.path(), &["add", "kept.txt"]).expect("git add kept");
        let before_index_patch = read_index_patch(dir.path()).expect("before index patch");

        // Two separate worktree hunks in change.txt
        let both_edits = desired.replace("old-last", "new-last");
        fs::write(dir.path().join("change.txt"), &both_edits).expect("edit change");

        let scm = ScmService::new();
        let (_raw, hunks) = scm.diff_hunks(dir.path(), false).expect("diff hunks");
        assert_eq!(hunks.len(), 2, "expected 2 distinct hunks");

        let first_hunk = hunks
            .iter()
            .find(|h| h.path == "change.txt" && h.new_start == 1)
            .cloned()
            .expect("first hunk");
        let prepared = scm
            .prepare_hunk_commit(dir.path(), vec![first_hunk], "selected hunk")
            .expect("prepare");

        // External HEAD move must trigger StaleHead refusal.
        let moved_head =
            create_external_empty_commit_preserving_index(dir.path(), "external empty")
                .expect("external empty commit");
        let err = scm
            .confirm_hunk_commit(&prepared)
            .expect_err("stale commit must fail");
        assert!(matches!(err, ScmError::StaleHead { .. }));
        assert_eq!(
            scm.status(dir.path()).expect("status").head,
            moved_head,
            "HEAD must stay untouched after stale refusal"
        );

        // Refresh, re-select hunk 1, and commit cleanly.
        let (_raw2, hunks2) = scm.diff_hunks(dir.path(), false).expect("diff hunks 2");
        let refreshed_hunk = hunks2
            .into_iter()
            .find(|h| h.path == "change.txt" && h.new_start == 1)
            .expect("refreshed first hunk");
        let prepared2 = scm
            .prepare_hunk_commit(dir.path(), vec![refreshed_hunk], "selected hunk")
            .expect("prepare 2");
        let final_head = scm
            .confirm_hunk_commit(&prepared2)
            .expect("valid selected hunk commit");
        assert_ne!(final_head, moved_head);
        assert_eq!(
            read_head_file(dir.path(), "change.txt").expect("head change.txt"),
            desired,
            "commit must contain ONLY selected hunk 1"
        );
        assert_eq!(
            read_index_patch(dir.path()).expect("final index patch"),
            before_index_patch,
            "unrelated staged patch on kept.txt must survive untouched"
        );
        let final_worktree =
            fs::read_to_string(dir.path().join("change.txt")).expect("read worktree");
        assert!(
            final_worktree.contains("new-last"),
            "unselected second hunk must remain in worktree"
        );
    }

    #[test]
    fn p3_at_24_whole_file_and_hunk_partial_commit_preserves_excluded_staged_a_and_worktree_b() {
        let dir = tempdir().expect("tempdir");
        init_repo(dir.path());

        let base_multi = format!("top-old\n{}bot-old\n", "keep\n".repeat(10));
        fs::write(dir.path().join("included.txt"), "init\n").expect("write inc");
        fs::write(dir.path().join("excluded.txt"), "base\n").expect("write exc");
        fs::write(dir.path().join("multi.txt"), &base_multi).expect("write multi");
        run_git_stdout(dir.path(), &["add", "."]).expect("add");
        run_git_stdout(dir.path(), &["commit", "-m", "init"]).expect("commit");

        // Excluded file has BOTH staged version A in index AND unstaged version B in worktree!
        fs::write(dir.path().join("excluded.txt"), "staged-version-A\n").expect("write A");
        run_git_stdout(dir.path(), &["add", "excluded.txt"]).expect("stage A");
        fs::write(dir.path().join("excluded.txt"), "worktree-version-B\n").expect("write B");

        // Modify included.txt and make two separate hunks in multi.txt.
        fs::write(dir.path().join("included.txt"), "committed-whole-file\n").expect("edit inc");
        let multi_both = base_multi
            .replace("top-old", "top-new")
            .replace("bot-old", "bot-new");
        fs::write(dir.path().join("multi.txt"), &multi_both).expect("edit multi");

        let scm = ScmService::new();

        // Part A: Whole-file selective commit of ONLY `included.txt`.
        let prep_file = scm
            .prepare_file_commit(
                dir.path(),
                vec!["included.txt".to_string()],
                "commit included file only",
            )
            .expect("prepare file");
        let _c1 = scm.confirm_file_commit(&prep_file).expect("commit file");

        assert_eq!(
            read_head_file(dir.path(), "included.txt").expect("head inc"),
            "committed-whole-file\n"
        );
        assert_eq!(
            read_head_file(dir.path(), "excluded.txt").expect("head exc"),
            "base\n",
            "excluded.txt must NOT enter the whole-file commit"
        );
        assert_eq!(
            read_index_file(dir.path(), "excluded.txt").expect("index exc"),
            "staged-version-A\n",
            "excluded.txt staged version A in real index must survive untouched"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("excluded.txt")).expect("wt exc"),
            "worktree-version-B\n",
            "excluded.txt unstaged version B in worktree must survive untouched"
        );

        // Part B: Same-file partial hunk commit of ONLY hunk 1 in `multi.txt`.
        let (_raw, hunks) = scm.diff_hunks(dir.path(), false).expect("hunks");
        let hunk1 = hunks
            .into_iter()
            .find(|h| h.path == "multi.txt" && h.new_start == 1)
            .expect("hunk 1");
        let prep_hunk = scm
            .prepare_hunk_commit(dir.path(), vec![hunk1], "commit hunk 1 only")
            .expect("prep hunk");
        let _c2 = scm.confirm_hunk_commit(&prep_hunk).expect("commit hunk 1");

        let head_multi = read_head_file(dir.path(), "multi.txt").expect("head multi");
        assert!(head_multi.contains("top-new"));
        assert!(head_multi.contains("bot-old"));
        assert!(
            fs::read_to_string(dir.path().join("multi.txt"))
                .expect("wt multi")
                .contains("bot-new")
        );
        assert_eq!(
            read_index_file(dir.path(), "excluded.txt").expect("index exc after hunk"),
            "staged-version-A\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("excluded.txt")).expect("wt exc after hunk"),
            "worktree-version-B\n"
        );
    }

    #[test]
    fn p3_at_26_branches_worktrees_scripts_and_durable_review_drafts() {
        let dir = tempdir().expect("repo");
        let wt_parent = tempdir().expect("wt_parent");
        let store_dir = tempdir().expect("store");
        init_repo(dir.path());
        fs::write(dir.path().join("a.txt"), "one\n").expect("write");
        run_git_stdout(dir.path(), &["add", "."]).expect("add");
        run_git_stdout(dir.path(), &["commit", "-m", "init"]).expect("commit");

        let drafts_file = store_dir.path().join("review_drafts.json");
        let mut scm = ScmService::open(&drafts_file);
        let head = scm.status(dir.path()).expect("status").head;

        // Branch creation & listing.
        scm.create_and_checkout_branch(dir.path(), "feat/pass3-check")
            .expect("create branch");
        let branches = scm.list_branches(dir.path()).expect("branches");
        assert!(
            branches
                .iter()
                .any(|b| b.name == "feat/pass3-check" && b.is_current)
        );

        // Linked worktree creation + held-worktree refusal + release + removal.
        let wt_path = wt_parent.path().join("linked-wt");
        scm.create_worktree(dir.path(), &wt_path, "wt/active-run")
            .expect("create wt");
        scm.hold_worktree(wt_path.clone(), RunId::new("run-hold"));
        let held_err = scm
            .remove_worktree(dir.path(), &wt_path)
            .expect_err("held worktree must not be removed");
        assert!(matches!(held_err, ScmError::WorktreeHeldByActiveRun { .. }));
        scm.release_worktree(&wt_path);
        scm.remove_worktree(dir.path(), &wt_path)
            .expect("released worktree removes cleanly");

        // Project script scoped explicitly to repo root.
        let script = scm
            .run_project_script(dir.path(), "pwd && cat a.txt")
            .expect("script");
        assert_eq!(script.exit_code, 0);
        assert!(script.stdout.contains("one"));

        // Durable review drafts survive restart.
        scm.upsert_review_draft(AnchoredReviewDraft {
            draft_id: "rev-1".to_string(),
            repository_id: RepositoryId::new("r1"),
            base_head: head.clone(),
            head_sha: head,
            path: "a.txt".to_string(),
            side: ReviewSide::New,
            line: 1,
            body: "Check edge case".to_string(),
            stale: false,
            account_id: None,
            worktree_path: None,
            line_content_digest: None,
            updated_at_ms: 0,
        });
        drop(scm);

        let reloaded = ScmService::open(&drafts_file);
        let drafts: Vec<_> = reloaded.review_drafts().collect();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].body, "Check edge case");
    }

    #[test]
    fn v2_02_utf8_and_spaced_git_paths_round_trip_and_unquote_octal() {
        assert_eq!(
            unquote_git_path(r#""r\303\251sum\303\251/\316\264.md""#),
            "résumé/δ.md"
        );
        assert_eq!(
            unquote_git_path(r#""src/two words.rs""#),
            "src/two words.rs"
        );

        let dir = tempdir().expect("repo");
        init_repo(dir.path());
        fs::create_dir_all(dir.path().join("src/extra")).expect("mkdir src");
        fs::create_dir_all(dir.path().join("résumé")).expect("mkdir unicode");
        fs::write(dir.path().join("README.md"), "l1\nl2\nl3\nl4\nl5\n").expect("w1");
        fs::write(dir.path().join("src/core.rs"), "l1\nl2\nl3\nl4\nl5\n").expect("w2");
        fs::write(dir.path().join("src/two words.rs"), "l1\nl2\nl3\nl4\nl5\n").expect("w3");
        fs::write(dir.path().join("résumé/δ.md"), "l1\nl2\nl3\nl4\nl5\n").expect("w4");
        fs::write(
            dir.path().join("src/extra/hidden.rs"),
            "l1\nl2\nl3\nl4\nl5\n",
        )
        .expect("w5");
        run_git_stdout(dir.path(), &["add", "."]).expect("add");
        run_git_stdout(dir.path(), &["commit", "-m", "five utf8 files"]).expect("commit");

        fs::write(
            dir.path().join("src/two words.rs"),
            "l1\nl2\nchanged-space\nl4\nl5\n",
        )
        .expect("edit space");
        fs::write(
            dir.path().join("résumé/δ.md"),
            "l1\nl2\nchanged-delta\nl4\nl5\n",
        )
        .expect("edit unicode");

        let scm = ScmService::new();
        let st = scm.status(dir.path()).expect("status");
        let paths: Vec<&str> = st.changes.iter().map(|c| c.path.as_str()).collect();
        assert!(paths.contains(&"src/two words.rs"), "got {paths:?}");
        assert!(paths.contains(&"résumé/δ.md"), "got {paths:?}");

        let (_raw, hunks) = scm.diff_hunks(dir.path(), false).expect("diff hunks");
        let hunk_paths: Vec<&str> = hunks.iter().map(|h| h.path.as_str()).collect();
        assert!(
            hunk_paths.contains(&"src/two words.rs"),
            "got {hunk_paths:?}"
        );
        assert!(hunk_paths.contains(&"résumé/δ.md"), "got {hunk_paths:?}");
    }

    #[test]
    fn v2_02_canonical_worktree_identity_disambiguation_and_ambiguity_detection() {
        let parent_a = tempdir().expect("parent a");
        let parent_b = tempdir().expect("parent b");
        let wt_a = parent_a.path().join("repo");
        let wt_b = parent_b.path().join("repo");
        fs::create_dir_all(&wt_a).expect("mkdir a");
        fs::create_dir_all(&wt_b).expect("mkdir b");

        let id_a = canonical_repository_id(&wt_a);
        let id_b = canonical_repository_id(&wt_b);
        assert_ne!(
            id_a, id_b,
            "identical basenames under distinct parents must have distinct IDs"
        );
        assert_eq!(id_a, canonical_repository_id(&wt_a));

        let labels = disambiguated_repo_labels(&[wt_a.clone(), wt_b.clone()]);
        assert_eq!(labels.len(), 2);
        assert_ne!(labels[0], labels[1]);
        assert!(labels[0].ends_with("/repo"));
        assert!(labels[1].ends_with("/repo"));

        let cands = vec![
            WorktreeCandidate {
                repository_id: id_a,
                canonical_path: fs::canonicalize(&wt_a).expect("canon a"),
                basename: "repo".to_string(),
                head: "deadbeef".to_string(),
                label: labels[0].clone(),
            },
            WorktreeCandidate {
                repository_id: id_b.clone(),
                canonical_path: fs::canonicalize(&wt_b).expect("canon b"),
                basename: "repo".to_string(),
                head: "deadbeef".to_string(),
                label: labels[1].clone(),
            },
        ];

        let ambiguous = resolve_project_worktree_binding(
            &cands,
            &CheckoutHint {
                basename: Some("repo".to_string()),
                head: Some("deadbeef".to_string()),
                ..Default::default()
            },
        );
        assert!(matches!(
            ambiguous,
            CheckoutBindingDecision::AmbiguousRequiresUserDecision { .. }
        ));

        let bound = resolve_project_worktree_binding(
            &cands,
            &CheckoutHint {
                canonical_path: Some(wt_b),
                ..Default::default()
            },
        );
        assert_eq!(bound, CheckoutBindingDecision::Bound(id_b));
    }

    #[test]
    fn v2_03_draft_content_digest_staleness_identity_conflict_and_disk_full_recovery() {
        let dir = tempdir().expect("repo");
        let store_dir = tempdir().expect("store");
        init_repo(dir.path());
        fs::write(
            dir.path().join("a.rs"),
            "line1\nline2\nline3\nline4\nline5\n",
        )
        .expect("wa");
        fs::write(dir.path().join("b.rs"), "b1\nb2\nb3\n").expect("wb");
        run_git_stdout(dir.path(), &["add", "."]).expect("add");
        run_git_stdout(dir.path(), &["commit", "-m", "seed"]).expect("commit");

        let drafts_file = store_dir.path().join("review_drafts.json");
        let mut scm = ScmService::open(&drafts_file);
        let head = scm.status(dir.path()).expect("status").head;
        let rid = canonical_repository_id(dir.path());

        let saved = scm
            .upsert_review_draft_checked(AnchoredReviewDraft {
                draft_id: "draft-1".to_string(),
                repository_id: rid.clone(),
                base_head: head.clone(),
                head_sha: head.clone(),
                path: "a.rs".to_string(),
                side: ReviewSide::New,
                line: 3,
                body: "Unsent inline note".to_string(),
                stale: false,
                account_id: Some("alice".to_string()),
                worktree_path: Some(dir.path().to_path_buf()),
                line_content_digest: None,
                updated_at_ms: 0,
            })
            .expect("save draft");
        assert!(saved.line_content_digest.is_some());

        // Edit unrelated file b.rs while HEAD stays fixed -> draft on a.rs:3 stays non-stale!
        fs::write(dir.path().join("b.rs"), "b1\nb2-edited\nb3\n").expect("edit b");
        scm.reconcile_review_worktree(&rid, dir.path())
            .expect("reconcile unrelated");
        assert!(
            !scm.review_drafts().next().expect("draft").stale,
            "unrelated edit must keep draft non-stale"
        );

        // Edit anchored line 3 of a.rs -> draft becomes stale WITHOUT moving line 3!
        fs::write(
            dir.path().join("a.rs"),
            "line1\nline2\nline3-mutated\nline4\nline5\n",
        )
        .expect("edit a line 3");
        scm.reconcile_review_worktree(&rid, dir.path())
            .expect("reconcile mutated");
        let d = scm.review_drafts().next().expect("draft");
        assert!(d.stale);
        assert_eq!(d.line, 3, "stale anchor must not silently move line");

        // Control: reusing draft-1 under a different repo/account MUST be refused without overwrite!
        let conflict = scm
            .upsert_review_draft_checked(AnchoredReviewDraft {
                draft_id: "draft-1".to_string(),
                repository_id: RepositoryId::new("repo-other"),
                base_head: head.clone(),
                head_sha: head.clone(),
                path: "a.rs".to_string(),
                side: ReviewSide::New,
                line: 3,
                body: "Hijack overwrite".to_string(),
                stale: false,
                account_id: Some("bob".to_string()),
                worktree_path: None,
                line_content_digest: None,
                updated_at_ms: 0,
            })
            .expect_err("cross-repo draft_id reuse must be refused");
        assert!(matches!(conflict, ScmError::DraftIdentityConflict { .. }));
        assert_eq!(
            scm.review_drafts().next().expect("original").body,
            "Unsent inline note"
        );

        // Control: simulated disk-full keeps live in-memory draft intact and returns recovery error!
        scm.inject_next_draft_persist_failure("ENOSPC: no space left on device");
        let persist_err = scm
            .upsert_review_draft_checked(AnchoredReviewDraft {
                draft_id: "draft-1".to_string(),
                repository_id: rid,
                base_head: head.clone(),
                head_sha: head,
                path: "a.rs".to_string(),
                side: ReviewSide::New,
                line: 3,
                body: "Unsent inline note + latest edit".to_string(),
                stale: true,
                account_id: Some("alice".to_string()),
                worktree_path: Some(dir.path().to_path_buf()),
                line_content_digest: saved.line_content_digest,
                updated_at_ms: 100,
            })
            .expect_err("simulated disk-full must report error");
        assert!(matches!(persist_err, ScmError::DraftPersistFailed { .. }));
        assert_eq!(
            scm.review_drafts().next().expect("live in-memory").body,
            "Unsent inline note + latest edit",
            "failed write must preserve live in-memory editing text"
        );
    }
}
