use std::path::Path;

use crate::fetch::{args, network_error};
use crate::{GitError, Repo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullDone {
    pub changed: bool,
    pub behind_left: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushDone {
    pub commits: u32,
}

impl Repo {
    async fn is_ancestor(&self, repo: &Path, older: &str, newer: &str) -> Result<bool, GitError> {
        let out = self
            .runner
            .raw(
                repo,
                &args(&["merge-base", "--is-ancestor", older, newer]),
                None,
            )
            .await?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(crate::runner::git_failure(&args(&["merge-base"]), &out)),
        }
    }

    pub async fn pull(&self, repo: &Path) -> Result<PullDone, GitError> {
        self.require_repo(repo).await?;
        if !self.status(repo).await?.entries.is_empty() {
            return Err(GitError::DirtyTree);
        }
        let remote = self.tracking_remote(repo).await?;
        crate::release::remote_name(&remote)?;
        let upstream = self
            .runner
            .raw(
                repo,
                &args(&["rev-parse", "--abbrev-ref", "@{upstream}"]),
                None,
            )
            .await?;
        if !upstream.status.success() {
            return Err(GitError::InvalidInput(
                "this branch has no upstream branch; push it once with `repo.push` \
                 or ask the user to set one in their own shell"
                    .into(),
            ));
        }
        let before = self
            .runner
            .stdout(repo, &args(&["rev-parse", "HEAD"]), None)
            .await?;
        self.runner
            .network_ok(repo, &args(&["fetch", "--", remote.as_str()]))
            .await
            .map_err(network_error)?;
        if self.is_ancestor(repo, "@{upstream}", "HEAD").await? {
            let behind_left = self.status(repo).await?.behind;
            return Ok(PullDone {
                changed: false,
                behind_left,
            });
        }
        if !self.is_ancestor(repo, "HEAD", "@{upstream}").await? {
            return Err(GitError::Diverged);
        }
        let out = self
            .runner
            .raw(repo, &args(&["merge", "--ff-only", "@{upstream}"]), None)
            .await?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
            if stderr.contains("untracked working tree files would be overwritten") {
                return Err(GitError::WouldOverwrite);
            }
            if stderr.contains("local changes") && stderr.contains("overwritten") {
                return Err(GitError::DirtyTree);
            }
            return Err(crate::runner::git_failure(&args(&["merge"]), &out));
        }
        let after = self
            .runner
            .stdout(repo, &args(&["rev-parse", "HEAD"]), None)
            .await?;
        let behind_left = self.status(repo).await?.behind;
        Ok(PullDone {
            changed: before != after,
            behind_left,
        })
    }

    pub async fn push_current(&self, repo: &Path) -> Result<PushDone, GitError> {
        self.require_repo(repo).await?;
        let Some(branch) = self.current_branch(repo).await? else {
            return Err(GitError::InvalidInput(
                "HEAD is detached; switch to a branch before pushing".into(),
            ));
        };
        let remote = self.tracking_remote(repo).await?;
        crate::release::remote_name(&remote)?;
        let has_upstream = self
            .runner
            .raw(
                repo,
                &args(&["rev-parse", "--abbrev-ref", "@{upstream}"]),
                None,
            )
            .await?
            .status
            .success();
        let pattern = format!("--remotes={remote}");
        let counted = self
            .runner
            .stdout(
                repo,
                &args(&["rev-list", "--count", "HEAD", "--not", pattern.as_str()]),
                None,
            )
            .await?;
        let commits = counted.parse::<u32>().unwrap_or(0);
        self.push_with(repo, &remote, &[branch], !has_upstream)
            .await
            .map_err(network_error)?;
        Ok(PushDone { commits })
    }
}
