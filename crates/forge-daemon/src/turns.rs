//! Agent turns owned by the daemon: validation at the IPC edge, one running turn per
//! session, ordered persisted events, resume tokens, interrupts, checkpoints and rewind.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use forge_core::acp::{AcpSelection, AgentId, UserAgent};
use forge_core::agent::{
    AgentEvent, AgentMode, ModelId, SessionPatch, SessionRow, StartTurn, TurnCompletion, TurnId,
    TurnRow,
};
use forge_core::browser::BrowserAccess;
use forge_core::engine::{
    EngineErrorKind, EngineEvent, EngineKind, PlanUsage, ResumeToken, TokenUsage, TurnEnd,
};
use forge_core::hydra::{HeadSlug, McpScope, UiAccess};
use forge_core::ipc::EngineInfo;
use forge_core::ipc_session::{SessionError, TranscriptTurn};
use forge_core::ledger::{Ledger, LedgerView, SeedKind, ledger_line, seed_text};
use forge_core::surface::compact::{COMPACTED_KIND, FOLLOW_UP_PREFIX};
use forge_core::surface::ledger::{
    COMPACT_AT_KEY, DEFAULT_COMPACT_AT, MAX_COMPACT_AT, MIN_COMPACT_AT,
};
use forge_core::title::{DEFAULT_SESSION_TITLE, title_from_prompt};
use forge_core::{NewEvent, Project, ProjectId, SessionId, Topic, now_ms};
use forge_engines::acp::AcpBackend;
use forge_engines::agent_limits::AgentLimits;
use forge_engines::backend::{
    AcpTurn, BoxFuture, Effort, EngineBackend, McpAttach, McpMode, PersonWait, TimeoutPolicy, Turn,
    TurnControl, TurnRequest,
};
use forge_engines::cli_backend::CliBackend;
use forge_engines::codex_limits::NOT_STARTED;
use forge_engines::detect::{CliDetector, DetectedCli};
use forge_engines::error::EngineError;
use forge_engines::models::{context_window, model_choices};
use forge_engines::plan_usage::{PlanUsageReader, askable, reader_for};
use forge_engines::registry::CliRegistry;
use forge_git::{CheckpointRef, Checkpointer, GitError};
use forge_paths::fence::ProcessFence;
use forge_paths::project::ProjectDirs;
use forge_paths::{DataDir, PathsError};
use forge_store::{SeedRow, Store, StoreError};
use tokio::sync::{Mutex, mpsc, watch};

use crate::BusyCounter;
use crate::acp_agents::{AcpAgents, AgentError, AgentLookup};
use crate::hub::{EventHub, blocking};

const DELTA_WINDOW: Duration = Duration::from_millis(100);
const DELTA_CAP_BYTES: usize = 8 * 1024;
const SHUTDOWN_WAIT: Duration = Duration::from_secs(6);
const TURN_TAIL_WAIT: Duration = Duration::from_secs(2);
pub(crate) const FOLLOW_UP_CHAIN: u8 = 3;

/// Errors from the turn service. The IPC shell maps these to wire error codes.
#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    #[error("{0}")]
    SessionBusy(&'static str),
    #[error("session does not exist")]
    NoSuchSession,
    #[error("engine is not installed or configured")]
    NoEngine,
    #[error("pair lead engine {0:?} is not installed or configured")]
    PairLeadNoEngine(EngineKind),
    #[error("bad input: {0}")]
    BadInput(String),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("engine driver: {0}")]
    Driver(#[from] TurnDriverError),
    #[error("git: {0}")]
    Git(#[from] GitError),
}

#[derive(Debug, thiserror::Error)]
pub enum TurnDriverError {
    #[error("engine is not installed or configured")]
    NoEngine,
    #[error("paths: {0}")]
    Paths(#[from] PathsError),
    #[error("engine: {0}")]
    Engine(#[from] EngineError),
    #[error("{0}")]
    Agent(#[from] AgentError),
}

pub trait TurnInterrupt: Send + Sync {
    /// Ask the turn to stop. Implementations are idempotent.
    fn interrupt(&self);

    fn person_wait(&self) -> Option<PersonWait> {
        None
    }
}

pub struct DrivenTurn {
    /// Engine events. Exactly one terminal `Exited` is expected from the backend.
    pub events: mpsc::Receiver<EngineEvent>,
    pub interrupt: Arc<dyn TurnInterrupt>,
}

/// Engine inventory and launch surface used by `TurnService`. Tests replace it with a
/// fake driver; production uses installed CLIs.
pub trait TurnDriver: fmt::Debug + Send + Sync {
    fn engines<'a>(&'a self) -> BoxFuture<'a, Vec<EngineInfo>>;
    fn start_turn<'a>(
        &'a self,
        project: &'a Path,
        engine: EngineKind,
        req: TurnRequest,
    ) -> BoxFuture<'a, Result<DrivenTurn, TurnDriverError>>;

    /// Start one turn with an already built process fence. Drivers that do not care about
    /// fences may use the default, which behaves exactly like [`TurnDriver::start_turn`].
    fn start_turn_fenced<'a>(
        &'a self,
        project: &'a Path,
        engine: EngineKind,
        req: TurnRequest,
        fence: Option<&'a ProcessFence>,
    ) -> BoxFuture<'a, Result<DrivenTurn, TurnDriverError>> {
        let _ = fence;
        self.start_turn(project, engine, req)
    }

    fn read_plan_usage<'a>(
        &'a self,
        engine: EngineKind,
        agent: Option<AgentId>,
    ) -> BoxFuture<'a, Result<Option<PlanUsage>, String>> {
        let _ = (engine, agent);
        Box::pin(async { Ok(None) })
    }

    fn read_agent_options<'a>(
        &'a self,
        agent: &'a AgentId,
        cwd: Option<&'a Path>,
    ) -> BoxFuture<'a, Result<(), TurnDriverError>> {
        let _ = (agent, cwd);
        Box::pin(async { Err(TurnDriverError::NoEngine) })
    }

    fn add_agent<'a>(&'a self, agent: UserAgent) -> BoxFuture<'a, Result<(), TurnDriverError>> {
        let _ = agent;
        Box::pin(async { Err(TurnDriverError::NoEngine) })
    }

    fn remove_agent<'a>(
        &'a self,
        agent: &'a AgentId,
    ) -> BoxFuture<'a, Result<(), TurnDriverError>> {
        let _ = agent;
        Box::pin(async { Err(TurnDriverError::NoEngine) })
    }
}

struct ControlInterrupt(TurnControl);

impl TurnInterrupt for ControlInterrupt {
    fn interrupt(&self) {
        self.0.interrupt();
    }

    fn person_wait(&self) -> Option<PersonWait> {
        Some(self.0.person_wait())
    }
}

const PLAN_USAGE_KEY: &str = "usage.plan_windows";
const PLAN_USAGE_LIMIT: Duration = Duration::from_secs(12);
const PLAN_USAGE_SLOW: &str = "No answer in time. Check again in a moment.";

pub type PlanProblems = HashMap<(EngineKind, Option<AgentId>), String>;

fn kept_plan_usage(store: &dyn Store) -> Vec<PlanUsage> {
    store
        .kv_get(PLAN_USAGE_KEY)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn newer_plan_usage(kept: &mut Vec<PlanUsage>, usage: PlanUsage) -> bool {
    if usage.windows.iter().all(|w| w.used_percent.is_none()) {
        return false;
    }
    match kept
        .iter_mut()
        .find(|known| known.engine == usage.engine && known.agent == usage.agent)
    {
        Some(known) if known.captured_at_ms <= usage.captured_at_ms => *known = usage,
        Some(_) => return false,
        None => kept.push(usage),
    }
    true
}

#[derive(Debug, Clone)]
struct Detection {
    found: std::collections::BTreeMap<EngineKind, DetectedCli>,
    infos: Vec<EngineInfo>,
    at: Instant,
}

struct DetectorSlot(Option<CliDetector>);

impl fmt::Debug for DetectorSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DetectorSlot")
    }
}

const DETECTION_MAX_AGE: Duration = Duration::from_secs(3);

/// Production driver over detected engine CLIs. Detection is lazy so starting the daemon
/// never probes every CLI before the first agentic request.
#[derive(Debug)]
pub struct CliTurnDriver {
    data: DataDir,
    detection: Mutex<Option<Detection>>,
    detector: Mutex<DetectorSlot>,
    path: Option<(OsString, OsString)>,
    acp: AcpAgents,
}

impl CliTurnDriver {
    pub fn new(data: DataDir, store: Arc<dyn Store>) -> Self {
        Self::with_lookup(data, store, AgentLookup::default())
    }

    pub fn with_lookup(data: DataDir, store: Arc<dyn Store>, lookup: AgentLookup) -> Self {
        CliTurnDriver {
            path: lookup.path.clone(),
            acp: AcpAgents::new(data.clone(), store, lookup),
            data,
            detection: Mutex::new(None),
            detector: Mutex::new(DetectorSlot(None)),
        }
    }

    pub fn acp_agents(&self) -> &AcpAgents {
        &self.acp
    }

    async fn read_agent_limits(&self, agent: Option<AgentId>) -> Result<Option<PlanUsage>, String> {
        let not_started = |_| "The limits could not be read. Check again.".to_owned();
        let Some(agent) = agent else {
            return Ok(None);
        };
        let Some(program) = self
            .acp
            .limits_program(&agent)
            .await
            .map_err(|err| not_started(err.to_string()))?
        else {
            return Err(NO_LIMITS_PROGRAM.to_owned());
        };
        let fence =
            ProcessFence::for_data(&self.data).map_err(|err| not_started(err.to_string()))?;
        let Some(reader) = AgentLimits::new(agent, program, fence) else {
            return Ok(None);
        };
        read_limits(&reader).await
    }

    async fn detection(&self) -> Result<Detection, TurnDriverError> {
        let mut guard = self.detection.lock().await;
        if let Some(detection) = guard.as_ref()
            && detection.at.elapsed() < DETECTION_MAX_AGE
        {
            return Ok(detection.clone());
        }
        let registry = CliRegistry::builtin();
        let mut slot = self.detector.lock().await;
        let detector = match slot.0.as_mut() {
            Some(detector) => {
                detector.rescan();
                detector
            }
            None => {
                let fence = ProcessFence::for_data(&self.data)?;
                let mut detector = CliDetector::new(fence);
                if let Some((path, pathext)) = &self.path {
                    detector = detector.with_lookup(path.clone(), pathext.clone());
                }
                slot.0.insert(detector)
            }
        };
        let report = detector.detect_all(&registry).await;
        let infos = registry
            .kinds()
            .filter_map(|kind| {
                let spec = registry.spec(kind)?;
                let detected = report.found.get(&kind);
                Some(EngineInfo {
                    kind,
                    command: spec.command.to_owned(),
                    installed: detected.is_some(),
                    version: detected.map(|d| d.version.clone()),
                    capabilities: spec.capabilities,
                    models: Vec::new(),
                    models_source: None,
                    model_choices: model_choices(kind),
                    acp: None,
                })
            })
            .collect();
        let detection = Detection {
            found: report.found,
            infos,
            at: Instant::now(),
        };
        *guard = Some(detection.clone());
        Ok(detection)
    }
}

