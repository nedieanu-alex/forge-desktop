//! Tokio runtime, IPC server, event hub (pub/sub plus persisted events), schedulers.
//!
//! One daemon per data folder (single-instance file lock), reachable only through a named pipe
//! (Windows) or a Unix socket (macOS) inside the data folder, guarded by a token. No TCP.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use forge_core::ipc::{HELLO_TIMEOUT_MS, MAX_FRAME_BYTES};
use forge_paths::{DataDir, PathsError};
use forge_store::{Store, StoreError};

pub mod acp_agents;
mod activity;
mod alone_wire;
mod approvals;
pub mod artifacts_export;
mod artifacts_wire;
mod assistant_wire;
mod brain_wire;
pub mod browser_wire;
pub mod client;
mod compact_wire;
mod configure_wire;
pub mod crash_view;
pub mod doctor;
mod editor_wire;
pub mod evidence_runs;
mod evidence_wire;
mod frame;
mod goal_wire;
mod grants_wire;
mod handoff_wire;
mod head_start;
mod health_wire;
mod heard;
mod his_rules;
pub mod hub;
pub mod hydra_wire;
pub mod index_wire;
mod info_wire;
mod ledger_wire;
mod library_wire;
mod lock;
mod mcp_attach;
pub mod mcp_catalog;
mod mcp_wire;
pub mod model_lists;
pub mod pairs_wire;
pub mod pc_wire;
mod permission_wire;
mod planner_wire;
pub mod plugins_wire;
pub mod preview_files;
mod question_wire;
mod remote_link;
mod remote_wire;
pub mod repo;
mod retry_wire;
mod rules_wire;
pub mod seo_runs;
mod seo_wire;
mod server;
mod settings_wire;
mod setup_wire;
mod surface_wire;
mod terminal_wire;
pub mod terminals;
mod theme_list;
mod themes_wire;
mod token;
mod transcript_wire;
mod transport;
pub mod turns;
pub mod ui_wire;
mod updates;
mod vault_wire;
mod verify_wire;
mod view_wire;
mod voice_wire;
mod workflow_runs;
pub mod workflow_steps;
mod workflow_triggers;
mod workflow_wire;

pub use lock::InstanceLock;
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use server::set_terminal_blocking_test_delay;

#[cfg(debug_assertions)]
#[doc(hidden)]
pub use editor_wire::set_trash_test_hook;
pub use server::{serve, serve_locked};
pub use token::Token;
#[doc(hidden)]
pub use transport::{Io, connect_raw};
pub use turns::{CliTurnDriver, TurnDriver, TurnService};

