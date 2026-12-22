//! Applying a head branch into the lead checkout as uncommitted working-tree changes.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::runner::git_failure;
use crate::worktree::{Numstat, Worktrees};
use crate::{GitError, parse_numstat, safe_relative};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    bytes: Vec<u8>,
    paths: Vec<String>,
    numstat: Numstat,
}

impl Patch {
    /// Build a patch value, rejecting absolute or parent-escaping paths at the boundary.
    pub(crate) fn new(
        bytes: Vec<u8>,
        paths: Vec<String>,
        numstat: Numstat,
    ) -> Result<Self, GitError> {
        let mut paths = paths;
        paths.sort();
        paths.dedup();
        for path in &paths {
            safe_relative(path)?;
        }
        Ok(Patch {
            bytes,
            paths,
            numstat,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Sorted repository-relative paths touched by the patch.
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    pub fn numstat(&self) -> Numstat {
        self.numstat
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    pub files: u32,
    /// Added lines. Binary files count as zero.
    pub added: u32,
    /// Removed lines. Binary files count as zero.
    pub removed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The patch was written to the working tree only.
    Applied(Applied),
    /// `git apply --check` refused the patch and nothing was written.
    Conflict { files: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeResult {
    /// New changes were applied as uncommitted working-tree edits.
    Merged(Applied),
    AlreadyMerged,
    NothingToMerge,
    /// The patch does not apply; the checkout was not modified.
    Conflict {
        files: Vec<String>,
    },
}

impl Worktrees {
    /// Choose the diff base for `tip`: `merged_tip` when it is still ancestral, otherwise the
    /// merge base with the lead checkout's current HEAD.
    pub async fn merge_base(
        &self,
        repo: &Path,
        tip: &str,
        merged_tip: Option<&str>,
    ) -> Result<Option<String>, GitError> {
        if let Some(merged_tip) = merged_tip
            && self.is_ancestor(repo, merged_tip, tip).await?
        {
            return Ok(Some(merged_tip.to_owned()));
        }
        let args = [
            OsString::from("merge-base"),
            OsString::from("HEAD"),
            OsString::from(tip),
        ];
        let out = self.runner().raw(repo, &args, None).await?;
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            return Ok((!text.is_empty()).then_some(text));
        }
        if out.status.code() == Some(1) {
            return Ok(None);
        }
        Err(git_failure(&args, &out))
    }

    pub async fn commit_count(&self, repo: &Path, base: &str, tip: &str) -> Result<u32, GitError> {
        let text = self
            .runner()
            .stdout(
                repo,
                &[
                    OsString::from("rev-list"),
                    OsString::from("--count"),
                    OsString::from(format!("{base}..{tip}")),
                ],
                None,
            )
            .await?;
        text.parse::<u32>().map_err(|_| GitError::NonUtf8Path)
    }

    /// Per-file numstat for `base..tip`; binary files count as zero, matching `Patch::numstat`.
    pub async fn diff_numstat(
        &self,
        repo: &Path,
        base: &str,
        tip: &str,
    ) -> Result<Vec<(String, u32, u32)>, GitError> {
        let text = self
            .runner()
            .stdout(
                repo,
                &[
                    OsString::from("diff"),
                    OsString::from("--numstat"),
                    OsString::from(format!("{base}..{tip}")),
                    OsString::from("--"),
                ],
                None,
            )
            .await?;
        let mut files = Vec::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let mut parts = line.splitn(3, '\t');
            let added = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let removed = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            if let Some(path) = parts.next() {
                files.push((path.to_owned(), added, removed));
            }
        }
        Ok(files)
    }

    pub async fn diff_patch(&self, repo: &Path, base: &str, tip: &str) -> Result<Patch, GitError> {
        let diff = self
            .runner()
            .ok(
                repo,
                &[
                    OsString::from("diff"),
                    OsString::from("--binary"),
                    OsString::from("--full-index"),
                    OsString::from(base),
                    OsString::from(tip),
                    OsString::from("--"),
                ],
                None,
            )
            .await?;
        let names = self
            .runner()
            .ok(
                repo,
                &[
                    OsString::from("diff"),
                    OsString::from("--name-status"),
                    OsString::from("-z"),
                    OsString::from(base),
                    OsString::from(tip),
                    OsString::from("--"),
                ],
                None,
            )
            .await?;
        let paths = diff_paths(&names.stdout)?;
        let stats = self
            .runner()
            .stdout(
                repo,
                &[
                    OsString::from("diff"),
                    OsString::from("--numstat"),
                    OsString::from(base),
                    OsString::from(tip),
                    OsString::from("--"),
                ],
                None,
            )
            .await?;
        Patch::new(diff.stdout, paths, parse_numstat(&stats))
    }

    /// Check then apply a patch to the working tree only. A conflict writes nothing.
    pub async fn apply_checked(
        &self,
        repo: &Path,
        patch: &Patch,
    ) -> Result<ApplyOutcome, GitError> {
        for path in patch.paths() {
            safe_relative(path)?;
        }
        if let Some(path) = symlinked_parent(repo, patch.paths())? {
            return Err(GitError::UnsafePath(format!(
                "{path} passes through a symlinked parent"
            )));
        }
        if patch.is_empty() {
            return Ok(ApplyOutcome::Applied(Applied {
                files: 0,
                added: 0,
                removed: 0,
            }));
        }
        let patch_path = self.runner().temp_path("merge.patch");
        std::fs::write(&patch_path, patch.bytes())?;
        let check_args = [
            OsString::from("apply"),
            OsString::from("--check"),
            OsString::from("--whitespace=nowarn"),
            patch_path.as_os_str().to_os_string(),
        ];
        let check = self.runner().raw(repo, &check_args, None).await?;
        if !check.status.success() {
            let _ = std::fs::remove_file(&patch_path);
            let files = conflict_files(&String::from_utf8_lossy(&check.stderr), patch.paths());
            return Ok(ApplyOutcome::Conflict { files });
        }
        let apply_args = [
            OsString::from("apply"),
            OsString::from("--whitespace=nowarn"),
            patch_path.as_os_str().to_os_string(),
        ];
        let applied = self.runner().raw(repo, &apply_args, None).await?;
        let _ = std::fs::remove_file(&patch_path);
        if !applied.status.success() {
            return Err(git_failure(&apply_args, &applied));
        }
        Ok(ApplyOutcome::Applied(Applied {
            files: u32::try_from(patch.paths().len()).unwrap_or(u32::MAX),
            added: patch.numstat().added,
            removed: patch.numstat().removed,
        }))
    }

    async fn is_ancestor(&self, repo: &Path, older: &str, newer: &str) -> Result<bool, GitError> {
        let args = [
            OsString::from("merge-base"),
            OsString::from("--is-ancestor"),
            OsString::from(older),
            OsString::from(newer),
        ];
        let out = self.runner().raw(repo, &args, None).await?;
        if out.status.success() {
            return Ok(true);
        }
        if out.status.code() == Some(1) {
            return Ok(false);
        }
        Err(git_failure(&args, &out))
    }
}

/// Merge `tip` into the lead checkout as uncommitted working-tree changes.
pub async fn merge_head(
    git: &Worktrees,
    repo: &Path,
    tip: &str,
    merged_tip: Option<&str>,
) -> Result<MergeResult, GitError> {
    if merged_tip == Some(tip) {
        return Ok(MergeResult::AlreadyMerged);
    }
    let Some(base) = git.merge_base(repo, tip, merged_tip).await? else {
        return Err(GitError::NoMergeBase);
    };
    let patch = git.diff_patch(repo, &base, tip).await?;
    if patch.is_empty() {
        return Ok(MergeResult::NothingToMerge);
    }
    match git.apply_checked(repo, &patch).await? {
        ApplyOutcome::Applied(applied) => Ok(MergeResult::Merged(applied)),
        ApplyOutcome::Conflict { files } => Ok(MergeResult::Conflict { files }),
    }
}

fn diff_paths(output: &[u8]) -> Result<Vec<String>, GitError> {
    let mut fields = output
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    let mut paths = Vec::new();
    while let Some(status) = fields.next() {
        let status = std::str::from_utf8(status).map_err(|_| GitError::NonUtf8Path)?;
        let path_count = if status.starts_with(['R', 'C']) { 2 } else { 1 };
        for _ in 0..path_count {
            let Some(path) = fields.next() else {
                return Err(GitError::NonUtf8Path);
            };
            let path = std::str::from_utf8(path).map_err(|_| GitError::NonUtf8Path)?;
            paths.push(path.to_owned());
        }
    }
    Ok(paths)
}

fn conflict_files(stderr: &str, patch_paths: &[String]) -> Vec<String> {
    let mut files = BTreeSet::new();
    for line in stderr.lines() {
        if let Some(path) = line.strip_prefix("error: patch failed: ") {
            let path = path.rsplit_once(':').map_or(path, |(path, _)| path);
            files.insert(path.to_owned());
            continue;
        }
        if let Some(path) = line.strip_prefix("error: invalid path ") {
            files.insert(path.trim_matches('\'').to_owned());
            continue;
        }
        if let Some(rest) = line.strip_prefix("error: ") {
            for marker in [
                ": patch does not apply",
                ": already exists in working directory",
                ": does not exist in index",
                ": No such file or directory",
            ] {
                if let Some((path, _)) = rest.split_once(marker) {
                    files.insert(path.to_owned());
                }
            }
        }
    }
    if files.is_empty() {
        files.extend(patch_paths.iter().cloned());
    }
    files.into_iter().collect()
}

fn symlinked_parent(repo: &Path, paths: &[String]) -> Result<Option<String>, GitError> {
    for path in paths {
        let rel = safe_relative(path)?;
        let mut current = PathBuf::from(repo);
        let components: Vec<_> = rel.components().collect();
        for part in components.iter().take(components.len().saturating_sub(1)) {
            current.push(part.as_os_str());
            match std::fs::symlink_metadata(&current) {
                Ok(meta)
                    if meta.file_type().is_symlink() || std::fs::read_link(&current).is_ok() =>
                {
                    return Ok(Some(path.clone()));
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) => return Err(GitError::Io(err)),
            }
        }
    }
    Ok(None)
}
