//! The changed files of one worktree as a Customize [`ReviewProjection`] sees
//! them: the unstaged `git diff` plus every untracked file, the same inputs as
//! the web host's `working` source. Runs Git, so call it off the UI thread.
//!
//! [`ReviewProjection`]: platinum_core::portable_eval::ReviewProjection

use crate::scm::{ScmError, canonical_repository_id, unquote_git_path};
use platinum_core::portable_eval::{
    ProjectionFile, ProjectionHunk, ProjectionLine, ProjectionLineKind, ProjectionStatus,
    ReviewProjection,
};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

/// Who is looking at which checkout; everything in a projection that does not
/// come from Git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewIdentity {
    pub account_id: String,
    pub project_id: String,
}

impl ReviewIdentity {
    /// The web host's `workspaceIdOf(projectId)`.
    #[must_use]
    pub fn workspace_id(&self) -> String {
        self.project_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .take(80)
            .collect()
    }
}

/// Read `repo_root` into the projection a grouping function receives.
pub fn review_projection(
    repo_root: &Path,
    identity: &ReviewIdentity,
) -> Result<ReviewProjection, ScmError> {
    // An unborn branch has no HEAD to name.
    let head_oid = git(
        repo_root,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        &[],
    )
    .map(|oid| oid.trim().to_string())
    .unwrap_or_default();
    let mut diff = git(repo_root, &["diff"], &[])?;
    let untracked = git(
        repo_root,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
        &[],
    )?;
    for path in untracked
        .split('\0')
        .filter_map(|entry| entry.strip_prefix("?? "))
    {
        // `diff --no-index` exits 1 when the files differ.
        diff.push_str(&git(
            repo_root,
            &["diff", "--no-index"],
            &["--", "/dev/null", path],
        )?);
    }
    let workspace_id = identity.workspace_id();
    Ok(ReviewProjection {
        project_id: identity.project_id.clone(),
        repo_id: workspace_id.clone(),
        workspace_id,
        // Checkouts of one project share everything else here; authored code
        // reads this, so it is neither the account nor a path on this machine.
        worktree_id: canonical_repository_id(repo_root).as_str().to_string(),
        head_oid,
        source_kind: "working".to_string(),
        attribution: Value::Null,
        files: parse_unified_diff(&diff),
    })
}

