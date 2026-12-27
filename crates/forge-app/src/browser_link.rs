//! App-side browser link: connects the egui browser view to the daemon over IPC.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use forge_core::browser::{BrowserPush, BrowserView, ControlCmd, DevicePreset, HttpUrl, TabId};
use forge_core::ipc_browser::{
    BrowserAdmin, BrowserRequest, BrowserServiceReply, HistoryStep, ViewportHint,
};
use forge_core::{Event, ProjectId, SessionId, Topic};
use forge_daemon::client::Client;
use forge_paths::DataDir;
use forge_ui::browser::{BrowserCommandId, BrowserPort, BrowserPortEvent, BrowserPortOperation};
use tokio::sync::{mpsc, watch};

use crate::webviews::ViewCommand;

const COMMAND_CAP: usize = 256;
const SUB_COMMAND_CAP: usize = 64;
const EVENT_CAP: usize = 512;
const DRAIN_MAX: usize = 256;
const RETRY_MIN: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(3);
const STABLE_CONNECTION: Duration = Duration::from_secs(5);
const PROJECT_POLL: Duration = Duration::from_millis(250);

#[derive(Clone, Debug)]
enum LinkCommand {
    Stop,
    RefreshView,
    View {
        id: BrowserCommandId,
        project: ProjectId,
    },
    Control {
        id: BrowserCommandId,
        tab: TabId,
        cmd: ControlCmd,
    },
    Steer {
        id: BrowserCommandId,
        session: SessionId,
        text: String,
    },
    OpenUserTab {
        id: BrowserCommandId,
        project: ProjectId,
        url: Option<HttpUrl>,
    },
    CloseTab {
        id: BrowserCommandId,
        tab: TabId,
    },
    MoveTab {
        id: BrowserCommandId,
        tab: TabId,
        to: u32,
    },
    Navigate {
        id: BrowserCommandId,
        tab: TabId,
        url: HttpUrl,
    },
    History {
        id: BrowserCommandId,
        tab: TabId,
        step: HistoryStep,
    },
    SetDevice {
        id: BrowserCommandId,
        tab: TabId,
        preset: DevicePreset,
    },
    Still {
        tab: TabId,
    },
    ViewFailed {
        tab: TabId,
        message: String,
    },
}

impl LinkCommand {
    fn id(&self) -> BrowserCommandId {
        match self {
            Self::View { id, .. }
            | Self::Control { id, .. }
            | Self::Steer { id, .. }
            | Self::OpenUserTab { id, .. }
            | Self::CloseTab { id, .. }
            | Self::MoveTab { id, .. }
            | Self::Navigate { id, .. }
            | Self::History { id, .. }
            | Self::SetDevice { id, .. } => *id,
            Self::RefreshView | Self::Stop | Self::Still { .. } | Self::ViewFailed { .. } => {
                BrowserCommandId(0)
            }
        }
    }

    fn operation(&self) -> BrowserPortOperation {
        match self {
            Self::View { .. } | Self::RefreshView => BrowserPortOperation::View,
            Self::Control { .. } => BrowserPortOperation::Control,
            Self::Steer { .. } => BrowserPortOperation::Steer,
            Self::OpenUserTab { .. } => BrowserPortOperation::OpenUserTab,
            Self::CloseTab { .. } => BrowserPortOperation::CloseTab,
            Self::MoveTab { .. } => BrowserPortOperation::MoveTab,
            Self::Navigate { .. } => BrowserPortOperation::Navigate,
            Self::History { .. } => BrowserPortOperation::History,
            Self::SetDevice { .. } => BrowserPortOperation::SetDevice,
            Self::Stop | Self::Still { .. } | Self::ViewFailed { .. } => {
                BrowserPortOperation::Control
            }
        }
    }

