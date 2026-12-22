use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{GitError, Repo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchMove {
    Done { left: String },
    Dirty { on: String, paths: Vec<String> },
    Unmerged,
    Detached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseMerge {
    Merged { commit: String },
    Conflict { files: Vec<String> },
}

fn args(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

fn plain_name(name: &str, what: &str) -> Result<(), GitError> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && !name.contains(['\0', ':', '+', '\\', ' ', '\t', '\n', '\r']);
    if ok {
        Ok(())
    } else {
        Err(GitError::InvalidInput(format!(
            "{what} `{name}` is not a plain git name"
        )))
    }
}

pub(crate) fn remote_name(name: &str) -> Result<(), GitError> {
    let ok = !name.is_empty()
        && name.len() <= 100
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(GitError::InvalidInput(format!(
            "remote `{name}` must match [A-Za-z0-9._-] and not start with - or ."
        )))
    }
}

impl Repo {
    async fn check_ref(&self, repo: &Path, full: &str, shown: &str) -> Result<(), GitError> {
        let out = self
            .runner
            .raw(repo, &args(&["check-ref-format", full]), None)
            .await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(GitError::InvalidBranch(shown.to_owned()))
        }
    }

    async fn ref_exists(&self, repo: &Path, full: &str) -> Result<bool, GitError> {
        let out = self
            .runner
            .raw(
                repo,
                &args(&["rev-parse", "--verify", "--quiet", full]),
                None,
            )
            .await?;
        Ok(out.status.success())
    }

    async fn local_branch(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        plain_name(name, "branch")?;
        let full = format!("refs/heads/{name}");
        self.check_ref(repo, &full, name).await?;
        if self.ref_exists(repo, &full).await? {
            Ok(())
        } else {
            Err(GitError::MissingRef(full))
        }
    }

    pub async fn start_branch(
        &self,
        repo: &Path,
        name: &str,
        from: &str,
    ) -> Result<BranchMove, GitError> {
        self.require_repo(repo).await?;
        self.local_branch(repo, from).await?;
        plain_name(name, "branch")?;
        let full = format!("refs/heads/{name}");
        self.check_ref(repo, &full, name).await?;
        if name == from {
            return Err(GitError::InvalidInput(format!(
                "`{name}` cannot be started from itself"
            )));
        }
        let current = self.current_branch(repo).await?.unwrap_or_default();
        if let Some(dirty) = self.uncommitted(repo, &current).await? {
            return Ok(dirty);
        }
        if current.is_empty() {
            return Ok(BranchMove::Detached);
        }
        let base = format!("refs/heads/{from}");
        if self.ref_exists(repo, &full).await? {
            if !self.contains(repo, &base, &full).await? {
                return Ok(BranchMove::Unmerged);
            }
            self.switch_keeping_ignored(repo, &[name]).await?;
            let forward = args(&["merge", "--ff-only", "--no-overwrite-ignore", &base]);
            if let Err(err) = self.run_mutating(repo, &forward, None).await {
                if current != name {
                    self.switch_keeping_ignored(repo, &[&current]).await?;
                }
                return Err(err);
            }
        } else {
            self.switch_keeping_ignored(repo, &["--no-track", "-c", name, &base])
                .await?;
        }
        let left = if current == name {
            from.to_owned()
        } else {
            current
        };
        Ok(BranchMove::Done { left })
    }

    pub async fn go_back(&self, repo: &Path, to: &str) -> Result<BranchMove, GitError> {
        self.require_repo(repo).await?;
        let current = self.current_branch(repo).await?.unwrap_or_default();
        if let Some(dirty) = self.uncommitted(repo, &current).await? {
            return Ok(dirty);
        }
        if current != to {
            if current.is_empty() {
                return Ok(BranchMove::Detached);
            }
            self.local_branch(repo, to).await?;
            self.switch_keeping_ignored(repo, &[to]).await?;
        }
        Ok(BranchMove::Done { left: current })
    }

    async fn uncommitted(&self, repo: &Path, on: &str) -> Result<Option<BranchMove>, GitError> {
        let entries = self.status(repo).await?.entries;
        Ok((!entries.is_empty()).then(|| BranchMove::Dirty {
            on: on.to_owned(),
            paths: entries.into_iter().map(|entry| entry.path).collect(),
        }))
    }

    async fn contains(&self, repo: &Path, base: &str, tip: &str) -> Result<bool, GitError> {
        let check = args(&["merge-base", "--is-ancestor", tip, base]);
        let out = self.runner.raw(repo, &check, None).await?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(crate::runner::git_failure(&check, &out)),
        }
    }

    async fn switch_keeping_ignored(&self, repo: &Path, rest: &[&str]) -> Result<(), GitError> {
        let mut full = args(&["switch", "--no-overwrite-ignore"]);
        full.extend(args(rest));
        self.run_mutating(repo, &full, None).await?;
        Ok(())
    }

    pub async fn merge(
        &self,
        repo: &Path,
        from: &str,
        into: &str,
    ) -> Result<ReleaseMerge, GitError> {
        self.require_repo(repo).await?;
        self.local_branch(repo, from).await?;
        self.local_branch(repo, into).await?;
        if !self.status(repo).await?.entries.is_empty() {
            return Err(GitError::DirtyTree);
        }
        let current = self
            .runner
            .stdout(repo, &args(&["branch", "--show-current"]), None)
            .await?;
        if current != into {
            self.switch_branch(repo, into).await?;
        }
        let source = format!("refs/heads/{from}");
        let merge = args(&["merge", "--no-ff", "--no-edit", source.as_str()]);
        let out = self.runner.raw(repo, &merge, None).await?;
        if out.status.success() {
            let commit = self
                .runner
                .stdout(repo, &args(&["rev-parse", "HEAD"]), None)
                .await?;
            return Ok(ReleaseMerge::Merged { commit });
        }
        let conflicted = self
            .runner
            .stdout(
                repo,
                &args(&["diff", "--name-only", "--diff-filter=U"]),
                None,
            )
            .await
            .unwrap_or_default();
        let aborted = self
            .runner
            .raw(repo, &args(&["merge", "--abort"]), None)
            .await?;
        let files: Vec<String> = conflicted
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        if files.is_empty() || !aborted.status.success() {
            return Err(crate::runner::git_failure(&merge, &out));
        }
        Ok(ReleaseMerge::Conflict { files })
    }

    pub async fn tag(&self, repo: &Path, name: &str, message: &str) -> Result<String, GitError> {
        self.require_repo(repo).await?;
        plain_name(name, "tag")?;
        let full = format!("refs/tags/{name}");
        self.check_ref(repo, &full, name).await?;
        if self.ref_exists(repo, &full).await? {
            return Err(GitError::InvalidInput(format!(
                "tag `{name}` already exists; pick a new version"
            )));
        }
        if message.trim().is_empty() {
            return Err(GitError::EmptyCommitMessage);
        }
        let mut tag = args(&["tag", "--annotate", "--message"]);
        tag.push(OsString::from(message));
        tag.push(OsString::from(name));
        self.run_mutating(repo, &tag, None).await?;
        let peeled = format!("{full}^{{commit}}");
        self.runner
            .stdout(repo, &args(&["rev-parse", peeled.as_str()]), None)
            .await
    }

    pub async fn push(&self, repo: &Path, remote: &str, refs: &[String]) -> Result<(), GitError> {
        self.push_with(repo, remote, refs, false).await
    }

    pub(crate) async fn push_with(
        &self,
        repo: &Path,
        remote: &str,
        refs: &[String],
        set_upstream: bool,
    ) -> Result<(), GitError> {
        self.require_repo(repo).await?;
        remote_name(remote)?;
        let remotes = self.runner.stdout(repo, &args(&["remote"]), None).await?;
        if !remotes.lines().any(|line| line.trim() == remote) {
            return Err(GitError::InvalidInput(format!(
                "no remote `{remote}` in this repository"
            )));
        }
        if refs.is_empty() {
            return Err(GitError::InvalidInput(
                "name at least one ref to push".into(),
            ));
        }
        let mut push = args(&["push", "--porcelain", "--no-verify"]);
        if self.pushes_to_a_folder(repo, remote).await? {
            push.push(OsString::from(
                "--receive-pack=git -c core.hooksPath=/dev/null receive-pack",
            ));
        }
        if set_upstream {
            push.push(OsString::from("--set-upstream"));
        }
        push.push(OsString::from("--"));
        push.push(OsString::from(remote));
        for name in refs {
            plain_name(name, "ref")?;
            let full = if name.starts_with("refs/") {
                name.clone()
            } else if self.ref_exists(repo, &format!("refs/heads/{name}")).await? {
                format!("refs/heads/{name}")
            } else {
                format!("refs/tags/{name}")
            };
            self.check_ref(repo, &full, name).await?;
            if !self.ref_exists(repo, &full).await? {
                return Err(GitError::MissingRef(full));
            }
            push.push(OsString::from(format!("{full}:{full}")));
        }
        let out = self
            .runner
            .network(repo, &push, crate::runner::NETWORK_DEADLINE)
            .await?;
        if out.status.success() {
            return Ok(());
        }
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .to_lowercase();
        if text.contains("[rejected]")
            || text.contains("non-fast-forward")
            || text.contains("fetch first")
        {
            return Err(GitError::PushRejected);
        }
        Err(crate::runner::git_failure(&push, &out))
    }

    async fn pushes_to_a_folder(&self, repo: &Path, remote: &str) -> Result<bool, GitError> {
        let asked = args(&["remote", "get-url", "--push", "--all", remote]);
        let urls = self.runner.stdout(repo, &asked, None).await?;
        let top = self
            .runner
            .stdout(repo, &args(&["rev-parse", "--show-toplevel"]), None)
            .await?;
        let top = PathBuf::from(top);
        let common = self
            .runner
            .stdout(repo, &args(&["rev-parse", "--git-common-dir"]), None)
            .await?;
        let common = top.join(common);
        let project: Vec<PathBuf> = [Some(top.as_path()), common.parent()]
            .into_iter()
            .flatten()
            .filter_map(|folder| folder.canonicalize().ok())
            .collect();
        let (mut folders, mut servers) = (false, false);
        for url in urls.lines() {
            match destination(url) {
                Destination::Server => servers = true,
                Destination::Folder(path) if !reaches(&top.join(path), &project) => folders = true,
                Destination::Folder(_) | Destination::Unsafe => return Err(refused_remote(remote)),
            }
        }
        if folders && servers {
            return Err(refused_remote(remote));
        }
        Ok(folders)
    }
}

