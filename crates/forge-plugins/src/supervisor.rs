use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_core::ipc_plugins::{PluginId, PluginState};
use forge_plugin_api::{SEAM, codes, methods};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::PluginError;
use crate::log::PluginLog;
use crate::peer::{Ended, Peer, PeerHandler, PeerLimits};
use crate::process::{ChildHandle, SpawnRequest, Spawner, StderrRing, drain_stderr};

pub const HANDSHAKE: Duration = Duration::from_secs(10);
pub const IDLE_STOP: Duration = Duration::from_secs(300);
pub const BACKOFF_S: &[u64] = &[1, 2, 4, 8, 16, 30];
pub const MAX_CRASHES: u32 = 5;
pub const CRASH_WINDOW: Duration = Duration::from_secs(600);
pub const STOP_GRACE: Duration = Duration::from_secs(2);
pub const STOP_WAIT_EXTRA: Duration = Duration::from_secs(3);
pub const MISSED_DEADLINES: u32 = 2;
pub const STDERR_TAIL_CHARS: usize = 300;
const MCP_PROTOCOL: &str = "2025-06-18";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorConfig {
    pub plugin: PluginId,
    pub spawn: SpawnRequest,
    pub forge_version: String,
    pub data_dir: PathBuf,
    pub limits: PeerLimits,
    pub handshake: Duration,
    pub idle_stop: Duration,
}

