//! Wire types for the UI <-> daemon connection. Frames are NDJSON, one message per line.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::acp::{AcpAgentInfo, AgentId, UserAgent};
use crate::agent::{
    EffortLevel, ModelChoice, ModelId, SessionPatch, SessionRow, StartTurn, TurnId,
};
use crate::browser::{BrowserPush, TabId};
use crate::engine::{Capabilities, EngineKind};
use crate::hydra::{HeadCall, HeadReply, McpCap};
use crate::index::IndexCall;
use crate::ipc_activity::ProjectActivity;
use crate::ipc_artifacts::{ArtifactCall, ArtifactReply};
use crate::ipc_brain::{BrainCall, BrainReply};
use crate::ipc_browser::{BrowserRequest, BrowserResponse};
use crate::ipc_editor::{EditorCall, EditorReply};
use crate::ipc_evidence::{EvidenceCall, EvidenceReply};
use crate::ipc_health::{HealthCall, HealthReply};
use crate::ipc_index::IndexResponse;
use crate::ipc_m8::{
    GrantCall, GrantReply, InfoCall, InfoReply, LibraryCall, LibraryReply, McpCall, McpReply,
    PairCall, PairReply, PlannerCall, PlannerReply, RuleCall, RuleReply, ThemeCall, ThemeReply,
    VaultCall, VaultReply, VerifyCall, VerifyReply,
};
use crate::ipc_pc::{PcCall, PcReply};
use crate::ipc_plugins::{PluginCall, PluginReply};
use crate::ipc_remote::{RemoteCall, RemoteReply};
use crate::ipc_repo::{RepoReply, RepoRequest};
use crate::ipc_seo::{SeoCall, SeoReply};
use crate::ipc_session::{SessionCall, SessionReply};
use crate::ipc_settings::{SettingsCall, SettingsReply};
use crate::ipc_term::{TermBytes, TermId, TermReply, TermRequest};
use crate::ipc_view::{ViewCall, ViewReply};
use crate::ipc_workflow::{WorkflowCall, WorkflowReply};
use crate::surface::approval::{ApprovalCall, ApprovalReply};
use crate::surface::{ActOutcome, DynamicLine, ReadOutcome, SurfaceError, WaitOutcome};
use crate::ui_drive::{UiCall, UiError, UiReply, UiRequest};
use crate::voice_pack::{TalkState, VoicePackCall, VoicePackView, VoiceStatus};
use crate::{Event, EventSeq, NewEvent, Project, ProjectId, SessionId, Topic, UnixMs};

/// Version of this protocol; the daemon rejects a different one.
pub const PROTOCOL_VERSION: u32 = 46;
/// Longest allowed frame (one line), in bytes.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// How long a new connection has to send `Hello`.
pub const HELLO_TIMEOUT_MS: u64 = 2_000;

/// Client-chosen id that pairs a response with its request.
pub type RequestId = u64;
/// Daemon-chosen id of one subscription.
pub type SubId = u64;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineInfo {
    pub kind: EngineKind,
    pub command: String,
    pub installed: bool,
    pub version: Option<String>,
    pub capabilities: Capabilities,
    pub model_choices: Vec<ModelChoice>,
    /// The engine's current models with names and efforts, newest first. Empty when
    /// no source knows them; the picker then falls back to `model_choices`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_source: Option<ModelSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentInfo>,
}

impl EngineInfo {
    pub fn is(&self, kind: EngineKind, agent: Option<&AgentId>) -> bool {
        self.kind == kind && self.acp.as_ref().map(|acp| &acp.agent) == agent
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// The id the CLI takes, for example `claude-opus-5-5`.
    pub id: ModelId,
    /// Full display name, for example "Claude Opus 5.5".
    pub name: String,
    /// Effort levels this model accepts, lowest first. Empty: the model has no effort.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<EffortLevel>,
    /// Release date `YYYY-MM-DD`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
}

/// Where an engine's model list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// The engine's own list (Codex cache, `opencode models`).
    Engine,
    /// The models.dev catalogue, fetched at the given time.
    Catalogue { fetched_at_ms: UnixMs },
    /// Forge's built-in list.
    BuiltIn,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
    /// First frame of every connection.
    Hello {
        /// The secret from `<data>/ipc/token`.
        token: String,
        protocol: u32,
        client: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build: Option<String>,
    },
    /// A request; answered by one `ServerMsg::Response`.
    Request { id: RequestId, req: Request },
}