    fn request(&self) -> Option<BrowserRequest> {
        match self {
            Self::View { project, .. } => Some(BrowserRequest::View { project: *project }),
            Self::Control { tab, cmd, .. } => Some(BrowserRequest::Control {
                tab: *tab,
                cmd: *cmd,
            }),
            Self::Steer { session, text, .. } => Some(BrowserRequest::Steer {
                session: *session,
                text: text.clone(),
            }),
            Self::OpenUserTab { project, url, .. } => Some(BrowserRequest::OpenUserTab {
                project: *project,
                url: url.clone(),
            }),
            Self::CloseTab { tab, .. } => {
                Some(BrowserRequest::Admin(BrowserAdmin::CloseTab { tab: *tab }))
            }
            Self::MoveTab { tab, to, .. } => Some(BrowserRequest::Admin(BrowserAdmin::MoveTab {
                tab: *tab,
                to: *to,
            })),
            Self::Navigate { tab, url, .. } => Some(BrowserRequest::Navigate {
                tab: *tab,
                url: url.clone(),
            }),
            Self::History { tab, step, .. } => Some(BrowserRequest::History {
                tab: *tab,
                step: *step,
            }),
            Self::SetDevice { tab, preset, .. } => Some(BrowserRequest::SetDevice {
                tab: *tab,
                preset: *preset,
            }),
            Self::Still { tab } => Some(BrowserRequest::Still { tab: *tab }),
            Self::ViewFailed { tab, message } => Some(BrowserRequest::ViewFailed {
                tab: *tab,
                message: message.clone(),
            }),
            Self::RefreshView | Self::Stop => None,
        }
    }
}

#[derive(Clone, Debug)]
enum SubscriptionCommand {
    Subscribe { tab: TabId, hint: ViewportHint },
    Unsubscribe { tab: TabId },
}

#[derive(Default)]
struct LinkState {
    project: Mutex<Option<ProjectId>>,
    tab_sessions: Mutex<HashMap<TabId, SessionId>>,
}

impl LinkState {
    fn project(&self) -> Option<ProjectId> {
        *self.project.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn set_project(&self, project: ProjectId) {
        *self.project.lock().unwrap_or_else(|err| err.into_inner()) = Some(project);
    }

    fn session_for(&self, tab: TabId) -> Option<SessionId> {
        self.tab_sessions
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&tab)
            .copied()
    }

    fn note_view(&self, view: &BrowserView) {
        let mut sessions = self
            .tab_sessions
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        sessions.clear();
        for tab in &view.tabs {
            if let forge_core::browser::TabOwner::Agent { session } = tab.owner {
                sessions.insert(tab.id, session);
            }
        }
    }
}

struct EventQueue {
    events: Mutex<VecDeque<BrowserPortEvent>>,
    views: Mutex<Vec<ViewCommand>>,
    repaint: Mutex<Option<egui::Context>>,
}

impl EventQueue {
    fn new() -> Self {
        Self {
            events: Mutex::new(VecDeque::new()),
            views: Mutex::new(Vec::new()),
            repaint: Mutex::new(None),
        }
    }

    fn push_view(&self, command: ViewCommand) {
        self.views
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(command);
        self.repaint();
    }

    fn take_views(&self) -> Vec<ViewCommand> {
        std::mem::take(&mut *self.views.lock().unwrap_or_else(|err| err.into_inner()))
    }

    fn repaint(&self) {
        if let Some(ctx) = self
            .repaint
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
        {
            ctx.request_repaint();
        }
    }

    fn push(&self, event: BrowserPortEvent) {
        {
            let mut events = self.events.lock().unwrap_or_else(|err| err.into_inner());
            if let BrowserPortEvent::Frame { tab, seq, .. } = &event
                && let Some(pos) = events.iter().position(
                    |old| matches!(old, BrowserPortEvent::Frame { tab: old, .. } if *old == *tab),
                )
            {
                let stale = matches!(
                    events.get(pos),
                    Some(BrowserPortEvent::Frame { seq: old, .. }) if old >= seq
                );
                if stale {
                    return;
                }
                events.remove(pos);
            }
            events.push_back(event);
            while events.len() > EVENT_CAP {
                let drop_at = events.iter().position(|event| {
                    matches!(
                        event,
                        BrowserPortEvent::Console { .. } | BrowserPortEvent::Network { .. }
                    )
                });
                match drop_at {
                    Some(index) => {
                        events.remove(index);
                    }
                    None => {
                        events.pop_front();
                    }
                }
            }
        }
        self.repaint();
    }

