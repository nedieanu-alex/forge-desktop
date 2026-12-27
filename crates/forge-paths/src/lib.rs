//! Every path Forge uses. This crate is the only place that builds paths; no other crate
//! builds an OS home/AppData path itself. Data folders come from `--data-dir`, the pointer
//! file, or the per-user operating-system default resolved here.

use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("cannot create folder {path}: {source}")]
    Create {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The given path exists but is not a folder.
    #[error("{0} exists but is not a folder")]
    NotADirectory(PathBuf),
    /// The current directory could not be read (needed to absolutize a relative path).
    #[error("cannot read the current directory: {0}")]
    CurrentDir(#[source] io::Error),
    /// The data-folder pointer file could not be read, written or removed.
    #[error("data folder pointer file {path}: {source}")]
    Pointer {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The operating system did not report its per-user application-data folder.
    #[error("cannot find the per-user application-data folder: {0}")]
    DefaultDataDir(#[source] io::Error),
    /// The Unix socket path would exceed the OS limit (103 bytes).
    #[error("socket path is longer than {MAX_SOCKET_PATH_BYTES} bytes: {0:?}")]
    SocketPathTooLong(PathBuf),
    #[error("{0} is not an absolute path")]
    NotAbsolute(PathBuf),
    /// A path lies outside the folders Forge may write to.
    #[error("{0} is outside the folders Forge may use")]
    OutsideAllowedRoots(PathBuf),
    /// The install map file could not be parsed or serialized.
    #[error("install map {path}: {source}")]
    InstallMap {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    /// A public API received a value outside its contract.
    #[error("invalid {0}")]
    InvalidInput(&'static str),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

pub mod autostart;
pub mod cwatch;
pub mod engine_homes;
pub mod fence;
pub mod install_map;
pub mod os;
pub mod project;
pub mod relocate;
pub mod resolve;
#[cfg(any(all(unix, not(target_os = "macos")), test))]
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
mod xdg;

/// Longest Unix socket path accepted (macOS `sun_path` is 104 bytes including the NUL).
pub const MAX_SOCKET_PATH_BYTES: usize = 103;

/// Where the daemon listens: a named pipe on Windows, a Unix socket elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEndpoint {
    /// Full pipe name, `\\.\pipe\forge-<hash>`.
    Pipe(String),
    /// Socket file inside `<data>/ipc`.
    Socket(PathBuf),
}

/// The pipe name for a data folder: `\\.\pipe\forge-<16 hex>`, FNV-1a-64 over the lowercased
/// path with `/` read as `\`, so the same folder always maps to the same name.
pub fn pipe_name_for(root: &Path) -> String {
    let text = root.to_string_lossy().to_lowercase().replace('/', "\\");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.trim_end_matches('\\').bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!(r"\\.\pipe\forge-{hash:016x}")
}

/// The socket path for a data folder, or `SocketPathTooLong`.
pub fn socket_path_for(root: &Path) -> Result<PathBuf, PathsError> {
    let path = root.join("ipc").join("forge.sock");
    if path.as_os_str().len() > MAX_SOCKET_PATH_BYTES {
        return Err(PathsError::SocketPathTooLong(path));
    }
    Ok(path)
}

/// The Forge data folder: small state plus the bounded, disposable `tmp` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir(PathBuf);

impl DataDir {
    /// Open a resolved data folder: make it absolute against the current directory, create it
    /// if missing, and reject a path that is a file.
    pub fn from_flag(path: &Path) -> Result<DataDir, PathsError> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(PathsError::CurrentDir)?
                .join(path)
        };
        if absolute.exists() && !absolute.is_dir() {
            return Err(PathsError::NotADirectory(absolute));
        }
        std::fs::create_dir_all(&absolute).map_err(|source| PathsError::Create {
            path: absolute.clone(),
            source,
        })?;
        keep_private(&absolute);
        Ok(DataDir(absolute))
    }

    pub fn root(&self) -> &Path {
        &self.0
    }

    /// `<root>/logs`, created if missing.
    pub fn logs_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("logs")
    }

    fn sub_dir(&self, name: &str) -> Result<PathBuf, PathsError> {
        let dir = self.0.join(name);
        if dir.exists() && !dir.is_dir() {
            return Err(PathsError::NotADirectory(dir));
        }
        std::fs::create_dir_all(&dir).map_err(|source| PathsError::Create {
            path: dir.clone(),
            source,
        })?;
        Ok(dir)
    }

    pub fn voice_path(&self) -> PathBuf {
        self.0.join("voice")
    }

    pub fn db_path(&self) -> PathBuf {
        self.0.join("forge.db")
    }

    pub fn crashes_path(&self) -> PathBuf {
        self.0.join("crashes")
    }

    pub fn vault_path(&self) -> PathBuf {
        self.0.join("vault")
    }

    pub fn logs_path(&self) -> PathBuf {
        self.0.join("logs")
    }

    pub fn tmp_path(&self) -> PathBuf {
        self.0.join("tmp")
    }

    /// `<root>/workspaces`: one folder per project holding what the window parks when the
    /// person switches away (drafts, open tabs, unsaved buffers). Not created here.
    pub fn workspaces_path(&self) -> PathBuf {
        self.0.join("workspaces")
    }

    /// `<root>/workspaces/<project id>`. Not created here.
    pub fn workspace_path(&self, project: i64) -> PathBuf {
        self.workspaces_path().join(project.to_string())
    }

    /// `<root>/ipc`, created if missing.
    ///
    /// The folder is private to the current user (0700 / owner-only DACL); the restriction is
    /// re-applied on every call so a folder made by an older build is fixed.
    pub fn ipc_dir(&self) -> Result<PathBuf, PathsError> {
        let dir = self.sub_dir("ipc")?;
        os::restrict_to_owner(&dir).map_err(|source| PathsError::Io {
            path: dir.clone(),
            source,
        })?;
        Ok(dir)
    }

    pub fn token_path(&self) -> PathBuf {
        self.0.join("ipc").join("token")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.0.join("ipc").join("daemon.lock")
    }

    /// The IPC endpoint for this data folder (pipe on Windows, socket elsewhere).
    pub fn ipc_endpoint(&self) -> Result<IpcEndpoint, PathsError> {
        #[cfg(windows)]
        {
            Ok(IpcEndpoint::Pipe(pipe_name_for(&self.0)))
        }
        #[cfg(not(windows))]
        {
            Ok(IpcEndpoint::Socket(socket_path_for(&self.0)?))
        }
    }

    pub fn installs_path(&self) -> PathBuf {
        self.0.join("installs.json")
    }

    pub fn acp(&self) -> PathBuf {
        self.0.join("acp")
    }

    /// `<root>/tmp`, created if missing. This is the bounded non-project temp folder;
    /// the daemon empties it when it starts.
    pub fn tmp_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("tmp")
    }

    pub fn themes_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("themes")
    }

    pub fn icon_themes_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("icon-themes")
    }

    pub fn vault_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("vault")
    }

    pub fn skills_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("skills")
    }

    pub fn roles_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("roles")
    }

    pub fn mcp_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("mcp")
    }

    pub fn trash_dir(&self) -> Result<PathBuf, PathsError> {
        self.sub_dir("trash")
    }

    pub fn plugin_logs(&self) -> Result<PathBuf, PathsError> {
        let dir = self.logs_dir()?.join("plugins");
        if dir.exists() && !dir.is_dir() {
            return Err(PathsError::NotADirectory(dir));
        }
        std::fs::create_dir_all(&dir).map_err(|source| PathsError::Create {
            path: dir.clone(),
            source,
        })?;
        Ok(dir)
    }

    pub fn is_default_location(&self) -> bool {
        resolve::default_data_dir().is_ok_and(|default| self.is_default_location_for(&default))
    }

    pub fn is_default_location_for(&self, default: &Path) -> bool {
        same_folder(&self.0, default)
    }
}