const NO_LIMITS_PROGRAM: &str = "Its command-line program was not found on this PC, so its limits cannot be read. Install it, then check again.";

async fn read_limits(reader: &dyn PlanUsageReader) -> Result<Option<PlanUsage>, String> {
    match reader.read().await {
        Ok(usage) => Ok(Some(usage)),
        Err(EngineError::Process(why)) => Err(why),
        Err(_) => Err("The limits could not be read. Check again.".to_owned()),
    }
}

impl TurnDriver for CliTurnDriver {
    fn read_plan_usage<'a>(
        &'a self,
        engine: EngineKind,
        agent: Option<AgentId>,
    ) -> BoxFuture<'a, Result<Option<PlanUsage>, String>> {
        Box::pin(async move {
            if engine == EngineKind::Acp {
                return self.read_agent_limits(agent).await;
            }
            let detection = self.detection().await.map_err(|_| NOT_STARTED.to_owned())?;
            let Some(detected) = detection.found.get(&engine) else {
                return Ok(None);
            };
            let fence = ProcessFence::for_data(&self.data).map_err(|_| NOT_STARTED.to_owned())?;
            let Some(reader) = reader_for(detected, &fence) else {
                return Ok(None);
            };
            read_limits(reader.as_ref()).await
        })
    }

    fn engines<'a>(&'a self) -> BoxFuture<'a, Vec<EngineInfo>> {
        Box::pin(async move {
            let mut infos = self
                .detection()
                .await
                .map(|detection| detection.infos)
                .unwrap_or_default();
            crate::model_lists::fill(
                &mut infos,
                &self.data,
                forge_paths::engine_homes::codex_models_cache(),
            )
            .await;
            infos.extend(self.acp.rows().await);
            infos
        })
    }

    fn start_turn<'a>(
        &'a self,
        project: &'a Path,
        engine: EngineKind,
        req: TurnRequest,
    ) -> BoxFuture<'a, Result<DrivenTurn, TurnDriverError>> {
        self.start_turn_fenced(project, engine, req, None)
    }

    fn start_turn_fenced<'a>(
        &'a self,
        project: &'a Path,
        engine: EngineKind,
        req: TurnRequest,
        fence: Option<&'a ProcessFence>,
    ) -> BoxFuture<'a, Result<DrivenTurn, TurnDriverError>> {
        Box::pin(async move {
            let fence = match fence {
                Some(fence) => fence.clone(),
                None => {
                    let dirs = ProjectDirs::open(project)?;
                    ProcessFence::for_project(&dirs)?
                }
            };
            let mut turn: Turn = if engine == EngineKind::Acp {
                let agent = req
                    .acp
                    .as_ref()
                    .map(|acp| acp.agent.clone())
                    .ok_or(TurnDriverError::NoEngine)?;
                let launch = self
                    .acp
                    .launch(&agent)
                    .await?
                    .ok_or(TurnDriverError::NoEngine)?;
                let backend =
                    AcpBackend::new(launch, fence, project.to_path_buf(), self.acp.sink());
                backend.start_turn(req).await?
            } else {
                let detection = self.detection().await?;
                let detected = detection
                    .found
                    .get(&engine)
                    .cloned()
                    .ok_or(TurnDriverError::NoEngine)?;
                let backend = CliBackend::new(detected, fence)?;
                backend.start_turn(req).await?
            };
            let interrupt: Arc<dyn TurnInterrupt> = Arc::new(ControlInterrupt(turn.control()));
            let (tx, rx) = mpsc::channel(1024);
            tokio::spawn(async move {
                while let Some(event) = turn.next_event().await {
                    if tx.send(event).await.is_err() {
                        break;
                    }
                }
            });
            Ok(DrivenTurn {
                events: rx,
                interrupt,
            })
        })
    }

    fn read_agent_options<'a>(
        &'a self,
        agent: &'a AgentId,
        cwd: Option<&'a Path>,
    ) -> BoxFuture<'a, Result<(), TurnDriverError>> {
        Box::pin(async move { Ok(self.acp.read_options(agent, cwd).await?) })
    }

    fn add_agent<'a>(&'a self, agent: UserAgent) -> BoxFuture<'a, Result<(), TurnDriverError>> {
        Box::pin(async move {
            self.acp.add_user(agent).await?;
            Ok(())
        })
    }

    fn remove_agent<'a>(
        &'a self,
        agent: &'a AgentId,
    ) -> BoxFuture<'a, Result<(), TurnDriverError>> {
        Box::pin(async move { Ok(self.acp.remove_user(agent).await?) })
    }
}

enum RunningState {
    Claimed {
        project: ProjectId,
        counts_project: bool,
        rewind_claim: bool,
        stop: bool,
    },
    Running {
        project: ProjectId,
        turn: TurnId,
        interrupt: Arc<dyn TurnInterrupt>,
    },
}

impl RunningState {
    fn project(&self) -> ProjectId {
        match self {
            RunningState::Claimed { project, .. } | RunningState::Running { project, .. } => {
                *project
            }
        }
    }

    fn counts_project(&self) -> bool {
        match self {
            RunningState::Claimed { counts_project, .. } => *counts_project,
            RunningState::Running { .. } => true,
        }
    }
}

#[derive(Default)]
struct TurnsState {
    running: HashMap<SessionId, RunningState>,
    project_turns: HashMap<ProjectId, usize>,
    checkout_turns: HashMap<SessionId, ProjectId>,
    rewinding_projects: HashSet<ProjectId>,
    follow_ups: HashMap<SessionId, u8>,
}

impl TurnsState {
    fn remove_session(&mut self, session: SessionId) {
        let Some(state) = self.running.remove(&session) else {
            return;
        };
        self.checkout_turns.remove(&session);
        if state.counts_project()
            && let Some(count) = self.project_turns.get_mut(&state.project())
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.project_turns.remove(&state.project());
            }
        }
        let rewind_claim = matches!(
            &state,
            RunningState::Claimed {
                rewind_claim: true,
                stop: false,
                ..
            }
        );
        if rewind_claim {
            self.rewinding_projects.remove(&state.project());
        }
    }
}

/// Static parts needed to attach Forge's per-turn MCP server to a pair lead Build turn.
#[derive(Debug, Clone)]
pub struct LeadMcp {
    pub exe: PathBuf,
    pub data_dir: PathBuf,
    pub max_wait_s: u32,
    pub claude_home: Option<PathBuf>,
}

pub const MAX_WAIT_S: u32 = 240;
const SHORT_WAIT_S: u32 = 55;

fn wait_cap(engine: EngineKind, configured: u32, idle_timeout_s: Option<u32>) -> u32 {
    let cap = match engine {
        EngineKind::Claude | EngineKind::Codex => configured.min(MAX_WAIT_S),
        _ => configured.min(SHORT_WAIT_S),
    };
    idle_timeout_s.map_or(cap, |idle| cap.min(idle / 2).max(1))
}

#[derive(Debug, Clone, Copy, Default)]
struct Placing {
    is_head: bool,
    follow_up: u8,
    spoken: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Told {
    engine: EngineKind,
    agent: Option<AgentId>,
    lead: Option<String>,
    standing: Option<String>,
    assistant: bool,
    name: Option<String>,
    context: Option<u64>,
    turns: u32,
}

const TOLD_AGAIN_AFTER: u32 = 10;

impl Told {
    fn still_there(&self, start: &StartTurn, context: Option<u64>) -> bool {
        let compacted =
            matches!((self.context, context), (Some(before), Some(now)) if fell(before, now));
        let due = context.is_none() && self.turns >= TOLD_AGAIN_AFTER;
        self.engine == start.engine && self.agent.as_ref() == start.agent() && !compacted && !due
    }
}

fn fell(before: u64, now: u64) -> bool {
    now < before / 2
}

struct ContextPeak {
    peak: Option<u64>,
    compacted: bool,
}

impl ContextPeak {
    fn saw(&mut self, tokens: u64) {
        self.compacted |= self.peak.is_some_and(|peak| fell(peak, tokens));
        self.peak = self.peak.max(Some(tokens));
    }
}

fn may_write_checkout(start: &StartTurn) -> bool {
    start.mode == AgentMode::Build || start.engine == EngineKind::Acp
}

pub type FreshHook = Arc<dyn Fn(SessionId) + Send + Sync>;

struct Inner {
    store: Arc<dyn Store>,
    hub: Arc<EventHub>,
    driver: Arc<dyn TurnDriver>,
    checkpointer: Checkpointer,
    busy: BusyCounter,
    state: Mutex<TurnsState>,
    ended: watch::Sender<u64>,
    session_ended: tokio::sync::broadcast::Sender<SessionId>,
    caps: Arc<crate::hydra_wire::McpCaps>,
    lead_mcp: std::sync::Mutex<Option<LeadMcp>>,
    fresh_hook: std::sync::Mutex<Option<FreshHook>>,
    checkout_hook: std::sync::Mutex<Option<forge_hydra::CheckoutHook>>,
    told: std::sync::Mutex<HashMap<SessionId, Told>>,
    ui_access_env: std::sync::Mutex<(Option<String>, Option<PathBuf>)>,
    plan_windows: std::sync::Mutex<Vec<PlanUsage>>,
    limits_read: Mutex<()>,
    limits_reads: std::sync::atomic::AtomicU64,
    limits_problems: std::sync::Mutex<PlanProblems>,
}

/// Daemon-owned agentic operations. The session map is the single serialized write owner
/// for the "one running turn per session" invariant; unrelated sessions proceed independently.
#[derive(Clone)]
pub struct TurnService {
    inner: Arc<Inner>,
}

impl TurnService {
    pub fn new(
        store: Arc<dyn Store>,
        hub: Arc<EventHub>,
        driver: Arc<dyn TurnDriver>,
        checkpointer: Checkpointer,
        busy: BusyCounter,
    ) -> Self {
        let (ended, _) = watch::channel(0_u64);
        let plan_usage = kept_plan_usage(store.as_ref());
        TurnService {
            inner: Arc::new(Inner {
                store,
                hub,
                driver,
                checkpointer,
                busy,
                state: Mutex::new(TurnsState::default()),
                ended,
                session_ended: tokio::sync::broadcast::channel(64).0,
                caps: Arc::new(crate::hydra_wire::McpCaps::default()),
                lead_mcp: std::sync::Mutex::new(None),
                fresh_hook: std::sync::Mutex::new(None),
                checkout_hook: std::sync::Mutex::new(None),
                told: std::sync::Mutex::new(HashMap::new()),
                ui_access_env: std::sync::Mutex::new((None, None)),
                plan_windows: std::sync::Mutex::new(plan_usage),
                limits_read: Mutex::new(()),
                limits_reads: std::sync::atomic::AtomicU64::new(0),
                limits_problems: std::sync::Mutex::default(),
            }),
        }
    }