// Hand-written so the Hello token never reaches a log through `{:?}`.
impl std::fmt::Debug for ClientMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientMsg::Hello {
                protocol,
                client,
                build,
                ..
            } => f
                .debug_struct("Hello")
                .field("token", &"<redacted>")
                .field("protocol", protocol)
                .field("client", client)
                .field("build", build)
                .finish(),
            ClientMsg::Request { id, req } => f
                .debug_struct("Request")
                .field("id", id)
                .field("req", req)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status,
    Publish {
        event: NewEvent,
    },
    /// Replay events after `after`, then stream live ones.
    Subscribe {
        /// Last seq the client has seen; `None` replays everything.
        after: Option<EventSeq>,
        /// Only this topic; `None` means all.
        topic: Option<Topic>,
    },
    Unsubscribe {
        sub: SubId,
    },
    OpenProject {
        root: PathBuf,
    },
    /// Known projects whose folder still exists, most recently used first.
    ListProjects,
    /// What every project is doing: running turns, waiting approvals, the newest end.
    ProjectActivity,
    /// Ask the Forge window to show this project (it folds a `ui.project.switch` event).
    SwitchProject {
        project: ProjectId,
    },
    ListSessions {
        project: ProjectId,
    },
    CreateSession {
        project: ProjectId,
    },
    UpdateSession {
        session: SessionId,
        patch: SessionPatch,
    },
    DeleteSession {
        session: SessionId,
    },
    Engines,
    /// Turn the "Update model lists" switch on or off. Turning it on fetches the
    /// catalogue now when it is due; the reply is the refreshed `Engines`.
    SetModelUpdates {
        on: bool,
    },
    ReadAgentOptions {
        agent: AgentId,
        project: Option<ProjectId>,
    },
    AddAgent {
        agent: UserAgent,
    },
    RemoveAgent {
        agent: AgentId,
    },
    StartTurn(StartTurn),
    StartSpokenTurn(StartTurn),
    VoicePack {
        call: VoicePackCall,
    },
    VoiceState,
    Talking {
        talk: TalkState,
    },
    /// Interrupt a running turn. Interrupt is idempotent.
    InterruptTurn {
        turn: TurnId,
    },
    Rewind {
        session: SessionId,
        checkpoint: u32,
    },
    Repo(RepoRequest),
    /// One code-index operation. MCP explore calls carry their turn capability;
    /// user-actor CLI and UI calls pass none.
    Index {
        cap: Option<McpCap>,
        call: IndexCall,
    },
    Shutdown,
    /// One Hydra head-service call. `cap` identifies a lead turn through the MCP
    /// server; without a cap the UI acts as the user and `lead` is required.
    Heads {
        /// Turn-scoped lead capability. Mutually exclusive with `lead`.
        cap: Option<McpCap>,
        lead: Option<SessionId>,
        call: HeadCall,
    },
    Term {
        request: TermRequest,
    },
    /// One browser request. `cap` identifies an agent turn through the MCP server;
    /// without a cap the UI acts as the user.
    Browser {
        cap: Option<McpCap>,
        request: BrowserRequest,
    },
    Act {
        cap: Option<McpCap>,
        action: String,
        input: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person: Option<PersonTarget>,
    },
    Read {
        cap: Option<McpCap>,
        resource: String,
        params: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person: Option<PersonTarget>,
    },
    Wait {
        cap: Option<McpCap>,
        topics: Vec<String>,
        session: Option<SessionId>,
        budget_s: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
    },
    Ui {
        cap: Option<McpCap>,
        request: UiRequest,
    },
    UiHost,
    UiAnswer {
        call: u64,
        result: Result<UiReply, UiError>,
    },
    EnginePermission {
        cap: McpCap,
        ask: crate::surface::engine_permission::PermissionAsk,
    },
    Session {
        call: SessionCall,
    },
    Settings {
        call: SettingsCall,
    },
    Editor {
        call: EditorCall,
    },
    Approval {
        call: ApprovalCall,
    },
    Vault {
        call: VaultCall,
    },
    Mcp {
        call: McpCall,
    },
    Themes {
        call: ThemeCall,
    },
    Library {
        call: LibraryCall,
    },
    Pairs {
        call: PairCall,
    },
    Planner {
        call: PlannerCall,
    },
    Verify {
        call: VerifyCall,
    },
    Grants {
        call: GrantCall,
    },
    Rules {
        call: RuleCall,
    },
    Info {
        call: InfoCall,
    },
    Plugins {
        call: PluginCall,
    },
    Artifacts {
        call: ArtifactCall,
    },
    Evidence {
        call: EvidenceCall,
    },
    Seo {
        call: SeoCall,
    },
    Workflow {
        call: WorkflowCall,
    },
    Remote {
        call: RemoteCall,
    },
    Health {
        call: HealthCall,
    },
    Brain {
        call: BrainCall,
    },
    View {
        call: ViewCall,
    },
    Pc {
        call: PcCall,
    },
    Find {
        cap: Option<McpCap>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feature: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        protocol: u32,
        daemon_pid: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build: Option<String>,
        #[serde(default)]
        busy: bool,
    },
    Response {
        id: RequestId,
        result: Result<Reply, IpcError>,
    },
    Event {
        sub: SubId,
        event: Event,
    },
    /// A live terminal output chunk. `seq` is the absolute sequence of the first byte.
    TermData {
        sub: SubId,
        terminal: TermId,
        seq: u64,
        data: TermBytes,
    },
    /// A terminal subscription fell behind and was dropped; subscribe again for a fresh snapshot.
    TermDropped {
        sub: SubId,
        terminal: TermId,
    },
    /// An ephemeral browser push. Frames, console lines and network rows never enter the
    /// durable hub; durable browser facts are ordinary hub events instead.
    Browser {
        sub: SubId,
        tab: TabId,
        push: BrowserPush,
    },
    UiCall {
        sub: SubId,
        call: u64,
        request: UiCall,
    },
    Bye {
        reason: IpcError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum Reply {
    Pong,
    Status(DaemonStatus),
    Published {
        seq: EventSeq,
    },
    Subscribed {
        sub: SubId,
    },
    Unsubscribed,
    Project {
        project: Project,
        /// Current git branch, when the root is a git repository.
        branch: Option<String>,
    },
    Projects {
        /// Most recently used first.
        projects: Vec<Project>,
    },
    ProjectActivity {
        /// Every project with something to show, once each.
        rows: Vec<ProjectActivity>,
        /// Names of the projects in `rows`, for readable lines.
        names: Vec<(ProjectId, String)>,
    },
    ProjectSwitchAsked {
        event: EventSeq,
    },
    Sessions {
        /// Session rows, oldest first.
        sessions: Vec<SessionRow>,
    },
    SessionCreated {
        session: SessionRow,
    },
    SessionUpdated {
        session: SessionRow,
    },
    SessionDeleted,
    /// Answer to `Engines` and `SetModelUpdates`.
    Engines {
        engines: Vec<EngineInfo>,
        #[serde(default = "switch_on")]
        model_updates: bool,
    },
    TurnStarted {
        turn: TurnId,
    },
    TurnInterrupted,
    Rewound,
    Repo(RepoReply),
    Index {
        reply: IndexResponse,
    },
    ShuttingDown,
    Heads {
        /// The head-service reply. It is nested under a field because both enums use the
        /// same internal `r` tag; tuple embedding would write two colliding tags.
        reply: HeadReply,
    },
    Term {
        reply: TermReply,
    },
    Browser {
        reply: BrowserResponse,
    },
    Act {
        result: Result<ActOutcome, SurfaceError>,
    },
    Read {
        result: Result<ReadOutcome, SurfaceError>,
    },
    Waited {
        result: Result<WaitOutcome, SurfaceError>,
    },
    Ui {
        result: Result<UiReply, UiError>,
    },
    UiHosting {
        sub: SubId,
    },
    UiAnswered,
    EnginePermission {
        verdict: crate::surface::engine_permission::PermissionVerdict,
    },
    Session {
        reply: SessionReply,
    },
    Settings {
        reply: SettingsReply,
    },
    Editor {
        reply: EditorReply,
    },
    Approval {
        reply: ApprovalReply,
    },
    Vault {
        reply: VaultReply,
    },
    Mcp {
        reply: McpReply,
    },
    Themes {
        reply: ThemeReply,
    },
    Library {
        reply: LibraryReply,
    },
    Pairs {
        reply: PairReply,
    },
    Planner {
        reply: PlannerReply,
    },
    Verify {
        reply: VerifyReply,
    },
    Grants {
        reply: GrantReply,
    },
    Rules {
        reply: RuleReply,
    },
    Info {
        reply: InfoReply,
    },
    Plugins {
        reply: PluginReply,
    },
    Artifacts {
        reply: ArtifactReply,
    },
    Evidence {
        reply: EvidenceReply,
    },
    Seo {
        reply: SeoReply,
    },
    Workflow {
        reply: WorkflowReply,
    },
    Remote {
        reply: RemoteReply,
    },
    Health {
        reply: HealthReply,
    },
    Brain {
        reply: BrainReply,
    },
    View {
        reply: ViewReply,
    },
    Pc {
        reply: PcReply,
    },
    VoicePack {
        view: VoicePackView,
    },
    VoiceState {
        voice: VoiceStatus,
    },
    TalkNoted,
    Found {
        lines: Vec<DynamicLine>,
    },
}

fn switch_on() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub started_at_ms: UnixMs,
    pub data_dir: PathBuf,
    pub schema_version: u32,
    pub clients: u32,
    pub last_seq: Option<EventSeq>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct IpcError {
    pub code: IpcErrorCode,
    /// Human-readable detail; never contains the token.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcErrorCode {
    BadToken,
    BadProtocol,
    HelloRequired,
    FrameTooLarge,
    BadRequest,
    Store,
    SessionBusy,
    NoSuchSession,
    NoEngine,
    BadInput,
    /// The head service refused the call before changing anything.
    HeadRefused,
    /// The head does not exist or is not visible to the actor.
    NoSuchHead,
    /// Pair lookup or role binding failed.
    PairError,
    Internal,
}