impl SupervisorConfig {
    pub fn new(
        plugin: PluginId,
        spawn: SpawnRequest,
        forge_version: &str,
        data_dir: PathBuf,
    ) -> Self {
        SupervisorConfig {
            plugin,
            spawn,
            forge_version: forge_version.to_owned(),
            data_dir,
            limits: PeerLimits::default(),
            handshake: HANDSHAKE,
            idle_stop: IDLE_STOP,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Idle,
    Starting,
    Running,
    Hung,
    Crashed,
}

struct Running {
    peer: Peer,
    child: Option<Box<dyn ChildHandle>>,
    ring: Arc<StderrRing>,
    generation: u64,
}

struct Inner {
    run: Option<Running>,
    generation: u64,
    phase: Phase,
    crashes: VecDeque<Instant>,
    restarts: u32,
    retry_at: Option<Instant>,
    message: String,
    missed: u32,
    last_use: Instant,
    tools: Option<Vec<String>>,
    tools_only: bool,
    granted: Vec<String>,
    retired: bool,
}

struct Shared {
    cfg: SupervisorConfig,
    spawner: Arc<dyn Spawner>,
    handler: Arc<dyn PeerHandler>,
    log: Option<Arc<PluginLog>>,
    inner: Mutex<Inner>,
    start: tokio::sync::Mutex<()>,
    ending: tokio::sync::Mutex<()>,
    in_flight: AtomicUsize,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone)]
pub struct Supervisor {
    shared: Arc<Shared>,
}

enum EndKind {
    Crash(Ended),
    Hung,
    Stop,
}

fn terminate(child: Option<Box<dyn ChildHandle>>, grace: Duration) {
    if let Some(mut child) = child {
        if grace.is_zero() {
            child.terminate(grace);
        } else {
            tokio::task::spawn_blocking(move || child.terminate(grace));
        }
    }
}

async fn terminate_and_wait(child: Option<Box<dyn ChildHandle>>, grace: Duration) {
    if let Some(mut child) = child {
        let task = tokio::task::spawn_blocking(move || child.terminate(grace));
        let _ = tokio::time::timeout(grace + STOP_WAIT_EXTRA, task).await;
    }
}

struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Supervisor {
    pub fn new(
        cfg: SupervisorConfig,
        spawner: Arc<dyn Spawner>,
        handler: Arc<dyn PeerHandler>,
        log: Option<Arc<PluginLog>>,
        granted: Vec<String>,
    ) -> Self {
        Supervisor {
            shared: Arc::new(Shared {
                cfg,
                spawner,
                handler,
                log,
                inner: Mutex::new(Inner {
                    run: None,
                    generation: 0,
                    phase: Phase::Idle,
                    crashes: VecDeque::new(),
                    restarts: 0,
                    retry_at: None,
                    message: String::new(),
                    missed: 0,
                    last_use: Instant::now(),
                    tools: None,
                    tools_only: false,
                    granted,
                    retired: false,
                }),
                start: tokio::sync::Mutex::new(()),
                ending: tokio::sync::Mutex::new(()),
                in_flight: AtomicUsize::new(0),
            }),
        }
    }

    pub fn plugin(&self) -> &PluginId {
        &self.shared.cfg.plugin
    }

    pub fn program(&self) -> &std::path::Path {
        &self.shared.cfg.spawn.program
    }

    pub async fn retire(&self) {
        self.shared.lock().retired = true;
        self.stop().await;
    }

    pub fn state(&self) -> PluginState {
        let inner = self.shared.lock();
        match inner.phase {
            Phase::Idle => PluginState::Ready,
            Phase::Starting => PluginState::Starting,
            Phase::Running => PluginState::Running,
            Phase::Hung => PluginState::Hung,
            Phase::Crashed if inner.retry_at.is_some() => PluginState::Ready,
            Phase::Crashed => PluginState::Crashed {
                message: inner.message.clone(),
                restarts: inner.restarts,
            },
        }
    }

    pub fn tools(&self) -> Option<Vec<String>> {
        self.shared.lock().tools.clone()
    }

    pub fn tools_only(&self) -> bool {
        self.shared.lock().tools_only
    }

    pub fn is_running(&self) -> bool {
        self.shared
            .lock()
            .run
            .as_ref()
            .is_some_and(|run| run.peer.ended().is_none())
    }

    pub fn set_granted(&self, granted: Vec<String>) {
        let peer = {
            let mut inner = self.shared.lock();
            inner.granted.clone_from(&granted);
            inner.run.as_ref().map(|run| run.peer.clone())
        };
        if let Some(peer) = peer {
            let _ = peer.notify(methods::PERMISSIONS_CHANGED, json!({"granted": granted}));
        }
    }

    pub async fn call(
        &self,
        method: &str,
        params: Value,
        deadline: Duration,
    ) -> Result<Value, PluginError> {
        self.shared.in_flight.fetch_add(1, Ordering::AcqRel);
        let _flight = InFlight(&self.shared.in_flight);
        let (peer, generation) = self.ensure_running().await?;
        self.shared.lock().last_use = Instant::now();
        let result = peer.request(method, params, deadline).await;
        self.shared.lock().last_use = Instant::now();
        match result {
            Ok(value) => {
                self.shared.lock().missed = 0;
                Ok(value)
            }
            Err(PluginError::Timeout { what, secs }) => {
                let hung = {
                    let mut inner = self.shared.lock();
                    inner.missed += 1;
                    inner.missed >= MISSED_DEADLINES
                };
                if hung {
                    self.end_run(generation, EndKind::Hung).await;
                }
                Err(PluginError::Timeout { what, secs })
            }
            Err(PluginError::Crashed { .. }) => {
                let why = peer.wait_ended().await;
                self.end_run(generation, EndKind::Crash(why)).await;
                Err(PluginError::Crashed {
                    message: self.shared.lock().message.clone(),
                })
            }
            Err(other) => Err(other),
        }
    }

    pub async fn ensure_started(&self) -> Result<(), PluginError> {
        self.ensure_running().await.map(|_| ())
    }

    pub async fn restart(&self) -> Result<(), PluginError> {
        self.stop().await;
        let mut inner = self.shared.lock();
        inner.crashes.clear();
        inner.retry_at = None;
        inner.missed = 0;
        inner.phase = Phase::Idle;
        inner.message.clear();
        Ok(())
    }

    pub async fn stop(&self) {
        let _start = self.shared.start.lock().await;
        let generation = self.shared.lock().run.as_ref().map(|run| run.generation);
        if let Some(generation) = generation {
            self.end_run(generation, EndKind::Stop).await;
        }
    }

    async fn ensure_running(&self) -> Result<(Peer, u64), PluginError> {
        let _start = self.shared.start.lock().await;
        if self.shared.lock().retired {
            return Err(PluginError::Unavailable(format!(
                "plugin {} was changed or removed while this call started; call again",
                self.shared.cfg.plugin
            )));
        }
        loop {
            let ended = {
                let inner = self.shared.lock();
                match &inner.run {
                    Some(run) => match run.peer.ended() {
                        None => return Ok((run.peer.clone(), run.generation)),
                        Some(why) => Some((run.generation, why)),
                    },
                    None => None,
                }
            };
            match ended {
                Some((generation, why)) => {
                    self.end_run(generation, EndKind::Crash(why)).await;
                }
                None => break,
            }
        }
        let wait = {
            let inner = self.shared.lock();
            if inner.phase == Phase::Crashed && inner.retry_at.is_none() {
                return Err(PluginError::Crashed {
                    message: inner.message.clone(),
                });
            }
            inner
                .retry_at
                .map(|at| at.saturating_duration_since(Instant::now()))
        };
        if let Some(wait) = wait
            && !wait.is_zero()
        {
            tokio::time::sleep(wait).await;
        }
        self.start().await
    }

    fn stopped_message(&self, ring: &StderrRing, why: &Ended) -> String {
        let tail = ring.tail(STDERR_TAIL_CHARS);
        let name = &self.shared.cfg.plugin;
        if tail.is_empty() {
            format!("{name} stopped: {why}")
        } else {
            format!("{name} stopped: {tail}")
        }
    }

    async fn start(&self) -> Result<(Peer, u64), PluginError> {
        let generation = {
            let mut inner = self.shared.lock();
            inner.phase = Phase::Starting;
            inner.generation += 1;
            inner.generation
        };
        let io = match self.shared.spawner.spawn(&self.shared.cfg.spawn) {
            Ok(io) => io,
            Err(err) => {
                let message = format!("{} did not start: {err}", self.shared.cfg.plugin);
                self.record_crash(message.clone(), false);
                return Err(PluginError::Crashed { message });
            }
        };
        let ring = Arc::new(StderrRing::default());
        tokio::spawn(drain_stderr(
            io.stderr,
            Arc::clone(&ring),
            self.shared.log.clone(),
        ));
        let peer = Peer::start(
            io.stdout,
            io.stdin,
            Arc::clone(&self.shared.handler),
            self.shared.cfg.limits,
        );
        let handshake =
            tokio::time::timeout(self.shared.cfg.handshake, self.handshake(&peer)).await;
        let failure = match handshake {
            Ok(Ok((tools, tools_only))) => {
                let mut inner = self.shared.lock();
                inner.tools = Some(tools);
                inner.tools_only = tools_only;
                inner.phase = Phase::Running;
                inner.missed = 0;
                inner.last_use = Instant::now();
                inner.run = Some(Running {
                    peer: peer.clone(),
                    child: io.child,
                    ring,
                    generation,
                });
                drop(inner);
                tokio::spawn(monitor(self.clone(), peer.clone(), generation));
                return Ok((peer, generation));
            }
            Ok(Err(err)) if !matches!(err, PluginError::Timeout { .. }) => err,
            Ok(Err(_)) | Err(_) => PluginError::Timeout {
                what: "start".to_owned(),
                secs: u32::try_from(self.shared.cfg.handshake.as_secs()).unwrap_or(u32::MAX),
            },
        };
        peer.end(Ended::Stopped);
        terminate(io.child, Duration::ZERO);
        ring.finished(Duration::from_millis(500)).await;
        let tail = ring.tail(STDERR_TAIL_CHARS);
        let message = if tail.is_empty() {
            format!("{} did not start: {failure}", self.shared.cfg.plugin)
        } else {
            format!(
                "{} did not start: {failure}: {tail}",
                self.shared.cfg.plugin
            )
        };
        self.record_crash(message.clone(), false);
        match failure {
            PluginError::Timeout { what, secs } => Err(PluginError::Timeout { what, secs }),
            _ => Err(PluginError::Crashed { message }),
        }
    }

    async fn handshake(&self, peer: &Peer) -> Result<(Vec<String>, bool), PluginError> {
        let wait = self.shared.cfg.handshake;
        peer.request(
            methods::INITIALIZE,
            json!({
                "protocolVersion": MCP_PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name": "forge", "version": self.shared.cfg.forge_version},
            }),
            wait,
        )
        .await?;
        peer.notify(methods::INITIALIZED, json!({}))?;
        let granted = self.shared.lock().granted.clone();
        let forge = peer
            .request(
                methods::FORGE_INITIALIZE,
                json!({
                    "seam": SEAM,
                    "forge_version": self.shared.cfg.forge_version,
                    "data_dir": self.shared.cfg.data_dir,
                    "granted": granted,
                }),
                wait,
            )
            .await;
        let tools_only = match forge {
            Ok(_) => false,
            Err(PluginError::Rpc { code, .. }) if code == codes::METHOD_NOT_FOUND => true,
            Err(err) => return Err(err),
        };
        let listed = peer.request(methods::TOOLS_LIST, json!({}), wait).await?;
        let tools = listed
            .get("tools")
            .and_then(Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok((tools, tools_only))
    }

    fn record_crash(&self, message: String, permanent: bool) {
        let mut inner = self.shared.lock();
        let now = Instant::now();
        inner.crashes.push_back(now);
        while inner
            .crashes
            .front()
            .is_some_and(|t| now.duration_since(*t) >= CRASH_WINDOW)
        {
            inner.crashes.pop_front();
        }
        inner.restarts += 1;
        inner.message = message;
        inner.phase = Phase::Crashed;
        let count = inner.crashes.len();
        if permanent || count >= MAX_CRASHES as usize {
            inner.retry_at = None;
        } else {
            let step = BACKOFF_S
                .get(count.saturating_sub(1))
                .or(BACKOFF_S.last())
                .copied()
                .unwrap_or(30);
            inner.retry_at = Some(now + Duration::from_secs(step));
        }
    }

    async fn end_run(&self, generation: u64, kind: EndKind) {
        let _ending = self.shared.ending.lock().await;
        let run = {
            let mut inner = self.shared.lock();
            match &inner.run {
                Some(run) if run.generation == generation => inner.run.take(),
                _ => None,
            }
        };
        let Some(run) = run else { return };
        match kind {
            EndKind::Stop => {
                let _ = run.peer.notify(methods::SHUTDOWN, json!({}));
                run.peer.close().await;
                terminate_and_wait(run.child, STOP_GRACE).await;
                let mut inner = self.shared.lock();
                if inner.phase == Phase::Running {
                    inner.phase = Phase::Idle;
                }
            }
            EndKind::Hung => {
                run.peer.end(Ended::Stopped);
                terminate(run.child, Duration::ZERO);
                let message = format!(
                    "{} did not answer two calls in a row and was ended",
                    self.shared.cfg.plugin
                );
                self.record_crash(message, false);
                let mut inner = self.shared.lock();
                if inner.phase == Phase::Crashed && inner.retry_at.is_some() {
                    inner.phase = Phase::Hung;
                }
            }
            EndKind::Crash(why) => {
                terminate(run.child, Duration::ZERO);
                run.ring.finished(Duration::from_millis(500)).await;
                let message = self.stopped_message(&run.ring, &why);
                let permanent = why == Ended::HandlerPanicked;
                if let Some(log) = &self.shared.log {
                    let _ = log.write("error", &message);
                }
                self.record_crash(message, permanent);
            }
        }
    }

    fn idle_due(&self) -> Instant {
        if self.shared.in_flight.load(Ordering::Acquire) > 0 {
            return Instant::now() + self.shared.cfg.idle_stop;
        }
        self.shared.lock().last_use + self.shared.cfg.idle_stop
    }
}

async fn monitor(sup: Supervisor, peer: Peer, generation: u64) {
    loop {
        let due = sup.idle_due();
        tokio::select! {
            why = peer.wait_ended() => {
                if why.is_crash() {
                    let _start = sup.shared.start.lock().await;
                    sup.end_run(generation, EndKind::Crash(why)).await;
                }
                return;
            }
            () = tokio::time::sleep_until(due) => {
                let idle = sup.shared.in_flight.load(Ordering::Acquire) == 0
                    && sup.shared.lock().last_use + sup.shared.cfg.idle_stop <= Instant::now();
                if idle {
                    let _start = sup.shared.start.lock().await;
                    sup.end_run(generation, EndKind::Stop).await;
                    return;
                }
            }
        }
    }
}