    fn drain(&self, budget: Duration) -> Vec<BrowserPortEvent> {
        let started = Instant::now();
        let mut out = Vec::new();
        let mut events = self.events.lock().unwrap_or_else(|err| err.into_inner());
        while out.len() < DRAIN_MAX && started.elapsed() < budget {
            let Some(event) = events.pop_front() else {
                break;
            };
            out.push(event);
        }
        out
    }
}

#[derive(Default)]
struct SubscriptionMap {
    by_tab: HashMap<TabId, u64>,
    by_sub: HashMap<u64, TabId>,
}

impl SubscriptionMap {
    fn insert(&mut self, tab: TabId, sub: u64) {
        self.by_tab.insert(tab, sub);
        self.by_sub.insert(sub, tab);
    }

    fn remove_tab(&mut self, tab: TabId) -> Option<u64> {
        let sub = self.by_tab.remove(&tab)?;
        self.by_sub.remove(&sub);
        Some(sub)
    }

    fn tab_for_sub(&self, sub: u64) -> Option<TabId> {
        self.by_sub.get(&sub).copied()
    }

    fn clear(&mut self) {
        self.by_tab.clear();
        self.by_sub.clear();
    }
}

pub struct ViewChannel {
    outbox: Arc<EventQueue>,
    commands: mpsc::Sender<LinkCommand>,
}

impl ViewChannel {
    pub fn take(&self) -> Vec<ViewCommand> {
        self.outbox.take_views()
    }

    pub fn report_failure(&self, tab: TabId, message: String) {
        if self
            .commands
            .try_send(LinkCommand::ViewFailed { tab, message })
            .is_err()
        {
            tracing::warn!(tab = tab.0, "browser view failure not reported");
        }
    }
}

pub struct BrowserLink {
    commands: mpsc::Sender<LinkCommand>,
    subscriptions: mpsc::Sender<SubscriptionCommand>,
    outbox: Arc<EventQueue>,
    next_command: AtomicU64,
    shutdown: watch::Sender<bool>,
    stopped: AtomicBool,
    thread: Option<JoinHandle<()>>,
    exit: crate::link_stop::LinkExit,
}

impl BrowserLink {
    pub fn connect(data: &DataDir) -> Self {
        let (commands, command_rx) = mpsc::channel(COMMAND_CAP);
        let (subscriptions, subscription_rx) = mpsc::channel(SUB_COMMAND_CAP);
        let outbox = Arc::new(EventQueue::new());
        let (shutdown, shutdown_rx) = watch::channel(false);
        let thread_data = data.clone();
        let thread_outbox = Arc::clone(&outbox);
        let thread_commands = commands.clone();
        let (exit, thread_end) = crate::link_stop::pair();
        let thread = std::thread::Builder::new()
            .name("forge-browser-link".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(err) => {
                        tracing::error!(%err, "failed to start browser link runtime");
                        return;
                    }
                };
                thread_end.run_to_end(
                    runtime,
                    run_link(
                        thread_data,
                        command_rx,
                        subscription_rx,
                        thread_commands,
                        thread_outbox,
                        shutdown_rx,
                    ),
                );
            });
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(err) => {
                tracing::error!(%err, "failed to spawn browser link thread");
                None
            }
        };
        Self {
            commands,
            subscriptions,
            outbox,
            next_command: AtomicU64::new(1),
            shutdown,
            stopped: AtomicBool::new(false),
            thread,
            exit,
        }
    }

    pub fn set_repaint_context(&self, ctx: egui::Context) {
        *self
            .outbox
            .repaint
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(ctx);
    }

    pub fn view_channel(&self) -> ViewChannel {
        ViewChannel {
            outbox: Arc::clone(&self.outbox),
            commands: self.commands.clone(),
        }
    }

    fn next_id(&self) -> BrowserCommandId {
        BrowserCommandId(self.next_command.fetch_add(1, Ordering::Relaxed))
    }

    fn issue(&self, build: impl FnOnce(BrowserCommandId) -> LinkCommand) -> BrowserCommandId {
        let id = self.next_id();
        let command = build(id);
        let operation = command.operation();
        if self.commands.try_send(command).is_err() {
            self.outbox.push(BrowserPortEvent::Command {
                id,
                operation,
                result: Err("browser command queue full or disconnected".into()),
            });
        }
        id
    }
}

