//! `AgentPort` over the daemon IPC client. The UI sends commands into a channel; a worker
//! task waits on the daemon, so the UI thread never blocks on IPC.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::workspace_files::WaitingSaves;
use forge_core::acp::{AgentId, UserAgent};
use forge_core::agent::{SessionPatch, StartTurn, TurnId};
use forge_core::hydra::HeadCall;
use forge_core::index::IndexCall;
use forge_core::ipc_brain::BrainCall;
use forge_core::ipc_editor::EditorCall;
use forge_core::ipc_evidence::EvidenceCall;
use forge_core::ipc_health::HealthCall;
use forge_core::ipc_m8::{LibraryCall, ThemeCall, VaultCall};
use forge_core::ipc_pc::PcCall;
use forge_core::ipc_plugins::PluginCall;
use forge_core::ipc_remote::RemoteCall;
use forge_core::ipc_repo::RepoRequest;
use forge_core::ipc_seo::SeoCall;
use forge_core::ipc_session::{HandoffSpec, SessionCall, SessionReply};
use forge_core::ipc_term::{TermId, TermSize, TermSpec};
use forge_core::ipc_workflow::WorkflowCall;
use forge_core::surface::approval::ApprovalCall;
use forge_core::surface::grants::{APPROVAL_RULE_ADD, APPROVAL_RULE_REMOVE};
use forge_core::voice_pack::{TalkState, VoicePackCall};
use forge_core::{Event, ProjectId, SessionId, Topic};
use forge_daemon::client::{Client, TermStream};
use forge_paths::DataDir;
use forge_ui::agent::{
    AgentPort, DRAIN_MAX_EVENTS, PortCommandId, PortConnection, PortEvent, PortOperation,
    PortOutcome,
};
use tokio::sync::mpsc;

const CONNECT_RETRY: Duration = Duration::from_millis(250);
const OFFLINE_SAVE_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug)]
enum AgentListCall {
    Read {
        agent: AgentId,
        project: Option<ProjectId>,
    },
    Add(UserAgent),
    Remove(AgentId),
}

enum LinkCommand {
    Stop,
    ListProjects {
        id: PortCommandId,
    },
    OpenProject {
        id: PortCommandId,
        root: PathBuf,
    },
    ListSessions {
        id: PortCommandId,
        project: ProjectId,
    },
    CreateSession {
        id: PortCommandId,
        project: ProjectId,
    },
    Assistant {
        id: PortCommandId,
        project: ProjectId,
    },
    AssistantOpen {
        id: PortCommandId,
        project: ProjectId,
    },
    AssistantCall {
        id: PortCommandId,
        call: SessionCall,
    },
    StartTurn {
        id: PortCommandId,
        start: StartTurn,
        spoken: bool,
    },
    VoicePack {
        id: PortCommandId,
        call: VoicePackCall,
    },
    Talking {
        talk: TalkState,
    },
    InterruptTurn {
        id: PortCommandId,
        turn: TurnId,
    },
    Goal {
        id: PortCommandId,
        session: SessionId,
        call: SessionCall,
    },
    Question {
        id: PortCommandId,
        session: SessionId,
        call: SessionCall,
    },
    Handoff {
        id: PortCommandId,
        spec: HandoffSpec,
    },
    Rewind {
        id: PortCommandId,
        session: SessionId,
        checkpoint: u32,
    },
    Engines {
        id: PortCommandId,
        set_updates: Option<bool>,
    },
    AgentList {
        id: PortCommandId,
        call: AgentListCall,
    },
    UpdateSession {
        id: PortCommandId,
        session: SessionId,
        patch: SessionPatch,
    },
    DeleteSession {
        id: PortCommandId,
        session: SessionId,
    },
    LoadTranscript {
        id: PortCommandId,
        session: SessionId,
    },
    LoadLastProject {
        id: PortCommandId,
    },
    SaveLastProject {
        root: PathBuf,
    },
    LoadProjectLayout {
        id: PortCommandId,
        root: PathBuf,
    },
    SaveProjectLayout {
        root: PathBuf,
        json: String,
    },
    LoadWorkspace {
        id: PortCommandId,
        project: ProjectId,
    },
    SaveWorkspaces,
    DeleteWorkspace {
        project: ProjectId,
    },
    ListWorkspaces {
        id: PortCommandId,
    },
    CheckRoots {
        id: PortCommandId,
        roots: Vec<(ProjectId, PathBuf)>,
    },
    ProjectActivity {
        id: PortCommandId,
    },
    LoadProjectSeen {
        id: PortCommandId,
    },
    SaveProjectSeen {
        json: String,
    },
    LoadUiState {
        id: PortCommandId,
    },
    SaveUiState {
        json: String,
    },
    FilesSaved {
        project: ProjectId,
    },
    TermOpen {
        id: PortCommandId,
        spec: TermSpec,
    },
    TermClose {
        id: PortCommandId,
        terminal: TermId,
    },
    TermList {
        id: PortCommandId,
        project: ProjectId,
    },
    TermInput {
        id: PortCommandId,
        terminal: TermId,
        data: Vec<u8>,
    },
    TermResize {
        id: PortCommandId,
        terminal: TermId,
        size: TermSize,
    },
    TermSubscribe {
        id: PortCommandId,
        terminal: TermId,
    },
    TermSnapshot {
        id: PortCommandId,
        terminal: TermId,
    },
    Heads {
        id: PortCommandId,
        lead: SessionId,
        call: HeadCall,
    },
    Index {
        id: PortCommandId,
        call: IndexCall,
    },
    View {
        id: PortCommandId,
        call: forge_core::ipc_view::ViewCall,
    },
    SessionLinks {
        id: PortCommandId,
        session: SessionId,
    },
    Act {
        id: PortCommandId,
        action: String,
        input: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    },
    Repo {
        id: PortCommandId,
        request: RepoRequest,
    },
    Approval {
        id: PortCommandId,
        call: ApprovalCall,
    },
    Read {
        id: PortCommandId,
        resource: String,
        params: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    },
    Vault {
        id: PortCommandId,
        call: VaultCall,
    },
    Themes {
        id: PortCommandId,
        call: ThemeCall,
    },
    Library {
        id: PortCommandId,
        call: LibraryCall,
    },
    Plugins {
        id: PortCommandId,
        call: PluginCall,
    },
    Evidence {
        id: PortCommandId,
        call: EvidenceCall,
    },
    Brain {
        id: PortCommandId,
        call: BrainCall,
    },
    Seo {
        id: PortCommandId,
        call: SeoCall,
    },
    Workflow {
        id: PortCommandId,
        call: WorkflowCall,
    },
    Remote {
        id: PortCommandId,
        call: RemoteCall,
    },
    Health {
        id: PortCommandId,
        call: HealthCall,
    },
    Pc {
        id: PortCommandId,
        call: PcCall,
    },
}

