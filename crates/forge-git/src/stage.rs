use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use forge_core::ipc_repo::{ChangeOutcome, DiffSide, HunkRef, StatusState};
use forge_core::now_ms;

use crate::{GitError, Repo, repo_path_arg};

static NEXT_DISCARD: AtomicU64 = AtomicU64::new(0);

impl Repo {
    /// Stage one whole file, including untracked, renamed and binary files.
    pub async fn stage_file(&self, repo: &Path, path: &str) -> Result<ChangeOutcome, GitError> {
        self.require_repo(repo).await?;
        let path_arg = repo_path_arg(path)?;
        self.run_mutating(
            repo,
            &[OsString::from("add"), OsString::from("--"), path_arg],
            None,
        )
        .await?;
        Ok(ChangeOutcome {
            changed: true,
            safety_ref: None,
        })
    }

    /// Unstage one whole file without touching the work tree.
    pub async fn unstage_file(&self, repo: &Path, path: &str) -> Result<ChangeOutcome, GitError> {
        self.require_repo(repo).await?;
        let path_arg = repo_path_arg(path)?;
        self.run_mutating(
            repo,
            &[
                OsString::from("restore"),
                OsString::from("--staged"),
                OsString::from("--"),
                path_arg,
            ],
            None,
        )
        .await?;
        Ok(ChangeOutcome {
            changed: true,
            safety_ref: None,
        })
    }

    /// Stage one unstaged hunk identified by the hash the UI received with its diff.
    pub async fn stage_hunk(&self, repo: &Path, hunk: &HunkRef) -> Result<ChangeOutcome, GitError> {
        if hunk.side != DiffSide::Unstaged {
            return Err(GitError::InvalidInput(
                "stage_hunk requires an unstaged hunk".into(),
            ));
        }
        let patch = self.hunk_patch(repo, hunk).await?;
        self.apply_patch(repo, &patch, true, false).await?;
        Ok(ChangeOutcome {
            changed: true,
            safety_ref: None,
        })
    }

    /// Unstage one staged hunk by reverse-applying it to the index only.
    pub async fn unstage_hunk(
        &self,
        repo: &Path,
        hunk: &HunkRef,
    ) -> Result<ChangeOutcome, GitError> {
        if hunk.side != DiffSide::Staged {
            return Err(GitError::InvalidInput(
                "unstage_hunk requires a staged hunk".into(),
            ));
        }
        let patch = self.hunk_patch(repo, hunk).await?;
        self.apply_patch(repo, &patch, true, true).await?;
        Ok(ChangeOutcome {
            changed: true,
            safety_ref: None,
        })
    }

