//! Indexing service: the one owner of queueing, freshness, debounce, backend swaps and
//! derived per-project phase. Backends stay dumb; callers never sequence ensure/sync/explore.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use forge_core::index::{
    ExpandParams, ExploreQuery, Explored, IndexError, IndexKind, IndexPhase, IndexView, RepoRoot,
    SessionKey, SymbolPage, ViewParams, ViewText,
};
use forge_core::{ProjectId, now_ms};

use crate::dirty::{Debounce, Fingerprint, fingerprint};
use crate::queue::{Job, JobKind, JobQueue};
use crate::{CancelToken, DiskState, Index, Progress};

/// Receives derived phase changes. Implementations publish them onto the daemon hub.
pub trait IndexEvents: Send + Sync {
    /// Emit one phase. Events are ordered by the service's emission order.
    fn emit<'a>(&'a self, project: ProjectId, phase: &'a IndexPhase) -> crate::BoxFuture<'a, ()>;
}

pub struct NoIndexEvents;

impl IndexEvents for NoIndexEvents {
    fn emit<'a>(&'a self, _project: ProjectId, _phase: &'a IndexPhase) -> crate::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

/// A held object that marks daemon work as busy while an index job runs.
pub trait Held: Send + Sync {}
impl<T: Send + Sync> Held for T {}

/// Factory for daemon busy guards without making forge-index depend on forge-daemon.
pub trait Busy: Send + Sync {
    /// Hold one unit of busy work until the returned object drops.
    fn guard(&self) -> Box<dyn Held>;
}

#[derive(Debug, Clone)]
pub struct ServiceConfig {
    pub auto: bool,
    pub poll_interval: Duration,
    /// Quiet period before a dirty project syncs.
    pub debounce_quiet: Duration,
    /// Maximum delay after the first change.
    pub debounce_cap: Duration,
    /// How long explore waits for a freshness sync.
    pub explore_sync_bound: Duration,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        ServiceConfig {
            auto: true,
            poll_interval: Duration::from_secs(2),
            debounce_quiet: Duration::from_secs(2),
            debounce_cap: Duration::from_secs(30),
            explore_sync_bound: Duration::from_secs(5),
        }
    }
}

#[derive(Debug)]
struct Entry {
    root: RepoRoot,
    baseline: Option<Fingerprint>,
    seen: Option<Fingerprint>,
    debounce: Debounce,
    dirty_since_ms: Option<i64>,
    failed: Option<String>,
    disk: Option<DiskState>,
    running: Option<JobKind>,
    cancel: Option<CancelToken>,
    last_success_ms: Option<i64>,
    last_phase: Option<IndexPhase>,
    read: Arc<Tally>,
}

impl Entry {
    fn new(root: RepoRoot, config: &ServiceConfig) -> Self {
        Entry {
            root,
            baseline: None,
            seen: None,
            debounce: Debounce::new(config.debounce_quiet, config.debounce_cap),
            dirty_since_ms: None,
            failed: None,
            disk: None,
            running: None,
            cancel: None,
            last_success_ms: None,
            last_phase: None,
            read: Arc::default(),
        }
    }
}

#[derive(Debug, Default)]
struct Tally(Mutex<Option<(u32, u32)>>);

impl Tally {
    fn get(&self) -> Option<(u32, u32)> {
        self.0.lock().ok().and_then(|files| *files)
    }

    fn set(&self, value: Option<(u32, u32)>) {
        if let Ok(mut files) = self.0.lock() {
            *files = value;
        }
    }
}

impl Progress for Tally {
    fn report(&self, _pct: Option<u8>, _message: &str) {}

    fn files(&self, done: u32, total: u32) {
        self.set(Some((done, total)));
    }
}

