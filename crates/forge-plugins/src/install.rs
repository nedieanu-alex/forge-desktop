use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};

use forge_core::ipc_plugins::PluginId;
use forge_paths::{PLUGIN_DATA, PLUGIN_STAGING, PLUGIN_VERSION_PREFIX, PluginDirs};
use forge_plugin_api::sign::sha256_hex;
use forge_plugin_api::{
    MANIFEST_FILE, MAX_MANIFEST_BYTES, Manifest, ManifestError, SEAM, check_files, is_plugin_name,
    parse_manifest, validate,
};
use ring::rand::SecureRandom;

use crate::PluginError;

pub const MAX_FILES: usize = 4_000;
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct InstallRules {
    pub max_files: usize,
    pub max_bytes: u64,
}

impl Default for InstallRules {
    fn default() -> Self {
        InstallRules {
            max_files: MAX_FILES,
            max_bytes: MAX_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Checked {
    pub manifest: Manifest,
    pub raw: Vec<u8>,
    pub sha256: String,
    pub files: Vec<(String, String)>,
}

fn install_err(message: impl Into<String>) -> PluginError {
    PluginError::Install(message.into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn rand6() -> Result<String, PluginError> {
    let mut buf = [0u8; 3];
    ring::rand::SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| install_err("the system random source failed"))?;
    Ok(hex(&buf))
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

pub fn safe_relative(rel: &str) -> Option<PathBuf> {
    let path = Path::new(rel);
    let normal = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    (normal && !rel.is_empty()).then(|| path.to_path_buf())
}

fn has_control(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().chars().any(char::is_control)
}

struct Count {
    files: usize,
    bytes: u64,
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    rel: &Path,
    rules: &InstallRules,
    count: &mut Count,
) -> Result<(), PluginError> {
    std::fs::create_dir_all(dst)?;
    let mut entries = std::fs::read_dir(src)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        if has_control(&name) {
            return Err(install_err(format!(
                "`{}` has a control character in its name; rename it",
                rel.join(&name).display().to_string().escape_debug()
            )));
        }
        let rel = rel.join(&name);
        let meta = std::fs::symlink_metadata(entry.path())?;
        if is_link(&meta) {
            return Err(install_err(format!(
                "`{}` is a link; a plugin folder may not contain links",
                rel.display()
            )));
        }
        if meta.is_dir() {
            copy_tree(&entry.path(), &dst.join(&name), &rel, rules, count)?;
            continue;
        }
        count.files += 1;
        count.bytes += meta.len();
        if count.files > rules.max_files {
            return Err(install_err(format!(
                "the folder has more than {} files",
                rules.max_files
            )));
        }
        if count.bytes > rules.max_bytes {
            return Err(install_err(format!(
                "the folder is larger than {} bytes",
                rules.max_bytes
            )));
        }
        std::fs::copy(entry.path(), dst.join(&name))?;
    }
    Ok(())
}

pub fn stage(src: &Path, staging: &Path, rules: &InstallRules) -> Result<PathBuf, PluginError> {
    let meta = std::fs::symlink_metadata(src)
        .map_err(|err| install_err(format!("cannot read {}: {err}", src.display())))?;
    if is_link(&meta) || !meta.is_dir() {
        return Err(install_err(format!(
            "{} is not a plain folder",
            src.display()
        )));
    }
    let staged = staging.join(rand6()?);
    let mut count = Count { files: 0, bytes: 0 };
    match copy_tree(src, &staged, Path::new(""), rules, &mut count) {
        Ok(()) => Ok(staged),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&staged);
            Err(err)
        }
    }
}

fn hash_tree(root: &Path, rel: &str, files: &mut Vec<(String, String)>) -> Result<(), PluginError> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err(install_err("a file name in the folder is not valid text"));
        };
        if name == ".git" || (rel.is_empty() && name == MANIFEST_FILE) {
            continue;
        }
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let meta = std::fs::symlink_metadata(entry.path())?;
        if is_link(&meta) {
            return Err(install_err(format!(
                "`{path}` is a link; a plugin folder may not contain links"
            )));
        }
        if meta.is_dir() {
            hash_tree(root, &path, files)?;
        } else {
            files.push((path, sha256_hex(&std::fs::read(entry.path())?)));
        }
    }
    Ok(())
}

