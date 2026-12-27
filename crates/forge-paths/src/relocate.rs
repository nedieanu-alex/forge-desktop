use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::install_map::InstallMap;
use crate::resolve::{resolved, write_pointer_record};
use crate::{DataDir, PathsError};

pub const MOVED_TO_FILE: &str = "MOVED-TO.txt";
pub const MOVED_FROM_FILE: &str = "MOVED-FROM.txt";
pub const MOVE_FAILED_FILE: &str = "MOVE-FAILED.txt";
pub const SPACE_MARGIN_BYTES: u64 = 256 * 1024 * 1024;
const PROBE_FILE: &str = ".forge-move-probe";

#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error("{0} is not a full folder path; choose the folder with the picker")]
    NotAbsolute(PathBuf),
    #[error("{0} does not exist or is not a folder; choose an existing empty folder")]
    Missing(PathBuf),
    #[error("{0} is the data folder or inside it; choose a folder outside the data folder")]
    InsideCurrent(PathBuf),
    #[error("{0} contains the data folder; choose a folder that is not above it")]
    ContainsCurrent(PathBuf),
    #[error("{0} is not empty; choose an empty folder or make a new one")]
    NotEmpty(PathBuf),
    #[error("Forge cannot write to {path} ({source}); choose a folder you can write to")]
    NotWritable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "{path} has {free} bytes free but the data needs {need} bytes plus a margin; free some space or choose another drive"
    )]
    NoSpace { path: PathBuf, free: u64, need: u64 },
    #[error("the data folder holds a link at {0}; remove the link or move the folder by hand")]
    Link(PathBuf),
    #[error("reading {path} failed ({source}); close what uses it and try again")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "copying {path} failed ({source}); nothing was changed, check the new folder's drive and try again"
    )]
    Copy {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "the copy of {0} does not match the original; nothing was changed, try again or choose another drive"
    )]
    Mismatch(PathBuf),
    #[error("the copy has missing or extra files ({0}); nothing was changed, try again")]
    FileSet(String),
    #[error("the daemon did not stop ({0}); nothing was changed, close Forge and try again")]
    Stop(String),
    #[error("the copy's saved paths could not be updated ({0}); nothing was changed, try again")]
    Rebase(String),
    #[error(
        "cannot save where the data is ({0}); nothing was changed, check that Forge's own folder is writable"
    )]
    Pointer(#[source] PathsError),
    #[error(transparent)]
    Paths(#[from] PathsError),
}

pub trait MoveHost {
    fn stop_daemon(&mut self) -> Result<(), String>;
    fn rebase_store(&mut self, old: &Path, new: &DataDir) -> Result<(), String> {
        let _ = (old, new);
        Ok(())
    }
    fn start_daemon(&mut self);
    fn relaunch(&mut self);
}

pub struct MovePlan<'a> {
    pub from: &'a DataDir,
    pub to: &'a Path,
    pub exe_dir: &'a Path,
    pub when: &'a str,
}

pub type CopyFn<'a> = &'a mut dyn FnMut(&Path, &Path) -> io::Result<u64>;

fn skipped() -> [PathBuf; 2] {
    [
        Path::new("ipc").join("daemon.lock"),
        PathBuf::from(MOVE_FAILED_FILE),
    ]
}

fn key(path: &Path) -> String {
    let text = resolved(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        let text = text.replace('/', "\\");
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned();
        text.trim_end_matches('\\').to_lowercase()
    } else {
        text.trim_end_matches('/').to_owned()
    }
}

fn under(child: &Path, parent: &Path) -> bool {
    let (child, parent) = (key(child), key(parent));
    let sep = if cfg!(windows) { '\\' } else { '/' };
    child == parent || child.starts_with(&format!("{parent}{sep}"))
}