impl LinkCommand {
    fn operation(&self) -> PortOperation {
        match self {
            LinkCommand::Stop => PortOperation::OpenProject,
            LinkCommand::OpenProject { .. } => PortOperation::OpenProject,
            LinkCommand::ListProjects { .. } => PortOperation::ListProjects,
            LinkCommand::ListSessions { .. } => PortOperation::ListSessions,
            LinkCommand::CreateSession { .. } | LinkCommand::AssistantOpen { .. } => {
                PortOperation::CreateSession
            }
            LinkCommand::Assistant { .. } => PortOperation::Assistant,
            LinkCommand::AssistantCall { .. } => PortOperation::AssistantCall,
            LinkCommand::StartTurn { .. } => PortOperation::StartTurn,
            LinkCommand::VoicePack { .. } | LinkCommand::Talking { .. } => PortOperation::VoicePack,
            LinkCommand::InterruptTurn { .. } => PortOperation::InterruptTurn,
            LinkCommand::Goal { .. } => PortOperation::Goal,
            LinkCommand::Question { .. } => PortOperation::Question,
            LinkCommand::Handoff { .. } => PortOperation::Handoff,
            LinkCommand::Rewind { .. } => PortOperation::Rewind,
            LinkCommand::Engines { .. } => PortOperation::Engines,
            LinkCommand::AgentList { call, .. } => match call {
                AgentListCall::Read { .. } => PortOperation::ReadAgentOptions,
                AgentListCall::Add(_) => PortOperation::AddAgent,
                AgentListCall::Remove(_) => PortOperation::RemoveAgent,
            },
            LinkCommand::UpdateSession { .. } => PortOperation::UpdateSession,
            LinkCommand::DeleteSession { .. } => PortOperation::DeleteSession,
            LinkCommand::LoadTranscript { .. } => PortOperation::LoadTranscript,
            LinkCommand::LoadLastProject { .. } => PortOperation::LoadLastProject,
            LinkCommand::SaveLastProject { .. } => PortOperation::LoadLastProject,
            LinkCommand::LoadProjectLayout { .. } => PortOperation::LoadProjectLayout,
            LinkCommand::SaveProjectLayout { .. } => PortOperation::SaveProjectLayout,
            LinkCommand::LoadWorkspace { .. } => PortOperation::LoadWorkspace,
            LinkCommand::SaveWorkspaces => PortOperation::SaveWorkspace,
            LinkCommand::DeleteWorkspace { .. } => PortOperation::SaveWorkspace,
            LinkCommand::ListWorkspaces { .. } => PortOperation::ListWorkspaces,
            LinkCommand::CheckRoots { .. } => PortOperation::CheckRoots,
            LinkCommand::ProjectActivity { .. } => PortOperation::ProjectActivity,
            LinkCommand::LoadProjectSeen { .. } => PortOperation::LoadProjectSeen,
            LinkCommand::SaveProjectSeen { .. } => PortOperation::SaveProjectSeen,
            LinkCommand::LoadUiState { .. } => PortOperation::LoadUiState,
            LinkCommand::SaveUiState { .. } => PortOperation::SaveUiState,
            LinkCommand::FilesSaved { .. } => PortOperation::View,
            LinkCommand::TermOpen { .. } => PortOperation::TermOpen,
            LinkCommand::TermClose { .. } => PortOperation::TermClose,
            LinkCommand::TermList { .. } => PortOperation::TermList,
            LinkCommand::TermInput { .. } => PortOperation::TermInput,
            LinkCommand::TermResize { .. } => PortOperation::TermResize,
            LinkCommand::TermSubscribe { .. } => PortOperation::TermSubscribe,
            LinkCommand::TermSnapshot { .. } => PortOperation::TermSnapshot,
            LinkCommand::Heads { .. } => PortOperation::Heads,
            LinkCommand::Repo { .. } => PortOperation::Repo,
            LinkCommand::Index { .. } => PortOperation::Index,
            LinkCommand::View { .. } => PortOperation::View,
            LinkCommand::SessionLinks { .. } => PortOperation::SessionLinks,
            LinkCommand::Act { .. } => PortOperation::Act,
            LinkCommand::Approval { .. } => PortOperation::Approval,
            LinkCommand::Read { .. } => PortOperation::Read,
            LinkCommand::Vault { .. } => PortOperation::Vault,
            LinkCommand::Themes { .. } => PortOperation::Themes,
            LinkCommand::Library { .. } => PortOperation::Library,
            LinkCommand::Plugins { .. } => PortOperation::Plugins,
            LinkCommand::Evidence { .. } => PortOperation::Evidence,
            LinkCommand::Brain { .. } => PortOperation::Brain,
            LinkCommand::Seo { .. } => PortOperation::Seo,
            LinkCommand::Workflow { .. } => PortOperation::Workflow,
            LinkCommand::Remote { .. } => PortOperation::Remote,
            LinkCommand::Health { .. } => PortOperation::Health,
            LinkCommand::Pc { .. } => PortOperation::Pc,
        }
    }

    fn id(&self) -> PortCommandId {
        match self {
            LinkCommand::Stop => PortCommandId(0),
            LinkCommand::OpenProject { id, .. }
            | LinkCommand::ListProjects { id }
            | LinkCommand::ListSessions { id, .. }
            | LinkCommand::CreateSession { id, .. }
            | LinkCommand::Assistant { id, .. }
            | LinkCommand::AssistantOpen { id, .. }
            | LinkCommand::AssistantCall { id, .. }
            | LinkCommand::StartTurn { id, .. }
            | LinkCommand::VoicePack { id, .. }
            | LinkCommand::InterruptTurn { id, .. }
            | LinkCommand::Goal { id, .. }
            | LinkCommand::Question { id, .. }
            | LinkCommand::Handoff { id, .. }
            | LinkCommand::Rewind { id, .. }
            | LinkCommand::UpdateSession { id, .. }
            | LinkCommand::DeleteSession { id, .. }
            | LinkCommand::LoadTranscript { id, .. }
            | LinkCommand::LoadLastProject { id }
            | LinkCommand::LoadProjectLayout { id, .. }
            | LinkCommand::TermOpen { id, .. }
            | LinkCommand::TermClose { id, .. }
            | LinkCommand::TermList { id, .. }
            | LinkCommand::TermInput { id, .. }
            | LinkCommand::TermResize { id, .. }
            | LinkCommand::TermSubscribe { id, .. }
            | LinkCommand::TermSnapshot { id, .. }
            | LinkCommand::Heads { id, .. }
            | LinkCommand::Repo { id, .. }
            | LinkCommand::Index { id, .. }
            | LinkCommand::View { id, .. }
            | LinkCommand::SessionLinks { id, .. }
            | LinkCommand::Act { id, .. }
            | LinkCommand::Approval { id, .. }
            | LinkCommand::Read { id, .. }
            | LinkCommand::Vault { id, .. }
            | LinkCommand::Themes { id, .. }
            | LinkCommand::Library { id, .. }
            | LinkCommand::Plugins { id, .. }
            | LinkCommand::Evidence { id, .. }
            | LinkCommand::Brain { id, .. }
            | LinkCommand::Seo { id, .. }
            | LinkCommand::Workflow { id, .. }
            | LinkCommand::Remote { id, .. }
            | LinkCommand::Health { id, .. }
            | LinkCommand::Pc { id, .. }
            | LinkCommand::AgentList { id, .. }
            | LinkCommand::LoadWorkspace { id, .. }
            | LinkCommand::ListWorkspaces { id }
            | LinkCommand::CheckRoots { id, .. }
            | LinkCommand::ProjectActivity { id }
            | LinkCommand::LoadProjectSeen { id }
            | LinkCommand::LoadUiState { id }
            | LinkCommand::Engines { id, .. } => *id,
            LinkCommand::SaveLastProject { .. }
            | LinkCommand::Talking { .. }
            | LinkCommand::SaveProjectLayout { .. }
            | LinkCommand::SaveProjectSeen { .. }
            | LinkCommand::SaveUiState { .. }
            | LinkCommand::FilesSaved { .. }
            | LinkCommand::DeleteWorkspace { .. }
            | LinkCommand::SaveWorkspaces => PortCommandId(0),
        }
    }
}

