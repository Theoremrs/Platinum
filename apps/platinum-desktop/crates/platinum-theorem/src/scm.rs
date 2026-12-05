//! Real scoped Git, hunk staging, worktree, and anchored review operations
//! (`PTD-017`, `PTD-020`, `PTD-021`, `PTD-AT-11`, `PTD-AT-14`, `PTD-P07`).
//!
//! Operates directly via Git plumbing against explicit repository roots without
//! crossing sibling boundaries. Selected-hunk commits use an isolated temporary
//! index seeded from `HEAD` plus atomic `git update-ref` CAS against
//! `expected_head`, preserving unrelated staged patches in the real index AND
//! unselected edits in the worktree (`PTD-AT-11`).

use platinum_core::ids::{RepositoryId, RunId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// Review comment anchored to exact `(repository, base_head, head_sha, path, side, line)` (`PTD-021`).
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
}

/// Prepared selected-hunk commit capturing exact repository, HEAD, and patches (`PTD-020`, `PTD-AT-11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedHunkCommit {
    pub repository_root: PathBuf,
    pub expected_head: String,
    pub selected_hunks: Vec<ScmHunk>,
    pub message: String,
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
    #[error("cannot remove worktree `{path}` while held by active run `{run_id}`")]
    WorktreeHeldByActiveRun { path: String, run_id: String },
    #[error("path `{path}` escapes repository root `{root}`")]
    PathEscape { path: String, root: String },
    #[error("git command `{args}` failed: {stderr}")]
    GitCommand { args: String, stderr: String },
    #[error("SCM I/O failed: {0}")]
    Io(String),
}

/// Real Git plumbing engine for single- and multi-repository workspaces.
#[derive(Debug, Clone, Default)]
pub struct ScmService {
    /// Linked worktree paths currently held by active (including archived) runs (`PTD-020`).
    active_worktree_holders: BTreeMap<PathBuf, RunId>,
    /// Anchored review drafts keyed by draft ID (`PTD-021`).
    review_drafts: BTreeMap<String, AnchoredReviewDraft>,
}

impl ScmService {
    /// Create a new SCM service.
    pub fn new() -> Self {
        Self::default()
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
            let path = line[3..].to_string();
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

    /// Create or update an anchored review draft bound to exact `(repo, base, head, path, side, line)`.
    pub fn upsert_review_draft(&mut self, draft: AnchoredReviewDraft) {
        self.review_drafts.insert(draft.draft_id.clone(), draft);
    }

    /// Validate all review drafts against a repository's current HEAD; stale drafts are preserved
    /// and marked `stale = true` rather than dropped or submitted silently (`PTD-021`).
    pub fn reconcile_review_head(&mut self, repository_id: &RepositoryId, current_head: &str) {
        for draft in self.review_drafts.values_mut() {
            if &draft.repository_id == repository_id {
                draft.stale = draft.head_sha != current_head;
            }
        }
    }

    /// Re-anchor a preserved stale review draft onto a validated new HEAD.
    pub fn reanchor_review_draft(&mut self, draft_id: &str, new_head: impl Into<String>) -> bool {
        if let Some(draft) = self.review_drafts.get_mut(draft_id) {
            draft.head_sha = new_head.into();
            draft.stale = false;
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
            current_path = line
                .trim_end()
                .split(" b/")
                .nth(1)
                .unwrap_or_default()
                .to_string();
            i += 1;
            while i < lines.len()
                && !lines[i].starts_with("@@ ")
                && !lines[i].starts_with("diff --git ")
            {
                file_header.push_str(lines[i]);
                if let Some(rest) = lines[i].strip_prefix("+++ b/") {
                    current_path = rest.trim_end().to_string();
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

fn run_git_env(repo_root: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String, ScmError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_root)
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
}