fn walk(root: &Path, rel: &Path, out: &mut Vec<(PathBuf, bool)>) -> Result<(), MoveError> {
    let dir = root.join(rel);
    let entries = std::fs::read_dir(&dir).map_err(|source| MoveError::Read {
        path: dir.clone(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| MoveError::Read {
            path: dir.clone(),
            source,
        })?;
        let kind = entry.file_type().map_err(|source| MoveError::Read {
            path: entry.path(),
            source,
        })?;
        let rel = rel.join(entry.file_name());
        if skipped().contains(&rel) {
            continue;
        }
        if kind.is_symlink() {
            return Err(MoveError::Link(entry.path()));
        }
        if kind.is_dir() {
            out.push((rel.clone(), true));
            walk(root, &rel, out)?;
        } else if kind.is_file() {
            out.push((rel, false));
        }
    }
    Ok(())
}

fn entries(root: &Path) -> Result<Vec<(PathBuf, bool)>, MoveError> {
    let mut out = Vec::new();
    walk(root, Path::new(""), &mut out)?;
    Ok(out)
}

pub fn data_bytes(root: &Path) -> Result<u64, MoveError> {
    let mut total = 0;
    for (rel, dir) in entries(root)? {
        if dir {
            continue;
        }
        let path = root.join(&rel);
        let meta = std::fs::metadata(&path).map_err(|source| MoveError::Read { path, source })?;
        total += meta.len();
    }
    Ok(total)
}

pub fn check_destination(
    current: &Path,
    dest: &Path,
    need: u64,
    free: &dyn Fn(&Path) -> io::Result<u64>,
) -> Result<(), MoveError> {
    if !dest.is_absolute() {
        return Err(MoveError::NotAbsolute(dest.to_path_buf()));
    }
    if under(dest, current) {
        return Err(MoveError::InsideCurrent(dest.to_path_buf()));
    }
    if under(current, dest) {
        return Err(MoveError::ContainsCurrent(dest.to_path_buf()));
    }
    if !dest.is_dir() {
        return Err(MoveError::Missing(dest.to_path_buf()));
    }
    let mut listing = std::fs::read_dir(dest).map_err(|source| MoveError::NotWritable {
        path: dest.to_path_buf(),
        source,
    })?;
    if listing.next().is_some() {
        return Err(MoveError::NotEmpty(dest.to_path_buf()));
    }
    let probe = dest.join(PROBE_FILE);
    std::fs::write(&probe, b"forge").map_err(|source| MoveError::NotWritable {
        path: dest.to_path_buf(),
        source,
    })?;
    std::fs::remove_file(&probe).map_err(|source| MoveError::NotWritable {
        path: dest.to_path_buf(),
        source,
    })?;
    let available = free(dest).map_err(|source| MoveError::NotWritable {
        path: dest.to_path_buf(),
        source,
    })?;
    if available < need.saturating_add(SPACE_MARGIN_BYTES) {
        return Err(MoveError::NoSpace {
            path: dest.to_path_buf(),
            free: available,
            need,
        });
    }
    Ok(())
}

pub fn check_destination_now(current: &Path, dest: &Path) -> Result<(), MoveError> {
    let need = data_bytes(current)?;
    check_destination(current, dest, need, &crate::os::available_space)
}

pub fn check_pointer_writable(exe_dir: &Path) -> Result<(), MoveError> {
    let dir = crate::resolve::pointer_dir(exe_dir);
    let probe = dir.join(PROBE_FILE);
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&probe, b"forge"))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|source| {
            MoveError::Pointer(PathsError::Pointer {
                path: dir.clone(),
                source,
            })
        })
}

