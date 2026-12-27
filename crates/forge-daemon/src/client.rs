//! The client side of the IPC: connect, or spawn the daemon and then connect.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use forge_core::agent::{SessionPatch, SessionRow, StartTurn, TurnId};
use forge_core::browser::{BrowserPush, TabId};
use forge_core::hydra::{HeadCall, HeadReply, McpCap};
use forge_core::index::IndexCall;
use forge_core::ipc::{
    ClientMsg, DaemonStatus, IpcError, MAX_FRAME_BYTES, PROTOCOL_VERSION, PersonTarget, Reply,
    Request, RequestId, ServerMsg, SubId,
};
use forge_core::ipc_browser::{BrowserRequest, BrowserResponse, BrowserServiceReply};
use forge_core::ipc_index::IndexResponse;
use forge_core::ipc_m8::{
    GrantCall, GrantReply, InfoCall, InfoReply, LibraryCall, LibraryReply, McpCall, McpReply,
    PairCall, PairReply, PlannerCall, PlannerReply, RuleCall, RuleReply, ThemeCall, ThemeReply,
    VaultCall, VaultReply, VerifyCall, VerifyReply,
};
use forge_core::ipc_term::{TermId, TermInfo, TermReply, TermRequest, TermSize, TermSpec};
use forge_core::ipc_view::{ViewCall, ViewReply};
use forge_core::surface::{ActOutcome, ReadOutcome, SurfaceError, WaitOutcome};
use forge_core::ui_drive::{UiCall, UiError, UiReply, UiRequest};
use forge_core::voice_pack::{TalkState, VoicePackCall, VoicePackView};
use forge_core::{Event, EventSeq, NewEvent, Project, ProjectId, SessionId, Topic};
use forge_paths::{DataDir, PathsError};
use tokio::io::{BufReader, ReadHalf, WriteHalf, split};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::DaemonError;
use crate::frame::{FrameRead, read_frame, write_frame};
use crate::token::Token;
use crate::transport::{BoxIo, connect as connect_io};

const WELCOME_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Daemon-side default when a head wait carries no explicit budget.
const HEADS_DEFAULT_WAIT_S: u32 = 45;
const ACT_TIMEOUT: Duration = Duration::from_secs(65);
const BROWSER_TIMEOUT: Duration = Duration::from_secs(55);
const _: () = assert!(
    forge_browser::service::PAUSED_BUDGET.as_secs() < forge_browser::service::CALL_BUDGET.as_secs()
        && forge_browser::service::CALL_BUDGET.as_secs() < BROWSER_TIMEOUT.as_secs()
);
const UI_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(4 * 60 * 60 + 5 * 60);
const SPAWN_POLL: Duration = Duration::from_millis(50);
/// Least time between two daemon starts by one `connect_or_spawn`.
const RESPAWN_GAP: Duration = Duration::from_millis(300);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the daemon is not running")]
    NotRunning,
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    /// The daemon sent something unexpected, or the connection closed.
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("rejected: {0}")]
    Rejected(IpcError),
    #[error("timed out")]
    Timeout,
    #[error("daemon: {0}")]
    Daemon(DaemonError),
}

impl From<PathsError> for ClientError {
    fn from(err: PathsError) -> Self {
        ClientError::Daemon(DaemonError::Paths(err))
    }
}

type Pending = Arc<Mutex<HashMap<RequestId, oneshot::Sender<Result<Reply, IpcError>>>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermStream {
    /// Output bytes; `seq` is the absolute sequence of the first byte.
    Data {
        terminal: TermId,
        seq: u64,
        data: Vec<u8>,
    },
    /// This attachment lagged or the stream ended; subscribe again from the ring.
    Dropped { terminal: TermId },
}

