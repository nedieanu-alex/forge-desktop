//! The UI-side agent bridge. Commands return at once; their results arrive through
//! [`AgentPort::drain_events`] so the UI thread never waits on IPC.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use forge_core::acp::{AcpAgentInfo, AgentId, AgentOrigin, AgentState, UserAgent};
use forge_core::agent::{
    SessionPatch, SessionRow, SessionSettings, SessionStatus, StartTurn, TurnId,
};
use forge_core::hydra::{HeadCall, HeadReply};
use forge_core::index::{IndexCall, IndexView};
use forge_core::ipc::EngineInfo;
use forge_core::ipc_brain::{BrainCall, BrainPage, BrainReply, LessonView};
use forge_core::ipc_evidence::{
    EvidenceCall, EvidenceRefusal, EvidenceReply, InvestigationId, InvestigationRow,
    InvestigationView, ReadinessView,
};
use forge_core::ipc_health::{CrashSummary, HealthCall, HealthReply};
use forge_core::ipc_index::IndexResponse;
use forge_core::ipc_m8::{
    CallRefusal, LibraryCall, LibraryReply, ThemeCall, ThemeReply, VaultCall, VaultName, VaultReply,
};
use forge_core::ipc_pc::{PcCall, PcLease, PcReply, PcStatus};
use forge_core::ipc_plugins::{
    GrantState, PluginCall, PluginId, PluginReply, PluginRow, SignerRow,
};
use forge_core::ipc_remote::{
    DeviceId, PairingLinkText, PairingView, RemoteCall, RemoteMode, RemoteRefusal, RemoteReply,
    RemoteSettings, RemoteStatus,
};
use forge_core::ipc_repo::{
    BranchList, ChangeOutcome, FileDiff, RepoBlobRef, RepoError, RepoOutcome, RepoReply,
    RepoRequest, RepoStatus,
};
use forge_core::ipc_seo::{SeoCall, SeoRefusal, SeoReply, SiteId, SiteRow, SiteView};
use forge_core::ipc_session::{
    ASSISTANT_TITLE, AssistantView, HandoffSpec, SessionCall, SessionLink, SessionReply,
};
use forge_core::ipc_term::{TermId, TermInfo, TermSize, TermSpec};
use forge_core::ipc_workflow::{
    WorkflowCall, WorkflowRefusal, WorkflowReply, WorkflowRow, WorkflowView,
};
use forge_core::surface::ReadOutcome;
use forge_core::surface::approval::{
    ApprovalCall, ApprovalRefusal, ApprovalReply, ApprovalView, decided,
};
use forge_core::views_m8::VaultRow;
use forge_core::voice_pack::{TalkState, VoicePackCall, VoicePackView};
use forge_core::{Event, Project, ProjectId, Session, SessionId, now_ms};

use crate::settings::plugins::pending_keys;

/// Most port events one frame may drain. The cap keeps a replay or a noisy turn from
/// monopolising the UI even when every individual event is cheap.
pub const DRAIN_MAX_EVENTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PortCommandId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortOperation {
    OpenProject,
    ListProjects,
    ListSessions,
    CreateSession,
    StartTurn,
    InterruptTurn,
    Rewind,
    Goal,
    Question,
    Handoff,
    Engines,
    ReadAgentOptions,
    AddAgent,
    RemoveAgent,
    UpdateSession,
    DeleteSession,
    LoadTranscript,
    LoadLastProject,
    LoadProjectLayout,
    SaveProjectLayout,
    LoadWorkspace,
    SaveWorkspace,
    ListWorkspaces,
    CheckRoots,
    ProjectActivity,
    LoadProjectSeen,
    SaveProjectSeen,
    LoadUiState,
    SaveUiState,
    TermOpen,
    TermClose,
    TermList,
    TermInput,
    TermResize,
    TermSubscribe,
    TermSnapshot,
    Heads,
    Repo,
    Index,
    View,
    SessionLinks,
    Assistant,
    AssistantCall,
    Act,
    Approval,
    Read,
    Vault,
    Themes,
    Library,
    Plugins,
    Evidence,
    Seo,
    Workflow,
    Remote,
    Health,
    Pc,
    VoicePack,
    Brain,
}

impl PortOperation {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            PortOperation::TermOpen
                | PortOperation::TermClose
                | PortOperation::TermList
                | PortOperation::TermInput
                | PortOperation::TermResize
                | PortOperation::TermSubscribe
                | PortOperation::TermSnapshot
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortOutcome {
    ProjectOpened {
        project: Project,
        branch: Option<String>,
    },
    ProjectsListed {
        projects: Vec<Project>,
    },
    SessionsListed {
        project: ProjectId,
        sessions: Vec<SessionRow>,
    },
    SessionCreated {
        session: SessionRow,
    },
    TurnStarted {
        turn: TurnId,
    },
    TurnInterrupted {
        turn: TurnId,
    },
    HandedOff {
        to: SessionId,
    },
    GoalDone {
        session: SessionId,
        goal: Option<forge_core::goal::Goal>,
    },
    QuestionDone {
        session: SessionId,
        question: Option<forge_core::question::Question>,
    },
    Rewound {
        session: SessionId,
        checkpoint: u32,
    },
    Engines {
        engines: Vec<EngineInfo>,
        model_updates: bool,
    },
    SessionUpdated {
        session: SessionRow,
    },
    TranscriptLoaded {
        session: SessionId,
        events: Vec<Event>,
    },
    LastProjectLoaded {
        root: Option<PathBuf>,
    },
    ProjectLayoutLoaded {
        root: PathBuf,
        json: Option<String>,
    },
    /// One project's parked workspace: its JSON and the text of each unsaved buffer, numbered
    /// by tab index. `json` is `None` when nothing was saved for the project.
    WorkspaceLoaded {
        project: ProjectId,
        json: Option<String>,
        unsaved: Vec<(u32, String)>,
    },
    WorkspacesListed {
        workspaces: Vec<crate::workspace::ListedWorkspace>,
    },
    RootsChecked {
        missing: Vec<ProjectId>,
    },
    /// One row per project with work or a finished turn, and the names of those projects.
    ProjectActivity {
        rows: Vec<forge_core::ipc_activity::ProjectActivity>,
        names: Vec<(ProjectId, String)>,
    },
    ProjectSeenLoaded {
        json: Option<String>,
    },
    UiStateLoaded {
        json: Option<String>,
    },
    SessionDeleted {
        session: SessionId,
    },
    TerminalOpened {
        terminal: TermInfo,
    },
    TerminalClosed {
        terminal: TermId,
    },
    TerminalsListed {
        project: ProjectId,
        terminals: Vec<TermInfo>,
    },
    TerminalWritten {
        terminal: TermId,
    },
    TerminalResized {
        terminal: TermId,
    },
    TerminalSnapshot {
        terminal: TermId,
        next_seq: u64,
        data: Vec<u8>,
    },
    TerminalSubscribed {
        terminal: TermId,
        next_seq: u64,
        data: Vec<u8>,
    },
    Heads {
        lead: SessionId,
        reply: HeadReply,
    },
    /// A source-control repository reply. `request` is echoed so one operation variant can
    /// correlate status, diff, mutation, branch and blob replies without fragile ordering.
    Repo {
        request: RepoRequest,
        reply: RepoReply,
    },
    /// A code-index reply. `call` is echoed so install, plan and status replies correlate
    /// without fragile ordering.
    Index {
        call: IndexCall,
        reply: IndexResponse,
    },
    View {
        call: Box<forge_core::ipc_view::ViewCall>,
        reply: Box<forge_core::ipc_view::ViewReply>,
    },
    SessionLinks {
        session: SessionId,
        links: Vec<SessionLink>,
    },
    Assistant {
        project: ProjectId,
        view: AssistantView,
    },
    AssistantReply {
        reply: Box<SessionReply>,
    },
    VoicePack {
        view: VoicePackView,
    },
    Acted {
        action: String,
        outcome: forge_core::surface::ActOutcome,
    },
    Approval {
        call: ApprovalCall,
        reply: ApprovalReply,
    },
    Read {
        resource: String,
        outcome: ReadOutcome,
    },
    Vault {
        reply: VaultReply,
    },
    Themes {
        reply: ThemeReply,
    },
    Library {
        reply: Box<LibraryReply>,
    },
    Plugins {
        call: PluginCall,
        reply: PluginReply,
    },
    Evidence {
        call: EvidenceCall,
        reply: EvidenceReply,
    },
    Brain {
        call: BrainCall,
        reply: BrainReply,
    },
    Seo {
        call: SeoCall,
        reply: SeoReply,
    },
    Workflow {
        call: Box<WorkflowCall>,
        reply: Box<WorkflowReply>,
    },
    Remote {
        call: RemoteCall,
        reply: Box<RemoteReply>,
    },
    Health {
        call: HealthCall,
        reply: Box<HealthReply>,
    },
    Pc {
        call: PcCall,
        reply: Box<PcReply>,
    },
}

pub fn remote_op_name(call: &RemoteCall) -> &'static str {
    match call {
        RemoteCall::Status => "status",
        RemoteCall::Settings => "settings",
        RemoteCall::SetMode { .. } => "set_mode",
        RemoteCall::SetAbilities { .. } => "set_abilities",
        RemoteCall::Pair => "pair",
        RemoteCall::Revoke { .. } => "revoke",
        RemoteCall::Confirm { .. } => "confirm",
    }
}

pub fn workflow_op_name(call: &WorkflowCall) -> &'static str {
    match call {
        WorkflowCall::List { .. } => "list",
        WorkflowCall::Show { .. } => "show",
        WorkflowCall::Schema => "schema",
        WorkflowCall::Runs { .. } => "runs",
        WorkflowCall::Run { .. } => "run",
        WorkflowCall::Validate { .. } => "validate",
        WorkflowCall::Save { .. } => "save",
        WorkflowCall::Draft { .. } => "draft",
        WorkflowCall::Enable { .. } => "enable",
        WorkflowCall::Disable { .. } => "disable",
        WorkflowCall::Start { .. } => "start",
        WorkflowCall::Stop { .. } => "stop",
        WorkflowCall::GateDecide { .. } => "gate_decide",
        WorkflowCall::Delete { .. } => "delete",
        WorkflowCall::Templates => "templates",
        WorkflowCall::FromTemplate { .. } => "from_template",
    }
}

pub fn seo_op_name(call: &SeoCall) -> &'static str {
    match call {
        SeoCall::Sites => "sites",
        SeoCall::Site { .. } => "site",
        SeoCall::Audit { .. } => "audit",
        SeoCall::Findings { .. } => "findings",
        SeoCall::Pages { .. } => "pages",
        SeoCall::Keywords { .. } => "keywords",
        SeoCall::Reports { .. } => "reports",
        SeoCall::AuditRun { .. } => "audit_run",
        SeoCall::KeywordAdd { .. } => "keyword_add",
        SeoCall::KeywordRemove { .. } => "keyword_remove",
        SeoCall::ReportBuild { .. } => "report_build",
        SeoCall::FixBranch { .. } => "fix_branch",
        SeoCall::SiteAdd { .. } => "site_add",
        SeoCall::SiteLink { .. } => "site_link",
        SeoCall::SiteRemove { .. } => "site_remove",
        SeoCall::Deep { .. } => "deep",
        SeoCall::DeepCompare { .. } => "deep_compare",
        SeoCall::DeepRun { .. } => "deep_run",
        SeoCall::DeepStop { .. } => "deep_stop",
        SeoCall::DeepSubmit { .. } => "deep_submit",
        SeoCall::DeepPrintable { .. } => "deep_printable",
        SeoCall::DeepPage { .. } => "deep_page",
    }
}

pub fn evidence_op_name(call: &EvidenceCall) -> &'static str {
    match call {
        EvidenceCall::List { .. } => "list",
        EvidenceCall::Show { .. } => "show",
        EvidenceCall::Item { .. } => "item",
        EvidenceCall::Findings { .. } => "findings",
        EvidenceCall::Readiness { .. } => "readiness",
        EvidenceCall::Create { .. } => "create",
        EvidenceCall::CaptureRun { .. } => "capture_run",
        EvidenceCall::ReaRun { .. } => "rea_run",
        EvidenceCall::NoteAdd { .. } => "note_add",
        EvidenceCall::FindingAdd { .. } => "finding_add",
        EvidenceCall::FindingStatus { .. } => "finding_status",
        EvidenceCall::FindingExport { .. } => "finding_export",
        EvidenceCall::BriefBuild { .. } => "brief_build",
        EvidenceCall::Delete { .. } => "delete",
        EvidenceCall::Install { .. } => "install",
    }
}

pub fn json_params(mut params: serde_json::Value) -> serde_json::Value {
    if let Some(object) = params.as_object_mut() {
        object
            .entry("format")
            .or_insert_with(|| serde_json::Value::from("json"));
    }
    params
}