struct Outbox {
    events: Mutex<VecDeque<PortEvent>>,
    repaint: Mutex<Option<egui::Context>>,
}

type EventQueue = Arc<Outbox>;

fn push(queue: &EventQueue, event: PortEvent) {
    if let Ok(mut guard) = queue.events.lock() {
        guard.push_back(event);
    }
    // Engine deltas are already coalesced by the daemon at 100 ms, so one request per arrival
    // stays below the 30 Hz repaint ceiling while keeping idle frames at zero.
    if let Ok(ctx) = queue.repaint.lock()
        && let Some(ctx) = ctx.as_ref()
    {
        ctx.request_repaint();
    }
}

fn outcome(
    queue: &EventQueue,
    id: PortCommandId,
    operation: PortOperation,
    result: Result<PortOutcome, String>,
) {
    push(
        queue,
        PortEvent::Command {
            id,
            operation,
            result: result.map_err(|error| one_line(&error)),
        },
    );
}

const SHOWN_ERROR_CHARS: usize = 160;

fn one_line(error: &str) -> String {
    let first = error.lines().next().unwrap_or_default().trim_end();
    if first.chars().count() <= SHOWN_ERROR_CHARS && first.len() == error.trim_end().len() {
        return first.to_owned();
    }
    let mut short: String = first
        .chars()
        .take(SHOWN_ERROR_CHARS)
        .collect::<String>()
        .trim_end()
        .to_owned();
    short.push('…');
    short
}

const LAST_PROJECT_KEY: &str = "ui.last_project_root";
const PROJECT_SEEN_KEY: &str = "ui.project_seen";
const UI_STATE_KEY: &str = "ui.screens";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0))
}

fn read_project_seen(data: &DataDir) -> Option<String> {
    read_ui_kv(data, PROJECT_SEEN_KEY)
}

fn write_project_seen(data: &DataDir, json: &str) {
    write_ui_kv(data, PROJECT_SEEN_KEY, json);
}

fn read_ui_kv(data: &DataDir, key: &str) -> Option<String> {
    use forge_store::Store as _;
    let store = forge_store::SqliteStore::open(&data.db_path())
        .map_err(|err| tracing::warn!("cannot open the store for ui kv: {err}"))
        .ok()?;
    store
        .kv_get(key)
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
}

fn write_ui_kv(data: &DataDir, key: &str, json: &str) {
    use forge_store::Store as _;
    if let Ok(store) = forge_store::SqliteStore::open(&data.db_path())
        && let Err(err) = store.kv_set(key, json)
    {
        tracing::warn!("cannot save {key}: {err}");
    }
}

fn read_last_project(data: &DataDir) -> Option<PathBuf> {
    use forge_store::Store as _;
    let store = forge_store::SqliteStore::open(&data.db_path())
        .map_err(|err| tracing::warn!("cannot open the store for ui kv: {err}"))
        .ok()?;
    store
        .kv_get(LAST_PROJECT_KEY)
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn write_last_project(data: &DataDir, root: &std::path::Path) {
    use forge_store::Store as _;
    if let Ok(store) = forge_store::SqliteStore::open(&data.db_path())
        && let Err(err) = store.kv_set(LAST_PROJECT_KEY, &root.to_string_lossy())
    {
        tracing::warn!("cannot save the last project root: {err}");
    }
}

const TRANSCRIPT_PAGE: usize = 1000;

/// Read one session's stored events on the link thread. The daemon publishes only after
/// appending, so this snapshot plus the live stream has no hole.
fn read_transcript(data: &DataDir, session: SessionId) -> Result<Vec<Event>, String> {
    use forge_store::Store as _;
    let store = forge_store::SqliteStore::open(&data.db_path())
        .map_err(|err| format!("cannot open the store for the transcript: {err}"))?;
    let topic = Topic::session(session);
    let mut after = None;
    let mut events = Vec::new();
    loop {
        let batch = store
            .events_after(after, Some(&topic), TRANSCRIPT_PAGE)
            .map_err(|err| format!("cannot read the transcript: {err}"))?;
        let len = batch.len();
        after = batch.last().map(|event| event.seq);
        events.extend(batch);
        if len < TRANSCRIPT_PAGE {
            break;
        }
    }
    Ok(events)
}

fn layout_key(root: &std::path::Path) -> String {
    format!("ui.project_layout.{}", root.to_string_lossy())
}

fn read_project_layout(data: &DataDir, root: &std::path::Path) -> Option<String> {
    use forge_store::Store as _;
    let store = forge_store::SqliteStore::open(&data.db_path())
        .map_err(|err| tracing::warn!("cannot open the store for ui layout kv: {err}"))
        .ok()?;
    store
        .kv_get(&layout_key(root))
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
}

fn write_project_layout(data: &DataDir, root: &std::path::Path, json: &str) {
    use forge_store::Store as _;
    if let Ok(store) = forge_store::SqliteStore::open(&data.db_path())
        && let Err(err) = store.kv_set(&layout_key(root), json)
    {
        tracing::warn!("cannot save the project layout: {err}");
    }
}

/// Store-kv commands the worker answers locally. These never reach the daemon, and they
/// run on the link thread so SQLite never blocks or races the UI thread.
fn kv_command(saves: &WaitingSaves, command: &LinkCommand) -> Option<(PortCommandId, PortOutcome)> {
    let data = saves.data();
    match command {
        LinkCommand::LoadLastProject { id } => Some((
            *id,
            PortOutcome::LastProjectLoaded {
                root: read_last_project(data),
            },
        )),
        LinkCommand::SaveLastProject { root } => {
            write_last_project(data, root);
            None
        }
        LinkCommand::LoadProjectLayout { id, root } => Some((
            *id,
            PortOutcome::ProjectLayoutLoaded {
                root: root.clone(),
                json: read_project_layout(data, root),
            },
        )),
        LinkCommand::SaveProjectLayout { root, json } => {
            write_project_layout(data, root, json);
            None
        }
        LinkCommand::LoadWorkspace { id, project } => {
            let saved = saves.read(*project);
            let (json, unsaved) = match saved {
                Some((json, unsaved)) => (Some(json), unsaved),
                None => (None, Vec::new()),
            };
            Some((
                *id,
                PortOutcome::WorkspaceLoaded {
                    project: *project,
                    json,
                    unsaved,
                },
            ))
        }
        LinkCommand::SaveWorkspaces => {
            let _ = saves.finish();
            None
        }
        LinkCommand::DeleteWorkspace { project } => {
            if let Err(err) = crate::workspace_files::delete(data, *project) {
                tracing::warn!(%err, "cannot delete a parked workspace");
            }
            None
        }
        LinkCommand::CheckRoots { id, roots } => Some((
            *id,
            PortOutcome::RootsChecked {
                missing: roots
                    .iter()
                    .filter(|(_, root)| !root.is_dir())
                    .map(|(project, _)| *project)
                    .collect(),
            },
        )),
        LinkCommand::ListWorkspaces { id } => Some((
            *id,
            PortOutcome::WorkspacesListed {
                workspaces: crate::workspace_files::homes(data, now_ms()),
            },
        )),
        LinkCommand::LoadProjectSeen { id } => Some((
            *id,
            PortOutcome::ProjectSeenLoaded {
                json: read_project_seen(data),
            },
        )),
        LinkCommand::SaveProjectSeen { json } => {
            write_project_seen(data, json);
            None
        }
        LinkCommand::LoadUiState { id } => Some((
            *id,
            PortOutcome::UiStateLoaded {
                json: read_ui_kv(data, UI_STATE_KEY),
            },
        )),
        LinkCommand::SaveUiState { json } => {
            write_ui_kv(data, UI_STATE_KEY, json);
            None
        }
        _ => None,
    }
}

/// The sessions whose live events the window wants. `None` lets everything through.
/// The worker drops the `session:N` events of every other session before they reach the UI
/// queue, so agents working in a project the window is not showing cost it no repaints. Every
/// other topic passes. A head created under a lead the window follows is admitted by its
/// `heads:` event, ahead of the window's own update, so its first lines are not lost.
#[derive(Default)]
struct Interest(Mutex<Option<std::collections::HashSet<i64>>>);

impl Interest {
    fn set(&self, sessions: Option<Vec<SessionId>>) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = sessions.map(|sessions| sessions.into_iter().map(|s| s.0).collect());
        }
    }

    fn admit(&self, event: &Event) -> bool {
        if event.kind == forge_core::surface::pc::HUB_CHANGED {
            return true;
        }
        let Ok(mut guard) = self.0.lock() else {
            return true;
        };
        let Some(wanted) = guard.as_mut() else {
            return true;
        };
        let topic = event.topic.as_str();
        if let Some(session) = topic.strip_prefix("session:") {
            return session
                .parse::<i64>()
                .map_or(true, |session| wanted.contains(&session));
        }
        if let Some(lead) = topic.strip_prefix("heads:")
            && lead.parse::<i64>().is_ok_and(|lead| wanted.contains(&lead))
            && event.payload.get("t").and_then(serde_json::Value::as_str) == Some("created")
            && let Some(head_session) = event
                .payload
                .pointer("/head/session")
                .and_then(serde_json::Value::as_i64)
        {
            wanted.insert(head_session);
        }
        true
    }
}