impl Drop for BrowserLink {
    fn drop(&mut self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            let _ = self.shutdown.send(true);
            let _ = self.commands.try_send(LinkCommand::Stop);
        }
        if let Some(thread) = self.thread.take() {
            self.exit.finish(thread);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubscribeOutcome {
    Subscribed,
    MissingTab,
    Failed,
}

fn apply_subscribe_outcome(
    desired: &mut HashMap<TabId, ViewportHint>,
    tab: TabId,
    outcome: SubscribeOutcome,
) {
    if outcome == SubscribeOutcome::MissingTab {
        desired.remove(&tab);
    }
}

fn subscribe_error_outcome(error: &str) -> SubscribeOutcome {
    if error.contains("browser tab not found") || error.contains("tab not found") {
        SubscribeOutcome::MissingTab
    } else {
        SubscribeOutcome::Failed
    }
}

struct ReconnectBackoff {
    delay: Duration,
}

impl ReconnectBackoff {
    fn new() -> Self {
        Self { delay: RETRY_MIN }
    }

    fn failure(&mut self) -> Duration {
        let delay = self.delay;
        self.delay = (self.delay * 2).min(RETRY_MAX);
        delay
    }

    fn success(&mut self) {
        self.delay = RETRY_MIN;
    }
}

impl BrowserPort for BrowserLink {
    fn view(&mut self, project: ProjectId) -> BrowserCommandId {
        self.issue(|id| LinkCommand::View { id, project })
    }

    fn control(&mut self, tab: TabId, cmd: ControlCmd) -> BrowserCommandId {
        self.issue(|id| LinkCommand::Control { id, tab, cmd })
    }

    fn steer(&mut self, session: SessionId, text: String) -> BrowserCommandId {
        self.issue(|id| LinkCommand::Steer { id, session, text })
    }

    fn open_user_tab(&mut self, project: ProjectId, url: Option<HttpUrl>) -> BrowserCommandId {
        self.issue(|id| LinkCommand::OpenUserTab { id, project, url })
    }

    fn close_tab(&mut self, tab: TabId) -> BrowserCommandId {
        self.issue(|id| LinkCommand::CloseTab { id, tab })
    }

    fn move_tab(&mut self, tab: TabId, to: u32) -> BrowserCommandId {
        self.issue(|id| LinkCommand::MoveTab { id, tab, to })
    }

    fn navigate(&mut self, tab: TabId, url: HttpUrl) -> BrowserCommandId {
        self.issue(|id| LinkCommand::Navigate { id, tab, url })
    }

    fn history(&mut self, tab: TabId, step: HistoryStep) -> BrowserCommandId {
        self.issue(|id| LinkCommand::History { id, tab, step })
    }

    fn set_device(&mut self, tab: TabId, preset: DevicePreset) -> BrowserCommandId {
        self.issue(|id| LinkCommand::SetDevice { id, tab, preset })
    }

    fn subscribe(&mut self, tab: TabId, hint: ViewportHint) {
        let _ = self
            .subscriptions
            .try_send(SubscriptionCommand::Subscribe { tab, hint });
    }

    fn unsubscribe(&mut self, tab: TabId) {
        let _ = self
            .subscriptions
            .try_send(SubscriptionCommand::Unsubscribe { tab });
    }

    fn still(&mut self, tab: TabId) {
        let _ = self.commands.try_send(LinkCommand::Still { tab });
    }

    fn drain_events(&mut self, budget: Duration) -> Vec<BrowserPortEvent> {
        self.outbox.drain(budget)
    }
}

async fn run_link(
    data: DataDir,
    command_rx: mpsc::Receiver<LinkCommand>,
    subscription_rx: mpsc::Receiver<SubscriptionCommand>,
    refresh_tx: mpsc::Sender<LinkCommand>,
    outbox: Arc<EventQueue>,
    shutdown: watch::Receiver<bool>,
) {
    let state = Arc::new(LinkState::default());
    let views = tokio::spawn(views_worker(
        data.clone(),
        Arc::clone(&outbox),
        shutdown.clone(),
    ));
    let command = tokio::spawn(command_worker(
        data.clone(),
        command_rx,
        Arc::clone(&state),
        Arc::clone(&outbox),
        shutdown.clone(),
    ));
    let subscription = tokio::spawn(subscription_worker(
        data.clone(),
        subscription_rx,
        refresh_tx.clone(),
        Arc::clone(&state),
        Arc::clone(&outbox),
        shutdown.clone(),
    ));
    let durable = tokio::spawn(durable_worker(data, refresh_tx, state, shutdown));
    let _ = command.await;
    let _ = subscription.await;
    let _ = durable.await;
    let _ = views.await;
}

fn view_command(push: BrowserPush) -> Option<ViewCommand> {
    match push {
        BrowserPush::OpenView {
            tab,
            owner,
            profile,
            url,
        } => Some(ViewCommand::Open {
            tab,
            owner,
            profile,
            url,
        }),
        BrowserPush::CloseView { tab } => Some(ViewCommand::Close { tab }),
        _ => None,
    }
}

async fn views_worker(data: DataDir, outbox: Arc<EventQueue>, mut shutdown: watch::Receiver<bool>) {
    let mut backoff = ReconnectBackoff::new();
    loop {
        let Some(mut client) =
            connect_retry(&data, "forge-ui-browser-views", &mut backoff, &mut shutdown).await
        else {
            return;
        };
        let connected_at = Instant::now();
        match browser_request(&client, BrowserRequest::HostViews).await {
            Ok(BrowserServiceReply::Subscribed { sub }) => {
                tracing::info!(target: "forge::webview", sub, "this window hosts browser views");
                loop {
                    tokio::select! {
                        changed = shutdown.changed() => {
                            if changed.is_err() || *shutdown.borrow() {
                                return;
                            }
                        }
                        push = client.next_browser_event() => {
                            let Ok((from, _tab, push)) = push else { break; };
                            if from != sub {
                                continue;
                            }
                            if let Some(command) = view_command(push) {
                                if let ViewCommand::Open { tab, .. } = &command {
                                    tracing::debug!(target: "forge::browser::timing", tab = tab.0, "new tab: window asked for a web view");
                                }
                                outbox.push_view(command);
                            }
                        }
                    }
                }
                outbox.push_view(ViewCommand::CloseAll);
            }
            Ok(other) => tracing::warn!(?other, "unexpected browser views reply"),
            Err(err) => tracing::warn!(%err, "this window could not host browser views"),
        }
        if backoff_after_disconnect(&mut backoff, connected_at, &mut shutdown).await {
            return;
        }
    }
}

async fn interruptible_sleep(delay: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => false,
        changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
    }
}

async fn backoff_after_disconnect(
    backoff: &mut ReconnectBackoff,
    connected_at: Instant,
    shutdown: &mut watch::Receiver<bool>,
) -> bool {
    if connected_at.elapsed() >= STABLE_CONNECTION {
        backoff.success();
        return false;
    }
    interruptible_sleep(backoff.failure(), shutdown).await
}

async fn connect_retry(
    data: &DataDir,
    name: &str,
    backoff: &mut ReconnectBackoff,
    shutdown: &mut watch::Receiver<bool>,
) -> Option<Client> {
    loop {
        if *shutdown.borrow() {
            return None;
        }
        match Client::connect(data, name).await {
            Ok(client) => return Some(client),
            Err(err) => tracing::debug!(%err, client = name, "browser link connect failed"),
        }
        if interruptible_sleep(backoff.failure(), shutdown).await {
            return None;
        }
    }
}

async fn command_worker(
    data: DataDir,
    mut rx: mpsc::Receiver<LinkCommand>,
    state: Arc<LinkState>,
    outbox: Arc<EventQueue>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut backoff = ReconnectBackoff::new();
    loop {
        let Some(client) =
            connect_retry(&data, "forge-ui-browser", &mut backoff, &mut shutdown).await
        else {
            return;
        };
        let connected_at = Instant::now();
        let client = Arc::new(client);
        if let Some(project) = state.project() {
            spawn_refresh(
                Arc::clone(&client),
                project,
                Arc::clone(&state),
                Arc::clone(&outbox),
            );
        }
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                () = client.closed() => break,
                command = rx.recv() => {
                    let Some(command) = command else { return; };
                    match command {
                        LinkCommand::Stop => return,
                        LinkCommand::RefreshView => {
                            if let Some(project) = state.project() {
                                spawn_refresh(
                                    Arc::clone(&client),
                                    project,
                                    Arc::clone(&state),
                                    Arc::clone(&outbox),
                                );
                            }
                        }
                        LinkCommand::Still { tab } => {
                            tokio::spawn(fetch_still(Arc::clone(&client), tab, Arc::clone(&outbox)));
                        }
                        LinkCommand::ViewFailed { tab, message } => {
                            if let Err(err) = browser_request(
                                &client,
                                BrowserRequest::ViewFailed { tab, message },
                            )
                            .await
                            {
                                tracing::warn!(%err, "browser view failure not delivered");
                            }
                        }
                        command @ LinkCommand::OpenUserTab { .. } => {
                            tokio::spawn(execute_command(
                                Arc::clone(&client),
                                command,
                                Arc::clone(&state),
                                Arc::clone(&outbox),
                            ));
                        }
                        command => {
                            if let LinkCommand::View { project, .. } = command {
                                state.set_project(project);
                            }
                            execute_command(
                                Arc::clone(&client),
                                command,
                                Arc::clone(&state),
                                Arc::clone(&outbox),
                            )
                            .await;
                        }
                    }
                }
            }
        }
        if backoff_after_disconnect(&mut backoff, connected_at, &mut shutdown).await {
            return;
        }
    }
}