pub struct Client {
    writer: Mutex<WriteHalf<BoxIo>>,
    pending: Pending,
    events: mpsc::UnboundedReceiver<(SubId, Event)>,
    term_events: mpsc::UnboundedReceiver<(SubId, TermStream)>,
    browser_events: mpsc::UnboundedReceiver<(SubId, TabId, BrowserPush)>,
    ui_calls: mpsc::UnboundedReceiver<(SubId, u64, UiCall)>,
    next_id: AtomicU64,
    pid: u32,
    build: Option<String>,
    busy: bool,
    reader: JoinHandle<()>,
    closed: watch::Receiver<bool>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Client {
    /// Connect to a running daemon; `NotRunning` if there is none.
    pub async fn connect(data: &DataDir, client_name: &str) -> Result<Client, ClientError> {
        Self::connect_as(data, client_name, crate::own_build_identity().as_deref()).await
    }

    async fn connect_as(
        data: &DataDir,
        client_name: &str,
        build: Option<&str>,
    ) -> Result<Client, ClientError> {
        let token = match Token::load(data) {
            Ok(token) => token,
            Err(DaemonError::Io(err)) if err.kind() == ErrorKind::NotFound => {
                return Err(ClientError::NotRunning);
            }
            Err(err) => return Err(ClientError::Daemon(err)),
        };
        Self::connect_inner(data, token.expose(), client_name, build).await
    }

    /// Connect presenting an explicit token (tests use this to prove a wrong token is refused).
    pub async fn connect_with_token(
        data: &DataDir,
        token: &str,
        client_name: &str,
    ) -> Result<Client, ClientError> {
        Self::connect_inner(
            data,
            token,
            client_name,
            crate::own_build_identity().as_deref(),
        )
        .await
    }

    async fn connect_inner(
        data: &DataDir,
        token: &str,
        client_name: &str,
        build: Option<&str>,
    ) -> Result<Client, ClientError> {
        let endpoint = data.ipc_endpoint()?;
        let io = match connect_io(&endpoint).await {
            Ok(io) => io,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ) =>
            {
                return Err(ClientError::NotRunning);
            }
            Err(err) => return Err(ClientError::Io(err)),
        };
        let (reader, mut writer) = split(io);
        let mut reader = BufReader::new(reader);
        let hello = ClientMsg::Hello {
            token: token.to_owned(),
            protocol: PROTOCOL_VERSION,
            client: client_name.to_owned(),
            build: build.map(str::to_owned),
        };
        write_frame(&mut writer, &hello).await?;
        let mut buf = Vec::new();
        let first = tokio::time::timeout(
            WELCOME_TIMEOUT,
            read_frame(&mut reader, &mut buf, MAX_FRAME_BYTES),
        )
        .await
        .map_err(|_| ClientError::Timeout)??;
        match first {
            FrameRead::Frame => {}
            FrameRead::Eof => return Err(ClientError::Protocol("connection closed".into())),
            FrameRead::TooLarge => return Err(ClientError::Protocol("frame too large".into())),
        }
        let (pid, daemon_build, daemon_busy) = match serde_json::from_slice::<ServerMsg>(&buf) {
            Ok(ServerMsg::Welcome {
                daemon_pid,
                build,
                busy,
                ..
            }) => (daemon_pid, build, busy),
            Ok(ServerMsg::Bye { reason }) => return Err(ClientError::Rejected(reason)),
            Ok(other) => return Err(ClientError::Protocol(format!("unexpected {other:?}"))),
            Err(err) => return Err(ClientError::Protocol(err.to_string())),
        };

        let pending: Pending = Arc::default();
        let (events_tx, events) = mpsc::unbounded_channel();
        let (term_events_tx, term_events) = mpsc::unbounded_channel();
        let (browser_events_tx, browser_events) = mpsc::unbounded_channel();
        let (ui_calls_tx, ui_calls) = mpsc::unbounded_channel();
        let (closed_tx, closed) = watch::channel(false);
        let loop_pending = Arc::clone(&pending);
        let reader_task = tokio::spawn(async move {
            read_loop(
                reader,
                loop_pending,
                events_tx,
                term_events_tx,
                browser_events_tx,
                ui_calls_tx,
            )
            .await;
            closed_tx.send_replace(true);
        });
        Ok(Client {
            writer: Mutex::new(writer),
            pending,
            events,
            term_events,
            browser_events,
            ui_calls,
            next_id: AtomicU64::new(1),
            pid,
            build: daemon_build,
            busy: daemon_busy,
            reader: reader_task,
            closed,
        })
    }

    pub async fn closed(&self) {
        let mut closed = self.closed.clone();
        let _ = closed.wait_for(|gone| *gone).await;
    }

    /// Connect, starting the daemon (`<forge_exe> daemon --data-dir <data>`) first if needed,
    /// then retry until `wait` has passed.
    pub async fn connect_or_spawn(
        data: &DataDir,
        forge_exe: &Path,
        client_name: &str,
        wait: Duration,
    ) -> Result<Client, ClientError> {
        let build = crate::build_identity(forge_exe);
        Self::connect_or_spawn_with(data, client_name, wait, build.as_deref(), || {
            spawn_daemon_child(data, forge_exe)
        })
        .await
    }