pub struct AgentLink {
    tx: mpsc::UnboundedSender<LinkCommand>,
    queue: EventQueue,
    next_command: AtomicU64,
    thread: Option<JoinHandle<()>>,
    exit: crate::link_stop::LinkExit,
    interest: Arc<Interest>,
    saves: Arc<WaitingSaves>,
}

impl AgentLink {
    /// Connect to the daemon of `data` in the background. The constructor returns immediately.
    pub fn connect(data: &DataDir) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let queue: EventQueue = Arc::new(Outbox {
            events: Mutex::new(VecDeque::new()),
            repaint: Mutex::new(None),
        });
        let thread_queue = Arc::clone(&queue);
        let interest = Arc::new(Interest::default());
        let thread_interest = Arc::clone(&interest);
        let saves = Arc::new(WaitingSaves::new(data.clone()));
        let thread_saves = Arc::clone(&saves);
        let (exit, thread_end) = crate::link_stop::pair();
        let thread = std::thread::Builder::new()
            .name("agent-link".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .build();
                let Ok(runtime) = runtime else {
                    push(
                        &thread_queue,
                        PortEvent::Connection(PortConnection::Failed {
                            message: "cannot start the agent-link runtime".to_owned(),
                        }),
                    );
                    return;
                };
                thread_end.run_to_end(
                    runtime,
                    worker(thread_saves, rx, thread_queue, thread_interest),
                );
            });
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(err) => {
                push(
                    &queue,
                    PortEvent::Connection(PortConnection::Failed {
                        message: format!("cannot start the agent-link thread: {err}"),
                    }),
                );
                None
            }
        };
        Self {
            tx,
            queue,
            next_command: AtomicU64::new(0),
            thread,
            exit,
            interest,
            saves,
        }
    }

    /// Give the worker the egui context once the window exists. Events arriving before this are
    /// still queued; afterwards every arrival wakes the UI without polling.
    pub fn set_repaint_context(&self, ctx: egui::Context) {
        if let Ok(mut repaint) = self.queue.repaint.lock() {
            *repaint = Some(ctx);
        }
    }

    fn issue(&self, command: impl FnOnce(PortCommandId) -> LinkCommand) -> PortCommandId {
        let id = PortCommandId(self.next_command.fetch_add(1, Ordering::SeqCst) + 1);
        let command = command(id);
        let operation = command.operation();
        if self.tx.send(command).is_err() {
            outcome(
                &self.queue,
                id,
                operation,
                Err("the daemon link is stopped".to_owned()),
            );
        }
        id
    }
}

impl Drop for AgentLink {
    fn drop(&mut self) {
        let _ = self.tx.send(LinkCommand::Stop);
        if let Some(thread) = self.thread.take() {
            self.exit.finish(thread);
        }
    }
}

impl AgentPort for AgentLink {
    fn open_project(&mut self, root: PathBuf) -> PortCommandId {
        self.issue(|id| LinkCommand::OpenProject { id, root })
    }

