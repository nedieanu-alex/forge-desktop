//! Pure, testable command resolution. Detection supplies the real PATH and PATHEXT;
//! these functions never touch the process environment or a shell.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// How a resolved command can be executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedProgram {
    Native {
        executable: PathBuf,
    },
    /// An npm batch shim unwrapped to its Node entry point: `node.exe <script>`.
    NodeScript {
        node: PathBuf,
        script: PathBuf,
        /// The shim file it was unwrapped from.
        shim: PathBuf,
    },
    /// An unrecognized batch shim. Cannot be spawned directly; the only shell fallback
    /// is hidden-console `cmd.exe /d /c`.
    CmdShim {
        shim: PathBuf,
    },
}

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
}

/// True for extensions Windows can execute as-is. PowerShell scripts are never
/// executable for Forge, even when PATHEXT names them.
fn classify_windows(path: &Path) -> Option<ResolvedProgram> {
    match extension_of(path).as_deref() {
        Some("exe" | "com") => Some(ResolvedProgram::Native {
            executable: path.to_path_buf(),
        }),
        Some("cmd" | "bat") => Some(ResolvedProgram::CmdShim {
            shim: path.to_path_buf(),
        }),
        _ => None,
    }
}

/// Resolve `command` on Windows: for each PATH directory in order, try each PATHEXT
/// extension in order. The first existing candidate wins. `.ps1` is never executable.
/// Batch shims resolve to [`ResolvedProgram::CmdShim`]; unwrapping them to Node scripts
/// needs the shim text, which only real detection can read.
pub fn resolve_command_windows(
    command: &str,
    path: &OsStr,
    pathext: &OsStr,
    file_exists: &dyn Fn(&Path) -> bool,
) -> Option<ResolvedProgram> {
    let extensions: Vec<String> = pathext
        .to_string_lossy()
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| e != "ps1")
        .collect();
    for dir in std::env::split_paths(path) {
        for ext in &extensions {
            let candidate = dir.join(format!("{command}.{ext}"));
            if !file_exists(&candidate) {
                continue;
            }
            if let Some(program) = classify_windows(&candidate) {
                return Some(program);
            }
        }
    }
    None
}

/// Resolve `command` on Unix: the first PATH entry with an executable file of that name.
/// The kernel's shebang behavior covers scripts; there is no shim unwrapping.
pub fn resolve_command_unix(
    command: &str,
    path: &OsStr,
    is_executable: &dyn Fn(&Path) -> bool,
) -> Option<ResolvedProgram> {
    for dir in std::env::split_paths(path) {
        let candidate = dir.join(command);
        if is_executable(&candidate) {
            return Some(ResolvedProgram::Native {
                executable: candidate,
            });
        }
    }
    None
}

/// Extract every quoted `%dp0%\...` or `%~dp0\...` path in `line`, without the prefix.
fn extract_dp0_paths(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = line;
    loop {
        let mut hit = None;
        for prefix in ["\"%dp0%\\", "\"%~dp0\\"] {
            if let Some(start) = rest.find(prefix) {
                hit = Some((start, prefix.len()));
                break;
            }
        }
        let Some((start, prefix_len)) = hit else {
            return found;
        };
        let after = &rest[start + prefix_len..];
        match after.find('"') {
            Some(end) => {
                found.push(after[..end].to_string());
                rest = &after[end..];
            }
            None => return found,
        }
    }
}

/// Reject tails with shell metacharacters or nested variable expansions. The unwrap must
/// fail closed to the `cmd` fallback rather than misparse a path.
fn plausible_script_tail(tail: &str) -> bool {
    !tail.is_empty()
        && !tail
            .chars()
            .any(|c| matches!(c, '%' | '<' | '>' | '|' | '&' | '"' | '\n' | '\r'))
}

/// Parse an npm batch shim. Returns the `%dp0%`-relative script tail only for shim
/// patterns recognized exactly: a line that runs node (`%_prog%` bound to node, an
/// explicit `node.exe`, or a bare `node` command) with a quoted `%dp0%` script path.
/// Anything else stays a [`ResolvedProgram::CmdShim`].
pub fn parse_npm_node_shim(shim_text: &str) -> Option<String> {
    let prog_is_node = shim_text
        .lines()
        .any(|l| l.contains("_prog") && l.contains("node"));
    for line in shim_text.lines() {
        let references_node = (line.contains("%_prog%") && prog_is_node)
            || line.contains("node.exe")
            || line.trim_start().starts_with("node ");
        if !references_node {
            continue;
        }
        for tail in extract_dp0_paths(line) {
            // The node executable itself is part of the shim plumbing, not the script.
            if tail.eq_ignore_ascii_case("node.exe") || tail.ends_with("\\node.exe") {
                continue;
            }
            if plausible_script_tail(&tail) {
                return Some(tail);
            }
        }
    }
    None
}