    pub fn note_plan_usage(&self, usage: PlanUsage) -> bool {
        let mut kept = self
            .inner
            .plan_windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        newer_plan_usage(&mut kept, usage)
    }

    pub async fn keep_plan_usage(&self, usage: PlanUsage) {
        if !self.note_plan_usage(usage) {
            return;
        }
        let Ok(text) = serde_json::to_string(&self.plan_usage()) else {
            return;
        };
        let saved = blocking(&self.inner.store, move |store| {
            store.kv_set(PLAN_USAGE_KEY, &text)
        })
        .await;
        if let Err(err) = saved {
            tracing::warn!(%err, "the plan limits could not be kept");
        }
    }

    pub async fn refresh_plan_usage(&self) {
        use std::sync::atomic::Ordering;
        let before = self.inner.limits_reads.load(Ordering::SeqCst);
        let _one = self.inner.limits_read.lock().await;
        if self.inner.limits_reads.load(Ordering::SeqCst) != before {
            return;
        }
        let mut asked = tokio::task::JoinSet::new();
        for info in self.engines().await {
            let agent = info.acp.map(|acp| acp.agent);
            if !info.installed || !askable(info.kind, agent.as_ref()) {
                continue;
            }
            let driver = self.inner.driver.clone();
            let engine = info.kind;
            asked.spawn(async move {
                let read = driver.read_plan_usage(engine, agent.clone());
                let read = tokio::time::timeout(PLAN_USAGE_LIMIT, read)
                    .await
                    .unwrap_or_else(|_| Err(PLAN_USAGE_SLOW.to_owned()));
                ((engine, agent), read)
            });
        }
        while let Some(done) = asked.join_next().await {
            let Ok((key, read)) = done else {
                continue;
            };
            let problem = match read {
                Ok(Some(usage)) => {
                    self.keep_plan_usage(usage).await;
                    None
                }
                Ok(None) => None,
                Err(why) => Some(why),
            };
            let mut problems = self
                .inner
                .limits_problems
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match problem {
                Some(why) => problems.insert(key, why),
                None => problems.remove(&key),
            };
        }
        self.inner.limits_reads.fetch_add(1, Ordering::SeqCst);
    }

