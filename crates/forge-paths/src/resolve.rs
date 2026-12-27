//! Finding the data folder: `--data-dir` flag, then the pointer file next to the exe, then the
//! per-user application-data default.
//!
//! The pointer file is two lines at most: the absolute folder, then `c-confirmed` once the user
//! confirmed a folder on the system drive (so that question is asked only once). The OS message
//! box itself belongs to the app; this module only says when it is needed.

use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::{DataDir, PathsError};

/// Name of the pointer file, stored next to the executable.
pub const POINTER_FILE_NAME: &str = "forge-data-dir.txt";
const C_CONFIRMED_LINE: &str = "c-confirmed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDirSource {
    Flag,
    Pointer,
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub dir: DataDir,
    pub source: DataDirSource,
    /// The folder is on the system drive and the user has not confirmed that yet. The caller
    /// shows a message box; on yes call [`confirm_c_folder`], on no call [`clear_pointer`]
    /// and resolution falls back to the default. Never set for the `--data-dir` flag
    /// (an explicit command-line choice).
    pub needs_c_confirmation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerRecord {
    /// The data folder it points at (absolute).
    pub path: PathBuf,
    /// The user already confirmed this folder although it is on the system drive.
    pub c_confirmed: bool,
}

pub fn exe_dir() -> Result<PathBuf, PathsError> {
    let exe = std::env::current_exe().map_err(|source| PathsError::Io {
        path: PathBuf::from("<current exe>"),
        source,
    })?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or(PathsError::NotAbsolute(exe))
}