    pub async fn connect_or_spawn_with<S: SpawnedDaemon>(
        data: &DataDir,
        client_name: &str,
        wait: Duration,
        build: Option<&str>,
        mut spawn: impl FnMut() -> Result<S, ClientError>,
    ) -> Result<Client, ClientError> {
        let deadline = Instant::now() + wait;
        match Self::connect_as(data, client_name, build).await {
            Err(ClientError::NotRunning) => {}
            Ok(client) => {
                if let Some(client) = keep_or_stop(client, build, data, deadline).await? {
                    return Ok(client);
                }
            }
            Err(err) => return Err(err),
        }
        let mut child = spawn()?;
        let mut last_spawn = Instant::now();
        loop {
            match Self::connect_as(data, client_name, build).await {
                Err(ClientError::NotRunning) if Instant::now() < deadline => {
                    // The child exits at once when another daemon still holds the instance
                    // lock (for example one that is draining after a stop); start a new one
                    // once that holder is gone.
                    if child.has_exited() && last_spawn.elapsed() >= RESPAWN_GAP {
                        child = spawn()?;
                        last_spawn = Instant::now();
                    }
                    tokio::time::sleep(SPAWN_POLL).await;
                }
                Err(ClientError::NotRunning) => return Err(ClientError::Timeout),
                other => return other,
            }
        }
    }

    pub fn daemon_pid(&self) -> u32 {
        self.pid
    }

    pub fn daemon_build(&self) -> Option<&str> {
        self.build.as_deref()
    }

    pub fn daemon_busy(&self) -> bool {
        self.busy
    }

    pub async fn ping(&self) -> Result<Duration, ClientError> {
        let start = Instant::now();
        match self.request(Request::Ping).await? {
            Reply::Pong => Ok(start.elapsed()),
            other => unexpected(other),
        }
    }

    pub async fn status(&self) -> Result<DaemonStatus, ClientError> {
        match self.request(Request::Status).await? {
            Reply::Status(status) => Ok(status),
            other => unexpected(other),
        }
    }

    pub async fn publish(&self, event: NewEvent) -> Result<EventSeq, ClientError> {
        match self.request(Request::Publish { event }).await? {
            Reply::Published { seq } => Ok(seq),
            other => unexpected(other),
        }
    }

    /// Subscribe: replay after `after`, then live. Events arrive through [`Client::next_event`].
    pub async fn subscribe(
        &self,
        after: Option<EventSeq>,
        topic: Option<Topic>,
    ) -> Result<SubId, ClientError> {
        match self.request(Request::Subscribe { after, topic }).await? {
            Reply::Subscribed { sub } => Ok(sub),
            other => unexpected(other),
        }
    }