async fn execute_command(
    client: Arc<Client>,
    command: LinkCommand,
    state: Arc<LinkState>,
    outbox: Arc<EventQueue>,
) {
    let id = command.id();
    let operation = command.operation();
    let Some(request) = command.request() else {
        return;
    };
    let started = Instant::now();
    let result = browser_request(&client, request).await;
    if operation == BrowserPortOperation::OpenUserTab {
        tracing::debug!(target: "forge::browser::timing", ms = started.elapsed().as_millis(), ok = result.is_ok(), "new tab: daemon answered +");
    }
    if let Err(error) = &result {
        tracing::warn!(?operation, %error, "browser request failed");
    }
    let mut view = None;
    if operation == BrowserPortOperation::View
        && let Ok(BrowserServiceReply::View { view: fresh }) = &result
    {
        view = Some(fresh.clone());
    }
    let succeeded = result.is_ok();
    outbox.push(BrowserPortEvent::Command {
        id,
        operation,
        result,
    });
    if let Some(view) = view {
        push_view(&outbox, &state, view);
    } else if succeeded && let Some(project) = state.project() {
        refresh_view(&client, project, &state, &outbox).await;
    }
}

async fn fetch_still(client: Arc<Client>, tab: TabId, outbox: Arc<EventQueue>) {
    match browser_request(&client, BrowserRequest::Still { tab }).await {
        Ok(BrowserServiceReply::Still { jpeg }) => match decode_jpeg(&jpeg) {
            Ok(image) => outbox.push(BrowserPortEvent::Frame {
                tab,
                seq: u64::try_from(forge_core::now_ms()).unwrap_or(0),
                image,
            }),
            Err(err) => tracing::debug!(%err, "still frame not decoded"),
        },
        Ok(other) => tracing::debug!(?other, "unexpected still reply"),
        Err(err) => tracing::debug!(%err, "still frame not captured"),
    }
}