enum Destination<'a> {
    Server,
    Folder(&'a str),
    Unsafe,
}

fn destination(url: &str) -> Destination<'_> {
    let separator = |byte: &u8| matches!(byte, b'/' | b'\\');
    if url
        .as_bytes()
        .iter()
        .take(2)
        .filter(|b| separator(b))
        .count()
        == 2
        || url.starts_with('~')
    {
        return Destination::Unsafe;
    }
    if let Some(rest) = url.strip_prefix("file://") {
        if !rest.starts_with('/') || rest.starts_with("//") || rest.contains('%') {
            return Destination::Unsafe;
        }
        let drive = cfg!(windows) && rest.as_bytes().get(2) == Some(&b':');
        return Destination::Folder(if drive { &rest[1..] } else { rest });
    }
    if url.contains("://") {
        return Destination::Server;
    }
    match url.split_once(':') {
        Some((host, _)) if !host.contains(['/', '\\']) && !(cfg!(windows) && host.len() == 1) => {
            Destination::Server
        }
        _ => Destination::Folder(url),
    }
}

fn reaches(path: &Path, project: &[PathBuf]) -> bool {
    let named = path.as_os_str();
    let mut suffixed = named.to_owned();
    suffixed.push(".git");
    [
        path.to_path_buf(),
        PathBuf::from(suffixed),
        path.join(".git"),
    ]
    .iter()
    .filter_map(|candidate| candidate.canonicalize().ok())
    .any(|real| project.iter().any(|folder| real.starts_with(folder)))
}

fn refused_remote(remote: &str) -> GitError {
    GitError::InvalidInput(format!(
        "remote `{remote}` points into this project or at a network share, so a push could run \
         programs kept there; ask the user to point it elsewhere with \
         `git remote set-url {remote} <url>`"
    ))
}
