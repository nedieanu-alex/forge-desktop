use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::ipc_editor::FileOp;
use crate::surface::editor::project_relative;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct FileError {
    pub kind: FileErrorKind,
    pub message: String,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileErrorKind {
    BadInput,
    Outside,
    NotFound,
    Exists,
    Io,
    NoTrash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub op: &'static str,
    pub path: String,
    pub to: Option<String>,
    pub folder: bool,
}

pub const TRASH_UNAVAILABLE: &str = "no Recycle Bin or Trash is available for";

pub const fn trash_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Trash"
    } else {
        "Recycle Bin"
    }
}

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

fn refuse(kind: FileErrorKind, message: impl Into<String>, next: Option<&str>) -> FileError {
    FileError {
        kind,
        message: message.into(),
        next: next.map(str::to_owned),
    }
}

pub fn check_name(name: &str) -> Result<(), FileError> {
    let bad = |why: &str| {
        refuse(
            FileErrorKind::BadInput,
            format!("\"{name}\" is not a usable file name: {why}"),
            Some("pick a name without / \\ : * ? \" < > | and not ending in a dot or a space"),
        )
    };
    if name.trim().is_empty() {
        return Err(refuse(
            FileErrorKind::BadInput,
            "the name is empty",
            Some("type a name"),
        ));
    }
    if name == "." || name == ".." {
        return Err(bad("it is a folder shortcut"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
    {
        return Err(bad("it has a character no file name can have"));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(bad("it ends in a dot or a space"));
    }
    let stem = name.split('.').next().unwrap_or_default().to_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err(bad("Windows keeps that name for itself"));
    }
    Ok(())
}

fn relative(raw: &str) -> Result<String, FileError> {
    let path = project_relative(raw).map_err(|err| {
        let kind = match err.code {
            crate::surface::SurfaceErrorCode::NotAllowed => FileErrorKind::Outside,
            _ => FileErrorKind::BadInput,
        };
        refuse(kind, err.message, err.next.as_deref())
    })?;
    for part in path.split('/') {
        check_name(part)?;
    }
    if path.split('/').next() == Some(".git") {
        return Err(refuse(
            FileErrorKind::Outside,
            "the .git folder is not changed from here",
            Some("use source control for repository changes"),
        ));
    }
    Ok(path)
}

fn confined_parent(root: &Path, relative: &str) -> Result<PathBuf, FileError> {
    let canonical_root = root.canonicalize().map_err(|_| {
        refuse(
            FileErrorKind::NotFound,
            "the project folder is not readable",
            None,
        )
    })?;
    let joined = root.join(relative);
    let parent = joined.parent().unwrap_or(root);
    let canonical_parent = parent.canonicalize().map_err(|_| {
        refuse(
            FileErrorKind::NotFound,
            format!("the folder for {relative} does not exist"),
            Some("create the folder first"),
        )
    })?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(refuse(
            FileErrorKind::Outside,
            "path is outside the project",
            Some("give a path relative to the project root, without `..`"),
        ));
    }
    let name = joined.file_name().unwrap_or_default();
    Ok(canonical_parent.join(name))
}

fn io_error(what: &str, err: &std::io::Error) -> FileError {
    let kind = match err.kind() {
        ErrorKind::NotFound => FileErrorKind::NotFound,
        ErrorKind::AlreadyExists => FileErrorKind::Exists,
        _ => FileErrorKind::Io,
    };
    refuse(kind, format!("{what}: {err}"), None)
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub fn apply(
    root: &Path,
    op: &FileOp,
    trash: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Result<FileChange, FileError> {
    match op {
        FileOp::Create { path, folder } => {
            let path = relative(path)?;
            let target = confined_parent(root, &path)?;
            if exists(&target) {
                return Err(refuse(
                    FileErrorKind::Exists,
                    format!("{path} already exists"),
                    Some("pick another name"),
                ));
            }
            let made = if *folder {
                fs::create_dir(&target)
            } else {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .map(drop)
            };
            made.map_err(|err| io_error(&format!("could not create {path}"), &err))?;
            Ok(FileChange {
                op: "create",
                path,
                to: None,
                folder: *folder,
            })
        }
        FileOp::Rename { from, to } => {
            let from = relative(from)?;
            let to = relative(to)?;
            let source = confined_parent(root, &from)?;
            let target = confined_parent(root, &to)?;
            let meta = fs::symlink_metadata(&source).map_err(|_| {
                refuse(
                    FileErrorKind::NotFound,
                    format!("no such file or folder: {from}"),
                    None,
                )
            })?;
            if exists(&target) && !same_entry(&source, &target) {
                return Err(refuse(
                    FileErrorKind::Exists,
                    format!("{to} already exists"),
                    Some("pick another name"),
                ));
            }
            if meta.is_dir() && target.starts_with(&source) && target != source {
                return Err(refuse(
                    FileErrorKind::BadInput,
                    "a folder cannot move into itself",
                    None,
                ));
            }
            fs::rename(&source, &target)
                .map_err(|err| io_error(&format!("could not rename {from}"), &err))?;
            Ok(FileChange {
                op: "rename",
                path: from,
                to: Some(to),
                folder: meta.is_dir(),
            })
        }
        FileOp::Delete { path, permanent } => {
            let path = relative(path)?;
            let target = confined_parent(root, &path)?;
            let meta = fs::symlink_metadata(&target).map_err(|_| {
                refuse(
                    FileErrorKind::NotFound,
                    format!("no such file or folder: {path}"),
                    None,
                )
            })?;
            if *permanent {
                let removed = if meta.is_dir() {
                    fs::remove_dir_all(&target)
                } else {
                    fs::remove_file(&target)
                };
                removed.map_err(|err| io_error(&format!("could not delete {path}"), &err))?;
            } else {
                trash(&target).map_err(|err| trash_refusal(&path, &err))?;
            }
            Ok(FileChange {
                op: "delete",
                path,
                to: None,
                folder: meta.is_dir(),
            })
        }
    }
}

fn trash_refusal(path: &str, err: &std::io::Error) -> FileError {
    let bin = trash_name();
    if err.kind() == ErrorKind::Unsupported {
        return refuse(
            FileErrorKind::NoTrash,
            format!("{TRASH_UNAVAILABLE} {path}: {err}"),
            Some(&format!(
                "ask again with permanent: true to delete it for good (it will not be in the {bin})"
            )),
        );
    }
    io_error(&format!("could not move {path} to the {bin}"), err)
}

fn same_entry(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
