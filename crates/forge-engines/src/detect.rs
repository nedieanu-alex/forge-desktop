//! CLI detection: scan PATH without a shell, unwrap recognized npm shims, probe
//! versions through the `ProcessFence` with a timeout, and cache results in memory
//! keyed by the target file metadata.

use std::collections::{HashMap, HashSet};
#[cfg(windows)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use forge_core::UnixMs;
use forge_core::engine::EngineKind;
use forge_paths::fence::ProcessFence;

use crate::registry::{CliRegistry, CliSpec};
use crate::resolve::{ResolvedProgram, parse_npm_node_shim};

/// Default timeout for one `<cli> --version` probe.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest shim file read for npm-pattern recognition.
const MAX_SHIM_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedCli {
    pub kind: EngineKind,
    pub command: &'static str,
    pub program: ResolvedProgram,
    /// Version text (first non-empty stdout line of the version probe).
    pub version: String,
    pub detected_at_ms: UnixMs,
}

#[derive(Debug, Default)]
pub struct DetectionReport {
    pub found: std::collections::BTreeMap<EngineKind, DetectedCli>,
    pub failures: Vec<DetectionFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionFailure {
    pub kind: EngineKind,
    pub command: &'static str,
    pub reason: String,
}

/// File metadata used to invalidate the in-memory cache.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    len: u64,
    mtime: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        path: path.to_path_buf(),
        len: meta.len(),
        mtime: meta.modified().ok(),
    })
}

/// The files a resolution depends on. A change in size or mtime invalidates the cache.
fn resolution_targets(program: &ResolvedProgram) -> Vec<&Path> {
    match program {
        ResolvedProgram::Native { executable } => vec![executable.as_path()],
        ResolvedProgram::NodeScript { node, script, shim } => {
            vec![node.as_path(), script.as_path(), shim.as_path()]
        }
        ResolvedProgram::CmdShim { shim } => vec![shim.as_path()],
    }
}

struct CacheEntry {
    program: ResolvedProgram,
    stamps: Vec<FileStamp>,
    detected: DetectedCli,
}

/// Detects engine CLIs. Scans PATH itself, never invokes a shell, and runs version
/// probes through the fence.
pub struct CliDetector {
    fence: ProcessFence,
    version_timeout: Duration,
    path: OsString,
    pathext: OsString,
    cache: HashMap<&'static str, CacheEntry>,
    listings: Mutex<HashMap<PathBuf, Arc<Listing>>>,
    node_roots: OnceLock<Vec<(PathBuf, PathBuf)>>,
}

#[derive(Default)]
struct Listing {
    files: HashSet<String>,
    dirs: HashSet<String>,
}

fn in_stand_in_folder(program: &Path) -> bool {
    program
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|folder| {
            folder
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("-shim")
        })
}

impl CliDetector {
    pub fn new(fence: ProcessFence) -> Self {
        CliDetector {
            fence,
            version_timeout: VERSION_TIMEOUT,
            path: forge_paths::os::cli_search_path(),
            pathext: std::env::var_os("PATHEXT").unwrap_or_default(),
            cache: HashMap::new(),
            listings: Mutex::new(HashMap::new()),
            node_roots: OnceLock::new(),
        }
    }

    /// Override the PATH and PATHEXT used for resolution. For tests; production uses
    /// the process environment.
    pub fn with_lookup(mut self, path: OsString, pathext: OsString) -> Self {
        self.path = path;
        self.pathext = pathext;
        self
    }

    pub fn rescan(&mut self) {
        self.listings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.node_roots = OnceLock::new();
    }

    pub fn with_version_timeout(mut self, timeout: Duration) -> Self {
        self.version_timeout = timeout;
        self
    }

    pub async fn detect_all(&mut self, registry: &CliRegistry) -> DetectionReport {
        let mut report = DetectionReport::default();
        for kind in registry.kinds() {
            let Some(spec) = registry.spec(kind) else {
                continue;
            };
            match self.detect_inner(spec).await {
                Ok(detected) => {
                    report.found.insert(kind, detected);
                }
                Err(reason) => report.failures.push(DetectionFailure {
                    kind,
                    command: spec.command,
                    reason,
                }),
            }
        }
        report
    }

    /// Detect one CLI. `None` means not resolvable or not probeable; use
    /// [`CliDetector::detect_all`] for failure reasons.
    pub async fn detect_one(&mut self, spec: &CliSpec) -> Option<DetectedCli> {
        self.detect_inner(spec).await.ok()
    }