    pub fn plan_usage_problems(&self) -> PlanProblems {
        self.inner
            .limits_problems
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn plan_usage(&self) -> Vec<forge_core::engine::PlanUsage> {
        self.inner
            .plan_windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// A counter bumped whenever a turn's terminal bookkeeping finishes.
    pub fn turn_endings(&self) -> watch::Receiver<u64> {
        self.inner.ended.subscribe()
    }

    pub fn session_turn_endings(&self) -> tokio::sync::broadcast::Receiver<SessionId> {
        self.inner.session_ended.subscribe()
    }

    pub async fn session_turn(&self, session: SessionId) -> Option<TurnId> {
        match self.inner.state.lock().await.running.get(&session) {
            Some(RunningState::Running { turn, .. }) => Some(*turn),
            _ => None,
        }
    }

    pub async fn session_running(&self, session: SessionId) -> bool {
        self.inner.state.lock().await.running.contains_key(&session)
    }

    pub async fn checkout_running(&self, project: ProjectId) -> bool {
        let state = self.inner.state.lock().await;
        state.checkout_turns.values().any(|busy| *busy == project)
    }

    pub fn head_caps(&self) -> Arc<crate::hydra_wire::McpCaps> {
        Arc::clone(&self.inner.caps)
    }

    pub fn configure_lead_mcp(&self, config: LeadMcp) {
        *self
            .inner
            .lead_mcp
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(config);
    }

    pub fn on_fresh_conversation(&self, hook: FreshHook) {
        *self
            .inner
            .fresh_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    pub fn on_checkout_turn(&self, hook: forge_hydra::CheckoutHook) {
        *self
            .inner
            .checkout_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    async fn note_checkout_turn(&self, checkout: &Path) {
        let hook = self
            .inner
            .checkout_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(checkout.to_path_buf()).await;
        }
    }

    fn told(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Told>> {
        self.inner
            .told
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn note_fresh_conversation(&self, session: SessionId) {
        let hook = self
            .inner
            .fresh_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(session);
        }
    }

    pub fn configure_ui_access_env(&self, env: Option<String>, forge_root: Option<PathBuf>) {
        *self
            .inner
            .ui_access_env
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = (env, forge_root);
    }

    fn ui_access(&self, mode: AgentMode, is_head: bool, project_root: &Path) -> UiAccess {
        let (env, forge_root) = self
            .inner
            .ui_access_env
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if !crate::ui_wire::is_forge_project(forge_root.as_deref(), project_root) {
            return UiAccess::None;
        }
        match crate::ui_wire::ui_access_for(crate::ui_wire::dev_build(), env.as_deref(), is_head) {
            UiAccess::Drive if mode != AgentMode::Build => UiAccess::Read,
            access => access,
        }
    }

    /// Close rows left open by a daemon that exited before terminal bookkeeping ran.
    pub async fn close_open_turns(&self) -> Result<(), StoreError> {
        let open = blocking(&self.inner.store, |s| s.open_turns()).await?;
        for row in open {
            let turn = row.id;
            let session = row.session;
            let completion = TurnCompletion {
                outcome: TurnEnd::Interrupted,
                usage: TokenUsage::default(),
                resume_token: row.resume_token.clone(),
                checkpoint_ref: row.checkpoint_ref.clone(),
                ended_ms: now_ms(),
            };
            blocking(&self.inner.store, move |s| s.end_turn(turn, &completion)).await?;
            self.inner
                .hub
                .publish(NewEvent {
                    topic: Topic::session(session),
                    kind: "turn.notice".to_owned(),
                    payload: serde_json::json!({
                        "message": "Forge was closed during this turn"
                    }),
                })
                .await?;
            self.inner
                .hub
                .publish(
                    AgentEvent::TurnEnded {
                        turn,
                        end: TurnEnd::Interrupted,
                        usage: TokenUsage::default(),
                    }
                    .to_new_event(session),
                )
                .await?;
            if let Ok(row) = blocking(&self.inner.store, move |s| s.session_row(session)).await {
                self.inner
                    .hub
                    .publish(AgentEvent::SessionUpdated(row).to_new_event(session))
                    .await?;
            }
        }
        Ok(())
    }

    /// Open or create a project and report its git branch when the root itself is a work tree.
    pub async fn open_project(
        &self,
        root: PathBuf,
    ) -> Result<(Project, Option<String>), TurnError> {
        let dirs = ProjectDirs::open(&root).map_err(|err| TurnError::BadInput(err.to_string()))?;
        let root = dirs.root().to_path_buf();
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| root.to_string_lossy().into_owned());
        let store_root = root.clone();
        let project = blocking(&self.inner.store, move |s| {
            s.upsert_project(&store_root, &name)
        })
        .await?;
        let branch = self.inner.checkpointer.branch(&root).await;
        Ok((project, branch))
    }

    pub async fn list_sessions(&self, project: ProjectId) -> Result<Vec<SessionRow>, TurnError> {
        blocking(&self.inner.store, move |s| s.session_rows(project))
            .await
            .map_err(Into::into)
    }

    pub async fn create_session(&self, project: ProjectId) -> Result<SessionRow, TurnError> {
        let origin = crate::surface_wire::current_actor().map(|actor| format!("agent:{}", actor.0));
        let session = blocking(&self.inner.store, move |s| {
            let session = s.create_session(project, DEFAULT_SESSION_TITLE)?;
            if let Some(origin) = &origin
                && let Err(err) = s.put_session_origin(session.id, origin)
            {
                s.delete_session(session.id)?;
                return Err(err);
            }
            Ok(session)
        })
        .await?;
        let id = session.id;
        let row = blocking(&self.inner.store, move |s| s.session_row(id)).await?;
        self.publish_agent(AgentEvent::SessionUpdated(row.clone()), id)
            .await?;
        Ok(row)
    }

    pub async fn update_session(
        &self,
        session: SessionId,
        patch: SessionPatch,
    ) -> Result<SessionRow, TurnError> {
        if let Some(settings) = &patch.settings {
            validate_acp(settings.engine, settings.agent())?;
        }
        let row = blocking(&self.inner.store, move |s| {
            s.update_session(session, &patch)
        })
        .await
        .map_err(|err| match err {
            StoreError::NotFound("session") => TurnError::NoSuchSession,
            other => TurnError::Store(other),
        })?;
        self.publish_agent(AgentEvent::SessionUpdated(row.clone()), session)
            .await?;
        Ok(row)
    }

    async fn title_from_first_prompt(&self, session: SessionId, prompt: &str) {
        let Some(title) = title_from_prompt(prompt) else {
            return;
        };
        let patch = SessionPatch {
            title: Some(title),
            settings: None,
        };
        if let Err(err) = self.update_session(session, patch).await {
            tracing::warn!(%err, "session title could not be set from the first prompt");
        }
    }

    /// Delete a session, its rows and its checkpoint refs. Refused while a turn runs.
    pub async fn delete_session(&self, session: SessionId) -> Result<(), TurnError> {
        let row = self.session_row(session).await?;
        {
            let mut state = self.inner.state.lock().await;
            if state.running.contains_key(&session) {
                return Err(TurnError::SessionBusy("session already has a running turn"));
            }
            state.running.insert(
                session,
                RunningState::Claimed {
                    project: row.session.project,
                    counts_project: false,
                    rewind_claim: false,
                    stop: false,
                },
            );
        }
        let cleanup = ClaimCleanup {
            service: self.clone(),
            session,
        };
        let root = match self.project_root(row.session.project).await {
            Ok(root) => root,
            Err(err) => return Err(self.finish_claim_error(cleanup, err).await),
        };
        if let Err(err) = self
            .inner
            .checkpointer
            .delete_session_refs(&root, session)
            .await
        {
            return Err(self.finish_claim_error(cleanup, err).await);
        }
        if let Err(err) = blocking(&self.inner.store, move |s| s.delete_session(session)).await {
            return Err(self.finish_claim_error(cleanup, err).await);
        }
        self.told().remove(&session);
        cleanup.finish().await;
        Ok(())
    }

    pub async fn engines(&self) -> Vec<EngineInfo> {
        self.inner.driver.engines().await
    }

    pub async fn read_agent_options(
        &self,
        agent: AgentId,
        project: Option<ProjectId>,
    ) -> Result<(), TurnError> {
        let root = match project {
            Some(project) => Some(self.project_root(project).await?),
            None => None,
        };
        self.inner
            .driver
            .read_agent_options(&agent, root.as_deref())
            .await?;
        Ok(())
    }

    pub async fn add_agent(&self, agent: UserAgent) -> Result<(), TurnError> {
        self.inner.driver.add_agent(agent).await?;
        Ok(())
    }

    pub async fn remove_agent(&self, agent: AgentId) -> Result<(), TurnError> {
        self.inner.driver.remove_agent(&agent).await?;
        Ok(())
    }

    pub async fn start_turn(&self, start: StartTurn) -> Result<TurnId, TurnError> {
        let row = self.session_row(start.session).await?;
        let project_root = self.project_root(row.session.project).await?;
        self.start_turn_placed(
            start,
            project_root.clone(),
            project_root,
            None,
            Placing::default(),
        )
        .await
    }

    pub(crate) async fn start_spoken_turn(&self, start: StartTurn) -> Result<TurnId, TurnError> {
        let row = self.session_row(start.session).await?;
        let root = self.project_root(row.session.project).await?;
        let placing = Placing {
            spoken: true,
            ..Placing::default()
        };
        self.start_turn_placed(start, root.clone(), root, None, placing)
            .await
    }

    /// Start a daemon-owned turn at an explicit working tree. Editing heads pass their own
    /// slug so the engine process receives the per-head fence; ordinary turns use `start_turn`.
    pub async fn start_turn_in(
        &self,
        start: StartTurn,
        project_root: PathBuf,
        cwd: PathBuf,
        fence_slug: Option<&HeadSlug>,
    ) -> Result<TurnId, TurnError> {
        let placing = Placing {
            is_head: true,
            ..Placing::default()
        };
        self.start_turn_placed(start, project_root, cwd, fence_slug, placing)
            .await
    }

    async fn start_turn_placed(
        &self,
        start: StartTurn,
        project_root: PathBuf,
        cwd: PathBuf,
        fence_slug: Option<&HeadSlug>,
        placing: Placing,
    ) -> Result<TurnId, TurnError> {
        let Placing {
            is_head,
            follow_up,
            spoken,
        } = placing;
        let row = self.session_row(start.session).await?;
        let session = start.session;
        let mut roots = vec![project_root.clone()];
        if !start.attachments.is_empty() {
            roots.extend(
                blocking(&self.inner.store, move |s| {
                    if !crate::assistant_wire::in_home(s, session)? {
                        return Ok(Vec::new());
                    }
                    let listed = crate::assistant_wire::listed(s)?;
                    Ok(listed.into_iter().map(|project| project.root).collect())
                })
                .await?,
            );
        }
        let images = validate_attachments(&roots, &start.attachments)?;
        let pair = crate::pairs_wire::pair(&self.inner.store, row.settings.pair.as_ref()).await;
        let mut start = start;
        if let Some(pair) = &pair {
            let spec = pair.lead.clone();
            start.engine = spec.engine;
            start.model = spec.model;
            start.effort = spec.effort;
            if start.agent() != spec.agent.as_ref() {
                start.acp = spec.agent.map(AcpSelection::new);
            }
        }
        validate_acp(start.engine, start.agent())?;
        let images = if forge_core::attach::image_support(start.engine)
            == forge_core::attach::ImageSupport::None
        {
            if !images.is_empty() {
                tracing::info!(
                    engine = ?start.engine,
                    count = images.len(),
                    "engine takes no images; sending the text alone"
                );
            }
            Vec::new()
        } else {
            images
        };
        let engine_name = self
            .inner
            .driver
            .engines()
            .await
            .into_iter()
            .find(|engine| engine.is(start.engine, start.agent()) && engine.installed)
            .map(|engine| match engine.acp {
                Some(acp) => acp.name,
                None => format!("{:?}", engine.kind),
            });
        let Some(engine_name) = engine_name else {
            return Err(if pair.is_some() {
                TurnError::PairLeadNoEngine(start.engine)
            } else {
                TurnError::NoEngine
            });
        };

        let turns = blocking(&self.inner.store, move |s| s.turns(start.session)).await?;
        let first_turn = turns.is_empty();
        let engine_switched = turns.last().is_some_and(|last| {
            last.engine != start.engine || last.agent.as_ref() != start.agent()
        });
        let policy = forge_engines::modes::resolve(
            start.mode,
            start.engine,
            start.model.clone(),
            row.settings.ask_model.clone(),
        );
        let mut prompt = start.prompt.clone();
        if spoken {
            prompt = format!("{}\n\n{prompt}", forge_core::surface::assistant::SPOKEN);
        }
        if !policy.prompt_prefix.is_empty() {
            prompt = format!("{}\n\n{prompt}", policy.prompt_prefix);
        }
        let rewind_note = self.read_rewind_note(start.session).await?;
        if let Some(checkpoint) = rewind_note {
            prompt =
                format!("forge note: files were rewound to checkpoint {checkpoint}.\n\n{prompt}");
        }
        if pair.is_some() {
            let notices = blocking(&self.inner.store, move |s| {
                s.undelivered_notices(start.session)
            })
            .await?;
            if !notices.is_empty() {
                let ids: Vec<_> = notices.iter().map(|notice| notice.id).collect();
                blocking(&self.inner.store, move |s| s.mark_delivered(&ids, now_ms())).await?;
                let text = notices
                    .iter()
                    .map(|notice| format!("- {}", notice.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                prompt = format!("Hydra head notices:\n{text}\n\n{prompt}");
            }
        }
        let lead_text = match pair.as_ref().filter(|_| start.mode == AgentMode::Build) {
            Some(pair) => {
                let data = self
                    .inner
                    .lead_mcp
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_ref()
                    .map(|config| config.data_dir.clone());
                let roles =
                    crate::pairs_wire::lead_roles(&self.inner.store, data, &project_root, pair)
                        .await;
                Some(forge_hydra::lead_prefix(pair, &roles))
            }
            None => None,
        };
        let is_acp = start.engine == EngineKind::Acp;
        let in_checkout = !is_head && may_write_checkout(&start);
        let requested_effort = start
            .effort
            .as_ref()
            .filter(|_| !is_acp)
            .map(|level| {
                effort(level.as_str()).ok_or_else(|| {
                    TurnError::BadInput(format!("unknown effort level {}", level.as_str()))
                })
            })
            .transpose()?;
        let mut session_ended = self.inner.session_ended.subscribe();
        let mut waited_for_tail = false;
        loop {
            let running_turn = {
                let state = self.inner.state.lock().await;
                match state.running.get(&start.session) {
                    Some(RunningState::Running { turn, .. }) => Some(*turn),
                    Some(RunningState::Claimed { .. }) => {
                        return Err(TurnError::SessionBusy("session already has a running turn"));
                    }
                    None => None,
                }
            };
            let Some(turn) = running_turn else { break };
            let session = start.session;
            let ending = blocking(&self.inner.store, move |s| s.turns(session))
                .await?
                .iter()
                .any(|row| row.id == turn && row.ended_ms.is_some());
            if !ending || waited_for_tail {
                return Err(TurnError::SessionBusy("session already has a running turn"));
            }
            waited_for_tail = true;
            let _ = tokio::time::timeout(TURN_TAIL_WAIT, async {
                loop {
                    match session_ended.recv().await {
                        Ok(ended) if ended != session => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        _ => break,
                    }
                }
            })
            .await;
        }
        {
            let mut state = self.inner.state.lock().await;
            if state.running.contains_key(&start.session) {
                return Err(TurnError::SessionBusy("session already has a running turn"));
            }
            if state.rewinding_projects.contains(&row.session.project) {
                return Err(TurnError::SessionBusy(
                    "project files are being rewound; try again when it finishes",
                ));
            }
            *state.project_turns.entry(row.session.project).or_insert(0) += 1;
            state.running.insert(
                start.session,
                RunningState::Claimed {
                    project: row.session.project,
                    counts_project: true,
                    rewind_claim: false,
                    stop: false,
                },
            );
            if in_checkout {
                state
                    .checkout_turns
                    .insert(start.session, row.session.project);
            }
            if follow_up > 0 {
                state.follow_ups.insert(start.session, follow_up);
            } else {
                state.follow_ups.remove(&start.session);
            }
        }
        let cleanup_claim = ClaimCleanup {
            service: self.clone(),
            session: start.session,
        };
        if in_checkout {
            self.note_checkout_turn(&project_root).await;
        }
        let seed = match blocking(&self.inner.store, move |s| s.take_seed(start.session)).await {
            Ok(seed) => seed,
            Err(err) => return Err(self.finish_claim_error(cleanup_claim, err).await),
        };
        let fresh = seed.as_ref().is_some_and(|(_, fresh, _)| *fresh);
        let resume = if fresh {
            None
        } else {
            let agent = start.agent().cloned();
            match blocking(&self.inner.store, move |s| {
                s.last_resume_token(start.session, start.engine, agent.as_ref())
            })
            .await
            {
                Ok(resume) => resume,
                Err(err) => {
                    self.restore_seed(start.session, seed).await;
                    return Err(self.finish_claim_error(cleanup_claim, err).await);
                }
            }
        };
        if resume.is_none() {
            self.note_fresh_conversation(start.session);
        }

        let project_id = row.session.project;
        let facts = {
            let (session, engine) = (start.session, start.engine);
            let (agent, model) = (start.agent().cloned(), policy.model.clone());
            blocking(&self.inner.store, move |s| {
                primer_state(
                    s,
                    project_id,
                    session,
                    engine,
                    agent.as_ref(),
                    model.as_ref(),
                )
            })
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(%err, "primer facts could not be read");
                PrimerState::default()
            })
        };
        let used = facts.context.map(|(used, _)| used);
        let before = if resume.is_some() {
            let known = self.told().get(&start.session).cloned();
            known.filter(|told| told.still_there(&start, used))
        } else {
            None
        };
        let mut told = Told {
            engine: start.engine,
            agent: start.agent().cloned(),
            lead: before.as_ref().and_then(|told| told.lead.clone()),
            standing: before.as_ref().and_then(|told| told.standing.clone()),
            assistant: before.as_ref().is_some_and(|told| told.assistant),
            name: before.as_ref().and_then(|told| told.name.clone()),
            context: used,
            turns: before.as_ref().map_or(0, |told| told.turns) + 1,
        };
        if let Some(text) = lead_text {
            if told.lead.as_ref() == Some(&text) {
                prompt = format!("{}\n\n{prompt}", forge_hydra::LEAD_REMINDER);
            } else {
                prompt = format!("{text}\n\n{prompt}");
                told.lead = Some(text);
            }
        }

        let guard = self.inner.busy.guard();
        if first_turn {
            let tracked = match self
                .inner
                .checkpointer
                .snapshot(&project_root, start.session, 0)
                .await
            {
                Ok(checkpoint) => checkpoint.is_some(),
                Err(err) => {
                    tracing::warn!(%err, "initial checkpoint failed");
                    false
                }
            };
            if let Err(err) = self
                .publish_agent(
                    AgentEvent::CheckpointCreated { n: 0, tracked },
                    start.session,
                )
                .await
            {
                tracing::warn!(%err, "initial checkpoint event could not be published");
            }
        }

        let pair_lead_build = pair.is_some() && start.mode == AgentMode::Build;
        let browser_access = match start.mode {
            AgentMode::Build => BrowserAccess::Full,
            AgentMode::Plan | AgentMode::Ask => BrowserAccess::ReadOnly,
        };
        let scope = if pair_lead_build {
            McpScope::heads_and_index()
        } else {
            McpScope::index_only()
        }
        .with_index(
            crate::index_wire::backend_setting(&self.inner.store, row.session.project).await,
        )
        .with_browser(browser_access)
        .with_build(start.mode == AgentMode::Build)
        .with_ui(self.ui_access(start.mode, is_head, &project_root));
        let engine_mcp = if is_acp {
            McpMode::AcpSession
        } else {
            CliRegistry::builtin()
                .spec(start.engine)
                .map(|spec| spec.mcp)
                .unwrap_or(McpMode::Unsupported)
        };
        let lead_mcp = self
            .inner
            .lead_mcp
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .filter(|_| engine_mcp != McpMode::Unsupported || pair_lead_build);
        let data_folder = lead_mcp.as_ref().map(|config| config.data_dir.clone());
        let lead_cap = lead_mcp
            .is_some()
            .then(|| self.inner.caps.mint(start.session, scope));
        let servers = crate::mcp_attach::servers_for(
            &self.inner.store,
            lead_mcp.as_ref().map(|config| config.data_dir.as_path()),
            start.session,
            start.mode,
            is_head,
        )
        .await;
        let session = start.session;
        let lean = is_head
            && start.engine == EngineKind::Claude
            && blocking(&self.inner.store, move |s| s.head_by_session(session))
                .await
                .is_ok_and(|head| head.is_some());
        let claude_settings = match lead_mcp
            .as_ref()
            .filter(|_| lean)
            .and_then(|config| Some((config.data_dir.clone(), config.claude_home.clone()?)))
        {
            Some((data, home)) => {
                crate::head_start::settings_file(
                    data,
                    start.session,
                    home,
                    vec![project_root.clone(), cwd.clone()],
                )
                .await
            }
            None => None,
        };
        let mcp = lead_cap
            .clone()
            .zip(lead_mcp)
            .map(|(cap, config)| McpAttach {
                exe: config.exe,
                data_dir: config.data_dir,
                cap,
                scope,
                max_wait_s: wait_cap(start.engine, config.max_wait_s, row.settings.idle_timeout_s),
                servers,
                direct: None,
            });
        let brief_note = {
            let (session, reads) = (start.session, mcp.is_some());
            blocking(&self.inner.store, move |s| {
                crate::planner_wire::brief_note(s, session, reads)
            })
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(%err, "the task brief note could not be read");
                None
            })
        };
        let news = if mcp.is_some() {
            let session = start.session;
            blocking(&self.inner.store, move |s| {
                crate::assistant_wire::news(s, session)
            })
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(%err, "the assistant's work could not be read");
                None
            })
        } else {
            None
        };
        let prompt = match news.as_ref().and_then(|news| news.line.as_ref()) {
            Some(line) => format!("{line}\n\n{prompt}"),
            None => prompt,
        };
        let facts_now = match news {
            Some(_) => blocking(&self.inner.store, crate::assistant_wire::facts)
                .await
                .map_err(|err| tracing::warn!(%err, "the assistant's facts could not be read"))
                .ok(),
            None => None,
        };
        let prompt = match facts_now {
            Some(now) => {
                let known = told.name.replace(now.lines.clone());
                if !std::mem::replace(&mut told.assistant, true) {
                    let notes = now
                        .notes
                        .map(|notes| format!("{notes}\n"))
                        .unwrap_or_default();
                    format!(
                        "{}\n{}\n{notes}\n{prompt}",
                        forge_core::surface::assistant::NOTE,
                        now.lines
                    )
                } else if known.as_ref() != Some(&now.lines) {
                    format!("{}\n\n{prompt}", now.lines)
                } else {
                    prompt
                }
            }
            None => prompt,
        };
        let prompt = match &brief_note {
            Some(note) => format!("{note}\n\n{prompt}"),
            None => prompt,
        };
        let prompt = match &seed {
            Some((text, _, _)) => format!("{text}\n\n{prompt}"),
            None => prompt,
        };
        let engine_label = match policy.model.as_ref() {
            Some(model) => format!("{} {}", engine_name.to_lowercase(), model.as_str()),
            None => engine_name.to_lowercase(),
        };
        let offer = {
            let (session, text, engine) =
                (start.session, start.prompt.clone(), engine_label.clone());
            let (fresh_one, tools, rewound) =
                (resume.is_none(), mcp.is_some(), rewind_note.is_some());
            blocking(&self.inner.store, move |s| {
                crate::brain_wire::offer(
                    s,
                    &crate::brain_wire::Starting {
                        session,
                        prompt: &text,
                        engine: &engine,
                        fresh: fresh_one,
                        is_head,
                        rewound,
                        tools,
                    },
                )
            })
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(%err, "lessons could not be read");
                crate::brain_wire::Offer::default()
            })
        };
        let prompt = match &offer.block {
            Some(block) => format!("{block}\n\n{prompt}"),
            None => prompt,
        };
        let prompt = if mcp.is_some() {
            let primer_facts = forge_core::surface::PrimerFacts {
                project: &facts.project,
                project_id,
                session: start.session,
                mode: start.mode,
                engine: &engine_label,
                context: facts.context.filter(|_| !fresh && !engine_switched),
                compact_at_pct: facts.compact_at,
                ledger: facts.ledger.as_deref(),
                is_head,
                tools: false,
                brain: offer.learning,
                moment: offer.moment,
            };
            let short = forge_core::surface::primer(&primer_facts);
            let (full, note) = crate::library_wire::primer_skills(
                &self.inner.store,
                mcp.as_ref().map(|attach| attach.data_dir.as_path()),
                &project_root,
                project_id,
                start.session,
                forge_core::surface::primer(&forge_core::surface::PrimerFacts {
                    tools: true,
                    ..primer_facts
                }),
            )
            .await;
            if let Some(note) = note {
                crate::library_wire::post_missing_note(&self.inner.store, &self.inner.hub, note)
                    .await;
            }
            let standing = full.strip_prefix(&short).map(str::to_owned);
            let primer = if !is_acp && standing.is_some() && standing == told.standing {
                short
            } else {
                full
            };
            told.standing = standing;
            format!(
                "{primer}

{prompt}"
            )
        } else {
            prompt
        };
        let (ask_first, full, notes_only) = blocking(&self.inner.store, move |s| {
            let auto = crate::rules_wire::auto_rule(s, project_id, start.session, now_ms())?;
            let full = crate::rules_wire::full_rule(s, project_id, start.session, now_ms())?;
            let notes = crate::assistant_wire::in_home(s, start.session)?;
            Ok((auto.is_some() && full.is_none(), full.is_some(), notes))
        })
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(%err, "the approval mode could not be read; the engine asks first");
            (true, false, false)
        });
        let request = TurnRequest {
            claude_settings,
            notes_only,
            ask_first,
            full_control: data_folder.filter(|_| full),
            images,
            prompt,
            model: policy.model.as_ref().map(|m| m.as_str().to_owned()),
            resume,
            mode: policy.turn_mode,
            effort: requested_effort,
            mcp,
            timeouts: row
                .settings
                .idle_timeout_s
                .map(|idle| TimeoutPolicy {
                    idle: Duration::from_secs(u64::from(idle)),
                    ..TimeoutPolicy::default()
                })
                .unwrap_or_default(),
            acp: start.acp.as_ref().map(|acp| AcpTurn {
                agent: acp.agent.clone(),
                model: policy.model.as_ref().map(|m| m.as_str().to_owned()),
                effort: start.effort.as_ref().map(|e| e.as_str().to_owned()),
                options: acp.options.clone(),
                forge_mode: start.mode,
            }),
        };
        let fence = match fence_slug.map(|slug| {
            ProjectDirs::open(&project_root)
                .and_then(|dirs| ProcessFence::for_head(&dirs, slug.as_str()))
                .map_err(|err| TurnError::BadInput(err.to_string()))
        }) {
            None => None,
            Some(Ok(fence)) => Some(fence),
            Some(Err(err)) => {
                if let Some(cap) = &lead_cap {
                    self.inner.caps.revoke_cap(cap);
                }
                drop(guard);
                self.restore_seed(start.session, seed).await;
                return Err(self.finish_claim_error(cleanup_claim, err).await);
            }
        };
        let driven = match self
            .inner
            .driver
            .start_turn_fenced(&cwd, start.engine, request, fence.as_ref())
            .await
        {
            Ok(turn) => turn,
            Err(err) => {
                if let Some(cap) = &lead_cap {
                    self.inner.caps.revoke_cap(cap);
                }
                drop(guard);
                self.restore_seed(start.session, seed).await;
                return Err(self.finish_claim_error(cleanup_claim, err).await);
            }
        };

        let mut stored_start = start.clone();
        stored_start.model = policy.model.clone();
        let started_ms = now_ms();
        let turn_row = match blocking(&self.inner.store, move |s| {
            s.begin_turn(&stored_start, started_ms)
        })
        .await
        {
            Ok(row) => row,
            Err(err) => {
                if let Some(cap) = &lead_cap {
                    self.inner.caps.revoke_cap(cap);
                }
                driven.interrupt.interrupt();
                drop(guard);
                self.restore_seed(start.session, seed).await;
                return Err(self.finish_claim_error(cleanup_claim, err).await);
            }
        };
        if let Some(cap) = &lead_cap {
            self.inner.caps.attach(cap, turn_row.id);
        }
        let retry_seed = seed.clone().filter(|_| fresh);
        if fresh {
            self.mark_compacted(start.session, turn_row.n, seed).await;
        }

        {
            let mut state = self.inner.state.lock().await;
            let claimed = state.running.insert(
                start.session,
                RunningState::Running {
                    project: row.session.project,
                    turn: turn_row.id,
                    interrupt: Arc::clone(&driven.interrupt),
                },
            );
            if let Some(RunningState::Claimed { stop: true, .. }) = claimed {
                driven.interrupt.interrupt();
            }
        }
        let news = news.filter(|news| news.line.is_some()).map(Arc::new);
        if let Some(news) = news.clone() {
            let session = start.session;
            let marked = blocking(&self.inner.store, move |s| {
                crate::assistant_wire::mark_told(s, session, &news)
            })
            .await;
            if let Err(err) = marked {
                tracing::warn!(%err, "the assistant's told work could not be kept");
            }
        }
        if brief_note.is_some() {
            let key = crate::planner_wire::brief_flag(start.session);
            if let Err(err) = blocking(&self.inner.store, move |s| s.kv_set(&key, "")).await {
                tracing::warn!(%err, "the task brief note could not be cleared");
            }
        }
        if rewind_note.is_some() {
            let key = rewind_key(start.session);
            if let Err(err) = blocking(&self.inner.store, move |s| s.kv_set(&key, "")).await {
                tracing::warn!(%err, "rewind note could not be cleared");
            }
        }

        if engine_switched
            && let Err(err) = self
                .publish_notice(
                    start.session,
                    format!(
                        "engine switched to {engine_name}; this engine starts without the previous engine's memory"
                    ),
                )
                .await
        {
            tracing::warn!(%err, "engine switch notice could not be published");
        }
        if let Err(err) = self
            .publish_agent(
                AgentEvent::TurnStarted {
                    turn: turn_row.id,
                    n: turn_row.n,
                    mode: start.mode,
                    engine: start.engine,
                    model: policy.model,
                    effort: start.effort.clone(),
                    prompt: start.prompt.clone(),
                    attachments: start.attachments.clone(),
                    approves_plan: start.approves_plan,
                    agent: start.agent().cloned(),
                },
                start.session,
            )
            .await
        {
            tracing::warn!(%err, "turn start event could not be published");
        }
        let (session, n) = (start.session, turn_row.n);
        match blocking(&self.inner.store, move |s| {
            crate::brain_wire::given(s, session, n, &offer)
        })
        .await
        {
            Ok(event) => {
                crate::brain_wire::publish(&self.inner.hub, event.into_iter().collect()).await;
            }
            Err(err) => tracing::warn!(%err, "given lessons could not be kept"),
        }
        if first_turn && row.session.title == DEFAULT_SESSION_TITLE {
            self.title_from_first_prompt(start.session, &start.prompt)
                .await;
        }

        let turn_id = turn_row.id;
        cleanup_claim.disarm();
        tokio::spawn(self.clone().run_turn(TurnRun {
            row: turn_row,
            project_root,
            events: driven.events,
            busy: guard,
            is_head,
            retry_seed,
            told,
            news,
        }));
        Ok(turn_id)
    }

    async fn finish_claim_error<E: Into<TurnError>>(
        &self,
        cleanup: ClaimCleanup,
        err: E,
    ) -> TurnError {
        cleanup.finish().await;
        err.into()
    }

    pub(crate) async fn person_wait(&self, session: SessionId) -> Option<PersonWait> {
        let state = self.inner.state.lock().await;
        match state.running.get(&session) {
            Some(RunningState::Running { interrupt, .. }) => interrupt.person_wait(),
            _ => None,
        }
    }

    pub(crate) async fn any_running(&self) -> bool {
        !self.inner.state.lock().await.running.is_empty()
    }

    pub(crate) async fn interrupt_sessions(
        &self,
        pick: impl Fn(SessionId) -> bool,
    ) -> Vec<SessionId> {
        let mut sessions = Vec::new();
        let mut controls: Vec<Arc<dyn TurnInterrupt>> = Vec::new();
        {
            let mut state = self.inner.state.lock().await;
            for (session, state) in &mut state.running {
                if !pick(*session) {
                    continue;
                }
                match state {
                    RunningState::Running { interrupt, .. } => {
                        controls.push(Arc::clone(interrupt));
                    }
                    RunningState::Claimed {
                        counts_project: true,
                        stop,
                        ..
                    } => *stop = true,
                    RunningState::Claimed { .. } => continue,
                }
                sessions.push(*session);
            }
        }
        for control in controls {
            control.interrupt();
        }
        sessions
    }

    /// Interrupt a running turn. Repeating it or interrupting after completion is a no-op.
    pub async fn interrupt_turn(&self, turn: TurnId) {
        let control = {
            let state = self.inner.state.lock().await;
            state.running.values().find_map(|state| match state {
                RunningState::Running {
                    turn: id,
                    interrupt,
                    ..
                } if *id == turn => Some(Arc::clone(interrupt)),
                _ => None,
            })
        };
        if let Some(control) = control {
            control.interrupt();
        }
    }

    pub async fn shutdown(&self) {
        let mut interrupted = std::collections::HashSet::new();
        let started = Instant::now();
        while started.elapsed() < SHUTDOWN_WAIT {
            let controls: Vec<(TurnId, Arc<dyn TurnInterrupt>)> = {
                let state = self.inner.state.lock().await;
                if state.running.is_empty() {
                    return;
                }
                state
                    .running
                    .values()
                    .filter_map(|state| match state {
                        RunningState::Running {
                            turn, interrupt, ..
                        } if !interrupted.contains(turn) => Some((*turn, Arc::clone(interrupt))),
                        _ => None,
                    })
                    .collect()
            };
            for (turn, control) in controls {
                interrupted.insert(turn);
                control.interrupt();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tracing::warn!("daemon shutdown finished with turns still marked running");
    }

    /// Rewind files to a checkpoint. The engine conversation itself is not rewound; the
    /// next prompt gets the one-line file rewind note recorded here.
    pub async fn rewind(&self, session: SessionId, checkpoint: u32) -> Result<(), TurnError> {
        let row = self.session_row(session).await?;
        {
            let mut state = self.inner.state.lock().await;
            if state.running.contains_key(&session) {
                return Err(TurnError::SessionBusy("session already has a running turn"));
            }
            if state.project_turns.contains_key(&row.session.project) {
                return Err(TurnError::SessionBusy(
                    "another session in this project has a running turn",
                ));
            }
            if state.rewinding_projects.contains(&row.session.project) {
                return Err(TurnError::SessionBusy(
                    "project files are already being rewound",
                ));
            }
            state.rewinding_projects.insert(row.session.project);
            state.running.insert(
                session,
                RunningState::Claimed {
                    project: row.session.project,
                    counts_project: false,
                    rewind_claim: true,
                    stop: false,
                },
            );
        }
        let cleanup = ClaimCleanup {
            service: self.clone(),
            session,
        };
        let guard = self.inner.busy.guard();
        let result = self.rewind_claimed(&row, checkpoint).await;
        drop(guard);
        cleanup.finish().await;
        result
    }

    async fn rewind_claimed(&self, row: &SessionRow, checkpoint: u32) -> Result<(), TurnError> {
        let session = row.session.id;
        let root = self.project_root(row.session.project).await?;
        let restored = self
            .inner
            .checkpointer
            .restore(&root, &CheckpointRef::new(session, checkpoint))
            .await?;
        let key = rewind_key(session);
        blocking(&self.inner.store, move |s| {
            s.kv_set(&key, &checkpoint.to_string())
        })
        .await?;
        self.publish_agent(
            AgentEvent::SessionRewound {
                to: checkpoint,
                restored: restored.restored,
            },
            session,
        )
        .await?;
        if let Ok(row) = self.session_row(session).await {
            self.publish_agent(AgentEvent::SessionUpdated(row), session)
                .await?;
        }
        Ok(())
    }

    async fn session_row(&self, session: SessionId) -> Result<SessionRow, TurnError> {
        blocking(&self.inner.store, move |s| s.session_row(session))
            .await
            .map_err(|err| match err {
                StoreError::NotFound("session") => TurnError::NoSuchSession,
                other => TurnError::Store(other),
            })
    }

    pub async fn project_root(&self, project: ProjectId) -> Result<PathBuf, TurnError> {
        let root = blocking(&self.inner.store, move |s| {
            s.projects().and_then(|projects| {
                projects
                    .into_iter()
                    .find(|p| p.id == project)
                    .map(|p| p.root)
                    .ok_or(StoreError::NotFound("project"))
            })
        })
        .await?;
        Ok(root)
    }

    pub async fn head_worktree(
        &self,
        project: ProjectId,
        head: forge_core::hydra::HeadId,
    ) -> Result<PathBuf, TurnError> {
        let root = self.project_root(project).await?;
        let rec = blocking(&self.inner.store, move |s| s.head(head)).await?;
        let lead = blocking(&self.inner.store, move |s| s.session_row(rec.lead)).await?;
        if lead.session.project != project || rec.branch.is_none() {
            return Err(TurnError::BadInput(format!(
                "head {} has no worktree in this project; list heads with team.list",
                head.0
            )));
        }
        let dirs = forge_paths::project::ProjectDirs::open(&root)
            .map_err(|err| TurnError::BadInput(err.to_string()))?;
        Ok(dirs.head_worktree(rec.slug.as_str()))
    }

    /// Whether any running turn or rewind currently owns writes in this project's work tree.
    pub async fn project_busy(&self, project: ProjectId) -> bool {
        let state = self.inner.state.lock().await;
        state.project_turns.contains_key(&project) || state.rewinding_projects.contains(&project)
    }

    pub async fn project_busy_except(&self, project: ProjectId, own: Option<SessionId>) -> bool {
        let state = self.inner.state.lock().await;
        state.rewinding_projects.contains(&project)
            || state.running.iter().any(|(session, running)| {
                Some(*session) != own && running.counts_project() && running.project() == project
            })
    }

    async fn read_rewind_note(&self, session: SessionId) -> Result<Option<u32>, TurnError> {
        let key = rewind_key(session);
        let read_key = key.clone();
        let value = blocking(&self.inner.store, move |s| s.kv_get(&read_key)).await?;
        let Some(value) = value else { return Ok(None) };
        if value.is_empty() {
            return Ok(None);
        }
        Ok(value.parse::<u32>().ok())
    }

    async fn publish_agent(&self, event: AgentEvent, session: SessionId) -> Result<(), TurnError> {
        self.inner.hub.publish(event.to_new_event(session)).await?;
        Ok(())
    }

    async fn publish_notice(&self, session: SessionId, message: String) -> Result<(), TurnError> {
        self.inner
            .hub
            .publish(NewEvent {
                topic: Topic::session(session),
                kind: "turn.notice".to_owned(),
                payload: serde_json::json!({ "message": message }),
            })
            .await?;
        Ok(())
    }

    async fn keep_context(
        &self,
        row: &TurnRow,
        running_model: Option<ModelId>,
        tokens: u64,
        window: Option<u64>,
    ) {
        let (session, turn, engine) = (row.session, row.id, row.engine);
        let owner =
            crate::ledger_wire::window_owner(engine, row.agent.as_ref(), row.model.as_ref());
        let kept = blocking(&self.inner.store, move |s| {
            s.set_turn_context(turn, tokens)?;
            let window = match window {
                Some(window) => Some(window),
                None if crate::ledger_wire::kept_window(s, session, &owner)?.is_some() => None,
                None => context_window(engine, running_model.as_ref()).map(u64::from),
            };
            match window {
                Some(window) => s.kv_set(
                    &crate::ledger_wire::window_key(session),
                    &format!("{window} {owner}"),
                ),
                None => Ok(()),
            }
        })
        .await;
        if let Err(err) = kept {
            tracing::warn!(%err, "context size could not be kept");
        }
    }

    async fn run_turn(self, run: TurnRun) {
        let session = run.row.session;
        let mut events = run.events;
        let mut coalescer = DeltaCoalescer::new();
        let mut pc_words = crate::pc_wire::Masker::default();
        let mut terminal = None;
        let mut usage = TokenUsage::default();
        let mut running_model = run.row.model.clone();
        let mut resume_token: Option<ResumeToken> = None;
        let acp = run.row.engine == EngineKind::Acp;
        let mut acp_cost: Option<(String, u64, Option<u64>)> = None;
        let mut context = ContextPeak {
            peak: run.told.context,
            compacted: false,
        };

        let mut watch = crate::brain_wire::Watch::default();

        while let Some(mut event) = coalescer.next(&mut events).await {
            if let Some(what) = watch.feed(&event, acp) {
                let n = run.row.n;
                let kept = blocking(&self.inner.store, move |s| {
                    crate::brain_wire::noticed(s, session, n, what)
                })
                .await;
                if let Err(err) = kept {
                    tracing::warn!(%err, "what the turn showed could not be kept for the brain");
                }
            }
            match &mut event {
                EngineEvent::SessionStarted {
                    resume,
                    session_id,
                    model,
                    ..
                } => {
                    if let Some(model) = model.as_deref().and_then(|m| ModelId::try_from(m).ok()) {
                        running_model = Some(model);
                    }
                    if let Some(token) = resume.clone() {
                        let turn = run.row.id;
                        let kept = token.clone();
                        if let Err(err) =
                            blocking(&self.inner.store, move |s| s.set_turn_resume(turn, &kept))
                                .await
                        {
                            tracing::warn!(%err, "the conversation of a running turn could not be kept");
                        }
                        resume_token = Some(token);
                    }
                    if acp {
                        let key = acp_cost_key(run.row.agent.as_ref(), session_id.as_str());
                        let read = key.clone();
                        let base = blocking(&self.inner.store, move |s| s.kv_get(&read))
                            .await
                            .ok()
                            .flatten()
                            .and_then(|value| value.parse::<u64>().ok())
                            .unwrap_or(0);
                        acp_cost = Some((key, base, None));
                    }
                }
                EngineEvent::Usage { usage: current } => {
                    if let Some((_, base, total)) = acp_cost.as_mut()
                        && let Some(cumulative) = current.cost_usd_micros
                    {
                        *total = Some(cumulative);
                        current.cost_usd_micros = Some(cumulative.saturating_sub(*base));
                    }
                    usage = *current;
                }
                EngineEvent::ContextUsed { tokens, window } => {
                    context.saw(*tokens);
                    self.keep_context(&run.row, running_model.clone(), *tokens, *window)
                        .await;
                }
                EngineEvent::PlanUsage { usage } => self.keep_plan_usage(usage.clone()).await,
                EngineEvent::Exited { outcome } => terminal = Some(*outcome),
                _ => {}
            }
            pc_words.hide(&mut event);
            if let Err(err) = self.inner.hub.publish(event.to_new_event(session)).await {
                tracing::warn!(%err, "turn event could not be persisted");
            }
            if matches!(event, EngineEvent::Exited { .. }) {
                break;
            }
        }
        let outcome = match terminal {
            Some(outcome) => outcome,
            None => {
                let outcome = TurnEnd::Failed {
                    kind: EngineErrorKind::Internal,
                };
                let event = EngineEvent::Exited { outcome };
                if let Err(err) = self.inner.hub.publish(event.to_new_event(session)).await {
                    tracing::warn!(%err, "synthetic terminal event could not be persisted");
                }
                outcome
            }
        };
        if let Some((key, _, Some(total))) = acp_cost {
            let value = total.to_string();
            if let Err(err) = blocking(&self.inner.store, move |s| s.kv_set(&key, &value)).await {
                tracing::warn!(%err, "ACP session cost could not be kept");
            }
        }

        let checkpoint = match self
            .inner
            .checkpointer
            .snapshot(&run.project_root, session, run.row.n)
            .await
        {
            Ok(checkpoint) => checkpoint,
            Err(err) => {
                tracing::warn!(%err, "post-turn checkpoint failed");
                if let Err(err) = self
                    .publish_notice(
                        session,
                        "checkpoint could not be created; the turn still finished".to_owned(),
                    )
                    .await
                {
                    tracing::warn!(%err, "checkpoint failure notice could not be published");
                }
                None
            }
        };
        if let Some((text, _, _)) = run.retry_seed
            && resume_token.is_none()
            && !matches!(outcome, TurnEnd::Completed { .. })
        {
            let kept = blocking(&self.inner.store, move |s| {
                if s.peek_seed(session)?.is_none() {
                    s.set_seed(session, &text, true, None, now_ms())?;
                }
                Ok(())
            })
            .await;
            if let Err(err) = kept {
                tracing::warn!(%err, "seed of a failed fresh turn could not be kept");
            }
        }
        if context.compacted {
            self.told().remove(&session);
        } else if matches!(outcome, TurnEnd::Completed { .. }) {
            self.told().insert(session, run.told);
        }
        if let Some(news) = run.news
            && !matches!(
                outcome,
                TurnEnd::Completed {
                    exit_code: None | Some(0)
                }
            )
        {
            let kept = blocking(&self.inner.store, move |s| {
                crate::assistant_wire::forget_told(s, session, &news)
            })
            .await;
            if let Err(err) = kept {
                tracing::warn!(%err, "the assistant's untold work could not be kept");
            }
        }
        let completion = forge_core::agent::TurnCompletion {
            outcome,
            usage,
            resume_token,
            checkpoint_ref: checkpoint.as_ref().map(CheckpointRef::name),
            ended_ms: now_ms(),
        };
        let turn = run.row.id;
        let mut state = self.inner.state.lock().await;
        if let Err(err) = blocking(&self.inner.store, move |s| s.end_turn(turn, &completion)).await
        {
            tracing::warn!(%err, "turn end could not be persisted");
        }
        let row = self.session_row(session).await;
        let remove = matches!(
            state.running.get(&session),
            Some(RunningState::Running { turn: id, .. }) if *id == turn
        );
        if remove {
            state.remove_session(session);
        }
        let chained = if remove {
            state.follow_ups.remove(&session).unwrap_or(0)
        } else {
            0
        };
        let pending_then = if remove && !run.is_head {
            blocking(&self.inner.store, move |s| s.peek_seed(session))
                .await
                .unwrap_or_else(|err| {
                    tracing::warn!(%err, "pending compaction could not be read");
                    None
                })
                .and_then(|(_, fresh, then)| then.filter(|_| fresh))
        } else {
            None
        };
        if let Err(err) = self
            .publish_agent(
                AgentEvent::TurnEnded {
                    turn,
                    end: outcome,
                    usage,
                },
                session,
            )
            .await
        {
            tracing::warn!(%err, "turn end event could not be published");
        }
        if let Err(err) = self
            .publish_agent(
                AgentEvent::CheckpointCreated {
                    n: run.row.n,
                    tracked: checkpoint.is_some(),
                },
                session,
            )
            .await
        {
            tracing::warn!(%err, "checkpoint event could not be published");
        }
        if let Ok(row) = row
            && let Err(err) = self
                .publish_agent(AgentEvent::SessionUpdated(row), session)
                .await
        {
            tracing::warn!(%err, "session update event could not be published");
        }
        drop(state);
        self.inner.caps.revoke_turn(turn);
        let _ = self.inner.session_ended.send(session);
        self.inner
            .ended
            .send_modify(|value| *value = value.wrapping_add(1));
        drop(run.busy);
        let Some(then) = pending_then else { return };
        if matches!(outcome, TurnEnd::Completed { .. }) {
            self.follow_up(session, then, chained.saturating_add(1), run.row.mode)
                .await;
        } else if let Err(err) = self
            .publish_notice(
                session,
                "the compaction's follow-up did not start because the turn did not complete; your next message starts the fresh conversation".to_owned(),
            )
            .await
        {
            tracing::warn!(%err, "follow-up notice could not be published");
        }
    }

    fn follow_up(
        &self,
        session: SessionId,
        then: String,
        chained: u8,
        ended_mode: AgentMode,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let service = self.clone();
        Box::pin(async move {
            let started = async {
                let row = service.session_row(session).await?;
                let mut start = StartTurn::from_settings(
                    session,
                    format!("{FOLLOW_UP_PREFIX} {then}"),
                    &row.settings,
                );
                if ended_mode != AgentMode::Build {
                    start.mode = ended_mode;
                }
                let root = service.project_root(row.session.project).await?;
                service
                    .start_turn_placed(
                        start,
                        root.clone(),
                        root,
                        None,
                        Placing {
                            follow_up: chained,
                            ..Placing::default()
                        },
                    )
                    .await
            }
            .await;
            if let Err(err) = started
                && let Err(err) = service
                    .publish_notice(
                        session,
                        format!(
                            "the compaction's follow-up turn did not start: {err}; your next message starts the fresh conversation"
                        ),
                    )
                    .await
            {
                tracing::warn!(%err, "follow-up notice could not be published");
            }
        })
    }

    pub(crate) async fn queue_compaction(
        &self,
        session: SessionId,
        ledger: Option<LedgerView>,
        last_turns: Vec<TranscriptTurn>,
        then: Option<String>,
    ) -> Result<Result<(), SessionError>, TurnError> {
        let state = self.inner.state.lock().await;
        let running = state.running.contains_key(&session);
        if then.is_some() && !running {
            return Ok(Err(SessionError::Refused(format!(
                "session #{} has no running turn to follow; compact without then and send the prompt as the next message",
                session.0
            ))));
        }
        let chained = state
            .follow_ups
            .get(&session)
            .copied()
            .filter(|_| running)
            .unwrap_or(0);
        if then.is_some() && chained >= FOLLOW_UP_CHAIN {
            return Ok(Err(SessionError::Refused(format!(
                "{FOLLOW_UP_CHAIN} follow-up turns in a row already; compact without then and let the user continue"
            ))));
        }
        let queued = blocking(&self.inner.store, move |s| {
            match s.peek_seed(session)? {
                Some((_, true, Some(_))) => {
                    return Ok(Err(SessionError::Busy(format!(
                        "a compaction with a follow-up is already queued for session #{}",
                        session.0
                    ))));
                }
                Some((_, false, _)) => {
                    return Ok(Err(SessionError::Busy(format!(
                        "a hand-off seed waits for session #{}'s next turn; compact after that turn",
                        session.0
                    ))));
                }
                Some((_, true, None)) | None => {}
            }
            if then.is_some() && s.head_by_session(session)?.is_some() {
                return Ok(Err(SessionError::Refused(
                    "a Hydra head cannot queue a follow-up turn; its lead starts its turns"
                        .to_owned(),
                )));
            }
            let next = s
                .turns(session)?
                .iter()
                .map(|turn| turn.n)
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            let seed = seed_text(
                &SeedKind::Compact { epoch_turn: next },
                ledger.as_ref(),
                &last_turns,
                None,
            );
            s.set_seed(session, &seed, true, then.as_deref(), now_ms())?;
            Ok(Ok(()))
        })
        .await?;
        drop(state);
        Ok(queued)
    }

    async fn restore_seed(&self, session: SessionId, seed: Option<SeedRow>) {
        let Some((text, fresh, then)) = seed else {
            return;
        };
        let restored = blocking(&self.inner.store, move |s| {
            s.set_seed(session, &text, fresh, then.as_deref(), now_ms())
        })
        .await;
        if let Err(err) = restored {
            tracing::warn!(%err, "pending seed could not be restored");
        }
    }

    async fn mark_compacted(&self, session: SessionId, n: u32, seed: Option<SeedRow>) {
        if let Err(err) =
            blocking(&self.inner.store, move |s| s.set_context_epoch(session, n)).await
        {
            tracing::warn!(%err, "context epoch could not be kept");
            self.restore_seed(session, seed).await;
            return;
        }
        let event = NewEvent {
            topic: Topic::session(session),
            kind: COMPACTED_KIND.to_owned(),
            payload: serde_json::json!({ "session": session, "turn": n }),
        };
        if let Err(err) = self.inner.hub.publish(event).await {
            tracing::warn!(%err, "compaction event could not be published");
        }
        if let Err(err) = self
            .publish_notice(
                session,
                format!(
                    "compacted: a fresh engine conversation starts at turn {n}, seeded from the ledger and the last turns; the transcript and checkpoints stay"
                ),
            )
            .await
        {
            tracing::warn!(%err, "compaction notice could not be published");
        }
    }
}

#[derive(Default)]
struct PrimerState {
    project: String,
    context: Option<(u64, Option<u64>)>,
    compact_at: u8,
    ledger: Option<String>,
}

fn compact_at(store: &dyn Store, project: ProjectId) -> Result<u8, StoreError> {
    let Some(spec) = forge_core::settings::setting(COMPACT_AT_KEY) else {
        return Ok(DEFAULT_COMPACT_AT);
    };
    let rows = store.settings_rows(project)?;
    let layer = |owner: i64| {
        rows.iter()
            .find(|(layer, key, _, _)| *layer == owner && key == COMPACT_AT_KEY)
            .and_then(|(_, _, json, _)| serde_json::from_str::<serde_json::Value>(json).ok())
    };
    let (value, _) =
        forge_core::settings::resolve(spec, layer(0).as_ref(), layer(project.0).as_ref());
    Ok(value
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .map_or(DEFAULT_COMPACT_AT, |n| {
            n.clamp(MIN_COMPACT_AT, MAX_COMPACT_AT)
        }))
}

fn primer_state(
    store: &dyn Store,
    project: ProjectId,
    session: SessionId,
    engine: EngineKind,
    agent: Option<&AgentId>,
    model: Option<&ModelId>,
) -> Result<PrimerState, StoreError> {
    let name = store
        .projects()?
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.name)
        .unwrap_or_default();
    let epoch = store.context_epoch(session)?;
    let used = store
        .turn_contexts(session)?
        .into_iter()
        .rev()
        .filter(|(n, _)| *n >= epoch)
        .find_map(|(_, tokens)| tokens);
    let owner = crate::ledger_wire::window_owner(engine, agent, model);
    let window = crate::ledger_wire::kept_window(store, session, &owner)?
        .or_else(|| context_window(engine, model).map(u64::from));
    let ledger = store.ledger(session)?.and_then(|(rev, doc, updated_ms)| {
        serde_json::from_str::<Ledger>(&doc).ok().map(|ledger| {
            ledger_line(&LedgerView {
                session,
                rev,
                updated_ms,
                ledger,
            })
        })
    });
    Ok(PrimerState {
        project: name,
        context: used.map(|used| (used, window)),
        compact_at: compact_at(store, project)?,
        ledger,
    })
}