    pub async fn unsubscribe(&self, sub: SubId) -> Result<(), ClientError> {
        match self.request(Request::Unsubscribe { sub }).await? {
            Reply::Unsubscribed => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn open_project(
        &self,
        root: impl Into<std::path::PathBuf>,
    ) -> Result<(Project, Option<String>), ClientError> {
        match self
            .request(Request::OpenProject { root: root.into() })
            .await?
        {
            Reply::Project { project, branch } => Ok((project, branch)),
            other => unexpected(other),
        }
    }

    /// Known projects whose folder still exists, most recently used first.
    pub async fn list_projects(&self) -> Result<Vec<forge_core::Project>, ClientError> {
        match self.request(Request::ListProjects).await? {
            Reply::Projects { projects } => Ok(projects),
            other => unexpected(other),
        }
    }

    /// What every project is doing: one row per project with running work, a waiting
    /// approval or plan answer, or a finished turn, plus the names of those projects.
    pub async fn project_activity(
        &self,
    ) -> Result<
        (
            Vec<forge_core::ipc_activity::ProjectActivity>,
            Vec<(ProjectId, String)>,
        ),
        ClientError,
    > {
        match self.request(Request::ProjectActivity).await? {
            Reply::ProjectActivity { rows, names } => Ok((rows, names)),
            other => unexpected(other),
        }
    }

    pub async fn list_sessions(&self, project: ProjectId) -> Result<Vec<SessionRow>, ClientError> {
        match self.request(Request::ListSessions { project }).await? {
            Reply::Sessions { sessions } => Ok(sessions),
            other => unexpected(other),
        }
    }

    pub async fn create_session(&self, project: ProjectId) -> Result<SessionRow, ClientError> {
        match self.request(Request::CreateSession { project }).await? {
            Reply::SessionCreated { session } => Ok(session),
            other => unexpected(other),
        }
    }

    pub async fn update_session(
        &self,
        session: SessionId,
        patch: SessionPatch,
    ) -> Result<SessionRow, ClientError> {
        match self
            .request(Request::UpdateSession { session, patch })
            .await?
        {
            Reply::SessionUpdated { session } => Ok(session),
            other => unexpected(other),
        }
    }

    pub async fn delete_session(&self, session: SessionId) -> Result<(), ClientError> {
        match self.request(Request::DeleteSession { session }).await? {
            Reply::SessionDeleted => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn engines(&self) -> Result<Vec<forge_core::ipc::EngineInfo>, ClientError> {
        self.engine_list().await.map(|(engines, _)| engines)
    }

    pub async fn engine_list(
        &self,
    ) -> Result<(Vec<forge_core::ipc::EngineInfo>, bool), ClientError> {
        match self.request(Request::Engines).await? {
            Reply::Engines {
                engines,
                model_updates,
            } => Ok((engines, model_updates)),
            other => unexpected(other),
        }
    }

    pub async fn set_model_updates(
        &self,
        on: bool,
    ) -> Result<(Vec<forge_core::ipc::EngineInfo>, bool), ClientError> {
        match self.request(Request::SetModelUpdates { on }).await? {
            Reply::Engines {
                engines,
                model_updates,
            } => Ok((engines, model_updates)),
            other => unexpected(other),
        }
    }

    pub async fn read_agent_options(
        &self,
        agent: forge_core::acp::AgentId,
        project: Option<forge_core::ProjectId>,
    ) -> Result<(Vec<forge_core::ipc::EngineInfo>, bool), ClientError> {
        self.engines_request(Request::ReadAgentOptions { agent, project })
            .await
    }

    pub async fn add_agent(
        &self,
        agent: forge_core::acp::UserAgent,
    ) -> Result<(Vec<forge_core::ipc::EngineInfo>, bool), ClientError> {
        self.engines_request(Request::AddAgent { agent }).await
    }

    pub async fn remove_agent(
        &self,
        agent: forge_core::acp::AgentId,
    ) -> Result<(Vec<forge_core::ipc::EngineInfo>, bool), ClientError> {
        self.engines_request(Request::RemoveAgent { agent }).await
    }

    async fn engines_request(
        &self,
        request: Request,
    ) -> Result<(Vec<forge_core::ipc::EngineInfo>, bool), ClientError> {
        match self.request(request).await? {
            Reply::Engines {
                engines,
                model_updates,
            } => Ok((engines, model_updates)),
            other => unexpected(other),
        }
    }

    pub async fn start_spoken_turn(&self, start: StartTurn) -> Result<TurnId, ClientError> {
        match self.request(Request::StartSpokenTurn(start)).await? {
            Reply::TurnStarted { turn } => Ok(turn),
            other => unexpected(other),
        }
    }

    pub async fn voice_pack(&self, call: VoicePackCall) -> Result<VoicePackView, ClientError> {
        match self.request(Request::VoicePack { call }).await? {
            Reply::VoicePack { view } => Ok(view),
            other => unexpected(other),
        }
    }

    pub async fn talking(&self, talk: TalkState) -> Result<(), ClientError> {
        match self.request(Request::Talking { talk }).await? {
            Reply::TalkNoted => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn start_turn(&self, start: StartTurn) -> Result<TurnId, ClientError> {
        match self.request(Request::StartTurn(start)).await? {
            Reply::TurnStarted { turn } => Ok(turn),
            other => unexpected(other),
        }
    }

    /// Interrupt a turn. Interrupting an already finished turn is a no-op.
    pub async fn interrupt_turn(&self, turn: TurnId) -> Result<(), ClientError> {
        match self.request(Request::InterruptTurn { turn }).await? {
            Reply::TurnInterrupted => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn rewind(&self, session: SessionId, checkpoint: u32) -> Result<(), ClientError> {
        match self
            .request(Request::Rewind {
                session,
                checkpoint,
            })
            .await?
        {
            Reply::Rewound => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn repo(
        &self,
        request: forge_core::ipc_repo::RepoRequest,
    ) -> Result<forge_core::ipc_repo::RepoReply, ClientError> {
        match self.request(Request::Repo(request)).await? {
            Reply::Repo(reply) => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn session(
        &self,
        call: forge_core::ipc_session::SessionCall,
    ) -> Result<forge_core::ipc_session::SessionReply, ClientError> {
        match self.request(Request::Session { call }).await? {
            Reply::Session { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn settings(
        &self,
        call: forge_core::ipc_settings::SettingsCall,
    ) -> Result<forge_core::ipc_settings::SettingsReply, ClientError> {
        match self.request(Request::Settings { call }).await? {
            Reply::Settings { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn editor(
        &self,
        call: forge_core::ipc_editor::EditorCall,
    ) -> Result<forge_core::ipc_editor::EditorReply, ClientError> {
        match self.request(Request::Editor { call }).await? {
            Reply::Editor { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn vault(&self, call: VaultCall) -> Result<VaultReply, ClientError> {
        match self.request(Request::Vault { call }).await? {
            Reply::Vault { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn mcp(&self, call: McpCall) -> Result<McpReply, ClientError> {
        match self.request(Request::Mcp { call }).await? {
            Reply::Mcp { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn plugins(
        &self,
        call: forge_core::ipc_plugins::PluginCall,
    ) -> Result<forge_core::ipc_plugins::PluginReply, ClientError> {
        match self.request(Request::Plugins { call }).await? {
            Reply::Plugins { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn themes(&self, call: ThemeCall) -> Result<ThemeReply, ClientError> {
        match self.request(Request::Themes { call }).await? {
            Reply::Themes { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn evidence(
        &self,
        call: forge_core::ipc_evidence::EvidenceCall,
    ) -> Result<forge_core::ipc_evidence::EvidenceReply, ClientError> {
        match self.request(Request::Evidence { call }).await? {
            Reply::Evidence { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn seo(
        &self,
        call: forge_core::ipc_seo::SeoCall,
    ) -> Result<forge_core::ipc_seo::SeoReply, ClientError> {
        match self.request(Request::Seo { call }).await? {
            Reply::Seo { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn workflow(
        &self,
        call: forge_core::ipc_workflow::WorkflowCall,
    ) -> Result<forge_core::ipc_workflow::WorkflowReply, ClientError> {
        match self.request(Request::Workflow { call }).await? {
            Reply::Workflow { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn remote(
        &self,
        call: forge_core::ipc_remote::RemoteCall,
    ) -> Result<forge_core::ipc_remote::RemoteReply, ClientError> {
        match self.request(Request::Remote { call }).await? {
            Reply::Remote { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn health(
        &self,
        call: forge_core::ipc_health::HealthCall,
    ) -> Result<forge_core::ipc_health::HealthReply, ClientError> {
        match self.request(Request::Health { call }).await? {
            Reply::Health { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn artifacts(
        &self,
        call: forge_core::ipc_artifacts::ArtifactCall,
    ) -> Result<forge_core::ipc_artifacts::ArtifactReply, ClientError> {
        match self.request(Request::Artifacts { call }).await? {
            Reply::Artifacts { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn library(&self, call: LibraryCall) -> Result<LibraryReply, ClientError> {
        match self.request(Request::Library { call }).await? {
            Reply::Library { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn pairs(&self, call: PairCall) -> Result<PairReply, ClientError> {
        match self.request(Request::Pairs { call }).await? {
            Reply::Pairs { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn planner(&self, call: PlannerCall) -> Result<PlannerReply, ClientError> {
        match self.request(Request::Planner { call }).await? {
            Reply::Planner { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn verify(&self, call: VerifyCall) -> Result<VerifyReply, ClientError> {
        match self.request(Request::Verify { call }).await? {
            Reply::Verify { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn grants(&self, call: GrantCall) -> Result<GrantReply, ClientError> {
        match self.request(Request::Grants { call }).await? {
            Reply::Grants { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn rules(&self, call: RuleCall) -> Result<RuleReply, ClientError> {
        match self.request(Request::Rules { call }).await? {
            Reply::Rules { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn info(&self, call: InfoCall) -> Result<InfoReply, ClientError> {
        match self.request(Request::Info { call }).await? {
            Reply::Info { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn pc(
        &self,
        call: forge_core::ipc_pc::PcCall,
    ) -> Result<forge_core::ipc_pc::PcReply, ClientError> {
        match self.request(Request::Pc { call }).await? {
            Reply::Pc { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn view(&self, call: ViewCall) -> Result<ViewReply, ClientError> {
        match self.request(Request::View { call }).await? {
            Reply::View { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn index(&self, call: IndexCall) -> Result<IndexResponse, ClientError> {
        self.index_with_cap(None, call).await
    }

    pub async fn index_with_cap(
        &self,
        cap: Option<McpCap>,
        call: IndexCall,
    ) -> Result<IndexResponse, ClientError> {
        match self.request(Request::Index { cap, call }).await? {
            Reply::Index { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    /// Forward one Hydra head-service call. A lead turn passes its capability; the
    /// authenticated UI passes a lead session instead.
    pub async fn heads(
        &self,
        cap: Option<McpCap>,
        lead: Option<SessionId>,
        call: HeadCall,
    ) -> Result<HeadReply, ClientError> {
        let timeout = match &call {
            HeadCall::Wait(wait) => {
                let budget = u64::from(wait.budget_s.unwrap_or(HEADS_DEFAULT_WAIT_S));
                REQUEST_TIMEOUT.max(Duration::from_secs(budget.saturating_add(10)))
            }
            _ => REQUEST_TIMEOUT,
        };
        match self
            .request_with_timeout(Request::Heads { cap, lead, call }, timeout)
            .await?
        {
            Reply::Heads { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    /// Run one browser request. Agent calls pass the turn capability; UI calls pass none.
    pub async fn browser(
        &self,
        cap: Option<McpCap>,
        request: BrowserRequest,
    ) -> Result<BrowserResponse, ClientError> {
        match self
            .request_with_timeout(Request::Browser { cap, request }, BROWSER_TIMEOUT)
            .await?
        {
            Reply::Browser { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn browser_view(
        &self,
        project: ProjectId,
    ) -> Result<forge_core::browser::BrowserView, ClientError> {
        let reply = self.browser(None, BrowserRequest::View { project }).await?;
        match reply.result {
            Ok(BrowserServiceReply::View { view }) => Ok(view),
            Ok(other) => unexpected(other),
            Err(err) => Err(ClientError::Protocol(err.to_string())),
        }
    }

    pub async fn act(
        &self,
        cap: Option<McpCap>,
        action: &str,
        input: serde_json::Value,
    ) -> Result<Result<ActOutcome, SurfaceError>, ClientError> {
        self.act_on(cap, None, action, input).await
    }

    pub async fn act_on(
        &self,
        cap: Option<McpCap>,
        person: Option<PersonTarget>,
        action: &str,
        input: serde_json::Value,
    ) -> Result<Result<ActOutcome, SurfaceError>, ClientError> {
        let action = action.to_owned();
        match self
            .request_with_timeout(
                Request::Act {
                    cap,
                    action,
                    input,
                    person,
                },
                ACT_TIMEOUT,
            )
            .await?
        {
            Reply::Act { result } => Ok(result),
            other => unexpected(other),
        }
    }

    pub async fn approval(
        &self,
        call: forge_core::surface::approval::ApprovalCall,
    ) -> Result<forge_core::surface::approval::ApprovalReply, ClientError> {
        match self.request(Request::Approval { call }).await? {
            Reply::Approval { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn brain(
        &self,
        call: forge_core::ipc_brain::BrainCall,
    ) -> Result<forge_core::ipc_brain::BrainReply, ClientError> {
        match self.request(Request::Brain { call }).await? {
            Reply::Brain { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn read(
        &self,
        cap: Option<McpCap>,
        resource: &str,
        params: serde_json::Value,
    ) -> Result<Result<ReadOutcome, SurfaceError>, ClientError> {
        self.read_on(cap, None, resource, params).await
    }

    pub async fn read_on(
        &self,
        cap: Option<McpCap>,
        person: Option<PersonTarget>,
        resource: &str,
        params: serde_json::Value,
    ) -> Result<Result<ReadOutcome, SurfaceError>, ClientError> {
        let resource = resource.to_owned();
        match self
            .request(Request::Read {
                cap,
                resource,
                params,
                person,
            })
            .await?
        {
            Reply::Read { result } => Ok(result),
            other => unexpected(other),
        }
    }

    pub async fn find(
        &self,
        cap: Option<McpCap>,
        query: Option<String>,
        feature: Option<String>,
    ) -> Result<Vec<forge_core::surface::DynamicLine>, ClientError> {
        match self
            .request(Request::Find {
                cap,
                query,
                feature,
            })
            .await?
        {
            Reply::Found { lines } => Ok(lines),
            other => unexpected(other),
        }
    }

    pub async fn wait(
        &self,
        cap: Option<McpCap>,
        topics: Vec<String>,
        session: Option<SessionId>,
        budget_s: u32,
    ) -> Result<Result<WaitOutcome, SurfaceError>, ClientError> {
        self.wait_after(cap, topics, session, budget_s, None).await
    }

    pub async fn wait_after(
        &self,
        cap: Option<McpCap>,
        topics: Vec<String>,
        session: Option<SessionId>,
        budget_s: u32,
        after: Option<u64>,
    ) -> Result<Result<WaitOutcome, SurfaceError>, ClientError> {
        let req = Request::Wait {
            cap,
            topics,
            session,
            budget_s,
            after,
        };
        match self
            .request_with_timeout(req, wait_timeout(budget_s))
            .await?
        {
            Reply::Waited { result } => Ok(result),
            other => unexpected(other),
        }
    }

    pub async fn ui(
        &self,
        cap: Option<McpCap>,
        request: UiRequest,
    ) -> Result<Result<UiReply, UiError>, ClientError> {
        match self
            .request_with_timeout(Request::Ui { cap, request }, UI_REQUEST_TIMEOUT)
            .await?
        {
            Reply::Ui { result } => Ok(result),
            other => unexpected(other),
        }
    }

    pub async fn engine_permission(
        &self,
        cap: McpCap,
        ask: forge_core::surface::engine_permission::PermissionAsk,
    ) -> Result<forge_core::surface::engine_permission::PermissionVerdict, ClientError> {
        match self
            .request_with_timeout(Request::EnginePermission { cap, ask }, PERMISSION_TIMEOUT)
            .await?
        {
            Reply::EnginePermission { verdict } => Ok(verdict),
            other => unexpected(other),
        }
    }

    pub async fn ui_host(&self) -> Result<SubId, ClientError> {
        match self.request(Request::UiHost).await? {
            Reply::UiHosting { sub } => Ok(sub),
            other => unexpected(other),
        }
    }

    pub async fn ui_answer(
        &self,
        call: u64,
        result: Result<UiReply, UiError>,
    ) -> Result<(), ClientError> {
        match self.request(Request::UiAnswer { call, result }).await? {
            Reply::UiAnswered => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn next_ui_call(&mut self) -> Result<(SubId, u64, UiCall), ClientError> {
        self.ui_calls
            .recv()
            .await
            .ok_or_else(|| ClientError::Protocol("connection closed".into()))
    }

    pub async fn next_browser_event(&mut self) -> Result<(SubId, TabId, BrowserPush), ClientError> {
        self.browser_events
            .recv()
            .await
            .ok_or_else(|| ClientError::Protocol("connection closed".into()))
    }

    async fn term_request(&self, request: TermRequest) -> Result<TermReply, ClientError> {
        match self.request(Request::Term { request }).await? {
            Reply::Term { reply } => Ok(reply),
            other => unexpected(other),
        }
    }

    pub async fn term_open(&self, spec: TermSpec) -> Result<TermInfo, ClientError> {
        match self.term_request(TermRequest::Open { spec }).await? {
            TermReply::Opened { terminal } => Ok(terminal),
            other => unexpected(other),
        }
    }

    pub async fn term_close(&self, terminal: TermId) -> Result<(), ClientError> {
        match self.term_request(TermRequest::Close { terminal }).await? {
            TermReply::Closed => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn term_list(&self, project: ProjectId) -> Result<Vec<TermInfo>, ClientError> {
        match self.term_request(TermRequest::List { project }).await? {
            TermReply::Listed { terminals } => Ok(terminals),
            other => unexpected(other),
        }
    }

    pub async fn term_input(&self, terminal: TermId, data: Vec<u8>) -> Result<(), ClientError> {
        let data = forge_core::ipc_term::TermBytes::new(data);
        match self
            .term_request(TermRequest::Input { terminal, data })
            .await?
        {
            TermReply::Written => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn term_resize(&self, terminal: TermId, size: TermSize) -> Result<(), ClientError> {
        match self
            .term_request(TermRequest::Resize { terminal, size })
            .await?
        {
            TermReply::Resized => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn term_snapshot(&self, terminal: TermId) -> Result<(u64, Vec<u8>), ClientError> {
        match self
            .term_request(TermRequest::Snapshot { terminal })
            .await?
        {
            TermReply::Snapshot { next_seq, data, .. } => Ok((next_seq, data.into_vec())),
            other => unexpected(other),
        }
    }

    /// Subscribe to terminal output. The reply snapshot is atomic; live messages arrive through
    /// [`Client::next_term_event`].
    pub async fn term_subscribe(
        &self,
        terminal: TermId,
    ) -> Result<(SubId, u64, Vec<u8>), ClientError> {
        match self
            .term_request(TermRequest::Subscribe { terminal })
            .await?
        {
            TermReply::Subscribed {
                sub,
                next_seq,
                data,
                ..
            } => Ok((sub, next_seq, data.into_vec())),
            other => unexpected(other),
        }
    }

    pub async fn term_state(&self, terminal: TermId) -> Result<TermInfo, ClientError> {
        match self.term_request(TermRequest::State { terminal }).await? {
            TermReply::State { terminal } => Ok(terminal),
            other => unexpected(other),
        }
    }

    pub async fn next_term_event(&mut self) -> Result<(SubId, TermStream), ClientError> {
        self.term_events
            .recv()
            .await
            .ok_or_else(|| ClientError::Protocol("connection closed".into()))
    }

    pub async fn next_event(&mut self) -> Result<(SubId, Event), ClientError> {
        self.events
            .recv()
            .await
            .ok_or_else(|| ClientError::Protocol("connection closed".into()))
    }

    pub async fn shutdown(self) -> Result<(), ClientError> {
        match self.request(Request::Shutdown).await? {
            Reply::ShuttingDown => Ok(()),
            other => unexpected(other),
        }
    }

    async fn request(&self, req: Request) -> Result<Reply, ClientError> {
        self.request_with_timeout(req, REQUEST_TIMEOUT).await
    }

    async fn request_with_timeout(
        &self,
        req: Request,
        timeout: Duration,
    ) -> Result<Reply, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let sent = {
            let mut writer = self.writer.lock().await;
            write_frame(&mut *writer, &ClientMsg::Request { id, req }).await
        };
        if let Err(err) = sent {
            self.pending.lock().await.remove(&id);
            return Err(ClientError::Io(err));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(reply))) => Ok(reply),
            Ok(Ok(Err(err))) => Err(ClientError::Rejected(err)),
            Ok(Err(_)) => Err(ClientError::Protocol("connection closed".into())),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(ClientError::Timeout)
            }
        }
    }
}

pub fn wait_timeout(budget_s: u32) -> Duration {
    REQUEST_TIMEOUT.max(crate::surface_wire::wait_budget(budget_s) + Duration::from_secs(10))
}

fn unexpected<T, R: std::fmt::Debug>(reply: R) -> Result<T, ClientError> {
    Err(ClientError::Protocol(format!("unexpected reply {reply:?}")))
}

async fn read_loop(
    mut reader: BufReader<ReadHalf<BoxIo>>,
    pending: Pending,
    events: mpsc::UnboundedSender<(SubId, Event)>,
    term_events: mpsc::UnboundedSender<(SubId, TermStream)>,
    browser_events: mpsc::UnboundedSender<(SubId, TabId, BrowserPush)>,
    ui_calls: mpsc::UnboundedSender<(SubId, u64, UiCall)>,
) {
    let mut buf = Vec::new();
    loop {
        match read_frame(&mut reader, &mut buf, MAX_FRAME_BYTES).await {
            Ok(FrameRead::Frame) => {}
            _ => break,
        }
        match serde_json::from_slice::<ServerMsg>(&buf) {
            Ok(ServerMsg::Response { id, result }) => {
                if let Some(waiter) = pending.lock().await.remove(&id) {
                    let _ = waiter.send(result);
                }
            }
            Ok(ServerMsg::Event { sub, event }) => {
                if events.send((sub, event)).is_err() {
                    break;
                }
            }
            Ok(ServerMsg::Bye { .. }) | Err(_) => break,
            Ok(ServerMsg::TermData {
                sub,
                terminal,
                seq,
                data,
            }) => {
                if term_events
                    .send((
                        sub,
                        TermStream::Data {
                            terminal,
                            seq,
                            data: data.into_vec(),
                        },
                    ))
                    .is_err()
                {
                    break;
                }
            }
            Ok(ServerMsg::TermDropped { sub, terminal }) => {
                if term_events
                    .send((sub, TermStream::Dropped { terminal }))
                    .is_err()
                {
                    break;
                }
            }
            Ok(ServerMsg::Browser { sub, tab, push }) => {
                if browser_events.send((sub, tab, push)).is_err() {
                    break;
                }
            }
            Ok(ServerMsg::UiCall { sub, call, request }) => {
                if ui_calls.send((sub, call, request)).is_err() {
                    break;
                }
            }
            Ok(ServerMsg::Welcome { .. }) => {}
        }
    }
    // Dropping the senders wakes every waiting request with "connection closed".
    pending.lock().await.clear();
}

/// Start `<forge_exe> daemon --data-dir <data>` detached from the caller, without a window.
/// Returns the new process id. The daemon outlives this process.
pub fn spawn_daemon(data: &DataDir, forge_exe: &Path) -> Result<u32, ClientError> {
    Ok(spawn_daemon_child(data, forge_exe)?.id())
}

pub trait SpawnedDaemon {
    fn has_exited(&mut self) -> bool;
}

impl SpawnedDaemon for std::process::Child {
    fn has_exited(&mut self) -> bool {
        matches!(self.try_wait(), Ok(Some(_)))
    }
}

async fn keep_or_stop(
    client: Client,
    own: Option<&str>,
    data: &DataDir,
    deadline: Instant,
) -> Result<Option<Client>, ClientError> {
    let (Some(own), Some(theirs)) = (own, client.daemon_build()) else {
        return Ok(Some(client));
    };
    if own == theirs {
        return Ok(Some(client));
    }
    if client.daemon_busy() {
        tracing::warn!(
            daemon_build = theirs,
            window_build = own,
            "the daemon runs another build but is busy; staying attached"
        );
        return Ok(Some(client));
    }
    tracing::info!(
        daemon_build = theirs,
        window_build = own,
        "the daemon runs another build; replacing it"
    );
    if let Err(err) = client.shutdown().await {
        tracing::debug!("shutdown request: {err}");
    }
    let endpoint = data.ipc_endpoint()?;
    while Instant::now() < deadline {
        match connect_io(&endpoint).await {
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ) =>
            {
                break;
            }
            _ => tokio::time::sleep(SPAWN_POLL).await,
        }
    }
    Ok(None)
}

fn spawn_daemon_child(
    data: &DataDir,
    forge_exe: &Path,
) -> Result<std::process::Child, ClientError> {
    let tmp = data.tmp_dir()?;
    let mut cmd = std::process::Command::new(forge_exe);
    cmd.arg("daemon")
        .arg("--data-dir")
        .arg(data.root())
        .current_dir(data.root())
        .env("TEMP", &tmp)
        .env("TMP", &tmp)
        .env("TMPDIR", &tmp);
    Ok(forge_paths::os::spawn_background(&mut cmd)?)
}
