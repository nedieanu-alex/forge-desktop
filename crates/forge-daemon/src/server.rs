//! The IPC server: accept loop, per-connection protocol, idle exit.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use forge_core::hydra::{Actor, HeadError};
use forge_core::ipc::{
    ClientMsg, DaemonStatus, IpcError, IpcErrorCode, PROTOCOL_VERSION, Reply, Request, ServerMsg,
    SubId,
};
use forge_core::ipc_session::{SessionError, SessionReply};
use forge_core::ipc_term::{TermReply, TermRequest};
use forge_core::now_ms;
use forge_git::{Checkpointer, Worktrees};
use forge_paths::fence::ProcessFence;
use forge_store::{Store, StoreError};
use tokio::io::{BufReader, split};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::AbortHandle;

use crate::browser_wire::BrowserServices;
use crate::frame::{FrameRead, read_frame, write_frame, write_line};
use crate::hub::{EventHub, blocking};
use crate::hydra_wire::{DaemonHeadTurns, HubHeadEvents, McpCaps};
use crate::index_wire::{
    DaemonIndexBusy, ExploreScope, HubIndexEvents, IndexRouter, bind_caller_session,
    handle_index_scoped, index3d_parts, initial_backend, read_auto_config,
};
use crate::lock::InstanceLock;
use crate::plugins_wire::PluginsPort as _;
use crate::repo::RepoService;
use crate::terminals::{TerminalError, Terminals};
use crate::token::Token;
use crate::transport::{BoxIo, Listener};
use crate::turns::{CliTurnDriver, LeadMcp, TurnDriverError, TurnError, TurnService};
use crate::{BusyCounter, DaemonConfig, DaemonError};

const HUB_CAPACITY: usize = 1024;
const OUTBOX: usize = 1024;
/// Longest first frame accepted before the client has proved it knows the token.
const HELLO_MAX_FRAME: usize = 4096;
/// Most connections allowed to sit in the handshake at once; more are dropped unanswered.
const MAX_PRE_HELLO: u32 = 32;
const WORKFLOW_POLL: Duration = Duration::from_secs(30);
const INDEX_TICK: Duration = Duration::from_secs(60);

pub(crate) struct Shared {
    pub(crate) hub: Arc<EventHub>,
    pub(crate) turns: TurnService,
    pub(crate) heads: forge_hydra::HeadService,
    pub(crate) caps: Arc<McpCaps>,
    pub(crate) repo: RepoService,
    pub(crate) terminals: Terminals,
    index_router: Arc<IndexRouter>,
    pub(crate) browser: BrowserServices,
    pub(crate) ui: Arc<crate::ui_wire::UiHosts>,
    pub(crate) view: crate::view_wire::ViewSlot,
    pub(crate) assistant_open: tokio::sync::Mutex<()>,
    pub(crate) voice: crate::voice_wire::Voice,
    pub(crate) approvals: Arc<crate::approvals::Approvals>,
    pub(crate) pages: crate::permission_wire::PagesTurnedAway,
    pub(crate) approval_wait: Duration,
    pub(crate) store: Arc<dyn Store>,
    pub(crate) vault: crate::vault_wire::VaultSlot,
    pub(crate) data: forge_paths::DataDir,
    pub(crate) plugins: Arc<crate::plugins_wire::PortSlot>,
    pub(crate) canvas_capture: Arc<dyn crate::artifacts_export::CanvasCapture>,
    pub(crate) evidence_runs: crate::evidence_runs::EvidenceRuns,
    pub(crate) rea_host: Arc<dyn crate::evidence_runs::ReaHost>,
    pub(crate) seo_runs: crate::seo_runs::SeoRuns,
    pub(crate) seo_deeps: crate::seo_wire::deep::DeepRuns,
    pub(crate) seo_fetcher: std::sync::OnceLock<Arc<dyn forge_seo::fetch::Fetcher>>,
    pub(crate) workflow_runs: crate::workflow_runs::WorkflowRuns,
    pub(crate) smoke: Arc<dyn crate::workflow_steps::SmokeProbe>,
    pub(crate) hook_addr: crate::HookAddr,
    pub(crate) workflow_poll: Duration,
    pub(crate) webhook_port: Option<u16>,
    pub(crate) triggers: crate::workflow_triggers::TriggerSlot,
    pub(crate) remote: crate::remote_wire::RemoteSlot,
    pub(crate) updates: crate::updates::UpdateSlot,
    pub(crate) update_test: Option<crate::UpdateTest>,
    pub(crate) autostart: Option<Arc<dyn forge_paths::autostart::Autostart>>,
    pub(crate) pc: crate::pc_wire::PcSlot,
    model_lists_online: bool,
    token: Token,
    started_at_ms: i64,
    data_dir: PathBuf,
    clients: AtomicU32,
    /// Open connections, authenticated or not (drained on shutdown).
    conns: AtomicU32,
    pre_hello: AtomicU32,
    pub(crate) busy: BusyCounter,
    build: Option<String>,
    same_build_clients: AtomicU32,
    hello_timeout: Duration,
    max_frame: usize,
    shutdown: watch::Sender<bool>,
    me: std::sync::Weak<Shared>,
    pub(crate) alone_step: tokio::sync::Mutex<()>,
    pub(crate) alone_read: std::sync::atomic::AtomicI64,
}

impl Shared {
    pub(crate) fn weak(&self) -> std::sync::Weak<Shared> {
        self.me.clone()
    }

    pub(crate) fn arc(&self) -> Option<Arc<Shared>> {
        self.me.upgrade()
    }

    pub(crate) fn client_count(&self) -> u32 {
        self.clients.load(Ordering::SeqCst)
    }
}

struct ConnectionSubs {
    closed: bool,
    handles: HashMap<SubId, AbortHandle>,
}

pub(crate) struct ConnectionState {
    subs: Mutex<ConnectionSubs>,
    next_sub: AtomicU64,
    id: u64,
}

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

impl ConnectionState {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn next_sub(&self) -> SubId {
        self.next_sub.fetch_add(1, Ordering::SeqCst)
    }
}

impl Default for ConnectionState {
    fn default() -> Self {
        ConnectionState {
            subs: Mutex::new(ConnectionSubs {
                closed: false,
                handles: HashMap::new(),
            }),
            next_sub: AtomicU64::new(1),
            id: NEXT_CONNECTION.fetch_add(1, Ordering::SeqCst),
        }
    }
}

struct CountGuard<'a>(&'a AtomicU32);