struct TurnRun {
    row: TurnRow,
    project_root: PathBuf,
    events: mpsc::Receiver<EngineEvent>,
    busy: crate::BusyGuard,
    is_head: bool,
    retry_seed: Option<SeedRow>,
    told: Told,
    news: Option<Arc<crate::assistant_wire::Ended>>,
}

struct ClaimCleanup {
    service: TurnService,
    session: SessionId,
}

impl ClaimCleanup {
    fn disarm(self) {}

    async fn finish(self) {
        let mut state = self.service.inner.state.lock().await;
        if matches!(
            state.running.get(&self.session),
            Some(RunningState::Claimed { .. })
        ) {
            state.remove_session(self.session);
        }
    }
}

fn effort(text: &str) -> Option<Effort> {
    match text.to_ascii_lowercase().as_str() {
        "low" => Some(Effort::Low),
        "medium" => Some(Effort::Medium),
        "high" => Some(Effort::High),
        "xhigh" => Some(Effort::XHigh),
        "max" => Some(Effort::Max),
        _ => None,
    }
}

fn validate_acp(engine: EngineKind, agent: Option<&AgentId>) -> Result<(), TurnError> {
    match (engine == EngineKind::Acp, agent) {
        (true, None) => Err(TurnError::BadInput("an ACP turn needs an agent".to_owned())),
        (false, Some(agent)) => Err(TurnError::BadInput(format!(
            "engine {engine:?} does not run the ACP agent {agent}"
        ))),
        _ => Ok(()),
    }
}

