//! Repository `.gitignore` hygiene for CodeGraph's index folder.

use std::ffi::OsString;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU32, Ordering};

use forge_core::index::{IndexError, RepoRoot};
use forge_paths::project::ProjectDirs;

const ENTRY: &[u8] = b".codegraph/";

/// Ensure `.codegraph/` appears once in the repository's `.gitignore`. Existing bytes and
/// CRLF/LF style are preserved; only one missing entry is appended. Returns whether the file
/// changed. Repeating the call is a no-op.
pub fn ensure(root: &RepoRoot) -> Result<bool, IndexError> {
    let path = root.path().join(".gitignore");
    let existing = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(IndexError::io(&path, &err)),
    };
    if ignores_codegraph(&existing) || negates_codegraph(&existing) {
        return Ok(false);
    }
    let newline = if existing.windows(2).any(|w| w == b"\r\n") {
        b"\r\n".as_slice()
    } else {
        b"\n".as_slice()
    };
    let mut next = existing.clone();
    if !next.is_empty() && !next.ends_with(b"\n") {
        next.extend_from_slice(newline);
    }
    next.extend_from_slice(ENTRY);
    next.extend_from_slice(newline);
    write_atomic(&path, &next).map_err(|err| IndexError::io(&path, &err))?;
    Ok(true)
}

pub fn ensure_index3d(root: &RepoRoot) -> Result<(), IndexError> {
    let dir = ProjectDirs::open(root.path())
        .map_err(|err| IndexError::Refused(err.to_string()))?
        .index();
    std::fs::create_dir_all(&dir).map_err(|err| IndexError::io(&dir, &err))?;
    let path = dir.join(".gitignore");
    if path.exists() {
        return Ok(());
    }
    std::fs::write(&path, "*\n").map_err(|err| IndexError::io(&path, &err))
}

static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_path(path: &std::path::Path) -> std::path::PathBuf {
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let mut name = path
        .file_name()
        .map_or_else(|| OsString::from(".gitignore"), OsString::from);
    name.push(format!(".forge-tmp-{}-{sequence}", std::process::id()));
    path.with_file_name(name)
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    for _ in 0..100 {
        match write_atomic_at(path, &temp_path(path), bytes) {
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            result => return result,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a gitignore temporary file",
    ))
}

fn write_atomic_at(path: &std::path::Path, temp: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)?;
    let written = (|| {
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(err) = written {
        let _ = std::fs::remove_file(temp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(temp, path) {
        let _ = std::fs::remove_file(temp);
        return Err(err);
    }
    Ok(())
}

fn ignores_codegraph(bytes: &[u8]) -> bool {
    bytes.split(|byte| *byte == b'\n').any(|raw| {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        let line = trim_ascii(line);
        line == ENTRY || line == b"/.codegraph/" || line == b".codegraph"
    })
}

fn negates_codegraph(bytes: &[u8]) -> bool {
    bytes.split(|byte| *byte == b'\n').any(|raw| {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        let line = trim_ascii(line);
        let Some(pattern) = line.strip_prefix(b"!") else {
            return false;
        };
        pattern == ENTRY || pattern == b"/.codegraph/" || pattern == b".codegraph"
    })
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while bytes.first().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}