fn keep_private(root: &Path) {
    let is_home = os::home_dir().is_some_and(|home| same_folder(root, &home));
    if root.parent().is_none() || is_home {
        eprintln!(
            "forge: {} stays readable by other accounts; choose a folder of its own for Forge data",
            root.display()
        );
    } else if let Err(error) = os::restrict_if_shared(root) {
        eprintln!(
            "forge: cannot limit {} to this account: {error}",
            root.display()
        );
    }
}

fn folder_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    } else {
        text.trim_end_matches('/').to_owned()
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    folder_key(a) == folder_key(b)
}

pub const PLUGIN_STAGING: &str = ".staging";
pub const PLUGIN_DATA: &str = "data";
pub const PLUGIN_VERSION_PREFIX: &str = "v-";
const PLUGIN_ID_MAX: usize = 32;
const PLUGIN_FOLDER_MAX: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDirs(PathBuf);

fn valid_plugin_id(id: &str) -> bool {
    (2..=PLUGIN_ID_MAX).contains(&id.len())
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_version_folder(folder: &str) -> bool {
    folder.len() <= PLUGIN_FOLDER_MAX
        && folder
            .strip_prefix(PLUGIN_VERSION_PREFIX)
            .is_some_and(|rest| {
                !rest.is_empty()
                    && !rest.contains("..")
                    && rest.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_')
                    })
            })
}

impl PluginDirs {
    pub fn at(root: &Path) -> Result<PluginDirs, PathsError> {
        if !root.is_absolute() {
            return Err(PathsError::NotAbsolute(root.to_path_buf()));
        }
        Ok(PluginDirs(root.to_path_buf()))
    }

    pub fn root(&self) -> &Path {
        &self.0
    }

    pub fn staging(&self) -> PathBuf {
        self.0.join(PLUGIN_STAGING)
    }

    pub fn plugin(&self, id: &str) -> Result<PathBuf, PathsError> {
        if !valid_plugin_id(id) {
            return Err(PathsError::InvalidInput("plugin id"));
        }
        Ok(self.0.join(id))
    }

    pub fn version(&self, id: &str, folder: &str) -> Result<PathBuf, PathsError> {
        if !valid_version_folder(folder) {
            return Err(PathsError::InvalidInput("plugin version folder"));
        }
        Ok(self.plugin(id)?.join(folder))
    }

    pub fn data(&self, id: &str) -> Result<PathBuf, PathsError> {
        Ok(self.plugin(id)?.join(PLUGIN_DATA))
    }
}