fn acp_cost_key(agent: Option<&AgentId>, acp_session: &str) -> String {
    let agent = agent.map(AgentId::as_str).unwrap_or_default();
    format!("acp.cost:{agent}:{acp_session}")
}

fn rewind_key(session: SessionId) -> String {
    format!("rewind-note:{}", session.0)
}

/// Checks every attachment and returns the absolute paths of the images among them.
fn validate_attachments(
    roots: &[PathBuf],
    attachments: &[PathBuf],
) -> Result<Vec<PathBuf>, TurnError> {
    let mut images = Vec::new();
    if attachments.is_empty() {
        return Ok(images);
    }
    if attachments.len() > forge_core::attach::MAX_ATTACHMENTS {
        return Err(TurnError::BadInput(
            forge_core::attach::AttachError::TooMany {
                max: forge_core::attach::MAX_ATTACHMENTS,
            }
            .to_string(),
        ));
    }
    let Some((root, others)) = roots.split_first() else {
        return Err(TurnError::BadInput("the chat has no folder".to_owned()));
    };
    let canonical_root = root
        .canonicalize()
        .map_err(|err| TurnError::BadInput(format!("project root cannot be read: {err}")))?;
    let mut allowed = vec![canonical_root];
    allowed.extend(others.iter().filter_map(|root| root.canonicalize().ok()));
    for attachment in attachments {
        let path = if attachment.is_absolute() {
            attachment.clone()
        } else {
            root.join(attachment)
        };
        let canonical = path.canonicalize().map_err(|err| {
            TurnError::BadInput(format!(
                "attachment {} cannot be read: {err}",
                attachment.display()
            ))
        })?;
        if !allowed.iter().any(|root| canonical.starts_with(root)) {
            return Err(TurnError::BadInput(format!(
                "attachment {} is outside the project. Attach it again from the composer so Forge keeps a copy inside the project.",
                attachment.display()
            )));
        }
        if forge_core::attach::is_image_path(&path) {
            let name = attachment
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let len = std::fs::metadata(&canonical)
                .map_err(|err| {
                    TurnError::BadInput(
                        forge_core::attach::AttachError::Unreadable {
                            name: name.clone(),
                            reason: err.to_string(),
                        }
                        .to_string(),
                    )
                })?
                .len();
            forge_core::attach::check_image_size(&name, len)
                .map_err(|err| TurnError::BadInput(err.to_string()))?;
            images.push(path);
        }
    }
    Ok(images)
}