pub fn copy_tree(src: &Path, dst: &Path, copy: CopyFn<'_>) -> Result<(), MoveError> {
    for (rel, dir) in entries(src)? {
        let to = dst.join(&rel);
        if dir {
            std::fs::create_dir_all(&to).map_err(|source| MoveError::Copy { path: rel, source })?;
        } else {
            copy(&src.join(&rel), &to).map_err(|source| MoveError::Copy { path: rel, source })?;
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<(u64, Vec<u8>), MoveError> {
    let fail = |source| MoveError::Read {
        path: path.to_path_buf(),
        source,
    };
    let mut file = std::fs::File::open(path).map_err(fail)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(fail)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok((size, hasher.finalize().to_vec()))
}

type Manifest = BTreeMap<PathBuf, Option<(u64, Vec<u8>)>>;

fn manifest(root: &Path) -> Result<Manifest, MoveError> {
    let mut out = BTreeMap::new();
    for (rel, dir) in entries(root)? {
        let sum = if dir {
            None
        } else {
            Some(hash_file(&root.join(&rel))?)
        };
        out.insert(rel, sum);
    }
    Ok(out)
}

pub fn verify_tree(src: &Path, dst: &Path) -> Result<(), MoveError> {
    let (want, got) = (manifest(src)?, manifest(dst)?);
    let odd: Vec<String> = want
        .keys()
        .filter(|rel| !got.contains_key(*rel))
        .chain(got.keys().filter(|rel| !want.contains_key(*rel)))
        .map(|rel| rel.display().to_string())
        .collect();
    if !odd.is_empty() {
        return Err(MoveError::FileSet(odd.join(", ")));
    }
    for (rel, sum) in &want {
        if got.get(rel) != Some(sum) {
            return Err(MoveError::Mismatch(rel.clone()));
        }
    }
    Ok(())
}

pub fn clear_folder(dir: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn comp_key(part: Component<'_>) -> String {
    let text = part.as_os_str().to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_owned()
    }
}

pub fn rebase_path(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for want in old.components() {
        if comp_key(rest.next()?) != comp_key(want) {
            return None;
        }
    }
    Some(new.join(rest.as_path()))
}

fn copy_verify_switch(
    plan: &MovePlan<'_>,
    host: &mut dyn MoveHost,
    copy: CopyFn<'_>,
) -> Result<DataDir, MoveError> {
    let from = plan.from.root();
    copy_tree(from, plan.to, copy)?;
    verify_tree(from, plan.to)?;
    let note = plan.to.join(MOVED_FROM_FILE);
    std::fs::write(&note, format!("{}\n", from.display())).map_err(|source| MoveError::Copy {
        path: PathBuf::from(MOVED_FROM_FILE),
        source,
    })?;
    let to = DataDir::from_flag(plan.to)?;
    let mut installs = InstallMap::open(&to)?;
    installs.rebase(from, to.root())?;
    host.rebase_store(from, &to).map_err(MoveError::Rebase)?;
    write_pointer_record(plan.exe_dir, &to, true).map_err(MoveError::Pointer)?;
    Ok(to)
}

pub fn moved_to_text(to: &Path, when: &str) -> String {
    format!(
        "Forge's data moved to {} on {when}.\nForge no longer uses this folder and never deletes it. You can delete it when you are sure.\n",
        to.display()
    )
}

pub fn run_move(
    plan: &MovePlan<'_>,
    host: &mut dyn MoveHost,
    copy: CopyFn<'_>,
) -> Result<DataDir, MoveError> {
    let from = plan.from.root();
    let failed = from.join(MOVE_FAILED_FILE);
    let _ = std::fs::remove_file(&failed);
    let checked = check_pointer_writable(plan.exe_dir)
        .and_then(|()| check_destination_now(from, plan.to))
        .and_then(|()| host.stop_daemon().map_err(MoveError::Stop));
    let result = checked.and_then(|()| {
        copy_verify_switch(plan, host, copy).inspect_err(|_| {
            let _ = clear_folder(plan.to);
        })
    });
    match &result {
        Ok(to) => {
            let _ = std::fs::write(
                from.join(MOVED_TO_FILE),
                moved_to_text(to.root(), plan.when),
            );
        }
        Err(err) => {
            let _ = std::fs::write(
                &failed,
                format!(
                    "Moving the data folder to {} failed on {}: {err}\n",
                    plan.to.display(),
                    plan.when
                ),
            );
        }
    }
    host.start_daemon();
    host.relaunch();
    result
}

pub fn read_moved_from(data: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(data.join(MOVED_FROM_FILE)).ok()?;
    let path = PathBuf::from(text.lines().next()?.trim());
    (path.is_absolute() && path.is_dir()).then_some(path)
}

pub fn read_move_failure(data: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data.join(MOVE_FAILED_FILE)).ok()?;
    let line = text.lines().next()?.trim().to_owned();
    (!line.is_empty()).then_some(line)
}
