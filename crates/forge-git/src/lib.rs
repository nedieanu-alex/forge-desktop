//! Git checkpoints in hidden refs, head worktrees, patch merges and escape audits. User-owned
//! indexes, branches and HEADs are never rewritten by checkpoint or merge operations.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use forge_core::{SessionId, now_ms};
use forge_paths::fence::ProcessFence;

mod audit;
mod blob;
mod branch;
mod diff;
mod fetch;
mod guard;
mod log;
mod merge;
mod pull;
mod refs;
mod release;
mod runner;
mod stage;
mod status;
mod worktree;

pub use audit::{EscapeAudit, EscapeReport};
pub use fetch::FetchDone;
pub use guard::{ConfigRisk, SAFE_CONFIG, agent_risk, config_risk};
pub use log::LOG_LIMIT_MAX;
pub use merge::{Applied, ApplyOutcome, MergeResult, Patch, merge_head};
pub use pull::{PullDone, PushDone};
pub use refs::RefTips;
pub use release::{BranchMove, ReleaseMerge};
pub use worktree::{
    AddOutcome, FinalizeOutcome, Numstat, PreparedRepo, RemoveOutcome, Worktree, Worktrees,
};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// The git process could not be started or waited on.
    #[error("git i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("git task failed to join")]
    Join,
    #[error("git {args}: {stderr}")]
    Git {
        /// The git subcommand and arguments, without paths that can be large.
        args: String,
        stderr: String,
    },
    #[error("git emitted a non-UTF-8 path")]
    NonUtf8Path,
    /// Git emitted a path outside the repository shape.
    #[error("git emitted an unsafe path: {0}")]
    UnsafePath(String),
    /// A branch name is not in Forge's head branch namespace or is not ref-safe.
    #[error("not a valid Forge head branch: {0}")]
    InvalidBranch(String),
    /// A worktree path already contains unrelated content or another branch.
    #[error("worktree path is occupied: {0}")]
    WorktreeOccupied(String),
    /// A head tip and the current HEAD share no merge base.
    #[error("head tip has no merge base with the current HEAD")]
    NoMergeBase,
    #[error("checkpoint ref does not exist: {0}")]
    MissingRef(String),
    #[error("not a git repository")]
    NotARepo,
    #[error("git index is locked by another process")]
    IndexLocked,
    #[error("hunk is stale")]
    StaleHunk,
    #[error("commit message is empty")]
    EmptyCommitMessage,
    /// Branch switching was refused because the tree is dirty.
    #[error("working tree has uncommitted changes")]
    DirtyTree,
    /// A source-control request was internally inconsistent.
    #[error("invalid git request: {0}")]
    InvalidInput(String),
    #[error("this repository has no remote; add one in a shell with `git remote add origin <url>`")]
    NoRemote,
    #[error(
        "the branch has diverged from its upstream; read `repo.log` and `repo.status`, then merge or rebase in your own shell"
    )]
    Diverged,
    #[error(
        "the remote could not be reached or refused us: {0}. Ask the user to sign in to git in their own shell"
    )]
    Network(String),
    #[error(
        "the remote has commits this branch lacks; run `repo.pull`, then push again. If pull reports a divergence, ask the user to merge or rebase in their own shell"
    )]
    PushRejected,
    #[error(
        "pulling would overwrite untracked files in the project; ask the user to move or delete them, then pull again"
    )]
    WouldOverwrite,
    #[error(
        "this folder's own git settings start programs ({0}). Forge does not run git here. Remove those lines from .git/config, or use a fresh clone"
    )]
    UnsafeConfig(String),
}

/// A checkpoint ref for one session and number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRef {
    pub session: SessionId,
    pub n: u32,
}

impl CheckpointRef {
    /// Build the deterministic hidden ref name.
    pub fn new(session: SessionId, n: u32) -> Self {
        CheckpointRef { session, n }
    }