enum PendingDelta {
    Text { text: String, started: Instant },
    Thinking { text: String, started: Instant },
}

impl PendingDelta {
    fn started(&self) -> Instant {
        match self {
            PendingDelta::Text { started, .. } | PendingDelta::Thinking { started, .. } => *started,
        }
    }

    fn len(&self) -> usize {
        match self {
            PendingDelta::Text { text, .. } | PendingDelta::Thinking { text, .. } => text.len(),
        }
    }

    fn same_kind(&self, event: &EngineEvent) -> bool {
        matches!(
            (self, event),
            (PendingDelta::Text { .. }, EngineEvent::TextDelta { .. })
                | (
                    PendingDelta::Thinking { .. },
                    EngineEvent::ThinkingDelta { .. }
                )
        )
    }

    fn push(&mut self, text: &str) {
        match self {
            PendingDelta::Text { text: existing, .. }
            | PendingDelta::Thinking { text: existing, .. } => existing.push_str(text),
        }
    }

    fn into_event(self) -> EngineEvent {
        match self {
            PendingDelta::Text { text, .. } => EngineEvent::TextDelta { text },
            PendingDelta::Thinking { text, .. } => EngineEvent::ThinkingDelta { text },
        }
    }
}

/// Merges adjacent same-kind deltas for up to 100 ms or 8 KiB. Any other event flushes
/// the pending delta first, so the persisted order remains causal.
pub(crate) struct DeltaCoalescer {
    pending: Option<PendingDelta>,
    ready: VecDeque<EngineEvent>,
}

