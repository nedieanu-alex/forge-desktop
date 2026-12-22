use std::ffi::OsString;
use std::path::Path;

use forge_core::ipc_repo::{DiffSide, FileDiff, Hunk};

use crate::{GitError, Repo, repo_path_arg};

pub(crate) struct ParsedHunk {
    pub(crate) index: u32,
    pub(crate) header: String,
    pub(crate) hash: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) lines: Vec<String>,
}

pub(crate) struct ParsedDiff {
    pub(crate) file_header: Vec<u8>,
    pub(crate) hunks: Vec<ParsedHunk>,
    pub(crate) binary: bool,
}

impl ParsedDiff {
    pub(crate) fn one_hunk_patch(&self, hash: &str) -> Option<Vec<u8>> {
        let hunk = self.hunks.iter().find(|hunk| hunk.hash == hash)?;
        let mut patch = self.file_header.clone();
        patch.extend_from_slice(&hunk.bytes);
        Some(patch)
    }
}

impl Repo {
    /// Read one file's unified diff and parse hunks with stable content hashes.
    pub async fn diff(
        &self,
        repo: &Path,
        path: &str,
        side: DiffSide,
    ) -> Result<FileDiff, GitError> {
        let parsed = self.diff_parsed(repo, path, side).await?;
        Ok(FileDiff {
            path: path.to_owned(),
            side,
            hunks: parsed
                .hunks
                .iter()
                .map(|hunk| Hunk {
                    index: hunk.index,
                    header: hunk.header.clone(),
                    hash: hunk.hash.clone(),
                    lines: hunk.lines.clone(),
                })
                .collect(),
            binary: parsed.binary,
        })
    }

    pub(crate) async fn diff_parsed(
        &self,
        repo: &Path,
        path: &str,
        side: DiffSide,
    ) -> Result<ParsedDiff, GitError> {
        self.require_repo(repo).await?;
        let path_arg = repo_path_arg(path)?;
        let mut args = vec![
            OsString::from("--no-optional-locks"),
            OsString::from("-c"),
            OsString::from("core.quotepath=false"),
            OsString::from("-c"),
            OsString::from("diff.noprefix=false"),
            OsString::from("-c"),
            OsString::from("color.ui=false"),
            OsString::from("-c"),
            OsString::from("color.diff=false"),
            OsString::from("diff"),
            OsString::from("--no-color"),
            OsString::from("--src-prefix=a/"),
            OsString::from("--dst-prefix=b/"),
            OsString::from("-U3"),
        ];
        if side == DiffSide::Staged {
            args.push(OsString::from("--cached"));
        }
        args.push(OsString::from("--"));
        args.push(path_arg);
        let out = self.runner.ok(repo, &args, None).await?;
        Ok(parse_diff(&out.stdout))
    }
}

pub(crate) fn parse_diff(bytes: &[u8]) -> ParsedDiff {
    let lines = byte_lines(bytes);
    let mut hunk_starts = Vec::new();
    for (index, (start, end)) in lines.iter().enumerate() {
        if bytes[*start..*end].starts_with(b"@@ ") {
            hunk_starts.push(index);
        }
    }
    let binary = bytes
        .windows(b"Binary files".len())
        .any(|window| window == b"Binary files")
        || bytes
            .windows(b"GIT binary patch".len())
            .any(|window| window == b"GIT binary patch");
    let header_end = hunk_starts
        .first()
        .and_then(|line| lines.get(*line))
        .map(|(start, _)| *start)
        .unwrap_or(bytes.len());
    let file_header = bytes[..header_end].to_vec();
    let mut hunks = Vec::new();
    for (hunk_index, line_index) in hunk_starts.iter().enumerate() {
        let start = lines[*line_index].0;
        let end = hunk_starts
            .get(hunk_index + 1)
            .and_then(|next| lines.get(*next))
            .map(|(start, _)| *start)
            .unwrap_or(bytes.len());
        let hunk_bytes = bytes[start..end].to_vec();
        let mut text_lines = byte_lines(&hunk_bytes);
        let header = text_lines
            .first()
            .map(|(start, end)| {
                String::from_utf8_lossy(&hunk_bytes[*start..*end])
                    .trim_end()
                    .to_owned()
            })
            .unwrap_or_default();
        let display_lines = text_lines
            .drain(..)
            .map(|(start, end)| String::from_utf8_lossy(&hunk_bytes[start..end]).into_owned())
            .collect();
        hunks.push(ParsedHunk {
            index: u32::try_from(hunk_index).unwrap_or(u32::MAX),
            header,
            hash: fnv_hex(&hunk_bytes),
            bytes: hunk_bytes,
            lines: display_lines,
        });
    }
    ParsedDiff {
        file_header,
        hunks,
        binary,
    }
}

fn byte_lines(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0_usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            lines.push((start, index + 1));
            start = index + 1;
        }
    }
    if start < bytes.len() {
        lines.push((start, bytes.len()));
    }
    lines
}

fn fnv_hex(bytes: &[u8]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}