    /// `refs/forge/checkpoints/<session>/<n>`.
    pub fn name(&self) -> String {
        format!("refs/forge/checkpoints/{}/{}", self.session.0, self.n)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub restored: u32,
    /// Hidden ref that snapshots the pre-rewind state.
    pub pre_rewind_ref: String,
}

/// Source-control operations for one repository. All git subprocesses go through the fence.
#[derive(Clone)]
pub struct Repo {
    runner: runner::GitRunner,
    checkpointer: Checkpointer,
}

impl Repo {
    /// Build the source-control facade. `scratch` lives inside Forge's data folder or project.
    pub fn new(fence: ProcessFence, scratch: PathBuf) -> Result<Self, GitError> {
        let checkpointer = Checkpointer::new(fence, scratch)?;
        let runner = checkpointer.runner.clone();
        Ok(Repo {
            runner,
            checkpointer,
        })
    }

    async fn is_repo(&self, repo: &Path) -> Result<bool, GitError> {
        if !repo.join(".git").exists() {
            return Ok(false);
        }
        let out = self
            .runner
            .raw(
                repo,
                &[OsString::from("rev-parse"), OsString::from("--git-dir")],
                None,
            )
            .await?;
        Ok(out.status.success())
    }

    async fn require_repo(&self, repo: &Path) -> Result<(), GitError> {
        if self.is_repo(repo).await? {
            Ok(())
        } else {
            Err(GitError::NotARepo)
        }
    }

