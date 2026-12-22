use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use forge_paths::fence::ProcessFence;

use crate::runner::GitRunner;
use crate::{GitError, parse_numstat};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRepo {
    pub created: bool,
    pub excluded_heavy: Vec<String>,
}

const HEAVY_DIRS: [&str; 4] = ["node_modules", "target", ".venv", "dist"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddOutcome {
    Added(Worktree),
    /// The same path and branch already existed, so nothing was changed.
    Reused(Worktree),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinalizeOutcome {
    /// Leftover changes were committed; the string is the new commit oid.
    Committed(String),
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveOutcome {
    pub branch_deleted: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Numstat {
    /// Added lines. Binary files count as zero.
    pub added: u32,
    /// Removed lines. Binary files count as zero.
    pub removed: u32,
}

/// Git operations needed by head worktrees. All git processes go through the fence.
#[derive(Clone)]
pub struct Worktrees {
    runner: GitRunner,
}

impl Worktrees {
    /// Build the git facade. `scratch` holds private indexes, patch files and the empty hooks dir.
    pub fn new(fence: ProcessFence, scratch: PathBuf) -> Result<Self, GitError> {
        Ok(Worktrees {
            runner: GitRunner::new(fence, scratch)?,
        })
    }

    pub(crate) fn runner(&self) -> &GitRunner {
        &self.runner
    }

    /// Ensure `/.forge/` is ignored in the repository's common `info/exclude`.
    pub async fn ensure_excluded(&self, repo: &Path) -> Result<(), GitError> {
        let common = self.common_git_dir(repo).await?;
        let info = common.join("info");
        std::fs::create_dir_all(&info)?;
        let exclude = info.join("exclude");
        let mut bytes = match std::fs::read(&exclude) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(GitError::Io(err)),
        };
        let present = bytes.split(|byte| *byte == b'\n').any(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            line == b"/.forge/"
        });
        if !present {
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            bytes.extend_from_slice(b"/.forge/\n");
            std::fs::write(exclude, bytes)?;
        }
        Ok(())
    }

    pub async fn prepare_repository(&self, dir: &Path) -> Result<Option<PreparedRepo>, GitError> {
        let created = !dir.join(".git").exists();
        if created {
            self.runner.ok(dir, &[OsString::from("init")], None).await?;
            self.runner
                .ok(
                    dir,
                    &[
                        OsString::from("symbolic-ref"),
                        OsString::from("HEAD"),
                        OsString::from("refs/heads/main"),
                    ],
                    None,
                )
                .await?;
        } else if self.ref_exists(dir, "HEAD").await? {
            return Ok(None);
        }
        self.ensure_excluded(dir).await?;
        let mut excluded_heavy = Vec::new();
        if !dir.join(".gitignore").exists() {
            for name in HEAVY_DIRS {
                if dir.join(name).is_dir() {
                    excluded_heavy.push(name.to_owned());
                }
            }
            if !excluded_heavy.is_empty() {
                let exclude = self.common_git_dir(dir).await?.join("info").join("exclude");
                let mut bytes = std::fs::read(&exclude).unwrap_or_default();
                if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                    bytes.push(b'\n');
                }
                for name in &excluded_heavy {
                    bytes.extend_from_slice(format!("/{name}/\n").as_bytes());
                }
                std::fs::write(exclude, bytes)?;
            }
        }
        self.runner
            .ok(
                dir,
                &[
                    OsString::from("add"),
                    OsString::from("--all"),
                    OsString::from("--"),
                ],
                None,
            )
            .await?;
        self.runner
            .ok(
                dir,
                &[
                    OsString::from("-c"),
                    OsString::from("commit.gpgsign=false"),
                    OsString::from("commit"),
                    OsString::from("--allow-empty"),
                    OsString::from("--no-verify"),
                    OsString::from("-m"),
                    OsString::from("Initial commit (created by Forge)"),
                ],
                None,
            )
            .await?;
        Ok(Some(PreparedRepo {
            created,
            excluded_heavy,
        }))
    }

    /// Add a worktree at `path` on a new Forge head branch. Reusing the same path and branch
    /// is a no-op so a retry after a crash converges.
    pub async fn add(
        &self,
        repo: &Path,
        path: &Path,
        branch: &str,
    ) -> Result<AddOutcome, GitError> {
        validate_branch(branch)?;
        let (repo, path) = validate_inside(repo, path)?;
        self.ensure_excluded(&repo).await?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let worktree = Worktree {
            path: path.clone(),
            branch: branch.to_owned(),
        };
        if path.join(".git").exists() {
            let current = self
                .runner
                .stdout(
                    &path,
                    &[OsString::from("branch"), OsString::from("--show-current")],
                    None,
                )
                .await?;
            if current == branch {
                return Ok(AddOutcome::Reused(worktree));
            }
            return Err(GitError::WorktreeOccupied(path.display().to_string()));
        }
        if path.exists() {
            let mut entries = std::fs::read_dir(&path)?;
            if let Some(entry) = entries.next() {
                entry?;
                return Err(GitError::WorktreeOccupied(path.display().to_string()));
            }
        }
        self.runner
            .ok(
                &repo,
                &[
                    OsString::from("worktree"),
                    OsString::from("add"),
                    OsString::from("-b"),
                    OsString::from(branch),
                    path.as_os_str().to_os_string(),
                    OsString::from("HEAD"),
                ],
                None,
            )
            .await?;
        Ok(AddOutcome::Added(worktree))
    }

    /// Commit every non-ignored leftover in a head worktree. A clean tree is a no-op.
    pub async fn finalize_commit(
        &self,
        worktree: &Path,
        message: &str,
    ) -> Result<FinalizeOutcome, GitError> {
        let status = self
            .runner
            .ok(
                worktree,
                &[
                    OsString::from("status"),
                    OsString::from("--porcelain"),
                    OsString::from("-z"),
                    OsString::from("--untracked-files=all"),
                ],
                None,
            )
            .await?;
        if status.stdout.is_empty() {
            return Ok(FinalizeOutcome::Clean);
        }
        self.runner
            .ok(
                worktree,
                &[OsString::from("add"), OsString::from("-A")],
                None,
            )
            .await?;
        self.runner
            .ok(
                worktree,
                &[
                    OsString::from("commit"),
                    OsString::from("-m"),
                    OsString::from(message),
                ],
                None,
            )
            .await?;
        let oid = self.tip(worktree).await?;
        Ok(FinalizeOutcome::Committed(oid))
    }

    /// Remove a worktree and optionally delete its branch. Missing worktrees are already done.
    /// When the branch is deleted, `keep_ref` receives its tip first.
    pub async fn remove(
        &self,
        repo: &Path,
        path: &Path,
        branch: &str,
        delete_branch: bool,
        keep_ref: Option<&str>,
    ) -> Result<RemoveOutcome, GitError> {
        validate_branch(branch)?;
        let (repo, path) = validate_inside(repo, path)?;
        if path.exists() {
            self.runner
                .ok(
                    &repo,
                    &[
                        OsString::from("worktree"),
                        OsString::from("remove"),
                        OsString::from("--force"),
                        path.as_os_str().to_os_string(),
                    ],
                    None,
                )
                .await?;
        }
        self.runner
            .ok(
                &repo,
                &[OsString::from("worktree"), OsString::from("prune")],
                None,
            )
            .await?;
        let mut branch_deleted = false;
        if delete_branch && self.ref_exists(&repo, branch).await? {
            if let Some(reference) = keep_ref {
                self.runner
                    .ok(
                        &repo,
                        &[
                            OsString::from("update-ref"),
                            OsString::from(reference),
                            OsString::from(branch),
                        ],
                        None,
                    )
                    .await?;
            }
            self.runner
                .ok(
                    &repo,
                    &[
                        OsString::from("branch"),
                        OsString::from("-D"),
                        OsString::from(branch),
                    ],
                    None,
                )
                .await?;
            branch_deleted = true;
        }
        Ok(RemoveOutcome { branch_deleted })
    }

    pub async fn tip(&self, worktree: &Path) -> Result<String, GitError> {
        self.runner
            .stdout(
                worktree,
                &[OsString::from("rev-parse"), OsString::from("HEAD")],
                None,
            )
            .await
    }

    /// Uncommitted line counts in a worktree, as `git diff --numstat HEAD` reports them.
    pub async fn numstat(&self, worktree: &Path) -> Result<Numstat, GitError> {
        let out = self
            .runner
            .stdout(
                worktree,
                &[
                    OsString::from("diff"),
                    OsString::from("--numstat"),
                    OsString::from("HEAD"),
                    OsString::from("--"),
                ],
                None,
            )
            .await?;
        Ok(parse_numstat(&out))
    }

    pub async fn ref_exists(&self, repo: &Path, reference: &str) -> Result<bool, GitError> {
        let out = self
            .runner
            .raw(
                repo,
                &[
                    OsString::from("rev-parse"),
                    OsString::from("--verify"),
                    OsString::from(reference),
                ],
                None,
            )
            .await?;
        Ok(out.status.success())
    }

    pub(crate) async fn common_git_dir(&self, repo: &Path) -> Result<PathBuf, GitError> {
        let text = self
            .runner
            .stdout(
                repo,
                &[
                    OsString::from("rev-parse"),
                    OsString::from("--git-common-dir"),
                ],
                None,
            )
            .await?;
        let path = PathBuf::from(text);
        Ok(if path.is_absolute() {
            path
        } else {
            repo.join(path)
        })
    }
}

fn validate_branch(branch: &str) -> Result<(), GitError> {
    let valid = branch.strip_prefix("forge/head/").is_some_and(|suffix| {
        !suffix.is_empty()
            && !suffix.starts_with(['.', '-', '/'])
            && !suffix.ends_with(['.', '/'])
            && !suffix.contains("..")
            && suffix.chars().all(|ch| {
                !ch.is_control() && !matches!(ch, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
            })
    });
    if valid {
        Ok(())
    } else {
        Err(GitError::InvalidBranch(branch.to_owned()))
    }
}

fn validate_inside(repo: &Path, path: &Path) -> Result<(PathBuf, PathBuf), GitError> {
    let repo = absolute_no_parent(repo)?;
    let path = absolute_no_parent(path)?;
    if path != repo && path.starts_with(&repo) {
        Ok((repo, path))
    } else {
        Err(GitError::UnsafePath(path.display().to_string()))
    }
}

fn absolute_no_parent(path: &Path) -> Result<PathBuf, GitError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if absolute
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        Err(GitError::UnsafePath(path.display().to_string()))
    } else {
        Ok(absolute)
    }
}