pub fn decode_view<T: serde::de::DeserializeOwned>(outcome: &ReadOutcome) -> Result<T, String> {
    let from_data = serde_json::from_value::<T>(outcome.data.clone());
    match from_data {
        Ok(view) => Ok(view),
        Err(data_error) => serde_json::from_str::<T>(&outcome.text)
            .map_err(|_| format!("the daemon sent a view this window cannot read: {data_error}")),
    }
}

pub fn refusal_text(err: &forge_core::surface::SurfaceError) -> String {
    match &err.next {
        Some(next) => format!("{err} ({next})"),
        None => err.to_string(),
    }
}

pub fn refusal_code(text: &str) -> Option<forge_core::surface::SurfaceErrorCode> {
    let (code, _) = text.split_once(": ")?;
    serde_json::from_value(serde_json::Value::String(code.to_owned())).ok()
}

pub fn vault_op_name(call: &VaultCall) -> &'static str {
    match call {
        VaultCall::List => "vault.list",
        VaultCall::Put { .. } => "vault.put",
        VaultCall::Replace { .. } => "vault.replace",
        VaultCall::SetConsumers { .. } => "vault.set_consumers",
        VaultCall::Remove { .. } => "vault.remove",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortConnection {
    Connecting,
    Connected { pid: u32 },
    Failed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortEvent {
    Connection(PortConnection),
    Command {
        id: PortCommandId,
        operation: PortOperation,
        result: Result<PortOutcome, String>,
    },
    Daemon(Event),
    /// Live terminal output; `seq` is the absolute sequence of the first byte.
    TerminalData {
        terminal: TermId,
        seq: u64,
        data: Vec<u8>,
    },
    /// The terminal output stream dropped or ended; subscribe again for a fresh snapshot.
    TerminalDropped {
        terminal: TermId,
    },
}

pub trait AgentPort: Send + 'static {
    fn open_project(&mut self, root: PathBuf) -> PortCommandId;
    /// Known projects for the project menu. The reply is `ProjectsListed`.
    fn list_projects(&mut self) -> PortCommandId;
    fn list_sessions(&mut self, project: ProjectId) -> PortCommandId;
    fn create_session(&mut self, project: ProjectId) -> PortCommandId;
    fn start_turn(&mut self, start: StartTurn) -> PortCommandId;
    fn start_spoken_turn(&mut self, start: StartTurn) -> PortCommandId;
    fn interrupt_turn(&mut self, turn: TurnId) -> PortCommandId;
    fn rewind(&mut self, session: SessionId, checkpoint: u32) -> PortCommandId;
    fn goal(&mut self, session: SessionId, call: SessionCall) -> PortCommandId;
    fn question(&mut self, session: SessionId, call: SessionCall) -> PortCommandId;
    fn handoff(&mut self, spec: HandoffSpec) -> PortCommandId;
    fn engines(&mut self) -> PortCommandId;
    /// Turn the "Update model lists" switch on or off. The reply is `Engines` with the
    /// refreshed lists.
    fn set_model_updates(&mut self, on: bool) -> PortCommandId;
    fn read_agent_options(&mut self, agent: AgentId, project: Option<ProjectId>) -> PortCommandId;
    fn add_agent(&mut self, agent: UserAgent) -> PortCommandId;
    fn remove_agent(&mut self, agent: AgentId) -> PortCommandId;
    fn update_session(&mut self, session: SessionId, patch: SessionPatch) -> PortCommandId;
    fn delete_session(&mut self, session: SessionId) -> PortCommandId;
    /// Load the stored session-topic events once. The reply is `TranscriptLoaded`.
    fn load_transcript(&mut self, session: SessionId) -> PortCommandId;
    /// Read the last opened project root. The reply is `LastProjectLoaded`.
    fn load_last_project(&mut self) -> PortCommandId;
    /// Persist the opened project root. Fire-and-forget: no outcome comes back.
    fn save_last_project(&mut self, root: PathBuf);
    /// Read one project's serialized layout. The reply is `ProjectLayoutLoaded`.
    fn load_project_layout(&mut self, root: PathBuf) -> PortCommandId;
    /// Persist one project's serialized layout. Fire-and-forget.
    fn save_project_layout(&mut self, root: PathBuf, json: String);
    /// Read one project's parked workspace. The reply is `WorkspaceLoaded`.
    fn load_workspace(&mut self, project: ProjectId) -> PortCommandId;
    /// Write one project's parked workspace under the data folder, off the UI thread.
    /// Fire-and-forget: no outcome comes back. Writes are atomic and in order.
    fn save_workspace(&mut self, project: ProjectId, json: String, unsaved: Vec<(u32, String)>);
    fn finish_workspace_saves(&mut self) -> Result<(), String>;
    fn read_workspace_now(&mut self, project: ProjectId) -> Option<(String, Vec<(u32, String)>)>;
    fn delete_workspace(&mut self, project: ProjectId);
    fn list_workspaces(&mut self) -> PortCommandId;
    fn check_roots(&mut self, roots: Vec<(ProjectId, PathBuf)>) -> PortCommandId;
    /// What every project is doing. Ask once per connection; live rows follow as daemon events
    /// of kind `project.activity`. The reply is `ProjectActivity`.
    fn project_activity(&mut self) -> PortCommandId;
    /// Read when the person last looked at each project. The reply is `ProjectSeenLoaded`.
    fn load_project_seen(&mut self) -> PortCommandId;
    /// Persist the "last looked" times. Fire-and-forget.
    fn save_project_seen(&mut self, json: String);
    fn load_ui_state(&mut self) -> PortCommandId;
    fn save_ui_state(&mut self, json: String);
    fn files_saved(&mut self, _project: ProjectId) {}
    /// The sessions whose live events the window wants. Events of every other session are
    /// dropped before they reach the UI queue; the stored transcript is the source of truth
    /// when a session is opened. `None` lets everything through.
    fn set_event_interest(&mut self, _sessions: Option<Vec<SessionId>>) {}

    /// Open a terminal. The reply is `TerminalOpened`.
    fn term_open(&mut self, spec: TermSpec) -> PortCommandId;
    /// Close a terminal and kill its process tree. The reply is `TerminalClosed`.
    fn term_close(&mut self, terminal: TermId) -> PortCommandId;
    /// List one project's terminals. The reply is `TerminalsListed`.
    fn term_list(&mut self, project: ProjectId) -> PortCommandId;
    /// Write input bytes. The reply is `TerminalWritten`.
    fn term_input(&mut self, terminal: TermId, data: Vec<u8>) -> PortCommandId;
    /// Resize the PTY. The reply is `TerminalResized`.
    fn term_resize(&mut self, terminal: TermId, size: TermSize) -> PortCommandId;
    /// Subscribe to output. The reply is `TerminalSubscribed`; live frames are `TerminalData`.
    fn term_subscribe(&mut self, terminal: TermId) -> PortCommandId;
    /// Read an atomic replay snapshot. The reply is `TerminalSnapshot`.
    fn term_snapshot(&mut self, terminal: TermId) -> PortCommandId;

    /// Run one user-scoped Hydra head operation for `lead`. The reply is `Heads`.
    /// Create and wait stay lead-only and are rejected by the daemon.
    fn head_call(&mut self, lead: SessionId, call: HeadCall) -> PortCommandId;

    /// Run one source-control repository request. The reply is `Repo`.
    fn repo(&mut self, request: RepoRequest) -> PortCommandId;

    /// Run one user-scoped code-index operation. The reply is `Index`.
    /// `Explore` stays capability-scoped for agents and is not part of the UI surface.
    fn index_call(&mut self, call: IndexCall) -> PortCommandId;

    fn view_call(&mut self, call: forge_core::ipc_view::ViewCall) -> PortCommandId;

    fn session_links(&mut self, session: SessionId) -> PortCommandId;
    fn assistant(&mut self, project: ProjectId) -> PortCommandId;
    fn assistant_open(&mut self, project: ProjectId) -> PortCommandId;
    fn assistant_call(&mut self, call: SessionCall) -> PortCommandId;
    fn voice_pack(&mut self, call: VoicePackCall) -> PortCommandId;
    fn talking(&mut self, talk: TalkState);

    fn act(
        &mut self,
        action: &str,
        input: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    ) -> PortCommandId;
    fn approval(&mut self, call: ApprovalCall) -> PortCommandId;

    fn read(
        &mut self,
        resource: &str,
        params: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    ) -> PortCommandId;

    fn vault(&mut self, call: VaultCall) -> PortCommandId;

    fn themes(&mut self, call: ThemeCall) -> PortCommandId;
    fn library(&mut self, call: LibraryCall) -> PortCommandId;
    fn plugins(&mut self, call: PluginCall) -> PortCommandId;
    fn evidence(&mut self, call: EvidenceCall) -> PortCommandId;
    fn seo(&mut self, call: SeoCall) -> PortCommandId;
    fn workflow(&mut self, call: WorkflowCall) -> PortCommandId;
    fn remote(&mut self, call: RemoteCall) -> PortCommandId;

    fn health(&mut self, call: HealthCall) -> PortCommandId;

    fn pc(&mut self, call: PcCall) -> PortCommandId;

    fn brain(&mut self, call: BrainCall) -> PortCommandId;

    /// Drain at most one small frame's worth of results and streamed events.
    fn drain_events(&mut self, budget: Duration) -> Vec<PortEvent>;

    fn has_pending_events(&self) -> bool {
        false
    }
}

fn drain_queue(queue: &mut VecDeque<PortEvent>, budget: Duration) -> Vec<PortEvent> {
    let deadline = Instant::now() + budget;
    let mut out = Vec::new();
    while out.len() < DRAIN_MAX_EVENTS && Instant::now() < deadline {
        let Some(event) = queue.pop_front() else {
            break;
        };
        out.push(event);
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FakeAgentCall {
    Read {
        agent: AgentId,
        project: Option<ProjectId>,
    },
    Add(UserAgent),
    Remove(AgentId),
}

#[derive(Clone, Debug, Default)]
pub struct FakeLog(Arc<Mutex<FakeLogInner>>);

#[derive(Debug, Default)]
struct FakeLogInner {
    goal_calls: Vec<(SessionId, SessionCall)>,
    question_calls: Vec<(SessionId, SessionCall)>,
    assistant: AssistantView,
    assistant_notes: String,
    transcripts: std::collections::HashMap<SessionId, Vec<Event>>,
    assistant_calls: Vec<SessionCall>,
    handoffs: Vec<HandoffSpec>,
    turns: Vec<StartTurn>,
    spoken: Vec<String>,
    voice_calls: Vec<VoicePackCall>,
    voice_pack: VoicePackView,
    talking: Vec<TalkState>,
    session_patches: Vec<(SessionId, SessionPatch)>,
    agent_calls: Vec<FakeAgentCall>,
    acts: Vec<(String, serde_json::Value)>,
    approval_calls: Vec<ApprovalCall>,
    act_targets: Vec<forge_core::ipc::PersonTarget>,
    reads: Vec<(String, serde_json::Value, forge_core::ipc::PersonTarget)>,
    vault_calls: Vec<VaultCall>,
    plugin_calls: Vec<PluginCall>,
    library_calls: Vec<LibraryCall>,
    evidence_calls: Vec<EvidenceCall>,
    seo_calls: Vec<SeoCall>,
    workflow_calls: Vec<WorkflowCall>,
    remote_calls: Vec<RemoteCall>,
    health_calls: Vec<HealthCall>,
    pc_calls: Vec<PcCall>,
    brain_calls: Vec<BrainCall>,
    brain_pages: Vec<BrainPage>,
    brain_lessons: Vec<LessonView>,
    brain_replies: VecDeque<Result<BrainReply, String>>,
    pc_lease: Option<PcLease>,
    pc_error: Option<String>,
    workspace_saves: Vec<ProjectId>,
    head_log: Vec<(SessionId, HeadCall)>,
    view_calls: Vec<forge_core::ipc_view::ViewCall>,
    trashed: Vec<PathBuf>,
    no_trash: bool,
    workspace_deletes: Vec<ProjectId>,
    hidden_projects: Vec<ProjectId>,
    now_ms: i64,
    store_roots: std::collections::HashMap<ProjectId, PathBuf>,
    first_missing: std::collections::HashMap<ProjectId, i64>,
    workspace_disk: std::collections::HashMap<ProjectId, (String, Vec<(u32, String)>)>,
    workspace_problem: Option<String>,
    interest: Option<Vec<SessionId>>,
    activity_calls: usize,
    seen_disk: Option<String>,
    seen_saves: usize,
    ui_state_disk: Option<String>,
    ui_state_saves: usize,
    files_saved: Vec<ProjectId>,
    open_requests: Vec<PathBuf>,
    issued: Vec<PortOperation>,
    holds: Vec<PortOperation>,
    held: Vec<PortEvent>,
    released: VecDeque<PortEvent>,
}

impl FakeLog {
    pub fn head_calls(&self) -> Vec<(SessionId, HeadCall)> {
        self.with(|inner| inner.head_log.clone())
    }

    pub fn view_calls(&self) -> Vec<forge_core::ipc_view::ViewCall> {
        self.with(|inner| inner.view_calls.clone())
    }

    pub fn brain_calls(&self) -> Vec<BrainCall> {
        self.with(|inner| inner.brain_calls.clone())
    }

    /// What the Brain page answers, one page per scope.
    pub fn set_brain_page(&self, page: BrainPage) {
        self.with(|inner| {
            inner.brain_pages.retain(|held| held.scope != page.scope);
            inner.brain_pages.push(page);
        });
    }

    pub fn set_brain_lessons(&self, lessons: Vec<LessonView>) {
        self.with(|inner| inner.brain_lessons = lessons);
    }

    /// The answer to the next brain call, before the scripted pages and lessons.
    pub fn push_brain_reply(&self, reply: Result<BrainReply, String>) {
        self.with(|inner| inner.brain_replies.push_back(reply));
    }

    pub fn trashed(&self) -> Vec<PathBuf> {
        self.with(|inner| inner.trashed.clone())
    }

    pub fn set_no_trash(&self, on: bool) {
        self.with(|inner| inner.no_trash = on);
    }

    /// Keep the replies of `operation` back until `release_held`, so a test can let the
    /// person do something else first.
    pub fn hold_replies(&self, operation: PortOperation) {
        self.with(|inner| inner.holds.push(operation));
    }

    pub fn release_held(&self) {
        self.with(|inner| {
            let held = std::mem::take(&mut inner.held);
            inner.released.extend(held);
            inner.holds.clear();
        });
    }

    pub fn workspace_saves(&self) -> Vec<ProjectId> {
        self.with(|inner| inner.workspace_saves.clone())
    }

    pub fn workspace_deletes(&self) -> Vec<ProjectId> {
        self.with(|inner| inner.workspace_deletes.clone())
    }

    pub fn hide_project(&self, project: ProjectId) {
        self.with(|inner| inner.hidden_projects.push(project));
    }

    pub fn unhide_project(&self, project: ProjectId) {
        self.with(|inner| inner.hidden_projects.retain(|hidden| *hidden != project));
    }

    pub fn set_now_ms(&self, now_ms: i64) {
        self.with(|inner| inner.now_ms = now_ms);
    }

    pub fn seed_workspace(&self, project: ProjectId, json: &str, unsaved: Vec<(u32, String)>) {
        self.with(|inner| {
            inner
                .workspace_disk
                .insert(project, (json.to_owned(), unsaved));
        });
    }

    pub fn set_workspace_problem(&self, problem: Option<&str>) {
        self.with(|inner| inner.workspace_problem = problem.map(str::to_owned));
    }

    pub fn workspace_on_disk(&self, project: ProjectId) -> Option<(String, Vec<(u32, String)>)> {
        self.with(|inner| inner.workspace_disk.get(&project).cloned())
    }

    pub fn activity_calls(&self) -> usize {
        self.with(|inner| inner.activity_calls)
    }

    pub fn project_seen_on_disk(&self) -> Option<String> {
        self.with(|inner| inner.seen_disk.clone())
    }

    pub fn seed_project_seen(&self, json: &str) {
        self.with(|inner| inner.seen_disk = Some(json.to_owned()));
    }

    pub fn project_seen_saves(&self) -> usize {
        self.with(|inner| inner.seen_saves)
    }

    pub fn ui_state_on_disk(&self) -> Option<String> {
        self.with(|inner| inner.ui_state_disk.clone())
    }

    pub fn seed_ui_state(&self, json: &str) {
        self.with(|inner| inner.ui_state_disk = Some(json.to_owned()));
    }

    pub fn files_saved(&self) -> Vec<ProjectId> {
        self.with(|inner| inner.files_saved.clone())
    }

    pub fn ui_state_saves(&self) -> usize {
        self.with(|inner| inner.ui_state_saves)
    }

    pub fn event_interest(&self) -> Option<Vec<SessionId>> {
        self.with(|inner| inner.interest.clone())
    }

    pub fn open_requests(&self) -> Vec<PathBuf> {
        self.with(|inner| inner.open_requests.clone())
    }

    pub fn issued(&self) -> Vec<PortOperation> {
        self.with(|inner| inner.issued.clone())
    }

    pub fn health_calls(&self) -> Vec<HealthCall> {
        self.with(|inner| inner.health_calls.clone())
    }

    pub fn push_event(&self, event: PortEvent) {
        self.with(|inner| inner.released.push_back(event));
    }

    pub fn pc_calls(&self) -> Vec<PcCall> {
        self.with(|inner| inner.pc_calls.clone())
    }

    pub fn set_pc_lease(&self, lease: Option<PcLease>) {
        self.with(|inner| inner.pc_lease = lease);
    }

    pub fn set_pc_error(&self, error: Option<&str>) {
        self.with(|inner| inner.pc_error = error.map(str::to_owned));
    }

    fn with<T>(&self, f: impl FnOnce(&mut FakeLogInner) -> T) -> T {
        let mut inner = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut inner)
    }

    pub fn started_turns(&self) -> Vec<StartTurn> {
        self.with(|inner| inner.turns.clone())
    }

    pub fn goal_calls(&self) -> Vec<(SessionId, SessionCall)> {
        self.with(|inner| inner.goal_calls.clone())
    }

    pub fn handoffs(&self) -> Vec<HandoffSpec> {
        self.with(|inner| inner.handoffs.clone())
    }

    pub fn set_voice_pack(&self, view: VoicePackView) {
        self.with(|inner| inner.voice_pack = view);
    }

    pub fn voice_calls(&self) -> Vec<VoicePackCall> {
        self.with(|inner| inner.voice_calls.clone())
    }

    pub fn talking(&self) -> Vec<TalkState> {
        self.with(|inner| inner.talking.clone())
    }

    pub fn spoken(&self) -> Vec<String> {
        self.with(|inner| inner.spoken.clone())
    }

    pub fn set_assistant(&self, view: AssistantView) {
        self.with(|inner| inner.assistant = view);
    }

    pub fn set_transcript(&self, session: SessionId, events: Vec<Event>) {
        self.with(|inner| inner.transcripts.insert(session, events));
    }

    pub fn set_assistant_notes(&self, text: &str) {
        self.with(|inner| text.clone_into(&mut inner.assistant_notes));
    }

    pub fn assistant_calls(&self) -> Vec<SessionCall> {
        self.with(|inner| inner.assistant_calls.clone())
    }

    pub fn question_calls(&self) -> Vec<(SessionId, SessionCall)> {
        self.with(|inner| inner.question_calls.clone())
    }

    pub fn session_patches(&self) -> Vec<(SessionId, SessionPatch)> {
        self.with(|inner| inner.session_patches.clone())
    }

    pub fn agent_calls(&self) -> Vec<FakeAgentCall> {
        self.with(|inner| inner.agent_calls.clone())
    }

    pub fn acts(&self) -> Vec<(String, serde_json::Value)> {
        self.with(|inner| inner.acts.clone())
    }

    pub fn approval_calls(&self) -> Vec<ApprovalCall> {
        self.with(|inner| inner.approval_calls.clone())
    }

    pub fn act_targets(&self) -> Vec<forge_core::ipc::PersonTarget> {
        self.with(|inner| inner.act_targets.clone())
    }

    pub fn reads(&self) -> Vec<(String, serde_json::Value, forge_core::ipc::PersonTarget)> {
        self.with(|inner| inner.reads.clone())
    }

    pub fn vault_calls(&self) -> Vec<VaultCall> {
        self.with(|inner| inner.vault_calls.clone())
    }

    pub fn library_calls(&self) -> Vec<LibraryCall> {
        self.with(|inner| inner.library_calls.clone())
    }

    pub fn plugin_calls(&self) -> Vec<PluginCall> {
        self.with(|inner| inner.plugin_calls.clone())
    }

    pub fn evidence_calls(&self) -> Vec<EvidenceCall> {
        self.with(|inner| inner.evidence_calls.clone())
    }

    pub fn seo_calls(&self) -> Vec<SeoCall> {
        self.with(|inner| inner.seo_calls.clone())
    }

    pub fn workflow_calls(&self) -> Vec<WorkflowCall> {
        self.with(|inner| inner.workflow_calls.clone())
    }

    pub fn remote_calls(&self) -> Vec<RemoteCall> {
        self.with(|inner| inner.remote_calls.clone())
    }
}

#[derive(Debug)]
struct FakeRemote {
    settings: RemoteSettings,
    scripted: std::collections::HashMap<&'static str, VecDeque<RemoteReply>>,
    link: String,
}

impl Default for FakeRemote {
    fn default() -> Self {
        let config = forge_core::ipc_remote::RemoteConfig::default();
        FakeRemote {
            settings: RemoteSettings {
                status: RemoteStatus {
                    mode: RemoteMode::Off,
                    listening: forge_core::ipc_remote::Listening::Off,
                    abilities: config.abilities.clone(),
                    files: config.files,
                    token_days: config.token_days,
                    devices: Vec::new(),
                },
                config,
                interfaces: Vec::new(),
                url: None,
                fingerprint: None,
                pairing_until: None,
                pending: Vec::new(),
            },
            scripted: std::collections::HashMap::new(),
            link: "http://sample.test:47630/pair#code=SAMPLECODE".to_owned(),
        }
    }
}

impl FakeRemote {
    fn reply(&mut self, call: &RemoteCall) -> RemoteReply {
        if let Some(reply) = self
            .scripted
            .get_mut(remote_op_name(call))
            .and_then(VecDeque::pop_front)
        {
            return reply;
        }
        match call {
            RemoteCall::Status => RemoteReply::Status(self.settings.status.clone()),
            RemoteCall::Settings => RemoteReply::Settings(Box::new(self.settings.clone())),
            RemoteCall::SetMode {
                mode, interface, ..
            } => {
                self.settings.config.mode = *mode;
                self.settings.config.interface = interface.clone();
                self.settings.status.mode = *mode;
                self.settings.status.listening = match mode {
                    RemoteMode::Off => forge_core::ipc_remote::Listening::Off,
                    RemoteMode::Lan => forge_core::ipc_remote::Listening::On { tls: true },
                    RemoteMode::Tailscale => forge_core::ipc_remote::Listening::On { tls: false },
                };
                RemoteReply::Changed(self.settings.status.clone())
            }
            RemoteCall::SetAbilities {
                abilities,
                files,
                token_days,
            } => {
                self.settings.config.abilities = abilities.clone();
                self.settings.config.files = *files;
                self.settings.status.abilities = abilities.clone();
                self.settings.status.files = *files;
                if let Some(days) = token_days {
                    self.settings.config.token_days = *days;
                    self.settings.status.token_days = *days;
                }
                RemoteReply::Changed(self.settings.status.clone())
            }
            RemoteCall::Pair if self.settings.config.mode == RemoteMode::Off => {
                RemoteReply::Refused(RemoteRefusal::Off)
            }
            RemoteCall::Pair => {
                let expires_ms = now_ms() + forge_core::ipc_remote::PAIR_TTL_S as i64 * 1000;
                self.settings.pairing_until = Some(expires_ms);
                RemoteReply::Pairing(PairingView {
                    link: PairingLinkText::new(self.link.clone()),
                    expires_ms,
                    fingerprint: self.settings.fingerprint.clone(),
                })
            }
            RemoteCall::Revoke { device } => {
                let before = self.settings.status.devices.len();
                self.settings.status.devices.retain(|row| row.id != *device);
                if self.settings.status.devices.len() == before {
                    RemoteReply::Refused(RemoteRefusal::NotFound {
                        device: *device,
                        valid: self
                            .settings
                            .status
                            .devices
                            .iter()
                            .map(|row| row.id)
                            .collect::<Vec<DeviceId>>(),
                    })
                } else {
                    RemoteReply::Revoked { device: *device }
                }
            }
            RemoteCall::Confirm { pending, .. } => {
                self.settings.pending.retain(|phone| phone.id != *pending);
                RemoteReply::Changed(self.settings.status.clone())
            }
        }
    }
}

#[derive(Debug, Default)]
struct FakeSeo {
    scripted: std::collections::HashMap<&'static str, VecDeque<SeoReply>>,
    sites: Vec<SiteRow>,
    views: std::collections::HashMap<SiteId, SiteView>,
}

impl FakeSeo {
    fn reply(&mut self, call: &SeoCall) -> SeoReply {
        if let Some(reply) = self
            .scripted
            .get_mut(seo_op_name(call))
            .and_then(VecDeque::pop_front)
        {
            return reply;
        }
        match call {
            SeoCall::Sites => SeoReply::Sites {
                rows: self.sites.clone(),
                skipped: 0,
            },
            SeoCall::Site { site } => match self.views.get(site) {
                Some(view) => SeoReply::Site(Box::new(view.clone())),
                None => SeoReply::Refused(SeoRefusal::NotFound {
                    what: format!("site {}", site.0),
                    valid: self.sites.iter().map(|row| row.id.0.to_string()).collect(),
                }),
            },
            SeoCall::Audit { .. }
            | SeoCall::Findings { .. }
            | SeoCall::Pages { .. }
            | SeoCall::Keywords { .. }
            | SeoCall::Reports { .. }
            | SeoCall::AuditRun { .. }
            | SeoCall::KeywordAdd { .. }
            | SeoCall::KeywordRemove { .. }
            | SeoCall::ReportBuild { .. }
            | SeoCall::FixBranch { .. }
            | SeoCall::SiteAdd { .. }
            | SeoCall::SiteLink { .. }
            | SeoCall::SiteRemove { .. }
            | SeoCall::Deep { .. }
            | SeoCall::DeepCompare { .. }
            | SeoCall::DeepRun { .. }
            | SeoCall::DeepStop { .. }
            | SeoCall::DeepSubmit { .. }
            | SeoCall::DeepPrintable { .. }
            | SeoCall::DeepPage { .. } => SeoReply::Refused(SeoRefusal::not_built()),
        }
    }
}

#[derive(Debug, Default)]
struct FakeWorkflow {
    scripted: std::collections::HashMap<&'static str, VecDeque<WorkflowReply>>,
    rows: Vec<(ProjectId, Vec<WorkflowRow>)>,
    views: Vec<(ProjectId, WorkflowView)>,
}

impl FakeWorkflow {
    fn reply(&mut self, call: &WorkflowCall) -> WorkflowReply {
        if let Some(reply) = self
            .scripted
            .get_mut(workflow_op_name(call))
            .and_then(VecDeque::pop_front)
        {
            return reply;
        }
        match call {
            WorkflowCall::List { project, .. } => WorkflowReply::List {
                rows: self
                    .rows
                    .iter()
                    .filter(|(id, _)| id == project)
                    .flat_map(|(_, rows)| rows.iter().cloned())
                    .collect(),
            },
            WorkflowCall::Show { project, workflow } => self
                .views
                .iter()
                .find(|(id, view)| id == project && view.row.slug == *workflow)
                .map_or_else(
                    || {
                        WorkflowReply::Refused(WorkflowRefusal::NotFound {
                            what: format!("workflow \"{workflow}\" in project {}", project.0),
                            valid: Vec::new(),
                        })
                    },
                    |(_, view)| WorkflowReply::Show(Box::new(view.clone())),
                ),
            WorkflowCall::Schema
            | WorkflowCall::Runs { .. }
            | WorkflowCall::Run { .. }
            | WorkflowCall::Validate { .. }
            | WorkflowCall::Save { .. }
            | WorkflowCall::Draft { .. }
            | WorkflowCall::Enable { .. }
            | WorkflowCall::Disable { .. }
            | WorkflowCall::Start { .. }
            | WorkflowCall::Stop { .. }
            | WorkflowCall::GateDecide { .. }
            | WorkflowCall::Delete { .. }
            | WorkflowCall::Templates
            | WorkflowCall::FromTemplate { .. } => {
                WorkflowReply::Refused(WorkflowRefusal::not_built())
            }
        }
    }
}

#[derive(Debug, Default)]
struct FakeEvidence {
    scripted: std::collections::HashMap<&'static str, VecDeque<EvidenceReply>>,
    rows: Vec<InvestigationRow>,
    views: std::collections::HashMap<InvestigationId, InvestigationView>,
    readiness: Option<ReadinessView>,
}

impl FakeEvidence {
    fn reply(&mut self, call: &EvidenceCall) -> EvidenceReply {
        if let Some(reply) = self
            .scripted
            .get_mut(evidence_op_name(call))
            .and_then(VecDeque::pop_front)
        {
            return reply;
        }
        match call {
            EvidenceCall::List { .. } => EvidenceReply::Investigations(self.rows.clone()),
            EvidenceCall::Show { investigation, .. } => match self.views.get(investigation) {
                Some(view) => EvidenceReply::Investigation(Box::new(view.clone())),
                None => EvidenceReply::Refused(EvidenceRefusal::NotFound {
                    what: format!("investigation {}", investigation.0),
                    valid: self.rows.iter().map(|row| row.id.0.to_string()).collect(),
                }),
            },
            EvidenceCall::Readiness { .. } => match &self.readiness {
                Some(view) => EvidenceReply::Readiness(view.clone()),
                None => EvidenceReply::Refused(EvidenceRefusal::not_built()),
            },
            EvidenceCall::Item { .. }
            | EvidenceCall::Findings { .. }
            | EvidenceCall::Create { .. }
            | EvidenceCall::CaptureRun { .. }
            | EvidenceCall::ReaRun { .. }
            | EvidenceCall::NoteAdd { .. }
            | EvidenceCall::FindingAdd { .. }
            | EvidenceCall::FindingStatus { .. }
            | EvidenceCall::FindingExport { .. }
            | EvidenceCall::BriefBuild { .. }
            | EvidenceCall::Delete { .. }
            | EvidenceCall::Install { .. } => EvidenceReply::Refused(EvidenceRefusal::not_built()),
        }
    }
}

#[derive(Debug, Default)]
struct FakePlugins {
    rows: Vec<PluginRow>,
    dir: Option<PathBuf>,
    signers: Vec<SignerRow>,
    install: Option<PluginRow>,
}

impl FakePlugins {
    fn row_mut(&mut self, plugin: &PluginId) -> Option<&mut PluginRow> {
        self.rows.iter_mut().find(|row| row.id == *plugin)
    }

    fn reply(&mut self, call: PluginCall) -> PluginReply {
        let missing = |plugin: &PluginId| {
            PluginReply::Refused(CallRefusal::NotFound {
                what: format!("plugin {plugin}"),
            })
        };
        match call {
            PluginCall::List => PluginReply::Plugins {
                rows: self.rows.clone(),
                dir: self.dir.clone(),
                logs: PathBuf::from("logs").join("plugins"),
            },
            PluginCall::Signers => PluginReply::Signers(self.signers.clone()),
            PluginCall::Signer { key, name, on } => {
                self.signers.retain(|row| row.key != key);
                if on {
                    self.signers.push(SignerRow {
                        key,
                        name: name.unwrap_or_default(),
                        added_ms: now_ms(),
                    });
                }
                PluginReply::Signers(self.signers.clone())
            }
            PluginCall::Install { .. } if self.dir.is_none() => {
                PluginReply::Refused(CallRefusal::Invalid {
                    field: "plugins.dir".to_owned(),
                    why: "Choose where plugins go first".to_owned(),
                })
            }
            PluginCall::Install { path } => match self.install.take() {
                Some(row) => {
                    self.rows.push(row.clone());
                    PluginReply::Changed(Box::new(row))
                }
                None => PluginReply::Refused(CallRefusal::Failed {
                    what: format!("installing {}", path.display()),
                    detail: "forge-plugin.toml was not found in that folder".to_owned(),
                }),
            },
            PluginCall::Enable { plugin, on, accept } => {
                let Some(row) = self.row_mut(&plugin) else {
                    return missing(&plugin);
                };
                if on {
                    let mut pending = pending_keys(row);
                    let mut accepted = accept;
                    pending.sort();
                    accepted.sort();
                    if pending != accepted {
                        return PluginReply::Refused(CallRefusal::Stale { current: row.rev });
                    }
                    set_keys(row, &pending, GrantState::Granted);
                    row.held = None;
                    row.state = forge_core::ipc_plugins::PluginState::Ready;
                } else {
                    row.state = forge_core::ipc_plugins::PluginState::Off;
                }
                row.enabled = on;
                row.rev += 1;
                PluginReply::Changed(Box::new(row.clone()))
            }
            PluginCall::Grant { plugin, keys, on } => {
                let Some(row) = self.row_mut(&plugin) else {
                    return missing(&plugin);
                };
                let state = if on {
                    GrantState::Granted
                } else {
                    GrantState::Off
                };
                set_keys(row, &keys, state);
                if row.held.is_some() && pending_keys(row).is_empty() {
                    row.held = None;
                }
                row.rev += 1;
                PluginReply::Changed(Box::new(row.clone()))
            }
            PluginCall::Restart { plugin } => {
                let Some(row) = self.row_mut(&plugin) else {
                    return missing(&plugin);
                };
                row.state = forge_core::ipc_plugins::PluginState::Ready;
                row.rev += 1;
                PluginReply::Changed(Box::new(row.clone()))
            }
            PluginCall::Remove { plugin, keep_data } => {
                let before = self.rows.len();
                self.rows.retain(|row| row.id != plugin);
                if self.rows.len() == before {
                    return missing(&plugin);
                }
                let left = if keep_data {
                    vec!["data folder kept".to_owned()]
                } else {
                    Vec::new()
                };
                PluginReply::Removed { plugin, left }
            }
            PluginCall::Update { plugin, .. }
            | PluginCall::Panel { plugin, .. }
            | PluginCall::Command { plugin, .. }
            | PluginCall::Invoke { plugin, .. }
            | PluginCall::CallTool { plugin, .. } => match self.row_mut(&plugin) {
                Some(_) => PluginReply::Invoked(forge_core::ipc_plugins::InvokeResult {
                    toast: Some("done".to_owned()),
                    refresh: Vec::new(),
                }),
                None => missing(&plugin),
            },
        }
    }
}

fn set_keys(row: &mut PluginRow, keys: &[String], state: GrantState) {
    let hit = |key: &String| keys.contains(key);
    let entries = row.tools.iter_mut().chain(row.commands.iter_mut()).chain(
        row.panels
            .iter_mut()
            .flat_map(|panel| panel.actions.iter_mut()),
    );
    for entry in entries {
        if hit(&entry.key) {
            entry.grant = state;
        }
    }
    for grant in &mut row.grants {
        if grant.active && hit(&grant.key) {
            grant.grant = state;
        }
    }
}

pub const HIS_HOME: ProjectId = ProjectId(900);

/// In-memory port for headless tests and screenshots. It completes commands by queueing
/// their outcomes, so tests exercise the same drain path as the real daemon link.
#[derive(Debug)]
pub struct FakePort {
    next_command: u64,
    next_turn: i64,
    queued: VecDeque<PortEvent>,
    project: Option<Project>,
    branch: Option<String>,
    sessions: Vec<SessionRow>,
    engines: Vec<EngineInfo>,
    model_updates: bool,
    layouts: std::collections::HashMap<PathBuf, String>,
    extra_projects: Vec<Project>,
    next_terminal: u64,
    terminals: Vec<TermInfo>,
    term_opens: Vec<TermSpec>,
    term_inputs: Vec<(TermId, Vec<u8>)>,
    term_resizes: Vec<(TermId, TermSize)>,
    term_closes: Vec<TermId>,
    term_subscriptions: Vec<TermId>,
    head_calls: Vec<(SessionId, HeadCall)>,
    head_views: std::collections::HashMap<SessionId, forge_core::hydra::HeadsView>,
    head_diffs: std::collections::HashMap<forge_core::hydra::HeadId, forge_core::hydra::HeadDiff>,
    repo_requests: Vec<RepoRequest>,
    repo_replies: VecDeque<Result<RepoOutcome, RepoError>>,
    blob_replies: Vec<(RepoBlobRef, String, Vec<u8>)>,
    index_calls: Vec<IndexCall>,
    view_calls: Vec<forge_core::ipc_view::ViewCall>,
    index_view: IndexView,
    session_links: Vec<SessionLink>,
    link_calls: Vec<SessionId>,
    approvals: Vec<ApprovalView>,
    approval_refusals: VecDeque<ApprovalRefusal>,
    approval_failures: VecDeque<String>,
    approval_list_failures: usize,
    project_list_failures: usize,
    activity_rows: Vec<forge_core::ipc_activity::ProjectActivity>,
    activity_names: Vec<(ProjectId, String)>,
    log: FakeLog,
    agent_read_failure: Option<String>,
    act_failure: Option<String>,
    create_failure: Option<String>,
    start_failure: Option<String>,
    act_replies: std::collections::HashMap<
        String,
        VecDeque<Result<forge_core::surface::ActOutcome, String>>,
    >,
    reads: std::collections::HashMap<String, Result<ReadOutcome, String>>,
    vault_rows: Vec<VaultRow>,
    icon_set: Option<forge_core::views_m8::IconSetView>,
    library_replies: VecDeque<LibraryReply>,
    plugins: FakePlugins,
    evidence: FakeEvidence,
    seo: FakeSeo,
    workflow: FakeWorkflow,
    remote: FakeRemote,
    crash_summary: CrashSummary,
}

impl Default for FakePort {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePort {
    pub fn with_engines(mut self, engines: Vec<EngineInfo>) -> Self {
        self.engines = engines;
        self
    }

    pub fn new() -> Self {
        Self {
            next_command: 0,
            next_turn: 0,
            queued: VecDeque::new(),
            project: None,
            branch: None,
            sessions: Vec::new(),
            engines: Vec::new(),
            model_updates: true,
            layouts: std::collections::HashMap::new(),
            extra_projects: Vec::new(),
            next_terminal: 0,
            terminals: Vec::new(),
            term_opens: Vec::new(),
            term_inputs: Vec::new(),
            term_resizes: Vec::new(),
            term_closes: Vec::new(),
            term_subscriptions: Vec::new(),
            head_calls: Vec::new(),
            head_views: std::collections::HashMap::new(),
            head_diffs: std::collections::HashMap::new(),
            repo_requests: Vec::new(),
            repo_replies: VecDeque::new(),
            blob_replies: Vec::new(),
            index_calls: Vec::new(),
            view_calls: Vec::new(),
            index_view: IndexView {
                backend: forge_core::index::IndexKind::None,
                version: None,
                auto: true,
                codegraph_installed: false,
                projects: Vec::new(),
                backends: Vec::new(),
                details: Vec::new(),
            },
            session_links: Vec::new(),
            link_calls: Vec::new(),
            approvals: Vec::new(),
            approval_refusals: VecDeque::new(),
            approval_failures: VecDeque::new(),
            approval_list_failures: 0,
            project_list_failures: 0,
            activity_rows: Vec::new(),
            activity_names: Vec::new(),
            log: FakeLog::default(),
            agent_read_failure: None,
            act_failure: None,
            create_failure: None,
            start_failure: None,
            act_replies: std::collections::HashMap::new(),
            reads: std::collections::HashMap::new(),
            vault_rows: Vec::new(),
            icon_set: None,
            library_replies: VecDeque::new(),
            plugins: FakePlugins::default(),
            evidence: FakeEvidence::default(),
            seo: FakeSeo::default(),
            workflow: FakeWorkflow::default(),
            remote: FakeRemote::default(),
            crash_summary: CrashSummary {
                count: 0,
                newest: None,
                closed_unexpectedly: false,
                unseen: false,
            },
        }
    }

    pub fn with_activity(
        mut self,
        rows: Vec<forge_core::ipc_activity::ProjectActivity>,
        names: Vec<(ProjectId, String)>,
    ) -> Self {
        self.activity_rows = rows;
        self.activity_names = names;
        self
    }

    pub fn with_crash_summary(mut self, summary: CrashSummary) -> Self {
        self.crash_summary = summary;
        self
    }

    pub fn with_remote(mut self, settings: RemoteSettings) -> Self {
        self.remote.settings = settings;
        self
    }

    pub fn with_remote_link(mut self, link: &str) -> Self {
        self.remote.link = link.to_owned();
        self
    }

    pub fn with_remote_reply(mut self, op: &'static str, reply: RemoteReply) -> Self {
        self.remote.scripted.entry(op).or_default().push_back(reply);
        self
    }

    pub fn with_seo_sites(mut self, rows: Vec<SiteRow>) -> Self {
        self.seo.sites = rows;
        self
    }

    pub fn with_seo_site(mut self, view: SiteView) -> Self {
        self.seo.views.insert(view.row.id, view);
        self
    }

    pub fn with_seo_reply(mut self, op: &'static str, reply: SeoReply) -> Self {
        self.seo.scripted.entry(op).or_default().push_back(reply);
        self
    }

    pub fn with_workflows(mut self, project: ProjectId, rows: Vec<WorkflowRow>) -> Self {
        self.workflow.rows.push((project, rows));
        self
    }

    pub fn with_workflow(mut self, project: ProjectId, view: WorkflowView) -> Self {
        self.workflow.views.push((project, view));
        self
    }

    pub fn with_workflow_reply(mut self, op: &'static str, reply: WorkflowReply) -> Self {
        self.workflow
            .scripted
            .entry(op)
            .or_default()
            .push_back(reply);
        self
    }

    pub fn with_investigations(mut self, rows: Vec<InvestigationRow>) -> Self {
        self.evidence.rows = rows;
        self
    }

    pub fn with_investigation(mut self, view: InvestigationView) -> Self {
        self.evidence.views.insert(view.row.id, view);
        self
    }

    pub fn with_readiness(mut self, view: ReadinessView) -> Self {
        self.evidence.readiness = Some(view);
        self
    }

    pub fn with_evidence_reply(mut self, op: &'static str, reply: EvidenceReply) -> Self {
        self.evidence
            .scripted
            .entry(op)
            .or_default()
            .push_back(reply);
        self
    }

    pub fn with_plugins(mut self, rows: Vec<PluginRow>, dir: Option<PathBuf>) -> Self {
        self.plugins.rows = rows;
        self.plugins.dir = dir;
        self
    }

    pub fn with_plugin_signers(mut self, signers: Vec<SignerRow>) -> Self {
        self.plugins.signers = signers;
        self
    }

    pub fn with_plugin_install(mut self, row: PluginRow) -> Self {
        self.plugins.install = Some(row);
        self
    }

    pub fn with_read(mut self, resource: &str, outcome: ReadOutcome) -> Self {
        self.reads.insert(resource.to_owned(), Ok(outcome));
        self
    }

    /// The answer to a read of `resource` that asks for `id`.
    pub fn with_read_of(mut self, resource: &str, id: &str, outcome: ReadOutcome) -> Self {
        self.reads.insert(format!("{resource}#{id}"), Ok(outcome));
        self
    }

    pub fn with_read_failure(mut self, resource: &str, message: &str) -> Self {
        self.reads
            .insert(resource.to_owned(), Err(message.to_owned()));
        self
    }

    pub fn with_layout(mut self, root: PathBuf, json: String) -> Self {
        self.layouts.insert(root, json);
        self
    }

    pub fn with_vault(mut self, rows: Vec<VaultRow>) -> Self {
        self.vault_rows = rows;
        self
    }

    pub fn with_library_reply(mut self, reply: LibraryReply) -> Self {
        self.library_replies.push_back(reply);
        self
    }

    pub fn with_icon_set(mut self, view: forge_core::views_m8::IconSetView) -> Self {
        self.icon_set = Some(view);
        self
    }

    pub fn log(&self) -> FakeLog {
        self.log.clone()
    }

    /// Share another fake's log, and with it its fake data folder: a window "restarted" on
    /// the same data folder.
    pub fn with_log(mut self, log: FakeLog) -> Self {
        self.log = log;
        self
    }

    pub fn with_projects(mut self, projects: Vec<Project>) -> Self {
        self.extra_projects = projects;
        self
    }

    pub fn with_act_reply(
        mut self,
        action: &str,
        reply: Result<forge_core::surface::ActOutcome, String>,
    ) -> Self {
        self.act_replies
            .entry(action.to_owned())
            .or_default()
            .push_back(reply);
        self
    }

    pub fn with_act_failure(mut self, message: &str) -> Self {
        self.act_failure = Some(message.to_owned());
        self
    }

    pub fn with_create_failure(mut self, message: &str) -> Self {
        self.create_failure = Some(message.to_owned());
        self
    }

    pub fn with_start_failure(mut self, message: &str) -> Self {
        self.start_failure = Some(message.to_owned());
        self
    }

    pub fn with_agent_read_failure(mut self, message: &str) -> Self {
        self.agent_read_failure = Some(message.to_owned());
        self
    }

    fn vault_reply(&mut self, call: VaultCall) -> VaultReply {
        let missing = |name: &VaultName| {
            VaultReply::Refused(CallRefusal::NotFound {
                what: name.as_str().to_owned(),
            })
        };
        match call {
            VaultCall::List => VaultReply::Names(self.vault_rows.clone()),
            VaultCall::Put {
                name,
                kind,
                consumers,
                ..
            } => {
                if self.vault_rows.iter().any(|row| row.name == name) {
                    return VaultReply::Refused(CallRefusal::Exists {
                        what: name.as_str().to_owned(),
                    });
                }
                self.vault_rows.push(VaultRow {
                    name: name.clone(),
                    kind,
                    consumers,
                    set_ms: now_ms(),
                    last_used_ms: None,
                });
                VaultReply::Saved { name }
            }
            VaultCall::Replace { name, .. } => {
                match self.vault_rows.iter_mut().find(|row| row.name == name) {
                    Some(row) => {
                        row.set_ms = now_ms();
                        VaultReply::Saved { name }
                    }
                    None => missing(&name),
                }
            }
            VaultCall::SetConsumers { name, consumers } => {
                match self.vault_rows.iter_mut().find(|row| row.name == name) {
                    Some(row) => {
                        row.consumers = consumers;
                        VaultReply::Saved { name }
                    }
                    None => missing(&name),
                }
            }
            VaultCall::Remove { name } => {
                let before = self.vault_rows.len();
                self.vault_rows.retain(|row| row.name != name);
                if self.vault_rows.len() < before {
                    VaultReply::Removed { name }
                } else {
                    missing(&name)
                }
            }
        }
    }

    fn engines_reply(&mut self, operation: PortOperation) -> PortCommandId {
        let engines = self.engines.clone();
        let model_updates = self.model_updates;
        self.issue(
            operation,
            PortOutcome::Engines {
                engines,
                model_updates,
            },
        )
    }

    fn file_action(
        &self,
        action: &str,
        input: &serde_json::Value,
        person: &forge_core::ipc::PersonTarget,
    ) -> Option<Result<forge_core::surface::ActOutcome, String>> {
        use forge_core::ipc::{Reply, Request};
        use forge_core::ipc_editor::{EditorCall, EditorReply};
        use forge_core::surface::editor::ACTIONS;
        use forge_core::surface::{BindCtx, RenderCtx};

        let spec = ACTIONS
            .iter()
            .find(|spec| spec.id == action && action.starts_with("editor.file."))?;
        let id = person.project?;
        let projects = self.project.iter().chain(self.extra_projects.iter());
        let root = projects
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.root.clone());
        let result = (|| {
            let root = root.ok_or_else(|| "no such project".to_owned())?;
            let request = (spec.bind)(input, &BindCtx::project(id)).map_err(|err| err.to_text())?;
            let Request::Editor {
                call: EditorCall::File { op, .. },
            } = request
            else {
                return Err("not a file action".to_owned());
            };
            let log = self.log.clone();
            let trash = move |path: &Path| -> std::io::Result<()> {
                if log.with(|inner| inner.no_trash) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "this folder is on a network drive",
                    ));
                }
                log.with(|inner| inner.trashed.push(path.to_path_buf()));
                if path.is_dir() {
                    std::fs::remove_dir_all(path)
                } else {
                    std::fs::remove_file(path)
                }
            };
            forge_core::editor_files::apply(&root, &op, &trash).map_err(|err| match err.next {
                Some(next) => format!("{}; {next}", err.message),
                None => err.message,
            })?;
            let reply = Reply::Editor {
                reply: EditorReply::FileDone {
                    event: forge_core::EventSeq(0),
                },
            };
            let render = RenderCtx {
                now_ms: 0,
                rev: 0,
                only_project: Some(id),
                caller: None,
            };
            (spec.render)(reply, input, &render).map_err(|err| err.to_text())
        })();
        Some(result)
    }

    pub fn with_state(
        mut self,
        project: Project,
        branch: Option<String>,
        sessions: Vec<SessionRow>,
        engines: Vec<EngineInfo>,
    ) -> Self {
        self.project = Some(project);
        self.branch = branch;
        self.sessions = sessions;
        self.engines = engines;
        self
    }

    pub fn push_event(&mut self, event: PortEvent) {
        self.queued.push_back(event);
    }

    pub fn pending_events(&self) -> usize {
        self.queued.len()
    }

    pub fn term_opens(&self) -> &[TermSpec] {
        &self.term_opens
    }

    pub fn term_inputs(&self) -> &[(TermId, Vec<u8>)] {
        &self.term_inputs
    }

    pub fn term_resizes(&self) -> &[(TermId, TermSize)] {
        &self.term_resizes
    }

    pub fn term_closes(&self) -> &[TermId] {
        &self.term_closes
    }

    pub fn term_subscriptions(&self) -> &[TermId] {
        &self.term_subscriptions
    }

    pub fn with_terminals(mut self, terminals: Vec<TermInfo>) -> Self {
        self.next_terminal = self.next_terminal.max(
            terminals
                .iter()
                .map(|terminal| terminal.id.0)
                .max()
                .unwrap_or(0),
        );
        self.terminals = terminals;
        self
    }

    pub fn with_heads(mut self, lead: SessionId, view: forge_core::hydra::HeadsView) -> Self {
        self.head_views.insert(lead, view);
        self
    }

    pub fn with_head_diff(mut self, diff: forge_core::hydra::HeadDiff) -> Self {
        self.head_diffs.insert(diff.head, diff);
        self
    }

    pub fn head_calls(&self) -> &[(SessionId, HeadCall)] {
        &self.head_calls
    }

    pub fn repo_requests(&self) -> &[RepoRequest] {
        &self.repo_requests
    }

    /// Queue the next repo domain reply. Without one the fake answers an empty successful
    /// value of the matching shape, so screenshot and shell wiring tests stay simple.
    pub fn push_repo_reply(&mut self, result: Result<RepoOutcome, RepoError>) {
        self.repo_replies.push_back(result);
    }

    /// Answer one blob request with bytes, regardless of where other repo replies are queued.
    pub fn push_blob_reply(&mut self, reference: RepoBlobRef, path: &str, data: &[u8]) {
        self.blob_replies
            .push((reference, path.to_owned(), data.to_vec()));
    }

    pub fn with_index_view(mut self, view: IndexView) -> Self {
        self.index_view = view;
        self
    }

    pub fn view_calls(&self) -> &[forge_core::ipc_view::ViewCall] {
        &self.view_calls
    }

    pub fn index_calls(&self) -> &[IndexCall] {
        &self.index_calls
    }

    pub fn with_session_links(mut self, links: Vec<SessionLink>) -> Self {
        self.session_links = links;
        self
    }

    pub fn link_calls(&self) -> &[SessionId] {
        &self.link_calls
    }

    pub fn with_approvals(mut self, views: Vec<ApprovalView>) -> Self {
        self.approvals = views;
        self
    }

    pub fn with_approval_list_failures(mut self, count: usize) -> Self {
        self.approval_list_failures = count;
        self
    }

    pub fn with_project_list_failures(mut self, count: usize) -> Self {
        self.project_list_failures = count;
        self
    }

    pub fn push_approval_refusal(&mut self, refusal: ApprovalRefusal) {
        self.approval_refusals.push_back(refusal);
    }

    /// The next allowed approval is decided, but its action fails with this text.
    pub fn push_approval_failure(&mut self, text: &str) {
        self.approval_failures.push_back(text.to_owned());
    }

    fn issue(&mut self, operation: PortOperation, outcome: PortOutcome) -> PortCommandId {
        self.issue_result(operation, Ok(outcome))
    }

    fn issue_result(
        &mut self,
        operation: PortOperation,
        result: Result<PortOutcome, String>,
    ) -> PortCommandId {
        self.next_command += 1;
        let id = PortCommandId(self.next_command);
        let event = PortEvent::Command {
            id,
            operation,
            result,
        };
        self.log.with(|inner| inner.issued.push(operation));
        let held = self.log.with(|inner| {
            if inner.holds.contains(&operation) {
                inner.held.push(event.clone());
                true
            } else {
                false
            }
        });
        if !held {
            self.queued.push_back(event);
        }
        id
    }
}

