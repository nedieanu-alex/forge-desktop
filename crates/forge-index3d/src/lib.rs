use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use forge_core::index::{
    ExpandParams, ExploreQuery, ExploreTool, Explored, IndexError, IndexKind, Lod,
    NOT_FOUND_PREFIX, RepoRoot, SessionKey, SymbolPage, ViewParams, ViewText,
};
use forge_index::{BoxFuture, BuildStats, CancelToken, DiskState, Index, Progress, SyncStats};
use forge_paths::fence::ProcessFence;

pub mod attention;
pub mod graph;
pub mod lang;
pub mod lexical;
pub mod memory;
pub mod perf;
pub mod progress;
pub mod render;
pub mod repo;
pub mod resolve;
pub mod store;
pub mod symbols;
pub mod view;
pub mod weights;

use forge_core::surface::index::page_end;
use memory::{EpochMem, LastView, SessionMemory};
use render::{RenderError, render_expand, render_view};
use repo::{Repo, SnapshotState, SyncReport};

pub use weights::{WEIGHTS, WEIGHTS_HASH, Weights};

#[derive(Debug, Clone)]
pub struct Index3dConfig {
    pub workers: usize,
    pub unload_after: Duration,
    pub weights: Weights,
    pub store_dir: Option<PathBuf>,
    pub expand_hint: Option<String>,
}

