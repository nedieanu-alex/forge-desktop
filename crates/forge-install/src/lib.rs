//! Generic pinned-archive installer. Construction and planning perform no network IO; only an
//! explicit install call opens the pinned URL. Downloads, staging and extraction all stay
//! below the user-chosen destination.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use forge_paths::DataDir;
use forge_paths::install_map::{InstallMap, InstallRecord, InstalledBy, NewInstall};
use forge_paths::os::available_space;
use forge_paths::resolve::reaches_system_drive;
use futures_util::StreamExt;
use ring::digest;
use thiserror::Error;

mod pack;

pub use pack::{FileState, Pack, PackFile, download_pack, pack_preflight, pack_state, remove_pack};

const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAR_FILE_BYTES: u64 = 512 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InstallError {
    #[error("{0}")]
    Refused(String),
    #[error("install backend: {0}")]
    Backend(String),
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
}

impl InstallError {
    fn io(path: impl Into<PathBuf>, source: &std::io::Error) -> Self {
        InstallError::Io {
            path: path.into(),
            message: source.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedArchive {
    pub name: String,
    pub version: String,
    pub file: String,
    pub size: u64,
    /// Lowercase hex SHA-256. `None` always refuses installation.
    pub sha256: Option<String>,
    /// Maximum accepted uncompressed payload size.
    pub unpacked_max: u64,
    pub kind: ArchiveKind,
    /// Expected executable path relative to the extraction root.
    pub binary_rel: PathBuf,
}

impl PinnedArchive {
    pub fn is_installable(&self) -> bool {
        self.sha256
            .as_deref()
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    }
}

/// Download source. HTTPS is required except loopback HTTP for local fake release servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallSource {
    base_url: String,
}

impl InstallSource {
    /// A custom source for a reviewed release or a loopback test server. No network call is made.
    pub fn new(base_url: impl Into<String>) -> Result<Self, InstallError> {
        let base_url = base_url.into();
        let parsed = reqwest::Url::parse(&base_url)
            .map_err(|err| InstallError::Refused(format!("invalid install source URL: {err}")))?;
        let loopback = parsed
            .host_str()
            .is_some_and(|host| host == "localhost" || host == "127.0.0.1" || host == "::1");
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
            return Err(InstallError::Refused(
                "install source must be HTTPS, or loopback HTTP in tests".into(),
            ));
        }
        Ok(InstallSource {
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Full URL of one pinned file. Pure string joining; no network IO.
    pub fn url(&self, file: &str) -> String {
        format!("{}/{file}", self.base_url)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveInstallPlan {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub dest: PathBuf,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub dest: PathBuf,
    /// Version shown to the user. It must equal the pin.
    pub version: String,
    pub c_confirmed: bool,
    pub installed_by: InstalledBy,
}

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub plan: ArchiveInstallPlan,
    pub install_dir: PathBuf,
    pub binary: PathBuf,
    pub record: InstallRecord,
    /// Whether a recorded install was already there and was replaced by verified files.
    pub reused_existing: bool,
}

#[derive(Debug, Clone)]
struct PinSpec {
    file: String,
    size: u64,
    sha256: String,
}

/// Build the user-visible install plan. Pure: no network or disk IO.
pub fn install_plan(
    source: &InstallSource,
    archive: &PinnedArchive,
    dest: impl Into<PathBuf>,
) -> Result<ArchiveInstallPlan, InstallError> {
    let dest = dest.into();
    validate_dest(&dest, true)?;
    Ok(ArchiveInstallPlan {
        version: archive.version.clone(),
        url: source.url(&archive.file),
        size: archive.size,
        dest,
        sha256: archive.sha256.clone(),
    })
}

/// Binary validation hook. It runs before the staged folder is renamed into place.
pub type ValidateBinary<'a> = dyn Fn(&Path) -> Result<(), InstallError> + Send + Sync + 'a;

pub fn check_target(
    data: &DataDir,
    name: &str,
    version: &str,
    dest: &Path,
) -> Result<bool, InstallError> {
    let folder = dest.join(format!("{name}-{version}"));
    let meta = match std::fs::symlink_metadata(&folder) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(InstallError::io(&folder, &err)),
    };
    if meta.is_dir() && recorded_path(data, name, version, &folder)?.is_some() {
        return Ok(true);
    }
    Err(InstallError::Refused(format!(
        "{} already exists and was not installed by Forge; choose an empty folder or remove it",
        folder.display()
    )))
}

fn recorded_path(
    data: &DataDir,
    name: &str,
    version: &str,
    folder: &Path,
) -> Result<Option<PathBuf>, InstallError> {
    Ok(InstallMap::open(data)
        .map_err(paths_error)?
        .list()
        .iter()
        .find(|entry| {
            entry.name == name
                && entry.version.as_deref() == Some(version)
                && same_folder(&entry.path, folder)
        })
        .map(|entry| entry.path.clone()))
}

#[cfg(unix)]
fn same_folder(recorded: &Path, folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let identity = |path: &Path| std::fs::metadata(path).map(|meta| (meta.dev(), meta.ino()));
    matches!((identity(recorded), identity(folder)), (Ok(a), Ok(b)) if a == b)
}

#[cfg(not(unix))]
fn same_folder(recorded: &Path, folder: &Path) -> bool {
    let canonical =
        |path: &Path| std::fs::canonicalize(path).map(|real| real.to_string_lossy().to_lowercase());
    matches!((canonical(recorded), canonical(folder)), (Ok(a), Ok(b)) if a == b)
}

/// Install a pinned archive. The network is touched only inside this call, after validation.
pub async fn install_archive(
    data: &DataDir,
    source: &InstallSource,
    archive: &PinnedArchive,
    options: InstallOptions,
    validate: Option<&ValidateBinary<'_>>,
) -> Result<InstallOutcome, InstallError> {
    let hash = archive.sha256.clone().ok_or_else(|| {
        InstallError::Refused(format!(
            "{} checksums are not pinned yet — ask the user to approve a one-time download to pin them",
            archive.name
        ))
    })?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(InstallError::Refused(
            "pinned archive SHA-256 is not 64 hex characters".into(),
        ));
    }
    if options.version != archive.version {
        return Err(InstallError::Refused(format!(
            "install version {} does not match the pinned version {}",
            options.version, archive.version
        )));
    }
    if archive.size > MAX_ARCHIVE_BYTES || archive.unpacked_max > MAX_ARCHIVE_BYTES * 4 {
        return Err(InstallError::Refused(
            "pinned archive is unreasonably large".into(),
        ));
    }
    validate_dest(&options.dest, options.c_confirmed)?;
    let reinstall = check_target(data, &archive.name, &archive.version, &options.dest)?;
    std::fs::create_dir_all(&options.dest).map_err(|err| InstallError::io(&options.dest, &err))?;

    let folder = format!("{}-{}", archive.name, archive.version);
    let mut final_dir = options.dest.join(&folder);
    if reinstall
        && let Some(recorded) = recorded_path(data, &archive.name, &archive.version, &final_dir)?
    {
        final_dir = recorded;
    }
    let staging_dir = options.dest.join(format!("{folder}.staging"));
    let download_dir = options.dest.join(".download");
    let part_path = download_dir.join(format!("{}.part", archive.file));
    let pin = PinSpec {
        file: archive.file.clone(),
        size: archive.size,
        sha256: hash,
    };
    let plan = ArchiveInstallPlan {
        version: archive.version.clone(),
        url: source.url(&archive.file),
        size: archive.size,
        dest: options.dest.clone(),
        sha256: archive.sha256.clone(),
    };
    let validate_binary = |binary: &Path| -> Result<(), InstallError> {
        match validate {
            Some(hook) => hook(binary),
            None if binary.is_file() => Ok(()),
            None => Err(InstallError::Backend(format!(
                "{} binary was not found in the archive",
                archive.name
            ))),
        }
    };

    let needed = archive.size.saturating_add(archive.unpacked_max);
    let available = available_space(&options.dest).map_err(|err| {
        InstallError::Refused(format!(
            "could not check free space below {}: {err}",
            options.dest.display()
        ))
    })?;
    if available < needed {
        return Err(InstallError::Refused(format!(
            "not enough free space below {}: need {needed} bytes, have {available} bytes",
            options.dest.display()
        )));
    }

    remove_if_exists(&part_path)?;
    remove_if_exists(&staging_dir)?;
    std::fs::create_dir_all(&download_dir).map_err(|err| InstallError::io(&download_dir, &err))?;

    let downloaded = download_archive(source, &pin, &part_path, IDLE_TIMEOUT).await;
    if let Err(err) = downloaded {
        let _ = remove_if_exists(&part_path);
        return Err(err);
    }
    let extracted = extract_archive(&part_path, archive, &staging_dir)
        .and_then(|()| {
            locate_binary(&staging_dir, archive).ok_or_else(|| {
                InstallError::Backend(format!(
                    "{} binary was not found in the archive",
                    archive.name
                ))
            })
        })
        .and_then(|binary| {
            validate_binary(&binary)?;
            let relative = binary.strip_prefix(&staging_dir).map_err(|_| {
                InstallError::Backend(format!(
                    "{} binary escaped its extraction folder",
                    archive.name
                ))
            })?;
            if reinstall {
                replace_folder(&staging_dir, &final_dir)?;
            } else {
                std::fs::rename(&staging_dir, &final_dir)
                    .map_err(|err| InstallError::io(&final_dir, &err))?;
            }
            Ok((final_dir.join(relative), final_dir.clone()))
        });
    let _ = remove_if_exists(&part_path);
    let (binary, install_dir) = match extracted {
        Ok(done) => done,
        Err(err) => {
            let _ = remove_if_exists(&staging_dir);
            return Err(err);
        }
    };
    let record = record_install(data, archive, &install_dir, &options.installed_by)?;
    Ok(InstallOutcome {
        plan,
        install_dir,
        binary,
        record,
        reused_existing: reinstall,
    })
}

fn replace_folder(fresh: &Path, target: &Path) -> Result<(), InstallError> {
    let old = target.with_file_name(format!(
        "{}.previous",
        target.file_name().unwrap_or_default().to_string_lossy()
    ));
    remove_if_exists(&old)?;
    std::fs::rename(target, &old).map_err(|err| {
        InstallError::Refused(format!(
            "{} could not be replaced ({err}); close what is using it and try again",
            target.display()
        ))
    })?;
    if let Err(err) = std::fs::rename(fresh, target) {
        let _ = std::fs::rename(&old, target);
        return Err(InstallError::io(target, &err));
    }
    let _ = remove_if_exists(&old);
    Ok(())
}

fn validate_dest(dest: &Path, c_confirmed: bool) -> Result<(), InstallError> {
    if !dest.is_absolute() {
        return Err(InstallError::Refused(
            "install destination must be absolute".into(),
        ));
    }
    if dest.parent().is_none()
        || dest
            .components()
            .all(|component| matches!(component, Component::Prefix(_) | Component::RootDir))
    {
        return Err(InstallError::Refused(
            "install destination must not be a drive root".into(),
        ));
    }
    if reaches_system_drive(dest) && !c_confirmed {
        return Err(InstallError::Refused(
            "install destination is on the system drive and was not explicitly confirmed".into(),
        ));
    }
    if dest.exists() && !dest.is_dir() {
        return Err(InstallError::Refused(
            "install destination exists but is not a folder".into(),
        ));
    }
    Ok(())
}

fn paths_error(err: forge_paths::PathsError) -> InstallError {
    InstallError::Refused(err.to_string())
}

fn record_install(
    data: &DataDir,
    archive: &PinnedArchive,
    install_dir: &Path,
    installed_by: &InstalledBy,
) -> Result<InstallRecord, InstallError> {
    let mut map = InstallMap::open(data).map_err(paths_error)?;
    map.record(NewInstall {
        name: archive.name.clone(),
        version: Some(archive.version.clone()),
        path: install_dir.to_path_buf(),
        installed_by: installed_by.clone(),
        project_root: None,
        user_chosen_location: true,
    })
    .cloned()
    .map_err(paths_error)
}

/// Remove the files of a recorded install, then its InstallMap entry.
pub fn uninstall(data: &DataDir, name: &str, path: &Path) -> Result<bool, InstallError> {
    let mut map = InstallMap::open(data).map_err(paths_error)?;
    map.remove(name, path).map_err(paths_error)
}

/// Move a recorded install to a user-chosen folder and update InstallMap. The target is the
/// new final install folder, not its parent.
pub fn move_install(
    data: &DataDir,
    name: &str,
    from: &Path,
    to: &Path,
    c_confirmed: bool,
) -> Result<InstallRecord, InstallError> {
    validate_dest(to, c_confirmed)?;
    let mut map = InstallMap::open(data).map_err(paths_error)?;
    let Some(old) = map
        .list()
        .iter()
        .find(|entry| entry.name == name && entry.path == from)
        .cloned()
    else {
        return Err(InstallError::Refused(
            "the old install is not recorded in InstallMap".into(),
        ));
    };
    if to.exists() {
        return Err(InstallError::Refused(
            "move destination already exists".into(),
        ));
    }
    std::fs::rename(from, to).map_err(|err| InstallError::io(to, &err))?;
    map.forget(name, from).map_err(paths_error)?;
    map.record(NewInstall {
        name: old.name,
        version: old.version,
        path: to.to_path_buf(),
        installed_by: old.installed_by,
        project_root: old.project_root,
        user_chosen_location: true,
    })
    .cloned()
    .map_err(paths_error)
}

fn locate_binary(root: &Path, archive: &PinnedArchive) -> Option<PathBuf> {
    let direct = root.join(&archive.binary_rel);
    if direct.is_file() {
        return Some(direct);
    }
    let wanted = archive.binary_rel.file_name()?;
    find_binary_at(root, wanted, 0)
}

fn find_binary_at(dir: &Path, wanted: &std::ffi::OsStr, depth: u32) -> Option<PathBuf> {
    if depth > 6 {
        return None;
    }
    let mut entries = std::fs::read_dir(dir).ok()?.flatten().collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in &entries {
        if entry.file_type().ok()?.is_file() && entry.file_name() == wanted {
            return Some(entry.path());
        }
    }
    for entry in &entries {
        if entry.file_type().ok()?.is_dir()
            && let Some(found) = find_binary_at(&entry.path(), wanted, depth + 1)
        {
            return Some(found);
        }
    }
    None
}
async fn download_archive(
    source: &InstallSource,
    pin: &PinSpec,
    part_path: &Path,
    idle: Duration,
) -> Result<(), InstallError> {
    if pin.size > MAX_ARCHIVE_BYTES {
        return Err(InstallError::Refused(
            "pinned archive is unreasonably large".into(),
        ));
    }
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(idle)
        .build()
        .map_err(|err| {
            InstallError::Backend(format!("HTTP client could not be constructed: {err}"))
        })?;
    let response = client
        .get(source.url(&pin.file))
        .send()
        .await
        .map_err(|err| InstallError::Backend(format!("download failed: {err}")))?
        .error_for_status()
        .map_err(|err| InstallError::Backend(format!("download failed: {err}")))?;
    let mut file =
        std::fs::File::create(part_path).map_err(|err| InstallError::io(part_path, &err))?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut size = 0_u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| InstallError::Backend(format!("download failed: {err}")))?;
        size = size.saturating_add(chunk.len() as u64);
        if size > MAX_ARCHIVE_BYTES {
            return Err(InstallError::Refused(
                "downloaded archive is too large".into(),
            ));
        }
        hash.update(&chunk);
        file.write_all(&chunk)
            .map_err(|err| InstallError::io(part_path, &err))?;
    }
    file.sync_all()
        .map_err(|err| InstallError::io(part_path, &err))?;
    drop(file);
    if size != pin.size {
        return Err(InstallError::Backend(format!(
            "downloaded size {size} does not match pinned size {}",
            pin.size
        )));
    }
    let digest = hex_lower(hash.finish().as_ref());
    if digest != pin.sha256 {
        return Err(InstallError::Backend(
            "downloaded archive SHA-256 does not match the reviewed pin".into(),
        ));
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

fn remove_if_exists(path: &Path) -> Result<(), InstallError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            std::fs::remove_dir_all(path).map_err(|err| InstallError::io(path, &err))
        }
        Ok(_) => std::fs::remove_file(path).map_err(|err| InstallError::io(path, &err)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(InstallError::io(path, &err)),
    }
}

fn extract_archive(
    archive_path: &Path,
    pin: &PinnedArchive,
    dest: &Path,
) -> Result<(), InstallError> {
    std::fs::create_dir_all(dest).map_err(|err| InstallError::io(dest, &err))?;
    match pin.kind {
        ArchiveKind::Zip => extract_zip(archive_path, dest, pin.unpacked_max),
        ArchiveKind::TarGz => extract_tar_gz(archive_path, dest, pin.unpacked_max),
    }
}

fn safe_relative(raw: &str) -> Result<PathBuf, InstallError> {
    if raw.is_empty() || raw.starts_with('/') || raw.starts_with('\\') || raw.contains('\0') {
        return Err(InstallError::Refused(
            "archive contains an unsafe path".into(),
        ));
    }
    let mut out = PathBuf::new();
    let mut saw_component = false;
    for component in raw.split(['/', '\\']) {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".."
            || component.contains(':')
            || component.chars().any(char::is_control)
            || is_device_name(component)
        {
            return Err(InstallError::Refused(
                "archive contains an unsafe path".into(),
            ));
        }
        saw_component = true;
        out.push(component);
    }
    if !saw_component {
        return Err(InstallError::Refused(
            "archive contains an empty path".into(),
        ));
    }
    Ok(out)
}

fn is_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes().get(3).is_some_and(|b| b.is_ascii_digit()))
}

