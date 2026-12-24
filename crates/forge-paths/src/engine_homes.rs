//! Read-only locations of files the engine CLIs keep for themselves. Forge only reads these
//!; it never writes into another tool's folder.

use std::ffi::OsString;
use std::path::PathBuf;

/// Codex's home folder: `CODEX_HOME`, else `.codex` in the user's home.
pub fn codex_home() -> Option<PathBuf> {
    codex_home_from(
        std::env::var_os("CODEX_HOME"),
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }),
    )
}

fn codex_home_from(codex_home: Option<OsString>, user_home: Option<OsString>) -> Option<PathBuf> {
    if let Some(dir) = codex_home.filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    user_home
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".codex"))
}

pub fn claude_home() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::os::home_dir().map(|home| home.join(".claude")))
}

/// Codex's own model list, refreshed by Codex itself.
pub fn codex_models_cache() -> Option<PathBuf> {
    codex_home().map(|home| home.join("models_cache.json"))
}

pub fn devin_cache_dirs_unverified_off_windows() -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = if cfg!(windows) {
        crate::os::local_app_data_dir().into_iter().collect()
    } else {
        crate::os::home_dir()
            .map(|home| {
                [
                    "Library/Application Support",
                    "Library/Caches",
                    ".local/share",
                    ".cache",
                ]
                .iter()
                .map(|below| home.join(below))
                .collect()
            })
            .unwrap_or_default()
    };
    roots
        .into_iter()
        .map(|root| root.join("devin").join("cli"))
        .collect()
}