async fn browser_request(
    client: &Client,
    request: BrowserRequest,
) -> Result<BrowserServiceReply, String> {
    client
        .browser(None, request)
        .await
        .map_err(|err| err.to_string())?
        .result
        .map_err(|err| err.to_string())
}

fn push_view(outbox: &EventQueue, state: &LinkState, view: BrowserView) {
    state.note_view(&view);
    outbox.push(BrowserPortEvent::View(view));
}

fn spawn_refresh(
    client: Arc<Client>,
    project: ProjectId,
    state: Arc<LinkState>,
    outbox: Arc<EventQueue>,
) {
    tokio::spawn(async move {
        refresh_view(&client, project, &state, &outbox).await;
    });
}

async fn refresh_view(client: &Client, project: ProjectId, state: &LinkState, outbox: &EventQueue) {
    match browser_request(client, BrowserRequest::View { project }).await {
        Ok(BrowserServiceReply::View { view }) => push_view(outbox, state, view),
        Ok(other) => tracing::debug!(?other, "unexpected browser view reply"),
        Err(err) => tracing::debug!(%err, "browser view refresh failed"),
    }
}

async fn subscription_worker(
    data: DataDir,
    mut rx: mpsc::Receiver<SubscriptionCommand>,
    refresh_tx: mpsc::Sender<LinkCommand>,
    state: Arc<LinkState>,
    outbox: Arc<EventQueue>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut desired: HashMap<TabId, ViewportHint> = HashMap::new();
    let mut subscriptions = SubscriptionMap::default();
    let mut backoff = ReconnectBackoff::new();
    loop {
        let Some(mut client) = connect_retry(
            &data,
            "forge-ui-browser-events",
            &mut backoff,
            &mut shutdown,
        )
        .await
        else {
            return;
        };
        let connected_at = Instant::now();
        subscriptions.clear();
        for (tab, hint) in desired.clone() {
            let outcome = subscribe_one(&client, &mut subscriptions, tab, hint).await;
            apply_subscribe_outcome(&mut desired, tab, outcome);
        }
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                command = rx.recv() => {
                    let Some(command) = command else { return; };
                    match command {
                        SubscriptionCommand::Subscribe { tab, hint } => {
                            desired.insert(tab, hint);
                            let outcome = subscribe_one(&client, &mut subscriptions, tab, hint).await;
                            apply_subscribe_outcome(&mut desired, tab, outcome);
                        }
                        SubscriptionCommand::Unsubscribe { tab } => {
                            desired.remove(&tab);
                            unsubscribe_one(&client, &mut subscriptions, tab).await;
                        }
                    }
                }
                push = client.next_browser_event() => {
                    let Ok((sub, _wire_tab, push)) = push else { break; };
                    let Some(tab) = subscriptions.tab_for_sub(sub) else { continue; };
                    if matches!(push, BrowserPush::Page { .. }) {
                        let _ = refresh_tx.try_send(LinkCommand::RefreshView);
                    }
                    if matches!(push, BrowserPush::Dropped) {
                        if let Some(hint) = desired.get(&tab).copied() {
                            let outcome = subscribe_one(&client, &mut subscriptions, tab, hint).await;
                            apply_subscribe_outcome(&mut desired, tab, outcome);
                        }
                        continue;
                    }
                    for event in map_browser_push(tab, push, &state) {
                        outbox.push(event);
                    }
                }
            }
        }
        if backoff_after_disconnect(&mut backoff, connected_at, &mut shutdown).await {
            return;
        }
    }
}