    /// Discard a file's unstaged changes after writing the whole tree to a hidden safety ref.
    pub async fn discard_file(&self, repo: &Path, path: &str) -> Result<ChangeOutcome, GitError> {
        self.require_repo(repo).await?;
        let path_arg = repo_path_arg(path)?;
        if symlinked_parent(repo, path)? {
            return Err(GitError::UnsafePath(format!(
                "{path} passes through a symlinked parent"
            )));
        }
        let safety_ref = self.safety_snapshot(repo).await?;
        let status = self.status(repo).await?;
        let untracked = status.entries.iter().any(|entry| {
            entry.path == path
                && entry.index == StatusState::Untracked
                && entry.worktree == StatusState::Untracked
        });
        if untracked {
            let full = safe_file(repo, path)?;
            match std::fs::remove_file(&full) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(GitError::Io(err)),
            }
        } else {
            self.run_mutating(
                repo,
                &[OsString::from("restore"), OsString::from("--"), path_arg],
                None,
            )
            .await?;
        }
        Ok(ChangeOutcome {
            changed: true,
            safety_ref: Some(safety_ref),
        })
    }

    /// Discard one unstaged hunk after writing the whole tree to a hidden safety ref.
    pub async fn discard_hunk(
        &self,
        repo: &Path,
        hunk: &HunkRef,
    ) -> Result<ChangeOutcome, GitError> {
        if hunk.side != DiffSide::Unstaged {
            return Err(GitError::InvalidInput(
                "discard_hunk requires an unstaged hunk".into(),
            ));
        }
        self.require_repo(repo).await?;
        let safety_ref = self.safety_snapshot(repo).await?;
        let patch = self.hunk_patch(repo, hunk).await?;
        self.apply_patch(repo, &patch, false, true).await?;
        Ok(ChangeOutcome {
            changed: true,
            safety_ref: Some(safety_ref),
        })
    }

    /// Commit the current index. Empty and whitespace-only messages are refused locally.
    pub async fn commit(&self, repo: &Path, message: &str) -> Result<String, GitError> {
        self.require_repo(repo).await?;
        if message.trim().is_empty() {
            return Err(GitError::EmptyCommitMessage);
        }
        self.run_mutating(
            repo,
            &[
                OsString::from("commit"),
                OsString::from("-F"),
                OsString::from("-"),
            ],
            Some(message.as_bytes().to_vec()),
        )
        .await?;
        self.runner
            .stdout(
                repo,
                &[OsString::from("rev-parse"), OsString::from("HEAD")],
                None,
            )
            .await
    }

    async fn hunk_patch(&self, repo: &Path, hunk: &HunkRef) -> Result<Vec<u8>, GitError> {
        self.require_repo(repo).await?;
        repo_path_arg(&hunk.path)?;
        let diff = self.diff_parsed(repo, &hunk.path, hunk.side).await?;
        diff.one_hunk_patch(&hunk.hash).ok_or(GitError::StaleHunk)
    }

    async fn apply_patch(
        &self,
        repo: &Path,
        patch: &[u8],
        cached: bool,
        reverse: bool,
    ) -> Result<(), GitError> {
        for check in [true, false] {
            let mut args = vec![OsString::from("apply"), OsString::from("--recount")];
            if cached {
                args.push(OsString::from("--cached"));
            }
            if reverse {
                args.push(OsString::from("--reverse"));
            }
            if check {
                args.push(OsString::from("--check"));
            }
            args.push(OsString::from("-"));
            let result = self.run_mutating(repo, &args, Some(patch.to_vec())).await;
            if let Err(err) = result {
                return Err(if patch_apply_mismatch(&err) {
                    GitError::StaleHunk
                } else {
                    err
                });
            }
        }
        Ok(())
    }

    async fn safety_snapshot(&self, repo: &Path) -> Result<String, GitError> {
        let n = NEXT_DISCARD.fetch_add(1, Ordering::Relaxed);
        let reference = format!("refs/forge/discards/{}-{n}", now_ms());
        self.checkpointer
            .snapshot_reference(repo, &reference, "forge discard safety snapshot")
            .await?;
        Ok(reference)
    }
}

fn patch_apply_mismatch(err: &GitError) -> bool {
    match err {
        GitError::Git { stderr, .. } => {
            stderr.contains("patch failed") || stderr.contains("does not apply")
        }
        _ => false,
    }
}

fn symlinked_parent(repo: &Path, path: &str) -> Result<bool, GitError> {
    let rel = PathBuf::from(path);
    let mut current = PathBuf::from(repo);
    let components: Vec<_> = rel.components().collect();
    for part in components.iter().take(components.len().saturating_sub(1)) {
        current.push(part.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || std::fs::read_link(&current).is_ok() => {
                return Ok(true);
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(GitError::Io(err)),
        }
    }
    Ok(false)
}

fn safe_file(repo: &Path, path: &str) -> Result<PathBuf, GitError> {
    let rel = PathBuf::from(path);
    let safe = !rel.is_absolute()
        && rel
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
    if safe {
        Ok(repo.join(rel))
    } else {
        Err(GitError::UnsafePath(path.to_owned()))
    }
}