    async fn run_mutating(
        &self,
        repo: &Path,
        args: &[OsString],
        input: Option<Vec<u8>>,
    ) -> Result<std::process::Output, GitError> {
        let mut attempt = 0_u8;
        loop {
            let out = self
                .runner
                .raw_stdin(repo, args, None, input.clone())
                .await?;
            if out.status.success() {
                return Ok(out);
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("index.lock") && attempt < 3 {
                attempt = attempt.saturating_add(1);
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
            if stderr.contains("index.lock") {
                return Err(GitError::IndexLocked);
            }
            return Err(crate::runner::git_failure(args, &out));
        }
    }
}

pub(crate) fn repo_path_arg(path: &str) -> Result<OsString, GitError> {
    let rel = PathBuf::from(path);
    let valid = !path.is_empty()
        && !rel.is_absolute()
        && rel
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    if valid {
        Ok(OsString::from(path))
    } else {
        Err(GitError::UnsafePath(path.to_owned()))
    }
}

static NEXT_SNAPSHOT_SALT: AtomicU32 = AtomicU32::new(0);

fn child_ref(session: SessionId, leaf: &str) -> String {
    format!("refs/forge/checkpoints/{}/{leaf}", session.0)
}

/// Creates hidden-ref snapshots and restores them. `scratch` must be inside the Forge data
/// folder or project; a private git index file is created there per operation.
#[derive(Clone)]
pub struct Checkpointer {
    runner: runner::GitRunner,
    scratch: PathBuf,
}

impl Checkpointer {
    pub fn new(fence: ProcessFence, scratch: PathBuf) -> Result<Self, GitError> {
        let runner = runner::GitRunner::new(fence, scratch.clone())?;
        Ok(Checkpointer { runner, scratch })
    }

    /// Snapshot the work tree into `refs/forge/checkpoints/<session>/<n>`. Returns `None`
    /// when git is unavailable or the folder is not a git repository. An existing ref is
    /// reused, which makes retrying a completed snapshot idempotent.
    pub async fn snapshot(
        &self,
        repo: &Path,
        session: SessionId,
        n: u32,
    ) -> Result<Option<CheckpointRef>, GitError> {
        if !self.is_repo(repo).await? {
            return Ok(None);
        }
        let checkpoint = CheckpointRef::new(session, n);
        let name = checkpoint.name();
        if self.ref_exists(repo, &name).await? {
            return Ok(Some(checkpoint));
        }
        let parent = if n > 0 {
            let previous = child_ref(session, &(n - 1).to_string());
            self.rev_parse(repo, &previous)
                .await?
                .or(self.rev_parse(repo, "HEAD").await?)
        } else {
            self.rev_parse(repo, "HEAD").await?
        };
        let message = format!("forge checkpoint {n}");
        self.write_snapshot(repo, session, &name, parent.as_deref(), &message, n)
            .await?;
        Ok(Some(checkpoint))
    }

    pub(crate) async fn snapshot_reference(
        &self,
        repo: &Path,
        reference: &str,
        message: &str,
    ) -> Result<bool, GitError> {
        if !self.is_repo(repo).await? {
            return Ok(false);
        }
        if self.ref_exists(repo, reference).await? {
            return Ok(true);
        }
        let parent = self.rev_parse(repo, "HEAD").await?;
        let salt = NEXT_SNAPSHOT_SALT.fetch_add(1, Ordering::Relaxed);
        self.write_snapshot(
            repo,
            SessionId(0),
            reference,
            parent.as_deref(),
            message,
            salt,
        )
        .await?;
        Ok(true)
    }

    /// Restore files to `to`, first saving the current tree in a pre-rewind ref. Files added
    /// after the checkpoint are removed. The user's index, branch and HEAD stay untouched.
    pub async fn restore(&self, repo: &Path, to: &CheckpointRef) -> Result<Restored, GitError> {
        if !self.is_repo(repo).await? {
            return Err(GitError::MissingRef(to.name()));
        }
        let target = to.name();
        if !self.ref_exists(repo, &target).await? {
            return Err(GitError::MissingRef(target));
        }

        let pre_leaf = format!("pre-rewind-{}", now_ms());
        let pre_ref = child_ref(to.session, &pre_leaf);
        let parent = self.rev_parse(repo, "HEAD").await?;
        self.write_snapshot(
            repo,
            to.session,
            &pre_ref,
            parent.as_deref(),
            "forge pre-rewind snapshot",
            to.n,
        )
        .await?;

        let current = self
            .list_z(
                repo,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
                None,
            )
            .await?;
        let changed_in_target = self
            .list_z(repo, &["diff", "--name-only", "-z", &target, "--"], None)
            .await?;

        let index = self.index_path(to.session, u32::MAX, "restore");
        let _ = std::fs::remove_file(&index);
        self.git_ok(
            repo,
            &[OsString::from("read-tree"), OsString::from(&target)],
            Some(&index),
        )
        .await?;
        let target_files = self
            .list_z(repo, &["ls-files", "-z", "--cached"], Some(&index))
            .await?;
        let target_set: BTreeSet<String> = target_files.iter().cloned().collect();
        let mut removed = 0_u32;
        for path in current.difference(&target_set) {
            let rel = safe_relative(path)?;
            let full = repo.join(rel);
            if std::fs::remove_file(&full).is_ok() {
                removed = removed.saturating_add(1);
                remove_empty_parents(repo, &full);
            }
        }
        self.git_ok(
            repo,
            &[
                OsString::from("checkout-index"),
                OsString::from("-a"),
                OsString::from("-f"),
            ],
            Some(&index),
        )
        .await?;
        let _ = std::fs::remove_file(&index);

        let restored = removed.saturating_add(len_u32(&changed_in_target));
        Ok(Restored {
            restored,
            pre_rewind_ref: pre_ref,
        })
    }

    /// The current branch name, or `None` for a detached HEAD, no git or no repository.
    /// Reads `.git/HEAD` directly when it can (no process spawn: opening a project must be
    /// instant); falls back to `git branch --show-current` for anything unusual.
    pub async fn branch(&self, repo: &Path) -> Option<String> {
        if let Some(branch) = read_head_branch(repo).await {
            return branch;
        }
        if !self.is_repo(repo).await.ok()? {
            return None;
        }
        let out = self
            .raw_git(
                repo,
                &[OsString::from("branch"), OsString::from("--show-current")],
                None,
            )
            .await
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// Delete every Forge checkpoint ref belonging to one session.
    pub async fn delete_session_refs(
        &self,
        repo: &Path,
        session: SessionId,
    ) -> Result<(), GitError> {
        if !self.is_repo(repo).await? {
            return Ok(());
        }
        let prefix = format!("refs/forge/checkpoints/{}/", session.0);
        let refs = self
            .list_z(
                repo,
                &["for-each-ref", "--format=%(refname)%00", &prefix],
                None,
            )
            .await?;
        let commands: String = refs
            .iter()
            .map(|reference| reference.trim())
            .filter(|reference| reference.starts_with(&prefix))
            .map(|reference| format!("delete {reference}\n"))
            .collect();
        if commands.is_empty() {
            return Ok(());
        }
        let args = [OsString::from("update-ref"), OsString::from("--stdin")];
        let out = self
            .runner
            .raw_stdin(repo, &args, None, Some(commands.into_bytes()))
            .await?;
        if !out.status.success() {
            return Err(runner::git_failure(&args, &out));
        }
        Ok(())
    }

    async fn is_repo(&self, repo: &Path) -> Result<bool, GitError> {
        // Only the project root itself may be a git work tree. Without this guard a plain
        // folder inside some parent repository would snapshot that parent repository instead.
        if !repo.join(".git").exists() {
            return Ok(false);
        }
        let out = match self
            .raw_git(
                repo,
                &[OsString::from("rev-parse"), OsString::from("--git-dir")],
                None,
            )
            .await
        {
            Ok(out) => out,
            Err(GitError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(false);
            }
            Err(err) => return Err(err),
        };
        Ok(out.status.success())
    }

    async fn ref_exists(&self, repo: &Path, reference: &str) -> Result<bool, GitError> {
        Ok(self.rev_parse(repo, reference).await?.is_some())
    }

    async fn rev_parse(&self, repo: &Path, reference: &str) -> Result<Option<String>, GitError> {
        let out = self
            .raw_git(
                repo,
                &[
                    OsString::from("rev-parse"),
                    OsString::from("--verify"),
                    OsString::from(reference),
                ],
                None,
            )
            .await?;
        if !out.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        Ok((!text.is_empty()).then_some(text))
    }

    async fn user_index_path(&self, repo: &Path) -> Result<Option<PathBuf>, GitError> {
        let out = self
            .raw_git(
                repo,
                &[
                    OsString::from("rev-parse"),
                    OsString::from("--git-path"),
                    OsString::from("index"),
                ],
                None,
            )
            .await?;
        if !out.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8(out.stdout).map_err(|_| GitError::NonUtf8Path)?;
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let path = PathBuf::from(text);
        Ok(Some(if path.is_absolute() {
            path
        } else {
            repo.join(path)
        }))
    }

    async fn write_snapshot(
        &self,
        repo: &Path,
        session: SessionId,
        reference: &str,
        parent: Option<&str>,
        message: &str,
        salt: u32,
    ) -> Result<(), GitError> {
        let index = self.index_path(session, salt, "snapshot");
        let _ = std::fs::remove_file(&index);
        if let Some(user_index) = self.user_index_path(repo).await? {
            match std::fs::copy(&user_index, &index) {
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(GitError::Io(err)),
            }
        }
        self.git_ok(
            repo,
            &[OsString::from("add"), OsString::from("-A")],
            Some(&index),
        )
        .await?;
        let tree = self
            .git_stdout(repo, &[OsString::from("write-tree")], Some(&index))
            .await?;
        let mut args = vec![OsString::from("commit-tree"), OsString::from(tree)];
        if let Some(parent) = parent {
            args.push(OsString::from("-p"));
            args.push(OsString::from(parent));
        }
        args.push(OsString::from("-m"));
        args.push(OsString::from(message));
        let commit = self.git_stdout(repo, &args, Some(&index)).await?;
        self.git_ok(
            repo,
            &[
                OsString::from("update-ref"),
                OsString::from(reference),
                OsString::from(commit),
            ],
            None,
        )
        .await?;
        let _ = std::fs::remove_file(&index);
        Ok(())
    }

    fn index_path(&self, session: SessionId, salt: u32, purpose: &str) -> PathBuf {
        self.scratch.join(format!(
            "git-index-{}-{salt}-{purpose}-{}",
            session.0,
            std::process::id()
        ))
    }

    async fn list_z(
        &self,
        repo: &Path,
        args: &[&str],
        index: Option<&Path>,
    ) -> Result<BTreeSet<String>, GitError> {
        let argv: Vec<OsString> = args.iter().map(OsString::from).collect();
        let out = self.git_ok(repo, &argv, index).await?;
        let mut paths = BTreeSet::new();
        for part in out.stdout.split(|byte| *byte == 0) {
            if part.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(part).map_err(|_| GitError::NonUtf8Path)?;
            paths.insert(text.to_owned());
        }
        Ok(paths)
    }

    async fn git_stdout(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
    ) -> Result<String, GitError> {
        let out = self.git_ok(repo, args, index).await?;
        String::from_utf8(out.stdout)
            .map(|text| text.trim().to_owned())
            .map_err(|_| GitError::NonUtf8Path)
    }

    async fn git_ok(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
    ) -> Result<std::process::Output, GitError> {
        let out = self.raw_git(repo, args, index).await?;
        if out.status.success() {
            return Ok(out);
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(GitError::Git {
            args: args
                .first()
                .map(|a| a.to_string_lossy().into_owned())
                .unwrap_or_default(),
            stderr,
        })
    }

    async fn raw_git(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
    ) -> Result<std::process::Output, GitError> {
        self.runner.raw(repo, args, index).await
    }
}

fn safe_relative(path: &str) -> Result<PathBuf, GitError> {
    let rel = PathBuf::from(path);
    let safe = !rel.is_absolute()
        && rel
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if safe {
        Ok(rel)
    } else {
        Err(GitError::UnsafePath(path.to_owned()))
    }
}

fn remove_empty_parents(repo: &Path, file: &Path) {
    let mut dir = file.parent();
    while let Some(path) = dir {
        if path == repo || !path.starts_with(repo) {
            break;
        }
        if std::fs::remove_dir(path).is_err() {
            break;
        }
        dir = path.parent();
    }
}

pub(crate) fn parse_numstat(text: &str) -> Numstat {
    let mut stat = Numstat::default();
    for line in text.lines() {
        let mut columns = line.split('\t');
        let added = columns.next().and_then(|value| value.parse::<u32>().ok());
        let removed = columns.next().and_then(|value| value.parse::<u32>().ok());
        stat.added = stat.added.saturating_add(added.unwrap_or(0));
        stat.removed = stat.removed.saturating_add(removed.unwrap_or(0));
    }
    stat
}

fn len_u32(set: &BTreeSet<String>) -> u32 {
    u32::try_from(set.len()).unwrap_or(u32::MAX)
}

/// The branch named by a `HEAD` file: `Some(Some(name))` on a branch, `Some(None)` when
/// detached, `None` when the text is not a HEAD git would write.
fn parse_head(text: &str) -> Option<Option<String>> {
    let text = text.trim();
    if let Some(name) = text.strip_prefix("ref: refs/heads/") {
        return (!name.is_empty()).then(|| Some(name.to_owned()));
    }
    let hex = text.len() == 40 || text.len() == 64;
    (hex && text.bytes().all(|b| b.is_ascii_hexdigit())).then_some(None)
}

/// `.git/HEAD` of `repo` itself (a `.git` folder, or a worktree's `gitdir:` file), parsed.
/// `None` means "ask git instead".
async fn read_head_branch(repo: &Path) -> Option<Option<String>> {
    let dot_git = repo.join(".git");
    let meta = tokio::fs::metadata(&dot_git).await.ok()?;
    let git_dir = if meta.is_dir() {
        dot_git
    } else {
        let link = tokio::fs::read_to_string(&dot_git).await.ok()?;
        let target = link.trim().strip_prefix("gitdir:")?.trim().to_owned();
        let target = Path::new(&target);
        if target.is_absolute() {
            target.to_path_buf()
        } else {
            repo.join(target)
        }
    };
    let head = tokio::fs::read_to_string(git_dir.join("HEAD")).await.ok()?;
    parse_head(&head)
}