async fn subscribe_one(
    client: &Client,
    subscriptions: &mut SubscriptionMap,
    tab: TabId,
    hint: ViewportHint,
) -> SubscribeOutcome {
    if let Some(old) = subscriptions.remove_tab(tab) {
        let _ = client
            .browser(None, BrowserRequest::Unsubscribe { sub: old })
            .await;
    }
    match client
        .browser(None, BrowserRequest::Subscribe { tab, hint })
        .await
    {
        Ok(response) => match response.result {
            Ok(BrowserServiceReply::Subscribed { sub }) => {
                subscriptions.insert(tab, sub);
                SubscribeOutcome::Subscribed
            }
            Ok(other) => {
                tracing::debug!(?other, "unexpected browser subscribe reply");
                SubscribeOutcome::Failed
            }
            Err(err) => {
                tracing::debug!(%err, "browser subscribe failed");
                subscribe_error_outcome(&err.to_string())
            }
        },
        Err(err) => {
            tracing::debug!(%err, "browser subscribe request failed");
            SubscribeOutcome::Failed
        }
    }
}

async fn unsubscribe_one(client: &Client, subscriptions: &mut SubscriptionMap, tab: TabId) {
    if let Some(sub) = subscriptions.remove_tab(tab)
        && let Err(err) = client
            .browser(None, BrowserRequest::Unsubscribe { sub })
            .await
    {
        tracing::debug!(%err, "browser unsubscribe failed");
    }
}

