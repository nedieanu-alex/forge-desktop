use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use forge_browser::service::{BROWSER_OFF, Caller};
use forge_core::browser::{BrowserAccess, BrowserError, DevicePreset, HttpUrl};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_evidence::{
    CapturePart, EvidenceRefusal, EvidenceReply, InstallTool, InvestigationId, ItemRef,
    ReadinessView, RunId, RunKind, RunState, SUMMARY_MAX,
};
use forge_core::ipc_m8::{PlannerCall, PlannerReply};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms, settings};
use forge_evidence::EvidencePaths;
use forge_evidence::capture::{
    DIGEST_FILE, SCREENSHOT_FILE, check_landed, digest, part_file, scrub_inputs, system_resolve,
};
use forge_evidence::rea::{
    LIMITS_FILE, entry_script, node_pin, rea_command, rea_pin, row_summary, save_result, tool_args,
};
use forge_evidence::readiness::{self, Located, Probe};
use forge_install::{
    InstallError, InstallOptions, InstallSource, PinnedArchive, install_archive, install_plan,
};
use forge_mcp::client::{MAX_TOOL_NAME_BYTES, McpClient, ServerCommand, env_removals};
use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;
use forge_paths::install_map::{InstallMap, InstalledBy};
use forge_paths::os::{StdioMode, spawn_in_process_tree};
use forge_paths::project::ProjectDirs;
use forge_paths::resolve::is_on_system_drive;
use forge_store::{InvestigationRecord, ItemRecord, RunRecord, Store};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, watch};

use crate::browser_wire::BrowserServices;
use crate::hub::{EventHub, blocking};
use crate::server::{Shared, store_error};

pub const RESTART_REASON: &str = "Forge restarted while this run was going";
pub const INVESTIGATION_GONE: &str =
    "the investigation was deleted while this run was going; nothing was saved";
pub const REA_SLOTS: usize = 2;
pub const REA_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(120);
const REA_START_TIMEOUT: Duration = Duration::from_secs(60);
const REA_REPLY_LIMIT: usize = 16 * 1024 * 1024;
const READY_TTL: Duration = Duration::from_secs(60);
const CANCEL_WAIT: Duration = Duration::from_secs(10);
const NODE_VERSION_TIMEOUT: Duration = Duration::from_secs(10);
const NODE_VERSION_BYTES: u64 = 256;
const ERROR_MAX: usize = 600;
const APP_LAYER: ProjectId = ProjectId(0);
const NO_BROWSER_ACCESS: &str = "this turn has no browser access, so it cannot capture a page. Next: ask the user to run the capture from Evidence, or to start a turn that may use the browser";
const NOT_FOR_AGENTS: &str = "only people can do this; evidence.rea.install is never for agents. Ask the user (Evidence › REA › Install)";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
struct Running {
    investigation: InvestigationId,
    cancel: watch::Sender<bool>,
    done: watch::Receiver<bool>,
}

#[derive(Debug)]
struct ReadyCache {
    located: Located,
    at: Instant,
    view: ReadinessView,
}

#[derive(Debug)]
struct RunsInner {
    running: Mutex<HashMap<RunId, Running>>,
    capturing: Mutex<HashMap<InvestigationId, Option<RunId>>>,
    slots: Arc<Semaphore>,
    ready: Mutex<Option<ReadyCache>>,
    rea_tools: Mutex<Vec<(String, bool)>>,
    files: Mutex<()>,
    stopping: AtomicBool,
    rea_timeout: Duration,
    capture_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct EvidenceRuns {
    inner: Arc<RunsInner>,
}

impl Default for EvidenceRuns {
    fn default() -> Self {
        Self::with_timeouts(REA_TIMEOUT, CAPTURE_TIMEOUT)
    }
}

impl EvidenceRuns {
    pub fn with_timeouts(rea_timeout: Duration, capture_timeout: Duration) -> Self {
        EvidenceRuns {
            inner: Arc::new(RunsInner {
                running: Mutex::new(HashMap::new()),
                capturing: Mutex::new(HashMap::new()),
                slots: Arc::new(Semaphore::new(REA_SLOTS)),
                ready: Mutex::new(None),
                rea_tools: Mutex::new(Vec::new()),
                files: Mutex::new(()),
                stopping: AtomicBool::new(false),
                rea_timeout,
                capture_timeout,
            }),
        }
    }

    pub fn running_count(&self) -> usize {
        lock(&self.inner.running).len() + lock(&self.inner.capturing).len()
    }

    fn capture_busy(&self, inv: InvestigationId) -> Option<RunId> {
        lock(&self.inner.capturing)
            .get(&inv)
            .map(|run| run.unwrap_or(RunId(0)))
    }

    fn reserve_capture(&self, inv: InvestigationId) -> Result<(), RunId> {
        let mut capturing = lock(&self.inner.capturing);
        if let Some(run) = capturing.get(&inv) {
            return Err(run.unwrap_or(RunId(0)));
        }
        capturing.insert(inv, None);
        Ok(())
    }

    fn release_capture(&self, inv: InvestigationId) {
        lock(&self.inner.capturing).remove(&inv);
    }

    fn register(&self, run: RunId, investigation: InvestigationId) -> RunGuard {
        let (cancel, cancelled) = watch::channel(self.inner.stopping.load(Ordering::SeqCst));
        let (finished, done) = watch::channel(false);
        lock(&self.inner.running).insert(
            run,
            Running {
                investigation,
                cancel,
                done,
            },
        );
        RunGuard {
            cancelled,
            finished,
        }
    }