fn default_repo_outcome(request: &RepoRequest) -> RepoOutcome {
    match request {
        RepoRequest::Blob {
            reference, path, ..
        } => RepoOutcome::Blob {
            reference: *reference,
            path: path.clone(),
            data: Vec::new(),
        },
        RepoRequest::Status { .. } => RepoOutcome::Status(RepoStatus {
            branch: Some("main".to_owned()),
            head: Some("0000000000000000000000000000000000000000".to_owned()),
            ahead: 0,
            behind: 0,
            entries: Vec::new(),
            fetched_ms: None,
            has_remote: false,
        }),
        RepoRequest::Fetch { .. } => RepoOutcome::Fetched { at_ms: 0 },
        RepoRequest::Pull { .. } => RepoOutcome::Pulled {
            changed: false,
            behind_left: 0,
        },
        RepoRequest::Push { .. } => RepoOutcome::Pushed { commits: 0 },
        RepoRequest::Log { .. } => RepoOutcome::Log(forge_core::ipc_repo::CommitLog::default()),
        RepoRequest::Diff { path, side, .. } => RepoOutcome::Diff(FileDiff {
            path: path.clone(),
            side: *side,
            hunks: Vec::new(),
            binary: false,
        }),
        RepoRequest::Stage { .. } => RepoOutcome::Changed(ChangeOutcome {
            changed: true,
            safety_ref: None,
        }),
        RepoRequest::Commit { .. } => RepoOutcome::Committed {
            oid: "0000000000000000000000000000000000000000".to_owned(),
        },
        RepoRequest::Branches { .. } => RepoOutcome::Branches(BranchList {
            current: Some("main".to_owned()),
            branches: vec!["main".to_owned()],
        }),
        RepoRequest::CreateBranch { .. } => RepoOutcome::BranchCreated,
        RepoRequest::SwitchBranch { .. } => RepoOutcome::BranchSwitched,
    }
}