impl Default for Index3dConfig {
    fn default() -> Self {
        Index3dConfig {
            workers: 4,
            unload_after: Duration::from_secs(600),
            weights: WEIGHTS,
            store_dir: None,
            expand_hint: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Index3dStats {
    pub nodes: u64,
    pub edges: u64,
    pub files: u64,
    pub disk_bytes: u64,
    pub est_heap_bytes: u64,
    pub unresolved_refs: u64,
}

struct Slot {
    repo: RwLock<Option<Repo>>,
    last_used: Mutex<Instant>,
    working: AtomicBool,
    cached: Mutex<Option<Index3dStats>>,
}

struct Inner {
    cfg: Index3dConfig,
    fence: ProcessFence,
    repos: Mutex<HashMap<PathBuf, Arc<Slot>>>,
    memory: SessionMemory,
}

#[derive(Clone)]
pub struct Index3d {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn not_found(node: &str) -> IndexError {
    IndexError::Refused(format!(
        "{NOT_FOUND_PREFIX}no node {node} in this session's views; use a handle from your recent views or path#Name, for example {{\"node\":\"crates/x/src/a.rs#Foo::bar\"}}"
    ))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, IndexError> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle
            .spawn_blocking(f)
            .await
            .map_err(|e| IndexError::Backend(format!("index worker failed: {e}"))),
        Err(_) => Ok(f()),
    }
}

impl Inner {
    fn slot(&self, root: &RepoRoot) -> Arc<Slot> {
        let mut map = lock(&self.repos);
        map.entry(root.path().to_path_buf())
            .or_insert_with(|| {
                Arc::new(Slot {
                    repo: RwLock::new(None),
                    last_used: Mutex::new(Instant::now()),
                    working: AtomicBool::new(false),
                    cached: Mutex::new(None),
                })
            })
            .clone()
    }

    fn touch(slot: &Slot) {
        *lock(&slot.last_used) = Instant::now();
    }

    fn write<'a>(slot: &'a Slot) -> std::sync::RwLockWriteGuard<'a, Option<Repo>> {
        slot.repo.write().unwrap_or_else(|p| p.into_inner())
    }

    fn read<'a>(slot: &'a Slot) -> std::sync::RwLockReadGuard<'a, Option<Repo>> {
        slot.repo.read().unwrap_or_else(|p| p.into_inner())
    }

    fn load_now(&self, root: &RepoRoot) -> Result<bool, IndexError> {
        let slot = self.slot(root);
        Self::touch(&slot);
        let mut guard = Self::write(&slot);
        if guard.is_some() {
            return Ok(true);
        }
        let store_dir = self.cfg.store_dir.as_deref();
        match Repo::from_snapshot(root.path(), &self.fence, self.cfg.workers, store_dir)? {
            Some(repo) => {
                *lock(&slot.cached) = Some(repo.stats());
                *guard = Some(repo);
                Self::touch(&slot);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn build_now(&self, root: &RepoRoot) -> Result<BuildStats, IndexError> {
        let slot = self.slot(root);
        slot.working.store(true, Ordering::SeqCst);
        let result = Repo::build(
            root.path(),
            &self.fence,
            self.cfg.workers,
            WEIGHTS_HASH,
            self.cfg.store_dir.as_deref(),
        );
        slot.working.store(false, Ordering::SeqCst);
        let repo = result?;
        let stats = BuildStats {
            files: repo.graph.files.len() as u32,
            symbols: repo.graph.node_count() as u32,
        };
        *lock(&slot.cached) = Some(repo.stats());
        *Self::write(&slot) = Some(repo);
        Self::touch(&slot);
        Ok(stats)
    }

    fn sync_now(&self, root: &RepoRoot) -> Result<(SyncStats, SyncReport), IndexError> {
        if !self.load_now(root)? {
            let b = self.build_now(root)?;
            return Ok((
                SyncStats {
                    files: b.files,
                    symbols: b.symbols,
                    changed: true,
                },
                SyncReport {
                    changed: true,
                    ..SyncReport::default()
                },
            ));
        }
        let slot = self.slot(root);
        let mut guard = Self::write(&slot);
        let Some(repo) = guard.as_mut() else {
            return Err(IndexError::Building);
        };
        let report = repo.sync(&self.fence, WEIGHTS_HASH)?;
        *lock(&slot.cached) = Some(repo.stats());
        Self::touch(&slot);
        Ok((
            SyncStats {
                files: repo.graph.files.len() as u32,
                symbols: repo.graph.node_count() as u32,
                changed: report.changed,
            },
            report,
        ))
    }

    fn page_start(text: &str, cursor: Option<u32>) -> usize {
        let mut from = (cursor.unwrap_or(0) as usize).min(text.len());
        while from < text.len() && !text.is_char_boundary(from) {
            from += 1;
        }
        from
    }

    fn next_page(mem: &mut EpochMem, p: &ViewParams) -> Option<ViewText> {
        p.cursor?;
        let mut last = mem.last_view.take()?;
        let same = last.params.query == p.query
            && last.params.focus == p.focus
            && last.params.intent == p.intent;
        let out = same.then(|| {
            let from = Self::page_start(&last.view.text, p.cursor);
            let upto = page_end(&last.view.text, from);
            mem.apply_pending(&mut last.pending, upto);
            last.view.clone()
        });
        mem.last_view = Some(last);
        out
    }

    fn view_now(
        &self,
        root: &RepoRoot,
        p: &ViewParams,
        s: Option<SessionKey>,
        w: &Weights,
    ) -> Result<ViewText, IndexError> {
        if !self.load_now(root)? {
            return Err(IndexError::Building);
        }
        let slot = self.slot(root);
        let handle_query = {
            let q = p.query.as_str().trim();
            (q.starts_with('@') && !q.contains(char::is_whitespace)).then(|| q.to_string())
        };
        let mut attempts = 0;
        loop {
            attempts += 1;
            let stale = {
                let guard = Self::read(&slot);
                let Some(repo) = guard.as_ref() else {
                    return Err(IndexError::Building);
                };
                Self::touch(&slot);
                let result = self.memory.with(s, |mem, track| {
                    if track && let Some(paged) = Self::next_page(mem, p) {
                        return Ok(paged);
                    }
                    mem.begin_call();
                    if let Some(h) = &handle_query
                        && let Some(id) = mem.resolve(h)
                    {
                        let Some(gi) = repo.graph.find_id(id) else {
                            return Err(Ok(not_found(h)));
                        };
                        return render_expand(repo, gi, Lod::L3, mem, track).map_err(Err);
                    }
                    let sel = view::select(repo, p, w, mem);
                    let hint = self
                        .cfg
                        .expand_hint
                        .as_deref()
                        .unwrap_or(render::DEFAULT_EXPAND_HINT);
                    let (view, mut pending) = match render_view(repo, &sel, mem, w, track, hint) {
                        Ok(out) => out,
                        Err(e) => return Err(Err(e)),
                    };
                    if track {
                        mem.last_focus = sel
                            .seeds
                            .iter()
                            .filter(|(_, wt)| *wt >= 0.5)
                            .take(3)
                            .map(|(gi, _)| repo.graph.ids[*gi as usize])
                            .collect();
                        let from = Self::page_start(&view.text, p.cursor);
                        let upto = page_end(&view.text, from);
                        mem.apply_pending(&mut pending, upto);
                        mem.last_view = Some(LastView {
                            params: ViewParams {
                                cursor: None,
                                ..p.clone()
                            },
                            view: view.clone(),
                            pending,
                        });
                    }
                    Ok(view)
                });
                match result {
                    Ok(v) => return Ok(v),
                    Err(Ok(e)) => return Err(e),
                    Err(Err(RenderError::Stale(paths))) => paths,
                }
            };
            if attempts >= 3 {
                return Err(IndexError::Backend(
                    "files changed while the view was being built".into(),
                ));
            }
            let mut guard = Self::write(&slot);
            if let Some(repo) = guard.as_mut() {
                repo.reparse(&stale, &self.fence, WEIGHTS_HASH)?;
            }
        }
    }

    fn expand_now(
        &self,
        root: &RepoRoot,
        p: &ExpandParams,
        s: Option<SessionKey>,
    ) -> Result<ViewText, IndexError> {
        if !self.load_now(root)? {
            return Err(IndexError::Building);
        }
        let slot = self.slot(root);
        let mut attempts = 0;
        loop {
            attempts += 1;
            let stale = {
                let guard = Self::read(&slot);
                let Some(repo) = guard.as_ref() else {
                    return Err(IndexError::Building);
                };
                Self::touch(&slot);
                let node = p.node.trim();
                let result = self.memory.with(s, |mem, track| {
                    mem.begin_call();
                    let found = if node.starts_with('@') {
                        mem.resolve(node).and_then(|id| repo.graph.find_id(id))
                    } else {
                        repo.graph.find_key(node)
                    };
                    let Some(gi) = found else {
                        return Err(Ok(not_found(node)));
                    };
                    render_expand(repo, gi, p.lod, mem, track).map_err(Err)
                });
                match result {
                    Ok(v) => return Ok(v),
                    Err(Ok(e)) => return Err(e),
                    Err(Err(RenderError::Stale(paths))) => paths,
                }
            };
            if attempts >= 3 {
                return Err(IndexError::Backend(
                    "files changed while the node was being read".into(),
                ));
            }
            let mut guard = Self::write(&slot);
            if let Some(repo) = guard.as_mut() {
                repo.reparse(&stale, &self.fence, WEIGHTS_HASH)?;
            }
        }
    }
}

impl Index3d {
    pub fn new(cfg: Index3dConfig, fence: ProcessFence) -> Self {
        Index3d {
            inner: Arc::new(Inner {
                cfg,
                fence,
                repos: Mutex::new(HashMap::new()),
                memory: SessionMemory::default(),
            }),
        }
    }

    pub fn config(&self) -> &Index3dConfig {
        &self.inner.cfg
    }

    pub fn fence(&self) -> &ProcessFence {
        &self.inner.fence
    }

    pub fn forget_epoch(&self, key: SessionKey) {
        self.inner.memory.forget(key);
    }

    pub fn unload_idle(&self, now: Instant) -> usize {
        let slots: Vec<Arc<Slot>> = lock(&self.inner.repos).values().cloned().collect();
        let mut dropped = 0;
        for slot in slots {
            if slot.working.load(Ordering::SeqCst) {
                continue;
            }
            let idle = now.saturating_duration_since(*lock(&slot.last_used));
            if idle < self.inner.cfg.unload_after {
                continue;
            }
            if let Ok(mut guard) = slot.repo.try_write()
                && guard.is_some()
            {
                *guard = None;
                dropped += 1;
            }
        }
        dropped
    }

    pub fn is_loaded(&self, root: &RepoRoot) -> bool {
        let slot = self.inner.slot(root);
        Inner::read(&slot).is_some()
    }

    pub fn stats(&self, root: &RepoRoot) -> Option<Index3dStats> {
        let slot = self.inner.slot(root);
        match slot.repo.try_read() {
            Ok(guard) => guard.as_ref().map(Repo::stats),
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().as_ref().map(Repo::stats),
            Err(std::sync::TryLockError::WouldBlock) => *lock(&slot.cached),
        }
    }

    pub fn link_stats(&self, root: &RepoRoot) -> Option<resolve::LinkStats> {
        let slot = self.inner.slot(root);
        let guard = Inner::read(&slot);
        guard.as_ref().map(|r| r.link)
    }

    pub fn with_repo<R>(&self, root: &RepoRoot, f: impl FnOnce(&Repo) -> R) -> Option<R> {
        let slot = self.inner.slot(root);
        let guard = Inner::read(&slot);
        guard.as_ref().map(f)
    }

    pub fn load_now(&self, root: &RepoRoot) -> Result<bool, IndexError> {
        self.inner.load_now(root)
    }

    pub fn build_now(&self, root: &RepoRoot) -> Result<BuildStats, IndexError> {
        self.inner.build_now(root)
    }

    pub fn sync_now(&self, root: &RepoRoot) -> Result<SyncStats, IndexError> {
        self.inner.sync_now(root).map(|(s, _)| s)
    }

    pub fn sync_report(&self, root: &RepoRoot) -> Result<SyncReport, IndexError> {
        self.inner.sync_now(root).map(|(_, r)| r)
    }

    pub fn view_now(
        &self,
        root: &RepoRoot,
        p: &ViewParams,
        s: Option<SessionKey>,
    ) -> Result<ViewText, IndexError> {
        self.inner.view_now(root, p, s, &self.inner.cfg.weights)
    }

    pub fn expand_now(
        &self,
        root: &RepoRoot,
        p: &ExpandParams,
        s: Option<SessionKey>,
    ) -> Result<ViewText, IndexError> {
        self.inner.expand_now(root, p, s)
    }

    pub fn view_with(
        &self,
        root: &RepoRoot,
        p: &ViewParams,
        s: Option<SessionKey>,
        w: &Weights,
    ) -> Result<ViewText, IndexError> {
        self.inner.view_now(root, p, s, w)
    }
}

impl Index for Index3d {
    fn kind(&self) -> IndexKind {
        IndexKind::Index3d
    }

    fn explore_tool(&self) -> ExploreTool {
        ExploreTool::index3d()
    }

    fn status<'a>(&'a self, root: &'a RepoRoot) -> BoxFuture<'a, Result<DiskState, IndexError>> {
        Box::pin(async move {
            if let Some(stats) = self.stats(root) {
                return Ok(DiskState::Present {
                    files: stats.files as u32,
                    symbols: stats.nodes as u32,
                });
            }
            Ok(
                match Repo::snapshot_state(root.path(), self.inner.cfg.store_dir.as_deref()) {
                    SnapshotState::Missing => DiskState::Absent,
                    SnapshotState::Invalid(reason) => DiskState::Invalid { reason },
                    SnapshotState::Present { files, nodes } => DiskState::Present {
                        files,
                        symbols: nodes,
                    },
                },
            )
        })
    }

    fn build<'a>(
        &'a self,
        root: &'a RepoRoot,
        progress: &'a dyn Progress,
        cancel: &'a CancelToken,
    ) -> BoxFuture<'a, Result<BuildStats, IndexError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(IndexError::Refused("build cancelled".into()));
            }
            progress.report(Some(0), "indexing code");
            let inner = self.inner.clone();
            let root = root.clone();
            let tally = Arc::new(progress::Tally::default());
            let counter = tally.clone();
            let mut work = Box::pin(blocking(move || {
                progress::counted(counter, || inner.build_now(&root))
            }));
            let stats = loop {
                tokio::select! {
                    done = &mut work => break done,
                    () = tokio::time::sleep(Duration::from_millis(100)) => {
                        if let Some((done, total)) = tally.read() {
                            progress.files(done, total);
                        }
                    }
                }
            }??;
            progress.report(Some(100), "index ready");
            Ok(stats)
        })
    }

    fn sync<'a>(
        &'a self,
        root: &'a RepoRoot,
        cancel: &'a CancelToken,
    ) -> BoxFuture<'a, Result<SyncStats, IndexError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(IndexError::Refused("sync cancelled".into()));
            }
            let inner = self.inner.clone();
            let root = root.clone();
            let (stats, _) = blocking(move || inner.sync_now(&root)).await??;
            Ok(stats)
        })
    }

    fn explore<'a>(
        &'a self,
        root: &'a RepoRoot,
        query: &'a ExploreQuery,
    ) -> BoxFuture<'a, Result<Explored, IndexError>> {
        Box::pin(async move {
            let params = ViewParams::new(query.clone(), Vec::new(), None, None)
                .map_err(|e| IndexError::Refused(e.to_string()))?;
            let view = self.view(root, &params, None).await?;
            Ok(Explored::new(view.text, view.stale))
        })
    }

    fn view<'a>(
        &'a self,
        root: &'a RepoRoot,
        p: &'a ViewParams,
        s: Option<SessionKey>,
    ) -> BoxFuture<'a, Result<ViewText, IndexError>> {
        Box::pin(async move {
            let inner = self.inner.clone();
            let root = root.clone();
            let p = p.clone();
            blocking(move || inner.view_now(&root, &p, s, &inner.cfg.weights)).await?
        })
    }

    fn symbols<'a>(
        &'a self,
        root: &'a RepoRoot,
        query: &'a str,
        limit: u32,
        offset: u32,
    ) -> BoxFuture<'a, Result<SymbolPage, IndexError>> {
        Box::pin(async move {
            let inner = self.inner.clone();
            let root = root.clone();
            let query = query.to_owned();
            blocking(move || {
                if !inner.load_now(&root)? {
                    return Err(IndexError::Building);
                }
                let slot = inner.slot(&root);
                Inner::touch(&slot);
                let guard = Inner::read(&slot);
                let repo = guard.as_ref().ok_or(IndexError::Building)?;
                Ok(symbols::find(repo, &query, limit as usize, offset as usize))
            })
            .await?
        })
    }

    fn expand<'a>(
        &'a self,
        root: &'a RepoRoot,
        p: &'a ExpandParams,
        s: Option<SessionKey>,
    ) -> BoxFuture<'a, Result<ViewText, IndexError>> {
        Box::pin(async move {
            let inner = self.inner.clone();
            let root = root.clone();
            let p = p.clone();
            blocking(move || inner.expand_now(&root, &p, s)).await?
        })
    }
}
