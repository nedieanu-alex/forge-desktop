use std::path::Path;

use forge_core::ipc_repo::{CommitLog, LogEntry};

use crate::fetch::args;
use crate::{GitError, Repo};

const FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s";

pub const LOG_LIMIT_MAX: u32 = 1000;

impl Repo {
    pub async fn log(&self, repo: &Path, limit: u32) -> Result<CommitLog, GitError> {
        self.log_branch(repo, limit, None).await
    }

    pub async fn log_branch(
        &self,
        repo: &Path,
        limit: u32,
        branch: Option<&str>,
    ) -> Result<CommitLog, GitError> {
        self.require_repo(repo).await?;
        if let Some(name) = branch {
            let plain = !name.is_empty()
                && name.len() <= 200
                && !name.starts_with('-')
                && !name.contains(['\0', ':', '+', '\\', ' ', '\t', '\n', '\r', '*', '?', '[']);
            if !plain {
                return Err(GitError::InvalidInput(format!(
                    "`{name}` is not a branch name; read `repo.status` for the current one"
                )));
            }
        }
        let has_head = self
            .runner
            .raw(
                repo,
                &args(&["rev-parse", "--verify", "--quiet", "HEAD"]),
                None,
            )
            .await?
            .status
            .success();
        if !has_head {
            return Ok(CommitLog {
                entries: Vec::new(),
                truncated: false,
            });
        }
        let limit = limit.clamp(1, LOG_LIMIT_MAX);
        let count = format!("-n{}", limit.saturating_add(1));
        let mut log = args(&["log", count.as_str(), FORMAT]);
        match branch {
            Some(name) => {
                let known = self
                    .runner
                    .raw(
                        repo,
                        &args(&["rev-parse", "--verify", "--quiet", "--end-of-options", name]),
                        None,
                    )
                    .await?
                    .status
                    .success();
                if !known {
                    return Err(GitError::InvalidInput(format!(
                        "no branch `{name}`; read `repo.status` for the current one or leave the branch out"
                    )));
                }
                log.extend(args(&["--end-of-options", name]));
            }
            None => log.extend(args(&["--branches", "--remotes", "--tags", "HEAD"])),
        }
        let out = self.runner.stdout(repo, &log, None).await?;
        let mut entries: Vec<LogEntry> = out.lines().filter_map(parse_line).collect();
        let truncated = entries.len() > limit as usize;
        entries.truncate(limit as usize);
        Ok(CommitLog { entries, truncated })
    }
}

fn parse_line(line: &str) -> Option<LogEntry> {
    let mut parts = line.splitn(6, '\u{1f}');
    let oid = parts.next()?.to_owned();
    let parents = parts
        .next()?
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let author = parts.next()?.to_owned();
    let when: i64 = parts.next()?.parse().ok()?;
    let refs = parts
        .next()?
        .split(", ")
        .filter(|name| !name.is_empty())
        .flat_map(|name| match name.strip_prefix("HEAD -> ") {
            Some(branch) => vec!["HEAD".to_owned(), branch.to_owned()],
            None => vec![name.to_owned()],
        })
        .collect();
    let subject = parts.next()?.to_owned();
    Some(LogEntry {
        oid,
        parents,
        author,
        when_ms: when.saturating_mul(1000),
        subject,
        refs,
    })
}