fn his_row(id: SessionId) -> SessionRow {
    let now = now_ms();
    SessionRow {
        session: Session {
            id,
            project: HIS_HOME,
            title: ASSISTANT_TITLE.to_owned(),
            created_at_ms: now,
        },
        status: SessionStatus::Idle,
        last_active_ms: now,
        checkpoint: None,
        settings: SessionSettings::default(),
    }
}

impl AgentPort for FakePort {
    fn list_projects(&mut self) -> PortCommandId {
        if self.project_list_failures > 0 {
            self.project_list_failures -= 1;
            return self.issue_result(
                PortOperation::ListProjects,
                Err("the daemon is not answering".to_owned()),
            );
        }
        let hidden = self.log.with(|inner| {
            for project in self.project.iter().chain(self.extra_projects.iter()) {
                inner.store_roots.insert(project.id, project.root.clone());
            }
            inner.hidden_projects.clone()
        });
        let projects = self
            .project
            .iter()
            .chain(self.extra_projects.iter())
            .filter(|project| !hidden.contains(&project.id))
            .cloned()
            .collect();
        self.issue(
            PortOperation::ListProjects,
            PortOutcome::ProjectsListed { projects },
        )
    }

    fn open_project(&mut self, root: PathBuf) -> PortCommandId {
        self.log
            .with(|inner| inner.open_requests.push(root.clone()));
        let known = self
            .extra_projects
            .iter()
            .chain(self.project.iter())
            .find(|project| project.root == root)
            .cloned();
        let project = known.or_else(|| self.project.clone()).unwrap_or_else(|| {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "project".to_owned());
            Project {
                id: ProjectId(1),
                root,
                name,
                created_at_ms: now_ms(),
            }
        });
        let branch = self.branch.clone();
        self.issue(
            PortOperation::OpenProject,
            PortOutcome::ProjectOpened { project, branch },
        )
    }

    fn list_sessions(&mut self, project: ProjectId) -> PortCommandId {
        let sessions = self
            .sessions
            .iter()
            .filter(|row| row.session.project == project)
            .cloned()
            .collect();
        self.issue(
            PortOperation::ListSessions,
            PortOutcome::SessionsListed { project, sessions },
        )
    }

    fn create_session(&mut self, project: ProjectId) -> PortCommandId {
        if let Some(message) = self.create_failure.clone() {
            return self.issue_result(PortOperation::CreateSession, Err(message));
        }
        let id = SessionId(self.sessions.len() as i64 + 1);
        let now = now_ms();
        let row = SessionRow {
            session: Session {
                id,
                project,
                title: "New session".to_owned(),
                created_at_ms: now,
            },
            status: SessionStatus::Idle,
            last_active_ms: now,
            checkpoint: None,
            settings: SessionSettings::default(),
        };
        self.sessions.push(row.clone());
        self.issue(
            PortOperation::CreateSession,
            PortOutcome::SessionCreated { session: row },
        )
    }

    fn start_turn(&mut self, start: StartTurn) -> PortCommandId {
        self.log.with(|inner| inner.turns.push(start));
        if let Some(message) = self.start_failure.clone() {
            return self.issue_result(PortOperation::StartTurn, Err(message));
        }
        self.next_turn += 1;
        let turn = TurnId(self.next_turn);
        self.issue(PortOperation::StartTurn, PortOutcome::TurnStarted { turn })
    }

    fn start_spoken_turn(&mut self, start: StartTurn) -> PortCommandId {
        self.log
            .with(|inner| inner.spoken.push(start.prompt.clone()));
        self.start_turn(start)
    }

    fn voice_pack(&mut self, call: VoicePackCall) -> PortCommandId {
        let view = self.log.with(|inner| {
            inner.voice_calls.push(call);
            inner.voice_pack.clone()
        });
        self.issue(PortOperation::VoicePack, PortOutcome::VoicePack { view })
    }

    fn talking(&mut self, talk: TalkState) {
        self.log.with(|inner| inner.talking.push(talk));
    }

    fn load_last_project(&mut self) -> PortCommandId {
        self.issue(
            PortOperation::LoadLastProject,
            PortOutcome::LastProjectLoaded { root: None },
        )
    }

    fn save_last_project(&mut self, _root: PathBuf) {}

    fn load_project_layout(&mut self, root: PathBuf) -> PortCommandId {
        let json = self.layouts.get(&root).cloned();
        self.issue(
            PortOperation::LoadProjectLayout,
            PortOutcome::ProjectLayoutLoaded { root, json },
        )
    }

    fn save_project_layout(&mut self, root: PathBuf, json: String) {
        self.layouts.insert(root, json);
    }

    fn load_workspace(&mut self, project: ProjectId) -> PortCommandId {
        let saved = self
            .log
            .with(|inner| inner.workspace_disk.get(&project).cloned());
        let (json, unsaved) = match saved {
            Some((json, unsaved)) => (Some(json), unsaved),
            None => (None, Vec::new()),
        };
        self.issue(
            PortOperation::LoadWorkspace,
            PortOutcome::WorkspaceLoaded {
                project,
                json,
                unsaved,
            },
        )
    }

    fn save_workspace(&mut self, project: ProjectId, json: String, unsaved: Vec<(u32, String)>) {
        self.log.with(|inner| {
            inner.workspace_saves.push(project);
            if inner.workspace_problem.is_none() {
                inner.workspace_disk.insert(project, (json, unsaved));
            }
        });
    }

    fn finish_workspace_saves(&mut self) -> Result<(), String> {
        self.log
            .with(|inner| inner.workspace_problem.clone().map_or(Ok(()), Err))
    }

    fn read_workspace_now(&mut self, project: ProjectId) -> Option<(String, Vec<(u32, String)>)> {
        self.log.workspace_on_disk(project)
    }

    fn delete_workspace(&mut self, project: ProjectId) {
        self.log.with(|inner| {
            inner.workspace_deletes.push(project);
            inner.workspace_disk.remove(&project);
        });
    }

    fn check_roots(&mut self, roots: Vec<(ProjectId, PathBuf)>) -> PortCommandId {
        let missing = roots
            .into_iter()
            .filter(|(_, root)| !root.is_dir())
            .map(|(project, _)| project)
            .collect();
        self.issue(
            PortOperation::CheckRoots,
            PortOutcome::RootsChecked { missing },
        )
    }

    fn list_workspaces(&mut self) -> PortCommandId {
        let workspaces = self.log.with(|inner| {
            let roots: std::collections::HashMap<ProjectId, bool> = inner
                .store_roots
                .iter()
                .map(|(project, root)| (*project, root.is_dir()))
                .collect();
            let mut listed = Vec::new();
            for (project, (json, unsaved)) in &inner.workspace_disk {
                let (home, since) = crate::workspace::judge_home(
                    roots.get(project).copied(),
                    inner.first_missing.get(project).copied(),
                    inner.now_ms,
                );
                match since {
                    Some(since) => inner.first_missing.insert(*project, since),
                    None => inner.first_missing.remove(project),
                };
                listed.push(crate::workspace::ListedWorkspace {
                    project: *project,
                    holds_text: !unsaved.is_empty() || crate::workspace::json_holds_text(json),
                    home,
                });
            }
            listed.sort_by_key(|row| row.project.0);
            listed
        });
        self.issue(
            PortOperation::ListWorkspaces,
            PortOutcome::WorkspacesListed { workspaces },
        )
    }

    fn project_activity(&mut self) -> PortCommandId {
        self.log.with(|inner| inner.activity_calls += 1);
        let outcome = PortOutcome::ProjectActivity {
            rows: self.activity_rows.clone(),
            names: self.activity_names.clone(),
        };
        self.issue(PortOperation::ProjectActivity, outcome)
    }

    fn load_project_seen(&mut self) -> PortCommandId {
        let json = self.log.with(|inner| inner.seen_disk.clone());
        self.issue(
            PortOperation::LoadProjectSeen,
            PortOutcome::ProjectSeenLoaded { json },
        )
    }

    fn save_project_seen(&mut self, json: String) {
        self.log.with(|inner| {
            inner.seen_saves += 1;
            inner.seen_disk = Some(json);
        });
    }

    fn load_ui_state(&mut self) -> PortCommandId {
        let json = self.log.with(|inner| inner.ui_state_disk.clone());
        self.issue(
            PortOperation::LoadUiState,
            PortOutcome::UiStateLoaded { json },
        )
    }

    fn files_saved(&mut self, project: ProjectId) {
        self.log.with(|inner| inner.files_saved.push(project));
    }

    fn save_ui_state(&mut self, json: String) {
        self.log.with(|inner| {
            inner.ui_state_saves += 1;
            inner.ui_state_disk = Some(json);
        });
    }

    fn set_event_interest(&mut self, sessions: Option<Vec<SessionId>>) {
        self.log.with(|inner| inner.interest = sessions);
    }

    fn interrupt_turn(&mut self, turn: TurnId) -> PortCommandId {
        self.issue(
            PortOperation::InterruptTurn,
            PortOutcome::TurnInterrupted { turn },
        )
    }

    fn goal(&mut self, session: SessionId, call: SessionCall) -> PortCommandId {
        let goal = match &call {
            SessionCall::GoalSet { text, .. } => forge_core::goal::Goal::new(text).ok(),
            _ => None,
        };
        self.log
            .with(|inner| inner.goal_calls.push((session, call)));
        self.issue(PortOperation::Goal, PortOutcome::GoalDone { session, goal })
    }

    fn question(&mut self, session: SessionId, call: SessionCall) -> PortCommandId {
        self.log
            .with(|inner| inner.question_calls.push((session, call)));
        self.issue(
            PortOperation::Question,
            PortOutcome::QuestionDone {
                session,
                question: None,
            },
        )
    }

    fn handoff(&mut self, spec: HandoffSpec) -> PortCommandId {
        let to = SessionId(spec.from.0 + 1);
        self.log.with(|inner| inner.handoffs.push(spec));
        self.issue(PortOperation::Handoff, PortOutcome::HandedOff { to })
    }

    fn rewind(&mut self, session: SessionId, checkpoint: u32) -> PortCommandId {
        self.issue(
            PortOperation::Rewind,
            PortOutcome::Rewound {
                session,
                checkpoint,
            },
        )
    }

    fn engines(&mut self) -> PortCommandId {
        let engines = self.engines.clone();
        let model_updates = self.model_updates;
        self.issue(
            PortOperation::Engines,
            PortOutcome::Engines {
                engines,
                model_updates,
            },
        )
    }

    fn set_model_updates(&mut self, on: bool) -> PortCommandId {
        self.model_updates = on;
        self.engines()
    }

    fn read_agent_options(&mut self, agent: AgentId, project: Option<ProjectId>) -> PortCommandId {
        self.log.with(|inner| {
            inner.agent_calls.push(FakeAgentCall::Read {
                agent: agent.clone(),
                project,
            })
        });
        let state = match &self.agent_read_failure {
            Some(message) => AgentState::Failed {
                message: message.clone(),
            },
            None => AgentState::Ready,
        };
        for info in &mut self.engines {
            if let Some(acp) = info.acp.as_mut().filter(|acp| acp.agent == agent) {
                if state == AgentState::Ready {
                    acp.options_read_at_ms = Some(now_ms());
                }
                acp.state = state.clone();
            }
        }
        self.engines_reply(PortOperation::ReadAgentOptions)
    }

    fn add_agent(&mut self, agent: UserAgent) -> PortCommandId {
        self.log
            .with(|inner| inner.agent_calls.push(FakeAgentCall::Add(agent.clone())));
        let slug: String = agent
            .name
            .to_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        let Ok(id) = AgentId::try_from(format!("user-{}", slug.trim_matches('-'))) else {
            return self.issue_result(
                PortOperation::AddAgent,
                Err(format!("{} is not a usable agent name", agent.name)),
            );
        };
        self.engines.push(EngineInfo {
            kind: forge_core::engine::EngineKind::Acp,
            command: agent.command.clone(),
            installed: true,
            version: None,
            capabilities: forge_core::engine::Capabilities {
                streaming_text: true,
                thinking: true,
                tool_calls: true,
                usage: true,
                exact_cost: false,
                resume: true,
                plan_usage: false,
                effort: true,
            },
            model_choices: Vec::new(),
            models: Vec::new(),
            models_source: None,
            acp: Some(AcpAgentInfo {
                agent: id,
                name: agent.name,
                origin: AgentOrigin::User,
                state: AgentState::Unread,
                options: Vec::new(),
                options_read_at_ms: None,
                website: None,
            }),
        });
        self.engines_reply(PortOperation::AddAgent)
    }

    fn remove_agent(&mut self, agent: AgentId) -> PortCommandId {
        self.log
            .with(|inner| inner.agent_calls.push(FakeAgentCall::Remove(agent.clone())));
        self.engines
            .retain(|info| info.acp.as_ref().is_none_or(|acp| acp.agent != agent));
        self.engines_reply(PortOperation::RemoveAgent)
    }

    fn update_session(&mut self, session: SessionId, patch: SessionPatch) -> PortCommandId {
        self.log
            .with(|inner| inner.session_patches.push((session, patch.clone())));
        let mut row = self
            .sessions
            .iter()
            .find(|row| row.session.id == session)
            .cloned()
            .unwrap_or_else(|| {
                let now = now_ms();
                SessionRow {
                    session: Session {
                        id: session,
                        project: ProjectId(1),
                        title: "session".to_owned(),
                        created_at_ms: now,
                    },
                    status: SessionStatus::Idle,
                    last_active_ms: now,
                    checkpoint: None,
                    settings: SessionSettings::default(),
                }
            });
        if let Some(title) = patch.title {
            row.session.title = title;
        }
        if let Some(settings) = patch.settings {
            row.settings = settings;
        }
        if let Some(existing) = self
            .sessions
            .iter_mut()
            .find(|existing| existing.session.id == session)
        {
            *existing = row.clone();
        }
        self.issue(
            PortOperation::UpdateSession,
            PortOutcome::SessionUpdated { session: row },
        )
    }

    fn delete_session(&mut self, session: SessionId) -> PortCommandId {
        self.sessions.retain(|row| row.session.id != session);
        self.issue(
            PortOperation::DeleteSession,
            PortOutcome::SessionDeleted { session },
        )
    }

    fn load_transcript(&mut self, session: SessionId) -> PortCommandId {
        let events = self
            .log
            .with(|inner| inner.transcripts.get(&session).cloned())
            .unwrap_or_default();
        self.issue(
            PortOperation::LoadTranscript,
            PortOutcome::TranscriptLoaded { session, events },
        )
    }

    fn term_open(&mut self, spec: TermSpec) -> PortCommandId {
        self.next_terminal += 1;
        let terminal = TermInfo {
            id: TermId(self.next_terminal),
            project: spec.project,
            kind: spec.kind,
            cwd: spec.cwd.clone(),
            shell: PathBuf::from(if cfg!(windows) {
                "powershell.exe"
            } else {
                "bash"
            }),
            size: spec.size,
            running: false,
            exit: None,
            opened_by: None,
        };
        self.terminals.push(terminal.clone());
        self.term_opens.push(spec);
        self.issue(
            PortOperation::TermOpen,
            PortOutcome::TerminalOpened { terminal },
        )
    }

    fn term_close(&mut self, terminal: TermId) -> PortCommandId {
        self.term_closes.push(terminal);
        self.terminals.retain(|have| have.id != terminal);
        self.issue(
            PortOperation::TermClose,
            PortOutcome::TerminalClosed { terminal },
        )
    }

    fn term_list(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(
            PortOperation::TermList,
            PortOutcome::TerminalsListed {
                project,
                terminals: self
                    .terminals
                    .iter()
                    .filter(|terminal| terminal.project == project)
                    .cloned()
                    .collect(),
            },
        )
    }

    fn term_input(&mut self, terminal: TermId, data: Vec<u8>) -> PortCommandId {
        self.term_inputs.push((terminal, data));
        self.issue(
            PortOperation::TermInput,
            PortOutcome::TerminalWritten { terminal },
        )
    }

    fn term_resize(&mut self, terminal: TermId, size: TermSize) -> PortCommandId {
        self.term_resizes.push((terminal, size));
        self.issue(
            PortOperation::TermResize,
            PortOutcome::TerminalResized { terminal },
        )
    }

    fn term_subscribe(&mut self, terminal: TermId) -> PortCommandId {
        self.term_subscriptions.push(terminal);
        self.issue(
            PortOperation::TermSubscribe,
            PortOutcome::TerminalSubscribed {
                terminal,
                next_seq: 0,
                data: Vec::new(),
            },
        )
    }

    fn term_snapshot(&mut self, terminal: TermId) -> PortCommandId {
        self.issue(
            PortOperation::TermSnapshot,
            PortOutcome::TerminalSnapshot {
                terminal,
                next_seq: 0,
                data: Vec::new(),
            },
        )
    }

    fn head_call(&mut self, lead: SessionId, call: HeadCall) -> PortCommandId {
        self.head_calls.push((lead, call.clone()));
        self.log
            .with(|inner| inner.head_log.push((lead, call.clone())));
        let reply = match call {
            HeadCall::List | HeadCall::Team => {
                let view = self.head_views.get(&lead).cloned().unwrap_or_else(|| {
                    let pair = self
                        .sessions
                        .iter()
                        .find(|row| row.session.id == lead)
                        .and_then(|row| row.settings.pair.as_ref())
                        .and_then(forge_core::hydra::builtin_recipe)
                        .map(|pair| pair.view());
                    forge_core::hydra::HeadsView {
                        pair,
                        heads: Vec::new(),
                    }
                });
                Ok(HeadReply::Listed(view))
            }
            HeadCall::Diff { head } => self
                .head_diffs
                .get(&head)
                .cloned()
                .map(HeadReply::Diff)
                .ok_or_else(|| "no such head diff".to_owned()),
            HeadCall::Open { .. } => Ok(HeadReply::Opened),
            HeadCall::Close { .. } => Ok(HeadReply::Closed),
            HeadCall::Interrupt { head } | HeadCall::Send { head, .. } => {
                let row = self
                    .head_views
                    .get(&lead)
                    .and_then(|view| view.heads.iter().find(|row| row.id == head))
                    .cloned();
                match row {
                    Some(row) if matches!(call, HeadCall::Interrupt { .. }) => {
                        Ok(HeadReply::Interrupted(row))
                    }
                    Some(row) => Ok(HeadReply::Sent(row)),
                    None => Err("no such head".to_owned()),
                }
            }
            HeadCall::Merge { .. } => {
                Ok(HeadReply::Merged(forge_core::hydra::MergeOutcome::Merged {
                    files: 1,
                    added: 1,
                    removed: 0,
                }))
            }
            HeadCall::Create(_) | HeadCall::Wait(_) => {
                Err("user may not use lead-only head operations".to_owned())
            }
        };
        self.issue_result(
            PortOperation::Heads,
            reply.map(|reply| PortOutcome::Heads { lead, reply }),
        )
    }

    fn repo(&mut self, request: RepoRequest) -> PortCommandId {
        let blob_result = match &request {
            RepoRequest::Blob {
                reference, path, ..
            } => self
                .blob_replies
                .iter()
                .position(|(r, p, _)| r == reference && p == path)
                .map(|index| self.blob_replies.remove(index))
                .map(|(reference, path, data)| {
                    Ok(RepoOutcome::Blob {
                        reference,
                        path,
                        data,
                    })
                }),
            _ => None,
        };
        let result = blob_result.unwrap_or_else(|| {
            self.repo_replies
                .pop_front()
                .unwrap_or_else(|| Ok(default_repo_outcome(&request)))
        });
        self.repo_requests.push(request.clone());
        self.issue(
            PortOperation::Repo,
            PortOutcome::Repo {
                request,
                reply: RepoReply { result },
            },
        )
    }

    fn session_links(&mut self, session: SessionId) -> PortCommandId {
        self.link_calls.push(session);
        let links = self
            .session_links
            .iter()
            .filter(|link| link.from == session || link.to == session)
            .cloned()
            .collect();
        self.issue(
            PortOperation::SessionLinks,
            PortOutcome::SessionLinks { session, links },
        )
    }

    fn assistant(&mut self, project: ProjectId) -> PortCommandId {
        let view = self.log.with(|inner| {
            inner
                .assistant_calls
                .push(SessionCall::Assistant { project });
            inner.assistant.clone()
        });
        let mut view = view;
        if let Some(session) = view.session.filter(|_| view.row.is_none()) {
            let mut known = self.sessions.iter();
            let row = known.find(|row| row.session.id == session).cloned();
            view.row = Some(Box::new(row.unwrap_or_else(|| his_row(session))));
        }
        self.issue(
            PortOperation::Assistant,
            PortOutcome::Assistant { project, view },
        )
    }

    fn assistant_call(&mut self, call: SessionCall) -> PortCommandId {
        let reply = self.log.with(|inner| {
            inner.assistant_calls.push(call.clone());
            match call {
                SessionCall::AssistantSaveNotes { was, .. } if was != inner.assistant_notes => {
                    Err("he changed them in the meantime".to_owned())
                }
                SessionCall::AssistantSaveNotes { text, .. } => {
                    inner.assistant_notes = text;
                    Ok(SessionReply::AssistantNotes {
                        text: inner.assistant_notes.clone(),
                    })
                }
                SessionCall::AssistantNotes => Ok(SessionReply::AssistantNotes {
                    text: inner.assistant_notes.clone(),
                }),
                SessionCall::AssistantAlone { .. } | SessionCall::AssistantReportSeen { .. } => {
                    Ok(SessionReply::AssistantAlone(inner.assistant.alone.clone()))
                }
                SessionCall::StopAll => Ok(SessionReply::StoppedAll { count: 2 }),
                other => Err(format!("not a call of his screen: {other:?}")),
            }
        });
        self.issue_result(
            PortOperation::AssistantCall,
            reply.map(|reply| PortOutcome::AssistantReply {
                reply: Box::new(reply),
            }),
        )
    }

    fn assistant_open(&mut self, project: ProjectId) -> PortCommandId {
        let known = self.log.with(|inner| {
            inner
                .assistant_calls
                .push(SessionCall::AssistantOpen { project });
            inner.assistant.session
        });
        if let Some(message) = self.create_failure.clone() {
            return self.issue_result(PortOperation::CreateSession, Err(message));
        }
        let found = self
            .sessions
            .iter()
            .find(|row| Some(row.session.id) == known)
            .cloned();
        let session = found.unwrap_or_else(|| {
            let id = known.unwrap_or(SessionId(self.sessions.len() as i64 + 1));
            let row = his_row(id);
            self.sessions.push(row.clone());
            row
        });
        self.log
            .with(|inner| inner.assistant.session = Some(session.session.id));
        self.issue(
            PortOperation::CreateSession,
            PortOutcome::SessionCreated { session },
        )
    }

    fn act(
        &mut self,
        action: &str,
        input: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    ) -> PortCommandId {
        if action == "settings.set"
            && input.get("key").and_then(|key| key.as_str())
                == Some(forge_core::settings::PLUGINS_DIR)
        {
            self.plugins.dir = input
                .get("text")
                .and_then(|text| text.as_str())
                .map(PathBuf::from);
        }
        let file_result = self.file_action(action, &input, &person);
        self.log.with(|inner| {
            inner.acts.push((action.to_owned(), input));
            inner.act_targets.push(person);
        });
        if let Some(result) = file_result {
            return match result {
                Ok(outcome) => self.issue(
                    PortOperation::Act,
                    PortOutcome::Acted {
                        action: action.to_owned(),
                        outcome,
                    },
                ),
                Err(message) => self.issue_result(PortOperation::Act, Err(message)),
            };
        }
        if let Some(reply) = self
            .act_replies
            .get_mut(action)
            .and_then(VecDeque::pop_front)
        {
            return match reply {
                Ok(outcome) => self.issue(
                    PortOperation::Act,
                    PortOutcome::Acted {
                        action: action.to_owned(),
                        outcome,
                    },
                ),
                Err(message) => self.issue_result(PortOperation::Act, Err(message)),
            };
        }
        match self.act_failure.clone() {
            Some(message) => self.issue_result(PortOperation::Act, Err(message)),
            None => self.issue(
                PortOperation::Act,
                PortOutcome::Acted {
                    action: action.to_owned(),
                    outcome: forge_core::surface::ActOutcome {
                        text: format!("{action} done"),
                        data: serde_json::Value::Null,
                        undo: None,
                    },
                },
            ),
        }
    }

    fn approval(&mut self, call: ApprovalCall) -> PortCommandId {
        self.log
            .with(|inner| inner.approval_calls.push(call.clone()));
        if matches!(call, ApprovalCall::List { .. }) && self.approval_list_failures > 0 {
            self.approval_list_failures -= 1;
            return self.issue_result(
                PortOperation::Approval,
                Err("the daemon is not answering".to_owned()),
            );
        }
        let reply = match &call {
            ApprovalCall::List { project } => ApprovalReply::List(
                self.approvals
                    .iter()
                    .filter(|view| project.is_none_or(|project| view.project == project))
                    .cloned()
                    .collect(),
            ),
            ApprovalCall::Watch => ApprovalReply::Watching { sub: 1 },
            ApprovalCall::Decide { id, allow, .. } => match self.approval_refusals.pop_front() {
                Some(refusal) => ApprovalReply::Refused(refusal),
                None => match self.approvals.iter().position(|view| view.id == *id) {
                    Some(index) => {
                        let view = self.approvals.remove(index);
                        let mut reply = decided(&view, None);
                        if *allow {
                            reply.allowed = true;
                            match self.approval_failures.pop_front() {
                                Some(text) => reply.text = text,
                                None => {
                                    reply.ok = true;
                                    reply.text = format!("done: {}", view.intent.what);
                                }
                            }
                        }
                        ApprovalReply::Decided(reply)
                    }
                    None => ApprovalReply::Refused(ApprovalRefusal::NotFound { id: *id }),
                },
            },
        };
        self.issue(
            PortOperation::Approval,
            PortOutcome::Approval { call, reply },
        )
    }

    fn read(
        &mut self,
        resource: &str,
        params: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    ) -> PortCommandId {
        let params = json_params(params);
        let of_id = params
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| self.reads.get(&format!("{resource}#{id}")));
        let answer = of_id.or_else(|| self.reads.get(resource));
        self.log
            .with(|inner| inner.reads.push((resource.to_owned(), params, person)));
        let result = match answer {
            Some(Ok(outcome)) => Ok(PortOutcome::Read {
                resource: resource.to_owned(),
                outcome: outcome.clone(),
            }),
            Some(Err(message)) => Err(message.clone()),
            None => Err(format!("no resource named {resource}")),
        };
        self.issue_result(PortOperation::Read, result)
    }

    fn vault(&mut self, call: VaultCall) -> PortCommandId {
        tracing::debug!(call = vault_op_name(&call), "vault call");
        self.log.with(|inner| inner.vault_calls.push(call.clone()));
        let reply = self.vault_reply(call);
        self.issue(PortOperation::Vault, PortOutcome::Vault { reply })
    }

    fn themes(&mut self, call: ThemeCall) -> PortCommandId {
        let reply = match (&call, &self.icon_set) {
            (ThemeCall::IconSet { name }, Some(view)) if *name == view.name => {
                ThemeReply::IconSet(view.clone())
            }
            _ => ThemeReply::Refused(CallRefusal::NotFound {
                what: "icon set".to_owned(),
            }),
        };
        self.issue(PortOperation::Themes, PortOutcome::Themes { reply })
    }

    fn library(&mut self, call: LibraryCall) -> PortCommandId {
        self.log
            .with(|inner| inner.library_calls.push(call.clone()));
        let reply = self.library_replies.pop_front().unwrap_or_else(|| {
            LibraryReply::Refused(CallRefusal::NotFound {
                what: "folder".to_owned(),
            })
        });
        self.issue(
            PortOperation::Library,
            PortOutcome::Library {
                reply: Box::new(reply),
            },
        )
    }

    fn plugins(&mut self, call: PluginCall) -> PortCommandId {
        self.log.with(|inner| inner.plugin_calls.push(call.clone()));
        let reply = self.plugins.reply(call.clone());
        self.issue(PortOperation::Plugins, PortOutcome::Plugins { call, reply })
    }

    fn brain(&mut self, call: BrainCall) -> PortCommandId {
        let scripted = self.log.with(|inner| {
            inner.brain_calls.push(call.clone());
            inner.brain_replies.pop_front().or_else(|| match &call {
                BrainCall::Page { scope, .. } => inner
                    .brain_pages
                    .iter()
                    .find(|page| page.scope == *scope)
                    .map(|page| Ok(BrainReply::Page(Box::new(page.clone())))),
                BrainCall::Lessons { ids } => Some(Ok(BrainReply::Lessons {
                    lessons: inner
                        .brain_lessons
                        .iter()
                        .filter(|view| ids.contains(&view.lesson.id))
                        .cloned()
                        .collect(),
                })),
                _ => None,
            })
        });
        let result = scripted
            .unwrap_or(Ok(BrainReply::Deleted { count: 0 }))
            .map(|reply| PortOutcome::Brain { call, reply });
        self.issue_result(PortOperation::Brain, result)
    }

    fn evidence(&mut self, call: EvidenceCall) -> PortCommandId {
        self.log
            .with(|inner| inner.evidence_calls.push(call.clone()));
        let reply = self.evidence.reply(&call);
        self.issue(
            PortOperation::Evidence,
            PortOutcome::Evidence { call, reply },
        )
    }

    fn seo(&mut self, call: SeoCall) -> PortCommandId {
        self.log.with(|inner| inner.seo_calls.push(call.clone()));
        let reply = self.seo.reply(&call);
        self.issue(PortOperation::Seo, PortOutcome::Seo { call, reply })
    }

    fn workflow(&mut self, call: WorkflowCall) -> PortCommandId {
        self.log
            .with(|inner| inner.workflow_calls.push(call.clone()));
        let reply = self.workflow.reply(&call);
        self.issue(
            PortOperation::Workflow,
            PortOutcome::Workflow {
                call: Box::new(call),
                reply: Box::new(reply),
            },
        )
    }

    fn remote(&mut self, call: RemoteCall) -> PortCommandId {
        self.log.with(|inner| inner.remote_calls.push(call.clone()));
        let reply = self.remote.reply(&call);
        self.issue(
            PortOperation::Remote,
            PortOutcome::Remote {
                call,
                reply: Box::new(reply),
            },
        )
    }

    fn health(&mut self, call: HealthCall) -> PortCommandId {
        self.log.with(|inner| inner.health_calls.push(call.clone()));
        if matches!(call, HealthCall::AckCrash { .. }) {
            self.crash_summary.closed_unexpectedly = false;
            self.crash_summary.unseen = false;
        }
        let reply = HealthReply::CrashSummary(self.crash_summary.clone());
        self.issue(
            PortOperation::Health,
            PortOutcome::Health {
                call,
                reply: Box::new(reply),
            },
        )
    }

    fn pc(&mut self, call: PcCall) -> PortCommandId {
        let result = self.log.with(|inner| {
            inner.pc_calls.push(call.clone());
            if let Some(error) = &inner.pc_error {
                return Err(error.clone());
            }
            Ok(match call {
                PcCall::Release => PcReply::Released {
                    app: inner.pc_lease.take().map(|lease| lease.app),
                },
                _ => PcReply::Status(PcStatus {
                    on: true,
                    supported: true,
                    lease: inner.pc_lease.clone(),
                }),
            })
        });
        let result = result.map(|reply| PortOutcome::Pc {
            call,
            reply: Box::new(reply),
        });
        self.issue_result(PortOperation::Pc, result)
    }

    fn index_call(&mut self, call: IndexCall) -> PortCommandId {
        use forge_core::index::{IndexKind, IndexReply};
        self.index_calls.push(call.clone());
        let reply = match &call {
            IndexCall::Status => Ok(IndexReply::View {
                view: self.index_view.clone(),
            }),
            IndexCall::InstallPlan { dest } => Ok(IndexReply::Plan {
                plan: forge_core::index::InstallPlan {
                    version: "1.6.7".to_owned(),
                    url: "https://github.com/colbymchenry/codegraph/releases/download/v1.6.7"
                        .to_owned(),
                    size: 56_032_608,
                    dest: dest.clone(),
                    sha256: "0".repeat(64),
                },
            }),
            IndexCall::Install { .. } => {
                self.index_view.backend = IndexKind::CodeGraph;
                self.index_view.codegraph_installed = true;
                self.index_view.version = Some("1.6.7".to_owned());
                Ok(IndexReply::Installed {
                    view: self.index_view.clone(),
                })
            }
            IndexCall::Refresh { .. } => Ok(IndexReply::Ok),
            IndexCall::SetAuto { auto } => {
                self.index_view.auto = *auto;
                Ok(IndexReply::Ok)
            }
            IndexCall::Explore { query, .. } => Ok(IndexReply::Explored {
                explored: forge_core::index::Explored::new(
                    format!("fake index answer for {}", query.as_str()),
                    false,
                ),
            }),
            IndexCall::View { .. } | IndexCall::Expand { .. } => Err(
                forge_core::index::IndexError::Refused("the fake port has no index views".into()),
            ),
            IndexCall::BenchReports => Ok(IndexReply::Bench { rows: Vec::new() }),
            IndexCall::Symbols { .. } => Ok(IndexReply::Symbols {
                symbols: forge_core::index::SymbolPage::default(),
            }),
        };
        self.issue(
            PortOperation::Index,
            PortOutcome::Index {
                call,
                reply: IndexResponse { result: reply },
            },
        )
    }

    fn view_call(&mut self, call: forge_core::ipc_view::ViewCall) -> PortCommandId {
        use forge_core::ipc_view::{ViewCall, ViewReply};
        self.view_calls.push(call.clone());
        self.log.with(|inner| inner.view_calls.push(call.clone()));
        let reply = match &call {
            ViewCall::Report(_) => ViewReply::Asked,
            ViewCall::Read => ViewReply::State(forge_core::ipc_view::ViewState::default()),
            _ => ViewReply::Asked,
        };
        self.issue(
            PortOperation::View,
            PortOutcome::View {
                call: Box::new(call),
                reply: Box::new(reply),
            },
        )
    }

    fn drain_events(&mut self, budget: Duration) -> Vec<PortEvent> {
        let released = self.log.with(|inner| std::mem::take(&mut inner.released));
        self.queued.extend(released);
        drain_queue(&mut self.queued, budget)
    }

    fn has_pending_events(&self) -> bool {
        !self.queued.is_empty() || self.log.with(|inner| !inner.released.is_empty())
    }
}
