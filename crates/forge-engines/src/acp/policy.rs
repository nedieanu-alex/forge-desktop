use std::ffi::OsString;
use std::path::{Path, PathBuf};

use forge_core::acp::{ConfigOption, ConfigValue};
use forge_core::agent::AgentMode;

use crate::backend::TurnMode;

const READ_ONLY_KINDS: [&str; 4] = ["read", "search", "think", "fetch"];
const WRITING_KINDS: [&str; 3] = ["edit", "delete", "move"];
const PROTECTED_DIRS: [&str; 2] = [".git", ".forge"];
const BYPASS_PARTS: [&str; 3] = ["bypass", "yolo", "dangerous"];
const NO_FILE: &str = "it named no file, so Forge cannot check that it stays in the project; ask it to name the file, or use Claude Code for this step";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    pub title: String,
    pub kind: Option<String>,
    pub locations: Vec<PathBuf>,
    pub options: Vec<PermissionChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionChoice {
    pub id: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    Allow {
        option_id: String,
    },
    Reject {
        option_id: Option<String>,
        notice: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FsDenied {
    #[error("the path is not absolute")]
    NotAbsolute,
    #[error("the path is outside the project")]
    Outside,
    #[error("the path is in the folder where Forge keeps its own data")]
    Forge,
    #[error("writing inside {0} is not allowed")]
    Protected(&'static str),
    #[error("the path cannot be resolved: {0}")]
    Unresolved(String),
    #[error("the project folder cannot be resolved: {0}")]
    Root(String),
}

#[derive(Debug, Clone, Copy)]
pub enum Bounds<'a> {
    Inside(&'a Path),
    Free { keep_out: &'a Path },
}

impl Bounds<'_> {
    pub fn check(&self, path: &Path, write: bool) -> Result<PathBuf, FsDenied> {
        match self {
            Bounds::Inside(root) => confine(root, path, write),
            Bounds::Free { keep_out } => outside(keep_out, path),
        }
    }

    fn check_location(&self, path: &Path, write: bool) -> Result<PathBuf, FsDenied> {
        match self {
            Bounds::Inside(root) => inside_root(root, path, write),
            Bounds::Free { keep_out } => outside(keep_out, path),
        }
    }
}

fn outside(keep_out: &Path, path: &Path) -> Result<PathBuf, FsDenied> {
    if !path.is_absolute() {
        return Err(FsDenied::NotAbsolute);
    }
    let resolved = resolve_lenient(path)?;
    if resolved.starts_with(resolve_lenient(keep_out)?) {
        return Err(FsDenied::Forge);
    }
    Ok(resolved)
}

pub fn decide_permission(
    mode: TurnMode,
    bounds: &Bounds<'_>,
    req: &PermissionRequest,
) -> PermissionDecision {
    let kind = req.kind.as_deref().unwrap_or("other");
    let title = if req.title.trim().is_empty() {
        kind
    } else {
        req.title.trim()
    };
    let reject = |reason: String| PermissionDecision::Reject {
        option_id: choice(req, "reject_once"),
        notice: format!("Forge refused {title}: {reason}"),
    };
    if mode == TurnMode::ReadOnly && !READ_ONLY_KINDS.contains(&kind) {
        return reject(format!("{kind} is not allowed in a read-only turn"));
    }
    let writes = WRITING_KINDS.contains(&kind);
    if writes && req.locations.is_empty() && matches!(bounds, Bounds::Inside(_)) {
        return reject(NO_FILE.to_owned());
    }
    for location in &req.locations {
        if let Err(denied) = bounds.check_location(location, writes) {
            return reject(format!("{} {denied}", location.display()));
        }
    }
    match choice(req, "allow_once") {
        Some(option_id) => PermissionDecision::Allow { option_id },
        None => reject("the agent offered no one-time approval".to_owned()),
    }
}

fn choice(req: &PermissionRequest, kind: &str) -> Option<String> {
    req.options
        .iter()
        .find(|option| option.kind == kind)
        .map(|option| option.id.clone())
}

pub fn confine(root: &Path, path: &Path, write: bool) -> Result<PathBuf, FsDenied> {
    if !path.is_absolute() {
        return Err(FsDenied::NotAbsolute);
    }
    if write {
        return inside_root(root, path, true);
    }
    let root = canonical_root(root)?;
    let resolved = path
        .canonicalize()
        .map_err(|err| FsDenied::Unresolved(err.to_string()))?;
    if !resolved.starts_with(&root) {
        return Err(FsDenied::Outside);
    }
    Ok(resolved)
}

fn canonical_root(root: &Path) -> Result<PathBuf, FsDenied> {
    root.canonicalize()
        .map_err(|err| FsDenied::Root(err.to_string()))
}

fn inside_root(root: &Path, path: &Path, write: bool) -> Result<PathBuf, FsDenied> {
    if !path.is_absolute() {
        return Err(FsDenied::NotAbsolute);
    }
    let root = canonical_root(root)?;
    let resolved = resolve_lenient(path)?;
    let Ok(relative) = resolved.strip_prefix(&root) else {
        return Err(FsDenied::Outside);
    };
    if write
        && let Some(first) = relative.components().next()
        && let Some(protected) = PROTECTED_DIRS
            .iter()
            .find(|dir| first.as_os_str().eq_ignore_ascii_case(dir))
    {
        return Err(FsDenied::Protected(protected));
    }
    Ok(resolved)
}

fn resolve_lenient(path: &Path) -> Result<PathBuf, FsDenied> {
    let mut existing = path.to_path_buf();
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(mut resolved) => {
                for part in missing.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(err) => {
                let dangling = existing
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.file_type().is_symlink());
                if dangling {
                    return Err(FsDenied::Unresolved(err.to_string()));
                }
                let (Some(name), Some(parent)) = (existing.file_name(), existing.parent()) else {
                    return Err(FsDenied::Unresolved(err.to_string()));
                };
                missing.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
        }
    }
}

pub fn is_bypass_like(value: &ConfigValue) -> bool {
    let id = value.value.to_ascii_lowercase();
    let name = value.name.to_ascii_lowercase();
    BYPASS_PARTS
        .iter()
        .any(|part| id.contains(part) || name.contains(part))
}

pub fn mode_option(options: &[ConfigOption]) -> Option<&ConfigOption> {
    options
        .iter()
        .find(|option| option.category.as_deref() == Some("mode"))
        .or_else(|| options.iter().find(|option| option.id == "mode"))
}

pub fn read_only_mode(options: &[ConfigOption], mode: AgentMode) -> Option<(String, String)> {
    let wanted: &[&str] = match mode {
        AgentMode::Build => return None,
        AgentMode::Plan => &["plan"],
        AgentMode::Ask => &["ask", "plan"],
    };
    let option = mode_option(options)?;
    wanted.iter().find_map(|want| {
        option
            .values
            .iter()
            .filter(|value| !is_bypass_like(value))
            .find(|value| {
                value.value.eq_ignore_ascii_case(want) || value.name.eq_ignore_ascii_case(want)
            })
            .map(|value| (option.id.clone(), value.value.clone()))
    })
}