    fn list_projects(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::ListProjects { id })
    }

    fn list_sessions(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(|id| LinkCommand::ListSessions { id, project })
    }

    fn create_session(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(|id| LinkCommand::CreateSession { id, project })
    }

    fn assistant(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(|id| LinkCommand::Assistant { id, project })
    }

    fn assistant_open(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(|id| LinkCommand::AssistantOpen { id, project })
    }

    fn assistant_call(&mut self, call: SessionCall) -> PortCommandId {
        self.issue(|id| LinkCommand::AssistantCall { id, call })
    }

    fn start_turn(&mut self, start: StartTurn) -> PortCommandId {
        self.issue(|id| LinkCommand::StartTurn {
            id,
            start,
            spoken: false,
        })
    }

    fn start_spoken_turn(&mut self, start: StartTurn) -> PortCommandId {
        self.issue(|id| LinkCommand::StartTurn {
            id,
            start,
            spoken: true,
        })
    }

    fn voice_pack(&mut self, call: VoicePackCall) -> PortCommandId {
        self.issue(|id| LinkCommand::VoicePack { id, call })
    }

    fn interrupt_turn(&mut self, turn: TurnId) -> PortCommandId {
        self.issue(|id| LinkCommand::InterruptTurn { id, turn })
    }

    fn goal(&mut self, session: SessionId, call: SessionCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Goal { id, session, call })
    }

    fn question(&mut self, session: SessionId, call: SessionCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Question { id, session, call })
    }

    fn handoff(&mut self, spec: HandoffSpec) -> PortCommandId {
        self.issue(|id| LinkCommand::Handoff { id, spec })
    }

    fn rewind(&mut self, session: SessionId, checkpoint: u32) -> PortCommandId {
        self.issue(|id| LinkCommand::Rewind {
            id,
            session,
            checkpoint,
        })
    }

    fn engines(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::Engines {
            id,
            set_updates: None,
        })
    }

    fn set_model_updates(&mut self, on: bool) -> PortCommandId {
        self.issue(|id| LinkCommand::Engines {
            id,
            set_updates: Some(on),
        })
    }

    fn read_agent_options(&mut self, agent: AgentId, project: Option<ProjectId>) -> PortCommandId {
        self.issue(|id| LinkCommand::AgentList {
            id,
            call: AgentListCall::Read { agent, project },
        })
    }

    fn add_agent(&mut self, agent: UserAgent) -> PortCommandId {
        self.issue(|id| LinkCommand::AgentList {
            id,
            call: AgentListCall::Add(agent),
        })
    }

    fn remove_agent(&mut self, agent: AgentId) -> PortCommandId {
        self.issue(|id| LinkCommand::AgentList {
            id,
            call: AgentListCall::Remove(agent),
        })
    }

    fn update_session(&mut self, session: SessionId, patch: SessionPatch) -> PortCommandId {
        self.issue(|id| LinkCommand::UpdateSession { id, session, patch })
    }

    fn delete_session(&mut self, session: SessionId) -> PortCommandId {
        self.issue(|id| LinkCommand::DeleteSession { id, session })
    }

    fn load_transcript(&mut self, session: SessionId) -> PortCommandId {
        self.issue(|id| LinkCommand::LoadTranscript { id, session })
    }

    fn load_last_project(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::LoadLastProject { id })
    }

    fn save_last_project(&mut self, root: PathBuf) {
        let _ = self.tx.send(LinkCommand::SaveLastProject { root });
    }

    fn load_project_layout(&mut self, root: PathBuf) -> PortCommandId {
        self.issue(|id| LinkCommand::LoadProjectLayout { id, root })
    }

    fn save_project_layout(&mut self, root: PathBuf, json: String) {
        let _ = self.tx.send(LinkCommand::SaveProjectLayout { root, json });
    }

    fn load_workspace(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(|id| LinkCommand::LoadWorkspace { id, project })
    }

    fn save_workspace(&mut self, project: ProjectId, json: String, unsaved: Vec<(u32, String)>) {
        self.saves.put(project, json, unsaved);
        let _ = self.tx.send(LinkCommand::SaveWorkspaces);
    }

    fn finish_workspace_saves(&mut self) -> Result<(), String> {
        self.saves.finish()
    }

    fn read_workspace_now(&mut self, project: ProjectId) -> Option<(String, Vec<(u32, String)>)> {
        self.saves.read(project)
    }

    fn delete_workspace(&mut self, project: ProjectId) {
        self.saves.forget(project);
        let _ = self.tx.send(LinkCommand::DeleteWorkspace { project });
    }

    fn list_workspaces(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::ListWorkspaces { id })
    }

    fn check_roots(&mut self, roots: Vec<(ProjectId, PathBuf)>) -> PortCommandId {
        self.issue(|id| LinkCommand::CheckRoots { id, roots })
    }

    fn project_activity(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::ProjectActivity { id })
    }

    fn load_project_seen(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::LoadProjectSeen { id })
    }

    fn talking(&mut self, talk: TalkState) {
        let _ = self.tx.send(LinkCommand::Talking { talk });
    }

    fn save_project_seen(&mut self, json: String) {
        let _ = self.tx.send(LinkCommand::SaveProjectSeen { json });
    }

    fn load_ui_state(&mut self) -> PortCommandId {
        self.issue(|id| LinkCommand::LoadUiState { id })
    }

    fn save_ui_state(&mut self, json: String) {
        let _ = self.tx.send(LinkCommand::SaveUiState { json });
    }

    fn files_saved(&mut self, project: ProjectId) {
        let _ = self.tx.send(LinkCommand::FilesSaved { project });
    }

    fn set_event_interest(&mut self, sessions: Option<Vec<SessionId>>) {
        self.interest.set(sessions);
    }

    fn term_open(&mut self, spec: TermSpec) -> PortCommandId {
        self.issue(|id| LinkCommand::TermOpen { id, spec })
    }

    fn term_close(&mut self, terminal: TermId) -> PortCommandId {
        self.issue(|id| LinkCommand::TermClose { id, terminal })
    }

    fn term_list(&mut self, project: ProjectId) -> PortCommandId {
        self.issue(|id| LinkCommand::TermList { id, project })
    }

    fn term_input(&mut self, terminal: TermId, data: Vec<u8>) -> PortCommandId {
        self.issue(|id| LinkCommand::TermInput { id, terminal, data })
    }

    fn term_resize(&mut self, terminal: TermId, size: TermSize) -> PortCommandId {
        self.issue(|id| LinkCommand::TermResize { id, terminal, size })
    }

    fn term_subscribe(&mut self, terminal: TermId) -> PortCommandId {
        self.issue(|id| LinkCommand::TermSubscribe { id, terminal })
    }

    fn term_snapshot(&mut self, terminal: TermId) -> PortCommandId {
        self.issue(|id| LinkCommand::TermSnapshot { id, terminal })
    }

    fn head_call(&mut self, lead: SessionId, call: HeadCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Heads { id, lead, call })
    }

    fn repo(&mut self, request: RepoRequest) -> PortCommandId {
        self.issue(|id| LinkCommand::Repo { id, request })
    }

    fn index_call(&mut self, call: IndexCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Index { id, call })
    }

    fn view_call(&mut self, call: forge_core::ipc_view::ViewCall) -> PortCommandId {
        self.issue(|id| LinkCommand::View { id, call })
    }

    fn session_links(&mut self, session: SessionId) -> PortCommandId {
        self.issue(|id| LinkCommand::SessionLinks { id, session })
    }

    fn act(
        &mut self,
        action: &str,
        input: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    ) -> PortCommandId {
        let action = action.to_owned();
        self.issue(|id| LinkCommand::Act {
            id,
            action,
            input,
            person,
        })
    }

    fn approval(&mut self, call: ApprovalCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Approval { id, call })
    }

    fn read(
        &mut self,
        resource: &str,
        params: serde_json::Value,
        person: forge_core::ipc::PersonTarget,
    ) -> PortCommandId {
        let resource = resource.to_owned();
        let params = forge_ui::agent::port::json_params(params);
        self.issue(|id| LinkCommand::Read {
            id,
            resource,
            params,
            person,
        })
    }

    fn vault(&mut self, call: VaultCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Vault { id, call })
    }

    fn plugins(&mut self, call: PluginCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Plugins { id, call })
    }

    fn evidence(&mut self, call: EvidenceCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Evidence { id, call })
    }

    fn brain(&mut self, call: BrainCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Brain { id, call })
    }

    fn seo(&mut self, call: SeoCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Seo { id, call })
    }

    fn workflow(&mut self, call: WorkflowCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Workflow { id, call })
    }

    fn remote(&mut self, call: RemoteCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Remote { id, call })
    }

    fn health(&mut self, call: HealthCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Health { id, call })
    }

    fn pc(&mut self, call: PcCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Pc { id, call })
    }

    fn themes(&mut self, call: ThemeCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Themes { id, call })
    }

    fn library(&mut self, call: LibraryCall) -> PortCommandId {
        self.issue(|id| LinkCommand::Library { id, call })
    }

    fn drain_events(&mut self, budget: Duration) -> Vec<PortEvent> {
        let deadline = Instant::now() + budget;
        let mut out = Vec::new();
        while out.len() < DRAIN_MAX_EVENTS && Instant::now() < deadline {
            let event = self
                .queue
                .events
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front());
            let Some(event) = event else { break };
            out.push(event);
        }
        out
    }
}

