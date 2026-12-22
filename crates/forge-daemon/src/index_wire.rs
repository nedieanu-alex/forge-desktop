//! Daemon-side wiring for the index service: backend construction from InstallMap, hub events,
//! busy guards, store-backed config, and `IndexCall` dispatch.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use forge_core::index::{
    BenchRow, ExpandParams, ExploreQuery, Explored, IndexCall, IndexError, IndexKind, IndexPhase,
    IndexReply, IndexView, RepoRoot, SessionKey, SymbolPage, ViewParams, ViewText,
};
use forge_core::ipc_index::IndexResponse;
use forge_core::{NewEvent, ProjectId, SessionId, Topic};
use forge_index::install::{InstallOptions, install_codegraph, install_plan, locate_binary};
use forge_index::service::{Busy, Held, IndexEvents, IndexService};
use forge_index::{CodeGraph, Index, InstalledBinary, NoIndex};
use forge_index3d::{Index3d, Index3dConfig, Index3dStats};
use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;
use forge_paths::install_map::{InstallMap, InstalledBy};
use forge_store::Store;

use crate::BusyCounter;
use crate::hub::{EventHub, blocking};

pub struct HubIndexEvents {
    hub: Arc<EventHub>,
}

impl HubIndexEvents {
    pub fn new(hub: Arc<EventHub>) -> Self {
        HubIndexEvents { hub }
    }
}

impl IndexEvents for HubIndexEvents {
    fn emit<'a>(
        &'a self,
        project: ProjectId,
        phase: &'a forge_core::index::IndexPhase,
    ) -> forge_index::BoxFuture<'a, ()> {
        Box::pin(async move {
            let event = NewEvent {
                topic: Topic::project(project),
                kind: "index.phase".into(),
                payload: serde_json::json!({
                    "project": project,
                    "phase": phase,
                }),
            };
            if let Err(err) = self.hub.publish(event).await {
                tracing::warn!(%err, "index phase event could not be published");
            }
        })
    }
}

pub trait Resident: Send + Sync {
    fn unload_idle(&self, now: Instant) -> usize;
    fn forget_epoch(&self, key: SessionKey);
    fn stats(&self, root: &RepoRoot) -> Option<Index3dStats>;
}

impl Resident for Index3d {
    fn unload_idle(&self, now: Instant) -> usize {
        Index3d::unload_idle(self, now)
    }

    fn forget_epoch(&self, key: SessionKey) {
        Index3d::forget_epoch(self, key);
    }

    fn stats(&self, root: &RepoRoot) -> Option<Index3dStats> {
        Index3d::stats(self, root)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Primary,
    Index3d,
    Off,
}

struct Placed {
    root: RepoRoot,
    at: Option<Slot>,
}

struct ThirdD {
    service: IndexService,
    resident: Arc<dyn Resident>,
}

pub struct IndexRouter {
    primary: IndexService,
    third: Option<ThirdD>,
    epochs: Mutex<HashMap<SessionId, u32>>,
    projects: Mutex<HashMap<ProjectId, Placed>>,
    moves: tokio::sync::Mutex<()>,
    stopped: AtomicBool,
}

impl IndexRouter {
    pub fn new(primary: IndexService) -> Self {
        IndexRouter {
            primary,
            third: None,
            epochs: Mutex::new(HashMap::new()),
            projects: Mutex::new(HashMap::new()),
            moves: tokio::sync::Mutex::new(()),
            stopped: AtomicBool::new(false),
        }
    }

    pub fn with_index3d(mut self, service: IndexService, resident: Arc<dyn Resident>) -> Self {
        self.third = Some(ThirdD { service, resident });
        self
    }

    pub fn primary(&self) -> &IndexService {
        &self.primary
    }

    pub fn session_key(&self, session: Option<SessionId>) -> Option<SessionKey> {
        let session = session?;
        let epoch = self
            .epochs
            .lock()
            .ok()
            .and_then(|epochs| epochs.get(&session).copied())
            .unwrap_or(0);
        Some(SessionKey { session, epoch })
    }

    pub fn bump_epoch(&self, session: SessionId) {
        let old = {
            let Ok(mut epochs) = self.epochs.lock() else {
                return;
            };
            let epoch = epochs.entry(session).or_insert(0);
            let old = *epoch;
            *epoch = epoch.saturating_add(1);
            old
        };
        if let Some(third) = &self.third {
            third.resident.forget_epoch(SessionKey {
                session,
                epoch: old,
            });
        }
    }

