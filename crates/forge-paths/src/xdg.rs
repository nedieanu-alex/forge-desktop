//! The freedesktop folders and trash that Linux desktops share.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

fn base(set: Option<OsString>, home: Option<PathBuf>, fallback: &str) -> Option<PathBuf> {
    set.map(PathBuf::from)
        // The fence points these into a project or the data folder for the programs it starts;
        // a Forge started by one of them must still find the person's own folders.
        .filter(|dir| dir.has_root() && !fenced(dir))
        .or_else(|| home.map(|home| home.join(fallback)))
}

fn fenced(dir: &Path) -> bool {
    dir.components().any(|c| c.as_os_str() == ".forge")
        || dir.ends_with("tools/xdg-data")
        || dir.ends_with("tools/xdg-config")
}

/// `$XDG_DATA_HOME`, else `~/.local/share`.
pub fn data_home() -> Option<PathBuf> {
    base(
        std::env::var_os("XDG_DATA_HOME"),
        crate::os::home_dir(),
        ".local/share",
    )
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
pub fn config_home() -> Option<PathBuf> {
    base(
        std::env::var_os("XDG_CONFIG_HOME"),
        crate::os::home_dir(),
        ".config",
    )
}

/// The `Path=` value of a `.trashinfo` file: the bytes of the path, percent-encoded.
fn encoded(path: &[u8]) -> String {
    let mut out = String::with_capacity(path.len());
    for &byte in path {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub(crate) fn move_to_trash(path: &Path) -> std::io::Result<()> {
    use std::io;
    use std::os::unix::fs::MetadataExt as _;

    let home = data_home().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "the user's home folder is unknown",
        )
    })?;
    let path = std::path::absolute(path)?;
    let device = std::fs::symlink_metadata(&path)?.dev();
    std::fs::create_dir_all(&home)?;
    if std::fs::metadata(&home)?.dev() == device {
        return trash_into(&path, &home.join("Trash"), &path);
    }
    // Another volume has its own trash at its top folder, with paths written from there.
    let top = path
        .ancestors()
        .skip(1)
        .take_while(|dir| std::fs::metadata(dir).is_ok_and(|meta| meta.dev() == device))
        .last()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "the volume has no trash"))?;
    // SAFETY: getuid has no arguments and cannot fail.
    let user = unsafe { libc::getuid() };
    let trash = top.join(format!(".Trash-{user}"));
    let written = path.strip_prefix(top).unwrap_or(&path);
    trash_into(&path, &trash, written).map_err(|err| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("this volume's trash cannot be used: {err}"),
        )
    })
}

/// Moves `path` into `trash/files` under a free name, after writing where it came from.
#[cfg(unix)]
fn trash_into(path: &Path, trash: &Path, written: &Path) -> std::io::Result<()> {
    use std::io::{self, Write as _};
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    use std::os::unix::fs::DirBuilderExt as _;

    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    let (files, info) = (trash.join("files"), trash.join("info"));
    for dir in [&files, &info] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let text = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        encoded(written.as_os_str().as_bytes()),
        now_local()
    );
    for copy in 1u32.. {
        let mut free = name.as_bytes().to_vec();
        if copy > 1 {
            free.extend_from_slice(format!(" {copy}").as_bytes());
        }
        let free = OsString::from_vec(free);
        let mut note_name = free.clone();
        note_name.push(".trashinfo");
        let note = info.join(note_name);
        // The record is made first and only when new, so two deletions never share a name.
        let mut file = match std::fs::File::create_new(&note) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let target = files.join(&free);
        if std::fs::symlink_metadata(&target).is_ok() {
            std::fs::remove_file(&note)?;
            continue;
        }
        let moved = file
            .write_all(text.as_bytes())
            .and_then(|()| std::fs::rename(path, &target));
        if let Err(err) = moved {
            std::fs::remove_file(&note)?;
            return Err(err);
        }
        break;
    }
    Ok(())
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn now_local() -> String {
    // SAFETY: `time` accepts a null pointer; `localtime_r` writes only into `parts`, which is a
    // plain C struct for which all zeroes is a valid value.
    let parts = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut parts: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut parts);
        parts
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    )
}