fn git(repo_root: &Path, command: &[&str], rest: &[&str]) -> Result<String, ScmError> {
    let is_diff = command.first() == Some(&"diff");
    let mut git = Command::new("git");
    git.current_dir(repo_root)
        .args(["-c", "core.quotepath=false"])
        .args(command);
    if is_diff {
        // User configuration must not change the shape the parser reads.
        git.args([
            "--no-color",
            "--no-ext-diff",
            "--unified=3",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ]);
    }
    let output = git
        .args(rest)
        .output()
        .map_err(|error| ScmError::GitCommand {
            args: command.join(" "),
            stderr: error.to_string(),
        })?;
    let differs = is_diff && output.status.code() == Some(1);
    if !output.status.success() && !differs {
        return Err(ScmError::GitCommand {
            args: command.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A repository-relative path with no traversal, as the web bridge accepts.
fn is_safe_path(path: &str) -> bool {
    !path.contains(['\0', '\\'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

/// Parse `git diff` output; files with unsafe paths are left out.
#[must_use]
pub fn parse_unified_diff(diff: &str) -> Vec<ProjectionFile> {
    let mut files: Vec<ProjectionFile> = Vec::new();
    let mut current: Option<ProjectionFile> = None;
    // Next line numbers and lines still owed by the open hunk.
    let (mut old_line, mut new_line, mut old_left, mut new_left) = (0u32, 0u32, 0u32, 0u32);
    let finish = |file: Option<ProjectionFile>, files: &mut Vec<ProjectionFile>| {
        if let Some(file) = file.filter(|file| is_safe_path(&file.path)) {
            files.push(file);
        }
    };
    for line in diff.split('\n') {
        // An unmerged file has a combined header and no two-way hunks.
        let header = line
            .strip_prefix("diff --git ")
            .map(header_path)
            .or_else(|| {
                line.strip_prefix("diff --cc ")
                    .map(|path| unquote_git_path(path))
            });
        if old_left == 0
            && new_left == 0
            && let Some(path) = header
        {
            finish(current.take(), &mut files);
            current = Some(ProjectionFile {
                path,
                status: ProjectionStatus::Modified,
                additions: 0,
                deletions: 0,
                hunks: Vec::new(),
            });
            continue;
        }
        let Some(file) = current.as_mut() else {
            continue;
        };
        if old_left > 0 || new_left > 0 {
            let (kind, old, new) = match line.as_bytes().first() {
                Some(b'+') => {
                    file.additions += 1;
                    (ProjectionLineKind::Add, None, Some(new_line))
                }
                Some(b'-') => {
                    file.deletions += 1;
                    (ProjectionLineKind::Del, Some(old_line), None)
                }
                Some(b'\\') => continue,
                _ => (ProjectionLineKind::Context, Some(old_line), Some(new_line)),
            };
            if old.is_some() {
                old_line += 1;
                old_left = old_left.saturating_sub(1);
            }
            if new.is_some() {
                new_line += 1;
                new_left = new_left.saturating_sub(1);
            }
            if let Some(hunk) = file.hunks.last_mut() {
                hunk.lines.push(ProjectionLine {
                    kind,
                    old_line: old,
                    new_line: new,
                    text: line.get(1..).unwrap_or_default().to_string(),
                });
            }
        } else if let Some(hunk) = hunk_header(line) {
            (old_line, old_left) = (hunk.old_start, hunk.old_lines);
            (new_line, new_left) = (hunk.new_start, hunk.new_lines);
            file.hunks.push(hunk);
        } else if line.starts_with("new file mode") {
            file.status = ProjectionStatus::Added;
        } else if line.starts_with("deleted file mode") {
            file.status = ProjectionStatus::Deleted;
        } else if let Some(path) = line.strip_prefix("rename to ") {
            file.status = ProjectionStatus::Renamed;
            file.path = unquote_git_path(path);
        } else if let Some(path) = line.strip_prefix("+++ ") {
            // Git ends a path containing spaces with a tab.
            let path = unquote_git_path(path.trim_end_matches('\t'));
            if let Some(path) = path.strip_prefix("b/") {
                file.path = path.to_string();
            }
        }
    }
    finish(current, &mut files);
    files
}

/// The new-side path of a `diff --git` header; binary and mode-only changes
/// have no `+++` line to read it from.
fn header_path(rest: &str) -> String {
    let path = match rest.find(" \"b/") {
        Some(index) => unquote_git_path(&rest[index + 1..]),
        None => rest
            .rfind(" b/")
            .map_or_else(String::new, |index| rest[index + 1..].to_string()),
    };
    path.strip_prefix("b/").unwrap_or(&path).to_string()
}

fn hunk_header(line: &str) -> Option<ProjectionHunk> {
    let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let new = rest.split_once(" @@")?.0;
    let range = |text: &str| -> Option<(u32, u32)> {
        match text.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let (old_start, old_lines) = range(old)?;
    let (new_start, new_lines) = range(new)?;
    Some(ProjectionHunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
        lines: Vec::new(),
    })
}

/// First added line of a hunk patch, in new-file numbering; a hunk that only
/// deletes opens where it starts.
#[must_use]
pub fn first_added_line(patch: &str) -> Option<u32> {
    let file =
        parse_unified_diff(&format!("diff --git a/f b/f\n{}", strip_headers(patch))).pop()?;
    let hunk = file.hunks.first()?;
    hunk.lines
        .iter()
        .find(|line| line.kind == ProjectionLineKind::Add)
        .and_then(|line| line.new_line)
        .or(Some(hunk.new_start.max(1)))
}

fn strip_headers(patch: &str) -> &str {
    patch.find("@@ -").map_or("", |index| &patch[index..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn projects_modified_deleted_and_untracked_files() {
        let dir = tempfile::tempdir().expect("repo");
        let root = dir.path();
        run(root, &["init", "-q"]);
        std::fs::write(root.join("kept.txt"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("gone.txt"), "bye\n").unwrap();
        run(root, &["add", "."]);
        run(root, &["commit", "-qm", "base"]);
        std::fs::write(root.join("kept.txt"), "one\n-- dashes\n++ pluses\n").unwrap();
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        std::fs::create_dir(root.join("new dir")).unwrap();
        std::fs::write(root.join("new dir/é file.txt"), "hello\n").unwrap();

        let identity = ReviewIdentity {
            account_id: "acct".to_string(),
            project_id: "my project/1".to_string(),
        };
        let projection = review_projection(root, &identity).expect("projection");
        assert_eq!(projection.workspace_id, "my-project-1");
        assert_eq!(projection.head_oid.len(), 40);

        let file = |path: &str| {
            projection
                .files
                .iter()
                .find(|file| file.path == path)
                .unwrap_or_else(|| panic!("missing {path}: {:?}", projection.files))
        };
        let kept = file("kept.txt");
        assert_eq!((kept.additions, kept.deletions), (2, 1));
        assert_eq!(kept.hunks[0].lines[1].text, "two");
        assert_eq!(kept.hunks[0].lines[2].new_line, Some(2));
        assert_eq!(file("gone.txt").status, ProjectionStatus::Deleted);
        assert_eq!(
            file("new dir/é file.txt").status,
            ProjectionStatus::Added,
            "untracked files are added"
        );
    }

    #[test]
    fn checkouts_with_one_name_and_head_keep_their_own_identity_and_content() {
        let dir = tempfile::tempdir().expect("dir");
        let first = dir.path().join("a/app");
        let second = dir.path().join("b/app");
        std::fs::create_dir_all(&first).unwrap();
        run(&first, &["init", "-q"]);
        std::fs::write(first.join("core.rs"), "base\n").unwrap();
        run(&first, &["add", "."]);
        run(&first, &["commit", "-qm", "base"]);
        let target = second.to_str().unwrap();
        run(&first, &["worktree", "add", "-q", "--detach", target]);
        std::fs::write(first.join("core.rs"), "first\n").unwrap();
        std::fs::write(second.join("core.rs"), "second\n").unwrap();

        let identity = ReviewIdentity {
            account_id: "acct".to_string(),
            project_id: "project".to_string(),
        };
        let read = |root: &Path| review_projection(root, &identity).expect("projection");
        let added = |p: &ReviewProjection| p.files[0].hunks[0].lines[1].text.clone();
        let (a, b) = (read(&first), read(&second));
        assert_eq!(a.head_oid, b.head_oid);
        assert_ne!(a.worktree_id, b.worktree_id);
        assert!(!a.worktree_id.contains("acct"));
        assert_eq!(
            (added(&a).as_str(), added(&b).as_str()),
            ("first", "second")
        );

        // New content is the same checkout.
        std::fs::write(second.join("core.rs"), "third\n").unwrap();
        let again = read(&second);
        assert_eq!(again.worktree_id, b.worktree_id);
        assert_eq!(added(&again), "third");
        assert_eq!(added(&read(&first)), "first");
    }

    #[test]
    fn opens_at_the_first_added_line_not_the_hunk_start() {
        let patch = "@@ -10,4 +10,5 @@ fn f() {\n a\n b\n+c\n d\n e\n";
        assert_eq!(first_added_line(patch), Some(12));
        assert_eq!(first_added_line("@@ -3,2 +3,1 @@\n a\n-b\n"), Some(3));
    }
}
