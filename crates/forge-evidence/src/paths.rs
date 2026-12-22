use std::fs::Metadata;
use std::path::{Path, PathBuf};

use forge_core::ipc_evidence::ItemRef;
use forge_paths::project::ProjectDirs;

const RESERVED_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];
const BAD_NAME_CHARS: [char; 8] = [':', '<', '>', '"', '|', '?', '*', '\0'];

#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("the path is empty")]
    Empty,
    #[error("`{0}` is not a relative path inside the investigation folder")]
    NotRelative(String),
    #[error("`{0}` goes up out of the investigation folder")]
    Traversal(String),
    #[error("`{0}` is not a plain file name")]
    BadName(String),
    #[error("`{0}` goes through a link or junction")]
    Link(String),
    #[error("`{0}` resolves outside the evidence folder")]
    Outside(String),
    #[error("the folder {} does not exist", .0.display())]
    MissingRoot(PathBuf),
    #[error("{} is not a folder", .0.display())]
    NotAFolder(PathBuf),
    #[error("{}: {reason}", .path.display())]
    Io { path: PathBuf, reason: String },
}

#[cfg(windows)]
pub(crate) fn is_link(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub(crate) fn is_link(meta: &Metadata) -> bool {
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

fn check_folder(path: &Path) -> Result<bool, PathError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) => Err(PathError::Link(path.display().to_string())),
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(PathError::NotAFolder(path.to_path_buf())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io_error(path, &err)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidencePaths {
    forge: PathBuf,
    root: PathBuf,
}

impl EvidencePaths {
    pub fn at(dirs: &ProjectDirs) -> Self {
        EvidencePaths {
            forge: dirs.forge_dir(),
            root: dirs.evidence(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn investigation(&self, id: i64) -> PathBuf {
        self.root.join(format!("inv-{id}"))
    }

    pub fn item(&self, inv: i64, item: &ItemRef) -> PathBuf {
        self.investigation(inv).join(item.to_string())
    }

    fn guard(&self) -> Result<(), PathError> {
        if check_folder(&self.forge)? {
            check_folder(&self.root)?;
        }
        Ok(())
    }

    pub fn resolve(&self, inv: i64, rel: &str) -> Result<PathBuf, PathError> {
        let parts = split_relative(rel)?;
        self.guard()?;
        let inv_root = self.investigation(inv);
        if !check_folder(&inv_root)? {
            return Err(PathError::MissingRoot(inv_root));
        }
        let canonical_evidence =
            std::fs::canonicalize(&self.root).map_err(|err| io_error(&self.root, &err))?;
        let canonical_root =
            std::fs::canonicalize(&inv_root).map_err(|err| io_error(&inv_root, &err))?;
        if !canonical_root.starts_with(&canonical_evidence) {
            return Err(PathError::Outside(inv_root.display().to_string()));
        }
        let mut existing = inv_root;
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
        let canonical =
            std::fs::canonicalize(&existing).map_err(|err| io_error(&existing, &err))?;
        if !canonical.starts_with(&canonical_root) {
            return Err(PathError::Outside(rel.to_owned()));
        }
        Ok(missing.iter().fold(canonical, |path, part| path.join(part)))
    }

    pub fn ensure_investigation(&self, id: i64) -> Result<PathBuf, PathError> {
        self.guard()?;
        let inv_root = self.investigation(id);
        std::fs::create_dir_all(&inv_root).map_err(|err| io_error(&inv_root, &err))?;
        self.guard()?;
        check_folder(&inv_root)?;
        Ok(inv_root)
    }

    pub fn remove_investigation(&self, id: i64) -> Result<u64, PathError> {
        self.guard()?;
        let inv_root = self.investigation(id);
        if !check_folder(&inv_root)? {
            return Ok(0);
        }
        let files = count_files(&inv_root)?;
        std::fs::remove_dir_all(&inv_root).map_err(|err| io_error(&inv_root, &err))?;
        Ok(files)
    }
}

fn count_files(dir: &Path) -> Result<u64, PathError> {
    let mut files = 0;
    let entries = std::fs::read_dir(dir).map_err(|err| io_error(dir, &err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error(dir, &err))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|err| io_error(&path, &err))?;
        if meta.is_dir() && !is_link(&meta) {
            files += count_files(&path)?;
        } else {
            files += 1;
        }
    }
    Ok(files)
}