fn write_extracted_file(
    dest: &Path,
    relative: &Path,
    bytes: &[u8],
    unix_mode: Option<u32>,
) -> Result<(), InstallError> {
    let path = dest.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| InstallError::io(parent, &err))?;
    }
    std::fs::write(&path, bytes).map_err(|err| InstallError::io(&path, &err))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = unix_mode.unwrap_or(0o644);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .map_err(|err| InstallError::io(&path, &err))?;
    }
    #[cfg(not(unix))]
    let _ = unix_mode;
    Ok(())
}

fn extract_zip(archive: &Path, dest: &Path, unpacked_max: u64) -> Result<(), InstallError> {
    let bytes = std::fs::read(archive).map_err(|err| InstallError::io(archive, &err))?;
    let mut unpacked_total = 0_u64;
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let eocd = find_zip_eocd(&bytes)?;
    if bytes.len() < eocd + 22 {
        return Err(InstallError::Backend("zip end record is truncated".into()));
    }
    let count = u16_le(&bytes, eocd + 10) as usize;
    let cd_size = u32_le(&bytes, eocd + 12) as usize;
    let cd_offset = u32_le(&bytes, eocd + 16) as usize;
    if count == 0
        || cd_offset
            .checked_add(cd_size)
            .is_none_or(|end| end > bytes.len())
    {
        return Err(InstallError::Backend(
            "zip central directory is invalid".into(),
        ));
    }
    let mut cursor = cd_offset;
    for _ in 0..count {
        if cursor.checked_add(46).is_none_or(|end| end > bytes.len())
            || u32_le(&bytes, cursor) != 0x0201_4b50
        {
            return Err(InstallError::Backend("zip central entry is invalid".into()));
        }
        let flags = u16_le(&bytes, cursor + 8);
        let method = u16_le(&bytes, cursor + 10);
        let compressed_size = u32_le(&bytes, cursor + 20) as usize;
        let uncompressed_size = u32_le(&bytes, cursor + 24) as usize;
        let name_len = u16_le(&bytes, cursor + 28) as usize;
        let extra_len = u16_le(&bytes, cursor + 30) as usize;
        let comment_len = u16_le(&bytes, cursor + 32) as usize;
        let external_attrs = u32_le(&bytes, cursor + 38);
        let local_offset = u32_le(&bytes, cursor + 42) as usize;
        let name_start = cursor + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| InstallError::Backend("zip file name is truncated".into()))?;
        if flags & 1 != 0 {
            return Err(InstallError::Refused(
                "encrypted zip entries are refused".into(),
            ));
        }
        let unix_mode = (external_attrs >> 16) & 0xffff;
        let is_symlink = unix_mode & 0xf000 == 0xa000;
        let raw_name = std::str::from_utf8(&bytes[name_start..name_end])
            .map_err(|_| InstallError::Refused("zip file name is not UTF-8".into()))?;
        let is_dir = raw_name.ends_with('/');
        let relative = safe_relative(raw_name)?;
        let local_end = local_offset
            .checked_add(30)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| InstallError::Backend("zip local header is truncated".into()))?;
        if u32_le(&bytes, local_offset) != 0x0403_4b50 {
            return Err(InstallError::Backend("zip local header is invalid".into()));
        }
        let local_name_len = u16_le(&bytes, local_offset + 26) as usize;
        let local_extra_len = u16_le(&bytes, local_offset + 28) as usize;
        let data_start = local_end
            .checked_add(local_name_len)
            .and_then(|pos| pos.checked_add(local_extra_len))
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| InstallError::Backend("zip local data is truncated".into()))?;
        let data_end = data_start
            .checked_add(compressed_size)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| InstallError::Backend("zip compressed data is truncated".into()))?;
        if !is_dir {
            if uncompressed_size as u64 > MAX_TAR_FILE_BYTES {
                return Err(InstallError::Refused("zip file is too large".into()));
            }
            let compressed = &bytes[data_start..data_end];
            let contents = match method {
                0 => compressed.to_vec(),
                8 => {
                    let mut out = Vec::with_capacity(uncompressed_size.min(1024 * 1024));
                    flate2::read::DeflateDecoder::new(compressed)
                        .take(MAX_TAR_FILE_BYTES + 1)
                        .read_to_end(&mut out)
                        .map_err(|err| {
                            InstallError::Backend(format!("zip deflate failed: {err}"))
                        })?;
                    out
                }
                _ => {
                    return Err(InstallError::Backend(format!(
                        "unsupported zip compression method {method}"
                    )));
                }
            };
            if contents.len() != uncompressed_size {
                return Err(InstallError::Backend(
                    "zip uncompressed size does not match its central directory".into(),
                ));
            }
            unpacked_total = unpacked_total.saturating_add(contents.len() as u64);
            if unpacked_total > unpacked_max {
                return Err(InstallError::Refused(
                    "archive unpacked size exceeds its pin".into(),
                ));
            }
            if is_symlink {
                let target = String::from_utf8(contents)
                    .map_err(|_| InstallError::Refused("zip symlink target is not UTF-8".into()))?;
                links.push((relative.clone(), target));
            } else {
                write_extracted_file(dest, &relative, &contents, Some(unix_mode))?;
            }
        } else {
            let dir = dest.join(relative);
            std::fs::create_dir_all(&dir).map_err(|err| InstallError::io(&dir, &err))?;
        }
        cursor = name_end
            .checked_add(extra_len)
            .and_then(|pos| pos.checked_add(comment_len))
            .ok_or_else(|| InstallError::Backend("zip central entry is truncated".into()))?;
    }
    for (relative, target) in links {
        create_in_tree_symlink(dest, &relative, &target)?;
    }
    Ok(())
}