impl<'a> CountGuard<'a> {
    fn new(counter: &'a AtomicU32) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for CountGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Serve until `shutdown` resolves, a client sends `Shutdown`, or the idle timeout passes.
/// Takes the single-instance lock first: a second daemon on the same data folder gets
/// `AlreadyRunning`.
pub async fn serve(
    config: DaemonConfig,
    store: Arc<dyn Store>,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), DaemonError> {
    let lock = InstanceLock::acquire(&config.data)?;
    serve_locked(&lock, config, store, shutdown).await
}

/// Empty the bounded non-project temp folder. It is disposable by design: every non-project
/// fence variable points inside it, and the daemon owns its lifecycle.
fn reset_data_tmp(data: &forge_paths::DataDir) -> Result<(), DaemonError> {
    let tmp = data.root().join("tmp");
    if tmp.exists() {
        if tmp.is_dir() {
            std::fs::remove_dir_all(&tmp)?;
        } else {
            std::fs::remove_file(&tmp)?;
        }
    }
    std::fs::create_dir_all(&tmp)?;
    Ok(())
}

/// Like [`serve`], with the single-instance lock already held by the caller (who releases it
/// after the runtime is gone). `lock` proves the caller holds it.
pub async fn serve_locked(
    _lock: &InstanceLock,
    config: DaemonConfig,
    store: Arc<dyn Store>,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), DaemonError> {
    reset_data_tmp(&config.data)?;
    let token = Token::load_or_create(&config.data)?;
    let endpoint = config.data.ipc_endpoint()?;
    let mut listener = Listener::bind(&endpoint)?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let hub = Arc::new(EventHub::new(Arc::clone(&store), HUB_CAPACITY));
    let driver = config
        .turn_driver
        .clone()
        .unwrap_or_else(|| Arc::new(CliTurnDriver::new(config.data.clone(), Arc::clone(&store))));
    if config.model_lists_online {
        crate::model_lists::spawn_refresher(config.data.clone(), Arc::clone(&store));
    }
    let git_fence = ProcessFence::for_data(&config.data)?;
    let git_scratch = config.data.tmp_dir()?.join("git");
    let checkpointer = Checkpointer::new(git_fence.clone(), git_scratch.clone())?;
    let repo_git = forge_git::Repo::new(git_fence, git_scratch)?;
    let turns = TurnService::new(
        Arc::clone(&store),
        Arc::clone(&hub),
        driver,
        checkpointer,
        config.busy.clone(),
    );
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("forge"));
    turns.configure_lead_mcp(LeadMcp {
        claude_home: forge_paths::engine_homes::claude_home(),
        exe,
        data_dir: config.data.root().to_path_buf(),
        max_wait_s: crate::turns::MAX_WAIT_S,
    });
    turns.configure_ui_access_env(config.ui_access_env.clone(), config.ui_forge_root.clone());
    turns.close_open_turns().await?;
    let head_fence = ProcessFence::for_data(&config.data)?;
    let worktrees = Worktrees::new(head_fence, config.data.tmp_dir()?.join("head-git"))?;
    let caps = turns.head_caps();
    let heads = forge_hydra::HeadService::with_library(
        Arc::clone(&store),
        worktrees,
        Arc::new(DaemonHeadTurns::new(turns.clone())),
        Arc::new(HubHeadEvents::new(Arc::clone(&hub))),
        Arc::new(crate::pairs_wire::PairFiles::new(
            Arc::clone(&store),
            config.data.clone(),
        )),
    );
    turns.on_checkout_turn(heads.checkout_hook());
    let repo = RepoService::new(repo_git, turns.clone());
    let terminals = Terminals::new(config.busy.clone(), Arc::clone(&hub));
    let index_auto = read_auto_config(&store).await;
    let index_service = |backend| {
        forge_index::IndexService::new(
            backend,
            Arc::new(HubIndexEvents::new(Arc::clone(&hub))),
            Some(Arc::new(DaemonIndexBusy::new(config.busy.clone()))),
            forge_index::ServiceConfig {
                auto: index_auto,
                ..forge_index::ServiceConfig::default()
            },
        )
    };
    let mut index_router = IndexRouter::new(index_service(initial_backend(&config.data)));
    if let Some((backend, resident)) = index3d_parts(&config.data) {
        index_router = index_router.with_index3d(index_service(backend), resident);
    }
    let index_router = Arc::new(index_router);
    let fresh_router = Arc::clone(&index_router);
    turns.on_fresh_conversation(Arc::new(move |session| fresh_router.bump_epoch(session)));
    let index_turn_service = turns.clone();
    let router_for_turns = Arc::clone(&index_router);
    tokio::spawn(async move {
        let mut endings = index_turn_service.turn_endings();
        while endings.changed().await.is_ok() {
            router_for_turns.note_turn_end().await;
        }
    });
    let tick_router = Arc::clone(&index_router);
    let tick_store = Arc::clone(&store);
    tokio::spawn(async move {
        let mut every = tokio::time::interval(INDEX_TICK);
        every.tick().await;
        while !tick_router.is_stopped() {
            every.tick().await;
            tick_router.tick(&tick_store).await;
        }
    });
    let browser = BrowserServices::new(
        Arc::clone(&store),
        Arc::clone(&hub),
        config.browser_factory.clone(),
    );
    browser.close_tabs_after_turns(turns.session_turn_endings());
    let approvals = Arc::new(crate::approvals::Approvals::default());
    let sweep_approvals = Arc::clone(&approvals);
    let sweep_hub = Arc::clone(&hub);
    let sweep_caps = Arc::clone(&caps);
    let mut sweep_endings = turns.turn_endings();
    tokio::spawn(async move {
        while sweep_endings.changed().await.is_ok() {
            crate::approvals::sweep(&sweep_hub, &sweep_approvals, &sweep_caps).await;
        }
    });
    let shared = Arc::new_cyclic(|me| Shared {
        hub,
        turns,
        heads,
        caps,
        repo,
        terminals,
        index_router,
        browser,
        ui: Arc::default(),
        view: crate::view_wire::ViewSlot::default(),
        assistant_open: tokio::sync::Mutex::default(),
        pages: crate::permission_wire::PagesTurnedAway::default(),
        voice: crate::voice_wire::Voice::new(config.data.clone(), config.voice_pack.clone()),
        approvals,
        autostart: config.autostart.clone(),
        pc: crate::pc_wire::PcSlot::new(config.pc.clone()),
        approval_wait: config
            .approval_wait
            .min(crate::surface_wire::wait_budget(u32::MAX)),
        data: config.data.clone(),
        plugins: Arc::new(crate::plugins_wire::PortSlot::new(config.plugins.clone())),
        canvas_capture: config
            .canvas_capture
            .clone()
            .unwrap_or_else(|| Arc::new(crate::artifacts_export::UnbuiltCapture)),
        evidence_runs: crate::evidence_runs::EvidenceRuns::default(),
        rea_host: config
            .rea_host
            .clone()
            .unwrap_or_else(|| Arc::new(crate::evidence_runs::RealReaHost::for_data(&config.data))),
        seo_runs: crate::seo_runs::SeoRuns::default(),
        seo_deeps: crate::seo_wire::deep::DeepRuns::default(),
        seo_fetcher: config
            .seo_fetcher
            .clone()
            .map_or_else(std::sync::OnceLock::new, std::sync::OnceLock::from),
        workflow_runs: crate::workflow_runs::WorkflowRuns::default(),
        smoke: config
            .smoke_probe
            .clone()
            .unwrap_or_else(|| Arc::new(crate::workflow_steps::BrowserSmoke)),
        hook_addr: config.webhook_addr.clone(),
        workflow_poll: config.workflow_poll.unwrap_or(WORKFLOW_POLL),
        webhook_port: config.webhook_port,
        triggers: crate::workflow_triggers::TriggerSlot::default(),
        remote: crate::remote_wire::RemoteSlot::new(config.remote_test_setup()),
        updates: crate::updates::UpdateSlot::default(),
        update_test: config.update_test_setup(),
        model_lists_online: config.model_lists_online,
        store,
        vault: crate::vault_wire::VaultSlot::default(),
        token,
        started_at_ms: now_ms(),
        data_dir: config.data.root().to_path_buf(),
        clients: AtomicU32::new(0),
        conns: AtomicU32::new(0),
        pre_hello: AtomicU32::new(0),
        busy: config.busy.clone(),
        build: config.build.clone(),
        same_build_clients: AtomicU32::new(0),
        hello_timeout: config.hello_timeout,
        max_frame: config.max_frame_bytes,
        shutdown: shutdown_tx,
        me: me.clone(),
        alone_step: tokio::sync::Mutex::new(()),
        alone_read: std::sync::atomic::AtomicI64::new(0),
    });
    crate::planner_wire::spawn_watcher(&shared);
    crate::goal_wire::spawn(crate::goal_wire::GoalCtx::of(&shared));
    crate::alone_wire::restarted(&shared).await;
    crate::alone_wire::spawn(&shared);
    crate::evidence_runs::fail_running_at_start(shared.store.as_ref());
    crate::seo_runs::fail_running_at_start(shared.store.as_ref());
    crate::seo_wire::deep::stop_running_at_start(shared.store.as_ref());
    crate::plugins_wire::start(&shared).await;
    crate::workflow_runs::fail_unfinished_at_start(shared.store.as_ref());
    crate::workflow_triggers::spawn(&shared);
    crate::remote_wire::arm(&shared);
    crate::updates::spawn_checker(
        Arc::downgrade(&shared),
        shared
            .update_test
            .as_ref()
            .map_or(crate::updates::CHECK_EVERY, |test| test.every),
    );
    tracing::info!(pid = std::process::id(), "daemon listening");

    let activity_task = crate::activity::spawn(&shared);
    let accept_shared = Arc::clone(&shared);
    let accept_task = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok(io) => {
                    let shared = Arc::clone(&accept_shared);
                    tokio::spawn(handle_connection(io, shared));
                }
                Err(err) => {
                    tracing::warn!(%err, "accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    });
    let idle_task = config
        .idle_exit
        .map(|idle| tokio::spawn(idle_monitor(Arc::clone(&shared), idle)));

    tokio::pin!(shutdown);
    tokio::select! {
        () = &mut shutdown => {}
        () = async { let _ = shutdown_rx.wait_for(|stop| *stop).await; } => {}
    }
    tracing::info!("daemon stopping");
    crate::remote_wire::stop(&shared).await;
    shared.evidence_runs.cancel_all().await;
    crate::workflow_runs::cancel_all(&shared).await;
    shared.seo_deeps.stop_all().await;
    shared.seo_runs.cancel_all().await;
    shared.voice.stop().await;
    shared.turns.shutdown().await;
    shared.index_router.shutdown().await;
    shared.browser.shutdown().await;
    shared.plugins.shutdown().await;
    shared.terminals.close_all();
    shared.shutdown.send_replace(true);
    accept_task.abort();
    let _ = accept_task.await;
    activity_task.abort();
    if let Some(task) = idle_task {
        task.abort();
    }
    // Let open connections flush their last frame (for example the `ShuttingDown` reply).
    for _ in 0..200 {
        if shared.conns.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

/// Stops the daemon after `idle` with no client and no running work.
async fn idle_monitor(shared: Arc<Shared>, idle: Duration) {
    let tick = (idle / 10).clamp(Duration::from_millis(10), Duration::from_secs(5));
    let mut idle_since: Option<Instant> = None;
    loop {
        tokio::time::sleep(tick).await;
        if shared.clients.load(Ordering::SeqCst) > 0 || shared.busy.count() > 0 {
            idle_since = None;
            continue;
        }
        let since = *idle_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= idle {
            tracing::info!("idle timeout reached");
            shared.shutdown.send_replace(true);
            return;
        }
    }
}

fn ipc_error(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
    }
}

pub(crate) fn refused(err: SessionError) -> Reply {
    Reply::Session {
        reply: SessionReply::Refused(err),
    }
}

pub(crate) fn store_error(err: &StoreError) -> IpcError {
    ipc_error(IpcErrorCode::Store, err.to_string())
}

pub(crate) fn refuse_unasked(what: &str) -> Result<(), IpcError> {
    if crate::surface_wire::agent_needs_approval(crate::surface_wire::current_actor()) {
        return Err(ipc_error(
            IpcErrorCode::HeadRefused,
            format!("an agent may {what} only after the user allows it on an approval card"),
        ));
    }
    Ok(())
}

async fn engines_reply(shared: &Shared) -> Reply {
    let engines = shared.turns.engines().await;
    let model_updates = crate::model_lists::switch_on(&shared.store).await;
    Reply::Engines {
        engines,
        model_updates,
    }
}

fn turn_error(err: &TurnError) -> IpcError {
    match err {
        TurnError::SessionBusy(_) => ipc_error(IpcErrorCode::SessionBusy, err.to_string()),
        TurnError::NoSuchSession => ipc_error(IpcErrorCode::NoSuchSession, err.to_string()),
        TurnError::NoEngine
        | TurnError::PairLeadNoEngine(_)
        | TurnError::Driver(TurnDriverError::NoEngine) => {
            ipc_error(IpcErrorCode::NoEngine, err.to_string())
        }
        TurnError::BadInput(_)
        | TurnError::Driver(TurnDriverError::Agent(crate::acp_agents::AgentError::BadInput(_))) => {
            ipc_error(IpcErrorCode::BadInput, err.to_string())
        }
        TurnError::Store(store) => store_error(store),
        TurnError::Driver(_) | TurnError::Git(_) => {
            ipc_error(IpcErrorCode::Internal, err.to_string())
        }
    }
}

fn head_error(err: &forge_hydra::HeadServiceError) -> IpcError {
    use forge_hydra::HeadServiceError as E;
    match err {
        E::Domain(HeadError::NoSuchHead) => ipc_error(IpcErrorCode::NoSuchHead, err.to_string()),
        E::Domain(HeadError::Pair(_)) => ipc_error(IpcErrorCode::PairError, err.to_string()),
        E::Domain(HeadError::NotAuthorized { .. }) | E::Refused(_) | E::MergeRefused(_) => {
            ipc_error(IpcErrorCode::HeadRefused, err.to_string())
        }
        E::Store(store) => store_error(store),
        E::Turn(forge_hydra::HeadTurnError::NoEngine) => {
            ipc_error(IpcErrorCode::NoEngine, err.to_string())
        }
        E::Turn(forge_hydra::HeadTurnError::BadInput(_)) => {
            ipc_error(IpcErrorCode::BadInput, err.to_string())
        }
        E::Turn(forge_hydra::HeadTurnError::Busy(_)) => {
            ipc_error(IpcErrorCode::SessionBusy, err.to_string())
        }
        E::Git(_) | E::Paths(_) | E::Io(_) | E::Turn(_) => {
            ipc_error(IpcErrorCode::Internal, err.to_string())
        }
    }
}

async fn handle_connection(io: BoxIo, shared: Arc<Shared>) {
    let _conn = CountGuard::new(&shared.conns);
    let mut shutdown_rx = shared.shutdown.subscribe();
    let (reader, mut writer) = split(io);
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();

    // Handshake: the first frame must be a valid Hello, in time and small.
    let pre_hello = CountGuard::new(&shared.pre_hello);
    if shared.pre_hello.load(Ordering::SeqCst) > MAX_PRE_HELLO {
        return;
    }
    let first = tokio::time::timeout(
        shared.hello_timeout,
        read_frame(&mut reader, &mut buf, shared.max_frame.min(HELLO_MAX_FRAME)),
    )
    .await;
    drop(pre_hello);
    let mut same_build = false;
    let reject = match first {
        Err(_) => Some(ipc_error(IpcErrorCode::HelloRequired, "no hello in time")),
        Ok(Err(_) | Ok(FrameRead::Eof)) => return,
        Ok(Ok(FrameRead::TooLarge)) => {
            Some(ipc_error(IpcErrorCode::FrameTooLarge, "frame too large"))
        }
        Ok(Ok(FrameRead::Frame)) => match serde_json::from_slice::<ClientMsg>(&buf) {
            Ok(ClientMsg::Hello {
                token,
                protocol,
                build,
                ..
            }) => {
                same_build = build.is_some() && build == shared.build;
                if !shared.token.matches(&token) {
                    Some(ipc_error(IpcErrorCode::BadToken, "bad token"))
                } else if protocol != PROTOCOL_VERSION {
                    Some(ipc_error(
                        IpcErrorCode::BadProtocol,
                        format!("daemon speaks protocol {PROTOCOL_VERSION}"),
                    ))
                } else {
                    None
                }
            }
            Ok(ClientMsg::Request { .. }) => Some(ipc_error(
                IpcErrorCode::HelloRequired,
                "hello must come first",
            )),
            Err(err) => Some(ipc_error(IpcErrorCode::BadRequest, err.to_string())),
        },
    };
    if let Some(reason) = reject {
        let _ = write_frame(&mut writer, &ServerMsg::Bye { reason }).await;
        return;
    }
    let welcome = ServerMsg::Welcome {
        protocol: PROTOCOL_VERSION,
        daemon_pid: std::process::id(),
        build: shared.build.clone(),
        busy: shared.busy.count() > 0 || shared.same_build_clients.load(Ordering::SeqCst) > 0,
    };
    if write_frame(&mut writer, &welcome).await.is_err() {
        return;
    }
    let _client = CountGuard::new(&shared.clients);
    let _same_build = same_build.then(|| CountGuard::new(&shared.same_build_clients));

    // One task owns the write half; everything else sends through the outbox.
    let (out, mut outbox) = mpsc::channel::<ServerMsg>(OUTBOX);
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = outbox.recv().await {
            // A reply that cannot be serialized must not kill the connection: the caller
            // gets an Internal error instead and every later reply still arrives.
            let line = match serde_json::to_vec(&msg) {
                Ok(line) => line,
                Err(err) => match msg {
                    ServerMsg::Response { id, .. } => {
                        tracing::error!(%err, id, "daemon reply could not be serialized");
                        let fallback = ServerMsg::Response {
                            id,
                            result: Err(ipc_error(
                                IpcErrorCode::Internal,
                                format!("the daemon could not encode its reply: {err}"),
                            )),
                        };
                        match serde_json::to_vec(&fallback) {
                            Ok(line) => line,
                            Err(_) => break,
                        }
                    }
                    _ => {
                        tracing::error!(%err, "daemon push could not be serialized; dropped");
                        continue;
                    }
                },
            };
            if write_line(&mut writer, line).await.is_err() {
                break;
            }
        }
    });
    let connection = Arc::new(ConnectionState::default());

    loop {
        let read = tokio::select! {
            read = read_frame(&mut reader, &mut buf, shared.max_frame) => read,
            _ = shutdown_rx.changed() => break,
        };
        match read {
            Ok(FrameRead::Frame) => {}
            Ok(FrameRead::Eof) | Err(_) => break,
            Ok(FrameRead::TooLarge) => {
                let reason = ipc_error(IpcErrorCode::FrameTooLarge, "frame too large");
                let _ = out.send(ServerMsg::Bye { reason }).await;
                break;
            }
        }
        let (id, req) = match serde_json::from_slice::<ClientMsg>(&buf) {
            Ok(ClientMsg::Request { id, req }) => (id, req),
            Ok(ClientMsg::Hello { .. }) => {
                let reason = ipc_error(IpcErrorCode::BadRequest, "hello sent twice");
                let _ = out.send(ServerMsg::Bye { reason }).await;
                break;
            }
            Err(err) => {
                let reason = ipc_error(IpcErrorCode::BadRequest, err.to_string());
                let _ = out.send(ServerMsg::Bye { reason }).await;
                break;
            }
        };
        tokio::spawn(handle_one_request(
            Arc::clone(&shared),
            Arc::clone(&connection),
            id,
            req,
            out.clone(),
        ));
    }

    shared.view.release(connection.id());
    let mut subs = connection.subs.lock().await;
    subs.closed = true;
    for handle in subs.handles.values() {
        handle.abort();
    }
    drop(subs);
    drop(out);
    let _ = tokio::time::timeout(Duration::from_secs(1), writer_task).await;
}

async fn handle_one_request(
    shared: Arc<Shared>,
    connection: Arc<ConnectionState>,
    id: u64,
    req: Request,
    out: mpsc::Sender<ServerMsg>,
) {
    let stop_after = matches!(req, Request::Shutdown);
    if let Some(action) = user_action_id(&req) {
        shared.ui.note_user_action(action);
    }
    let result = handle_request(&shared, &connection, req).await;
    let (result, pending_sub) = match result {
        Ok((reply, sub)) => (Ok(reply), sub),
        Err(err) => (Err(err), None),
    };
    let release = if let Some(pending) = pending_sub {
        let (release, wait) = oneshot::channel();
        let forward_out = out.clone();
        let (sub, task) = match pending {
            PendingStream::Events { sub, subscription } => {
                let task = tokio::spawn(async move {
                    if wait.await.is_ok() {
                        forward_events(sub, subscription, forward_out).await;
                    }
                });
                (sub, task)
            }
            PendingStream::Term {
                sub,
                terminal,
                receiver,
            } => {
                let task = tokio::spawn(async move {
                    if wait.await.is_ok() {
                        forward_term(sub, terminal, receiver, forward_out).await;
                    }
                });
                (sub, task)
            }
            PendingStream::Browser {
                sub,
                tab,
                subscription,
            } => {
                let task = tokio::spawn(async move {
                    if wait.await.is_ok() {
                        forward_browser(sub, tab, subscription, forward_out).await;
                    }
                });
                (sub, task)
            }
            PendingStream::Views { sub, receiver } => {
                let task = tokio::spawn(async move {
                    if wait.await.is_ok() {
                        forward_views(sub, receiver, forward_out).await;
                    }
                });
                (sub, task)
            }
            PendingStream::Ui {
                sub,
                receiver,
                guard,
            } => {
                let task = tokio::spawn(async move {
                    if wait.await.is_ok() {
                        forward_ui(sub, receiver, forward_out).await;
                    }
                    drop(guard);
                });
                (sub, task)
            }
            PendingStream::Approvals { sub, guard } => {
                let task = tokio::spawn(async move {
                    if wait.await.is_ok() {
                        std::future::pending::<()>().await;
                    }
                    drop(guard);
                });
                (sub, task)
            }
        };
        let mut subs = connection.subs.lock().await;
        if subs.closed {
            None
        } else {
            subs.handles.insert(sub, task.abort_handle());
            Some(release)
        }
    } else {
        None
    };
    if out.send(ServerMsg::Response { id, result }).await.is_err() {
        return;
    }
    // The response is queued before any replayed event of a new subscription.
    if let Some(release) = release {
        let _ = release.send(());
    }
    if stop_after {
        shared.shutdown.send_replace(true);
    }
}

fn user_action_id(req: &Request) -> Option<&'static str> {
    use forge_core::surface::{Exposure, exposure, request_cap};
    if request_cap(req).is_some() {
        return None;
    }
    match exposure(req) {
        Exposure::Action(id) | Exposure::LaterAction(id) => Some(id),
        _ => None,
    }
}

pub(crate) enum PendingStream {
    Events {
        sub: SubId,
        subscription: crate::hub::Subscription,
    },
    Term {
        sub: SubId,
        terminal: forge_core::ipc_term::TermId,
        receiver: mpsc::Receiver<crate::terminals::TermChunk>,
    },
    Browser {
        sub: SubId,
        tab: forge_core::browser::TabId,
        subscription: forge_browser::BrowserSub,
    },
    Views {
        sub: SubId,
        receiver: mpsc::Receiver<forge_core::browser::BrowserPush>,
    },
    Ui {
        sub: SubId,
        receiver: mpsc::Receiver<(u64, forge_core::ui_drive::UiCall)>,
        guard: crate::ui_wire::HostGuard,
    },
    Approvals {
        sub: SubId,
        guard: crate::approvals::WatchGuard,
    },
}

pub(crate) type Pending = Option<PendingStream>;

pub(crate) async fn handle_request(
    shared: &Shared,
    connection: &ConnectionState,
    req: Request,
) -> Result<(Reply, Pending), IpcError> {
    match req {
        Request::Ping => Ok((Reply::Pong, None)),
        Request::Status => {
            let schema_version = blocking(&shared.store, |s| s.schema_version())
                .await
                .map_err(|e| store_error(&e))?;
            let last_seq = blocking(&shared.store, |s| s.last_event_seq())
                .await
                .map_err(|e| store_error(&e))?;
            Ok((
                Reply::Status(DaemonStatus {
                    pid: std::process::id(),
                    started_at_ms: shared.started_at_ms,
                    data_dir: shared.data_dir.clone(),
                    schema_version,
                    clients: shared.clients.load(Ordering::SeqCst),
                    last_seq,
                }),
                None,
            ))
        }
        Request::Publish { event } => {
            let stored = shared
                .hub
                .publish(event)
                .await
                .map_err(|e| store_error(&e))?;
            Ok((Reply::Published { seq: stored.seq }, None))
        }
        Request::Subscribe { after, topic } => {
            let subscription = shared
                .hub
                .subscribe(after, topic)
                .await
                .map_err(|e| store_error(&e))?;
            let sub = connection.next_sub.fetch_add(1, Ordering::SeqCst);
            Ok((
                Reply::Subscribed { sub },
                Some(PendingStream::Events { sub, subscription }),
            ))
        }
        Request::Unsubscribe { sub } => {
            let removed = connection.subs.lock().await.handles.remove(&sub);
            match removed {
                Some(handle) => {
                    handle.abort();
                    Ok((Reply::Unsubscribed, None))
                }
                None => Err(ipc_error(IpcErrorCode::BadRequest, "unknown subscription")),
            }
        }
        Request::OpenProject { root } => match shared.turns.open_project(root).await {
            Ok((project, branch)) => {
                // The reply never waits for the index: registering it may walk the tree.
                match forge_core::index::RepoRoot::new(project.root.clone()) {
                    Ok(index_root) => {
                        let router = Arc::clone(&shared.index_router);
                        let store = Arc::clone(&shared.store);
                        let id = project.id;
                        tokio::spawn(async move {
                            router.open(&store, id, index_root).await;
                        });
                    }
                    Err(err) => tracing::warn!(%err, "project root is not indexable"),
                }
                Ok((Reply::Project { project, branch }, None))
            }
            Err(err) => Err(turn_error(&err)),
        },
        Request::ProjectActivity => crate::activity::current_rows(shared)
            .await
            .map(|(rows, names)| (Reply::ProjectActivity { rows, names }, None))
            .map_err(|err| store_error(&err)),
        Request::SwitchProject { project } => crate::activity::ask_switch(shared, project)
            .await
            .map(|reply| (reply, None)),
        Request::ListProjects => blocking(&shared.store, recent_projects)
            .await
            .map(|projects| (Reply::Projects { projects }, None))
            .map_err(|err| store_error(&err)),
        Request::ListSessions { project } => shared
            .turns
            .list_sessions(project)
            .await
            .map(|sessions| (Reply::Sessions { sessions }, None))
            .map_err(|err| turn_error(&err)),
        Request::CreateSession { project } => shared
            .turns
            .create_session(project)
            .await
            .map(|session| (Reply::SessionCreated { session }, None))
            .map_err(|err| turn_error(&err)),
        Request::UpdateSession { session, patch } => shared
            .turns
            .update_session(session, patch)
            .await
            .map(|session| (Reply::SessionUpdated { session }, None))
            .map_err(|err| turn_error(&err)),
        Request::DeleteSession { session } => {
            let place = blocking(&shared.store, move |store| {
                let own = store.session_row(session)?.session.project;
                Ok((own, crate::assistant_wire::home(store)? == Some(own)))
            })
            .await
            .ok();
            shared
                .turns
                .delete_session(session)
                .await
                .map_err(|err| turn_error(&err))?;
            if let Some((own, assistants)) = place {
                shared.browser.end_session(session, own, assistants).await;
            }
            shared.index_router.end_session(session);
            crate::pc_wire::end_session(shared, session).await;
            Ok((Reply::SessionDeleted, None))
        }
        Request::Engines => Ok((engines_reply(shared).await, None)),
        Request::SetModelUpdates { on } => {
            crate::model_lists::set_switch(&shared.store, on)
                .await
                .map_err(|err| store_error(&err))?;
            if on && shared.model_lists_online {
                crate::model_lists::refresh_if_due(&shared.data, &shared.store).await;
            }
            let engines = shared.turns.engines().await;
            Ok((
                Reply::Engines {
                    engines,
                    model_updates: on,
                },
                None,
            ))
        }
        Request::ReadAgentOptions { agent, project } => {
            shared
                .turns
                .read_agent_options(agent, project)
                .await
                .map_err(|err| turn_error(&err))?;
            Ok((engines_reply(shared).await, None))
        }
        Request::AddAgent { agent } => {
            refuse_unasked("add an ACP agent")?;
            shared
                .turns
                .add_agent(agent)
                .await
                .map_err(|err| turn_error(&err))?;
            Ok((engines_reply(shared).await, None))
        }
        Request::RemoveAgent { agent } => {
            refuse_unasked("remove an ACP agent")?;
            shared
                .turns
                .remove_agent(agent)
                .await
                .map_err(|err| turn_error(&err))?;
            Ok((engines_reply(shared).await, None))
        }
        Request::StartTurn(start) => {
            crate::alone_wire::person_wrote(shared, start.session).await;
            let started = shared.turns.start_turn(start).await;
            started
                .map(|turn| (Reply::TurnStarted { turn }, None))
                .map_err(|err| turn_error(&err))
        }
        Request::StartSpokenTurn(start) => {
            crate::alone_wire::person_wrote(shared, start.session).await;
            let started = shared.turns.start_spoken_turn(start).await;
            started
                .map(|turn| (Reply::TurnStarted { turn }, None))
                .map_err(|err| turn_error(&err))
        }
        Request::VoicePack { call } => crate::voice_wire::call(shared, call)
            .await
            .map(|reply| (reply, None)),
        Request::VoiceState => crate::voice_wire::status(shared)
            .await
            .map(|reply| (reply, None)),
        Request::Talking { talk } => {
            crate::voice_wire::talking(shared, talk).map(|reply| (reply, None))
        }
        Request::InterruptTurn { turn } => {
            shared.turns.interrupt_turn(turn).await;
            Ok((Reply::TurnInterrupted, None))
        }
        Request::Rewind {
            session,
            checkpoint,
        } => shared
            .turns
            .rewind(session, checkpoint)
            .await
            .map(|()| (Reply::Rewound, None))
            .map_err(|err| turn_error(&err)),
        Request::Repo(request) => {
            let reply = shared.repo.handle(request).await;
            Ok((Reply::Repo(reply), None))
        }
        Request::Index { cap, call } => {
            if matches!(call, forge_core::index::IndexCall::Install { .. }) {
                refuse_unasked("install the code index")?;
            }
            let call = bind_caller_session(call, crate::surface_wire::current_actor());
            let scope = match (&call, cap) {
                (forge_core::index::IndexCall::Explore { .. }, Some(cap)) => {
                    let lead = shared.caps.index_lead(&cap).ok_or_else(|| {
                        ipc_error(
                            IpcErrorCode::BadRequest,
                            "unknown, expired or non-index MCP capability",
                        )
                    })?;
                    let row = blocking(&shared.store, move |store| store.session_row(lead))
                        .await
                        .map_err(|err| ipc_error(IpcErrorCode::Store, err.to_string()))?;
                    Some(ExploreScope {
                        project: row.session.project,
                        session: lead,
                    })
                }
                (forge_core::index::IndexCall::Explore { .. }, None) => None,
                (_, Some(_)) => {
                    return Err(ipc_error(
                        IpcErrorCode::BadRequest,
                        "an MCP capability may only call explore",
                    ));
                }
                (_, None) => None,
            };
            Ok((
                Reply::Index {
                    reply: handle_index_scoped(
                        &shared.index_router,
                        &shared.store,
                        &shared.data,
                        call,
                        scope,
                    )
                    .await,
                },
                None,
            ))
        }
        Request::Shutdown => Ok((Reply::ShuttingDown, None)),
        Request::Browser { cap, request } => {
            handle_browser_request(shared, connection, cap, request).await
        }
        Request::Term { request } => handle_term_request(shared, connection, request).await,
        Request::Heads { cap, lead, call } => {
            let reply = match (cap, lead) {
                (Some(cap), None) => {
                    let lead = shared.caps.lead(&cap).ok_or_else(|| {
                        ipc_error(
                            IpcErrorCode::HeadRefused,
                            "unknown or expired head capability",
                        )
                    })?;
                    shared
                        .heads
                        .call(Actor::Lead(lead), call)
                        .await
                        .map_err(|err| head_error(&err))
                }
                (None, Some(lead)) => shared
                    .heads
                    .call_for_user(lead, call)
                    .await
                    .map_err(|err| head_error(&err)),
                _ => Err(ipc_error(
                    IpcErrorCode::BadInput,
                    "exactly one of cap or lead is required",
                )),
            }?;
            Ok((Reply::Heads { reply }, None))
        }
        Request::Act {
            cap,
            action,
            input,
            person,
        } => Ok((
            crate::surface_wire::act(shared, connection, cap, person, &action, input).await,
            None,
        )),
        Request::Read {
            cap,
            resource,
            params,
            person,
        } => Ok((
            crate::surface_wire::read(shared, connection, cap, person, &resource, params).await,
            None,
        )),
        Request::Wait {
            cap,
            topics,
            session,
            budget_s,
            after,
        } => Ok((
            crate::surface_wire::wait(shared, cap, &topics, session, budget_s, after).await,
            None,
        )),
        Request::Ui { cap, request } => Ok((
            Reply::Ui {
                result: crate::ui_wire::handle(shared, cap, request).await,
            },
            None,
        )),
        Request::EnginePermission { cap, ask } => Ok((
            Reply::EnginePermission {
                verdict: crate::permission_wire::handle(shared, cap, ask).await,
            },
            None,
        )),
        Request::UiHost => {
            let (host, receiver) = shared.ui.attach();
            let sub = connection.next_sub.fetch_add(1, Ordering::SeqCst);
            let guard = crate::ui_wire::HostGuard {
                hosts: Arc::clone(&shared.ui),
                host,
            };
            Ok((
                Reply::UiHosting { sub },
                Some(PendingStream::Ui {
                    sub,
                    receiver,
                    guard,
                }),
            ))
        }
        Request::UiAnswer { call, result } => {
            shared.ui.answer(call, result);
            Ok((Reply::UiAnswered, None))
        }
        Request::Session { call } => {
            use forge_core::ipc_session::SessionCall;
            let reply = match call {
                SessionCall::Transcript {
                    session,
                    before,
                    turns,
                    full_turn,
                    from,
                } => {
                    let part = full_turn.map(|n| (n, from.unwrap_or(0)));
                    crate::transcript_wire::transcript(shared, session, before, turns, part).await
                }
                SessionCall::Context { session } => {
                    crate::ledger_wire::context(shared, session).await
                }
                SessionCall::Ledger { session } => {
                    crate::ledger_wire::ledger(shared, session).await
                }
                SessionCall::PatchLedger {
                    session,
                    rev,
                    patch,
                } => crate::ledger_wire::patch_ledger(shared, session, rev, *patch).await,
                SessionCall::Handoff(spec) => crate::handoff_wire::handoff(shared, spec).await,
                SessionCall::Compact {
                    session,
                    keep_turns,
                    then,
                } => crate::compact_wire::compact(shared, session, keep_turns, then).await,
                SessionCall::Fork {
                    session,
                    title,
                    brief,
                } => crate::handoff_wire::fork(shared, session, title, brief).await,
                SessionCall::Configure { session, change } => {
                    crate::configure_wire::configure(
                        shared,
                        crate::surface_wire::current_actor(),
                        session,
                        change,
                    )
                    .await
                }
                SessionCall::Pin { session, pinned } => {
                    crate::configure_wire::pin(shared, session, pinned).await
                }
                SessionCall::GoalGet { session } => crate::goal_wire::get(shared, session).await,
                SessionCall::GoalSet { session, text } => {
                    crate::goal_wire::set(shared, session, text).await
                }
                SessionCall::GoalClear { session } => {
                    crate::goal_wire::clear(shared, session).await
                }
                SessionCall::GoalResume { session } => {
                    crate::goal_wire::resume(shared, session).await
                }
                SessionCall::QuestionGet { session } => {
                    crate::question_wire::get(shared, session).await
                }
                SessionCall::QuestionAsk {
                    session,
                    asker,
                    text,
                    options,
                    free_text,
                } => {
                    crate::question_wire::ask(shared, session, asker, text, options, free_text)
                        .await
                }
                SessionCall::QuestionAnswer {
                    session,
                    question_id,
                    answer,
                } => crate::question_wire::answer(shared, session, question_id, answer).await,
                SessionCall::QuestionSkip {
                    session,
                    question_id,
                } => crate::question_wire::skip(shared, session, question_id).await,
                SessionCall::Retry { session } => crate::retry_wire::call(shared, session).await,
                SessionCall::Assistant { project } => {
                    crate::assistant_wire::view(shared, project).await
                }
                SessionCall::AssistantOpen { project } => {
                    crate::assistant_wire::open(shared, project).await
                }
                SessionCall::AssistantNotes => crate::assistant_wire::notes(shared, None).await,
                SessionCall::AssistantSaveNotes { text, was } => {
                    crate::assistant_wire::notes(shared, Some((text, was))).await
                }
                SessionCall::AssistantAlone { on, report } => {
                    crate::alone_wire::set(shared, on, report).await
                }
                SessionCall::AssistantReportSeen { ended_ms } => {
                    crate::alone_wire::seen(shared, ended_ms).await
                }
                SessionCall::StopAll => crate::alone_wire::stop_all(shared).await,
            }?;
            Ok((reply, None))
        }
        Request::Brain { call } => {
            crate::brain_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Settings { call } => {
            use forge_core::ipc_settings::SettingsCall;
            let reply = match call {
                SettingsCall::Read { project } => crate::settings_wire::read(shared, project).await,
                SettingsCall::Set(set) => {
                    let all = set.key == forge_core::settings::FULL_CONTROL
                        && set.value == Some(serde_json::Value::Bool(true));
                    let his_full = set.key == forge_core::settings::ASSISTANT_PERMISSIONS
                        && set.value == Some(forge_core::settings::ASSISTANT_FULL.into());
                    let reply = crate::settings_wire::set(shared, set).await;
                    let saved = matches!(
                        &reply,
                        Ok(Reply::Settings { reply }) if !matches!(
                            reply,
                            forge_core::ipc_settings::SettingsReply::Refused(_)
                        )
                    );
                    if his_full && saved {
                        let rule = crate::his_rules::rule(
                            forge_core::ProjectId(0),
                            forge_core::surface::approval::FULL,
                        );
                        Box::pin(crate::approvals::allow_waiting(shared, connection, &rule)).await;
                    }
                    if all && saved {
                        let rule = crate::rules_wire::everywhere(forge_core::ProjectId(0));
                        Box::pin(crate::approvals::allow_waiting(shared, connection, &rule)).await;
                    }
                    reply
                }
                SettingsCall::Search { query } => Ok(Reply::Settings {
                    reply: forge_core::ipc_settings::SettingsReply::Hits(
                        forge_core::settings_pages::search(&query),
                    ),
                }),
            }?;
            Ok((reply, None))
        }
        Request::Editor { call } => {
            use forge_core::ipc_editor::EditorCall;
            let reply = match call {
                EditorCall::Open {
                    project,
                    path,
                    line,
                } => crate::editor_wire::open(shared, project, path, line).await,
                EditorCall::File { project, op } => {
                    crate::editor_wire::file(shared, project, op).await
                }
                EditorCall::Saved { project } => crate::editor_wire::saved(shared, project).await,
            }?;
            Ok((reply, None))
        }
        Request::Approval { call } => crate::approvals::handle(shared, connection, call).await,
        Request::Vault { call } => {
            crate::vault_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Mcp { call } => {
            crate::mcp_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Themes { call } => {
            crate::themes_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Library { call } => {
            crate::library_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Pairs { call } => {
            crate::pairs_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Planner { call } => {
            crate::planner_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Verify { call } => {
            crate::verify_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Grants { call } => {
            crate::grants_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Rules { call } => {
            let reply =
                crate::rules_wire::handle(shared, crate::surface_wire::current_actor(), call)
                    .await?;
            if let Reply::Rules {
                reply: forge_core::ipc_m8::RuleReply::Added(rule),
            } = &reply
                && forge_core::surface::approval::stands_for_many(&rule.action)
            {
                Box::pin(crate::approvals::allow_waiting(shared, connection, rule)).await;
            }
            Ok((reply, None))
        }
        Request::Pc { call } => {
            crate::pc_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::View { call } => crate::view_wire::handle(shared, connection.id(), call)
            .await
            .map(|reply| (reply, None)),
        Request::Info { call } => {
            crate::info_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Plugins { call } => {
            crate::plugins_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Artifacts { call } => {
            crate::artifacts_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Evidence { call } => {
            crate::evidence_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Seo { call } => {
            crate::seo_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Workflow { call } => {
            crate::workflow_wire::handle(shared, crate::workflow_wire::Actor::current(shared), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Remote { call } => {
            crate::remote_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Health { call } => {
            crate::health_wire::handle(shared, crate::surface_wire::current_actor(), call)
                .await
                .map(|reply| (reply, None))
        }
        Request::Find {
            cap,
            query,
            feature,
        } => crate::surface_wire::find(shared, cap, query, feature)
            .await
            .map(|reply| (reply, None)),
    }
}

async fn handle_browser_request(
    shared: &Shared,
    connection: &ConnectionState,
    cap: Option<forge_core::hydra::McpCap>,
    request: forge_core::ipc_browser::BrowserRequest,
) -> Result<(Reply, Pending), IpcError> {
    use forge_core::browser::BrowserError;
    use forge_core::ipc_browser::{BrowserAdmin, BrowserRequest, BrowserServiceReply};

    let outcome: Result<(BrowserServiceReply, Pending), BrowserError> = async {
        match request {
            BrowserRequest::View { project } => shared
                .browser
                .view(project)
                .await
                .map(|view| (BrowserServiceReply::View { view }, None)),
            BrowserRequest::Admin(BrowserAdmin::OpenFile { project, path }) => {
                let cap = cap.ok_or_else(|| {
                    BrowserError::Refused("opening a project file needs an agent turn".into())
                })?;
                shared
                    .browser
                    .open_file(&shared.caps, &cap, project, &path)
                    .await
                    .map(|reply| (BrowserServiceReply::Admin { reply }, None))
            }
            BrowserRequest::Admin(admin) => shared
                .browser
                .admin(admin)
                .await
                .map(|reply| (BrowserServiceReply::Admin { reply }, None)),
            BrowserRequest::AgentCall { call } => {
                let cap = cap.ok_or_else(|| {
                    BrowserError::Refused("agent browser calls require a turn capability".into())
                })?;
                let (caller, session, _) = shared.browser.caller(&shared.caps, &cap)?;
                let navigates = matches!(*call, forge_core::browser::BrowserCall::Navigate { .. });
                if navigates {
                    crate::view_wire::note_shown_project(shared).await;
                }
                let project = shared.browser.place(session, navigates).await?;
                shared
                    .browser
                    .agent_call(project, caller, *call)
                    .await
                    .map(|reply| (BrowserServiceReply::Call { reply }, None))
            }
            BrowserRequest::Control { tab, cmd } => shared
                .browser
                .control(tab, cmd)
                .await
                .map(|control| (BrowserServiceReply::Control { control }, None)),
            BrowserRequest::Input { tab, input } => shared
                .browser
                .input(tab, input)
                .await
                .map(|()| (BrowserServiceReply::Ok, None)),
            BrowserRequest::Navigate { tab, url } => shared
                .browser
                .navigate_user_tab(tab, url)
                .await
                .map(|()| (BrowserServiceReply::Ok, None)),
            BrowserRequest::History { tab, step } => shared
                .browser
                .history(tab, step)
                .await
                .map(|()| (BrowserServiceReply::Ok, None)),
            BrowserRequest::SetDevice { tab, preset } => shared
                .browser
                .set_device(tab, preset)
                .await
                .map(|()| (BrowserServiceReply::Ok, None)),
            BrowserRequest::OpenUserTab { project, url } => shared
                .browser
                .open_user_tab(project, url)
                .await
                .map(|tab| (BrowserServiceReply::Tab { tab }, None)),
            BrowserRequest::Subscribe { tab, hint } => {
                let subscription = shared.browser.subscribe(tab, hint).await?;
                let sub = connection.next_sub.fetch_add(1, Ordering::SeqCst);
                Ok((
                    BrowserServiceReply::Subscribed { sub },
                    Some(PendingStream::Browser {
                        sub,
                        tab,
                        subscription,
                    }),
                ))
            }
            BrowserRequest::Unsubscribe { sub } => {
                let removed = connection.subs.lock().await.handles.remove(&sub);
                match removed {
                    Some(handle) => {
                        handle.abort();
                        Ok((BrowserServiceReply::Ok, None))
                    }
                    None => Err(BrowserError::Refused("unknown browser subscription".into())),
                }
            }
            BrowserRequest::Steer { session, text } => shared
                .browser
                .steer(session, text)
                .await
                .map(|()| (BrowserServiceReply::Ok, None)),
            BrowserRequest::HostViews | BrowserRequest::ViewFailed { .. } if cap.is_some() => Err(
                BrowserError::Refused("only the Forge window hosts browser views".into()),
            ),
            BrowserRequest::HostViews => {
                let receiver = shared.browser.host_views();
                let sub = connection.next_sub.fetch_add(1, Ordering::SeqCst);
                Ok((
                    BrowserServiceReply::Subscribed { sub },
                    Some(PendingStream::Views { sub, receiver }),
                ))
            }
            BrowserRequest::ViewFailed { tab, message } => {
                shared.browser.view_failed(tab, message).await;
                Ok((BrowserServiceReply::Ok, None))
            }
            BrowserRequest::Still { tab } => shared.browser.still(tab).await.map(|jpeg| {
                (
                    BrowserServiceReply::Still {
                        jpeg: forge_core::browser::FrameBytes::new(jpeg),
                    },
                    None,
                )
            }),
        }
    }
    .await;

    match outcome {
        Ok((service_reply, pending)) => Ok((
            Reply::Browser {
                reply: forge_core::ipc_browser::BrowserResponse {
                    result: Ok(service_reply),
                },
            },
            pending,
        )),
        Err(err) => Ok((
            Reply::Browser {
                reply: forge_core::ipc_browser::BrowserResponse { result: Err(err) },
            },
            None,
        )),
    }
}

async fn forward_browser(
    sub: SubId,
    tab: forge_core::browser::TabId,
    subscription: forge_browser::BrowserSub,
    out: mpsc::Sender<ServerMsg>,
) {
    let mut subscription = subscription;
    let snapshot = subscription.snapshot.clone();
    if out
        .send(ServerMsg::Browser {
            sub,
            tab,
            push: snapshot,
        })
        .await
        .is_err()
    {
        return;
    }
    let events = &mut subscription.events;
    let frames = &mut subscription.frames;
    let initial_frame = frames.borrow_and_update().clone();
    if let Some(push) = initial_frame
        && out
            .send(ServerMsg::Browser { sub, tab, push })
            .await
            .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(push) = event else { break };
                if out.send(ServerMsg::Browser { sub, tab, push }).await.is_err() {
                    break;
                }
            }
            changed = frames.changed() => {
                if changed.is_err() {
                    break;
                }
                let frame = frames.borrow_and_update().clone();
                if let Some(push) = frame
                    && out.send(ServerMsg::Browser { sub, tab, push }).await.is_err()
                {
                    break;
                }
            }
        }
    }
}

async fn forward_views(
    sub: SubId,
    mut receiver: mpsc::Receiver<forge_core::browser::BrowserPush>,
    out: mpsc::Sender<ServerMsg>,
) {
    use forge_core::browser::BrowserPush;
    while let Some(push) = receiver.recv().await {
        let tab = match &push {
            BrowserPush::OpenView { tab, .. } | BrowserPush::CloseView { tab } => *tab,
            _ => continue,
        };
        if out
            .send(ServerMsg::Browser { sub, tab, push })
            .await
            .is_err()
        {
            break;
        }
    }
}

async fn forward_ui(
    sub: SubId,
    mut receiver: mpsc::Receiver<(u64, forge_core::ui_drive::UiCall)>,
    out: mpsc::Sender<ServerMsg>,
) {
    while let Some((call, request)) = receiver.recv().await {
        if out
            .send(ServerMsg::UiCall { sub, call, request })
            .await
            .is_err()
        {
            break;
        }
    }
}

fn terminal_error(err: &TerminalError) -> IpcError {
    match err {
        TerminalError::BadInput(_) => ipc_error(IpcErrorCode::BadInput, err.to_string()),
        TerminalError::NoSuchTerminal => ipc_error(IpcErrorCode::BadRequest, err.to_string()),
        TerminalError::Paths(_) | TerminalError::Pty(_) | TerminalError::Io(_) => {
            ipc_error(IpcErrorCode::Internal, err.to_string())
        }
    }
}

#[cfg(debug_assertions)]
static TEST_TERMINAL_BLOCKING_DELAY_MS: AtomicU64 = AtomicU64::new(0);

/// Test-only deterministic delay for terminal blocking work. Compiled out of release builds.
#[cfg(debug_assertions)]
pub fn set_terminal_blocking_test_delay(delay: Option<Duration>) {
    let millis = delay.map_or(0, |delay| {
        delay.as_millis().min(u128::from(u64::MAX)) as u64
    });
    TEST_TERMINAL_BLOCKING_DELAY_MS.store(millis, Ordering::SeqCst);
}

/// Projects whose folder still exists, most recently used first: the newest session activity,
/// else when the project was first opened.
fn recent_projects(store: &dyn Store) -> Result<Vec<forge_core::Project>, StoreError> {
    let latest: std::collections::HashMap<_, _> =
        store.project_last_active()?.into_iter().collect();
    let mut keyed = Vec::new();
    for project in crate::assistant_wire::listed(store)? {
        if !project.root.is_dir() {
            continue;
        }
        let last_used = latest
            .get(&project.id)
            .copied()
            .unwrap_or(project.created_at_ms)
            .max(project.created_at_ms);
        keyed.push((last_used, project));
    }
    keyed.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.id.0.cmp(&a.1.id.0)));
    Ok(keyed.into_iter().map(|(_, project)| project).collect())
}

pub(crate) async fn terminal_blocking<T>(
    op: impl FnOnce() -> Result<T, TerminalError> + Send + 'static,
) -> Result<T, IpcError>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let result = op();
        #[cfg(debug_assertions)]
        {
            let millis = TEST_TERMINAL_BLOCKING_DELAY_MS.load(Ordering::SeqCst);
            if millis != 0 {
                std::thread::sleep(Duration::from_millis(millis));
            }
        }
        result
    })
    .await
    .map_err(|err| {
        ipc_error(
            IpcErrorCode::Internal,
            format!("terminal task failed: {err}"),
        )
    })?
    .map_err(|err| terminal_error(&err))
}

async fn handle_term_request(
    shared: &Shared,
    connection: &ConnectionState,
    req: TermRequest,
) -> Result<(Reply, Pending), IpcError> {
    match req {
        TermRequest::Open { spec } => {
            if spec.command.is_some() {
                crate::terminal_wire::admitted()?;
            }
            let shell = blocking(&shared.store, |s| s.kv_get("terminal.shell"))
                .await
                .map_err(|err| store_error(&err))?;
            let confine = if spec.opened_by.is_some() {
                let project = spec.project;
                let projects = blocking(&shared.store, |s| s.projects())
                    .await
                    .map_err(|err| store_error(&err))?;
                projects
                    .into_iter()
                    .find(|p| p.id == project)
                    .map(|p| p.root)
            } else {
                None
            };
            let terminals = shared.terminals.clone();
            let terminal = terminal_blocking(move || {
                terminals.open_within(spec, shell.as_deref(), confine.as_deref())
            })
            .await?;
            Ok((
                Reply::Term {
                    reply: TermReply::Opened { terminal },
                },
                None,
            ))
        }
        TermRequest::Close { terminal } => {
            shared
                .terminals
                .close(terminal)
                .map_err(|err| terminal_error(&err))?;
            Ok((
                Reply::Term {
                    reply: TermReply::Closed,
                },
                None,
            ))
        }
        TermRequest::List { project } => Ok((
            Reply::Term {
                reply: TermReply::Listed {
                    terminals: shared.terminals.list(project),
                },
            },
            None,
        )),
        TermRequest::Input { terminal, data } => {
            let terminals = shared.terminals.clone();
            let data = data.into_vec();
            match crate::terminal_wire::admitted()? {
                Some(leaves_a_prompt) => {
                    let typed = terminal_blocking(move || {
                        terminals.type_line(terminal, data.as_slice(), leaves_a_prompt)
                    })
                    .await?;
                    if !typed {
                        return Err(crate::terminal_wire::changed());
                    }
                }
                None => {
                    terminal_blocking(move || terminals.input(terminal, data.as_slice())).await?;
                }
            }
            Ok((
                Reply::Term {
                    reply: TermReply::Written,
                },
                None,
            ))
        }
        TermRequest::Resize { terminal, size } => {
            let terminals = shared.terminals.clone();
            terminal_blocking(move || terminals.resize(terminal, size)).await?;
            Ok((
                Reply::Term {
                    reply: TermReply::Resized,
                },
                None,
            ))
        }
        TermRequest::Snapshot { terminal } => {
            let snapshot = shared
                .terminals
                .snapshot(terminal)
                .map_err(|err| terminal_error(&err))?;
            Ok((
                Reply::Term {
                    reply: TermReply::Snapshot {
                        terminal,
                        next_seq: snapshot.next_seq,
                        data: forge_core::ipc_term::TermBytes::new(snapshot.data),
                    },
                },
                None,
            ))
        }
        TermRequest::Subscribe { terminal } => {
            let subscription = shared
                .terminals
                .subscribe(terminal)
                .map_err(|err| terminal_error(&err))?;
            let sub = connection.next_sub.fetch_add(1, Ordering::SeqCst);
            let reply = TermReply::Subscribed {
                sub,
                terminal,
                next_seq: subscription.snapshot.next_seq,
                data: forge_core::ipc_term::TermBytes::new(subscription.snapshot.data),
            };
            Ok((
                Reply::Term { reply },
                Some(PendingStream::Term {
                    sub,
                    terminal,
                    receiver: subscription.receiver,
                }),
            ))
        }
        TermRequest::State { terminal } => {
            let terminal = shared
                .terminals
                .state(terminal)
                .map_err(|err| terminal_error(&err))?;
            Ok((
                Reply::Term {
                    reply: TermReply::State { terminal },
                },
                None,
            ))
        }
    }
}

async fn forward_term(
    sub: SubId,
    terminal: forge_core::ipc_term::TermId,
    mut receiver: mpsc::Receiver<crate::terminals::TermChunk>,
    out: mpsc::Sender<ServerMsg>,
) {
    while let Some(chunk) = receiver.recv().await {
        let msg = ServerMsg::TermData {
            sub,
            terminal,
            seq: chunk.seq,
            data: forge_core::ipc_term::TermBytes::new(chunk.data),
        };
        if out.send(msg).await.is_err() {
            return;
        }
    }
    let _ = out.send(ServerMsg::TermDropped { sub, terminal }).await;
}

async fn forward_events(
    sub: SubId,
    mut subscription: crate::hub::Subscription,
    out: mpsc::Sender<ServerMsg>,
) {
    while let Some(next) = subscription.next().await {
        match next {
            Ok(event) => {
                if out.send(ServerMsg::Event { sub, event }).await.is_err() {
                    return;
                }
            }
            Err(err) => {
                tracing::warn!(%err, "subscription store error");
                return;
            }
        }
    }
}