    fn forget(&self, run: RunId, inv: InvestigationId, kind: RunKind) {
        lock(&self.inner.running).remove(&run);
        if kind == RunKind::Capture {
            let mut capturing = lock(&self.inner.capturing);
            if capturing.get(&inv) == Some(&Some(run)) {
                capturing.remove(&inv);
            }
        }
    }

    fn rea_tools(&self) -> Vec<String> {
        lock(&self.inner.rea_tools)
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn rea_tool_read_only(&self, tool: &str) -> Option<bool> {
        lock(&self.inner.rea_tools)
            .iter()
            .find(|(name, _)| name == tool)
            .map(|(_, read_only)| *read_only)
    }

    fn set_rea_tools(&self, tools: Vec<(String, bool)>) {
        *lock(&self.inner.rea_tools) = tools;
    }

    fn forget_readiness(&self) {
        *lock(&self.inner.ready) = None;
    }

    pub fn with_files_held<T>(&self, work: impl FnOnce() -> T) -> T {
        let _held = lock(&self.inner.files);
        work()
    }

    pub async fn cancel_all(&self) -> u32 {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.cancel_where(|_| true).await
    }

    pub async fn cancel_investigation(&self, inv: InvestigationId) -> u32 {
        self.cancel_where(|run| run.investigation == inv).await
    }

    async fn cancel_where(&self, pick: impl Fn(&Running) -> bool) -> u32 {
        let waiting: Vec<watch::Receiver<bool>> = {
            let running = lock(&self.inner.running);
            running
                .values()
                .filter(|run| pick(run))
                .map(|run| {
                    let _ = run.cancel.send(true);
                    run.done.clone()
                })
                .collect()
        };
        let count = u32::try_from(waiting.len()).unwrap_or(u32::MAX);
        for mut done in waiting {
            let _ = tokio::time::timeout(CANCEL_WAIT, done.wait_for(|done| *done)).await;
        }
        count
    }
}

struct RunGuard {
    cancelled: watch::Receiver<bool>,
    finished: watch::Sender<bool>,
}

pub trait ReaHost: std::fmt::Debug + Send + Sync {
    fn source(&self, tool: InstallTool) -> Result<InstallSource, InstallError>;
    fn probe(&self) -> Arc<dyn Probe>;
    fn launch_override(&self) -> Option<ServerCommand>;
    fn pin(&self, tool: InstallTool) -> Option<PinnedArchive> {
        match tool {
            InstallTool::Rea => rea_pin(),
            InstallTool::Node => node_pin(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SystemProbe {
    fence: Option<ProcessFence>,
}

impl SystemProbe {
    pub fn new(fence: Option<ProcessFence>) -> Self {
        SystemProbe { fence }
    }
}

impl Probe for SystemProbe {
    fn which(&self, exe: &str) -> Option<PathBuf> {
        std::env::var_os("PATH").and_then(|path| readiness::which_in(&path, exe))
    }

    fn which_program(&self, exe: &str) -> Option<PathBuf> {
        std::env::var_os("PATH").and_then(|path| readiness::program_in(&path, exe))
    }

    fn node_version(&self, node: &Path) -> Option<String> {
        node_version(self.fence.as_ref()?, node)
    }
}

pub fn node_version(fence: &ProcessFence, node: &Path) -> Option<String> {
    let mut spec = fence.process_spec(node, ["--version"]);
    spec.stdin = StdioMode::Null;
    spec.stdout = StdioMode::Pipe;
    spec.stderr = StdioMode::Null;
    spec.env_removals = env_removals(std::env::vars_os().map(|(name, _)| name));
    let mut child = spawn_in_process_tree(&spec).ok()?;
    let stdout = child.take_stdout()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::Builder::new()
        .name("forge-node-version".into())
        .spawn(move || {
            let mut text = String::new();
            let _ = stdout.take(NODE_VERSION_BYTES).read_to_string(&mut text);
            let _ = tx.send(text);
        });
    let text = reader
        .ok()
        .and_then(|_| rx.recv_timeout(NODE_VERSION_TIMEOUT).ok());
    let _ = child.terminate_tree(Duration::from_millis(50));
    let text = text?.trim().to_owned();
    readiness::node_major(&text).map(|_| text)
}

#[derive(Debug, Clone, Default)]
pub struct RealReaHost {
    fence: Option<ProcessFence>,
}

impl RealReaHost {
    pub fn for_data(data: &DataDir) -> Self {
        let fence = ProcessFence::for_data(data)
            .map_err(|err| tracing::warn!(%err, "no process fence for the node version probe"))
            .ok();
        RealReaHost { fence }
    }
}

impl ReaHost for RealReaHost {
    fn source(&self, _tool: InstallTool) -> Result<InstallSource, InstallError> {
        Err(InstallError::Refused(
            "this REA version has no reviewed checksum yet; Forge will not install it".into(),
        ))
    }

    fn probe(&self) -> Arc<dyn Probe> {
        Arc::new(SystemProbe::new(self.fence.clone()))
    }

    fn launch_override(&self) -> Option<ServerCommand> {
        None
    }
}

#[derive(Clone)]
pub struct RunDeps {
    pub store: Arc<dyn Store>,
    pub hub: Arc<EventHub>,
    pub browser: BrowserServices,
    pub host: Arc<dyn ReaHost>,
    pub data: DataDir,
    pub runs: EvidenceRuns,
}

impl RunDeps {
    fn of(shared: &Shared) -> Self {
        RunDeps {
            store: Arc::clone(&shared.store),
            hub: Arc::clone(&shared.hub),
            browser: shared.browser.clone(),
            host: Arc::clone(&shared.rea_host),
            data: shared.data.clone(),
            runs: shared.evidence_runs.clone(),
        }
    }
}

fn refused(refusal: EvidenceRefusal) -> EvidenceReply {
    EvidenceReply::Refused(refusal)
}

fn unavailable(reason: impl Into<String>) -> EvidenceReply {
    refused(EvidenceRefusal::Unavailable {
        reason: reason.into(),
    })
}

fn short(text: impl Into<String>) -> String {
    let mut text = text.into();
    forge_browser::capture::cut(&mut text, ERROR_MAX);
    text
}

fn refusal_text(refusal: &EvidenceRefusal) -> String {
    match refusal {
        EvidenceRefusal::BadTarget { why } => why.clone(),
        EvidenceRefusal::Outside { path } => {
            format!("{path} now resolves outside the project, so REA did not run")
        }
        EvidenceRefusal::Unavailable { reason } => reason.clone(),
        other => format!("{other:?}"),
    }
}

fn short_summary(mut text: String) -> String {
    forge_browser::capture::cut(&mut text, SUMMARY_MAX);
    text
}

fn browser_refusal(err: &BrowserError) -> Option<EvidenceRefusal> {
    match err {
        BrowserError::NoWindow => Some(EvidenceRefusal::NoWindow),
        BrowserError::Refused(text) if text == BROWSER_OFF => Some(EvidenceRefusal::BrowserOff),
        _ => None,
    }
}

fn browser_failure(err: &BrowserError) -> String {
    match browser_refusal(err) {
        Some(EvidenceRefusal::NoWindow) => {
            "the agent browser needs Forge's window; ask the user to open Forge, then run again"
                .into()
        }
        Some(EvidenceRefusal::BrowserOff) => {
            "the agent browser is off for this project; ask the user to turn it on in the browser panel"
                .into()
        }
        _ => short(format!("capture failed: {err}")),
    }
}

fn capture_url(
    inv: &InvestigationRecord,
    url: Option<HttpUrl>,
) -> Result<HttpUrl, EvidenceRefusal> {
    url.or_else(|| HttpUrl::new(&inv.target).ok())
        .ok_or_else(|| EvidenceRefusal::BadTarget {
            why: format!(
                "investigation {} has no http(s) URL; give one with url",
                inv.id.0
            ),
        })
}

pub async fn check_capture(
    deps: &RunDeps,
    inv: &InvestigationRecord,
    url: Option<HttpUrl>,
) -> Result<HttpUrl, EvidenceRefusal> {
    let url = capture_url(inv, url)?;
    if let Some(run) = deps.runs.capture_busy(inv.id) {
        return Err(EvidenceRefusal::Busy { run });
    }
    let service =
        deps.browser
            .service(inv.project)
            .await
            .map_err(|err| EvidenceRefusal::Unavailable {
                reason: short(err.to_string()),
            })?;
    service.capture_ready().map_err(|err| {
        browser_refusal(&err).unwrap_or_else(|| EvidenceRefusal::Unavailable {
            reason: short(err.to_string()),
        })
    })?;
    Ok(url)
}

struct Outcome {
    state: RunState,
    error: Option<String>,
    item: Option<i64>,
}

impl Outcome {
    fn failed(error: impl Into<String>) -> Self {
        Outcome {
            state: RunState::Failed,
            error: Some(short(error)),
            item: None,
        }
    }

    fn cancelled() -> Self {
        Outcome {
            state: RunState::Cancelled,
            error: Some("cancelled".into()),
            item: None,
        }
    }
}

struct RunMeta {
    run: RunId,
    kind: RunKind,
    project: ProjectId,
    investigation: InvestigationId,
    tool: Option<String>,
}

async fn put_run(
    deps: &RunDeps,
    inv: &InvestigationRecord,
    kind: RunKind,
    tool: Option<String>,
    session: SessionId,
) -> Result<RunId, IpcError> {
    let record = RunRecord {
        id: RunId(0),
        investigation: inv.id,
        kind,
        tool,
        session: Some(session),
        state: RunState::Running,
        error: None,
        started_ms: now_ms(),
        finished_ms: None,
    };
    blocking(&deps.store, move |store| store.put_run(&record))
        .await
        .map_err(|err| store_error(&err))
}

fn supervise<F>(deps: &RunDeps, meta: RunMeta, guard: RunGuard, work: F)
where
    F: std::future::Future<Output = Outcome> + Send + 'static,
{
    let deps = deps.clone();
    let handle = tokio::spawn(work);
    tokio::spawn(async move {
        let outcome = match handle.await {
            Ok(outcome) => outcome,
            Err(err) => {
                tracing::warn!(%err, run = meta.run.0, "an evidence run crashed");
                Outcome::failed("the run crashed inside Forge; run it again")
            }
        };
        finish(&deps, &meta, outcome).await;
        deps.runs.forget(meta.run, meta.investigation, meta.kind);
        let _ = guard.finished.send(true);
    });
}

async fn finish(deps: &RunDeps, meta: &RunMeta, outcome: Outcome) {
    let run = meta.run;
    let state = outcome.state;
    let error = outcome.error.clone();
    let at = now_ms();
    if let Err(err) = blocking(&deps.store, move |store| {
        store.finish_run(run, state, error.as_deref(), at)
    })
    .await
    {
        tracing::warn!(%err, run = run.0, "an evidence run could not be finished");
    }
    let mut payload = json!({
        "investigation": meta.investigation.0,
        "run": run.0,
        "state": state.as_str(),
    });
    let kind = match meta.kind {
        RunKind::Capture => {
            let parts: Vec<&str> = if outcome.item.is_some() {
                CapturePart::ALL
                    .iter()
                    .filter(|part| **part != CapturePart::Result)
                    .map(|part| part.as_str())
                    .collect()
            } else {
                Vec::new()
            };
            payload["parts"] = json!(parts);
            if let Some(item) = outcome.item {
                payload["item"] = json!(ItemRef::Capture(item).to_string());
            }
            "evidence.capture.finished"
        }
        RunKind::Rea => {
            payload["tool"] = json!(meta.tool);
            if let Some(item) = outcome.item {
                payload["item"] = json!(ItemRef::Rea(item).to_string());
            }
            "evidence.rea.finished"
        }
    };
    let event = NewEvent {
        topic: Topic::project(meta.project),
        kind: kind.to_owned(),
        payload,
    };
    if let Err(err) = deps.hub.publish(event).await {
        tracing::warn!(%err, kind, "evidence event could not be published");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureAs {
    pub access: BrowserAccess,
    pub person_asked: bool,
}

pub async fn start_capture(
    deps: &RunDeps,
    session: SessionId,
    grant: CaptureAs,
    inv: &InvestigationRecord,
    root: &Path,
    url: HttpUrl,
    device: Option<DevicePreset>,
) -> Result<EvidenceReply, IpcError> {
    if let Err(run) = deps.runs.reserve_capture(inv.id) {
        return Ok(refused(EvidenceRefusal::Busy { run }));
    }
    let run = match put_run(deps, inv, RunKind::Capture, None, session).await {
        Ok(run) => run,
        Err(err) => {
            deps.runs.release_capture(inv.id);
            return Err(err);
        }
    };
    lock(&deps.runs.inner.capturing).insert(inv.id, Some(run));
    let guard = deps.runs.register(run, inv.id);
    let meta = RunMeta {
        run,
        kind: RunKind::Capture,
        project: inv.project,
        investigation: inv.id,
        tool: None,
    };
    let work = capture_work(
        deps.clone(),
        inv.clone(),
        root.to_path_buf(),
        run,
        Caller::Agent {
            session,
            access: grant.access,
        },
        grant.person_asked,
        url,
        device,
        guard.cancelled.clone(),
    );
    supervise(deps, meta, guard, work);
    Ok(EvidenceReply::RunStarted { run, session })
}

#[allow(clippy::too_many_arguments)]
async fn capture_work(
    deps: RunDeps,
    inv: InvestigationRecord,
    root: PathBuf,
    run: RunId,
    caller: Caller,
    person_asked: bool,
    url: HttpUrl,
    device: Option<DevicePreset>,
    mut cancelled: watch::Receiver<bool>,
) -> Outcome {
    let service = match deps.browser.service(inv.project).await {
        Ok(service) => service,
        Err(err) => return Outcome::failed(browser_failure(&err)),
    };
    let requested = url.as_str().to_owned();
    let capture = tokio::time::timeout(
        deps.runs.inner.capture_timeout,
        service.capture_page(caller, url, device),
    );
    let page = tokio::select! {
        _ = cancelled.wait_for(|cancelled| *cancelled) => return Outcome::cancelled(),
        page = capture => page,
    };
    let page = match page {
        Err(_) => return Outcome::failed("the page did not finish capturing in time"),
        Ok(Err(err)) => return Outcome::failed(browser_failure(&err)),
        Ok(Ok(page)) => page,
    };
    if *cancelled.borrow() {
        return Outcome::cancelled();
    }
    let landed = page.raw.url.clone();
    let checked = tokio::task::spawn_blocking(move || {
        check_landed(&requested, &landed, person_asked, system_resolve)
    })
    .await;
    match checked {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Outcome::failed(err.to_string()),
        Err(_) => return Outcome::failed("checking where the page landed crashed"),
    }
    let store = Arc::clone(&deps.store);
    let runs = deps.runs.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let digest = digest(&page.raw, &page.ax_text);
        let summary = digest.summary();
        let parts = [
            (
                CapturePart::Summary,
                summary_text(&digest, &page.raw.url).into_bytes(),
            ),
            (CapturePart::A11y, page.ax_text.into_bytes()),
            (
                CapturePart::Styles,
                serde_json::to_vec_pretty(&page.raw.styles).unwrap_or_default(),
            ),
            (
                CapturePart::Assets,
                serde_json::to_vec_pretty(&page.raw.assets).unwrap_or_default(),
            ),
            (CapturePart::Html, scrub_inputs(&page.raw.html).into_bytes()),
        ];
        let mut files = part_files(&ItemRef::Capture(0), parts);
        files.push((
            DIGEST_FILE,
            serde_json::to_vec_pretty(&digest).unwrap_or_default(),
        ));
        if !page.png.is_empty() {
            files.push((SCREENSHOT_FILE, page.png));
        }
        save_item(
            &runs,
            store.as_ref(),
            &inv,
            &root,
            run,
            RunKind::Capture,
            summary,
            files,
        )
    })
    .await;
    match saved {
        Ok(Ok(item)) => Outcome {
            state: RunState::Finished,
            error: None,
            item: Some(item),
        },
        Ok(Err(err)) => Outcome::failed(err),
        Err(_) => Outcome::failed("saving the capture crashed"),
    }
}

fn summary_text(digest: &forge_evidence::capture::CaptureDigest, url: &str) -> String {
    let list = |values: &[String]| {
        if values.is_empty() {
            "–".to_owned()
        } else {
            values.join(", ")
        }
    };
    format!(
        "url: {url}\ntitle: {}\nassets: {}\ncolours: {}\nfonts: {}\nradius: {}\nspacing: {}\n",
        digest.title,
        digest.assets,
        list(&digest.colours),
        list(&digest.fonts),
        list(&digest.radius),
        list(&digest.spacing)
    )
}

fn part_files<const N: usize>(
    item: &ItemRef,
    parts: [(CapturePart, Vec<u8>); N],
) -> Vec<(&'static str, Vec<u8>)> {
    parts
        .into_iter()
        .filter_map(|(part, body)| part_file(item, part).map(|name| (name, body)))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn save_item(
    runs: &EvidenceRuns,
    store: &dyn Store,
    inv: &InvestigationRecord,
    root: &Path,
    run: RunId,
    kind: RunKind,
    summary: String,
    files: Vec<(&str, Vec<u8>)>,
) -> Result<i64, String> {
    runs.with_files_held(|| match store.investigation(inv.id) {
        Ok(Some(_)) => save_files(store, inv, root, run, kind, summary, files),
        Ok(None) => Err(INVESTIGATION_GONE.to_owned()),
        Err(err) => Err(short(err.to_string())),
    })
}

fn save_files(
    store: &dyn Store,
    inv: &InvestigationRecord,
    root: &Path,
    run: RunId,
    kind: RunKind,
    summary: String,
    files: Vec<(&str, Vec<u8>)>,
) -> Result<i64, String> {
    let dirs = ProjectDirs::open(root).map_err(|err| short(err.to_string()))?;
    let paths = EvidencePaths::at(&dirs);
    let inv_dir = paths
        .ensure_investigation(inv.id.0)
        .map_err(|err| short(err.to_string()))?;
    let staging = inv_dir.join(format!(".run-{}", run.0));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|err| short(err.to_string()))?;
    }
    std::fs::create_dir_all(&staging).map_err(|err| short(err.to_string()))?;
    let mut bytes = 0_u64;
    for (name, body) in &files {
        std::fs::write(staging.join(name), body).map_err(|err| short(err.to_string()))?;
        bytes += body.len() as u64;
    }
    let record = ItemRecord {
        id: 0,
        investigation: inv.id,
        run,
        kind,
        summary,
        bytes,
        at_ms: now_ms(),
    };
    let saved = store
        .put_item(&record)
        .map_err(|err| short(err.to_string()))
        .and_then(|id| {
            let item = match kind {
                RunKind::Capture => ItemRef::Capture(id),
                RunKind::Rea => ItemRef::Rea(id),
            };
            std::fs::rename(&staging, paths.item(inv.id.0, &item))
                .map(|()| id)
                .map_err(|err| short(err.to_string()))
        });
    if saved.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    saved
}

pub struct ReaPlan {
    args: serde_json::Map<String, Value>,
    command: ServerCommand,
    agent: bool,
    target: PathBuf,
}

fn not_read_only(tool: &str) -> String {
    format!(
        "REA tool \"{tool}\" is not marked read-only, so agents cannot run it. Next: run a read-only tool (forge_read(\"evidence.readiness\")), or ask the user to run it from Evidence › REA"
    )
}

pub const NOT_READ_ONLY_MARK: &str = "not read-only · ";

impl ReaPlan {
    pub fn command(&self) -> &ServerCommand {
        &self.command
    }

    pub fn args(&self) -> &serde_json::Map<String, Value> {
        &self.args
    }
}

fn rea_target(inv: &InvestigationRecord, root: &Path) -> Result<PathBuf, EvidenceRefusal> {
    let raw = Path::new(&inv.target);
    let path = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    let canonical = std::fs::canonicalize(&path).map_err(|_| EvidenceRefusal::BadTarget {
        why: format!("the target of investigation {} no longer exists", inv.id.0),
    })?;
    if !inv.outside {
        let root = std::fs::canonicalize(root).map_err(|err| EvidenceRefusal::Unavailable {
            reason: short(err.to_string()),
        })?;
        if !canonical.starts_with(&root) {
            return Err(EvidenceRefusal::Outside {
                path: inv.target.clone(),
            });
        }
    }
    Ok(plain_path(canonical))
}

pub fn plain_path(path: PathBuf) -> PathBuf {
    let plain = path
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
        .map(PathBuf::from);
    plain.unwrap_or(path)
}

fn valid_tool_name(tool: &str) -> bool {
    !tool.is_empty()
        && tool.len() <= MAX_TOOL_NAME_BYTES
        && tool
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[allow(clippy::too_many_arguments)]
pub async fn check_rea(
    deps: &RunDeps,
    actor: Option<SessionId>,
    located: &Located,
    inv: &InvestigationRecord,
    root: &Path,
    tool: &str,
    args: &[String],
) -> Result<ReaPlan, EvidenceRefusal> {
    if !valid_tool_name(tool) {
        return Err(EvidenceRefusal::Invalid {
            field: "tool".into(),
            why: "a REA tool name is letters, digits, `_`, `-` or `.`".into(),
        });
    }
    let known = deps.runs.rea_tools();
    if !known.is_empty() && !known.iter().any(|name| name == tool) {
        return Err(EvidenceRefusal::NotFound {
            what: format!("REA has no tool \"{tool}\""),
            valid: known,
        });
    }
    if actor.is_some() && deps.runs.rea_tool_read_only(tool) == Some(false) {
        return Err(EvidenceRefusal::Unavailable {
            reason: not_read_only(tool),
        });
    }
    let target = rea_target(inv, root)?;
    let args = tool_args(&target, args).map_err(|err| EvidenceRefusal::Invalid {
        field: "args".into(),
        why: err.to_string(),
    })?;
    let command = match deps.host.launch_override() {
        Some(command) => command,
        None => {
            let view = readiness_view(deps, located, false).await;
            let missing = readiness::missing_for_rea(&view.rows);
            if !missing.is_empty() {
                return Err(EvidenceRefusal::NotReady { missing });
            }
            let data = deps.data.clone();
            let probe = deps.host.probe();
            let located = located.clone();
            let found = tokio::task::spawn_blocking(move || {
                let map = InstallMap::open(&data).ok()?;
                let (rea_dir, _) = readiness::rea_install(&map)?;
                let node = readiness::node_path(&map, &located, probe.as_ref())?;
                let (program, args, env) = rea_command(&rea_dir, &node, &located);
                entry_script(&rea_dir)?;
                Some(ServerCommand {
                    program: program.to_string_lossy().into_owned(),
                    args,
                    env,
                })
            })
            .await
            .ok()
            .flatten();
            found.ok_or_else(|| EvidenceRefusal::NotReady {
                missing: vec![forge_core::ipc_evidence::ReadyTool::Rea],
            })?
        }
    };
    Ok(ReaPlan {
        args,
        command,
        agent: actor.is_some(),
        target,
    })
}

pub async fn start_rea(
    deps: &RunDeps,
    session: SessionId,
    inv: &InvestigationRecord,
    root: &Path,
    tool: String,
    plan: ReaPlan,
) -> Result<EvidenceReply, IpcError> {
    let run = put_run(deps, inv, RunKind::Rea, Some(tool.clone()), session).await?;
    let guard = deps.runs.register(run, inv.id);
    let meta = RunMeta {
        run,
        kind: RunKind::Rea,
        project: inv.project,
        investigation: inv.id,
        tool: Some(tool.clone()),
    };
    let work = rea_work(
        deps.clone(),
        inv.clone(),
        root.to_path_buf(),
        run,
        tool,
        plan,
        guard.cancelled.clone(),
    );
    supervise(deps, meta, guard, work);
    Ok(EvidenceReply::RunStarted { run, session })
}

enum Called {
    Done(Result<forge_mcp::client::ToolCallResult, forge_mcp::client::McpClientError>),
    Cancelled,
}

async fn rea_work(
    deps: RunDeps,
    inv: InvestigationRecord,
    root: PathBuf,
    run: RunId,
    tool: String,
    plan: ReaPlan,
    mut cancelled: watch::Receiver<bool>,
) -> Outcome {
    let slots = Arc::clone(&deps.runs.inner.slots);
    let permit = tokio::select! {
        _ = cancelled.wait_for(|cancelled| *cancelled) => return Outcome::cancelled(),
        permit = slots.acquire_owned() => permit,
    };
    let Ok(_permit) = permit else {
        return Outcome::failed("the REA run queue is closed");
    };
    let (again_inv, again_root) = (inv.clone(), root.clone());
    let again = tokio::task::spawn_blocking(move || rea_target(&again_inv, &again_root)).await;
    match again {
        Ok(Ok(now)) if now == plan.target => {}
        Ok(Ok(_)) => {
            return Outcome::failed(
                "the target changed while the run waited for a slot; run it again",
            );
        }
        Ok(Err(refusal)) => return Outcome::failed(refusal_text(&refusal)),
        Err(_) => return Outcome::failed("checking the REA target crashed"),
    }
    let fence = match ProjectDirs::open(&root)
        .map_err(|err| err.to_string())
        .and_then(|dirs| ProcessFence::for_project(&dirs).map_err(|err| err.to_string()))
    {
        Ok(fence) => fence,
        Err(err) => return Outcome::failed(format!("no process fence for REA: {err}")),
    };
    let handle = tokio::runtime::Handle::current();
    let runs = deps.runs.clone();
    let name = tool.clone();
    let watch = cancelled.clone();
    let called = tokio::task::spawn_blocking(move || {
        handle.block_on(call_rea(fence, plan, name, runs, watch))
    })
    .await;
    let result = match called {
        Err(_) => return Outcome::failed("the REA run crashed inside Forge; run it again"),
        Ok(Err(outcome)) => return outcome,
        Ok(Ok(called)) => called,
    };
    let (result, read_only) = result;
    if *cancelled.borrow() {
        return Outcome::cancelled();
    }
    let store = Arc::clone(&deps.store);
    let is_error = result.is_error;
    let runs = deps.runs.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let (json_text, digest) = save_result(&tool, &result.raw);
        drop(result);
        let parts = [
            (CapturePart::Result, json_text.into_bytes()),
            (CapturePart::Summary, digest.summary.clone().into_bytes()),
        ];
        let mut files = part_files(&ItemRef::Rea(0), parts);
        if let Some(limits) = &digest.limits {
            files.push((LIMITS_FILE, limits.clone().into_bytes()));
        }
        let summary = if read_only {
            row_summary(&tool, &digest)
        } else {
            short_summary(format!(
                "{NOT_READ_ONLY_MARK}{}",
                row_summary(&tool, &digest)
            ))
        };
        let first = digest.summary.lines().next().unwrap_or("").to_owned();
        save_item(
            &runs,
            store.as_ref(),
            &inv,
            &root,
            run,
            RunKind::Rea,
            summary,
            files,
        )
        .map(|item| (item, first))
    })
    .await;
    match saved {
        Ok(Ok((item, first))) if is_error => Outcome {
            state: RunState::Failed,
            error: Some(short(format!("REA reported an error: {first}"))),
            item: Some(item),
        },
        Ok(Ok((item, _))) => Outcome {
            state: RunState::Finished,
            error: None,
            item: Some(item),
        },
        Ok(Err(err)) => Outcome::failed(err),
        Err(_) => Outcome::failed("saving the REA result crashed"),
    }
}

async fn call_rea(
    fence: ProcessFence,
    plan: ReaPlan,
    tool: String,
    runs: EvidenceRuns,
    mut cancelled: watch::Receiver<bool>,
) -> Result<(forge_mcp::client::ToolCallResult, bool), Outcome> {
    let mut client = match McpClient::spawn_with_reply_limit(
        &fence,
        &plan.command,
        REA_START_TIMEOUT,
        REA_REPLY_LIMIT,
    ) {
        Ok(client) => client,
        Err(err) => return Err(Outcome::failed(format!("REA did not start: {err}"))),
    };
    let started = async {
        client.initialize().await?;
        client.list_tools().await
    };
    let listed = tokio::select! {
        _ = cancelled.wait_for(|cancelled| *cancelled) => None,
        listed = started => Some(listed),
    };
    let tools = match listed {
        None => {
            client.stop();
            return Err(Outcome::cancelled());
        }
        Some(Err(err)) => {
            client.stop();
            return Err(Outcome::failed(format!("REA did not start: {err}")));
        }
        Some(Ok(tools)) => tools,
    };
    let listed: Vec<(String, bool)> = tools
        .into_iter()
        .map(|tool| (tool.name, tool.read_only))
        .collect();
    runs.set_rea_tools(listed.clone());
    let Some(read_only) = listed
        .iter()
        .find(|(name, _)| *name == tool)
        .map(|(_, read_only)| *read_only)
    else {
        client.stop();
        let names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
        return Err(Outcome::failed(format!(
            "REA has no tool \"{tool}\"; valid: {}",
            names.join(", ")
        )));
    };
    if plan.agent && !read_only {
        client.stop();
        return Err(Outcome::failed(not_read_only(&tool)));
    }
    client.set_timeout(runs.inner.rea_timeout);
    let called = {
        let call = client.call_tool(&tool, Value::Object(plan.args));
        tokio::select! {
            _ = cancelled.wait_for(|cancelled| *cancelled) => Called::Cancelled,
            result = call => Called::Done(result),
        }
    };
    client.stop();
    match called {
        Called::Cancelled => Err(Outcome::cancelled()),
        Called::Done(Err(forge_mcp::client::McpClientError::Timeout { .. })) => {
            Err(Outcome::failed(format!(
                "REA did not finish within {} minutes and was stopped",
                runs.inner.rea_timeout.as_secs().div_ceil(60)
            )))
        }
        Called::Done(Err(err)) => Err(Outcome::failed(format!("REA failed: {err}"))),
        Called::Done(Ok(result)) => Ok((result, read_only)),
    }
}

pub async fn readiness_view(deps: &RunDeps, located: &Located, fresh: bool) -> ReadinessView {
    if !fresh {
        let cache = lock(&deps.runs.inner.ready);
        if let Some(cache) = cache.as_ref()
            && cache.located == *located
            && cache.at.elapsed() < READY_TTL
        {
            let mut view = cache.view.clone();
            view.rea_tools = deps.runs.rea_tools();
            return view;
        }
    }
    let data = deps.data.clone();
    let probe = deps.host.probe();
    let pinned = deps.host.pin(InstallTool::Rea);
    let checked = located.clone();
    let rows = tokio::task::spawn_blocking(move || match InstallMap::open(&data) {
        Ok(map) => readiness::check(&map, &checked, probe.as_ref()),
        Err(err) => {
            tracing::warn!(%err, "the install map could not be read for readiness");
            Vec::new()
        }
    })
    .await
    .unwrap_or_default();
    let view = ReadinessView {
        rows,
        rea_pin: pinned.map_or_else(
            || "no reviewed REA version yet".to_owned(),
            |pin| format!("{} {} (pinned)", pin.name, pin.version),
        ),
        rea_tools: deps.runs.rea_tools(),
        checked_ms: now_ms(),
    };
    *lock(&deps.runs.inner.ready) = Some(ReadyCache {
        located: located.clone(),
        at: Instant::now(),
        view: view.clone(),
    });
    view
}

fn install_refusal(tool: InstallTool, why: &str) -> EvidenceReply {
    let next = match tool {
        InstallTool::Rea => "a person can install it once a REA version is reviewed",
        InstallTool::Node => {
            "point Forge at an existing Node with the evidence.tool.node setting (Settings › Tools)"
        }
    };
    unavailable(format!("{why}; Forge will not install it. Next: {next}"))
}

pub async fn install_tool(
    deps: &RunDeps,
    actor: Option<SessionId>,
    tool: InstallTool,
    dest: PathBuf,
    c_confirmed: bool,
) -> EvidenceReply {
    if actor.is_some() {
        return unavailable(NOT_FOR_AGENTS);
    }
    let Some(pin) = deps.host.pin(tool) else {
        return install_refusal(tool, &format!("there is no reviewed {tool} version yet"));
    };
    if !pin.is_installable() {
        return install_refusal(
            tool,
            &format!("this {tool} version has no reviewed checksum yet"),
        );
    }
    if !dest.is_absolute() {
        return refused(EvidenceRefusal::Invalid {
            field: "dest".into(),
            why: "choose an absolute folder for the install".into(),
        });
    }
    let source = match deps.host.source(tool) {
        Ok(source) => source,
        Err(err) => return unavailable(err.to_string()),
    };
    if is_on_system_drive(&dest) && !c_confirmed {
        return match install_plan(&source, &pin, &dest) {
            Ok(plan) => EvidenceReply::InstallPlan {
                tool,
                version: plan.version,
                url: plan.url,
                size: plan.size,
                dest: plan.dest,
            },
            Err(err) => unavailable(err.to_string()),
        };
    }
    let options = InstallOptions {
        dest,
        version: pin.version.clone(),
        c_confirmed,
        installed_by: InstalledBy::User,
    };
    let outcome = install_archive(&deps.data, &source, &pin, options, None).await;
    deps.runs.forget_readiness();
    match outcome {
        Ok(outcome) => EvidenceReply::Installed {
            tool,
            version: pin.version,
            path: outcome.install_dir,
            bytes: pin.size,
        },
        Err(err) => unavailable(short(err.to_string())),
    }
}

async fn tool_path(shared: &Shared, key: &'static str) -> Option<PathBuf> {
    let value = crate::settings_wire::value(shared, APP_LAYER, key)
        .await
        .ok()
        .flatten()?;
    let text = value.as_str()?.trim();
    let path = PathBuf::from(text);
    (!text.is_empty() && path.is_absolute()).then_some(path)
}

async fn located(shared: &Shared) -> Located {
    Located {
        node: tool_path(shared, settings::EVIDENCE_TOOL_NODE).await,
        ghidra: tool_path(shared, settings::EVIDENCE_TOOL_GHIDRA).await,
        jdk: tool_path(shared, settings::EVIDENCE_TOOL_JDK).await,
        apktool: tool_path(shared, settings::EVIDENCE_TOOL_APKTOOL).await,
        jadx: tool_path(shared, settings::EVIDENCE_TOOL_JADX).await,
        adb: tool_path(shared, settings::EVIDENCE_TOOL_ADB).await,
    }
}

async fn run_session(
    shared: &Shared,
    actor: Option<SessionId>,
    inv: &InvestigationRecord,
    kind: RunKind,
) -> Result<SessionId, IpcError> {
    if let Some(session) = actor {
        return Ok(session);
    }
    let id = inv.id;
    let runs = blocking(&shared.store, move |store| store.runs(id))
        .await
        .map_err(|err| store_error(&err))?;
    let what = match kind {
        RunKind::Capture => "a capture",
        RunKind::Rea => "an REA run",
    };
    let call = PlannerCall::Create {
        project: inv.project,
        title: format!("Evidence: {} · run {}", inv.name, runs.len() + 1),
        brief: format!(
            "A person started {what} for evidence investigation {}. The result is saved as evidence; read it with forge_read(\"evidence.investigation\", {{\"investigation\": {}}}).",
            id.0, id.0
        ),
        start: false,
    };
    match crate::planner_wire::handle(shared, None, call).await? {
        Reply::Planner {
            reply: PlannerReply::Created { session, .. },
        } => Ok(session),
        _ => Err(IpcError {
            code: IpcErrorCode::Internal,
            message: "the planner did not create a card for this run".into(),
        }),
    }
}

pub(crate) async fn capture_run(
    shared: &Arc<Shared>,
    actor: Option<SessionId>,
    inv: &InvestigationRecord,
    root: &Path,
    url: Option<HttpUrl>,
    device: Option<DevicePreset>,
) -> Result<EvidenceReply, IpcError> {
    let deps = RunDeps::of(shared);
    let access = match actor {
        Some(session) => shared.caps.browser_access_of(session),
        None => BrowserAccess::ReadOnly,
    };
    if access == BrowserAccess::None {
        return Ok(unavailable(NO_BROWSER_ACCESS));
    }
    let url = match check_capture(&deps, inv, url).await {
        Ok(url) => url,
        Err(refusal) => return Ok(refused(refusal)),
    };
    let person_asked = actor.is_none()
        || (inv.by == forge_core::ipc_evidence::EvidenceBy::You && url.as_str() == inv.target);
    let session = run_session(shared, actor, inv, RunKind::Capture).await?;
    let grant = CaptureAs {
        access,
        person_asked,
    };
    start_capture(&deps, session, grant, inv, root, url, device).await
}

pub(crate) async fn rea_run(
    shared: &Arc<Shared>,
    actor: Option<SessionId>,
    inv: &InvestigationRecord,
    root: &Path,
    tool: String,
    args: Vec<String>,
) -> Result<EvidenceReply, IpcError> {
    let deps = RunDeps::of(shared);
    let located = located(shared).await;
    let plan = match check_rea(&deps, actor, &located, inv, root, &tool, &args).await {
        Ok(plan) => plan,
        Err(refusal) => return Ok(refused(refusal)),
    };
    let session = run_session(shared, actor, inv, RunKind::Rea).await?;
    start_rea(&deps, session, inv, root, tool, plan).await
}

pub(crate) async fn readiness(
    shared: &Shared,
    project: Option<ProjectId>,
    fresh: bool,
) -> Result<EvidenceReply, IpcError> {
    let _ = project;
    let deps = RunDeps::of(shared);
    let located = located(shared).await;
    Ok(EvidenceReply::Readiness(
        readiness_view(&deps, &located, fresh).await,
    ))
}

pub(crate) async fn install(
    shared: &Shared,
    actor: Option<SessionId>,
    tool: InstallTool,
    dest: PathBuf,
    c_confirmed: bool,
) -> Result<EvidenceReply, IpcError> {
    let deps = RunDeps::of(shared);
    Ok(install_tool(&deps, actor, tool, dest, c_confirmed).await)
}

pub(crate) async fn cancel_runs(shared: &Shared, inv: InvestigationId) -> u32 {
    shared.evidence_runs.cancel_investigation(inv).await
}

pub fn fail_running_at_start(store: &dyn Store) {
    match store.fail_running_runs(RESTART_REASON, forge_core::now_ms()) {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "evidence runs left running were failed"),
        Err(err) => tracing::warn!(%err, "could not fail evidence runs left running"),
    }
}