pub fn content_files(root: &Path) -> Result<Vec<(String, String)>, PluginError> {
    let mut files = Vec::new();
    hash_tree(root, "", &mut files)?;
    files.sort();
    Ok(files)
}

pub fn print(staged: &Path) -> Result<String, PluginError> {
    let raw = std::fs::read(staged.join(MANIFEST_FILE))
        .map_err(|err| install_err(format!("the folder has no readable {MANIFEST_FILE}: {err}")))?;
    let mut text = sha256_hex(&raw);
    for (path, hash) in content_files(staged)? {
        text.push('\n');
        text.push_str(&path);
        text.push(' ');
        text.push_str(&hash);
    }
    Ok(sha256_hex(text.as_bytes()))
}

pub fn expect_print(staged: &Path, expect: Option<&str>) -> Result<(), PluginError> {
    match expect {
        Some(expect) if print(staged)? != expect => Err(install_err(
            "the plugin folder changed after the user's card was shown, so nothing was installed; ask again so the card shows what is there now",
        )),
        _ => Ok(()),
    }
}

pub fn program(root: &Path, manifest: &Manifest) -> Result<(PathBuf, Vec<String>), PluginError> {
    let target = forge_plugin_api::target_triple()
        .and_then(|triple| manifest.run.targets.get(triple).map(|decl| (triple, decl)));
    let Some((triple, decl)) = target else {
        return Err(PluginError::Unavailable(format!(
            "plugin {} has no program for this PC",
            manifest.name
        )));
    };
    let rel = safe_relative(&decl.exec).ok_or_else(|| {
        install_err(format!(
            "`run.targets.{triple}.exec`: must be a relative path inside the folder"
        ))
    })?;
    let path = root.join(rel);
    let meta = std::fs::symlink_metadata(&path).map_err(|_| {
        install_err(format!(
            "`run.targets.{triple}.exec`: {} is missing",
            decl.exec
        ))
    })?;
    if is_link(&meta) || !meta.is_file() {
        return Err(install_err(format!(
            "`run.targets.{triple}.exec`: {} is not a plain file",
            decl.exec
        )));
    }
    Ok((path, decl.args.clone()))
}

pub fn check(staged: &Path) -> Result<Checked, PluginError> {
    let file = staged.join(MANIFEST_FILE);
    let size = std::fs::metadata(&file)
        .map_err(|_| install_err(format!("the folder has no {MANIFEST_FILE}")))?
        .len();
    if size > MAX_MANIFEST_BYTES as u64 {
        return Err(ManifestError::TooLarge {
            max: MAX_MANIFEST_BYTES,
        }
        .into());
    }
    let raw = std::fs::read(&file)?;
    let (manifest, _) = parse_manifest(&raw)?;
    let target = forge_plugin_api::target_triple();
    validate(&manifest, SEAM, target)?;
    PluginId::check(&manifest.name).map_err(|err| install_err(format!("`name`: {err}")))?;
    check_files(&manifest, staged, target)?;
    Ok(Checked {
        sha256: sha256_hex(&raw),
        files: content_files(staged)?,
        manifest,
        raw,
    })
}

#[cfg(unix)]
fn mark_executable(path: &Path) -> Result<(), PluginError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn mark_executable(path: &Path) -> Result<(), PluginError> {
    let _ = path;
    Ok(())
}

pub fn commit(staged: &Path, version_dir: &Path, manifest: &Manifest) -> Result<(), PluginError> {
    if let Some(parent) = version_dir.parent() {
        std::fs::create_dir_all(parent)?;
        std::fs::create_dir_all(parent.join(PLUGIN_DATA))?;
    }
    std::fs::rename(staged, version_dir)?;
    for decl in manifest.run.targets.values() {
        if let Some(rel) = safe_relative(&decl.exec) {
            let path = version_dir.join(rel);
            if path.is_file() {
                mark_executable(&path)?;
            }
        }
    }
    Ok(())
}