struct Inner {
    backend: RwLock<Arc<dyn Index>>,
    entries: Mutex<HashMap<ProjectId, Entry>>,
    queue: Mutex<JobQueue>,
    wake: tokio::sync::Notify,
    shutdown: AtomicBool,
    auto: AtomicBool,
    events: Arc<dyn IndexEvents>,
    busy: Option<Arc<dyn Busy>>,
    config: ServiceConfig,
    job_lock: tokio::sync::Mutex<()>,
}

/// Cloneable service handle. Construction starts one worker and one polling task on the
/// current tokio runtime.
#[derive(Clone)]
pub struct IndexService {
    inner: Arc<Inner>,
}

impl IndexService {
    /// Start the service. `backend` is normally `NoIndex` until an install is recorded.
    pub fn new(
        backend: Arc<dyn Index>,
        events: Arc<dyn IndexEvents>,
        busy: Option<Arc<dyn Busy>>,
        config: ServiceConfig,
    ) -> Self {
        let auto = config.auto;
        let inner = Arc::new(Inner {
            backend: RwLock::new(backend),
            entries: Mutex::new(HashMap::new()),
            queue: Mutex::new(JobQueue::default()),
            wake: tokio::sync::Notify::new(),
            shutdown: AtomicBool::new(false),
            auto: AtomicBool::new(auto),
            events,
            busy,
            config,
            job_lock: tokio::sync::Mutex::new(()),
        });
        {
            let worker_inner = Arc::clone(&inner);
            tokio::spawn(async move { worker(worker_inner).await });
        }
        {
            let poll_inner = Arc::clone(&inner);
            tokio::spawn(async move { poller(poll_inner).await });
        }
        IndexService { inner }
    }

    pub fn auto(&self) -> bool {
        self.inner.auto.load(Ordering::SeqCst)
    }

    /// Change automatic indexing and re-emit phases.
    pub async fn set_auto(&self, auto: bool) {
        self.inner.auto.store(auto, Ordering::SeqCst);
        let projects = self.projects();
        for project in projects {
            self.emit_phase(project).await;
        }
    }

    /// Register an opened project and converge its index if automatic indexing is on.
    pub async fn ensure(&self, project: ProjectId, root: RepoRoot) -> Result<(), IndexError> {
        let kind = self.backend_kind();
        {
            let mut entries = lock(&self.inner.entries)?;
            entries
                .entry(project)
                .or_insert_with(|| Entry::new(root.clone(), &self.inner.config))
                .root = root.clone();
        }
        if kind == IndexKind::CodeGraph {
            let _ = crate::gitignore::ensure(&root)?;
        }
        if kind == IndexKind::Index3d {
            let _ = crate::gitignore::ensure_index3d(&root);
        }
        let state = self.backend().status(&root).await?;
        let needs_baseline = lock(&self.inner.entries)?
            .get(&project)
            .is_some_and(|entry| entry.baseline.is_none());
        let baseline = if needs_baseline {
            fingerprint_blocking(root.path().to_path_buf()).await
        } else {
            None
        };
        {
            let mut entries = lock(&self.inner.entries)?;
            if let Some(entry) = entries.get_mut(&project) {
                entry.disk = Some(state.clone());
                if entry.baseline.is_none() {
                    entry.baseline = baseline;
                }
            }
        }
        if self.auto() && kind != IndexKind::None {
            match state {
                DiskState::Absent | DiskState::Invalid { .. } => {
                    self.enqueue(project, JobKind::Build)?
                }
                DiskState::Present { .. } => self.enqueue(project, JobKind::Sync)?,
            }
        }
        self.emit_phase(project).await;
        Ok(())
    }

    /// Explicit refresh. This works even when automatic indexing is off.
    pub async fn refresh(&self, project: ProjectId, full: bool) -> Result<(), IndexError> {
        if !lock(&self.inner.entries)?.contains_key(&project) {
            return Err(IndexError::Refused("project has not been opened".into()));
        }
        self.enqueue(project, if full { JobKind::Build } else { JobKind::Sync })?;
        self.emit_phase(project).await;
        Ok(())
    }

