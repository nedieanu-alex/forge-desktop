//! On-demand CodeGraph installer. The generic pinned-download mechanics live in
//! `forge-install`; this module owns CodeGraph's pins, smoke test and InstallMap name.

use std::path::{Path, PathBuf};

use forge_core::index::{IndexError, InstallPlan};
use forge_install::{
    ArchiveKind, InstallError, PinnedArchive, install_archive,
    install_plan as archive_install_plan, move_install, uninstall,
};
use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;
use forge_paths::install_map::InstallRecord;

use crate::codegraph::smoke_version;
use crate::launch::is_node_layout;
use crate::pins::{CODEGRAPH_VERSION, TargetPin, current_pin};

const PRODUCTION_BASE_URL: &str =
    "https://github.com/colbymchenry/codegraph/releases/download/v1.6.7";
const UNPACKED_MAX: u64 = 512 * 1024 * 1024;

/// Download source. `production()` is the pinned GitHub release; tests inject a loopback server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallSource {
    base_url: String,
}

impl InstallSource {
    /// The pinned GitHub release source. No network call is made.
    pub fn production() -> Self {
        InstallSource {
            base_url: PRODUCTION_BASE_URL.into(),
        }
    }

    /// A custom source for tests. HTTPS is required except for
    /// loopback HTTP, which exists for local fake release servers.
    pub fn new(base_url: impl Into<String>) -> Result<Self, IndexError> {
        let source = forge_install::InstallSource::new(base_url).map_err(map_install_error)?;
        Ok(InstallSource {
            base_url: source.base_url().into(),
        })
    }

    fn inner(&self) -> Result<forge_install::InstallSource, IndexError> {
        forge_install::InstallSource::new(&self.base_url).map_err(map_install_error)
    }
}

pub type InstallOptions = forge_install::InstallOptions;

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub plan: InstallPlan,
    pub install_dir: PathBuf,
    pub binary: PathBuf,
    pub record: InstallRecord,
    pub reused_existing: bool,
}

fn entry_rel() -> &'static str {
    if cfg!(windows) {
        "bin/codegraph.cmd"
    } else {
        "codegraph"
    }
}

fn entry_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["codegraph.cmd", "codegraph.exe"]
    } else {
        &["codegraph"]
    }
}

fn archive_for(pin: &TargetPin, sha256: String, size: u64) -> PinnedArchive {
    PinnedArchive {
        name: "codegraph".into(),
        version: CODEGRAPH_VERSION.into(),
        file: pin.file.into(),
        size,
        sha256: Some(sha256),
        unpacked_max: UNPACKED_MAX,
        kind: if pin.file.ends_with(".zip") {
            ArchiveKind::Zip
        } else {
            ArchiveKind::TarGz
        },
        binary_rel: PathBuf::from(entry_rel()),
    }
}

fn map_install_error(err: InstallError) -> IndexError {
    match err {
        InstallError::Refused(message) => IndexError::Refused(message),
        InstallError::Backend(message) => IndexError::Backend(message),
        InstallError::Io { path, message } => IndexError::Io { path, message },
    }
}

/// Build the user-visible install plan for the current target. Pure: no network or disk IO.
pub fn install_plan(dest: impl Into<PathBuf>) -> Result<InstallPlan, IndexError> {
    install_plan_from(&InstallSource::production(), dest)
}

