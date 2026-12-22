//! The install map: everything Forge or its agents installed (name, version, path, size, who).
//! Stored as `<data>/installs.json`, written atomically. Every install path goes through
//! `InstallMap::record`.

use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{DataDir, PathsError};

const FILE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstalledBy {
    User,
    /// Forge itself (Settings > Tools).
    Forge,
    Agent {
        session: String,
    },
}

#[derive(Debug, Clone)]
pub struct NewInstall {
    pub name: String,
    pub version: Option<String>,
    /// Where it lives; must be absolute.
    pub path: PathBuf,
    pub installed_by: InstalledBy,
    /// The project it belongs to, if any (its folder is an allowed location).
    pub project_root: Option<PathBuf>,
    /// The user chose this location, so it may be outside the project folder.
    pub user_chosen_location: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    pub name: String,
    pub version: Option<String>,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub installed_by: InstalledBy,
    pub installed_at_ms: i64,
    #[serde(default)]
    pub project_root: Option<PathBuf>,
    /// The user chose this location (so it may lie outside the project folder).
    #[serde(default)]
    pub user_chosen_location: bool,
}

#[derive(Serialize, Deserialize)]
struct FileFormat {
    version: u32,
    entries: Vec<InstallRecord>,
}

#[derive(Debug)]
pub struct InstallMap {
    file: PathBuf,
    entries: Vec<InstallRecord>,
}

impl InstallMap {
    /// Load `<data>/installs.json`; a missing file is an empty map, a corrupt one is an error.
    pub fn open(data: &DataDir) -> Result<Self, PathsError> {
        let file = data.installs_path();
        let entries = match std::fs::read_to_string(&file) {
            Ok(text) => {
                serde_json::from_str::<FileFormat>(&text)
                    .map_err(|source| PathsError::InstallMap {
                        path: file.clone(),
                        source,
                    })?
                    .entries
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(source) => {
                return Err(PathsError::Io { path: file, source });
            }
        };
        Ok(InstallMap { file, entries })
    }

    /// Record an install, or update the entry with the same name and path. The path must be
    /// absolute and inside the project folder, unless the user chose it. The data folder is
    /// small state only and is never an implicit install location.
    pub fn record(&mut self, new: NewInstall) -> Result<&InstallRecord, PathsError> {
        if !new.path.is_absolute() {
            return Err(PathsError::NotAbsolute(new.path));
        }
        if !new.user_chosen_location && !self.allowed(&new.path, new.project_root.as_deref()) {
            return Err(PathsError::OutsideAllowedRoots(new.path));
        }
        let record = InstallRecord {
            project_root: new.project_root,
            user_chosen_location: new.user_chosen_location,
            size_bytes: size_of_path(&new.path),
            name: new.name,
            version: new.version,
            path: new.path,
            installed_by: new.installed_by,
            installed_at_ms: now_ms(),
        };
        let index = match self
            .entries
            .iter()
            .position(|e| e.name == record.name && e.path == record.path)
        {
            Some(i) => {
                self.entries[i] = record;
                i
            }
            None => {
                self.entries.push(record);
                self.entries.len() - 1
            }
        };
        self.save()?;
        Ok(&self.entries[index])
    }

    /// All recorded installs, in the order they were first recorded.
    pub fn rebase(&mut self, old: &Path, new: &Path) -> Result<usize, PathsError> {
        let mut changed = 0;
        for entry in &mut self.entries {
            let mut touched = false;
            if let Some(path) = crate::relocate::rebase_path(&entry.path, old, new) {
                entry.path = path;
                touched = true;
            }
            if let Some(root) = entry
                .project_root
                .as_deref()
                .and_then(|root| crate::relocate::rebase_path(root, old, new))
            {
                entry.project_root = Some(root);
                touched = true;
            }
            changed += usize::from(touched);
        }
        if changed > 0 {
            self.save()?;
        }
        Ok(changed)
    }

    pub fn list(&self) -> &[InstallRecord] {
        &self.entries
    }

    /// Drop an entry without touching the files. Returns whether it existed.
    pub fn forget(&mut self, name: &str, path: &Path) -> Result<bool, PathsError> {
        let before = self.entries.len();
        self.entries.retain(|e| !(e.name == name && e.path == path));
        let changed = self.entries.len() != before;
        if changed {
            self.save()?;
        }
        Ok(changed)
    }

    /// Delete the files of an entry, then forget it. Returns whether the entry existed.
    /// A file that is already gone is fine.
    pub fn remove(&mut self, name: &str, path: &Path) -> Result<bool, PathsError> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.name == name && e.path == path)
        else {
            return Ok(false);
        };
        // installs.json is plain text a user or a bug could edit: re-check before deleting.
        if path.parent().is_none()
            || (!entry.user_chosen_location && !self.allowed(path, entry.project_root.as_deref()))
        {
            return Err(PathsError::OutsideAllowedRoots(path.to_path_buf()));
        }
        let result = match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
            Ok(_) => std::fs::remove_file(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        };
        result.map_err(|source| PathsError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        self.forget(name, path)
    }

    /// Measure every entry again (files may have grown or vanished).
    pub fn refresh_sizes(&mut self) -> Result<(), PathsError> {
        for entry in &mut self.entries {
            entry.size_bytes = size_of_path(&entry.path);
        }
        self.save()
    }

    /// Strictly below the given project folder.
    fn allowed(&self, path: &Path, project_root: Option<&Path>) -> bool {
        project_root.is_some_and(|root| is_within(path, root))
    }

    fn save(&self) -> Result<(), PathsError> {
        let body = FileFormat {
            version: FILE_VERSION,
            entries: self.entries.clone(),
        };
        let text =
            serde_json::to_string_pretty(&body).map_err(|source| PathsError::InstallMap {
                path: self.file.clone(),
                source,
            })?;
        let mut tmp_name = self.file.as_os_str().to_owned();
        tmp_name.push(".tmp");
        let tmp = PathBuf::from(tmp_name);
        let io_err = |path: &Path| {
            let path = path.to_path_buf();
            move |source| PathsError::Io { path, source }
        };
        std::fs::write(&tmp, text).map_err(io_err(&tmp))?;
        std::fs::rename(&tmp, &self.file).map_err(io_err(&self.file))
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Total size of a file or of all files below a folder. Symlinks are counted as links, not
/// followed. Unreadable entries count as zero.
fn size_of_path(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    let Ok(read) = std::fs::read_dir(path) else {
        return 0;
    };
    read.flatten().map(|e| size_of_path(&e.path())).sum()
}

/// Whether `path` is strictly below `root` (not `root` itself), compared by components (case-insensitive on
/// Windows). Any `..` in `path` makes it not within, since it could climb out.
fn is_within(path: &Path, root: &Path) -> bool {
    if path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let norm = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let s = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) { s.to_lowercase() } else { s }
            })
            .collect()
    };
    let (path, root) = (norm(path), norm(root));
    path.len() > root.len() && path[..root.len()] == root[..]
}