fn create_in_tree_symlink(dest: &Path, relative: &Path, target: &str) -> Result<(), InstallError> {
    if target.is_empty()
        || target.starts_with('/')
        || target.starts_with('\\')
        || target.contains('\0')
        || target.contains(':')
    {
        return Err(InstallError::Refused(
            "archive symlink target is unsafe".into(),
        ));
    }
    let mut depth = relative.components().count().saturating_sub(1);
    let mut resolved = PathBuf::new();
    if let Some(parent) = relative.parent() {
        resolved.push(parent);
    }
    let mut saw_component = false;
    for component in target.split(['/', '\\']) {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            if depth == 0 {
                return Err(InstallError::Refused(
                    "archive symlink target escapes its extraction folder".into(),
                ));
            }
            depth -= 1;
            resolved.pop();
            continue;
        }
        if component.chars().any(char::is_control) || is_device_name(component) {
            return Err(InstallError::Refused(
                "archive symlink target is unsafe".into(),
            ));
        }
        depth = depth.saturating_add(1);
        saw_component = true;
        resolved.push(component);
    }
    if !saw_component {
        return Err(InstallError::Refused(
            "archive symlink target is empty".into(),
        ));
    }
    let link_path = dest.join(relative);
    let target_path = dest.join(&resolved);
    if !target_path.starts_with(dest) {
        return Err(InstallError::Refused(
            "archive symlink target escapes its extraction folder".into(),
        ));
    }
    if let Some(parent) = link_path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| InstallError::io(parent, &err))?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, &link_path)
            .map_err(|err| InstallError::io(&link_path, &err))?;
    }
    #[cfg(windows)]
    {
        let meta =
            std::fs::metadata(&target_path).map_err(|err| InstallError::io(&target_path, &err))?;
        if meta.is_dir() {
            std::os::windows::fs::symlink_dir(target, &link_path)
                .map_err(|err| InstallError::io(&link_path, &err))?;
        } else {
            std::os::windows::fs::symlink_file(target, &link_path)
                .map_err(|err| InstallError::io(&link_path, &err))?;
        }
    }
    Ok(())
}

