//! Code index backends. Policy such as queueing, debounce and install orchestration belongs
//! to the daemon-side service; this crate owns the swappable backend boundary and installer.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use forge_core::index::{
    ExpandParams, ExploreTool, IndexError, IndexKind, SessionKey, SymbolPage, ViewParams,
    ViewStats, ViewText,
};

pub mod codegraph;
pub mod dirty;
pub mod gitignore;
pub mod install;
pub mod launch;
pub mod none;
pub mod pins;
pub mod queue;
pub mod service;

pub use codegraph::CodeGraph;
pub use none::NoIndex;
pub use service::{IndexService, ServiceConfig};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskState {
    Absent,
    /// An index exists but cannot be used and must be rebuilt.
    Invalid {
        reason: String,
    },
    Present {
        files: u32,
        symbols: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildStats {
    pub files: u32,
    pub symbols: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncStats {
    pub files: u32,
    pub symbols: u32,
    pub changed: bool,
}

pub const SYMBOLS_NEED_INDEX3D: &str =
    "symbol search needs the 3D index; a person picks it in Settings > Code index";

pub trait Progress: Send + Sync {
    /// Report percent complete when known, plus a short phase message.
    fn report(&self, pct: Option<u8>, message: &str);

    fn files(&self, _done: u32, _total: u32) {}
}

pub struct NoProgress;

impl Progress for NoProgress {
    fn report(&self, _pct: Option<u8>, _message: &str) {}
}

#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel the operation. Repeating this is a no-op.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

pub trait Index: Send + Sync {
    fn kind(&self) -> IndexKind;

    fn explore_tool(&self) -> ExploreTool;

    fn status<'a>(
        &'a self,
        root: &'a forge_core::index::RepoRoot,
    ) -> BoxFuture<'a, Result<DiskState, IndexError>>;

    fn build<'a>(
        &'a self,
        root: &'a forge_core::index::RepoRoot,
        progress: &'a dyn Progress,
        cancel: &'a CancelToken,
    ) -> BoxFuture<'a, Result<BuildStats, IndexError>>;

    fn sync<'a>(
        &'a self,
        root: &'a forge_core::index::RepoRoot,
        cancel: &'a CancelToken,
    ) -> BoxFuture<'a, Result<SyncStats, IndexError>>;

    fn explore<'a>(
        &'a self,
        root: &'a forge_core::index::RepoRoot,
        query: &'a forge_core::index::ExploreQuery,
    ) -> BoxFuture<'a, Result<forge_core::index::Explored, IndexError>>;

    fn view<'a>(
        &'a self,
        root: &'a forge_core::index::RepoRoot,
        p: &'a ViewParams,
        _s: Option<SessionKey>,
    ) -> BoxFuture<'a, Result<ViewText, IndexError>> {
        Box::pin(async move {
            let explored = self.explore(root, &p.query).await?;
            Ok(ViewText {
                stats: ViewStats {
                    bytes: u32::try_from(explored.text.len()).unwrap_or(u32::MAX),
                    ..ViewStats::default()
                },
                text: explored.text,
                stale: explored.stale,
                more: None,
            })
        })
    }

    fn symbols<'a>(
        &'a self,
        _root: &'a forge_core::index::RepoRoot,
        _query: &'a str,
        _limit: u32,
        _offset: u32,
    ) -> BoxFuture<'a, Result<SymbolPage, IndexError>> {
        Box::pin(async { Err(IndexError::Refused(SYMBOLS_NEED_INDEX3D.into())) })
    }

    fn expand<'a>(
        &'a self,
        _root: &'a forge_core::index::RepoRoot,
        _p: &'a ExpandParams,
        _s: Option<SessionKey>,
    ) -> BoxFuture<'a, Result<ViewText, IndexError>> {
        Box::pin(async {
            Err(IndexError::Backend(
                "this index cannot expand nodes; read the file at the path:line it gave".into(),
            ))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledBinary(PathBuf);

impl InstalledBinary {
    /// Validate an executable path without running it.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, IndexError> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(IndexError::Refused(
                "codegraph binary path must be absolute".into(),
            ));
        }
        if !path.is_file() {
            return Err(IndexError::NotInstalled);
        }
        Ok(InstalledBinary(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn launch(&self) -> launch::Launch {
        launch::Launch::for_entry(&self.0)
    }
}
