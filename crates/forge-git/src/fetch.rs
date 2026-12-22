use std::ffi::OsString;
use std::path::Path;
use std::time::UNIX_EPOCH;

use forge_core::{UnixMs, now_ms};

use crate::{GitError, Repo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchDone {
    pub at_ms: UnixMs,
}

pub(crate) fn args(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

const NETWORK_MARKERS: [&str; 14] = [
    "could not resolve host",
    "authentication failed",
    "could not read from remote",
    "could not read username",
    "could not read password",
    "permission denied",
    "unable to access",
    "connection refused",
    "connection timed out",
    "connection reset",
    "network is unreachable",
    "terminal prompts disabled",
    "repository not found",
    "host key verification failed",
];

pub(crate) fn network_error(err: GitError) -> GitError {
    match err {
        GitError::Git { stderr, .. }
            if NETWORK_MARKERS
                .iter()
                .any(|marker| stderr.to_lowercase().contains(marker)) =>
        {
            GitError::Network(stderr)
        }
        other => other,
    }
}

pub(crate) fn config_dirs(repo: &Path) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let dot = repo.join(".git");
    if dot.is_dir() {
        return Some((dot.clone(), dot));
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    let git_dir = repo.join(target);
    let common = std::fs::read_to_string(git_dir.join("commondir"))
        .map_or_else(|_| git_dir.clone(), |rel| git_dir.join(rel.trim()));
    Some((git_dir, common))
}

pub(crate) fn has_remote_in_config(repo: &Path) -> Option<bool> {
    let (_, common) = config_dirs(repo)?;
    let text = std::fs::read_to_string(common.join("config")).ok()?;
    Some(
        text.lines()
            .any(|line| line.trim_start().starts_with("[remote \"")),
    )
}

impl Repo {
    pub(crate) async fn remote_names(&self, repo: &Path) -> Result<Vec<String>, GitError> {
        let out = self.runner.stdout(repo, &args(&["remote"]), None).await?;
        Ok(out
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub(crate) async fn current_branch(&self, repo: &Path) -> Result<Option<String>, GitError> {
        let name = self
            .runner
            .stdout(repo, &args(&["branch", "--show-current"]), None)
            .await?;
        Ok((!name.is_empty()).then_some(name))
    }

    pub(crate) async fn tracking_remote(&self, repo: &Path) -> Result<String, GitError> {
        let remotes = self.remote_names(repo).await?;
        if remotes.is_empty() {
            return Err(GitError::NoRemote);
        }
        if let Some(branch) = self.current_branch(repo).await? {
            let key = format!("branch.{branch}.remote");
            let out = self
                .runner
                .raw(repo, &args(&["config", "--get", key.as_str()]), None)
                .await?;
            if out.status.success() {
                let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if remotes.contains(&name) {
                    return Ok(name);
                }
            }
        }
        if remotes.iter().any(|name| name == "origin") {
            return Ok("origin".to_owned());
        }
        match remotes.as_slice() {
            [only] => Ok(only.clone()),
            _ => Err(GitError::InvalidInput(
                "this repository has several remotes and none is the upstream; \
                 ask the user which one to use"
                    .into(),
            )),
        }
    }

    pub(crate) async fn fetch_head_ms(&self, repo: &Path) -> Option<UnixMs> {
        let path = if let Some((git_dir, _)) = config_dirs(repo) {
            git_dir.join("FETCH_HEAD")
        } else {
            let out = self
                .runner
                .raw(
                    repo,
                    &args(&["rev-parse", "--git-path", "FETCH_HEAD"]),
                    None,
                )
                .await
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let path = Path::new(&text);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                repo.join(path)
            }
        };
        let modified = std::fs::metadata(path).ok()?.modified().ok()?;
        let ms = modified.duration_since(UNIX_EPOCH).ok()?.as_millis();
        i64::try_from(ms).ok()
    }

    pub async fn fetch(&self, repo: &Path) -> Result<FetchDone, GitError> {
        self.require_repo(repo).await?;
        let remote = self.tracking_remote(repo).await?;
        crate::release::remote_name(&remote)?;
        self.runner
            .network_ok(repo, &args(&["fetch", "--prune", "--", remote.as_str()]))
            .await
            .map_err(network_error)?;
        let at_ms = self.fetch_head_ms(repo).await.unwrap_or_else(now_ms);
        Ok(FetchDone { at_ms })
    }
}