    /// Replace the backend after install and reconcile every already-open project.
    pub async fn set_backend(&self, backend: Arc<dyn Index>) -> Result<(), IndexError> {
        *self
            .inner
            .backend
            .write()
            .map_err(|_| IndexError::Backend("backend lock poisoned".into()))? = backend;
        let projects = self.projects();
        for project in projects {
            let root = lock(&self.inner.entries)?
                .get(&project)
                .map(|entry| entry.root.clone());
            if let Some(root) = root {
                self.ensure(project, root).await?;
            }
        }
        Ok(())
    }

    pub fn view(&self) -> IndexView {
        let backend = self.backend();
        let kind = backend.kind();
        let auto = self.auto();
        let projects = self
            .inner
            .entries
            .lock()
            .map(|entries| {
                entries
                    .iter()
                    .map(|(project, entry)| {
                        (*project, derive_phase_for(&self.inner, *project, entry))
                    })
                    .collect()
            })
            .unwrap_or_default();
        IndexView {
            backend: kind,
            version: None,
            auto,
            codegraph_installed: kind == IndexKind::CodeGraph,
            projects,
            backends: Vec::new(),
            details: Vec::new(),
        }
    }

    pub fn scanned_files(&self, project: ProjectId) -> Option<u64> {
        let entries = self.inner.entries.lock().ok()?;
        entries.get(&project)?.baseline.map(|seen| seen.files())
    }

    /// Explore one project's index, synchronizing first when cheap enough.
    pub async fn explore(
        &self,
        project: ProjectId,
        query: &ExploreQuery,
    ) -> Result<Explored, IndexError> {
        let (backend, root, stale) = self.fresh(project).await?;
        let mut answer = backend.explore(&root, query).await?;
        answer.stale = answer.stale || stale;
        Ok(answer)
    }