fn find_zip_eocd(bytes: &[u8]) -> Result<usize, InstallError> {
    if bytes.len() < 22 {
        return Err(InstallError::Backend("zip file is too short".into()));
    }
    let first = bytes.len() - 22;
    let last = first.saturating_sub(65_535);
    for pos in (last..=first).rev() {
        if bytes[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06] {
            return Ok(pos);
        }
    }
    Err(InstallError::Backend("zip end record was not found".into()))
}

fn u16_le(bytes: &[u8], pos: usize) -> u16 {
    u16::from_le_bytes([bytes[pos], bytes[pos + 1]])
}

fn u32_le(bytes: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
}

fn extract_tar_gz(archive: &Path, dest: &Path, unpacked_max: u64) -> Result<(), InstallError> {
    let file = std::fs::File::open(archive).map_err(|err| InstallError::io(archive, &err))?;
    let mut tar = flate2::read::GzDecoder::new(file);
    let mut long_name: Option<String> = None;
    let mut unpacked_total = 0_u64;
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    loop {
        let mut header = [0_u8; 512];
        if tar.read_exact(&mut header).is_err() {
            return Err(InstallError::Backend("tar header is truncated".into()));
        }
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let typeflag = header[156];
        let size = parse_octal(&header[124..136])?;
        if size > MAX_TAR_FILE_BYTES {
            return Err(InstallError::Refused("tar file is too large".into()));
        }
        let mode = parse_octal(&header[100..108]).unwrap_or(0o644) as u32;
        let mut name = parse_tar_name(&header);
        let mut body = vec![0_u8; size as usize];
        tar.read_exact(&mut body)
            .map_err(|err| InstallError::Backend(format!("tar body is truncated: {err}")))?;
        let padding = (512 - (size as usize % 512)) % 512;
        if padding > 0 {
            let mut pad = vec![0_u8; padding];
            tar.read_exact(&mut pad)
                .map_err(|err| InstallError::Backend(format!("tar padding is truncated: {err}")))?;
        }
        if typeflag == b'L' {
            long_name = Some(
                String::from_utf8(body)
                    .map_err(|_| InstallError::Refused("tar long name is not UTF-8".into()))?
                    .trim_end_matches('\0')
                    .to_owned(),
            );
            continue;
        }
        if typeflag == b'x'
            && let Some(path) = parse_pax_path(&body)
        {
            long_name = Some(path);
            continue;
        }
        if let Some(long) = long_name.take() {
            name = long;
        }
        match typeflag {
            b'0' | 0 => {
                let relative = safe_relative(&name)?;
                unpacked_total = unpacked_total.saturating_add(body.len() as u64);
                if unpacked_total > unpacked_max {
                    return Err(InstallError::Refused(
                        "archive unpacked size exceeds its pin".into(),
                    ));
                }
                write_extracted_file(dest, &relative, &body, Some(mode))?;
            }
            b'5' => {
                let relative = safe_relative(&name)?;
                let dir = dest.join(relative);
                std::fs::create_dir_all(&dir).map_err(|err| InstallError::io(&dir, &err))?;
            }
            b'2' => {
                let relative = safe_relative(&name)?;
                let target = zero_terminated(&header[157..257]);
                links.push((relative, target));
            }
            b'1' => {
                return Err(InstallError::Refused("tar hard links are refused".into()));
            }
            _ => {}
        }
    }
    for (relative, target) in links {
        create_in_tree_symlink(dest, &relative, &target)?;
    }
    Ok(())
}

fn parse_octal(bytes: &[u8]) -> Result<u64, InstallError> {
    let text = bytes
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| char::from(*byte))
        .collect::<String>();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 8)
        .map_err(|_| InstallError::Backend("tar numeric field is invalid".into()))
}

fn parse_tar_name(header: &[u8; 512]) -> String {
    let name = zero_terminated(&header[0..100]);
    let prefix = zero_terminated(&header[345..500]);
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}/{name}")
    }
}

fn zero_terminated(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_pax_path(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    for record in text.split('\n') {
        if let Some((_, value)) = record.split_once(" path=") {
            return Some(value.trim_end_matches('\0').to_owned());
        }
        if let Some(value) = record.strip_prefix("path=") {
            return Some(value.trim_end_matches('\0').to_owned());
        }
    }
    None
}