/// Build an install plan against an explicit source. Pure: no network or disk IO.
pub fn install_plan_from(
    source: &InstallSource,
    dest: impl Into<PathBuf>,
) -> Result<InstallPlan, IndexError> {
    let pin = current_pin().ok_or_else(|| {
        IndexError::Refused("CodeGraph has no pinned build for this platform".into())
    })?;
    let dest = dest.into();
    let archive = archive_for(pin, pin.sha256.into(), pin.size);
    let source_inner = source.inner()?;
    let plan = archive_install_plan(&source_inner, &archive, dest).map_err(map_install_error)?;
    Ok(InstallPlan {
        version: plan.version,
        url: plan.url,
        size: plan.size,
        dest: plan.dest,
        sha256: pin.sha256.into(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstallOverride {
    base_url: String,
    sha256: Option<String>,
    size: Option<u64>,
}

#[cfg(not(any(test, feature = "test-support")))]
fn install_override_enabled() -> bool {
    false
}

#[cfg(not(any(test, feature = "test-support")))]
fn env_install_override() -> Result<Option<InstallOverride>, IndexError> {
    Ok(None)
}

fn resolve_source_and_pin(
    allow_override: bool,
    install_override: Option<InstallOverride>,
) -> Result<(InstallSource, PinnedArchive), IndexError> {
    let pin = current_pin().ok_or_else(|| {
        IndexError::Refused("CodeGraph has no pinned build for this platform".into())
    })?;
    let mut sha256 = pin.sha256.to_owned();
    let mut size = pin.size;
    let mut source = InstallSource::production();
    if allow_override && let Some(install_override) = install_override {
        source = InstallSource::new(install_override.base_url)?;
        if let Some(override_hash) = install_override.sha256 {
            sha256 = override_hash;
        }
        if let Some(override_size) = install_override.size {
            size = override_size;
        }
    }
    Ok((source.clone(), archive_for(pin, sha256, size)))
}

/// The production source and pin. `FORGE_INDEX_INSTALL_SOURCE` (plus `_SHA256` and `_SIZE`)
/// exists only in test-support builds, where it retargets the download at a loopback fake
/// release server: the HTTPS-or-loopback rule still applies and the override is read per
/// install call. Production builds do not read those variables.
fn production_source_and_pin() -> Result<(InstallSource, PinnedArchive), IndexError> {
    resolve_source_and_pin(install_override_enabled(), env_install_override()?)
}

type SmokeHook = dyn Fn(&Path, &ProcessFence, &str) -> Result<(), IndexError> + Send + Sync;

async fn install_inner(
    data: &DataDir,
    source: &InstallSource,
    options: InstallOptions,
    archive: PinnedArchive,
    smoke_hook: Option<&SmokeHook>,
) -> Result<InstallOutcome, IndexError> {
    let fence = ProcessFence::for_data(data).map_err(|err| IndexError::Refused(err.to_string()))?;
    let smoke = |binary: &Path| -> Result<(), InstallError> {
        let result = match smoke_hook {
            Some(hook) => hook(binary, &fence, CODEGRAPH_VERSION),
            None => smoke_version(binary, &fence, CODEGRAPH_VERSION),
        };
        result.map_err(|err| match err {
            IndexError::Refused(message) => InstallError::Refused(message),
            IndexError::Backend(message) => InstallError::Backend(message),
            IndexError::Io { path, message } => InstallError::Io { path, message },
            other => InstallError::Backend(other.to_string()),
        })
    };
    let source_inner = source.inner()?;
    let outcome = install_archive(data, &source_inner, &archive, options, Some(&smoke))
        .await
        .map_err(map_install_error)?;
    let sha256 = archive.sha256.clone().unwrap_or_default();
    Ok(InstallOutcome {
        plan: InstallPlan {
            version: outcome.plan.version,
            url: outcome.plan.url,
            size: outcome.plan.size,
            dest: outcome.plan.dest,
            sha256,
        },
        install_dir: outcome.install_dir,
        binary: outcome.binary,
        record: outcome.record,
        reused_existing: outcome.reused_existing,
    })
}

/// Install pinned CodeGraph from the production release.
pub async fn install_codegraph(
    data: &DataDir,
    options: InstallOptions,
) -> Result<InstallOutcome, IndexError> {
    let (source, archive) = production_source_and_pin()?;
    install_inner(data, &source, options, archive, None).await
}

/// Install pinned CodeGraph from an explicit source. The network is touched only inside this
/// call, and only after validation succeeds.
pub async fn install_codegraph_from(
    data: &DataDir,
    source: &InstallSource,
    options: InstallOptions,
) -> Result<InstallOutcome, IndexError> {
    let pin = current_pin().ok_or_else(|| {
        IndexError::Refused("CodeGraph has no pinned build for this platform".into())
    })?;
    install_inner(
        data,
        source,
        options,
        archive_for(pin, pin.sha256.into(), pin.size),
        None,
    )
    .await
}

pub fn check_target(data: &DataDir, dest: &Path) -> Result<(), IndexError> {
    forge_install::check_target(data, "codegraph", CODEGRAPH_VERSION, dest)
        .map(|_| ())
        .map_err(map_install_error)
}

pub fn uninstall_codegraph(data: &DataDir, path: &Path) -> Result<bool, IndexError> {
    uninstall(data, "codegraph", path).map_err(map_install_error)
}

/// Move a recorded install to a user-chosen folder and update InstallMap. The target is the
/// new final install folder, not its parent.
pub fn move_codegraph(
    data: &DataDir,
    from: &Path,
    to: &Path,
    c_confirmed: bool,
) -> Result<InstallRecord, IndexError> {
    move_install(data, "codegraph", from, to, c_confirmed).map_err(map_install_error)
}

pub fn locate_binary(root: &Path) -> Option<PathBuf> {
    entry_names()
        .iter()
        .find_map(|name| locate_binary_at(root, name, 0))
}

fn usable_entry(path: &Path) -> bool {
    path.extension().is_none_or(|ext| ext != "cmd") || is_node_layout(path)
}

fn locate_binary_at(dir: &Path, wanted: &str, depth: u32) -> Option<PathBuf> {
    if depth > 6 {
        return None;
    }
    let mut entries = std::fs::read_dir(dir).ok()?.flatten().collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in &entries {
        if entry.file_type().ok()?.is_file()
            && entry.file_name() == wanted
            && usable_entry(&entry.path())
        {
            return Some(entry.path());
        }
    }
    for entry in &entries {
        if entry.file_type().ok()?.is_dir()
            && let Some(found) = locate_binary_at(&entry.path(), wanted, depth + 1)
        {
            return Some(found);
        }
    }
    None
}