async fn connect_pair(data: &DataDir) -> Result<(Client, Client), String> {
    let commands = Client::connect(data, "forge-ui-agent")
        .await
        .map_err(|e| e.to_string())?;
    let events = Client::connect(data, "forge-ui-events")
        .await
        .map_err(|e| e.to_string())?;
    Ok((commands, events))
}

async fn worker(
    saves: Arc<WaitingSaves>,
    mut rx: mpsc::UnboundedReceiver<LinkCommand>,
    queue: EventQueue,
    interest: Arc<Interest>,
) {
    let data = saves.data().clone();
    push(&queue, PortEvent::Connection(PortConnection::Connecting));
    // The store keeps seqs monotonic across daemon restarts. The first subscription starts
    // at the daemon's present tail: old history loads explicitly per selected session, while
    // the stream carries only new events. A reconnect continues where this link's stream ended.
    let mut last_seq = None;
    let mut offline_save = Instant::now();
    loop {
        let pair = connect_pair(&data).await;
        let (commands, mut events) = match pair {
            Ok(pair) => pair,
            Err(err) => {
                push(
                    &queue,
                    PortEvent::Connection(PortConnection::Failed { message: err }),
                );
                if Instant::now() >= offline_save {
                    let _ = saves.finish();
                    offline_save = Instant::now() + OFFLINE_SAVE_EVERY;
                }
                tokio::time::sleep(CONNECT_RETRY).await;
                continue;
            }
        };
        let pid = commands.daemon_pid();
        push(
            &queue,
            PortEvent::Connection(PortConnection::Connected { pid }),
        );
        if last_seq.is_none() {
            match commands.status().await {
                Ok(status) => last_seq = status.last_seq,
                Err(err) => {
                    push(
                        &queue,
                        PortEvent::Connection(PortConnection::Failed {
                            message: format!("daemon status failed: {err}"),
                        }),
                    );
                    continue;
                }
            }
        }
        if let Err(err) = events.subscribe(last_seq, None).await {
            push(
                &queue,
                PortEvent::Connection(PortConnection::Failed {
                    message: format!("event subscription failed: {err}"),
                }),
            );
            continue;
        }
        if let Err(err) = commands.approval(ApprovalCall::Watch).await {
            tracing::warn!(%err, "approval watch failed");
        }
        let commands = Arc::new(commands);
        let term_input = spawn_term_writer(Arc::clone(&commands), Arc::clone(&queue));
        let session_saves = spawn_session_writer(Arc::clone(&commands), Arc::clone(&queue));
        loop {
            tokio::select! {
                command = rx.recv() => {
                    let Some(command) = command else { return };
                    if matches!(command, LinkCommand::Stop) { return; }
                    if let LinkCommand::TermInput { id, terminal, data } = command {
                        // Keystrokes go through one ordered writer, never one task per key.
                        let _ = term_input.send((id, terminal, data));
                        continue;
                    }
                    if keeps_order(&command) {
                        let _ = session_saves.send(command);
                        continue;
                    }
                    if let LinkCommand::FilesSaved { project } = command {
                        let client = Arc::clone(&commands);
                        tokio::spawn(async move {
                            if let Err(err) = client.editor(EditorCall::Saved { project }).await {
                                tracing::warn!(%err, "the service was not told about a saved file");
                            }
                        });
                        continue;
                    }
                    if let LinkCommand::LoadTranscript { id, session } = &command {
                        let result = read_transcript(&data, *session)
                            .map(|events| PortOutcome::TranscriptLoaded { session: *session, events });
                        outcome(&queue, *id, PortOperation::LoadTranscript, result);
                        continue;
                    }
                    if let LinkCommand::TermSubscribe { id, terminal } = command {
                        spawn_term_subscribe(data.clone(), id, terminal, Arc::clone(&queue));
                        continue;
                    }
                    if let Some((id, port_outcome)) = kv_command(&saves, &command) {
                        let operation = command.operation();
                        outcome(&queue, id, operation, Ok(port_outcome));
                    } else if !matches!(
                        command,
                        LinkCommand::SaveLastProject { .. }
                            | LinkCommand::SaveProjectLayout { .. }
                            | LinkCommand::SaveProjectSeen { .. }
                            | LinkCommand::SaveUiState { .. }
                            | LinkCommand::SaveWorkspaces
                            | LinkCommand::DeleteWorkspace { .. }
                    ) {
                        spawn_command(Arc::clone(&commands), command, Arc::clone(&queue));
                    }
                }
                event = events.next_event() => {
                    match event {
                        Ok((_, event)) => {
                            last_seq = Some(event.seq);
                            if interest.admit(&event) {
                                push(&queue, PortEvent::Daemon(event));
                            }
                        }
                        Err(err) => {
                            push(&queue, PortEvent::Connection(PortConnection::Failed {
                                message: format!("daemon event stream ended: {err}"),
                            }));
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// The single writer for terminal input. Keys reach the shell in the order they were typed;
/// input already queued for the same terminal is sent as one write. Only failures report back.
fn spawn_term_writer(
    client: Arc<Client>,
    queue: EventQueue,
) -> tokio::sync::mpsc::UnboundedSender<(PortCommandId, TermId, Vec<u8>)> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(PortCommandId, TermId, Vec<u8>)>();
    tokio::spawn(async move {
        let mut held: Option<(PortCommandId, TermId, Vec<u8>)> = None;
        loop {
            let next = match held.take() {
                Some(item) => item,
                None => match rx.recv().await {
                    Some(item) => item,
                    None => return,
                },
            };
            let (id, terminal, mut data) = next;
            while let Ok(more) = rx.try_recv() {
                if more.1 == terminal {
                    data.extend_from_slice(&more.2);
                } else {
                    held = Some(more);
                    break;
                }
            }
            if let Err(err) = client.term_input(terminal, data).await {
                tracing::warn!(%err, "terminal input failed");
                outcome(&queue, id, PortOperation::TermInput, Err(err.to_string()));
            }
        }
    });
    tx
}

/// One terminal subscription owns one daemon connection, so streamed output never shares a
/// request/response channel with ordinary commands.
fn spawn_term_subscribe(data: DataDir, id: PortCommandId, terminal: TermId, queue: EventQueue) {
    tokio::spawn(async move {
        let attached = async {
            let client = Client::connect(&data, "forge-ui-terminal")
                .await
                .map_err(|err| err.to_string())?;
            let (_sub, next_seq, data) = client
                .term_subscribe(terminal)
                .await
                .map_err(|err| err.to_string())?;
            Ok::<_, String>((client, next_seq, data))
        };
        let (mut client, next_seq, data) = match attached.await {
            Ok(attached) => attached,
            Err(err) => {
                outcome(&queue, id, PortOperation::TermSubscribe, Err(err));
                return;
            }
        };
        outcome(
            &queue,
            id,
            PortOperation::TermSubscribe,
            Ok(PortOutcome::TerminalSubscribed {
                terminal,
                next_seq,
                data,
            }),
        );
        loop {
            match client.next_term_event().await {
                Ok((
                    _,
                    TermStream::Data {
                        terminal,
                        seq,
                        data,
                    },
                )) => {
                    push(
                        &queue,
                        PortEvent::TerminalData {
                            terminal,
                            seq,
                            data,
                        },
                    );
                }
                Ok((_, TermStream::Dropped { terminal })) => {
                    push(&queue, PortEvent::TerminalDropped { terminal });
                    break;
                }
                Err(_) => {
                    push(&queue, PortEvent::TerminalDropped { terminal });
                    break;
                }
            }
        }
    });
}

fn spawn_command(client: Arc<Client>, command: LinkCommand, queue: EventQueue) {
    tokio::spawn(run_command(client, command, queue));
}

fn keeps_order(command: &LinkCommand) -> bool {
    match command {
        LinkCommand::UpdateSession { .. }
        | LinkCommand::StartTurn { .. }
        | LinkCommand::Talking { .. } => true,
        LinkCommand::Act { action, .. } => {
            matches!(action.as_str(), APPROVAL_RULE_ADD | APPROVAL_RULE_REMOVE)
        }
        _ => false,
    }
}

fn spawn_session_writer(
    client: Arc<Client>,
    queue: EventQueue,
) -> mpsc::UnboundedSender<LinkCommand> {
    let (tx, mut rx) = mpsc::unbounded_channel::<LinkCommand>();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            run_command(Arc::clone(&client), command, Arc::clone(&queue)).await;
        }
    });
    tx
}

async fn run_command(client: Arc<Client>, command: LinkCommand, queue: EventQueue) {
    if let LinkCommand::Talking { talk } = command {
        if let Err(err) = client.talking(talk).await {
            tracing::warn!(%err, "the service was not told about the conversation");
        }
        return;
    }
    let id = command.id();
    let operation = command.operation();
    {
        let started = std::time::Instant::now();
        let result = match command {
            LinkCommand::Stop => unreachable!("stop is handled by the worker"),
            LinkCommand::OpenProject { root, .. } => client
                .open_project(root)
                .await
                .map(|(project, branch)| PortOutcome::ProjectOpened { project, branch })
                .map_err(|e| e.to_string()),
            LinkCommand::ListProjects { .. } => client
                .list_projects()
                .await
                .map(|projects| PortOutcome::ProjectsListed { projects })
                .map_err(|e| e.to_string()),
            LinkCommand::ProjectActivity { .. } => client
                .project_activity()
                .await
                .map(|(rows, names)| PortOutcome::ProjectActivity { rows, names })
                .map_err(|e| e.to_string()),
            LinkCommand::ListSessions { project, .. } => client
                .list_sessions(project)
                .await
                .map(|sessions| PortOutcome::SessionsListed { project, sessions })
                .map_err(|e| e.to_string()),
            LinkCommand::CreateSession { project, .. } => client
                .create_session(project)
                .await
                .map(|session| PortOutcome::SessionCreated { session })
                .map_err(|e| e.to_string()),
            LinkCommand::Assistant { project, .. } => client
                .session(SessionCall::Assistant { project })
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::Assistant(view) => Ok(PortOutcome::Assistant { project, view }),
                    SessionReply::Refused(err) => Err(err.to_string()),
                    other => Err(format!("unexpected session reply: {other:?}")),
                }),
            LinkCommand::AssistantCall { call, .. } => client
                .session(call)
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::Refused(err) => Err(err.to_string()),
                    reply => Ok(PortOutcome::AssistantReply {
                        reply: Box::new(reply),
                    }),
                }),
            LinkCommand::AssistantOpen { project, .. } => client
                .session(SessionCall::AssistantOpen { project })
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::AssistantOpened(session) => {
                        Ok(PortOutcome::SessionCreated { session: *session })
                    }
                    SessionReply::Refused(err) => Err(err.to_string()),
                    other => Err(format!("unexpected session reply: {other:?}")),
                }),
            LinkCommand::StartTurn { start, spoken, .. } => {
                let started = if spoken {
                    client.start_spoken_turn(start).await
                } else {
                    client.start_turn(start).await
                };
                started
                    .map(|turn| PortOutcome::TurnStarted { turn })
                    .map_err(|e| e.to_string())
            }
            LinkCommand::VoicePack { call, .. } => client
                .voice_pack(call)
                .await
                .map(|view| PortOutcome::VoicePack { view })
                .map_err(|e| e.to_string()),
            LinkCommand::InterruptTurn { turn, .. } => client
                .interrupt_turn(turn)
                .await
                .map(|()| PortOutcome::TurnInterrupted { turn })
                .map_err(|e| e.to_string()),
            LinkCommand::Goal { session, call, .. } => client
                .session(call)
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::Goal(goal) => Ok(PortOutcome::GoalDone { session, goal }),
                    SessionReply::Refused(err) => Err(err.to_string()),
                    other => Err(format!("unexpected session reply: {other:?}")),
                }),
            LinkCommand::Handoff { spec, .. } => client
                .session(SessionCall::Handoff(spec))
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::HandedOff { to, .. } => Ok(PortOutcome::HandedOff { to }),
                    SessionReply::Refused(err) => Err(err.to_string()),
                    other => Err(format!("unexpected session reply: {other:?}")),
                }),
            LinkCommand::Question { session, call, .. } => client
                .session(call)
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::Question(question) => {
                        Ok(PortOutcome::QuestionDone { session, question })
                    }
                    SessionReply::QuestionAnswered { .. } => Ok(PortOutcome::QuestionDone {
                        session,
                        question: None,
                    }),
                    SessionReply::Refused(err) => Err(err.to_string()),
                    other => Err(format!("unexpected session reply: {other:?}")),
                }),
            LinkCommand::Rewind {
                session,
                checkpoint,
                ..
            } => client
                .rewind(session, checkpoint)
                .await
                .map(|()| PortOutcome::Rewound {
                    session,
                    checkpoint,
                })
                .map_err(|e| e.to_string()),
            LinkCommand::Engines { set_updates, .. } => match set_updates {
                Some(on) => client.set_model_updates(on).await,
                None => client.engine_list().await,
            }
            .map(|(engines, model_updates)| PortOutcome::Engines {
                engines,
                model_updates,
            })
            .map_err(|e| e.to_string()),
            LinkCommand::AgentList { call, .. } => match call {
                AgentListCall::Read { agent, project } => {
                    client.read_agent_options(agent, project).await
                }
                AgentListCall::Add(agent) => client.add_agent(agent).await,
                AgentListCall::Remove(agent) => client.remove_agent(agent).await,
            }
            .map(|(engines, model_updates)| PortOutcome::Engines {
                engines,
                model_updates,
            })
            .map_err(|e| e.to_string()),
            LinkCommand::UpdateSession { session, patch, .. } => client
                .update_session(session, patch)
                .await
                .map(|session| PortOutcome::SessionUpdated { session })
                .map_err(|e| e.to_string()),
            LinkCommand::DeleteSession { session, .. } => client
                .delete_session(session)
                .await
                .map(|()| PortOutcome::SessionDeleted { session })
                .map_err(|e| e.to_string()),
            LinkCommand::TermOpen { spec, .. } => client
                .term_open(spec)
                .await
                .map(|terminal| PortOutcome::TerminalOpened { terminal })
                .map_err(|e| e.to_string()),
            LinkCommand::TermClose { terminal, .. } => client
                .term_close(terminal)
                .await
                .map(|()| PortOutcome::TerminalClosed { terminal })
                .map_err(|e| e.to_string()),
            LinkCommand::TermList { project, .. } => client
                .term_list(project)
                .await
                .map(|terminals| PortOutcome::TerminalsListed { project, terminals })
                .map_err(|e| e.to_string()),
            LinkCommand::TermInput { terminal, data, .. } => client
                .term_input(terminal, data)
                .await
                .map(|()| PortOutcome::TerminalWritten { terminal })
                .map_err(|e| e.to_string()),
            LinkCommand::TermResize { terminal, size, .. } => client
                .term_resize(terminal, size)
                .await
                .map(|()| PortOutcome::TerminalResized { terminal })
                .map_err(|e| e.to_string()),
            LinkCommand::TermSnapshot { terminal, .. } => client
                .term_snapshot(terminal)
                .await
                .map(|(next_seq, data)| PortOutcome::TerminalSnapshot {
                    terminal,
                    next_seq,
                    data,
                })
                .map_err(|e| e.to_string()),
            LinkCommand::Heads { lead, call, .. } => client
                .heads(None, Some(lead), call)
                .await
                .map(|reply| PortOutcome::Heads { lead, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Repo { request, .. } => client
                .repo(request.clone())
                .await
                .map(|reply| PortOutcome::Repo { request, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Index { call, .. } => client
                .index(call.clone())
                .await
                .map(|reply| PortOutcome::Index {
                    call: call.clone(),
                    reply,
                })
                .map_err(|e| e.to_string()),
            LinkCommand::View { call, .. } => client
                .view(call.clone())
                .await
                .map(|reply| PortOutcome::View {
                    call: Box::new(call),
                    reply: Box::new(reply),
                })
                .map_err(|e| e.to_string()),
            LinkCommand::SessionLinks { session, .. } => client
                .session(SessionCall::Transcript {
                    session,
                    before: None,
                    turns: 1,
                    full_turn: None,
                    from: None,
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| match reply {
                    SessionReply::Transcript(page) => Ok(PortOutcome::SessionLinks {
                        session,
                        links: page.links,
                    }),
                    other => Err(format!("unexpected session reply: {other:?}")),
                }),
            LinkCommand::Act {
                action,
                input,
                person,
                ..
            } => client
                .act_on(None, Some(person), &action, input)
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| {
                    reply
                        .map(|outcome| PortOutcome::Acted {
                            action: action.clone(),
                            outcome,
                        })
                        .map_err(|err| forge_ui::agent::port::refusal_text(&err))
                }),
            LinkCommand::Approval { call, .. } => client
                .approval(call.clone())
                .await
                .map(|reply| PortOutcome::Approval { call, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Read {
                resource,
                params,
                person,
                ..
            } => client
                .read_on(None, Some(person), &resource, params)
                .await
                .map_err(|e| e.to_string())
                .and_then(|reply| {
                    reply
                        .map(|outcome| PortOutcome::Read {
                            resource: resource.clone(),
                            outcome,
                        })
                        .map_err(|err| forge_ui::agent::port::refusal_text(&err))
                }),
            LinkCommand::Vault { call, .. } => {
                tracing::debug!(
                    call = forge_ui::agent::port::vault_op_name(&call),
                    "vault call"
                );
                client
                    .vault(call)
                    .await
                    .map(|reply| PortOutcome::Vault { reply })
                    .map_err(|e| e.to_string())
            }
            LinkCommand::Themes { call, .. } => client
                .themes(call)
                .await
                .map(|reply| PortOutcome::Themes { reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Library { call, .. } => client
                .library(call)
                .await
                .map(|reply| PortOutcome::Library {
                    reply: Box::new(reply),
                })
                .map_err(|e| e.to_string()),
            LinkCommand::Plugins { call, .. } => client
                .plugins(call.clone())
                .await
                .map(|reply| PortOutcome::Plugins { call, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Evidence { call, .. } => client
                .evidence(call.clone())
                .await
                .map(|reply| PortOutcome::Evidence { call, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Brain { call, .. } => client
                .brain(call.clone())
                .await
                .map(|reply| PortOutcome::Brain { call, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Seo { call, .. } => client
                .seo(call.clone())
                .await
                .map(|reply| PortOutcome::Seo { call, reply })
                .map_err(|e| e.to_string()),
            LinkCommand::Workflow { call, .. } => client
                .workflow(call.clone())
                .await
                .map(|reply| PortOutcome::Workflow {
                    call: Box::new(call),
                    reply: Box::new(reply),
                })
                .map_err(|e| e.to_string()),
            LinkCommand::Remote { call, .. } => client
                .remote(call.clone())
                .await
                .map(|reply| PortOutcome::Remote {
                    call,
                    reply: Box::new(reply),
                })
                .map_err(|e| e.to_string()),
            LinkCommand::Pc { call, .. } => client
                .pc(call.clone())
                .await
                .map(|reply| PortOutcome::Pc {
                    call,
                    reply: Box::new(reply),
                })
                .map_err(|e| e.to_string()),
            LinkCommand::Health { call, .. } => client
                .health(call.clone())
                .await
                .map(|reply| PortOutcome::Health {
                    call,
                    reply: Box::new(reply),
                })
                .map_err(|e| e.to_string()),
            LinkCommand::LoadTranscript { .. }
            | LinkCommand::LoadLastProject { .. }
            | LinkCommand::SaveLastProject { .. }
            | LinkCommand::LoadProjectLayout { .. }
            | LinkCommand::SaveProjectLayout { .. }
            | LinkCommand::LoadWorkspace { .. }
            | LinkCommand::SaveWorkspaces
            | LinkCommand::DeleteWorkspace { .. }
            | LinkCommand::ListWorkspaces { .. }
            | LinkCommand::CheckRoots { .. }
            | LinkCommand::LoadProjectSeen { .. }
            | LinkCommand::SaveProjectSeen { .. }
            | LinkCommand::LoadUiState { .. }
            | LinkCommand::SaveUiState { .. }
            | LinkCommand::FilesSaved { .. }
            | LinkCommand::Talking { .. }
            | LinkCommand::TermSubscribe { .. } => {
                unreachable!("store-backed commands are answered by the worker")
            }
        };
        crate::perf::log_request(&operation, started.elapsed());
        if let Err(error) = &result {
            tracing::warn!(?operation, %error, "daemon request failed");
        }
        outcome(&queue, id, operation, result);
    }
}