/// Whether `path` is on drive `letter` (case-insensitive). Windows only; elsewhere `false`.
pub fn is_on_drive(path: &Path, letter: char) -> bool {
    if !cfg!(windows) {
        return false;
    }
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(b) | Prefix::VerbatimDisk(b) => {
                char::from(b).eq_ignore_ascii_case(&letter)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Whether `path` is on the system drive (`%SystemDrive%`, default `C:`). Windows only.
pub fn is_on_system_drive(path: &Path) -> bool {
    let letter = std::env::var_os("SystemDrive")
        .and_then(|v| v.to_string_lossy().chars().next())
        .unwrap_or('C');
    is_on_drive(path, letter)
}

pub(crate) fn resolved(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(at) {
            return rest.iter().rev().fold(real, |real, part| real.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                at = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

#[cfg(windows)]
fn plain_disk_off(path: &Path, letter: char) -> bool {
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(b) | Prefix::VerbatimDisk(b) => {
                !char::from(b).eq_ignore_ascii_case(&letter)
            }
            _ => false,
        },
        _ => false,
    }
}

#[cfg(windows)]
pub fn reaches_system_drive(path: &Path) -> bool {
    let letter = std::env::var_os("SystemDrive")
        .and_then(|v| v.to_string_lossy().chars().next())
        .unwrap_or('C');
    !(plain_disk_off(path, letter) && plain_disk_off(&resolved(path), letter))
}

#[cfg(not(windows))]
pub fn reaches_system_drive(path: &Path) -> bool {
    let Some(home) = crate::os::home_dir() else {
        return false;
    };
    let roots: Vec<PathBuf> = ["Library", ".cache", ".config", ".local"]
        .iter()
        .map(|name| home.join(name))
        .collect();
    lands_under(path, &roots)
}

#[cfg(not(windows))]
fn lands_under(path: &Path, roots: &[PathBuf]) -> bool {
    let real = resolved(path);
    roots
        .iter()
        .any(|root| path.starts_with(root) || real.starts_with(resolved(root)))
}

/// Where the pointer file lives: next to the program. On Linux a program in a folder the user
/// cannot write (a system package) keeps it in their configuration folder instead.
pub fn pointer_dir(exe_dir: &Path) -> PathBuf {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        pointer_dir_in(exe_dir, crate::xdg::config_home())
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        exe_dir.to_path_buf()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn pointer_dir_in(exe_dir: &Path, config: Option<PathBuf>) -> PathBuf {
    let probe = exe_dir.join(format!(".forge-probe-{}", std::process::id()));
    let writable = || {
        let made = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok();
        if made {
            let _ = std::fs::remove_file(&probe);
        }
        made
    };
    match config {
        Some(config) if !exe_dir.join(POINTER_FILE_NAME).exists() && !writable() => {
            config.join("forge")
        }
        _ => exe_dir.to_path_buf(),
    }
}

/// The pointer file itself.
pub fn pointer_file(exe_dir: &Path) -> PathBuf {
    pointer_dir(exe_dir).join(POINTER_FILE_NAME)
}

fn parse_pointer(text: &str) -> Option<PointerRecord> {
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty());
    let path = PathBuf::from(lines.next()?);
    if !path.is_absolute() {
        return None;
    }
    let c_confirmed = lines.next() == Some(C_CONFIRMED_LINE);
    Some(PointerRecord { path, c_confirmed })
}

/// Read the pointer file. Missing, empty or garbage content gives `Ok(None)`.
pub fn read_pointer_record(exe_dir: &Path) -> Result<Option<PointerRecord>, PathsError> {
    let file = pointer_file(exe_dir);
    match std::fs::read(&file) {
        Ok(bytes) => Ok(parse_pointer(&String::from_utf8_lossy(&bytes))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(PathsError::Pointer { path: file, source }),
    }
}

pub fn read_pointer(exe_dir: &Path) -> Result<Option<PathBuf>, PathsError> {
    Ok(read_pointer_record(exe_dir)?.map(|r| r.path))
}

/// Write the pointer file (temp file + rename) with an explicit confirmation flag.
pub fn write_pointer_record(
    exe_dir: &Path,
    data: &DataDir,
    c_confirmed: bool,
) -> Result<(), PathsError> {
    let dir = pointer_dir(exe_dir);
    let file = dir.join(POINTER_FILE_NAME);
    let tmp = dir.join(format!("{POINTER_FILE_NAME}.tmp"));
    let mut text = format!("{}\n", data.root().display());
    if c_confirmed {
        text.push_str(C_CONFIRMED_LINE);
        text.push('\n');
    }
    let fail = |source| PathsError::Pointer {
        path: file.clone(),
        source,
    };
    std::fs::create_dir_all(&dir).map_err(fail)?;
    std::fs::write(&tmp, text).map_err(fail)?;
    std::fs::rename(&tmp, &file).map_err(|source| {
        let _ = std::fs::remove_file(&tmp);
        fail(source)
    })
}

/// Write the pointer file, not yet confirmed for the system drive.
pub fn write_pointer(exe_dir: &Path, data: &DataDir) -> Result<(), PathsError> {
    write_pointer_record(exe_dir, data, false)
}

/// Remember that the user confirmed this (system-drive) folder, so it is not asked again.
pub fn confirm_c_folder(exe_dir: &Path, data: &DataDir) -> Result<(), PathsError> {
    write_pointer_record(exe_dir, data, true)
}

/// Delete the pointer file (the user declined the folder). A missing file is fine.
pub fn clear_pointer(exe_dir: &Path) -> Result<(), PathsError> {
    let file = pointer_file(exe_dir);
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(PathsError::Pointer { path: file, source }),
    }
}

/// Forge's default data folder: `<per-user app data>/Forge`. The operating-system lookup is
/// in `os.rs`; this function only appends Forge's folder name.
pub fn default_data_dir() -> Result<PathBuf, PathsError> {
    Ok(crate::os::local_app_data_dir()
        .map_err(PathsError::DefaultDataDir)?
        .join("Forge"))
}

/// Resolve in the product order: flag, then a usable pointer, then `default_dir`. A missing,
/// unreadable or stale pointer falls back to the default. The default must already be absolute.
pub fn resolve_or_default(
    flag: Option<&Path>,
    exe_dir: &Path,
    default_dir: &Path,
) -> Result<Resolved, PathsError> {
    if let Some(found) = resolve_explicit(flag, exe_dir)? {
        return Ok(found);
    }
    if !default_dir.is_absolute() {
        return Err(PathsError::NotAbsolute(default_dir.to_path_buf()));
    }
    Ok(Resolved {
        dir: DataDir::from_flag(default_dir)?,
        source: DataDirSource::Default,
        needs_c_confirmation: false,
    })
}

/// Resolve only the explicit locations: flag, then a usable pointer. `None` means neither is
/// available. This is for tools whose output must not fall back into the small data folder.
pub fn resolve_explicit(
    flag: Option<&Path>,
    exe_dir: &Path,
) -> Result<Option<Resolved>, PathsError> {
    if let Some(flag) = flag {
        return Ok(Some(Resolved {
            dir: DataDir::from_flag(flag)?,
            source: DataDirSource::Flag,
            needs_c_confirmation: false,
        }));
    }
    if let Some(record) = read_pointer_record(exe_dir)?
        && record.path.is_dir()
    {
        let needs = !record.c_confirmed && is_on_system_drive(&record.path);
        return Ok(Some(Resolved {
            dir: DataDir::from_flag(&record.path)?,
            source: DataDirSource::Pointer,
            needs_c_confirmation: needs,
        }));
    }
    Ok(None)
}

/// Resolve using the operating system's per-user application-data default.
pub fn resolve(flag: Option<&Path>, exe_dir: &Path) -> Result<Resolved, PathsError> {
    let default = default_data_dir()?;
    resolve_or_default(flag, exe_dir, &default)
}
