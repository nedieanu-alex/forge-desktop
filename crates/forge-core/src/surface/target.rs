use super::approval::ApprovalCall;
use crate::browser::TabId;
use crate::hydra::{HeadCall, HeadId};
use crate::index::IndexCall;
use crate::ipc::Request;
use crate::ipc_artifacts::ArtifactCall;
use crate::ipc_brain::BrainCall;
use crate::ipc_browser::{BrowserAdmin, BrowserRequest};
use crate::ipc_editor::EditorCall;
use crate::ipc_evidence::EvidenceCall;
use crate::ipc_m8::{
    GrantCall, InfoCall, LibraryCall, McpCall, PlannerCall, RuleCall, ThemeCall, VerifyCall, Where,
};
use crate::ipc_plugins::PluginCall;
use crate::ipc_repo::RepoRequest;
use crate::ipc_seo::{SeoCall, SiteId};
use crate::ipc_session::SessionCall;
use crate::ipc_settings::SettingsCall;
use crate::ipc_term::{TermId, TermRequest};
use crate::ipc_view::{PanelCall, ViewCall};
use crate::ipc_workflow::WorkflowCall;
use crate::{ProjectId, SessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    None,
    Project(ProjectId),
    NewProject,
    Session(SessionId),
    Terminal(TermId),
    Head {
        lead: Option<SessionId>,
        head: HeadId,
    },
    Tab(TabId),
    Site(SiteId),
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn request_target(req: &Request) -> Target {
    match req {
        Request::Ping
        | Request::Status
        | Request::Publish { .. }
        | Request::Subscribe { .. }
        | Request::Unsubscribe { .. }
        | Request::ListProjects
        | Request::ProjectActivity
        | Request::Engines
        | Request::SetModelUpdates { .. }
        | Request::AddAgent { .. }
        | Request::RemoveAgent { .. }
        | Request::InterruptTurn { .. }
        | Request::Shutdown
        | Request::Act { .. }
        | Request::Read { .. }
        | Request::Wait { .. }
        | Request::Ui { .. }
        | Request::UiHost
        | Request::UiAnswer { .. }
        | Request::EnginePermission { .. } => Target::None,
        Request::OpenProject { .. } => Target::NewProject,
        Request::ListSessions { project }
        | Request::CreateSession { project }
        | Request::SwitchProject { project } => Target::Project(*project),
        Request::ReadAgentOptions { project, .. } => project.map_or(Target::None, Target::Project),
        Request::UpdateSession { session, .. }
        | Request::DeleteSession { session }
        | Request::Rewind { session, .. } => Target::Session(*session),
        Request::StartTurn(start) | Request::StartSpokenTurn(start) => {
            Target::Session(start.session)
        }
        Request::Repo(repo) => Target::Project(repo_project(repo)),
        Request::Index { call, .. } => index_target(call),
        Request::Heads { lead, call, .. } => head_target(*lead, call),
        Request::Term { request } => term_target(request),
        Request::Browser { request, .. } => browser_target(request),
        Request::Session { call } => session_call_target(call),
        Request::Settings {
            call: SettingsCall::Search { .. },
        } => Target::None,
        Request::Settings { call } => Target::Project(match call {
            SettingsCall::Read { project } => *project,
            SettingsCall::Set(set) => set.project,
            SettingsCall::Search { .. } => return Target::None,
        }),
        Request::Editor {
            call:
                EditorCall::Open { project, .. }
                | EditorCall::File { project, .. }
                | EditorCall::Saved { project },
        } => Target::Project(*project),
        Request::Approval { call } => match call {
            ApprovalCall::List {
                project: Some(project),
            } => Target::Project(*project),
            ApprovalCall::List { project: None }
            | ApprovalCall::Decide { .. }
            | ApprovalCall::Watch => Target::None,
        },
        Request::Info {
            call: InfoCall::UsageByAgent { lead, .. },
        } => Target::Session(*lead),
        Request::Vault { .. } | Request::Pairs { .. } | Request::Info { .. } => Target::None,
        Request::Mcp { call } => match call {
            McpCall::Test { project, .. } | McpCall::Install { project, .. } => {
                Target::Project(*project)
            }
            McpCall::List
            | McpCall::Catalog
            | McpCall::Add { .. }
            | McpCall::Enable { .. }
            | McpCall::Remove { .. }
            | McpCall::Launch { .. } => Target::None,
        },
        Request::Themes { call } => match call {
            ThemeCall::Import {
                project: Some(project),
                ..
            } => Target::Project(*project),
            ThemeCall::Import { project: None, .. }
            | ThemeCall::List
            | ThemeCall::Get { .. }
            | ThemeCall::Icons
            | ThemeCall::IconSet { .. }
            | ThemeCall::Search { .. }
            | ThemeCall::Install { .. }
            | ThemeCall::Remove { .. } => Target::None,
        },
        Request::Library { call } => library_target(call),
        Request::Planner { call } => planner_target(call),
        Request::Verify { call } => match call {
            VerifyCall::Run { session } => Target::Session(*session),
            VerifyCall::Runs { project, .. } => Target::Project(*project),
        },
        Request::Grants { call } => match call {
            GrantCall::Show { project } | GrantCall::Set { project, .. } => {
                Target::Project(*project)
            }
            GrantCall::Leads { .. } => Target::None,
        },
        Request::Rules { call } => match call {
            RuleCall::List {
                project: Some(project),
            } => Target::Project(*project),
            RuleCall::Add { draft } => Target::Project(draft.project),
            RuleCall::List { project: None } | RuleCall::Remove { .. } => Target::None,
        },
        Request::Plugins { call } => plugin_target(call),
        Request::Artifacts { call } => artifact_target(call),
        Request::Evidence { call } => evidence_target(call),
        Request::Seo { call } => seo_target(call),
        Request::Workflow { call } => workflow_target(call),
        Request::Remote { .. } => Target::None,
        Request::Health { .. }
        | Request::Pc { .. }
        | Request::VoicePack { .. }
        | Request::VoiceState
        | Request::Talking { .. } => Target::None,
        Request::View { call } => match call {
            ViewCall::FocusHead { lead, .. } => Target::Session(*lead),
            ViewCall::Panel(PanelCall::Chat { session }) => Target::Session(*session),
            ViewCall::Panel(PanelCall::Toggle { .. } | PanelCall::Show { .. })
            | ViewCall::Settings { .. }
            | ViewCall::Browser { .. }
            | ViewCall::Report(_)
            | ViewCall::Read => Target::None,
        },
        Request::Find { .. } => Target::None,
        Request::Brain { call } => brain_target(call),
    }
}

/// A lesson named by its id alone has no target here; the daemon keeps an agent to its own
/// project's lessons and those of all of Forge.
fn brain_target(call: &BrainCall) -> Target {
    match call {
        BrainCall::Learn {
            session: Some(session),
            ..
        }
        | BrainCall::Correct {
            session: Some(session),
            ..
        }
        | BrainCall::Used { session, .. } => Target::Session(*session),
        BrainCall::Search { project, .. } => Target::Project(*project),
        BrainCall::Page { .. }
        | BrainCall::Lessons { .. }
        | BrainCall::Learn { .. }
        | BrainCall::Correct { .. }
        | BrainCall::Keep { .. }
        | BrainCall::Refuse { .. }
        | BrainCall::Switch { .. }
        | BrainCall::Delete { .. }
        | BrainCall::DeleteAll { .. }
        | BrainCall::Learning { .. }
        | BrainCall::Export { .. } => Target::None,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn seo_target(call: &SeoCall) -> Target {
    match call {
        SeoCall::Sites | SeoCall::SiteAdd { .. } => Target::None,
        SeoCall::Findings {
            site: Some(site),
            all: false,
            ..
        } => Target::Site(*site),
        SeoCall::Findings { .. } => Target::None,
        SeoCall::Site { site }
        | SeoCall::Audit { site, .. }
        | SeoCall::Pages { site, .. }
        | SeoCall::Keywords { site }
        | SeoCall::Reports { site, .. }
        | SeoCall::AuditRun { site }
        | SeoCall::KeywordAdd { site, .. }
        | SeoCall::KeywordRemove { site, .. }
        | SeoCall::ReportBuild { site, .. }
        | SeoCall::FixBranch { site, .. }
        | SeoCall::SiteLink { site, .. }
        | SeoCall::SiteRemove { site }
        | SeoCall::Deep { site, .. }
        | SeoCall::DeepCompare { site, .. }
        | SeoCall::DeepRun { site, .. }
        | SeoCall::DeepStop { site }
        | SeoCall::DeepPrintable { site, .. }
        | SeoCall::DeepPage { site, .. } => Target::Site(*site),
        SeoCall::DeepSubmit { session, .. } => Target::Session(*session),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn workflow_target(call: &WorkflowCall) -> Target {
    match call {
        WorkflowCall::Schema | WorkflowCall::Templates => Target::None,
        WorkflowCall::FromTemplate { project, .. }
        | WorkflowCall::List { project, .. }
        | WorkflowCall::Show { project, .. }
        | WorkflowCall::Runs { project, .. }
        | WorkflowCall::Run { project, .. }
        | WorkflowCall::Validate { project, .. }
        | WorkflowCall::Save { project, .. }
        | WorkflowCall::Draft { project, .. }
        | WorkflowCall::Enable { project, .. }
        | WorkflowCall::Disable { project, .. }
        | WorkflowCall::Start { project, .. }
        | WorkflowCall::Stop { project, .. }
        | WorkflowCall::GateDecide { project, .. }
        | WorkflowCall::Delete { project, .. } => Target::Project(*project),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn evidence_target(call: &EvidenceCall) -> Target {
    match call {
        EvidenceCall::Readiness { .. } | EvidenceCall::Install { .. } => Target::None,
        EvidenceCall::List { project }
        | EvidenceCall::Show { project, .. }
        | EvidenceCall::Item { project, .. }
        | EvidenceCall::Findings { project, .. }
        | EvidenceCall::Create { project, .. }
        | EvidenceCall::CaptureRun { project, .. }
        | EvidenceCall::ReaRun { project, .. }
        | EvidenceCall::NoteAdd { project, .. }
        | EvidenceCall::FindingAdd { project, .. }
        | EvidenceCall::FindingStatus { project, .. }
        | EvidenceCall::FindingExport { project, .. }
        | EvidenceCall::BriefBuild { project, .. }
        | EvidenceCall::Delete { project, .. } => Target::Project(*project),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn artifact_target(call: &ArtifactCall) -> Target {
    match call {
        ArtifactCall::List { project }
        | ArtifactCall::Tree { project, .. }
        | ArtifactCall::Comments { project, .. }
        | ArtifactCall::History { project, .. }
        | ArtifactCall::Render { project, .. }
        | ArtifactCall::Create { project, .. }
        | ArtifactCall::Patch { project, .. }
        | ArtifactCall::InsertBlocks { project, .. }
        | ArtifactCall::BoardAdd { project, .. }
        | ArtifactCall::BoardRemove { project, .. }
        | ArtifactCall::CommentAdd { project, .. }
        | ArtifactCall::CommentResolve { project, .. }
        | ArtifactCall::Export { project, .. }
        | ArtifactCall::Handoff { project, .. }
        | ArtifactCall::Undo { project, .. } => Target::Project(*project),
        ArtifactCall::Guide => Target::None,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn plugin_target(call: &PluginCall) -> Target {
    match call {
        PluginCall::Panel { project, .. }
        | PluginCall::Command { project, .. }
        | PluginCall::Invoke { project, .. }
        | PluginCall::CallTool { project, .. } => Target::Project(*project),
        PluginCall::List
        | PluginCall::Install { .. }
        | PluginCall::Update { .. }
        | PluginCall::Enable { .. }
        | PluginCall::Grant { .. }
        | PluginCall::Restart { .. }
        | PluginCall::Remove { .. }
        | PluginCall::Signers
        | PluginCall::Signer { .. } => Target::None,
    }
}

fn where_target(at: Where) -> Target {
    match at {
        Where::Project(project) => Target::Project(project),
        Where::Yours => Target::None,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn library_target(call: &LibraryCall) -> Target {
    match call {
        LibraryCall::Skills { project }
        | LibraryCall::Skill { project, .. }
        | LibraryCall::Roles { project }
        | LibraryCall::Role { project, .. }
        | LibraryCall::Packs { project }
        | LibraryCall::Pack { project, .. }
        | LibraryCall::PackSet { project, .. } => Target::Project(*project),
        LibraryCall::SkillSave { at, .. }
        | LibraryCall::SkillRemove { at, .. }
        | LibraryCall::SkillRestore { at, .. }
        | LibraryCall::RoleSave { at, .. }
        | LibraryCall::RoleRemove { at, .. }
        | LibraryCall::RoleRestore { at, .. }
        | LibraryCall::SkillImportFind { at, .. }
        | LibraryCall::SkillImport { at, .. } => where_target(*at),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn planner_target(call: &PlannerCall) -> Target {
    match call {
        PlannerCall::Cards { project, .. } | PlannerCall::Create { project, .. } => {
            Target::Project(*project)
        }
        PlannerCall::Card { session }
        | PlannerCall::Move { session, .. }
        | PlannerCall::Start { session }
        | PlannerCall::Stop { session }
        | PlannerCall::Done { session }
        | PlannerCall::Brief { session, .. }
        | PlannerCall::Remove { session, .. } => Target::Session(*session),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn repo_project(req: &RepoRequest) -> ProjectId {
    match req {
        RepoRequest::Blob { project, .. }
        | RepoRequest::Status { project, .. }
        | RepoRequest::Diff { project, .. }
        | RepoRequest::Stage { project, .. }
        | RepoRequest::Commit { project, .. }
        | RepoRequest::Branches { project }
        | RepoRequest::CreateBranch { project, .. }
        | RepoRequest::SwitchBranch { project, .. }
        | RepoRequest::Fetch { project }
        | RepoRequest::Pull { project }
        | RepoRequest::Push { project }
        | RepoRequest::Log { project, .. } => *project,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn index_target(call: &IndexCall) -> Target {
    match call {
        IndexCall::Refresh { project, .. }
        | IndexCall::View { project, .. }
        | IndexCall::Expand { project, .. }
        | IndexCall::Symbols { project, .. }
        | IndexCall::Explore {
            project: Some(project),
            ..
        } => Target::Project(*project),
        IndexCall::Status
        | IndexCall::SetAuto { .. }
        | IndexCall::InstallPlan { .. }
        | IndexCall::Install { .. }
        | IndexCall::Explore { project: None, .. }
        | IndexCall::BenchReports => Target::None,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn head_target(lead: Option<SessionId>, call: &HeadCall) -> Target {
    match call {
        HeadCall::Send { head, .. }
        | HeadCall::Interrupt { head }
        | HeadCall::Close { head, .. }
        | HeadCall::Merge { head }
        | HeadCall::Diff { head }
        | HeadCall::Open { head } => Target::Head { lead, head: *head },
        HeadCall::Create(_) | HeadCall::Wait(_) | HeadCall::List | HeadCall::Team => {
            lead.map_or(Target::None, Target::Session)
        }
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn term_target(req: &TermRequest) -> Target {
    match req {
        TermRequest::Open { spec } => Target::Project(spec.project),
        TermRequest::List { project } => Target::Project(*project),
        TermRequest::Close { terminal }
        | TermRequest::Input { terminal, .. }
        | TermRequest::Resize { terminal, .. }
        | TermRequest::Subscribe { terminal }
        | TermRequest::Snapshot { terminal }
        | TermRequest::State { terminal } => Target::Terminal(*terminal),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn browser_target(req: &BrowserRequest) -> Target {
    match req {
        BrowserRequest::View { project }
        | BrowserRequest::OpenUserTab { project, .. }
        | BrowserRequest::Admin(
            BrowserAdmin::SetEnabled { project, .. } | BrowserAdmin::OpenFile { project, .. },
        ) => Target::Project(*project),
        BrowserRequest::Admin(BrowserAdmin::CloseTab { tab })
        | BrowserRequest::Admin(BrowserAdmin::MoveTab { tab, .. })
        | BrowserRequest::Control { tab, .. }
        | BrowserRequest::Input { tab, .. }
        | BrowserRequest::Navigate { tab, .. }
        | BrowserRequest::History { tab, .. }
        | BrowserRequest::SetDevice { tab, .. }
        | BrowserRequest::Subscribe { tab, .. }
        | BrowserRequest::ViewFailed { tab, .. }
        | BrowserRequest::Still { tab } => Target::Tab(*tab),
        BrowserRequest::Steer { session, .. } => Target::Session(*session),
        BrowserRequest::AgentCall { .. }
        | BrowserRequest::Unsubscribe { .. }
        | BrowserRequest::HostViews => Target::None,
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
fn session_call_target(call: &SessionCall) -> Target {
    match call {
        SessionCall::Transcript { session, .. }
        | SessionCall::Context { session }
        | SessionCall::Ledger { session }
        | SessionCall::PatchLedger { session, .. }
        | SessionCall::Compact { session, .. }
        | SessionCall::Fork { session, .. }
        | SessionCall::Configure { session, .. }
        | SessionCall::Pin { session, .. }
        | SessionCall::GoalGet { session }
        | SessionCall::GoalSet { session, .. }
        | SessionCall::GoalClear { session }
        | SessionCall::GoalResume { session }
        | SessionCall::QuestionGet { session }
        | SessionCall::QuestionAsk { session, .. }
        | SessionCall::QuestionAnswer { session, .. }
        | SessionCall::QuestionSkip { session, .. }
        | SessionCall::Retry { session } => Target::Session(*session),
        SessionCall::Handoff(spec) => Target::Session(spec.from),
        SessionCall::Assistant { .. }
        | SessionCall::AssistantOpen { .. }
        | SessionCall::AssistantNotes
        | SessionCall::AssistantSaveNotes { .. }
        | SessionCall::AssistantAlone { .. }
        | SessionCall::AssistantReportSeen { .. }
        | SessionCall::StopAll => Target::None,
    }
}