async fn wait_for_project(
    state: &LinkState,
    shutdown: &mut watch::Receiver<bool>,
) -> Option<ProjectId> {
    loop {
        if *shutdown.borrow() {
            return None;
        }
        if let Some(project) = state.project() {
            return Some(project);
        }
        if interruptible_sleep(PROJECT_POLL, shutdown).await {
            return None;
        }
    }
}

async fn prepare_durable_subscription(
    client: &mut Client,
    last_seq: &mut Option<forge_core::EventSeq>,
    project: ProjectId,
) -> bool {
    if last_seq.is_none() {
        match client.status().await {
            Ok(status) => *last_seq = status.last_seq,
            Err(err) => {
                tracing::debug!(%err, "browser durable status failed");
                return false;
            }
        }
    }
    if let Err(err) = client
        .subscribe(*last_seq, Some(Topic::project(project)))
        .await
    {
        tracing::debug!(%err, "browser durable subscribe failed");
        return false;
    }
    true
}

async fn durable_worker(
    data: DataDir,
    refresh_tx: mpsc::Sender<LinkCommand>,
    state: Arc<LinkState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut last_seq = None;
    let mut backoff = ReconnectBackoff::new();
    loop {
        let Some(project) = wait_for_project(&state, &mut shutdown).await else {
            return;
        };
        let Some(mut client) = connect_retry(
            &data,
            "forge-ui-browser-durable",
            &mut backoff,
            &mut shutdown,
        )
        .await
        else {
            return;
        };
        let connected_at = Instant::now();
        if !prepare_durable_subscription(&mut client, &mut last_seq, project).await {
            if backoff_after_disconnect(&mut backoff, connected_at, &mut shutdown).await {
                return;
            }
            continue;
        }
        let mut project_check = tokio::time::interval(PROJECT_POLL);
        let moved = loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                _ = project_check.tick() => {
                    if state.project() != Some(project) {
                        break true;
                    }
                }
                event = client.next_event() => {
                    let Ok((_sub, event)) = event else { break false; };
                    last_seq = Some(event.seq);
                    if durable_browser_project(&event) == Some(project) {
                        let _ = refresh_tx.try_send(LinkCommand::RefreshView);
                    }
                }
            }
        };
        if moved {
            let _ = refresh_tx.try_send(LinkCommand::RefreshView);
            continue;
        }
        if backoff_after_disconnect(&mut backoff, connected_at, &mut shutdown).await {
            return;
        }
    }
}

fn durable_browser_project(event: &Event) -> Option<ProjectId> {
    if !matches!(
        event.kind.as_str(),
        "browser.step" | "browser.tab" | "browser.control"
    ) {
        return None;
    }
    event
        .topic
        .as_str()
        .strip_prefix("project:")
        .and_then(|raw| raw.parse::<i64>().ok())
        .map(ProjectId)
}

fn map_browser_push(tab: TabId, push: BrowserPush, state: &LinkState) -> Vec<BrowserPortEvent> {
    match push {
        BrowserPush::Frame { seq, jpeg, .. } => match decode_jpeg(&jpeg) {
            Ok(image) => vec![BrowserPortEvent::Frame { tab, seq, image }],
            Err(err) => {
                tracing::debug!(%err, "dropped undecodable browser frame");
                Vec::new()
            }
        },
        BrowserPush::Console(line) => vec![BrowserPortEvent::Console { tab, line }],
        BrowserPush::Net(row) => vec![BrowserPortEvent::Network { tab, row }],
        BrowserPush::Steer { read_at } => state
            .session_for(tab)
            .map(|session| vec![BrowserPortEvent::Steer { session, read_at }])
            .unwrap_or_default(),
        BrowserPush::Page {
            url,
            title,
            can_back,
            ..
        } => vec![BrowserPortEvent::Page {
            tab,
            url,
            title,
            can_back,
        }],
        BrowserPush::Dropped | BrowserPush::OpenView { .. } | BrowserPush::CloseView { .. } => {
            Vec::new()
        }
    }
}

fn decode_jpeg(jpeg: &forge_core::browser::FrameBytes) -> Result<egui::ColorImage, String> {
    let image = image::load_from_memory_with_format(jpeg.as_slice(), image::ImageFormat::Jpeg)
        .map_err(|err| err.to_string())?
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, &image))
}