    pub fn resolve_program(&self, command: &str) -> Option<ResolvedProgram> {
        let path = Path::new(command);
        let resolved = if path.is_absolute() {
            resolve_file(path)?
        } else if command.is_empty() || command.contains(['/', '\\', ':']) {
            return None;
        } else {
            self.resolve(command)?
        };
        Some(self.unwrap_shim(resolved))
    }

    fn listing(&self, dir: &Path) -> Arc<Listing> {
        let mut listings = self
            .listings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(listing) = listings.get(dir) {
            return Arc::clone(listing);
        }
        let mut listing = Listing::default();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
                if is_dir {
                    listing.dirs.insert(name);
                } else {
                    listing.files.insert(name);
                }
            }
        }
        let listing = Arc::new(listing);
        listings.insert(dir.to_path_buf(), Arc::clone(&listing));
        listing
    }

    fn listed_file(&self, path: &Path) -> bool {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        self.listing(parent)
            .files
            .contains(&name.to_string_lossy().to_ascii_lowercase())
    }

    fn node_roots(&self) -> &[(PathBuf, PathBuf)] {
        self.node_roots.get_or_init(|| {
            let mut roots = Vec::new();
            for dir in std::env::split_paths(&self.path) {
                if dir.as_os_str().is_empty() {
                    continue;
                }
                let direct = dir.join("node_modules");
                if direct.is_dir() {
                    roots.push((dir.clone(), direct));
                }
                if let Some(parent) = dir.parent() {
                    let unix = parent.join("lib").join("node_modules");
                    if unix.is_dir() {
                        roots.push((dir.clone(), unix));
                    }
                }
            }
            roots
        })
    }

    pub fn resolve_npm_global(&self, package: &str, agent: &str) -> Option<ResolvedProgram> {
        let segments = package_segments(package)?;
        let last = segments.last()?.clone();
        for (dir, root) in self.node_roots() {
            let mut manifest = root.clone();
            manifest.extend(&segments);
            manifest.push("package.json");
            let Some(bytes) = read_bounded(&manifest, MAX_MANIFEST_BYTES) else {
                continue;
            };
            let mut names = manifest_bins(&bytes, &last);
            names.retain(|name| self.listed_file(&dir.join(shim_file_name(name))));
            let pick = names
                .iter()
                .find(|name| name.as_str() == agent)
                .or_else(|| names.iter().find(|name| **name == last))
                .or_else(|| names.first());
            let Some(name) = pick else {
                continue;
            };
            if let Some(program) =
                self.resolve_program(&dir.join(shim_file_name(name)).to_string_lossy())
            {
                return Some(program);
            }
        }
        None
    }

    fn resolve(&self, command: &str) -> Option<ResolvedProgram> {
        let file_exists = |p: &Path| !in_stand_in_folder(p) && self.listed_file(p);
        #[cfg(windows)]
        {
            resolve_command_windows_pub(command, &self.path, &self.pathext, &file_exists)
        }
        #[cfg(not(windows))]
        {
            crate::resolve::resolve_command_unix(command, &self.path, &|p: &Path| {
                is_executable_unix(p) && file_exists(p)
            })
        }
    }

    /// Unwrap a recognized npm `.cmd`/`.bat` shim to `node.exe <script>`. Anything else
    /// stays a `CmdShim`, which the hidden `cmd.exe /d /c` fallback runs.
    fn unwrap_shim(&self, program: ResolvedProgram) -> ResolvedProgram {
        let ResolvedProgram::CmdShim { shim } = &program else {
            return program;
        };
        let Some(text) = read_bounded(shim, MAX_SHIM_BYTES) else {
            return program;
        };
        let Ok(text) = String::from_utf8(text) else {
            return program;
        };
        let Some(tail) = parse_npm_node_shim(&text) else {
            return program;
        };
        let Some(dir) = shim.parent() else {
            return program;
        };
        let script = dir.join(&tail);
        if !script.is_file() {
            return program;
        }
        // npm shims prefer a node.exe sitting next to the shim, then node on PATH.
        let sibling = dir.join("node.exe");
        let node = if sibling.is_file() {
            Some(sibling)
        } else {
            match self.resolve("node") {
                Some(ResolvedProgram::Native { executable }) => Some(executable),
                _ => None,
            }
        };
        match node {
            Some(node) => ResolvedProgram::NodeScript {
                node,
                script,
                shim: shim.clone(),
            },
            None => program,
        }
    }

    async fn detect_inner(&mut self, spec: &CliSpec) -> Result<DetectedCli, String> {
        let resolved = self
            .resolve(spec.command)
            .ok_or_else(|| format!("{} did not resolve on PATH", spec.command))?;
        let program = self.unwrap_shim(resolved);

        let stamps: Vec<FileStamp> = resolution_targets(&program)
            .iter()
            .filter_map(|p| stamp(p))
            .collect();
        if let Some(entry) = self.cache.get(spec.command)
            && entry.program == program
            && entry.stamps == stamps
        {
            return Ok(entry.detected.clone());
        }

        let version = probe_version(
            &self.fence,
            &program,
            spec.version_args,
            self.version_timeout,
        )
        .await
        .map_err(|e| format!("version probe: {e}"))?;
        let detected = DetectedCli {
            kind: spec.kind,
            command: spec.command,
            program: program.clone(),
            version,
            detected_at_ms: forge_core::now_ms(),
        };
        self.cache.insert(
            spec.command,
            CacheEntry {
                program,
                stamps,
                detected: detected.clone(),
            },
        );
        Ok(detected)
    }
}

