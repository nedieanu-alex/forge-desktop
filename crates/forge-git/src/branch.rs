//! Local branch listing, creation and dirty-tree-checked switching.

use std::ffi::OsString;
use std::path::Path;

use forge_core::ipc_repo::BranchList;

use crate::{GitError, Repo};

impl Repo {
    /// List local branches and the current branch (`None` for detached HEAD).
    pub async fn branches(&self, repo: &Path) -> Result<BranchList, GitError> {
        self.require_repo(repo).await?;
        let current = self
            .runner
            .stdout(
                repo,
                &[OsString::from("branch"), OsString::from("--show-current")],
                None,
            )
            .await?;
        let list = self
            .runner
            .stdout(
                repo,
                &[
                    OsString::from("branch"),
                    OsString::from("--list"),
                    OsString::from("--format=%(refname:short)"),
                ],
                None,
            )
            .await?;
        Ok(BranchList {
            current: (!current.is_empty()).then_some(current),
            branches: list
                .lines()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    /// Create a local branch at HEAD without switching to it.
    pub async fn create_branch(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        self.require_repo(repo).await?;
        self.validate_branch_name(repo, name).await?;
        self.run_mutating(
            repo,
            &[OsString::from("branch"), OsString::from(name)],
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn delete_branch(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        self.require_repo(repo).await?;
        self.validate_branch_name(repo, name).await?;
        self.run_mutating(
            repo,
            &[
                OsString::from("branch"),
                OsString::from("-D"),
                OsString::from(name),
            ],
            None,
        )
        .await?;
        Ok(())
    }

    /// Switch to a local branch. Any uncommitted status entry refuses the switch before git runs.
    pub async fn switch_branch(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        self.require_repo(repo).await?;
        self.validate_branch_name(repo, name).await?;
        if !self.status(repo).await?.entries.is_empty() {
            return Err(GitError::DirtyTree);
        }
        self.run_mutating(
            repo,
            &[OsString::from("switch"), OsString::from(name)],
            None,
        )
        .await?;
        Ok(())
    }

    async fn validate_branch_name(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        let out = self
            .runner
            .raw(
                repo,
                &[
                    OsString::from("check-ref-format"),
                    OsString::from("--branch"),
                    OsString::from(name),
                ],
                None,
            )
            .await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(GitError::InvalidBranch(name.to_owned()))
        }
    }
}