    pub async fn symbols(
        &self,
        project: ProjectId,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SymbolPage, IndexError> {
        let (backend, root, _) = self.fresh(project).await?;
        backend.symbols(&root, query, limit, offset).await
    }

    pub async fn view_around(
        &self,
        project: ProjectId,
        params: &ViewParams,
        session: Option<SessionKey>,
    ) -> Result<ViewText, IndexError> {
        let (backend, root, stale) = self.fresh(project).await?;
        let mut answer = backend.view(&root, params, session).await?;
        answer.stale = answer.stale || stale;
        Ok(answer)
    }

    pub async fn expand(
        &self,
        project: ProjectId,
        params: &ExpandParams,
        session: Option<SessionKey>,
    ) -> Result<ViewText, IndexError> {
        let (backend, root, stale) = self.fresh(project).await?;
        let mut answer = backend.expand(&root, params, session).await?;
        answer.stale = answer.stale || stale;
        Ok(answer)
    }

    async fn fresh(
        &self,
        project: ProjectId,
    ) -> Result<(Arc<dyn Index>, RepoRoot, bool), IndexError> {
        let backend = self.backend();
        if backend.kind() == IndexKind::None {
            return Err(IndexError::NotInstalled);
        }
        let (root, building, dirty, never_built, failed) = {
            let entries = lock(&self.inner.entries)?;
            let entry = entries
                .get(&project)
                .ok_or_else(|| IndexError::Refused("project has not been opened".into()))?;
            (
                entry.root.clone(),
                entry.running == Some(JobKind::Build)
                    || lock(&self.inner.queue)?.queued(project) == Some(JobKind::Build),
                entry.dirty_since_ms.is_some(),
                !matches!(entry.disk, Some(DiskState::Present { .. })),
                entry.failed.clone(),
            )
        };
        if building {
            return Err(IndexError::Building);
        }
        if never_built {
            if let Some(message) = failed {
                return Err(IndexError::Backend(format!(
                    "the index could not be built: {message}; use search and file reads, or rebuild it from the index chip"
                )));
            }
            self.enqueue(project, JobKind::Build)?;
            self.emit_phase(project).await;
            return Err(IndexError::Building);
        }
        let mut stale = false;
        if dirty {
            let running = {
                let entries = lock(&self.inner.entries)?;
                entries.get(&project).and_then(|entry| entry.running)
            };
            if running.is_none() {
                let token = CancelToken::new();
                let service = self.clone();
                let (job_root, job_token) = (root.clone(), token.clone());
                let sync = tokio::spawn(async move {
                    service
                        .perform_job(project, job_root, JobKind::Sync, job_token)
                        .await
                });
                if tokio::time::timeout(self.inner.config.explore_sync_bound, sync)
                    .await
                    .is_err()
                {
                    token.cancel();
                    stale = true;
                }
            } else {
                stale = true;
            }
        }
        Ok((backend, root, stale))
    }

    /// Mark a project dirty from an external change signal.
    pub async fn mark_dirty(&self, project: ProjectId) -> Result<(), IndexError> {
        let now = Instant::now();
        let mut should_queue = false;
        {
            let mut entries = lock(&self.inner.entries)?;
            if let Some(entry) = entries.get_mut(&project) {
                entry.dirty_since_ms.get_or_insert(now_ms());
                entry.debounce.changed(now);
                should_queue = entry.debounce.due(now);
                if should_queue {
                    entry.debounce.clear();
                }
            }
        }
        if should_queue && self.auto() {
            self.enqueue(project, JobKind::Sync)?;
        }
        self.emit_phase(project).await;
        Ok(())
    }

    async fn note_fingerprint(
        &self,
        project: ProjectId,
        current: Fingerprint,
    ) -> Result<(), IndexError> {
        let now = Instant::now();
        let mut due = false;
        {
            let mut entries = lock(&self.inner.entries)?;
            if let Some(entry) = entries.get_mut(&project) {
                if entry.seen != Some(current) {
                    entry.seen = Some(current);
                    entry.dirty_since_ms.get_or_insert(now_ms());
                    entry.debounce.changed(now);
                }
                due = entry.debounce.due(now);
                if due {
                    entry.debounce.clear();
                }
            }
        }
        if due && self.auto() {
            self.enqueue(project, JobKind::Sync)?;
        }
        self.emit_phase(project).await;
        Ok(())
    }

    /// A turn ended; reconcile every open project.
    pub async fn note_turn_end(&self) -> Result<(), IndexError> {
        if !self.auto() || self.backend_kind() == IndexKind::None {
            return Ok(());
        }
        for project in self.projects() {
            {
                let mut entries = lock(&self.inner.entries)?;
                if let Some(entry) = entries.get_mut(&project) {
                    entry.dirty_since_ms.get_or_insert(now_ms());
                }
            }
            self.enqueue(project, JobKind::Sync)?;
            self.emit_phase(project).await;
        }
        Ok(())
    }

    /// Close a project: remove queued work and cooperatively cancel running work.
    pub async fn close_project(&self, project: ProjectId) -> Result<(), IndexError> {
        let token = {
            let mut entries = lock(&self.inner.entries)?;
            entries.remove(&project).and_then(|entry| entry.cancel)
        };
        lock(&self.inner.queue)?.remove_project(project);
        if let Some(token) = token {
            token.cancel();
        }
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Shutdown the service and cooperatively cancel running work. Repeated calls are no-ops.
    pub async fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        if let Ok(mut entries) = self.inner.entries.lock() {
            for entry in entries.values_mut() {
                if let Some(token) = &entry.cancel {
                    token.cancel();
                }
            }
        }
        self.inner.wake.notify_waiters();
    }

    fn projects(&self) -> Vec<ProjectId> {
        self.inner
            .entries
            .lock()
            .map(|entries| entries.keys().copied().collect())
            .unwrap_or_default()
    }

    fn backend(&self) -> Arc<dyn Index> {
        self.inner
            .backend
            .read()
            .map(|backend| Arc::clone(&backend))
            .unwrap_or_else(|_| Arc::new(crate::NoIndex))
    }

    fn backend_kind(&self) -> IndexKind {
        self.backend().kind()
    }

    fn enqueue(&self, project: ProjectId, kind: JobKind) -> Result<(), IndexError> {
        let changed = lock(&self.inner.queue)?.push(project, kind).1;
        if changed {
            self.inner.wake.notify_one();
        }
        Ok(())
    }

    async fn emit_phase(&self, project: ProjectId) {
        let phase = {
            let entries = match self.inner.entries.lock() {
                Ok(entries) => entries,
                Err(_) => return,
            };
            entries
                .get(&project)
                .map(|entry| derive_phase_for(&self.inner, project, entry))
        };
        let Some(phase) = phase else { return };
        let changed = {
            let mut entries = match self.inner.entries.lock() {
                Ok(entries) => entries,
                Err(_) => return,
            };
            let Some(entry) = entries.get_mut(&project) else {
                return;
            };
            if entry.last_phase.as_ref() == Some(&phase) {
                false
            } else {
                entry.last_phase = Some(phase.clone());
                true
            }
        };
        if changed {
            self.inner.events.emit(project, &phase).await;
        }
    }

    async fn perform_job(
        &self,
        project: ProjectId,
        root: RepoRoot,
        kind: JobKind,
        token: CancelToken,
    ) -> Result<(), IndexError> {
        let _one_job = self.inner.job_lock.lock().await;
        {
            let mut entries = lock(&self.inner.entries)?;
            if let Some(entry) = entries.get_mut(&project) {
                entry.running = Some(kind);
                entry.cancel = Some(token.clone());
            }
        }
        self.emit_phase(project).await;
        let _busy = self.inner.busy.as_ref().map(|busy| busy.guard());
        let backend = self.backend();
        let progress = lock(&self.inner.entries)?
            .get(&project)
            .map(|entry| Arc::clone(&entry.read))
            .unwrap_or_default();
        progress.set(None);
        let before = fingerprint_blocking(root.path().to_path_buf()).await;
        let result = match kind {
            JobKind::Build => {
                let mut build = backend.build(&root, progress.as_ref(), &token);
                loop {
                    tokio::select! {
                        done = &mut build => break done.map(|stats| (stats.files, stats.symbols)),
                        () = tokio::time::sleep(Duration::from_millis(250)) => {
                            self.emit_phase(project).await;
                        }
                    }
                }
            }
            JobKind::Sync => backend
                .sync(&root, &token)
                .await
                .map(|stats| (stats.files, stats.symbols)),
        };
        {
            let mut entries = lock(&self.inner.entries)?;
            if let Some(entry) = entries.get_mut(&project) {
                entry.running = None;
                entry.cancel = None;
                match result {
                    Ok((files, symbols)) => {
                        entry.disk = Some(DiskState::Present { files, symbols });
                        entry.failed = None;
                        entry.dirty_since_ms = None;
                        entry.debounce.clear();
                        entry.baseline = before;
                        entry.seen = before;
                        entry.last_success_ms = Some(now_ms());
                    }
                    Err(ref err) => {
                        entry.failed = Some(err.to_string());
                    }
                }
            }
        }
        self.emit_phase(project).await;
        result.map(|_| ())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, IndexError> {
    mutex
        .lock()
        .map_err(|_| IndexError::Backend("index service lock poisoned".into()))
}

fn derive_phase_for(inner: &Inner, project: ProjectId, entry: &Entry) -> IndexPhase {
    let queued = inner
        .queue
        .lock()
        .ok()
        .and_then(|queue| queue.queued(project));
    let phase = derive_phase(
        inner
            .backend
            .read()
            .map(|backend| backend.kind())
            .unwrap_or(IndexKind::None),
        inner.auto.load(Ordering::SeqCst),
        entry.disk.as_ref(),
        queued,
        entry.running,
        entry.dirty_since_ms,
        entry.failed.as_deref(),
        entry.last_success_ms,
    );
    match phase {
        IndexPhase::Building { pct, .. } => IndexPhase::Building {
            pct,
            files: entry.read.get(),
        },
        other => other,
    }
}

/// Pure phase derivation, table-tested and shared by service and tests.
#[allow(clippy::too_many_arguments)]
pub fn derive_phase(
    backend: IndexKind,
    auto: bool,
    disk: Option<&DiskState>,
    queued: Option<JobKind>,
    running: Option<JobKind>,
    dirty_since_ms: Option<i64>,
    failed: Option<&str>,
    last_success_ms: Option<i64>,
) -> IndexPhase {
    if backend == IndexKind::None {
        return IndexPhase::NotInstalled;
    }
    match running {
        Some(JobKind::Build) => {
            return IndexPhase::Building {
                pct: None,
                files: None,
            };
        }
        Some(JobKind::Sync) => {
            let files = match disk {
                Some(DiskState::Present { files, .. }) => *files,
                _ => 0,
            };
            return IndexPhase::Syncing { files };
        }
        None => {}
    }
    if queued.is_some() {
        return IndexPhase::Queued;
    }
    if let Some(message) = failed {
        return IndexPhase::Failed {
            message: message.into(),
        };
    }
    if let Some(since_ms) = dirty_since_ms {
        return IndexPhase::Stale { since_ms };
    }
    if !auto {
        return IndexPhase::Off;
    }
    match disk {
        Some(DiskState::Present { files, symbols }) => IndexPhase::Ready {
            files: *files,
            symbols: *symbols,
            synced_ms: last_success_ms.unwrap_or(0),
        },
        _ => IndexPhase::Queued,
    }
}

async fn worker(inner: Arc<Inner>) {
    loop {
        if inner.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let job = inner.queue.lock().ok().and_then(|mut queue| queue.pop());
        let Some(Job { project, kind }) = job else {
            tokio::select! {
                () = inner.wake.notified() => {}
                () = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            continue;
        };
        if inner.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let root = inner
            .entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(&project).map(|entry| entry.root.clone()));
        if let Some(root) = root {
            let service = IndexService {
                inner: Arc::clone(&inner),
            };
            let _ = service
                .perform_job(project, root, kind, CancelToken::new())
                .await;
        }
    }
}

/// The fingerprint walk is blocking file IO: run it on a blocking thread, never on the runtime.
async fn fingerprint_blocking(root: std::path::PathBuf) -> Option<Fingerprint> {
    tokio::task::spawn_blocking(move || fingerprint(&root).ok())
        .await
        .ok()
        .flatten()
}

async fn poller(inner: Arc<Inner>) {
    let mut interval = tokio::time::interval(inner.config.poll_interval);
    loop {
        interval.tick().await;
        if inner.shutdown.load(Ordering::SeqCst) {
            return;
        }
        if !inner.auto.load(Ordering::SeqCst)
            || inner
                .backend
                .read()
                .map(|backend| backend.kind())
                .unwrap_or(IndexKind::None)
                == IndexKind::None
        {
            continue;
        }
        let scan: Vec<(ProjectId, RepoRoot, Option<Fingerprint>)> = inner
            .entries
            .lock()
            .map(|entries| {
                entries
                    .iter()
                    .map(|(project, entry)| (*project, entry.root.clone(), entry.baseline))
                    .collect()
            })
            .unwrap_or_default();
        for (project, root, baseline) in scan {
            let Some(current) = fingerprint_blocking(root.path().to_path_buf()).await else {
                continue;
            };
            if Some(current) == baseline {
                continue;
            }
            let service = IndexService {
                inner: Arc::clone(&inner),
            };
            let _ = service.note_fingerprint(project, current).await;
        }
    }
}
