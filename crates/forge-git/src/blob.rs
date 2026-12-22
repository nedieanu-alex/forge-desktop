//! Blob reads at HEAD and Forge checkpoint refs.

use std::ffi::OsString;
use std::path::Path;

use forge_core::ipc_repo::RepoBlobRef;

use crate::{GitError, Repo, repo_path_arg};

impl Repo {
    /// Read one blob without touching the index or work tree.
    pub async fn blob(
        &self,
        repo: &Path,
        reference: RepoBlobRef,
        path: &str,
    ) -> Result<Vec<u8>, GitError> {
        self.require_repo(repo).await?;
        repo_path_arg(path)?;
        let reference = match reference {
            RepoBlobRef::Head => "HEAD".to_owned(),
            RepoBlobRef::Checkpoint {
                session,
                checkpoint,
            } => {
                format!("refs/forge/checkpoints/{}/{checkpoint}", session.0)
            }
        };
        let object = format!("{reference}:{path}");
        let out = self
            .runner
            .ok(
                repo,
                &[
                    OsString::from("--no-optional-locks"),
                    OsString::from("show"),
                    OsString::from(object),
                ],
                None,
            )
            .await?;
        Ok(out.stdout)
    }
}
