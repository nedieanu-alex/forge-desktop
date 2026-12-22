//! `git status --porcelain=v2 -z` parsing for the source-control panel.

use std::ffi::OsString;
use std::path::Path;

use forge_core::ipc_repo::{RepoStatus, StatusEntry, StatusState};

use crate::{GitError, Repo};

impl Repo {
    /// Read branch, upstream distance and every changed path without taking optional git locks.
    pub async fn status(&self, repo: &Path) -> Result<RepoStatus, GitError> {
        self.require_repo(repo).await?;
        let out = self
            .runner
            .ok(
                repo,
                &[
                    OsString::from("--no-optional-locks"),
                    OsString::from("status"),
                    OsString::from("--porcelain=v2"),
                    OsString::from("-z"),
                    OsString::from("--branch"),
                    OsString::from("--untracked-files=all"),
                ],
                None,
            )
            .await?;
        let mut status = parse_status(&out.stdout)?;
        status.has_remote = match crate::fetch::has_remote_in_config(repo) {
            Some(known) => known,
            None => !self.remote_names(repo).await?.is_empty(),
        };
        if status.has_remote {
            status.fetched_ms = self.fetch_head_ms(repo).await;
        }
        Ok(status)
    }
}

pub(crate) fn parse_status(bytes: &[u8]) -> Result<RepoStatus, GitError> {
    let mut branch = None;
    let mut head = None;
    let mut ahead = 0_u32;
    let mut behind = 0_u32;
    let mut entries = Vec::new();
    let mut parts = bytes.split(|byte| *byte == 0).peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() {
            continue;
        }
        let text = std::str::from_utf8(part).map_err(|_| GitError::NonUtf8Path)?;
        if let Some(value) = text.strip_prefix("# branch.head ") {
            branch = (value != "(detached)").then(|| value.to_owned());
            continue;
        }
        if let Some(value) = text.strip_prefix("# branch.oid ") {
            head = (value != "(initial)").then(|| value.to_owned());
            continue;
        }
        if let Some(value) = text.strip_prefix("# branch.ab ") {
            for piece in value.split_whitespace() {
                if let Some(number) = piece.strip_prefix('+') {
                    ahead = number.parse().unwrap_or(0);
                } else if let Some(number) = piece.strip_prefix('-') {
                    behind = number.parse().unwrap_or(0);
                }
            }
            continue;
        }
        if text.starts_with("# ") {
            continue;
        }
        if let Some(path) = text.strip_prefix("? ") {
            entries.push(StatusEntry {
                path: path.to_owned(),
                index: StatusState::Untracked,
                worktree: StatusState::Untracked,
                orig_path: None,
            });
            continue;
        }
        if text.starts_with("! ") {
            continue;
        }
        let kind = text.as_bytes().first().copied().unwrap_or_default();
        let (fields_before_path, orig) = match kind {
            b'1' => (8, None),
            b'2' => (9, None),
            b'u' => (10, None),
            _ => continue,
        };
        let Some(path) = after_fields(text, fields_before_path) else {
            continue;
        };
        let xy = text.get(2..4).unwrap_or("..");
        let x = xy.as_bytes().first().copied().unwrap_or(b'.');
        let y = xy.as_bytes().get(1).copied().unwrap_or(b'.');
        let (index, worktree) = if kind == b'u' {
            (StatusState::Conflicted, StatusState::Conflicted)
        } else {
            (state(x), state(y))
        };
        let mut orig_path = orig;
        if kind == b'2'
            && matches!(index, StatusState::Renamed | StatusState::Copied)
            && let Some(orig_bytes) = parts.next()
        {
            orig_path = Some(
                std::str::from_utf8(orig_bytes)
                    .map_err(|_| GitError::NonUtf8Path)?
                    .to_owned(),
            );
        }
        entries.push(StatusEntry {
            path: path.to_owned(),
            index,
            worktree,
            orig_path,
        });
    }
    Ok(RepoStatus {
        branch,
        head,
        ahead,
        behind,
        entries,
        fetched_ms: None,
        has_remote: false,
    })
}

fn after_fields(text: &str, count: usize) -> Option<&str> {
    let mut rest = text;
    for _ in 0..count {
        let space = rest.find(' ')?;
        rest = &rest[space + 1..];
    }
    (!rest.is_empty()).then_some(rest)
}

fn state(code: u8) -> StatusState {
    match code {
        b'A' => StatusState::Added,
        b'M' => StatusState::Modified,
        b'D' => StatusState::Deleted,
        b'R' => StatusState::Renamed,
        b'C' => StatusState::Copied,
        b'U' => StatusState::Conflicted,
        _ => StatusState::Unmodified,
    }
}