    pub fn end_session(&self, session: SessionId) {
        let epoch = self
            .epochs
            .lock()
            .ok()
            .and_then(|epochs| epochs.get(&session).copied())
            .unwrap_or(0);
        if let Some(third) = &self.third {
            third.resident.forget_epoch(SessionKey { session, epoch });
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub async fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.primary.shutdown().await;
        if let Some(third) = &self.third {
            third.service.shutdown().await;
        }
    }

    pub async fn set_auto(&self, auto: bool) {
        self.primary.set_auto(auto).await;
        if let Some(third) = &self.third {
            third.service.set_auto(auto).await;
        }
    }

    pub async fn note_turn_end(&self) {
        if let Err(err) = self.primary.note_turn_end().await {
            tracing::warn!(%err, "index sync after turn end failed");
        }
        if let Some(third) = &self.third
            && let Err(err) = third.service.note_turn_end().await
        {
            tracing::warn!(%err, "3d index sync after turn end failed");
        }
    }

    pub fn known_projects(&self) -> Vec<ProjectId> {
        let mut known: Vec<ProjectId> = self
            .projects
            .lock()
            .map(|projects| projects.keys().copied().collect())
            .unwrap_or_default();
        for (project, _) in self.primary.view().projects {
            if !known.contains(&project) {
                known.push(project);
            }
        }
        known.sort();
        known
    }

    pub async fn open(&self, store: &Arc<dyn Store>, project: ProjectId, root: RepoRoot) {
        if let Ok(mut projects) = self.projects.lock() {
            projects
                .entry(project)
                .and_modify(|placed| placed.root = root.clone())
                .or_insert(Placed { root, at: None });
        }
        self.place(store, project).await;
    }

    async fn adopt(&self, store: &Arc<dyn Store>, project: ProjectId) {
        if self
            .projects
            .lock()
            .is_ok_and(|projects| projects.contains_key(&project))
        {
            return;
        }
        let Ok(known) = blocking(store, |store| store.projects()).await else {
            return;
        };
        let root = known
            .into_iter()
            .find(|row| row.id == project)
            .and_then(|row| RepoRoot::new(row.root).ok());
        if let Some(root) = root {
            self.open(store, project, root).await;
        }
    }

    async fn place(&self, store: &Arc<dyn Store>, project: ProjectId) -> Option<Slot> {
        let want = match backend_setting(store, project).await {
            IndexKind::None => Slot::Off,
            IndexKind::CodeGraph => Slot::Primary,
            IndexKind::Index3d => Slot::Index3d,
        };
        let _gate = self.moves.lock().await;
        let (root, at) = {
            let projects = self.projects.lock().ok()?;
            let placed = projects.get(&project)?;
            (placed.root.clone(), placed.at)
        };
        if at == Some(want) {
            return Some(want);
        }
        match at {
            Some(Slot::Primary) => {
                let _ = self.primary.close_project(project).await;
            }
            Some(Slot::Index3d) => {
                if let Some(third) = &self.third {
                    let _ = third.service.close_project(project).await;
                }
            }
            Some(Slot::Off) | None => {}
        }
        let ensured = match (want, &self.third) {
            (Slot::Primary, _) => Some(self.primary.ensure(project, root).await),
            (Slot::Index3d, Some(third)) => Some(third.service.ensure(project, root).await),
            (Slot::Index3d, None) | (Slot::Off, _) => None,
        };
        if let Some(Err(err)) = ensured {
            tracing::warn!(%err, "project index ensure failed");
        }
        if let Ok(mut projects) = self.projects.lock()
            && let Some(placed) = projects.get_mut(&project)
        {
            placed.at = Some(want);
        }
        Some(want)
    }

    fn slot_of(&self, project: ProjectId) -> Option<Slot> {
        self.projects
            .lock()
            .ok()
            .and_then(|projects| projects.get(&project).and_then(|placed| placed.at))
    }

    async fn service_for(
        &self,
        store: &Arc<dyn Store>,
        project: ProjectId,
    ) -> Result<&IndexService, IndexError> {
        self.adopt(store, project).await;
        match self.place(store, project).await {
            None | Some(Slot::Primary) => Ok(&self.primary),
            Some(Slot::Index3d) => self
                .third
                .as_ref()
                .map(|third| &third.service)
                .ok_or(IndexError::NotInstalled),
            Some(Slot::Off) => Err(IndexError::NotInstalled),
        }
    }

    pub async fn status(&self, store: &Arc<dyn Store>) -> IndexView {
        for project in self.known_projects() {
            self.place(store, project).await;
        }
        let slots: HashMap<ProjectId, Slot> = self
            .projects
            .lock()
            .map(|projects| {
                projects
                    .iter()
                    .filter_map(|(project, placed)| placed.at.map(|at| (*project, at)))
                    .collect()
            })
            .unwrap_or_default();
        let mut view = self.primary.view();
        view.projects
            .retain(|(project, _)| !matches!(slots.get(project), Some(Slot::Index3d | Slot::Off)));
        if let Some(third) = &self.third {
            view.projects.extend(
                third
                    .service
                    .view()
                    .projects
                    .into_iter()
                    .filter(|(project, _)| slots.get(project) == Some(&Slot::Index3d)),
            );
        }
        for (project, slot) in &slots {
            if *slot == Slot::Off {
                view.projects.push((*project, IndexPhase::NotInstalled));
            }
        }
        view.projects.sort_by_key(|(project, _)| *project);
        view.backends = view
            .projects
            .iter()
            .map(|(project, _)| {
                let kind = match slots.get(project) {
                    Some(Slot::Index3d) => IndexKind::Index3d,
                    Some(Slot::Off) => IndexKind::None,
                    Some(Slot::Primary) | None => IndexKind::CodeGraph,
                };
                (*project, kind)
            })
            .collect();
        view.details = self.stats_lines();
        view.codegraph_installed = view.backend == IndexKind::CodeGraph;
        view.backend = backend_setting(store, ProjectId(0)).await;
        view
    }

    pub fn stats_lines(&self) -> Vec<(ProjectId, String)> {
        let Some(third) = &self.third else {
            return Vec::new();
        };
        let placed: Vec<(ProjectId, RepoRoot)> = self
            .projects
            .lock()
            .map(|projects| {
                projects
                    .iter()
                    .filter(|(_, placed)| placed.at == Some(Slot::Index3d))
                    .map(|(project, placed)| (*project, placed.root.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let phases = third.service.view().projects;
        let mut lines: Vec<(ProjectId, String)> = placed
            .into_iter()
            .filter_map(|(project, root)| {
                let phase = phases.iter().find(|(id, _)| *id == project);
                let line = match phase.map(|(_, phase)| phase) {
                    Some(IndexPhase::Queued | IndexPhase::Building { .. }) => third
                        .service
                        .scanned_files(project)
                        .map(|files| format!("{} files in the project", thousands(files))),
                    _ => third
                        .resident
                        .stats(&root)
                        .map(|stats| stats_line(&stats))
                        .or_else(|| disk_line(&root)),
                };
                line.map(|line| (project, line))
            })
            .collect();
        lines.sort_by_key(|(project, _)| *project);
        lines
    }

    pub async fn refresh(
        &self,
        store: &Arc<dyn Store>,
        project: ProjectId,
        full: bool,
    ) -> Result<(), IndexError> {
        let service = self.service_for(store, project).await?;
        if service.view().backend == IndexKind::None {
            return Err(IndexError::NotInstalled);
        }
        service.refresh(project, full).await
    }

    pub async fn explore(
        &self,
        store: &Arc<dyn Store>,
        project: ProjectId,
        session: Option<SessionId>,
        query: &ExploreQuery,
    ) -> Result<Explored, IndexError> {
        let service = self.service_for(store, project).await?;
        if self.slot_of(project) != Some(Slot::Index3d) {
            return service.explore(project, query).await;
        }
        let params = ViewParams::new(query.clone(), Vec::new(), None, None)
            .map_err(|err| IndexError::Refused(err.to_string()))?;
        let view = service
            .view_around(project, &params, self.session_key(session))
            .await?;
        Ok(Explored::new(view.text, view.stale))
    }

    pub async fn view(
        &self,
        store: &Arc<dyn Store>,
        project: ProjectId,
        session: Option<SessionId>,
        params: &ViewParams,
    ) -> Result<ViewText, IndexError> {
        self.service_for(store, project)
            .await?
            .view_around(project, params, self.session_key(session))
            .await
    }

    pub async fn symbols(
        &self,
        store: &Arc<dyn Store>,
        project: ProjectId,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SymbolPage, IndexError> {
        let service = self.service_for(store, project).await?;
        if self.slot_of(project) != Some(Slot::Index3d) {
            return Err(IndexError::Refused(
                forge_index::SYMBOLS_NEED_INDEX3D.into(),
            ));
        }
        service.symbols(project, query, limit, offset).await
    }

    pub async fn expand(
        &self,
        store: &Arc<dyn Store>,
        project: ProjectId,
        session: Option<SessionId>,
        params: &ExpandParams,
    ) -> Result<ViewText, IndexError> {
        self.service_for(store, project)
            .await?
            .expand(project, params, self.session_key(session))
            .await
    }

    pub async fn tick(&self, store: &Arc<dyn Store>) -> usize {
        for project in self.known_projects() {
            self.place(store, project).await;
        }
        self.third
            .as_ref()
            .map_or(0, |third| third.resident.unload_idle(Instant::now()))
    }

    pub async fn bench_reports(&self, data: &DataDir) -> Vec<BenchRow> {
        let root = data.root().to_path_buf();
        tokio::task::spawn_blocking(move || {
            bench_rows(
                &root,
                forge_core::bench_verdict::LATEST.into_iter().collect(),
            )
        })
        .await
        .unwrap_or_default()
    }
}

pub fn bind_caller_session(call: IndexCall, actor: Option<SessionId>) -> IndexCall {
    match call {
        IndexCall::View {
            project, params, ..
        } => IndexCall::View {
            project,
            session: actor,
            params,
        },
        IndexCall::Expand {
            project, params, ..
        } => IndexCall::Expand {
            project,
            session: actor,
            params,
        },
        other @ (IndexCall::Status
        | IndexCall::InstallPlan { .. }
        | IndexCall::Install { .. }
        | IndexCall::Refresh { .. }
        | IndexCall::SetAuto { .. }
        | IndexCall::Explore { .. }
        | IndexCall::Symbols { .. }
        | IndexCall::BenchReports) => other,
    }
}

pub(crate) async fn backend_setting(store: &Arc<dyn Store>, project: ProjectId) -> IndexKind {
    let Some(spec) = forge_core::settings::setting(forge_core::settings::INDEX_BACKEND) else {
        return IndexKind::DEFAULT;
    };
    let Ok(rows) = blocking(store, move |store| store.settings_rows(project)).await else {
        return IndexKind::DEFAULT;
    };
    let layer = |owner: i64| {
        rows.iter()
            .find(|(layer, key, _, _)| *layer == owner && key == spec.key)
            .and_then(|(_, _, json, _)| serde_json::from_str::<serde_json::Value>(json).ok())
    };
    let (value, _) =
        forge_core::settings::resolve(spec, layer(0).as_ref(), layer(project.0).as_ref());
    IndexKind::from_setting(value.as_str())
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (at, ch) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024)
}

fn disk_line(root: &RepoRoot) -> Option<String> {
    let dir = forge_paths::project::ProjectDirs::open(root.path())
        .ok()?
        .index();
    let bytes: u64 = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != ".gitignore")
        .filter_map(|entry| entry.metadata().ok())
        .filter(std::fs::Metadata::is_file)
        .map(|meta| meta.len())
        .sum();
    (bytes > 0).then(|| format!("{} MB on disk", megabytes(bytes)))
}

fn stats_line(stats: &Index3dStats) -> String {
    format!(
        "{} symbols · {} files · {} MB on disk · {} MB in memory",
        thousands(stats.nodes),
        thousands(stats.files),
        megabytes(stats.disk_bytes),
        megabytes(stats.est_heap_bytes)
    )
}

const BENCH_MAX_FILES: usize = 200;
const BENCH_MAX_ROWS: usize = 50;
const BENCH_MAX_BYTES: u64 = 4 * 1024 * 1024;
const BENCH_NAME_MAX: usize = 64;
const BENCH_TEXT_MAX: usize = 64;

fn plain(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    cleaned.trim().chars().take(max).collect()
}

fn date_of(text: &str) -> Option<String> {
    let head: String = text.chars().take(10).collect();
    let bytes = head.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    shaped.then_some(head)
}

fn bench_row(name: &str, file: &str, len: u64, json: Option<&serde_json::Value>) -> BenchRow {
    let meta = json.and_then(|value| value.get("meta"));
    let text = |key: &str| {
        meta.and_then(|meta| meta.get(key))
            .and_then(serde_json::Value::as_str)
            .map(|text| plain(text, BENCH_TEXT_MAX))
            .filter(|text| !text.is_empty())
    };
    let date = text("date")
        .and_then(|date| date_of(&date))
        .or_else(|| date_of(name))
        .unwrap_or_else(|| "unknown".to_owned());
    let runs = json
        .and_then(|value| value.get("runs"))
        .and_then(serde_json::Value::as_array);
    let tasks = runs.map_or(0, |runs| {
        runs.iter()
            .filter_map(|run| run.get("task_id").and_then(serde_json::Value::as_str))
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    });
    let per_task = meta
        .and_then(|meta| meta.get("runs"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let headline = if json.is_some() {
        format!(
            "{} measured runs over {} tasks",
            runs.map_or(0, Vec::len),
            tasks
        )
    } else if len > BENCH_MAX_BYTES {
        "file is larger than 4 MiB and was not read".to_owned()
    } else {
        "file is not a readable report".to_owned()
    };
    BenchRow {
        date,
        name: plain(name, BENCH_NAME_MAX),
        synthetic: meta
            .and_then(|meta| meta.get("synthetic"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        engine: text("engine").unwrap_or_else(|| "unknown".to_owned()),
        model: text("model"),
        runs: u8::try_from(per_task).unwrap_or(u8::MAX),
        tasks: u16::try_from(tasks).unwrap_or(u16::MAX),
        verdict: None,
        headline,
        path: format!("bench/reports/{}", plain(file, BENCH_NAME_MAX * 2)),
    }
}

pub fn bench_rows(data_root: &Path, compiled: Vec<BenchRow>) -> Vec<BenchRow> {
    let dir = data_root.join("bench").join("reports");
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut names: Vec<(String, std::fs::DirEntry)> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| {
                let file = entry.file_name().into_string().ok()?;
                let stem = file.strip_suffix(".json")?;
                if stem.is_empty() {
                    return None;
                }
                Some((file, entry))
            })
            .collect();
        names.sort_by(|a, b| b.0.cmp(&a.0));
        let files: Vec<(String, u64)> = names
            .into_iter()
            .take(BENCH_MAX_FILES)
            .filter_map(|(file, entry)| Some((file, entry.metadata().ok()?.len())))
            .collect();
        for (file, len) in files.into_iter().take(BENCH_MAX_ROWS) {
            let name = file.strip_suffix(".json").unwrap_or(&file).to_owned();
            let json = (len <= BENCH_MAX_BYTES)
                .then(|| std::fs::read(dir.join(&file)).ok())
                .flatten()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
            rows.push(bench_row(&name, &file, len, json.as_ref()));
        }
    }
    for row in compiled {
        if !rows.iter().any(|known| known.path == row.path) {
            rows.push(row);
        }
    }
    rows
}

/// Adapts the daemon busy counter to forge-index without a crate dependency cycle.
pub struct DaemonIndexBusy {
    busy: BusyCounter,
}

impl DaemonIndexBusy {
    pub fn new(busy: BusyCounter) -> Self {
        DaemonIndexBusy { busy }
    }
}

impl Busy for DaemonIndexBusy {
    fn guard(&self) -> Box<dyn Held> {
        Box::new(self.busy.guard())
    }
}

/// Construct the installed backend, or `NoIndex`. This performs no network IO and never
/// installs anything.
pub fn initial_backend(data: &DataDir) -> Arc<dyn Index> {
    let Ok(map) = InstallMap::open(data) else {
        return Arc::new(NoIndex);
    };
    let Some(record) = map
        .list()
        .iter()
        .rev()
        .find(|entry| entry.name == "codegraph")
    else {
        return Arc::new(NoIndex);
    };
    backend_from_install(&record.path, data).unwrap_or_else(|| Arc::new(NoIndex))
}

pub fn index3d_backend(data: &DataDir) -> Option<Arc<dyn Index>> {
    index3d_parts(data).map(|(backend, _)| backend)
}

pub fn index3d_parts(data: &DataDir) -> Option<(Arc<dyn Index>, Arc<dyn Resident>)> {
    let fence = ProcessFence::for_data(data).ok()?;
    let engine = Arc::new(Index3d::new(Index3dConfig::default(), fence));
    Some((engine.clone(), engine))
}

fn backend_from_install(path: &Path, data: &DataDir) -> Option<Arc<dyn Index>> {
    let binary = locate_binary(path)?;
    let binary = InstalledBinary::new(binary).ok()?;
    let fence = ProcessFence::for_data(data).ok()?;
    Some(Arc::new(CodeGraph::new(binary, fence)))
}

fn backend_error(err: impl std::fmt::Display) -> IndexError {
    IndexError::Backend(err.to_string())
}

/// Handle one additive index IPC call. Install is explicit and uses the user-chosen folder;
/// every other call performs no download.
pub async fn handle_index(
    router: &IndexRouter,
    store: &Arc<dyn Store>,
    data: &DataDir,
    call: IndexCall,
) -> IndexResponse {
    handle_index_scoped(router, store, data, call, None).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExploreScope {
    pub project: ProjectId,
    pub session: SessionId,
}

/// Handle one index call with the project already resolved from a turn capability.
/// `None` keeps the user-actor single-open-project rule.
pub async fn handle_index_scoped(
    router: &IndexRouter,
    store: &Arc<dyn Store>,
    data: &DataDir,
    call: IndexCall,
    scope: Option<ExploreScope>,
) -> IndexResponse {
    let service = router.primary();
    let result = match call {
        IndexCall::Status => Ok(IndexReply::View {
            view: router.status(store).await,
        }),
        IndexCall::View {
            project,
            session,
            params,
        } => router
            .view(store, project, session, &params)
            .await
            .map(|view| IndexReply::Viewed { view }),
        IndexCall::Expand {
            project,
            session,
            params,
        } => router
            .expand(store, project, session, &params)
            .await
            .map(|view| IndexReply::Viewed { view }),
        IndexCall::Symbols {
            project,
            query,
            limit,
            offset,
        } => router
            .symbols(store, project, &query, limit, offset)
            .await
            .map(|symbols| IndexReply::Symbols { symbols }),
        IndexCall::BenchReports => Ok(IndexReply::Bench {
            rows: router.bench_reports(data).await,
        }),
        IndexCall::InstallPlan { dest } => install_plan(dest).map(|plan| IndexReply::Plan { plan }),
        IndexCall::Install {
            dest,
            version,
            c_confirmed,
        } => {
            let outcome = install_codegraph(
                data,
                InstallOptions {
                    dest,
                    version,
                    c_confirmed,
                    installed_by: InstalledBy::Forge,
                },
            )
            .await;
            match outcome {
                Ok(outcome) => {
                    let backend = InstalledBinary::new(outcome.binary)
                        .ok()
                        .and_then(|binary| {
                            ProcessFence::for_data(data)
                                .ok()
                                .map(|fence| (binary, fence))
                        })
                        .map(|(binary, fence)| {
                            Arc::new(CodeGraph::new(binary, fence)) as Arc<dyn Index>
                        });
                    match backend {
                        Some(backend) => match service.set_backend(backend).await {
                            Ok(()) => Ok(IndexReply::Installed {
                                view: service.view(),
                            }),
                            Err(err) => Err(err),
                        },
                        None => Err(IndexError::Backend(
                            "installed CodeGraph binary could not be validated".into(),
                        )),
                    }
                }
                Err(err) => Err(err),
            }
        }
        IndexCall::Refresh { project, full } => router
            .refresh(store, project, full)
            .await
            .map(|()| IndexReply::Ok),
        IndexCall::SetAuto { auto } => {
            router.set_auto(auto).await;
            let value = if auto { "true" } else { "false" };
            let stored = blocking(store, move |store| store.kv_set("index.config", value)).await;
            match stored {
                Ok(()) => Ok(IndexReply::Ok),
                Err(err) => Err(backend_error(err)),
            }
        }
        IndexCall::Explore { query, project } => {
            let resolved = match (scope, project) {
                (Some(scope), _) => Ok((scope.project, Some(scope.session))),
                (None, Some(project)) => Ok((project, None)),
                (None, None) => {
                    let projects = router.known_projects();
                    match projects.as_slice() {
                        [project] => Ok((*project, None)),
                        [] => Err(IndexError::Refused(
                            "no project is open; open a project before exploring".into(),
                        )),
                        _ => Err(IndexError::Refused(
                            "several projects are open; name one (`forge index explore --root <DIR>`)".into(),
                        )),
                    }
                }
            };
            match resolved {
                Ok((project, session)) => router
                    .explore(store, project, session, &query)
                    .await
                    .map(|explored| IndexReply::Explored { explored }),
                Err(err) => Err(err),
            }
        }
    };
    IndexResponse { result }
}

/// Read automatic-indexing configuration. Missing or malformed values fall back to enabled.
pub async fn read_auto_config(store: &Arc<dyn Store>) -> bool {
    blocking(store, |store| store.kv_get("index.config"))
        .await
        .ok()
        .flatten()
        .map(|value| value != "false")
        .unwrap_or(true)
}