#[cfg(windows)]
fn resolve_command_windows_pub(
    command: &str,
    path: &OsStr,
    pathext: &OsStr,
    file_exists: &dyn Fn(&Path) -> bool,
) -> Option<ResolvedProgram> {
    crate::resolve::resolve_command_windows(command, path, pathext, file_exists)
}

#[cfg(windows)]
fn resolve_file(file: &Path) -> Option<ResolvedProgram> {
    let dir = file.parent()?;
    let stem = file.file_stem()?.to_str()?;
    let ext = file.extension()?.to_str()?;
    resolve_command_windows_pub(
        stem,
        dir.as_os_str(),
        OsStr::new(&format!(".{ext}")),
        &|p: &Path| p.is_file(),
    )
}

#[cfg(not(windows))]
fn resolve_file(file: &Path) -> Option<ResolvedProgram> {
    let dir = file.parent()?;
    let name = file.file_name()?.to_str()?;
    crate::resolve::resolve_command_unix(name, dir.as_os_str(), &is_executable_unix)
}

#[cfg(not(windows))]
fn is_executable_unix(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn read_bounded(path: &Path, max: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Run the version probe through the fence with a timeout. The blocking spawn, poll and
/// pipe drain run on a blocking thread; no shell is involved.
async fn probe_version(
    fence: &ProcessFence,
    program: &ResolvedProgram,
    version_args: &[&'static str],
    timeout: Duration,
) -> Result<String, String> {
    let mut cmd = match program {
        ResolvedProgram::Native { executable } => {
            let mut c = fence.command(executable);
            c.args(version_args);
            c
        }
        ResolvedProgram::NodeScript { node, script, .. } => {
            let mut c = fence.command(node);
            c.arg(script);
            c.args(version_args);
            c
        }
        ResolvedProgram::CmdShim { shim } => {
            let mut c = fence.command(cmd_exe_path());
            c.arg("/d");
            c.arg("/c");
            c.arg(shim);
            c.args(version_args);
            c
        }
    };
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::null());
    cmd.stdin(Stdio::null());

    tokio::task::spawn_blocking(move || run_probe(cmd, timeout))
        .await
        .map_err(|e| format!("probe task: {e}"))?
}

fn cmd_exe_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join(r"System32\cmd.exe")
}

fn run_probe(mut cmd: std::process::Command, timeout: Duration) -> Result<String, String> {
    let mut child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
    let mut stdout = child.stdout.take();
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {} ms", timeout.as_millis()));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("wait: {e}")),
        }
    }
    let mut out = Vec::new();
    if let Some(mut pipe) = stdout.take() {
        let _ = pipe.read_to_end(&mut out);
    }
    let text = String::from_utf8_lossy(&out);
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "no version output".to_string())
}

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

fn package_segments(package: &str) -> Option<Vec<String>> {
    let segments: Vec<String> = package.split('/').map(str::to_owned).collect();
    let scoped = package.starts_with('@');
    let ok = match segments.as_slice() {
        [name] => !scoped && plain_name(name),
        [scope, name] => {
            scoped
                && scope.len() > 1
                && plain_name(scope.trim_start_matches('@'))
                && plain_name(name)
        }
        _ => false,
    };
    ok.then_some(segments)
}

fn manifest_bins(bytes: &[u8], last_segment: &str) -> Vec<String> {
    let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let mut names: Vec<String> = match manifest.get("bin") {
        Some(serde_json::Value::String(_)) => vec![last_segment.to_owned()],
        Some(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    };
    names.retain(|name| plain_name(name));
    names.sort();
    names
}

fn shim_file_name(bin: &str) -> String {
    if cfg!(windows) {
        format!("{bin}.cmd")
    } else {
        bin.to_owned()
    }
}