impl DeltaCoalescer {
    pub(crate) fn new() -> Self {
        DeltaCoalescer {
            pending: None,
            ready: VecDeque::new(),
        }
    }

    pub(crate) fn feed(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::TextDelta { text } => self.feed_delta(text, false),
            EngineEvent::ThinkingDelta { text } => self.feed_delta(text, true),
            other => {
                self.flush_pending();
                self.ready.push_back(other);
            }
        }
    }

    fn feed_delta(&mut self, text: String, thinking: bool) {
        let event = if thinking {
            EngineEvent::ThinkingDelta { text: text.clone() }
        } else {
            EngineEvent::TextDelta { text: text.clone() }
        };
        let can_merge = self.pending.as_ref().is_some_and(|pending| {
            pending.same_kind(&event)
                && pending.started().elapsed() <= DELTA_WINDOW
                && pending.len().saturating_add(text.len()) <= DELTA_CAP_BYTES
        });
        if can_merge {
            if let Some(pending) = self.pending.as_mut() {
                pending.push(&text);
            }
            return;
        }
        self.flush_pending();
        let started = Instant::now();
        self.pending = Some(if thinking {
            PendingDelta::Thinking { text, started }
        } else {
            PendingDelta::Text { text, started }
        });
    }

    fn flush_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            self.ready.push_back(pending.into_event());
        }
    }

    pub(crate) async fn next(
        &mut self,
        events: &mut mpsc::Receiver<EngineEvent>,
    ) -> Option<EngineEvent> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Some(event);
            }
            if let Some(pending) = self.pending.as_ref() {
                let elapsed = pending.started().elapsed();
                let wait = DELTA_WINDOW.saturating_sub(elapsed);
                if wait.is_zero() {
                    self.flush_pending();
                    continue;
                }
                match tokio::time::timeout(wait, events.recv()).await {
                    Ok(Some(event)) => self.feed(event),
                    Ok(None) => {
                        self.flush_pending();
                        return self.ready.pop_front();
                    }
                    Err(_) => self.flush_pending(),
                }
                continue;
            }
            let event = events.recv().await?;
            self.feed(event);
        }
    }
}
