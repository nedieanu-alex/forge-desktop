use std::fs::Metadata;
use std::path::{Path, PathBuf};

use forge_core::ipc_artifacts::{BoardId, CanvasId, ID_MAX, check_id};
use forge_paths::project::ProjectDirs;

use crate::CanvasError;

const FALLBACK_ID: &str = "canvas";
const UNIQUE_TRIES: u32 = 10_000;
const RESERVED_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];
const BAD_NAME_CHARS: [char; 8] = [':', '<', '>', '"', '|', '?', '*', '\0'];

#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("the path is empty")]
    Empty,
    #[error("`{0}` is not a relative path inside the canvas folder")]
    NotRelative(String),
    #[error("`{0}` goes up out of the canvas folder")]
    Traversal(String),
    #[error("`{0}` is not a plain file name")]
    BadName(String),
    #[error("`{0}` goes through a link or junction")]
    Link(String),
    #[error("`{0}` resolves outside the canvas folder")]
    Outside(String),
    #[error("the canvas folder {} does not exist", .0.display())]
    MissingRoot(PathBuf),
    #[error("{}: {reason}", .path.display())]
    Io { path: PathBuf, reason: String },
}

pub fn is_id(id: &str) -> bool {
    check_id(id).is_ok()
}

pub fn canvas_id_from_title(
    title: &str,
    taken: impl Fn(&str) -> bool,
) -> Result<CanvasId, CanvasError> {
    let mut slug = String::new();
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(ID_MAX);
    let base = slug.trim_matches('-').to_owned();
    let base = if base.is_empty() {
        FALLBACK_ID.to_owned()
    } else if RESERVED_NAMES.contains(&base.as_str()) {
        format!("{base}-1")
    } else {
        base
    };
    let mut candidate = base.clone();
    for n in 2..UNIQUE_TRIES {
        if !taken(&candidate) {
            return CanvasId::try_from(candidate).map_err(|err| CanvasError::Invalid {
                field: "title".into(),
                why: err.to_string(),
            });
        }
        let suffix = format!("-{n}");
        let room = ID_MAX - suffix.len();
        let stem: String = base.chars().take(room).collect();
        candidate = format!("{}{suffix}", stem.trim_end_matches('-'));
    }
    Err(CanvasError::Invalid {
        field: "title".into(),
        why: "too many canvases with this name".into(),
    })
}

#[cfg(windows)]
fn is_link(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn io_error(path: &Path, err: &std::io::Error) -> PathError {
    PathError::Io {
        path: path.to_path_buf(),
        reason: err.to_string(),
    }
}

fn split_relative(rel: &str) -> Result<Vec<&str>, PathError> {
    if rel.is_empty() {
        return Err(PathError::Empty);
    }
    let mut parts = Vec::new();
    for (index, part) in rel.split(['/', '\\']).enumerate() {
        if part.is_empty() {
            return Err(if index == 0 {
                PathError::NotRelative(rel.to_owned())
            } else {
                PathError::BadName(rel.to_owned())
            });
        }
        if part == ".." {
            return Err(PathError::Traversal(rel.to_owned()));
        }
        let mut chars = part.chars();
        let drive =
            chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':');
        if drive && index == 0 {
            return Err(PathError::NotRelative(rel.to_owned()));
        }
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if part == "."
            || part.contains(BAD_NAME_CHARS)
            || part.chars().any(char::is_control)
            || part.ends_with(['.', ' '])
            || RESERVED_NAMES.contains(&stem.as_str())
        {
            return Err(PathError::BadName(rel.to_owned()));
        }
        parts.push(part);
    }
    Ok(parts)
}

pub fn resolve_in_canvas(root: &Path, rel: &str) -> Result<PathBuf, PathError> {
    let parts = split_relative(rel)?;
    let root_meta = std::fs::symlink_metadata(root).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            PathError::MissingRoot(root.to_path_buf())
        } else {
            io_error(root, &err)
        }
    })?;
    if is_link(&root_meta) {
        return Err(PathError::Link(root.display().to_string()));
    }
    if !root_meta.is_dir() {
        return Err(PathError::MissingRoot(root.to_path_buf()));
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|err| io_error(root, &err))?;
    let mut existing = root.to_path_buf();
    let mut missing: Vec<&str> = Vec::new();
    for part in parts {
        if !missing.is_empty() {
            missing.push(part);
            continue;
        }
        let next = existing.join(part);
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if is_link(&meta) => return Err(PathError::Link(rel.to_owned())),
            Ok(_) => existing = next,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => missing.push(part),
            Err(err) => return Err(io_error(&next, &err)),
        }
    }
    let canonical = std::fs::canonicalize(&existing).map_err(|err| io_error(&existing, &err))?;
    if !canonical.starts_with(&canonical_root) {
        return Err(PathError::Outside(rel.to_owned()));
    }
    Ok(missing.iter().fold(canonical, |path, part| path.join(part)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasPaths {
    canvases: PathBuf,
    root: PathBuf,
    id: CanvasId,
}

impl CanvasPaths {
    pub fn at(dirs: &ProjectDirs, id: &CanvasId) -> Self {
        let canvases = dirs.canvases();
        let root = canvases.join(id.as_str());
        CanvasPaths {
            canvases,
            root,
            id: id.clone(),
        }
    }

    pub fn id(&self) -> &CanvasId {
        &self.id
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn index(&self) -> PathBuf {
        self.root.join("canvas.json")
    }

    pub fn css(&self) -> PathBuf {
        self.root.join("canvas.css")
    }

    pub fn boards_dir(&self) -> PathBuf {
        self.root.join("boards")
    }

    pub fn board(&self, board: &BoardId) -> PathBuf {
        self.boards_dir().join(format!("{board}.html"))
    }

    pub fn undo_dir(&self) -> PathBuf {
        self.root.join(".undo")
    }

    pub fn undo(&self, board: &BoardId, rev: u64) -> PathBuf {
        self.undo_dir().join(format!("{board}-{rev}.html"))
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.root.join(".trash")
    }

    pub fn trash(&self, board: &BoardId, at_ms: i64) -> PathBuf {
        self.trash_dir().join(format!("{board}-{at_ms}.html"))
    }

    pub fn exports(&self) -> PathBuf {
        self.root.join("exports")
    }

    pub fn renders(&self) -> PathBuf {
        self.root.join("renders")
    }

    pub fn resolve(&self, rel: &str) -> Result<PathBuf, PathError> {
        for dir in [Some(self.canvases.as_path()), self.canvases.parent()]
            .into_iter()
            .flatten()
        {
            if let Ok(meta) = std::fs::symlink_metadata(dir)
                && is_link(&meta)
            {
                return Err(PathError::Link(dir.display().to_string()));
            }
        }
        resolve_in_canvas(&self.root, rel)
    }

    pub fn resolve_board(&self, board: &BoardId) -> Result<PathBuf, PathError> {
        self.resolve(&format!("boards/{board}.html"))
    }
}