pub const DEFAULT_IDLE_EXIT: Duration = Duration::from_secs(10 * 60);
pub const DEFAULT_APPROVAL_WAIT: Duration = Duration::from_secs(55);

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("a daemon is already running for this data folder")]
    AlreadyRunning,
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("paths: {0}")]
    Paths(#[from] PathsError),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("token: {0}")]
    Token(String),
    #[error("git: {0}")]
    Git(#[from] forge_git::GitError),
}

/// Counts work the daemon must not exit under (agent runs, schedulers). While any
/// [`BusyGuard`] is alive the idle timer does not run.
#[derive(Debug, Clone, Default)]
pub struct BusyCounter(Arc<AtomicUsize>);

impl BusyCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn guard(&self) -> BusyGuard {
        self.0.fetch_add(1, Ordering::SeqCst);
        BusyGuard(Arc::clone(&self.0))
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
pub struct BusyGuard(Arc<AtomicUsize>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub data: DataDir,
    pub hello_timeout: Duration,
    /// Exit after this long with no client and nothing running; `None` never exits on idle.
    pub idle_exit: Option<Duration>,
    /// Longest accepted frame in bytes.
    pub max_frame_bytes: usize,
    pub busy: BusyCounter,
    /// Engine driver override. `None` uses detected CLIs lazily.
    pub turn_driver: Option<Arc<dyn turns::TurnDriver>>,
    /// Browser service factory override. `None` attaches to the Forge window's web views.
    pub browser_factory: Option<Arc<dyn browser_wire::BrowserFactory>>,
    /// Fetch the models.dev catalogue while "Update model lists" is on. Only the real
    /// daemon sets this; tests never reach the network.
    pub model_lists_online: bool,
    pub ui_access_env: Option<String>,
    pub ui_forge_root: Option<std::path::PathBuf>,
    pub build: Option<String>,
    pub approval_wait: Duration,
    pub plugins: Option<Arc<dyn plugins_wire::PluginsPort>>,
    pub canvas_capture: Option<Arc<dyn artifacts_export::CanvasCapture>>,
    pub rea_host: Option<Arc<dyn evidence_runs::ReaHost>>,
    pub seo_fetcher: Option<Arc<dyn forge_seo::fetch::Fetcher>>,
    pub smoke_probe: Option<Arc<dyn workflow_steps::SmokeProbe>>,
    pub workflow_poll: Option<Duration>,
    pub webhook_port: Option<u16>,
    pub webhook_addr: HookAddr,
    pub autostart: Option<Arc<dyn forge_paths::autostart::Autostart>>,
    pub pc: Option<pc_wire::PcSetup>,
    pub voice_pack: forge_install::Pack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateTest {
    pub api_base: String,
    pub every: Duration,
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteTest {
    pub tls: bool,
    pub pair_ttl: Option<Duration>,
    pub confirm_ttl: Option<Duration>,
}

#[derive(Debug, Clone, Default)]
pub struct HookAddr(Arc<std::sync::Mutex<Option<std::net::SocketAddr>>>);

impl HookAddr {
    pub fn get(&self) -> Option<std::net::SocketAddr> {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn set(&self, addr: Option<std::net::SocketAddr>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = addr;
    }
}

pub fn build_identity(exe: &std::path::Path) -> Option<String> {
    let meta = std::fs::metadata(exe).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(format!("{:x}-{:x}", meta.len(), modified.as_nanos()))
}

pub fn own_build_identity() -> Option<String> {
    static OWN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OWN.get_or_init(|| build_identity(&std::env::current_exe().ok()?))
        .clone()
}

impl DaemonConfig {
    /// Production defaults: 2 s hello, 10 min idle exit, 16 MiB frames.
    pub fn new(data: DataDir) -> Self {
        Self {
            data,
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            idle_exit: Some(DEFAULT_IDLE_EXIT),
            max_frame_bytes: MAX_FRAME_BYTES,
            busy: BusyCounter::new(),
            turn_driver: None,
            browser_factory: None,
            model_lists_online: false,
            ui_access_env: ui_wire::env_value(),
            ui_forge_root: ui_wire::forge_source_root(),
            build: own_build_identity(),
            approval_wait: DEFAULT_APPROVAL_WAIT,
            plugins: None,
            canvas_capture: None,
            rea_host: None,
            seo_fetcher: None,
            smoke_probe: None,
            workflow_poll: None,
            webhook_port: None,
            webhook_addr: HookAddr::default(),
            autostart: None,
            pc: None,
            voice_pack: voice_wire::voice_pack(),
        }
    }

    #[cfg(not(any(test, feature = "remote-test")))]
    pub(crate) fn update_test_setup(&self) -> Option<UpdateTest> {
        None
    }

    #[cfg(not(any(test, feature = "remote-test")))]
    pub(crate) fn remote_test_setup(&self) -> Option<RemoteTest> {
        None
    }
}

/// Run the daemon on its own tokio runtime until it is asked to stop or goes idle.
///
/// The single-instance lock is taken first, so a daemon that will exit `AlreadyRunning` never
/// calls `open_store` (and so never migrates the database). The lock is released only after the
/// runtime, and every task on it, is gone.
pub fn run(
    config: DaemonConfig,
    open_store: impl FnOnce() -> Result<Arc<dyn Store>, DaemonError>,
) -> Result<(), DaemonError> {
    let lock = InstanceLock::acquire(&config.data)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let store = open_store()?;
    let result = runtime.block_on(serve_locked(
        &lock,
        config,
        store,
        std::future::pending::<()>(),
    ));
    drop(runtime);
    drop(lock);
    result
}