fn remove_dir(path: &Path, left: &mut Vec<String>) {
    match std::fs::remove_dir_all(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => left.push(format!("{}: {err}", path.display())),
    }
}

fn children(dir: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    Some((name, entry.path()))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn remove_files(dirs: &PluginDirs, id: &str, keep_data: bool) -> Vec<String> {
    let mut left = Vec::new();
    let plugin_dir = match dirs.plugin(id) {
        Ok(dir) => dir,
        Err(err) => return vec![err.to_string()],
    };
    for (name, path) in children(&plugin_dir) {
        if name.starts_with(PLUGIN_VERSION_PREFIX) || (name == PLUGIN_DATA && !keep_data) {
            remove_dir(&path, &mut left);
        }
    }
    if children(&plugin_dir).is_empty() {
        let _ = std::fs::remove_dir(&plugin_dir);
    }
    left
}

pub const ROOT_MARKER: &str = ".forge-plugins";

pub fn is_claimed(root: &Path) -> bool {
    root.join(ROOT_MARKER).is_file()
}

pub fn claim_root(root: &Path, known: &BTreeSet<String>) -> Result<(), PluginError> {
    if is_claimed(root) {
        return Ok(());
    }
    let foreign = children(root)
        .into_iter()
        .any(|(name, _)| name != PLUGIN_STAGING && !known.contains(&name));
    if foreign {
        return Err(install_err(format!(
            "{} already holds other files; choose an empty folder for plugins in Settings › Plugins",
            root.display()
        )));
    }
    std::fs::create_dir_all(root)?;
    std::fs::write(root.join(ROOT_MARKER), b"")?;
    Ok(())
}

fn is_plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
}

#[derive(Debug, Clone, Copy)]
pub struct Owned<'a> {
    pub known: &'a BTreeMap<String, String>,
    pub recorded: &'a BTreeSet<String>,
    pub kept_data: &'a BTreeSet<String>,
}

pub fn reconcile(dirs: &PluginDirs, owned: Owned<'_>) -> Vec<String> {
    let mut removed = Vec::new();
    let mut left = Vec::new();
    if !is_claimed(dirs.root()) {
        return removed;
    }
    let staging = dirs.staging();
    if staging.exists() {
        remove_dir(&staging, &mut left);
        removed.push(staging.display().to_string());
    }
    for (id, plugin_dir) in children(dirs.root()) {
        if !is_plugin_name(&id) || !is_plain_dir(&plugin_dir) {
            continue;
        }
        let current = owned.known.get(&id);
        let removed_plugin =
            current.is_none() && (owned.recorded.contains(&id) || owned.kept_data.contains(&id));
        if current.is_none() && !removed_plugin {
            continue;
        }
        for (name, path) in children(&plugin_dir) {
            let old_version = name.starts_with(PLUGIN_VERSION_PREFIX) && current != Some(&name);
            let orphan_data =
                removed_plugin && name == PLUGIN_DATA && !owned.kept_data.contains(&id);
            if old_version || orphan_data {
                remove_dir(&path, &mut left);
                removed.push(path.display().to_string());
            }
        }
        if removed_plugin && children(&plugin_dir).is_empty() {
            let _ = std::fs::remove_dir(&plugin_dir);
        }
    }
    removed.retain(|path| !left.iter().any(|failed| failed.starts_with(path)));
    removed
}

pub fn has_versions(plugin_dir: &Path) -> bool {
    children(plugin_dir)
        .iter()
        .any(|(name, _)| name.starts_with(PLUGIN_VERSION_PREFIX))
}

pub fn dir_size(path: &Path) -> u64 {
    children(path)
        .into_iter()
        .map(|(_, child)| match std::fs::symlink_metadata(&child) {
            Ok(meta) if meta.is_dir() && !is_link(&meta) => dir_size(&child),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}
