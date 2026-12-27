use super::{
    approval, artifacts, assistant, bench, brain, browser, compact, editor, engines, evidence,
    goal, grants, handoff, heads, health, index, info, ledger, library, mcp, pc, planner, plugins,
    projects, question, remote, repo, retry, seo, sessions, settings, terminal, themes, vault,
    verify, view, workflows,
};
use crate::browser::describe;
use crate::hydra::{HeadCall, McpCap};
use crate::index::IndexCall;
use crate::ipc::Request;
use crate::ipc_brain::BrainCall;
use crate::ipc_browser::{BrowserAdmin, BrowserRequest};
use crate::ipc_editor::{EditorCall, FileOp};
use crate::ipc_m8::McpCall;
use crate::ipc_repo::{RepoRequest, StageOp};
use crate::ipc_session::SessionCall;
use crate::ipc_settings::SettingsCall;
use crate::ipc_term::TermRequest;
use crate::voice_pack::VoicePackCall;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    Action(&'static str),
    Resource(&'static str),
    NativeTool(&'static str),
    LaterAction(&'static str),
    LaterResource(&'static str),
    NotForAgents(NotForAgents),
    Door,
    Dynamic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotForAgents {
    Transport,
    WindowHost,
    LiveStream,
    PeopleOnly,
    Admin,
    Install,
    Desktop,
    UserTabs,
    FileTools,
}

impl NotForAgents {
    pub fn reason(self) -> &'static str {
        match self {
            NotForAgents::Transport => "IPC plumbing",
            NotForAgents::WindowHost => "the Forge window's own link to the daemon",
            NotForAgents::LiveStream => "a live stream for the window, not a call",
            NotForAgents::PeopleOnly => "the user's controls over agents",
            NotForAgents::Admin => "network or permission switch; people only",
            NotForAgents::Install => {
                "the window's install preview; an agent asks with index.install (rule 3)"
            }
            NotForAgents::Desktop => "opens the OS file manager",
            NotForAgents::UserTabs => "agents use their own tab through browser_*",
            NotForAgents::FileTools => "agents read files and git objects with their own tools",
        }
    }
}

pub fn later_ids() -> Vec<&'static str> {
    [
        projects::LATER,
        sessions::LATER,
        engines::LATER,
        heads::LATER,
        repo::LATER,
        terminal::LATER,
        index::LATER,
        browser::LATER,
        editor::LATER,
        ledger::LATER,
        handoff::LATER,
        compact::LATER,
        goal::LATER,
        question::LATER,
        retry::LATER,
        settings::LATER,
        grants::LATER,
        grants::RULES_LATER,
        themes::LATER,
        mcp::LATER,
        vault::LATER,
        library::LATER,
        planner::LATER,
        verify::LATER,
        info::LATER,
        plugins::LATER,
        artifacts::LATER,
        evidence::LATER,
        seo::LATER,
        workflows::LATER,
        remote::LATER,
        health::LATER,
        pc::LATER,
        bench::LATER,
        brain::LATER,
    ]
    .concat()
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(req: &Request) -> Exposure {
    match req {
        Request::Ping
        | Request::Status
        | Request::Publish { .. }
        | Request::Subscribe { .. }
        | Request::Unsubscribe { .. } => Exposure::NotForAgents(NotForAgents::Transport),
        Request::ListProjects => projects::EXPOSE_LIST,
        Request::ProjectActivity => projects::EXPOSE_ACTIVITY,
        Request::SwitchProject { .. } => projects::EXPOSE_SWITCH,
        Request::ListSessions { .. } => sessions::EXPOSE_LIST,
        Request::CreateSession { .. } => sessions::EXPOSE_CREATE,
        Request::OpenProject { .. } => projects::EXPOSE_OPEN,
        Request::UpdateSession { .. } => sessions::EXPOSE_UPDATE,
        Request::DeleteSession { .. } => sessions::EXPOSE_DELETE,
        Request::StartTurn(_) | Request::StartSpokenTurn(_) => sessions::EXPOSE_SEND,
        Request::VoiceState
        | Request::VoicePack {
            call: VoicePackCall::Read,
        } => assistant::EXPOSE_VOICE,
        Request::VoicePack {
            call: VoicePackCall::Download { .. } | VoicePackCall::Stop | VoicePackCall::Remove,
        } => Exposure::NotForAgents(NotForAgents::Install),
        Request::Talking { .. } => Exposure::NotForAgents(NotForAgents::WindowHost),
        Request::InterruptTurn { .. } => sessions::EXPOSE_INTERRUPT,
        Request::Rewind { .. } => sessions::EXPOSE_REWIND,
        Request::Engines => engines::EXPOSE_ENGINES,
        Request::ReadAgentOptions { .. } => engines::EXPOSE_OPTIONS,
        Request::AddAgent { .. } => engines::EXPOSE_AGENT_ADD,
        Request::RemoveAgent { .. } => engines::EXPOSE_AGENT_REMOVE,
        Request::SetModelUpdates { .. } | Request::Shutdown => {
            Exposure::NotForAgents(NotForAgents::Admin)
        }
        Request::Repo(repo) => repo_exposure(repo),
        Request::Index { call, .. } => index_exposure(call),
        Request::Heads { call, .. } => heads_exposure(call),
        Request::Term { request } => term_exposure(request),
        Request::Browser { request, .. } => browser_exposure(request),
        Request::Act { .. } | Request::Read { .. } | Request::Wait { .. } | Request::Ui { .. } => {
            Exposure::Door
        }
        Request::EnginePermission { .. } => Exposure::Door,
        Request::UiHost | Request::UiAnswer { .. } => {
            Exposure::NotForAgents(NotForAgents::WindowHost)
        }
        Request::Session { call } => session_exposure(call),
        Request::Brain { call } => brain_exposure(call),
        Request::Settings { call } => match call {
            SettingsCall::Read { .. } => settings::EXPOSE_READ,
            SettingsCall::Set(_) => settings::EXPOSE_SET,
            SettingsCall::Search { .. } => settings::EXPOSE_SEARCH,
        },
        Request::Editor { call } => match call {
            EditorCall::Open { .. } => editor::EXPOSE_OPEN,
            EditorCall::File { op, .. } => match op {
                FileOp::Create { .. } => editor::EXPOSE_FILE_CREATE,
                FileOp::Rename { .. } => editor::EXPOSE_FILE_RENAME,
                FileOp::Delete { .. } => editor::EXPOSE_FILE_DELETE,
            },
            EditorCall::Saved { .. } => Exposure::NotForAgents(NotForAgents::WindowHost),
        },
        Request::Approval { call } => approval::exposure(call),
        Request::Vault { call } => vault::exposure(call),
        Request::Mcp { call } => mcp::exposure(call),
        Request::Themes { call } => themes::exposure(call),
        Request::Library { call } => library::exposure(call),
        Request::Pairs { call } => library::pairs_exposure(call),
        Request::Planner { call } => planner::exposure(call),
        Request::Verify { call } => verify::exposure(call),
        Request::Grants { call } => grants::exposure(call),
        Request::Rules { call } => grants::rules_exposure(call),
        Request::Info { call } => info::exposure(call),
        Request::Plugins { call } => plugins::exposure(call),
        Request::Artifacts { call } => artifacts::exposure(call),
        Request::Evidence { call } => evidence::exposure(call),
        Request::Seo { call } => seo::exposure(call),
        Request::Workflow { call } => workflows::exposure(call),
        Request::Remote { call } => remote::exposure(call),
        Request::Health { call } => health::exposure(call),
        Request::View { call } => view::exposure(call),
        Request::Pc { call } => pc::exposure(call),
        Request::Find { .. } => Exposure::Door,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn brain_exposure(call: &BrainCall) -> Exposure {
    match call {
        BrainCall::Search { .. } => brain::EXPOSE_BRAIN,
        BrainCall::Learn { .. } => brain::EXPOSE_LEARN,
        BrainCall::Used { .. } => brain::EXPOSE_USED,
        BrainCall::Correct { .. } => brain::EXPOSE_CORRECT,
        BrainCall::Keep { .. } => brain::EXPOSE_KEEP,
        BrainCall::Refuse { .. } => brain::EXPOSE_REFUSE,
        BrainCall::Switch { .. } => brain::EXPOSE_SWITCH,
        BrainCall::Delete { .. } => brain::EXPOSE_DELETE,
        BrainCall::Learning { .. } => brain::EXPOSE_LEARNING,
        BrainCall::Export { .. } => brain::EXPOSE_EXPORT,
        BrainCall::Page { .. } | BrainCall::Lessons { .. } => {
            Exposure::NotForAgents(NotForAgents::WindowHost)
        }
        BrainCall::DeleteAll { .. } => Exposure::NotForAgents(NotForAgents::PeopleOnly),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn session_exposure(call: &SessionCall) -> Exposure {
    match call {
        SessionCall::Transcript { .. } => sessions::EXPOSE_TRANSCRIPT,
        SessionCall::Context { .. } => ledger::EXPOSE_CONTEXT,
        SessionCall::Ledger { .. } => ledger::EXPOSE_LEDGER,
        SessionCall::PatchLedger { .. } => ledger::EXPOSE_PATCH,
        SessionCall::Handoff(_) => handoff::EXPOSE_HANDOFF,
        SessionCall::Compact { .. } => compact::EXPOSE_COMPACT,
        SessionCall::Fork { .. } => handoff::EXPOSE_FORK,
        SessionCall::Configure { .. } => sessions::EXPOSE_CONFIGURE,
        SessionCall::Pin { .. } => sessions::EXPOSE_PIN,
        SessionCall::GoalGet { .. } => goal::EXPOSE_GET,
        SessionCall::GoalSet { .. } => goal::EXPOSE_SET,
        SessionCall::GoalClear { .. } => goal::EXPOSE_CLEAR,
        SessionCall::GoalResume { .. } => goal::EXPOSE_RESUME,
        SessionCall::QuestionGet { .. } => question::EXPOSE_GET,
        SessionCall::QuestionAsk { .. } => question::EXPOSE_ASK,
        SessionCall::QuestionAnswer { .. } => question::EXPOSE_ANSWER,
        SessionCall::QuestionSkip { .. } => question::EXPOSE_SKIP,
        SessionCall::Retry { .. } => retry::EXPOSE_RETRY,
        SessionCall::Assistant { .. } => assistant::EXPOSE_ASSISTANT,
        SessionCall::AssistantAlone { .. } => assistant::EXPOSE_ALONE,
        SessionCall::StopAll => assistant::EXPOSE_STOP_ALL,
        SessionCall::AssistantOpen { .. }
        | SessionCall::AssistantNotes
        | SessionCall::AssistantSaveNotes { .. }
        | SessionCall::AssistantReportSeen { .. } => {
            Exposure::NotForAgents(NotForAgents::WindowHost)
        }
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn request_cap(req: &Request) -> Option<&McpCap> {
    match req {
        Request::Index { cap, .. }
        | Request::Heads { cap, .. }
        | Request::Browser { cap, .. }
        | Request::Act { cap, .. }
        | Request::Read { cap, .. }
        | Request::Wait { cap, .. }
        | Request::Ui { cap, .. }
        | Request::Find { cap, .. } => cap.as_ref(),
        Request::EnginePermission { cap, .. } => Some(cap),
        Request::Mcp {
            call: McpCall::Launch { cap, .. },
        } => Some(cap),
        Request::Mcp { .. }
        | Request::Vault { .. }
        | Request::Themes { .. }
        | Request::Library { .. }
        | Request::Pairs { .. }
        | Request::Planner { .. }
        | Request::Verify { .. }
        | Request::Grants { .. }
        | Request::Rules { .. }
        | Request::Info { .. }
        | Request::Plugins { .. }
        | Request::Artifacts { .. }
        | Request::Evidence { .. }
        | Request::Seo { .. }
        | Request::Workflow { .. }
        | Request::Remote { .. }
        | Request::Health { .. }
        | Request::View { .. }
        | Request::Pc { .. }
        | Request::Ping
        | Request::Status
        | Request::Publish { .. }
        | Request::Subscribe { .. }
        | Request::Unsubscribe { .. }
        | Request::OpenProject { .. }
        | Request::ListProjects
        | Request::ProjectActivity
        | Request::SwitchProject { .. }
        | Request::ListSessions { .. }
        | Request::CreateSession { .. }
        | Request::UpdateSession { .. }
        | Request::DeleteSession { .. }
        | Request::Engines
        | Request::SetModelUpdates { .. }
        | Request::ReadAgentOptions { .. }
        | Request::AddAgent { .. }
        | Request::RemoveAgent { .. }
        | Request::StartTurn(_)
        | Request::StartSpokenTurn(_)
        | Request::VoicePack { .. }
        | Request::VoiceState
        | Request::Talking { .. }
        | Request::InterruptTurn { .. }
        | Request::Rewind { .. }
        | Request::Repo(_)
        | Request::Shutdown
        | Request::Term { .. }
        | Request::UiHost
        | Request::UiAnswer { .. }
        | Request::Session { .. }
        | Request::Brain { .. }
        | Request::Settings { .. }
        | Request::Editor { .. }
        | Request::Approval { .. } => None,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn repo_exposure(req: &RepoRequest) -> Exposure {
    match req {
        RepoRequest::Blob { .. } => Exposure::NotForAgents(NotForAgents::FileTools),
        RepoRequest::Status { .. } => repo::EXPOSE_STATUS,
        RepoRequest::Diff { .. } => repo::EXPOSE_DIFF,
        RepoRequest::Branches { .. } => repo::EXPOSE_BRANCHES,
        RepoRequest::Stage { mutation, .. } => match mutation {
            StageOp::StageFile { .. } | StageOp::StageHunk { .. } => repo::EXPOSE_STAGE,
            StageOp::UnstageFile { .. } | StageOp::UnstageHunk { .. } => repo::EXPOSE_UNSTAGE,
            StageOp::DiscardFile { .. } | StageOp::DiscardHunk { .. } => repo::EXPOSE_DISCARD,
        },
        RepoRequest::Commit { .. } => repo::EXPOSE_COMMIT,
        RepoRequest::CreateBranch { .. } => repo::EXPOSE_BRANCH_CREATE,
        RepoRequest::SwitchBranch { .. } => repo::EXPOSE_BRANCH_SWITCH,
        RepoRequest::Fetch { .. } => repo::EXPOSE_FETCH,
        RepoRequest::Pull { .. } => repo::EXPOSE_PULL,
        RepoRequest::Push { .. } => repo::EXPOSE_PUSH,
        RepoRequest::Log { .. } => repo::EXPOSE_LOG,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn index_exposure(call: &IndexCall) -> Exposure {
    match call {
        IndexCall::Status => index::EXPOSE_STATUS,
        IndexCall::Refresh { .. } => index::EXPOSE_REFRESH,
        IndexCall::SetAuto { .. } => Exposure::NotForAgents(NotForAgents::Admin),
        IndexCall::InstallPlan { .. } => Exposure::NotForAgents(NotForAgents::Install),
        IndexCall::Install { .. } => index::EXPOSE_INSTALL,
        IndexCall::Explore { .. } => Exposure::NativeTool("index_explore"),
        IndexCall::View { .. } => index::EXPOSE_VIEW,
        IndexCall::Expand { .. } => index::EXPOSE_EXPAND,
        IndexCall::BenchReports => bench::EXPOSE_REPORTS,
        IndexCall::Symbols { .. } => index::EXPOSE_SYMBOLS,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn heads_exposure(call: &HeadCall) -> Exposure {
    match call {
        HeadCall::Create(_) => Exposure::NativeTool("subagent_create"),
        HeadCall::Wait(_) => Exposure::NativeTool("subagent_wait"),
        HeadCall::Send { .. } => Exposure::NativeTool("subagent_send"),
        HeadCall::List => Exposure::NativeTool("subagent_list"),
        HeadCall::Team => heads::EXPOSE_TEAM,
        HeadCall::Interrupt { .. } => Exposure::NativeTool("subagent_interrupt"),
        HeadCall::Close { .. } => Exposure::NativeTool("subagent_close"),
        HeadCall::Merge { .. } => Exposure::NativeTool("subagent_merge"),
        HeadCall::Diff { .. } => heads::EXPOSE_DIFF,
        HeadCall::Open { .. } => Exposure::NotForAgents(NotForAgents::Desktop),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn term_exposure(req: &TermRequest) -> Exposure {
    match req {
        TermRequest::Open { spec } => match spec.command {
            Some(_) => terminal::EXPOSE_RUN,
            None => terminal::EXPOSE_OPEN,
        },
        TermRequest::Close { .. } => terminal::EXPOSE_CLOSE,
        TermRequest::Input { .. } => terminal::EXPOSE_INPUT,
        TermRequest::List { .. } => terminal::EXPOSE_LIST,
        TermRequest::Snapshot { .. } => terminal::EXPOSE_OUTPUT,
        TermRequest::State { .. } => terminal::EXPOSE_STATE,
        TermRequest::Resize { .. } | TermRequest::Subscribe { .. } => {
            Exposure::NotForAgents(NotForAgents::LiveStream)
        }
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn browser_exposure(req: &BrowserRequest) -> Exposure {
    match req {
        BrowserRequest::Subscribe { .. } | BrowserRequest::Unsubscribe { .. } => {
            Exposure::NotForAgents(NotForAgents::Transport)
        }
        BrowserRequest::View { .. } => browser::EXPOSE_TABS,
        BrowserRequest::Admin(BrowserAdmin::CloseTab { .. }) => browser::EXPOSE_TAB_CLOSE,
        BrowserRequest::Admin(BrowserAdmin::MoveTab { .. }) => browser::EXPOSE_TAB_MOVE,
        BrowserRequest::Admin(BrowserAdmin::OpenFile { .. }) => browser::EXPOSE_OPEN_FILE,
        BrowserRequest::Admin(BrowserAdmin::SetEnabled { .. }) => {
            Exposure::NotForAgents(NotForAgents::Admin)
        }
        BrowserRequest::AgentCall { call } => Exposure::NativeTool(describe(call).0),
        BrowserRequest::Control { .. } | BrowserRequest::Steer { .. } => {
            Exposure::NotForAgents(NotForAgents::PeopleOnly)
        }
        BrowserRequest::Input { .. } => Exposure::NotForAgents(NotForAgents::LiveStream),
        BrowserRequest::Navigate { .. }
        | BrowserRequest::History { .. }
        | BrowserRequest::SetDevice { .. }
        | BrowserRequest::OpenUserTab { .. } => Exposure::NotForAgents(NotForAgents::UserTabs),
        BrowserRequest::HostViews
        | BrowserRequest::ViewFailed { .. }
        | BrowserRequest::Still { .. } => Exposure::NotForAgents(NotForAgents::WindowHost),
    }
}
