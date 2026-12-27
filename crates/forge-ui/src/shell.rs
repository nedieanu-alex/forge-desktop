//! The window shell: merged title bar, sessions pane, transcript region, Heads pane and status bar.
//!
//! The real app is driven by the daemon-backed `AgentPort`; sample data is used only by
//! `--screenshot` and headless tests.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{CentralPanel, Color32, CornerRadius, Frame, Margin, Panel, RichText, Stroke, Ui};
use forge_core::agent::{AgentMode, SessionPatch, SessionStatus};
use forge_core::surface::workflows::{
    GateWaitingEvent, RunFinishedEvent, WORKFLOW_GATE_WAITING, WORKFLOW_RUN_FINISHED,
};
use forge_core::{Project, ProjectId, SessionId, now_ms};

use crate::agent::state::{AgentState, Focus};
use crate::agent::{AgentPort, PortEvent};
use crate::artifacts::ArtifactsState;
use crate::automations::AutomationsState;
use crate::brain::BrainState;
use crate::browser::{
    BrowserAction, BrowserDrawers, BrowserOutput, BrowserPane, BrowserPort, show_browser,
};
use crate::composer::ComposerOutput;
use crate::copy;
use crate::editor::SaveMode;
use crate::evidence::EvidenceState;
use crate::heads::diff_view::show_diff_view;
use crate::ide::{
    IdeAction, IdeLayout, IdeProject, LayoutMode, PanelVisibility, ProjectLayoutState, UnsavedBlock,
};
use crate::index_chip::IndexAction;
use crate::index_install::{InstallAction, InstallDialog, show_install_dialog};
use crate::notify::{FocusCtx, Notice, NoticeKind, Notifier, NotifyPrefs};
use crate::palette::{Facts, Palette, PaletteRun, SymbolSource, WindowCommand, WindowFacts};
use crate::panel_host::PanelHost;
use crate::planner::PlannerState;
use crate::popups::{self, CloseChoice, CloseLine, CloseView, DialogChoice};
use crate::rail::RailItem;
use crate::sample::sample_state;
use crate::seo::SeoState;
use crate::sessions::{SessionsOutput, show_sessions};
use crate::settings::kit::{Push, Tone};
use crate::settings::{self, Cx, Page, SettingsState};
use crate::status_bar::show_status_bar;
use crate::team_panel::{HeadsAction, head_action_call, show_team_panel};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::title_bar::{TitleBarInput, TitleBarOutput, TitleNav, title_bar_nav};
use crate::transcript::{HeadsEnv, TranscriptAction, show_transcript_with};
use crate::workspace::{ParkedDraft, ParkedWorkspace, WorkspaceSaver, Workspaces};

mod assist;
mod assistant;
mod assistant_pages;
mod body;
mod center;
pub mod crash_notice;
mod head_focus;
pub mod pc_banner;
mod screens_kept;
pub mod talk;
mod view_apply;

const RIGHT_PANEL_BREAKPOINT: f32 = 1180.0;

const SIDE_PANEL_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::B);

const RIGHT_PANEL_SHORTCUT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(
    egui::Modifiers::COMMAND.plus(egui::Modifiers::ALT),
    egui::Key::B,
);

fn side_slug(item: Option<RailItem>) -> String {
    item.map_or_else(
        || crate::ide::SIDE_CLOSED.to_owned(),
        |item| item.slug().to_owned(),
    )
}

fn side_from_layout(
    stored: Option<&str>,
    left_visible: bool,
    default: RailItem,
    allowed: &[RailItem],
) -> Option<RailItem> {
    match stored {
        Some(slug) if slug == crate::ide::SIDE_CLOSED => None,
        Some(slug) => RailItem::from_slug(slug)
            .filter(|item| allowed.contains(item))
            .or(Some(default)),
        None => left_visible.then_some(default),
    }
}

const SETTINGS_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Comma);

const GOTO_LINE_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::G);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Main,
    Settings,
    Planner,
    Artifacts,
    Evidence,
    Brain,
    Assistant,
    KitSheet,
    ShapeSheet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goto {
    Settings(Page),
    Back,
    Planner,
    Session(SessionId),
    Automations(Option<forge_core::ipc_seo::SiteId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Changed,
    Undone,
    Refused,
    /// Work finished or needs the person in some project; carries an "Open project" button.
    Notice,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToastUndo {
    pub action: String,
    pub input: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub tone: ToastTone,
    pub title: String,
    pub sub: String,
    pub undo: Option<ToastUndo>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppKind {
    #[default]
    Code,
    Seo,
    Automations,
}

impl AppKind {
    pub const ALL: [AppKind; 3] = [AppKind::Code, AppKind::Seo, AppKind::Automations];

    pub fn label(self) -> &'static str {
        match self {
            AppKind::Code => copy::APP_CODE,
            AppKind::Seo => copy::APP_SEO,
            AppKind::Automations => copy::APP_AUTOMATIONS,
        }
    }

    pub fn empty_state(self) -> &'static str {
        match self {
            AppKind::Code => copy::EMPTY_CODE,
            AppKind::Seo => copy::EMPTY_SEO,
            AppKind::Automations => copy::EMPTY_AUTOMATIONS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsavedFile {
    pub project: String,
    pub path: PathBuf,
    pub why: Option<UnsavedBlock>,
}

/// Work still going in one project when the window is asked to close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningWork {
    pub project: String,
    pub running: u32,
    pub needs_you: u32,
}

/// What the person should know before the window closes. Empty means no dialog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloseReport {
    pub unsaved: Vec<UnsavedFile>,
    pub drafts: Vec<UnsavedFile>,
    pub running: Vec<RunningWork>,
}

impl CloseReport {
    pub fn is_empty(&self) -> bool {
        self.unsaved.is_empty() && self.running.is_empty()
    }

    fn lines(&self) -> Vec<CloseLine> {
        let mut lines = Vec::new();
        for (title, files) in [("Unsaved files", &self.unsaved), ("Drafts", &self.drafts)] {
            if files.is_empty() {
                continue;
            }
            lines.push(CloseLine::Section(title.to_owned()));
            let mut group: Option<&str> = None;
            for file in files {
                if group != Some(file.project.as_str()) {
                    lines.push(CloseLine::Project(file.project.clone()));
                    group = Some(file.project.as_str());
                }
                lines.push(CloseLine::File {
                    project: file.project.clone(),
                    path: file.path.display().to_string(),
                    why: file.why.as_ref().map(unsaved_reason),
                });
            }
        }
        if !self.running.is_empty() {
            lines.push(CloseLine::Section("Still working".to_owned()));
            for work in &self.running {
                lines.push(CloseLine::Running {
                    project: work.project.clone(),
                    text: work.text(),
                });
            }
            lines.push(CloseLine::Note(
                "These keep working after you close this window.".to_owned(),
            ));
        }
        lines
    }
}

impl RunningWork {
    fn text(&self) -> String {
        let agents = if self.running == 1 {
            "1 agent running".to_owned()
        } else {
            format!("{} agents running", self.running)
        };
        match (self.running, self.needs_you) {
            (_, 0) => format!("{}: {agents}", self.project),
            (0, waiting) => format!("{}: {waiting} waiting for you", self.project),
            (_, waiting) => format!("{}: {agents}, {waiting} waiting for you", self.project),
        }
    }
}

fn unsaved_reason(block: &UnsavedBlock) -> String {
    match block {
        UnsavedBlock::ChangedOnDisk => "changed on disk, not overwritten".to_owned(),
        UnsavedBlock::ReadOnly => "read-only".to_owned(),
        UnsavedBlock::Failed(error) => format!("could not be written: {error}"),
    }
}

fn draft_line(project: &str, label: &str) -> UnsavedFile {
    UnsavedFile {
        project: project.to_owned(),
        path: PathBuf::from(format!("{label} (a draft, kept for next time)")),
        why: None,
    }
}

fn relative_to(root: &Path, path: PathBuf) -> PathBuf {
    path.strip_prefix(root)
        .map_or(path.clone(), Path::to_path_buf)
}

/// How long "Stop everything and close" waits for the daemon before it says it could not.
const STOP_PATIENCE: Duration = Duration::from_secs(8);

/// "Stop everything and close" under way: the daemon lists each busy project's sessions, then
/// each running one is asked to stop.
struct StopProgress {
    lists: HashMap<crate::agent::PortCommandId, ProjectId>,
    stops: HashSet<crate::agent::PortCommandId>,
    started: Instant,
    failures: Vec<String>,
}

/// A parked workspace that lives only in the data folder; its snapshot is read when the close
/// heads-up opens, so that Save all can write the unsaved files.
struct DiskOnly {
    unsaved: Vec<PathBuf>,
    drafts: Vec<String>,
    read: Option<crate::agent::PortCommandId>,
    workspace: Option<ParkedWorkspace>,
}

struct RemoveState {
    project: ProjectId,
    name: String,
    lines: Vec<CloseLine>,
}

struct CloseState {
    report: CloseReport,
    stop: Option<StopProgress>,
    error: Option<String>,
    not_kept: bool,
}

const TEXT_FOCUS_KEY: &str = "forge.shell.text_focus";

struct NoticeToast {
    project: forge_core::ProjectId,
    root: Option<PathBuf>,
    kind: NoticeKind,
    workflow: Option<forge_core::ipc_workflow::WorkflowSlug>,
}

const TOAST_SECS: f64 = 8.0;
const TOAST_LONG_SECS: f64 = 14.0;
const TOAST_WIDTH_MIN: f32 = 180.0;
const TOAST_STRIP: f32 = 88.0;

struct ToastClock {
    toast: Toast,
    left: f64,
    at: f64,
    running: bool,
}

impl ToastClock {
    fn new(toast: Toast, now: f64) -> Self {
        let left = match toast.tone {
            ToastTone::Changed | ToastTone::Undone => TOAST_SECS,
            ToastTone::Refused | ToastTone::Notice => TOAST_LONG_SECS,
        };
        Self {
            toast,
            left,
            at: now,
            running: false,
        }
    }

    fn tick(&mut self, now: f64, running: bool) -> bool {
        if self.running {
            self.left -= (now - self.at).max(0.0);
        }
        self.at = now;
        self.running = running;
        self.left <= 0.0
    }
}

fn toast_width(from: f32, wanted: f32, stop: Option<f32>) -> (f32, bool) {
    match stop.map(|stop| stop - from) {
        Some(room) if room < TOAST_WIDTH_MIN => (wanted, true),
        Some(room) => (room.min(wanted), false),
        None => (wanted, false),
    }
}

fn toast_clear_of(
    (from, width): (f32, f32),
    lift: f32,
    bottom: f32,
    gap: f32,
    composers: &[egui::Rect],
) -> (f32, f32) {
    let in_the_way = |width: f32| {
        composers
            .iter()
            .filter(move |block| block.left() < from + width && block.right() > from)
    };
    let Some(left) = in_the_way(width).map(|block| block.left()).reduce(f32::min) else {
        return (width, lift);
    };
    let room = left - gap - from;
    if room >= TOAST_WIDTH_MIN {
        return (room.min(width), lift);
    }
    let top = in_the_way(width)
        .map(|block| block.top())
        .fold(bottom, f32::min);
    (width, lift.max(bottom - top + gap))
}

#[derive(Clone, Copy, Debug)]
pub struct ShellOutput {
    pub title_bar: TitleBarOutput,
    pub app: AppKind,
    pub left: Option<egui::Rect>,
    pub center: egui::Rect,
    pub right: Option<egui::Rect>,
    pub status_bar: egui::Rect,
}

pub struct Shell {
    theme: Theme,
    app: AppKind,
    mode: LayoutMode,
    host: PanelHost,
    view_report: view_apply::ViewReport,
    bottom_visible: bool,
    right_visible: bool,
    right_off: Option<&'static str>,
    ide_shown: bool,
    ide: IdeLayout,
    layout_project_root: Option<PathBuf>,
    layout_was_resizing: bool,
    layout_requested_mode: LayoutMode,
    close: Option<CloseState>,
    /// The person settled what a window close found; the next close goes through.
    close_cleared: bool,
    close_discards: bool,
    /// Sample mode: screenshots and headless tests only. Never set in the real app.
    sample_mode: bool,
    state: AgentState,
    port: Option<Box<dyn AgentPort>>,
    browser_port: Option<Box<dyn BrowserPort>>,
    browser: Option<BrowserPane>,
    /// The browser pane while it is closed: reopening keeps its tabs, notices and frames and
    /// asks for a fresh view instead of starting from "Connecting…".
    browser_hidden: Option<BrowserPane>,
    native_covered: bool,
    browser_drawers: [crate::browser::BrowserDrawers; 2],
    native_problem: Option<String>,
    filter: String,
    open_folder_clicked: bool,
    attach_clicked: bool,
    /// A turn approval that should go out once: (session, plan turn n).
    pending_approve: Option<(SessionId, u32)>,
    index_dest_clicked: bool,
    sample_index_popup: bool,
    /// The composer shown while a project is open and no session is selected. Sending from it
    /// creates a session, then sends the draft there.
    draft: DraftSession,
    palette: Palette,
    route: Route,
    settings: SettingsState,
    planner: PlannerState,
    artifacts: ArtifactsState,
    evidence: EvidenceState,
    brain: BrainState,
    seo: SeoState,
    automations: AutomationsState,
    toast: Option<Toast>,
    crash_notice: crash_notice::State,
    pc: pc_banner::State,
    kept: screens_kept::Kept,
    goto: Option<Goto>,
    workspaces: Workspaces,
    /// The read of the open project's saved workspace that is still with the port.
    workspace_load: Option<(ProjectId, crate::agent::PortCommandId)>,
    /// Drafts whose first Send was still creating its session when the person switched
    /// project: they go out in their own project when the reply arrives.
    inflight_drafts: HashMap<crate::agent::PortCommandId, InflightDraft>,
    workspace_saver: WorkspaceSaver,
    event_interest: Option<Vec<SessionId>>,
    /// Name and folder of each parked project, for the close heads-up and saving its files.
    parked_meta: HashMap<ProjectId, (String, PathBuf)>,
    disk_only: HashMap<ProjectId, DiskOnly>,
    removal: Option<RemoveState>,
    removal_declined: HashSet<ProjectId>,
    workspaces_listing: Option<crate::agent::PortCommandId>,
    workspaces_pruned: bool,
    notifier: Notifier,
    notify_prefs: NotifyPrefs,
    notify_read: Option<crate::agent::PortCommandId>,
    notify_stale: bool,
    notify_read_for: Option<Option<forge_core::ProjectId>>,
    notice_toast: Option<NoticeToast>,
    toast_clock: Option<ToastClock>,
    assist: crate::composer::assist::ProjectAssist,
    assist_skills: assist::SkillRead,
    usage: crate::usage_popover::UsagePopover,
    assistant: assistant::AssistantScreen,
}

#[derive(Default)]
struct DraftSession {
    ui: crate::agent::state::SessionUi,
    settings: forge_core::agent::SessionSettings,
    chosen: bool,
    allow_all: crate::composer::allow::AllowAll,
    creating: Option<crate::agent::PortCommandId>,
    /// The create command of a "New session" pressed with this draft filled in: the new
    /// session's composer receives the draft when it has none of its own.
    carry: Option<crate::agent::PortCommandId>,
}

struct InflightDraft {
    draft: DraftSession,
    project: ProjectId,
    assistant: bool,
}

/// A tool-install suggestion on the same drive as the project. Windows has drives; macOS does
/// not, so there the dialog asks instead of inventing a folder under the per-user data folder.
#[cfg(windows)]
fn project_drive_tools(root: &std::path::Path) -> Option<PathBuf> {
    use std::path::{Component, Prefix};

    let Some(Component::Prefix(prefix)) = root.components().next() else {
        return None;
    };
    let letter = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
        _ => return None,
    };
    let drive = PathBuf::from(format!("{}:\\", letter as char));
    Some(drive.join("ForgeTools"))
}

#[cfg(not(windows))]
fn project_drive_tools(_root: &std::path::Path) -> Option<PathBuf> {
    None
}

impl Shell {
    pub fn new(ctx: &egui::Context) -> Self {
        egui_extras::install_image_loaders(ctx);
        Theme::install_fonts(ctx);
        let theme = Theme::forge_dark();
        theme.apply(ctx);
        let ide = IdeLayout::new(&theme);
        Self {
            theme,
            app: AppKind::default(),
            mode: LayoutMode::default(),
            host: PanelHost::default(),
            view_report: view_apply::ViewReport::default(),
            bottom_visible: true,
            right_visible: true,
            right_off: None,
            ide_shown: false,
            ide,
            layout_project_root: None,
            layout_was_resizing: false,
            layout_requested_mode: LayoutMode::default(),
            close: None,
            close_cleared: false,
            close_discards: false,
            sample_mode: false,
            state: AgentState::default(),
            port: None,
            browser_port: None,
            browser: None,
            browser_hidden: None,
            native_covered: false,
            browser_drawers: [crate::browser::BrowserDrawers::default(); 2],
            native_problem: None,
            filter: String::new(),
            open_folder_clicked: false,
            attach_clicked: false,
            pending_approve: None,
            index_dest_clicked: false,
            sample_index_popup: false,
            draft: DraftSession::default(),
            palette: Palette::default(),
            route: Route::default(),
            settings: SettingsState::default(),
            planner: PlannerState::default(),
            artifacts: ArtifactsState::default(),
            evidence: EvidenceState::default(),
            brain: BrainState::default(),
            seo: SeoState::default(),
            automations: AutomationsState::default(),
            toast: None,
            crash_notice: crash_notice::State::default(),
            pc: pc_banner::State::default(),
            kept: screens_kept::Kept::default(),
            goto: None,
            workspaces: Workspaces::default(),
            workspace_load: None,
            inflight_drafts: HashMap::new(),
            workspace_saver: WorkspaceSaver::default(),
            event_interest: None,
            parked_meta: HashMap::new(),
            disk_only: HashMap::new(),
            removal: None,
            removal_declined: HashSet::new(),
            workspaces_listing: None,
            workspaces_pruned: false,
            notifier: Notifier::default(),
            notify_prefs: NotifyPrefs::default(),
            notify_read: None,
            notify_stale: true,
            notify_read_for: None,
            notice_toast: None,
            toast_clock: None,
            assist: Default::default(),
            assist_skills: Default::default(),
            usage: Default::default(),
            assistant: Default::default(),
        }
    }

    pub fn route(&self) -> Route {
        self.route
    }

    pub fn settings_page(&self) -> Page {
        self.settings.page
    }

    pub fn settings_state(&self) -> &SettingsState {
        &self.settings
    }

    pub fn planner_state(&self) -> &PlannerState {
        &self.planner
    }

    #[doc(hidden)]
    pub fn palette_recent_for_test(&self) -> Vec<String> {
        self.palette.recent_keys().map(str::to_owned).collect()
    }

    pub fn open_settings(&mut self, page: Page) {
        if self.route != Route::Settings {
            self.settings.back = Some(self.back_target());
        }
        self.settings.page = page;
        self.route = Route::Settings;
    }

    fn back_target(&self) -> settings::BackTarget {
        let session = self.state.selected;
        let title = session.and_then(|id| {
            self.state
                .sessions
                .iter()
                .find(|row| row.session.id == id)
                .map(|row| row.session.title.clone())
        });
        settings::BackTarget {
            mode: self.mode,
            session,
            title,
        }
    }

    fn return_from_settings(&mut self) {
        self.settings.search.clear();
        let Some(back) = self.settings.back.take() else {
            return;
        };
        self.set_layout_mode(back.mode);
        let known = back
            .session
            .filter(|id| self.state.sessions.iter().any(|row| row.session.id == *id));
        if known.is_some() {
            self.state.selected = known;
        }
    }

    pub fn open_planner(&mut self) {
        self.route = Route::Planner;
    }

    pub fn open_artifacts(&mut self) {
        self.route = Route::Artifacts;
    }

    pub fn open_evidence(&mut self) {
        self.route = Route::Evidence;
    }

    pub fn evidence(&self) -> &EvidenceState {
        &self.evidence
    }

    #[doc(hidden)]
    pub fn evidence_mut_for_test(&mut self) -> &mut EvidenceState {
        &mut self.evidence
    }

    #[doc(hidden)]
    pub fn toggle_browser_for_test(&mut self) {
        self.toggle_browser();
    }

    #[doc(hidden)]
    pub fn ide_for_test(&mut self) -> &mut IdeLayout {
        &mut self.ide
    }

    #[doc(hidden)]
    pub fn ide_editor_for_test(&self) -> Option<&crate::editor::Editor> {
        self.ide.active_editor_for_test()
    }

    #[doc(hidden)]
    pub fn ide_editor_mut_for_test(&mut self) -> Option<&mut crate::editor::Editor> {
        self.ide.active_editor_mut_for_test()
    }

    pub fn open_kit_sheet(&mut self) {
        if self.sample_mode {
            self.route = Route::KitSheet;
        }
    }

    pub fn open_shape_sheet(&mut self) {
        if self.sample_mode {
            self.route = Route::ShapeSheet;
        }
    }

    pub fn open_sample_evidence(&mut self) {
        if self.sample_mode {
            self.evidence.load_sample();
            self.route = Route::Evidence;
        }
    }

    pub fn open_brain(&mut self) {
        self.route = Route::Brain;
    }

    /// The Brain page with `page` on it and no daemon behind it.
    pub fn open_sample_brain(
        &mut self,
        project: Option<(forge_core::ProjectId, String)>,
        page: forge_core::ipc_brain::BrainPage,
    ) {
        if self.sample_mode {
            self.brain.load_sample(project, page);
            self.route = Route::Brain;
        }
    }

    pub fn seo(&self) -> &SeoState {
        &self.seo
    }

    pub fn seo_mut(&mut self) -> &mut SeoState {
        &mut self.seo
    }

    pub fn app(&self) -> AppKind {
        self.app
    }

    pub fn open_seo(&mut self) {
        self.app = AppKind::Seo;
        self.route = Route::Main;
    }

    pub fn open_sample_seo(&mut self) {
        if self.sample_mode {
            self.seo.load_sample();
            self.open_seo();
        }
    }

    pub fn automations(&self) -> &AutomationsState {
        &self.automations
    }

    pub fn automations_mut(&mut self) -> &mut AutomationsState {
        &mut self.automations
    }

    pub fn open_automations(&mut self) {
        self.app = AppKind::Automations;
        self.route = Route::Main;
    }

    pub fn open_sample_automations(&mut self) {
        if self.sample_mode {
            self.automations.load_sample();
            self.open_automations();
        }
    }

    fn open_automations_for_site(&mut self, site: Option<forge_core::ipc_seo::SiteId>) {
        let Some(site) = site else {
            self.open_automations_for_project();
            return;
        };
        self.open_automations();
        let project = self
            .seo
            .sites
            .iter()
            .find(|row| row.id == site)
            .and_then(|row| row.project);
        self.automations.focus_site(project, site);
    }

    fn open_automations_for_project(&mut self) {
        self.open_automations();
        let project = self.state.project.as_ref().map(|project| project.id);
        self.automations.focus_project(project);
    }

    pub fn artifacts(&self) -> &ArtifactsState {
        &self.artifacts
    }

    pub fn artifacts_mut(&mut self) -> &mut ArtifactsState {
        &mut self.artifacts
    }

    pub fn canvas_native_view(&self) -> Option<crate::artifacts::NativeView> {
        self.artifacts
            .view
            .filter(|_| self.route == Route::Artifacts)
    }

    pub fn canvas_target(&self) -> Option<(PathBuf, forge_core::ipc_artifacts::CanvasId)> {
        let root = self.state.project.as_ref()?.root.clone();
        Some((root, self.artifacts.open.clone()?))
    }

    pub fn take_canvas_cmds(&mut self) -> Vec<crate::artifacts::host::HostCmd> {
        self.artifacts.take_host_cmds()
    }

    pub fn canvas_message(&mut self, msg: crate::artifacts::host::HostMsg) {
        let theme = self.theme;
        self.artifacts.host_msg(msg, &theme);
    }

    pub fn canvas_files_changed(&mut self, boards: &[String]) {
        self.artifacts.file_changed(boards);
    }

    pub fn set_canvas_native_state(&mut self, covered: bool, problem: Option<String>) {
        self.artifacts.set_native(covered, problem);
    }

    fn toggle_screen(&mut self, target: Route) {
        if self.route == target {
            self.close_screen();
        } else if target == Route::Settings {
            self.open_settings(self.settings.page);
        } else if target == Route::Artifacts {
            self.open_artifacts();
        } else if target == Route::Evidence {
            self.open_evidence();
        } else if target == Route::Brain {
            self.open_brain();
        } else if target == Route::Assistant {
            self.open_assistant();
        } else {
            self.open_planner();
        }
    }

    pub fn close_screen(&mut self) {
        if self.route == Route::Settings {
            self.return_from_settings();
        }
        self.route = Route::Main;
    }

    pub fn set_toast(&mut self, toast: Toast) {
        self.toast = Some(toast);
    }

    pub fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }

    pub fn pin_theme_for_gallery(&mut self, ctx: &egui::Context, theme: Theme) {
        self.apply_theme(ctx, theme);
        self.settings.appearance.pin(theme);
    }

    pub fn apply_theme(&mut self, ctx: &egui::Context, theme: Theme) -> bool {
        let previous = std::mem::replace(&mut self.theme, theme);
        let changed = self.theme.apply_changed(ctx, &previous);
        if changed {
            ctx.request_repaint();
        }
        changed
    }

    fn pump_appearance(&mut self, ctx: &egui::Context) {
        if self.sample_mode {
            return;
        }
        let person = self.person_target();
        let Some(port) = self.port.as_deref_mut() else {
            return;
        };
        let appearance = &mut self.settings.appearance;
        appearance.pump(port, person);
        if let Some(theme) = appearance.take_live(ctx) {
            self.apply_theme(ctx, theme);
        }
        if let Some(toast) = self.settings.appearance.take_toast() {
            self.toast = Some(toast);
        }
    }

    fn person_target(&self) -> forge_core::ipc::PersonTarget {
        forge_core::ipc::PersonTarget {
            project: self.state.project.as_ref().map(|project| project.id),
            session: None,
        }
    }

    fn route_screen(&mut self, ui: &mut Ui) {
        let person = self.person_target();
        let name = self.state.project.as_ref().map(|project| &project.name);
        if self.route == Route::Brain && self.brain.project_name.as_ref() != name {
            self.brain.project_name = name.cloned();
        }
        if self.settings.agents.project_name.as_ref() != name {
            self.settings.agents.project_name = name.cloned();
        }
        let mut fallback = crate::agent::FakePort::new();
        let port: &mut dyn AgentPort = match self.port.as_deref_mut() {
            Some(port) => port,
            None => &mut fallback,
        };
        let mut cx = Cx {
            theme: &self.theme,
            project: person.project,
            person,
            engines: &self.state.engines,
            goto: &mut self.goto,
            toast: &mut self.toast,
        };
        match self.route {
            Route::Settings => settings::show(ui, &mut self.settings, port, &mut cx),
            Route::Planner => crate::planner::show(ui, &mut self.planner, port, &mut cx),
            Route::Artifacts => {
                self.artifacts.session = self.state.selected;
                crate::artifacts::show(ui, &mut self.artifacts, port, &mut cx);
            }
            Route::Evidence => crate::evidence::show(ui, &mut self.evidence, port, &mut cx),
            Route::Brain => crate::brain::show(ui, &mut self.brain, port, &mut cx),
            Route::KitSheet => crate::gallery::kit_sheet::show(ui, cx.theme),
            Route::ShapeSheet => crate::gallery::assistant::show_sheet(ui, cx.theme),
            Route::Main | Route::Assistant => {}
        }
    }

    fn seo_screen(&mut self, ui: &mut Ui) {
        if self.sample_mode && !self.seo.loaded {
            self.seo.load_sample();
        }
        let person = self.person_target();
        self.seo.projects = self
            .palette_projects()
            .into_iter()
            .map(|project| (project.id, project.name))
            .collect();
        let mut fallback = crate::agent::FakePort::new();
        let port: &mut dyn AgentPort = match self.port.as_deref_mut() {
            Some(port) => port,
            None => &mut fallback,
        };
        let mut cx = Cx {
            theme: &self.theme,
            project: person.project,
            person,
            engines: &self.state.engines,
            goto: &mut self.goto,
            toast: &mut self.toast,
        };
        crate::seo::show(ui, &mut self.seo, port, &mut cx);
    }

    fn automations_screen(&mut self, ui: &mut Ui) {
        if self.sample_mode && !self.automations.loaded {
            self.automations.load_sample();
        }
        let person = self.person_target();
        self.automations.phone_gate = self.settings.remote.phone_can_approve();
        self.automations.projects = self
            .palette_projects()
            .into_iter()
            .map(|project| (project.id, project.name))
            .collect();
        if !self.seo.sites.is_empty() {
            self.automations.sites = self
                .seo
                .sites
                .iter()
                .map(|row| (row.id, row.name.clone()))
                .collect();
        }
        let mut fallback = crate::agent::FakePort::new();
        let port: &mut dyn AgentPort = match self.port.as_deref_mut() {
            Some(port) => port,
            None => &mut fallback,
        };
        let mut cx = Cx {
            theme: &self.theme,
            project: person.project,
            person,
            engines: &self.state.engines,
            goto: &mut self.goto,
            toast: &mut self.toast,
        };
        crate::automations::show(ui, &mut self.automations, port, &mut cx);
    }

    fn apply_goto(&mut self) {
        match self.goto.take() {
            Some(Goto::Settings(page)) => self.open_settings(page),
            Some(Goto::Back) => self.close_screen(),
            Some(Goto::Planner) => self.open_planner(),
            Some(Goto::Automations(site)) => self.open_automations_for_site(site),
            Some(Goto::Session(session)) => self.show_session(session),
            None => {}
        }
    }

    fn show_crash_notice(&mut self, ui: &mut Ui, top: f32) {
        let person = self.person_target();
        if let Some(port) = self.port.as_deref_mut() {
            self.crash_notice.pump(port, person);
        }
        if let Some(crash_notice::Action::Open(report)) =
            self.crash_notice.show(ui, &self.theme, top)
        {
            self.settings.updates.open_report(report);
            self.open_settings(Page::Updates);
        }
    }

    pub fn open_sample_updates(&mut self) {
        if self.sample_mode {
            self.settings.updates.load_sample();
            self.open_settings(Page::Updates);
        }
    }

    fn show_pc_banner(&mut self, ui: &mut Ui) -> f32 {
        if let Some(port) = self.port.as_deref_mut() {
            self.pc.pump(port);
        }
        let Some(session) = self.pc.used_by() else {
            return 0.0;
        };
        let title = self
            .state
            .sessions
            .iter()
            .find(|row| row.session.id == session)
            .map(|row| row.session.title.as_str());
        let title = match title {
            Some(title) => title,
            None if self.assistant.state.session() == Some(session) => {
                self.assistant.talk.name.as_str()
            }
            None => "A chat in another project",
        };
        self.pc.show(ui, &self.theme, title, now_ms())
    }

    pub fn pc_use(&self) -> Option<&forge_core::ipc_pc::PcLease> {
        self.pc.lease()
    }

    pub fn open_sample_pc_use(&mut self, lease: forge_core::ipc_pc::PcLease) {
        if self.sample_mode {
            self.pc.set_lease(Some(lease));
        }
    }

    pub fn crash_notice(&self) -> Option<&crash_notice::Notice> {
        self.crash_notice.notice()
    }

    fn notice_is_over(&self) -> bool {
        !self.sample_mode
            && self.notice_toast.as_ref().is_some_and(|notice| {
                notice.kind == NoticeKind::NeedsYou
                    && self
                        .state
                        .activity
                        .row(notice.project)
                        .is_some_and(|row| row.needs_you == 0)
            })
    }

    fn page_above(&mut self, ctx: &egui::Context, line: Option<f32>) {
        if let Some(pane) = &mut self.browser
            && pane.keep_above != line
        {
            pane.keep_above = line;
            ctx.request_repaint();
        }
    }

    fn show_toast(&mut self, ui: &mut Ui, start: f32, panel: Option<egui::Rect>) {
        let Some(toast) = self.toast.clone() else {
            self.toast_clock = None;
            self.page_above(ui.ctx(), None);
            return;
        };
        if toast.tone == ToastTone::Notice && self.notice_is_over() {
            self.toast = None;
            return;
        }
        let theme = self.theme;
        let from = start + theme.space.s8;
        let native = self
            .browser_native_page()
            .map(|page| page.rect)
            .into_iter()
            .chain(self.canvas_native_view().map(|view| view.rect));
        let stop = native
            .chain(panel)
            .map(|rect| {
                if panel == Some(rect) {
                    rect.right()
                } else {
                    rect.left()
                }
            })
            .reduce(f32::min)
            .map(|edge| edge - theme.space.s8);
        let (width, under_page) = toast_width(from, theme.sizes.toast_width, stop);
        let (width, lift) = toast_clear_of(
            (from, width),
            theme.sizes.status_bar + theme.space.s16,
            ui.ctx().content_rect().bottom(),
            theme.space.s8,
            &crate::composer::place::covered(ui.ctx()),
        );
        if !under_page {
            self.page_above(ui.ctx(), None);
        } else if self
            .browser
            .as_ref()
            .is_some_and(|pane| pane.native_page.is_some() && pane.keep_above.is_none())
        {
            let line = ui.ctx().content_rect().bottom() - lift - TOAST_STRIP;
            self.page_above(ui.ctx(), Some(line));
            return;
        }
        let c = theme.colors;
        let notice = (toast.tone == ToastTone::Notice)
            .then_some(self.notice_toast.as_ref())
            .flatten();
        let dot = match toast.tone {
            ToastTone::Changed => c.ok,
            ToastTone::Undone => c.text_muted,
            ToastTone::Refused => c.warn,
            ToastTone::Notice => match notice.map(|notice| notice.kind) {
                Some(NoticeKind::NeedsYou | NoticeKind::RunWaiting) => c.warn,
                Some(NoticeKind::Finished { failed: true } | NoticeKind::RunFailed) => c.error,
                _ => c.review,
            },
        };
        let open_run = notice.and_then(|notice| Some((notice.project, notice.workflow.clone()?)));
        let open_root = notice
            .filter(|_| open_run.is_none())
            .and_then(|notice| notice.root.clone());
        let mut run_clicked = false;
        let mut open_clicked = false;
        let mut undo_clicked = false;
        let mut dismissed = false;
        let shown = crate::kit::popup_area(egui::Id::unique("forge.toast"))
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(from, -lift))
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(c.surface_2)
                    .stroke(Stroke::new(1.0, c.border_strong))
                    .corner_radius(CornerRadius::same(theme.radii.r10))
                    .shadow(egui::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: c.shadow,
                    })
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(width - theme.space.s12 * 2.0);
                        ui.horizontal_top(|ui| {
                            let (dot_rect, _) = ui.allocate_exact_size(
                                egui::vec2(theme.sizes.chip_dot, theme.text.dense),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                theme.sizes.chip_dot / 2.0,
                                dot,
                            );
                            let pad = ui.spacing().button_padding.x * 2.0;
                            let gap = ui.spacing().item_spacing.x;
                            let close_width = ui
                                .painter()
                                .layout_no_wrap(
                                    "×".to_owned(),
                                    font_regular(theme.text.base),
                                    c.text,
                                )
                                .size()
                                .x;
                            ui.vertical(|ui| {
                                ui.set_max_width(
                                    width
                                        - theme.space.s12 * 2.0
                                        - theme.sizes.chip_dot
                                        - gap * 3.0
                                        - pad
                                        - close_width,
                                );
                                ui.label(
                                    RichText::new(&toast.title)
                                        .font(font_medium(theme.text.dense))
                                        .color(c.text),
                                );
                                ui.label(
                                    RichText::new(&toast.sub)
                                        .font(font_regular(theme.text.meta))
                                        .color(c.text_muted),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                let close = ui.add(
                                    egui::Button::new(
                                        RichText::new("×")
                                            .font(font_regular(theme.text.base))
                                            .color(c.text_muted),
                                    )
                                    .frame(false),
                                );
                                crate::drive::mark::AgentControl::button(
                                    "toast.dismiss",
                                    "Dismiss notice",
                                )
                                .attach(ui, &close);
                                dismissed = close.clicked();
                            });
                        });
                        if open_root.is_none() && open_run.is_none() && toast.undo.is_none() {
                            return;
                        }
                        ui.add_space(theme.space.s8);
                        ui.horizontal(|ui| {
                            ui.add_space(theme.sizes.chip_dot + ui.spacing().item_spacing.x);
                            let mut button = |label: &str| {
                                ui.add(
                                    egui::Button::new(
                                        RichText::new(label)
                                            .font(font_medium(theme.text.small))
                                            .color(c.text),
                                    )
                                    .fill(c.surface_2)
                                    .stroke(Stroke::new(1.0, c.border_strong))
                                    .corner_radius(theme.radii.r7)
                                    .min_size(egui::vec2(0.0, theme.sizes.button)),
                                )
                            };
                            let undo = toast.undo.is_some().then(|| button("Undo"));
                            let open = open_root.is_some().then(|| button("Open project"));
                            let run = open_run.is_some().then(|| button("See the run"));
                            if let Some(run) = run {
                                crate::drive::mark::AgentControl::button(
                                    "toast.open_run",
                                    "See the run",
                                )
                                .protected()
                                .attach(ui, &run);
                                run_clicked = run.clicked();
                            }
                            if let Some(undo) = undo {
                                crate::drive::mark::AgentControl::button("toast.undo", "Undo")
                                    .attach(ui, &undo);
                                undo_clicked = undo.clicked();
                            }
                            if let Some(open) = open {
                                crate::drive::mark::AgentControl::button(
                                    "toast.open_project",
                                    "Open project",
                                )
                                .protected()
                                .attach(ui, &open);
                                open_clicked = open.clicked();
                            }
                        });
                    });
            });
        if under_page {
            let line = shown.response.rect.top() - theme.space.s8;
            self.page_above(ui.ctx(), Some(line));
        }
        let (now, focused) = ui.input(|input| (input.time, input.focused));
        let in_page = !focused && forge_paths::os::own_window_in_front();
        let mut clock = self
            .toast_clock
            .take()
            .filter(|clock| clock.toast == toast)
            .unwrap_or_else(|| ToastClock::new(toast.clone(), now));
        let read = focused || in_page;
        let expired = clock.tick(now, read && !shown.response.contains_pointer());
        let look_again = if in_page { 1.0 } else { f64::INFINITY };
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(
                clock.left.max(0.1).min(look_again),
            ));
        self.toast_clock = Some(clock);
        if open_clicked {
            self.toast = None;
            if let Some(root) = open_root {
                self.open_project(root);
            }
        } else if run_clicked {
            self.toast = None;
            if let Some((project, workflow)) = open_run {
                self.open_automations();
                self.automations.focus_project(None);
                self.automations.select(project, workflow);
            }
        } else if undo_clicked {
            let person = self.person_target();
            if let (Some(undo), Some(port)) = (toast.undo, self.port.as_deref_mut()) {
                port.act(&undo.action, undo.input, person);
            }
            self.toast = None;
        } else if dismissed || expired {
            self.toast = None;
            ui.ctx().request_repaint();
        }
    }

    /// Attach the agent bridge. Events drain inside a per-frame budget, so the UI thread
    /// never waits on IPC.
    pub fn set_port(&mut self, port: Box<dyn AgentPort>) {
        self.port = Some(port);
    }

    /// Attach the browser bridge. Browser frames and control state drain independently of the
    /// agent bridge so a screencast cannot starve session events.
    pub fn set_browser_port(&mut self, port: Box<dyn BrowserPort>) {
        self.browser_port = Some(port);
    }

    pub fn browser_native_page(&self) -> Option<crate::browser::NativePage> {
        self.browser.as_ref().and_then(|pane| pane.native_page)
    }

    pub fn drive_context(&self) -> crate::drive::DriveContext {
        let project = self.state.project.as_ref();
        let title = match project {
            Some(project) => format!("Forge — {}", project.name),
            None => "Forge".to_owned(),
        };
        let web_views = self
            .browser_native_page()
            .filter(|_| !self.native_covered)
            .map(|page| (format!("browser tab {}", page.tab.0), page.rect))
            .into_iter()
            .chain(
                self.canvas_native_view()
                    .filter(|_| !self.artifacts.native_covered)
                    .map(|view| ("artifacts.view".to_owned(), view.rect)),
            )
            .collect();
        crate::drive::DriveContext {
            project: project.map(|project| project.id),
            title,
            web_views,
        }
    }

    pub fn set_browser_native_state(&mut self, covered: bool, problem: Option<String>) {
        self.native_covered = covered;
        self.native_problem = problem;
    }

    pub fn open_sample_browser(&mut self) {
        if self.sample_mode {
            self.browser = Some(BrowserPane::sample());
        }
    }

    pub fn open_sample_browser_empty(&mut self) {
        if self.sample_mode {
            let mut pane = BrowserPane::sample();
            pane.view.tabs.clear();
            pane.view.steps.clear();
            pane.selected = None;
            self.browser = Some(pane);
        }
    }

    pub fn browser_pane(&self) -> Option<&BrowserPane> {
        self.browser.as_ref()
    }

    pub fn browser_pane_mut(&mut self) -> Option<&mut BrowserPane> {
        self.browser.as_mut()
    }

    pub fn new_sample(ctx: &egui::Context) -> Self {
        let mut shell = Self::new(ctx);
        shell.sample_mode = true;
        shell.usage = crate::usage_popover::UsagePopover::sample();
        shell.state = sample_state();
        shell.settings.remote.load_sample();
        shell
    }

    pub fn open_sample_usage_tokens(&mut self) {
        self.open_sample_usage();
        self.usage.set_side(crate::usage_popover::Side::Tokens);
    }

    pub fn open_sample_usage(&mut self) {
        if self.sample_mode {
            self.usage.open = true;
        }
    }

    pub fn open_sample_index_popup(&mut self) {
        if self.sample_mode {
            self.sample_index_popup = true;
        }
    }

    pub fn open_sample_theme_list(&mut self) {
        if self.sample_mode {
            self.settings.appearance.show_sample_list();
        }
    }

    pub fn open_sample_heads_diff(&mut self) {
        if self.sample_mode {
            let lead = SessionId(1);
            self.focus_head(lead, Some(forge_core::hydra::HeadId(1)));
            if let Some(head) = self
                .state
                .heads
                .get_mut(&lead)
                .and_then(|model| model.head_mut(forge_core::hydra::HeadId(1)))
            {
                head.tab = crate::heads::model::HeadTab::Diff;
                head.diff_asked = true;
            }
            self.state.diff_view = Some(crate::sample::sample_diff_view());
        }
    }

    pub fn open_sample_head_page(&mut self) {
        let (lead, head) = (SessionId(1), forge_core::hydra::HeadId(1));
        let marks = self
            .state
            .heads
            .get(&lead)
            .and_then(|model| model.head(head))
            .map(|entry| entry.change_marks());
        if let Some(marks) = marks.filter(|_| self.sample_mode) {
            let view = crate::sample::sample_diff_view();
            if let Some(entry) = self
                .state
                .heads
                .get_mut(&lead)
                .and_then(|model| model.head_mut(head))
            {
                entry.row.files = view.files().len() as u32;
                entry.row.added = view.files().iter().map(|file| file.added).sum();
                entry.row.removed = view.files().iter().map(|file| file.removed).sum();
            }
            let marks = self
                .state
                .heads
                .get(&lead)
                .and_then(|model| model.head(head))
                .map_or(marks, |entry| entry.change_marks());
            let page = crate::ide::head_page::HeadPage::loaded(lead, marks, view);
            self.state.head_pages.insert(head, page);
            self.ide
                .open_head_page(&mut self.state, head, Default::default());
        }
    }

    pub fn open_sample_head(&mut self) {
        if self.sample_mode {
            self.focus_head(SessionId(1), Some(forge_core::hydra::HeadId(1)));
        }
    }

    pub fn open_sample_approvals(&mut self) {
        self.open_sample_approval_list(crate::sample::sample_approvals());
    }

    pub fn open_sample_approval_list(
        &mut self,
        list: Vec<forge_core::surface::approval::ApprovalView>,
    ) {
        if self.sample_mode {
            let call = forge_core::surface::approval::ApprovalCall::List { project: None };
            let reply = forge_core::surface::approval::ApprovalReply::List(list);
            self.state
                .approvals
                .apply_reply(crate::agent::PortCommandId(0), Ok((&call, &reply)));
        }
    }

    pub fn show_sample_close(&mut self, report: CloseReport) {
        self.close = Some(CloseState {
            report,
            stop: None,
            error: None,
            not_kept: false,
        });
    }

    pub fn show_sample_notice(&mut self, notice: &Notice) {
        self.show_notices(
            &egui::Context::default(),
            std::slice::from_ref(notice),
            true,
        );
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Open a project folder through the port (and remember nothing here; the app saves the
    /// choice in the store kv).
    ///
    /// Nothing is written, asked or lost: when the daemon answers, the project being left is
    /// parked as it is (unsaved tabs, drafts, selection) and comes back as it was.
    pub fn open_project(&mut self, root: PathBuf) {
        self.save_project_layout();
        if let Some(port) = &mut self.port {
            port.save_last_project(root.clone());
            port.open_project(root);
        }
    }

    /// The system is ending the session: keep what a window close keeps and ask nothing.
    pub fn end_now(&mut self) {
        self.close_cleared = true;
        self.close_discards = true;
        let _ = self.ready_to_close();
    }

    /// The window was asked to close. With nothing unsaved and nothing running it goes
    /// through at once. Otherwise the heads-up is shown and the close is held until the person
    /// chooses; the caller must cancel it for now.
    pub fn ready_to_close(&mut self) -> bool {
        self.finish_workspace_load();
        if !self.close_cleared {
            let report = self.close_report();
            if !report.is_empty() {
                if self.close.is_none() {
                    self.close = Some(CloseState {
                        report,
                        stop: None,
                        error: None,
                        not_kept: false,
                    });
                    self.read_disk_only_workspaces();
                }
                return false;
            }
        }
        let skipped = self.persist_workspaces();
        let kept = match &mut self.port {
            Some(port) => port.finish_workspace_saves(),
            None => Ok(()),
        };
        let error = match kept {
            _ if self.close_discards => return true,
            Err(problem) => format!(
                "Forge could not write it to its data folder ({problem}). Free some space or check the folder, then try again."
            ),
            Ok(()) if !skipped.is_empty() => format!(
                "Too large to keep for next time: {}. Save the file or copy the text first.",
                skipped.join("; ")
            ),
            Ok(()) => return true,
        };
        self.close_cleared = false;
        self.close = Some(CloseState {
            report: self.close_report(),
            stop: None,
            error: Some(error),
            not_kept: true,
        });
        false
    }

    fn read_disk_only_workspaces(&mut self) {
        let Some(port) = &mut self.port else {
            return;
        };
        for (id, disk) in &mut self.disk_only {
            if disk.read.is_none() && disk.workspace.is_none() {
                disk.read = Some(port.load_workspace(*id));
            }
        }
    }

    pub fn close_dialog_open(&self) -> bool {
        self.close.is_some()
    }

    pub fn close_report(&self) -> CloseReport {
        let mut report = CloseReport::default();
        if self.sample_mode {
            return report;
        }
        if let Some(project) = &self.state.project {
            let mut workspace = ParkedWorkspace::default();
            self.ide
                .snapshot_into(project.id, &project.root, &mut workspace, false);
            for path in workspace.unsaved_paths() {
                report.unsaved.push(UnsavedFile {
                    project: project.name.clone(),
                    path: relative_to(&project.root, path),
                    why: None,
                });
            }
            self.screens_into(project.id, &mut workspace);
            for label in workspace.unsaved_drafts() {
                report.drafts.push(draft_line(&project.name, &label));
            }
        }
        for (id, workspace) in self.workspaces.iter() {
            let name = self.project_name(id);
            let root = self.parked_meta.get(&id).map(|(_, root)| root.clone());
            for path in workspace.unsaved_paths() {
                report.unsaved.push(UnsavedFile {
                    project: name.clone(),
                    path: match &root {
                        Some(root) => relative_to(root, path),
                        None => path,
                    },
                    why: None,
                });
            }
            for label in workspace.unsaved_drafts() {
                report.drafts.push(draft_line(&name, &label));
            }
        }
        let mut on_disk: Vec<_> = self.disk_only.iter().collect();
        on_disk.sort_by_key(|(id, _)| id.0);
        for (id, disk) in on_disk {
            let name = self.project_name(*id);
            let root = self.parked_meta.get(id).map(|(_, root)| root.clone());
            for path in &disk.unsaved {
                report.unsaved.push(UnsavedFile {
                    project: name.clone(),
                    path: match &root {
                        Some(root) => relative_to(root, path.clone()),
                        None => path.clone(),
                    },
                    why: None,
                });
            }
            for label in &disk.drafts {
                report.drafts.push(draft_line(&name, label));
            }
        }
        report.unsaved.extend(self.unsaved_notes());
        for row in self.state.activity.rows() {
            if row.running > 0 || row.needs_you > 0 {
                report.running.push(RunningWork {
                    project: self.project_name(row.project),
                    running: row.running,
                    needs_you: row.needs_you,
                });
            }
        }
        report.running.sort_by(|a, b| a.project.cmp(&b.project));
        report
    }

    fn project_name(&self, project: ProjectId) -> String {
        if let Some(open) = self
            .state
            .project
            .as_ref()
            .filter(|open| open.id == project)
        {
            return open.name.clone();
        }
        if let Some((name, _)) = self.parked_meta.get(&project) {
            return name.clone();
        }
        if let Some(known) = self
            .state
            .recent_projects
            .iter()
            .find(|known| known.id == project)
        {
            return known.name.clone();
        }
        self.state.activity.name_of(project)
    }

    pub fn parked_unsaved(&self) -> Vec<(ProjectId, PathBuf)> {
        self.workspaces.unsaved()
    }

    fn live_workspace(&self, project: &Project) -> ParkedWorkspace {
        let mut workspace = ParkedWorkspace::default();
        self.state.park_sessions_into(&mut workspace);
        self.ide
            .snapshot_into(project.id, &project.root, &mut workspace, true);
        self.screens_into(project.id, &mut workspace);
        let (selected, draft) = self.persons_place();
        workspace.selected = selected;
        draft_into(draft, &project.root, &mut workspace);
        let (text, attachments) = self.his_unsent();
        workspace.assistant_draft = ParkedDraft {
            text,
            attachments,
            queued: Vec::new(),
        };
        let draft = self.assistants_draft();
        workspace.assistant_settings = draft.chosen.then(|| draft.settings.clone());
        workspace
    }

    fn screens_into(&self, project: ProjectId, workspace: &mut ParkedWorkspace) {
        workspace.automations = self.automations.draft();
        let artifacts = self.artifacts.project_state();
        workspace.artifacts = (!artifacts.is_default()).then_some(artifacts);
        workspace.evidence = self.evidence.project_state(project);
        workspace.browser_tab = self.browser_tab();
        workspace.browser_order = self.browser_order();
    }

    fn browser_order(&self) -> Vec<forge_core::browser::TabId> {
        self.browser
            .as_ref()
            .or(self.browser_hidden.as_ref())
            .map(|pane| pane.order.clone())
            .unwrap_or_default()
    }

    fn browser_tab(&self) -> Option<forge_core::browser::TabId> {
        self.browser
            .as_ref()
            .or(self.browser_hidden.as_ref())
            .and_then(|pane| pane.selected)
    }

    fn park_screens(&mut self, project: ProjectId, workspace: &mut ParkedWorkspace) {
        workspace.automations = self.automations.park_draft();
        let artifacts = self.artifacts.park_project();
        workspace.artifacts = (!artifacts.is_default()).then_some(artifacts);
        workspace.evidence = self.evidence.park_project(project);
        workspace.browser_tab = self.browser_tab();
        workspace.browser_order = self.browser_order();
        if let (Some(pane), Some(port)) = (self.browser.as_mut(), self.browser_port.as_mut())
            && let Some(tab) = pane.subscribed_tab.take()
        {
            port.unsubscribe(tab);
        }
        self.browser_hidden = None;
        if self.browser.is_some() {
            self.browser = Some(BrowserPane::new());
        }
    }

    fn restore_screens(&mut self, project: ProjectId, workspace: &ParkedWorkspace) {
        if let Some(draft) = &workspace.automations
            && self.automations.draft().is_none()
        {
            self.automations.restore_draft(draft.clone());
        }
        if let Some(artifacts) = &workspace.artifacts
            && self.artifacts.project_state().is_default()
        {
            self.artifacts.restore_project(artifacts);
        }
        if let Some(evidence) = &workspace.evidence {
            self.evidence.queue_restore(project, evidence.clone());
        }
        if let Some(tab) = workspace.browser_tab
            && let Some(pane) = self.browser.as_mut().or(self.browser_hidden.as_mut())
        {
            pane.restore_selected(tab);
        }
        if !workspace.browser_order.is_empty()
            && let Some(pane) = self.browser.as_mut().or(self.browser_hidden.as_mut())
        {
            pane.restore_order(workspace.browser_order.clone());
        }
    }

    fn write_workspace(&mut self, project: ProjectId, workspace: &ParkedWorkspace) -> Vec<String> {
        let saved = workspace.to_saved();
        if !saved.skipped.is_empty() {
            self.toast = Some(Toast {
                tone: ToastTone::Refused,
                title: "Some unsaved text is kept in memory only".to_owned(),
                sub: saved.skipped.join("; "),
                undo: None,
            });
        }
        if let Some(port) = &mut self.port {
            port.save_workspace(project, saved.json, saved.unsaved);
        }
        saved.skipped
    }

    fn persist_workspaces(&mut self) -> Vec<String> {
        let mut skipped = Vec::new();
        if self.sample_mode {
            return skipped;
        }
        if let Some(project) = self.state.project.clone() {
            let live = self.live_workspace(&project);
            skipped.extend(self.write_workspace(project.id, &live));
        }
        let parked: Vec<(ProjectId, ParkedWorkspace)> = self
            .workspaces
            .iter()
            .map(|(id, workspace)| (id, workspace.clone()))
            .collect();
        for (id, workspace) in parked {
            skipped.extend(self.write_workspace(id, &workspace));
        }
        skipped
    }

    fn parked_lines(&self, project: ProjectId) -> Vec<UnsavedFile> {
        let name = self.project_name(project);
        let root = self.parked_meta.get(&project).map(|(_, root)| root.clone());
        let shown = |path: PathBuf| match &root {
            Some(root) => relative_to(root, path),
            None => path,
        };
        let mut lines = Vec::new();
        if let Some(workspace) = self.workspaces.get(project) {
            for path in workspace.unsaved_paths() {
                lines.push(UnsavedFile {
                    project: name.clone(),
                    path: shown(path),
                    why: None,
                });
            }
            for label in workspace.unsaved_drafts() {
                lines.push(draft_line(&name, &label));
            }
        }
        if let Some(disk) = self.disk_only.get(&project) {
            for path in &disk.unsaved {
                lines.push(UnsavedFile {
                    project: name.clone(),
                    path: shown(path.clone()),
                    why: None,
                });
            }
            for label in &disk.drafts {
                lines.push(draft_line(&name, label));
            }
        }
        lines
    }

    fn drop_workspace(&mut self, project: ProjectId) {
        self.workspaces.take(project);
        self.disk_only.remove(&project);
        self.parked_meta.remove(&project);
        if let Some(port) = &mut self.port {
            port.delete_workspace(project);
        }
    }

    pub fn forget_project(&mut self, project: ProjectId) {
        if self.sample_mode
            || self
                .state
                .project
                .as_ref()
                .is_some_and(|open| open.id == project)
        {
            return;
        }
        let lines = self.parked_lines(project);
        if lines.is_empty() {
            self.drop_workspace(project);
            return;
        }
        if self.removal.is_some() || self.removal_declined.contains(&project) {
            return;
        }
        let report = CloseReport {
            unsaved: lines,
            drafts: Vec::new(),
            running: Vec::new(),
        };
        self.removal = Some(RemoveState {
            project,
            name: self.project_name(project),
            lines: report.lines(),
        });
    }

    fn on_workspace_cleanup(&mut self, event: &PortEvent) {
        if self.sample_mode {
            return;
        }
        let PortEvent::Command { id, result, .. } = event else {
            return;
        };
        match result {
            Ok(crate::agent::PortOutcome::ProjectsListed { .. }) => {
                if let Some(port) = &mut self.port
                    && !self.workspaces_pruned
                {
                    self.workspaces_pruned = true;
                    self.workspaces_listing = Some(port.list_workspaces());
                }
            }
            Ok(crate::agent::PortOutcome::WorkspacesListed { workspaces })
                if self.workspaces_listing == Some(*id) =>
            {
                self.workspaces_listing = None;
                let open = self.state.project.as_ref().map(|project| project.id);
                for row in workspaces {
                    let project = &row.project;
                    let known = self
                        .state
                        .recent_projects
                        .iter()
                        .any(|known| known.id == *project);
                    let here = self.workspaces.get(*project).is_some()
                        || self.disk_only.contains_key(project);
                    if row.prunable()
                        && !known
                        && !here
                        && Some(*project) != open
                        && let Some(port) = &mut self.port
                    {
                        port.delete_workspace(*project);
                    }
                }
            }
            _ => {}
        }
    }

    /// The daemon opened another project: park what the window shows for the one it leaves.
    fn leave_workspace(&mut self) {
        if self.sample_mode {
            return;
        }
        self.leave_assistant();
        self.finish_workspace_load();
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let mut workspace = ParkedWorkspace::default();
        self.state.park_sessions_into(&mut workspace);
        self.ide
            .snapshot_into(project.id, &project.root, &mut workspace, true);
        self.park_screens(project.id, &mut workspace);
        let mut draft = std::mem::take(&mut self.draft);
        if let Some(creating) = draft.creating.take() {
            self.inflight_drafts.insert(
                creating,
                InflightDraft {
                    draft,
                    project: project.id,
                    assistant: false,
                },
            );
        } else {
            draft_into(&draft, &project.root, &mut workspace);
        }
        self.write_workspace(project.id, &workspace);
        self.parked_meta
            .insert(project.id, (project.name.clone(), project.root.clone()));
        for (id, evicted) in self.workspaces.park(project.id, workspace) {
            self.write_workspace(id, &evicted);
            let unsaved = evicted.unsaved_paths();
            let drafts = evicted.unsaved_drafts();
            if unsaved.is_empty() && drafts.is_empty() {
                self.disk_only.remove(&id);
            } else {
                self.disk_only.insert(
                    id,
                    DiskOnly {
                        unsaved,
                        drafts,
                        read: None,
                        workspace: None,
                    },
                );
            }
        }
        self.workspace_load = None;
        self.workspace_saver.reset();
    }

    /// The daemon opened a project: bring back what was parked for it, from memory now or
    /// from the data folder when the reply arrives.
    fn enter_workspace(&mut self, project: &Project) {
        if self.sample_mode {
            return;
        }
        self.ide.bind_project(Some(&project.root));
        self.draft.ui.images.bind_root(Some(project.root.clone()));
        self.parked_meta.remove(&project.id);
        self.disk_only.remove(&project.id);
        if let Some(workspace) = self.workspaces.take(project.id) {
            self.apply_workspace(project, &workspace);
        } else if let Some(port) = &mut self.port {
            let command = port.load_workspace(project.id);
            self.workspace_load = Some((project.id, command));
        }
    }

    fn apply_workspace(&mut self, project: &Project, workspace: &ParkedWorkspace) {
        self.ide.restore_from(project.id, &project.root, workspace);
        if matches!(
            self.host.open_item(LayoutMode::Ide),
            Some(RailItem::Files | RailItem::Git)
        ) {
            let item = match self.ide.side() {
                crate::ide::Side::Files => RailItem::Files,
                crate::ide::Side::Git => RailItem::Git,
            };
            self.host.set(LayoutMode::Ide, Some(item));
        }
        self.restore_screens(project.id, workspace);
        self.state.restore_sessions(workspace);
        let draft = self.persons_draft_mut();
        if restore_draft(draft, &workspace.no_session_draft)
            && let Some(settings) = &workspace.no_session_settings
        {
            draft.settings = settings.clone();
        }
        let draft = self.assistants_draft_mut();
        if restore_draft(draft, &workspace.assistant_draft)
            && let Some(settings) = &workspace.assistant_settings
        {
            draft.settings = settings.clone();
            draft.chosen = true;
        }
    }

    fn return_inflight_draft(&mut self, inflight: InflightDraft, why: &str) {
        let InflightDraft {
            draft,
            project,
            assistant,
        } = inflight;
        if assistant || self.state.project.as_ref().map(|open| open.id) == Some(project) {
            let target = if assistant {
                self.assistants_draft_mut()
            } else {
                self.persons_draft_mut()
            };
            if target.ui.draft.is_empty() && target.ui.attachments.is_empty() {
                target.settings = draft.settings;
                target.chosen = draft.chosen;
                target.allow_all = draft.allow_all;
            }
            put_before(&mut target.ui.draft, &draft.ui.draft);
            target.ui.attachments.splice(0..0, draft.ui.attachments);
            target.ui.last_error = Some(why.to_owned());
            return;
        }
        let saved = match self.workspaces.get(project) {
            Some(workspace) => Some(workspace.clone()),
            None => self
                .port
                .as_mut()
                .and_then(|port| port.read_workspace_now(project))
                .and_then(|(json, unsaved)| ParkedWorkspace::from_saved(&json, unsaved)),
        };
        let mut workspace = saved.unwrap_or_default();
        let target = &mut workspace.no_session_draft;
        if target.is_empty() {
            workspace.no_session_settings = Some(draft.settings);
        }
        put_before(&mut target.text, &draft.ui.draft);
        target.attachments.splice(0..0, draft.ui.attachments);
        self.write_workspace(project, &workspace);
        if let Some(parked) = self.workspaces.get_mut(project) {
            *parked = workspace;
        }
    }

    /// The parked workspace of the open project came back from the data folder.
    fn on_workspace_loaded(&mut self, event: &PortEvent) {
        let PortEvent::Command {
            id,
            result:
                Ok(crate::agent::PortOutcome::WorkspaceLoaded {
                    project,
                    json,
                    unsaved,
                }),
            ..
        } = event
        else {
            return;
        };
        if let Some(disk) = self.disk_only.get_mut(project)
            && disk.read == Some(*id)
        {
            disk.read = None;
            disk.workspace = json
                .as_deref()
                .and_then(|json| ParkedWorkspace::from_saved(json, unsaved.clone()));
            return;
        }
        if self.workspace_load != Some((*project, *id)) {
            return;
        }
        self.workspace_load = None;
        if let Some(json) = json {
            self.apply_saved(*project, json, unsaved.clone());
        }
    }

    fn finish_workspace_load(&mut self) {
        let Some((project, _)) = self.workspace_load.take() else {
            return;
        };
        let saved = self
            .port
            .as_mut()
            .and_then(|port| port.read_workspace_now(project));
        if let Some((json, unsaved)) = saved {
            self.apply_saved(project, &json, unsaved);
        }
    }

    fn apply_saved(&mut self, project: ProjectId, json: &str, unsaved: Vec<(u32, String)>) {
        let open = self.state.project.clone().filter(|open| open.id == project);
        if let Some(open) = open
            && let Some(workspace) = ParkedWorkspace::from_saved(json, unsaved)
        {
            self.apply_workspace(&open, &workspace);
        }
    }

    /// Write the open project's workspace once nothing about it changed for a moment, so a
    /// crash or a kill loses at most that moment.
    fn autosave_workspace(&mut self, ctx: &egui::Context) {
        if self.sample_mode || self.state.project.is_none() || self.workspace_load.is_some() {
            return;
        }
        let fingerprint = self.workspace_fingerprint();
        if self.workspace_saver.poll(fingerprint, Instant::now()) {
            if let Some(project) = self.state.project.clone() {
                let live = self.live_workspace(&project);
                self.write_workspace(project.id, &live);
            }
        } else if self.workspace_saver.pending() {
            ctx.request_repaint_after(crate::workspace::SAVE_QUIET);
        }
    }

    fn workspace_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.ide.workspace_fingerprint().hash(&mut hasher);
        self.automations.draft_fingerprint().hash(&mut hasher);
        self.artifacts.state_fingerprint().hash(&mut hasher);
        self.evidence.state_fingerprint().hash(&mut hasher);
        self.browser_tab().hash(&mut hasher);
        self.browser_order().hash(&mut hasher);
        let (selected, draft) = self.persons_place();
        selected.hash(&mut hasher);
        draft.ui.draft.hash(&mut hasher);
        draft.ui.attachments.hash(&mut hasher);
        self.his_unsent().hash(&mut hasher);
        for row in &self.state.sessions {
            if let Some(ui) = self.state.session_ui.get(&row.session.id) {
                row.session.id.hash(&mut hasher);
                ui.draft.hash(&mut hasher);
                ui.attachments.hash(&mut hasher);
                ui.sending.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Tell the port which sessions' live events the window can use: the open project's
    /// sessions and the Hydra heads it shows. Everything else would only fill the queue.
    fn sync_event_interest(&mut self) {
        if self.sample_mode || self.state.project.is_none() {
            return;
        }
        let mut sessions: Vec<SessionId> = self
            .state
            .sessions
            .iter()
            .map(|row| row.session.id)
            .chain(self.state.selected)
            .chain(self.state.guest.as_ref().map(|row| row.session.id))
            .chain(
                self.state
                    .heads
                    .values()
                    .flat_map(|model| model.rows().map(|head| head.row.session)),
            )
            .collect();
        sessions.sort_unstable();
        sessions.dedup();
        if self.event_interest.as_ref() == Some(&sessions) {
            return;
        }
        if let Some(port) = &mut self.port {
            port.set_event_interest(Some(sessions.clone()));
        }
        self.event_interest = Some(sessions);
    }

    /// A draft that was creating its session when the project changed: send it there.
    fn send_inflight_draft(
        &mut self,
        created: &forge_core::agent::SessionRow,
        inflight: InflightDraft,
    ) {
        let InflightDraft {
            draft, assistant, ..
        } = inflight;
        let session = created.session.id;
        let own = draft.chosen || !assistant;
        let settings = if own {
            &draft.settings
        } else {
            &created.settings
        };
        let Some(prompt) =
            forge_core::attach::prompt_for_send(&draft.ui.draft, draft.ui.attachments.len())
        else {
            return;
        };
        let start = crate::agent::state::build_start_turn_with(
            session,
            prompt,
            settings,
            &self.state.pairs,
            draft.ui.attachments.clone(),
            None,
        );
        if let Some(port) = &mut self.port {
            if own {
                port.update_session(
                    session,
                    SessionPatch {
                        title: None,
                        settings: Some(settings.clone()),
                    },
                );
            }
            if draft.allow_all != crate::composer::allow::AllowAll::Ask {
                crate::composer::allow::allow_session(
                    port.as_mut(),
                    created.session.project,
                    session,
                    draft.allow_all,
                );
            }
            port.start_turn(start);
        }
    }

    pub fn agent_state(&self) -> &AgentState {
        &self.state
    }

    pub fn agent_state_mut(&mut self) -> &mut AgentState {
        &mut self.state
    }

    pub fn layout_mode(&self) -> LayoutMode {
        self.mode
    }

    pub fn set_left_panel_visible(&mut self, visible: bool) {
        let mode = self.mode;
        if visible {
            if !self.host.is_open(mode) {
                let item = self.host.last_item(mode);
                self.host.set(mode, Some(item));
            }
        } else {
            self.host.set(mode, None);
        }
        self.save_project_layout();
    }

    pub fn side_item(&self) -> Option<RailItem> {
        self.host.open_item(self.mode)
    }

    pub fn set_side_item(&mut self, item: Option<RailItem>) {
        self.host.set(self.mode, item);
        self.sync_ide_side();
        self.save_project_layout();
    }

    pub fn set_layout_mode(&mut self, mode: LayoutMode) {
        if self.mode != mode {
            self.mode = mode;
            self.save_project_layout();
        }
    }

    pub fn show_source_control(&mut self) {
        self.ide.show_source_control();
        self.host.set(LayoutMode::Ide, Some(RailItem::Git));
    }

    #[doc(hidden)]
    pub fn open_ide_file_for_test(&mut self, path: PathBuf) -> Result<(), String> {
        self.ide.open_file_for_test(path)
    }

    #[doc(hidden)]
    pub fn ide_tab_paths_for_test(&self) -> Vec<PathBuf> {
        self.ide.tab_paths()
    }

    #[doc(hidden)]
    pub fn ide_restoring_for_test(&self) -> bool {
        self.ide.restoring()
    }

    #[doc(hidden)]
    pub fn background_busy_for_test(&self) -> Vec<&'static str> {
        let mut busy = Vec::new();
        if crate::lazy_fonts::busy() {
            busy.push("fonts loading");
        }
        if !self.sample_mode
            && self
                .port
                .as_deref()
                .is_some_and(|port| port.has_pending_events())
        {
            busy.push("port events waiting");
        }
        if self.ide_shown
            && let Some(what) = self.ide.background_busy()
        {
            busy.push(what);
        }
        if self.settings.background_busy() {
            busy.push("folder size");
        }
        busy
    }

    #[doc(hidden)]
    pub fn held_for_port_for_test(&self) -> String {
        format!(
            "approve={:?} seo_all={} evidence={:?} scans={}",
            self.pending_approve,
            self.seo.run_all_held(),
            self.evidence.ready_held(),
            self.ide.explorer.scans_sent()
        )
    }

    #[doc(hidden)]
    pub fn release_sample_popups_for_test(&mut self) {
        self.sample_index_popup = false;
    }

    #[doc(hidden)]
    pub fn toast_title_for_test(&self) -> Option<String> {
        self.toast.as_ref().map(|toast| toast.title.clone())
    }

    #[doc(hidden)]
    pub fn ide_active_text_for_test(&self) -> Option<(PathBuf, String)> {
        self.ide.active_text_for_test()
    }

    #[doc(hidden)]
    pub fn ide_conflict_paths_for_test(&self) -> Vec<PathBuf> {
        self.ide.conflict_paths_for_test()
    }

    #[doc(hidden)]
    pub fn parked_projects_for_test(&self) -> Vec<ProjectId> {
        self.workspaces.iter().map(|(id, _)| id).collect()
    }

    #[doc(hidden)]
    pub fn draft_text_for_test(&self) -> String {
        self.draft.ui.draft.clone()
    }

    #[doc(hidden)]
    pub fn set_draft_text_for_test(&mut self, text: &str) {
        self.draft.ui.draft = text.to_owned();
    }

    #[doc(hidden)]
    pub fn active_ide_cursor_for_test(&self) -> Option<(PathBuf, usize)> {
        self.ide.active_cursor_for_test()
    }

    #[doc(hidden)]
    pub fn ide_activate_tab_for_test(&mut self, path: &std::path::Path) -> bool {
        self.ide.activate_tab_for_test(path)
    }

    #[doc(hidden)]
    pub fn ide_active_probe_for_test(&self) -> Option<crate::ide::EditorProbe> {
        self.ide.active_probe_for_test()
    }

    #[doc(hidden)]
    pub fn ide_active_dirty_for_test(&self) -> bool {
        self.ide.active_dirty_for_test()
    }

    #[doc(hidden)]
    pub fn ide_active_gutter_mark_for_test(
        &self,
        line: usize,
    ) -> Option<crate::editor::GutterMark> {
        self.ide.active_gutter_mark_for_test(line)
    }

    #[doc(hidden)]
    pub fn layout_json_for_test(&self) -> String {
        serde_json::to_string(&self.layout_state()).unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn set_browser_drawers(&mut self, devtools: bool, activity: bool) {
        self.browser_drawers = [BrowserDrawers { devtools, activity }; 2];
    }

    fn browser_drawer_bits(&self) -> [bool; 4] {
        let [agentic, ide] = self.browser_drawers;
        [
            agentic.devtools,
            agentic.activity,
            ide.devtools,
            ide.activity,
        ]
    }

    fn set_browser_drawer_bits(&mut self, bits: [bool; 4]) {
        let drawers = |devtools, activity| BrowserDrawers { devtools, activity };
        self.browser_drawers = [drawers(bits[0], bits[1]), drawers(bits[2], bits[3])];
    }

    fn layout_state(&self) -> ProjectLayoutState {
        let (explorer_width, right_width, bottom_height) = self.ide.sizes();
        ProjectLayoutState {
            mode: self.mode,
            explorer_width,
            right_width,
            bottom_height,
            left_visible: self.host.is_open(self.mode),
            bottom_visible: self.bottom_visible,
            right_visible: self.right_visible,
            side_agentic: Some(side_slug(self.host.open_item(LayoutMode::Agentic))),
            side_ide: Some(side_slug(self.host.open_item(LayoutMode::Ide))),
            browser_drawers: self.browser_drawer_bits(),
        }
    }

    fn apply_project_layout_json(&mut self, json: Option<&str>) {
        let layout = json
            .and_then(|json| serde_json::from_str::<ProjectLayoutState>(json).ok())
            .unwrap_or_default();
        self.mode = layout.mode;
        let agentic = side_from_layout(
            layout.side_agentic.as_deref(),
            layout.left_visible,
            RailItem::Sessions,
            &[RailItem::Sessions],
        );
        let ide = side_from_layout(
            layout.side_ide.as_deref(),
            layout.left_visible,
            RailItem::Files,
            &[RailItem::Sessions, RailItem::Files, RailItem::Git],
        );
        self.host.set(LayoutMode::Agentic, agentic);
        self.host.set(LayoutMode::Ide, ide);
        match ide {
            Some(RailItem::Files) => self.ide.set_side(crate::ide::Side::Files),
            Some(RailItem::Git) => self.ide.set_side(crate::ide::Side::Git),
            _ => {}
        }
        self.bottom_visible = layout.bottom_visible;
        self.right_visible = layout.right_visible;
        self.set_browser_drawer_bits(layout.browser_drawers);
        self.ide.apply_sizes(
            layout.explorer_width,
            layout.right_width,
            layout.bottom_height,
        );
    }

    fn save_project_layout(&mut self) {
        if self.sample_mode {
            return;
        }
        let Some(root) = self.layout_project_root.clone().or_else(|| {
            self.state
                .project
                .as_ref()
                .map(|project| project.root.clone())
        }) else {
            return;
        };
        if let Ok(json) = serde_json::to_string(&self.layout_state())
            && let Some(port) = &mut self.port
        {
            port.save_project_layout(root, json);
        }
    }

    fn sync_project_layout(&mut self) {
        if self.sample_mode {
            return;
        }
        let root = self
            .state
            .project
            .as_ref()
            .map(|project| project.root.clone());
        if root == self.layout_project_root {
            return;
        }
        self.layout_project_root = root.clone();
        self.settings.back = None;
        self.layout_requested_mode = self.mode;
        if let (Some(root), Some(port)) = (root, &mut self.port) {
            port.load_project_layout(root);
        }
    }

    pub fn take_open_folder_click(&mut self) -> bool {
        std::mem::take(&mut self.open_folder_clicked)
    }

    pub fn take_attach_click(&mut self) -> bool {
        std::mem::take(&mut self.attach_clicked)
    }

    pub fn take_index_dest_click(&mut self) -> bool {
        std::mem::take(&mut self.index_dest_clicked)
    }

    pub fn index_picker_start(&self) -> Option<PathBuf> {
        self.state
            .index
            .install_dialog
            .as_ref()
            .and_then(|dialog| dialog.dest.clone())
            .or_else(|| {
                self.state
                    .project
                    .as_ref()
                    .and_then(|project| project_drive_tools(&project.root))
            })
    }

    pub fn seo_report_failed(&mut self, error: &str) {
        self.toast = Some(Toast {
            tone: ToastTone::Refused,
            title: "Report not saved".to_owned(),
            sub: error.to_owned(),
            undo: None,
        });
    }

    pub fn brain_export_failed(&mut self, error: &str) {
        self.toast = Some(Toast {
            tone: ToastTone::Refused,
            title: "Lessons not exported".to_owned(),
            sub: error.to_owned(),
            undo: None,
        });
    }

    pub fn set_index_dest(&mut self, dest: PathBuf) {
        if let Some(dialog) = &mut self.state.index.install_dialog {
            dialog.dest = Some(dest.clone());
            dialog.plan = None;
            dialog.error = None;
            dialog.c_confirmed = false;
        }
        if let Some(port) = &mut self.port {
            port.index_call(forge_core::index::IndexCall::InstallPlan { dest });
        }
    }

    fn apply_index_action(&mut self, action: IndexAction) {
        match action {
            IndexAction::OpenSettings => {
                self.open_settings(crate::settings::Page::CodeIndex);
            }
            IndexAction::OpenInstall => {
                let suggested = self
                    .state
                    .project
                    .as_ref()
                    .and_then(|project| project_drive_tools(&project.root));
                let dialog = InstallDialog {
                    dest: suggested,
                    ..InstallDialog::default()
                };
                let dest = dialog.dest.clone();
                self.state.index.install_dialog = Some(dialog);
                if let (Some(dest), Some(port)) = (dest, self.port.as_mut()) {
                    port.index_call(forge_core::index::IndexCall::InstallPlan { dest });
                }
            }
            IndexAction::SyncNow | IndexAction::Reindex => {
                if let (Some(project), Some(port)) = (
                    self.state.project.as_ref().map(|project| project.id),
                    self.port.as_mut(),
                ) {
                    port.index_call(forge_core::index::IndexCall::Refresh {
                        project,
                        full: action == IndexAction::Reindex,
                    });
                }
            }
            IndexAction::SetAuto(auto) => {
                if let Some(port) = &mut self.port {
                    port.index_call(forge_core::index::IndexCall::SetAuto { auto });
                }
            }
        }
    }

    fn right_panel_off(&self, ctx: &egui::Context) -> Option<&'static str> {
        let fits = self.sample_mode
            || self.mode == LayoutMode::Ide
            || ctx.input(|input| input.viewport_rect().width()) >= RIGHT_PANEL_BREAKPOINT;
        (!fits).then_some(copy::PANEL_NEEDS_WIDTH)
    }

    fn right_visible_for_width(&self, ctx: &egui::Context) -> bool {
        self.right_visible && self.right_panel_off(ctx).is_none()
    }

    pub fn show(&mut self, ui: &mut Ui) -> ShellOutput {
        let output = self.show_layers(ui);
        self.theme.control_rings(ui.ctx());
        crate::kit::linear_gradients(ui.ctx());
        output
    }

    fn show_layers(&mut self, ui: &mut Ui) -> ShellOutput {
        popups::restore_dialog_focus(ui.ctx());
        if self.sample_mode {
            self.native_covered = self
                .browser_native_page()
                .is_some_and(|page| crate::browser::overlay_covers(ui.ctx(), page.rect));
        }
        let composer_shown = self.mode == LayoutMode::Ide
            && self.right_visible_for_width(ui.ctx())
            && self.ide.right_tab == crate::ide::right::RightTab::Agent
            && self.state.selected.is_some();
        if let Some(pane) = &mut self.browser {
            pane.native_page = None;
            pane.ask_agent = composer_shown;
        }
        self.sync_assistant(ui.ctx());
        self.drain_port(ui.ctx());
        self.sync_assistant(ui.ctx());
        self.pump_seen(ui.ctx());
        self.keep_assistant_near();
        self.pump_screens_kept();
        self.pump_notifications(ui.ctx());
        self.pump_assist(ui.ctx());
        self.apply_project_switch();
        self.pump_appearance(ui.ctx());
        crate::drag_cancel::intercept_escape(ui.ctx());
        if ui.input_mut(|input| input.consume_shortcut(&crate::palette::SHORTCUT)) {
            if self.palette.is_open() {
                self.palette.close();
            } else {
                self.open_palette();
            }
        }
        if ui.input_mut(|input| input.consume_shortcut(&GOTO_LINE_SHORTCUT)) {
            if !self.palette.is_open() {
                self.open_palette();
            }
            self.palette.set_query(":");
        }
        let terminal_focused = crate::ide::terminal_view::terminal_has_focus(ui.ctx());
        if ui.input_mut(|input| input.consume_shortcut(&RIGHT_PANEL_SHORTCUT))
            && self.side_available()
            && self.right_panel_off(ui.ctx()).is_none()
        {
            self.right_visible = !self.right_visible;
            self.save_project_layout();
        }
        if !terminal_focused
            && ui.input_mut(|input| input.consume_shortcut(&SIDE_PANEL_SHORTCUT))
            && self.side_available()
        {
            self.host.toggle_panel(self.mode);
            self.save_project_layout();
        }
        if ui.input_mut(|input| input.consume_shortcut(&SETTINGS_SHORTCUT)) {
            if self.route == Route::Settings {
                self.close_screen();
            } else {
                self.open_settings(self.settings.page);
            }
        }
        let text_focus_last_frame = ui
            .ctx()
            .data(|data| data.get_temp::<bool>(egui::Id::unique(TEXT_FOCUS_KEY)))
            .unwrap_or(false);
        if self.route != Route::Main
            && !self.palette.is_open()
            && !egui::Popup::is_any_open(ui.ctx())
            && !ui.ctx().egui_wants_keyboard_input()
            && !text_focus_last_frame
            && !settings::kit::escape_held(ui.ctx())
            && !self.planner.board.dragging()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            && !self.close_assistant_page()
        {
            self.close_screen();
        }
        self.state.refresh_link_row();
        self.apply_reveal();
        self.apply_view_calls();
        for change in std::mem::take(&mut self.state.pending_file_changes) {
            self.ide.apply_file_change(&change);
        }
        self.drain_browser_port(ui.ctx());
        self.sync_project_layout();
        self.pump_assistant(ui.ctx());
        self.pump_talk(ui.ctx(), ui.input(|input| input.time));
        self.report_talk();
        self.issue_followups();
        if self.mode == LayoutMode::Ide && self.ide.restoring() {
            self.ide.pump_restore();
            ui.ctx().request_repaint();
        }
        self.autosave_workspace(ui.ctx());

        let project_name = self.state.project.as_ref().map(|p| p.name.as_str());
        let branch = self.state.branch.as_deref();
        let agents_running = self.state.running_count();
        let layout_before = self.layout_marker();
        let open_id = self.state.project.as_ref().map(|project| project.id);
        let mut recent_projects: Vec<crate::project_menu::RecentProject> = self
            .state
            .recent_projects
            .iter()
            .map(|project| crate::project_menu::RecentProject {
                name: project.name.clone(),
                root: project.root.clone(),
                active: Some(project.id) == open_id,
                badge: self.state.activity.badge(project.id),
            })
            .collect();
        // The open project is always listed, even before the list reply arrives.
        if let Some(project) = &self.state.project
            && !recent_projects.iter().any(|row| row.active)
        {
            recent_projects.insert(
                0,
                crate::project_menu::RecentProject {
                    name: project.name.clone(),
                    root: project.root.clone(),
                    active: true,
                    badge: self.state.activity.badge(project.id),
                },
            );
        }
        self.right_off = self.right_panel_off(ui.ctx());
        let right_panel_off = if self.side_available() {
            self.right_off
        } else {
            Some(copy::RIGHT_PANEL_NONE)
        };
        self.ide_shown = false;
        let input_app = self.app;
        let mut input = TitleBarInput {
            app: &mut self.app,
            project_name,
            recent_projects: &recent_projects,
            branch,
            agents_running,
            mode: &mut self.mode,
            dev_state: self.ide.dev_button_state(),
            browser_open: self.browser.is_some(),
        };
        let artifacts_live = self.artifacts.live(forge_core::now_ms());
        let artifacts_title = self.artifacts.canvas().map(|row| row.title.clone());
        let nav = TitleNav {
            right_panel: crate::title_bar::RightPanelNav {
                open: self.right_visible,
                off: right_panel_off,
            },
            planner_open: self.route == Route::Planner,
            artifacts: (self.route == Route::Artifacts)
                .then_some(artifacts_title.as_deref())
                .flatten()
                .map(|title| crate::title_bar::ArtifactsNav {
                    title,
                    live: artifacts_live,
                    playing: self.artifacts.playing,
                }),
            seo: (input_app == AppKind::Seo).then_some(crate::title_bar::SeoNav {
                sites: &self.seo.sites,
                open: self.seo.open,
            }),
        };
        let mut title = title_bar_nav(ui, &self.theme, &mut input, nav);
        let banner = self.show_pc_banner(ui);
        self.palette.set_drop(banner);
        title.dev_button.max.y += banner;
        if let Some(id) = title.seo_pick {
            self.seo.select(id);
        }
        if title.seo_deep_clicked {
            self.seo.ask_deep();
        }
        if title.seo_run_clicked {
            self.seo.request_run_all();
        }
        if self.app != input_app && self.route != Route::Main {
            self.route = Route::Main;
        }
        if title.logo_clicked {
            let now = ui.input(|input| input.time);
            if self.assistant.state.presses.press(now) {
                self.toggle_screen(Route::Assistant);
            }
        } else if title.tab_clicked && self.route == Route::Assistant {
            self.route = Route::Main;
        }
        if title.new_task_clicked {
            self.planner.new_task.open = true;
        }
        if title.artifact_play_clicked {
            self.artifacts.toggle_play();
        }
        if title.artifact_export_clicked {
            self.artifacts.tab = crate::artifacts::Tab::Export;
        }
        if title.browser_clicked {
            self.toggle_browser();
        }
        if title.right_panel_clicked {
            self.right_visible = !self.right_visible;
        }
        if title.branch_clicked {
            self.open_source_control();
        }
        self.palette.set_title_search(title.search);
        if title.search_clicked && !self.palette.is_open() {
            self.open_palette();
        }
        if self.palette.is_open() {
            let source = self.symbol_source();
            if let Some(port) = self.port.as_deref_mut()
                && let Some(wait) = self.palette.sync_symbols(source, port)
            {
                ui.ctx().request_repaint_after(wait);
            }
        }
        if let Some(run) = self.palette.show(ui, &self.theme) {
            self.apply_palette_run(run);
        }
        if title.dev_clicked
            && self.mode == LayoutMode::Ide
            && !self.sample_mode
            && let Some(port) = &mut self.port
        {
            self.ide.toggle_dev_server(port.as_mut());
        }
        if layout_before != self.layout_marker() {
            self.save_project_layout();
        }
        if crate::project_menu::take_open_folder_click(ui.ctx()) {
            self.open_folder_clicked = true;
        }
        if let Some(root) = crate::project_menu::take_project_pick(ui.ctx()) {
            self.open_project(root);
        }
        if crate::project_menu::take_link_seo_click(ui.ctx()) {
            self.open_seo();
            let project = self.state.project.as_ref().map(|project| project.id);
            self.seo.open_link(None, project);
        }

        let c = self.theme.colors;
        let status_out = Panel::bottom("forge_status_bar")
            .exact_size(self.theme.sizes.status_bar)
            .show_separator_line(false)
            .frame(Frame::new().fill(c.bg).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                let remote = (!self.sample_mode || self.mode == LayoutMode::Ide)
                    .then(|| self.settings.remote.badge())
                    .flatten();
                show_status_bar(
                    ui,
                    &self.theme,
                    Some(&self.state),
                    self.sample_mode,
                    remote.as_deref(),
                    self.sample_index_popup,
                    (self.mode == LayoutMode::Ide).then_some(self.bottom_visible),
                )
            });
        let status = status_out.response.rect;
        if let Some(action) = status_out.inner.index {
            self.apply_index_action(action);
        }
        if status_out.inner.terminal_clicked {
            self.bottom_visible = !self.bottom_visible;
            self.save_project_layout();
        }

        let body = CentralPanel::no_frame()
            .frame(Frame::new().fill(c.bg))
            .show(ui, |ui| self.show_body(ui))
            .inner;
        self.apply_heads_actions(body.heads);
        self.fade_assistant(ui.ctx());
        self.report_view(ui.ctx());
        let sessions_output = body.sessions;
        let left = body.left;
        let toast_start = body.start;
        let center = body.center;
        let right = body.right;

        self.dialogs(ui);
        self.pump_stop(ui.ctx());
        self.show_toast(ui, toast_start, left);
        self.show_crash_notice(ui, center.top());
        self.apply_goto();
        if let Some(run) = self.palette.show_confirm(ui, &self.theme) {
            self.apply_palette_run(run);
        }
        self.palette.show_notice(ui, &self.theme);
        self.apply_sessions_output(sessions_output);
        if self.mode == LayoutMode::Ide
            && !self.sample_mode
            && let Some(action) = self
                .ide
                .show_dev_prompt(ui.ctx(), &self.theme, title.dev_button)
            && let Ok(command) = action
            && let Some(port) = &mut self.port
        {
            self.ide.start_dev_command(command, port.as_mut());
        }

        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        crate::chrome::handle_resize(ui, ui.ctx().input(|i| i.viewport_rect()), maximized);
        if self.route != Route::Settings && !self.settings.search.is_empty() {
            self.settings.search.clear();
        }
        let text_focus = ui.ctx().egui_wants_keyboard_input();
        ui.ctx()
            .data_mut(|data| data.insert_temp(egui::Id::unique(TEXT_FOCUS_KEY), text_focus));

        ShellOutput {
            title_bar: title,
            app: self.app,
            left,
            center,
            right,
            status_bar: status,
        }
    }

    fn drain_browser_port(&mut self, ctx: &egui::Context) {
        if self.sample_mode {
            return;
        }
        let mut events = Vec::new();
        if let Some(port) = &mut self.browser_port {
            events = port.drain_events(Duration::from_millis(2));
        }
        if events.is_empty() {
            return;
        }
        let shown = self.browser.is_some();
        if let Some(pane) = self.browser.as_mut().or(self.browser_hidden.as_mut())
            && pane.apply_events(events)
            && shown
        {
            // One repaint for the whole drained batch; no frames means no repaint at all.
            ctx.request_repaint();
        }
    }

    fn toggle_browser(&mut self) {
        if self.browser.is_some() {
            self.hide_browser();
        } else if self.sample_mode {
            self.browser = Some(BrowserPane::sample());
        } else {
            let mut pane = self.browser_hidden.take().unwrap_or_default();
            pane.refresh_view();
            pane.project_open = self.state.project.is_some();
            self.browser = Some(pane);
            if let (Some(pane), Some(port), Some(project)) = (
                self.browser.as_mut(),
                self.browser_port.as_mut(),
                self.state.project.as_ref().map(|project| project.id),
            ) && pane.take_view_needed()
            {
                port.view(project);
            }
        }
    }

    fn open_source_control(&mut self) {
        self.show_ide_for_person();
        self.show_source_control();
    }

    fn palette_projects(&self) -> Vec<forge_core::Project> {
        let mut projects = self.state.recent_projects.clone();
        if let Some(open) = &self.state.project
            && !projects.iter().any(|project| project.id == open.id)
        {
            projects.insert(0, open.clone());
        }
        projects
    }

    fn symbol_source(&self) -> SymbolSource {
        use forge_core::index::{IndexKind, IndexPhase};
        let Some(project) = &self.state.project else {
            return SymbolSource::NoProject;
        };
        match self.state.index.backend_of(Some(project.id)) {
            IndexKind::None => SymbolSource::Off("no code index is picked for this project"),
            IndexKind::CodeGraph => SymbolSource::Off("needs the 3D index; CodeGraph is picked"),
            IndexKind::Index3d => match self.state.index.phase(Some(project.id)) {
                IndexPhase::Queued | IndexPhase::Building { .. } => SymbolSource::Building,
                _ => SymbolSource::Ready {
                    project: project.id,
                    root: project.root.clone(),
                },
            },
        }
    }

    fn can_run_dev(&self) -> bool {
        self.mode == LayoutMode::Ide
            && !self.sample_mode
            && self.port.is_some()
            && self.state.project.is_some()
    }

    fn open_palette(&mut self) {
        self.open_palette_with(None);
    }

    #[doc(hidden)]
    pub fn open_palette_for_test(&mut self, specs: &[&'static forge_core::surface::ActionSpec]) {
        self.open_palette_with(Some(specs));
    }

    fn open_palette_with(&mut self, specs: Option<&[&'static forge_core::surface::ActionSpec]>) {
        let projects = self.palette_projects();
        let plugin_commands = self.palette.plugin_commands().to_vec();
        let facts = Facts {
            project: self.state.project.as_ref().map(|project| project.id),
            selected: self.state.selected,
            sessions: &self.state.sessions,
            engines: &self.state.engines,
            pairs: &self.state.pairs,
            projects: &projects,
            file_root: self.ide.explorer.root(),
            files: self.ide.explorer.known_files(),
            plugin_commands: &plugin_commands,
            window: WindowFacts {
                ide: self.mode == LayoutMode::Ide,
                browser_open: self.browser.is_some(),
                right_off: self.right_off,
                can_run_dev: self.can_run_dev(),
                editor_open: self.ide.has_editor(),
            },
        };
        self.palette.open_with(&facts, specs);
    }

    pub fn open_sample_palette(&mut self, query: &str) {
        if self.sample_mode {
            self.open_palette();
            self.palette.set_query(query);
        }
    }

    fn apply_palette_run(&mut self, run: PaletteRun) {
        match run {
            PaletteRun::Act {
                id,
                input,
                person,
                label,
            } => match &mut self.port {
                Some(port) => {
                    let command = port.act(id, input, person);
                    self.palette.track(command, label);
                }
                None => self
                    .palette
                    .notify(format!("{label} failed: not connected"), true),
            },
            PaletteRun::Plugin {
                plugin,
                command,
                project,
                label,
            } => match &mut self.port {
                Some(port) => {
                    let id = port.plugins(forge_core::ipc_plugins::PluginCall::Command {
                        plugin,
                        command,
                        project,
                    });
                    self.palette.track(id, label);
                }
                None => self
                    .palette
                    .notify(format!("{label} failed: not connected"), true),
            },
            PaletteRun::Window(command) => self.apply_window_command(command),
            PaletteRun::Session(session) => {
                self.state.selected = Some(session);
                self.show_code_app();
            }
            PaletteRun::Project(root) => self.open_project(root),
            PaletteRun::GoTo { line, column } => {
                if self.ide.go_to_line(line, column) {
                    self.show_code_app();
                    self.show_ide_for_person();
                } else {
                    self.palette.notify(
                        "Go to line: open a file in the editor first".to_owned(),
                        true,
                    );
                }
            }
            PaletteRun::File(path) => {
                self.show_code_app();
                self.show_ide_for_person();
                self.state.pending_reveal =
                    Some(crate::agent::state::RevealRequest { path, line: None });
            }
            PaletteRun::Symbol { path, line } => {
                self.show_code_app();
                self.show_ide_for_person();
                self.state.pending_reveal = Some(crate::agent::state::RevealRequest {
                    path,
                    line: Some(line),
                });
            }
            PaletteRun::Ask { session, text } => {
                self.show_code_app();
                let settings = self.state.settings_of(session);
                let start = crate::agent::state::build_start_turn_with(
                    session,
                    text,
                    &settings,
                    &self.state.pairs,
                    Vec::new(),
                    None,
                );
                match &mut self.port {
                    Some(port) => {
                        let command = port.start_turn(start);
                        self.palette.track(command, "Ask the agent".to_owned());
                        self.state.ui_for(session).list.set_stick_to_bottom(true);
                    }
                    None => self
                        .palette
                        .notify("Ask the agent failed: not connected".to_owned(), true),
                }
            }
        }
    }

    fn apply_window_command(&mut self, command: WindowCommand) {
        match command {
            WindowCommand::ToggleLeft => {
                self.host.toggle_panel(self.mode);
            }
            WindowCommand::ToggleBottom => self.bottom_visible = !self.bottom_visible,
            WindowCommand::ToggleRight => self.right_visible = !self.right_visible,
            WindowCommand::SwitchAgentic => self.set_layout_mode(LayoutMode::Agentic),
            WindowCommand::SwitchIde => self.set_layout_mode(LayoutMode::Ide),
            WindowCommand::ToggleBrowser => self.toggle_browser(),
            WindowCommand::OpenFolder => self.open_folder_clicked = true,
            WindowCommand::OpenSourceControl => self.open_source_control(),
            WindowCommand::OpenPlanner => self.open_planner(),
            WindowCommand::OpenSettings => self.open_settings(self.settings.page),
            WindowCommand::RunDev => {
                if self.can_run_dev()
                    && let Some(port) = &mut self.port
                {
                    self.ide.toggle_dev_server(port.as_mut());
                }
            }
        }
        self.save_project_layout();
    }

    fn after_act(&mut self, action: &str, data: &serde_json::Value) {
        if action.starts_with("session.") {
            self.state.sessions_stale = true;
        }
        if action == "session.create"
            && let Some(id) = data.get("session").and_then(serde_json::Value::as_i64)
        {
            self.state.selected = Some(SessionId(id));
            self.route = Route::Main;
        }
    }

    fn hide_browser(&mut self) {
        if let (Some(pane), Some(port)) = (self.browser.as_mut(), self.browser_port.as_mut())
            && let Some(tab) = pane.subscribed_tab.take()
        {
            port.unsubscribe(tab);
        }
        if let Some(pane) = self.browser.take() {
            self.browser_hidden = Some(pane);
        }
    }

    fn apply_browser_output(&mut self, output: BrowserOutput) {
        for action in output.actions {
            match action {
                BrowserAction::Control { tab, cmd } => {
                    if let Some(port) = &mut self.browser_port {
                        port.control(tab, cmd);
                    }
                }
                BrowserAction::Steer { session, text } => {
                    if let Some(port) = &mut self.browser_port {
                        port.steer(session, text);
                    }
                }
                BrowserAction::OpenUserTab { url } => {
                    match (
                        self.browser_port.as_mut(),
                        self.state.project.as_ref().map(|project| project.id),
                    ) {
                        (Some(port), Some(project)) => {
                            port.open_user_tab(project, url);
                        }
                        (port, project) => {
                            let why = if project.is_none() {
                                "Couldn't open a tab: open a project first."
                            } else if port.is_none() {
                                "Couldn't open a tab: not connected to the Forge daemon."
                            } else {
                                "Couldn't open a tab."
                            };
                            tracing::warn!(why, "browser + did nothing");
                            if let Some(pane) = &mut self.browser {
                                pane.blocked_notice = Some(why.to_owned());
                                pane.opening_tab = false;
                            }
                        }
                    }
                }
                BrowserAction::CloseTab { tab } => {
                    if let Some(port) = &mut self.browser_port {
                        port.close_tab(tab);
                    }
                }
                BrowserAction::MoveTab { tab, to } => {
                    if let Some(port) = &mut self.browser_port {
                        port.move_tab(tab, to);
                    }
                }
                BrowserAction::Navigate { tab, url } => {
                    if let Some(port) = &mut self.browser_port {
                        port.navigate(tab, url);
                    }
                }
                BrowserAction::SetDevice { tab, preset } => {
                    if let Some(port) = &mut self.browser_port {
                        port.set_device(tab, preset);
                    }
                }
                BrowserAction::Subscribe { tab, hint } => {
                    if let Some(port) = &mut self.browser_port {
                        port.subscribe(tab, hint);
                    }
                }
                BrowserAction::Unsubscribe { tab } => {
                    if let Some(port) = &mut self.browser_port {
                        port.unsubscribe(tab);
                    }
                }
                BrowserAction::AskAgent => {
                    if let Some(session) = self.state.selected {
                        let draft = &mut self.state.session_ui.entry(session).or_default().draft;
                        if draft.trim().is_empty() {
                            *draft = crate::browser::empty::ASK_AGENT_STARTER.to_owned();
                        }
                        self.state.focus_composer = true;
                    }
                }
                BrowserAction::Still { tab } => {
                    if let Some(port) = &mut self.browser_port {
                        port.still(tab);
                    }
                }
                BrowserAction::History { tab, step } => {
                    if let Some(port) = &mut self.browser_port {
                        port.history(tab, step);
                    }
                }
            }
        }
    }

    fn show_code_app(&mut self) {
        self.app = AppKind::Code;
        self.route = Route::Main;
    }

    /// A person asked for something only the IDE layout shows (a file, source control).
    /// Agent events never come through here, so they never change the layout.
    fn show_ide_for_person(&mut self) {
        if self.app == AppKind::Code {
            self.hide_browser();
            self.set_layout_mode(LayoutMode::Ide);
            if !self.host.is_open(LayoutMode::Ide) {
                self.host.set(LayoutMode::Ide, Some(RailItem::Files));
                self.ide.set_side(crate::ide::Side::Files);
            }
        }
    }

    fn apply_reveal(&mut self) {
        let root = self.state.project.as_ref().map(|open| open.root.clone());
        if self.mode == LayoutMode::Ide
            && !self.sample_mode
            && !self.ide.is_bound_to(root.as_deref())
        {
            return;
        }
        if let Some(reveal) = self.state.pending_reveal.take()
            && self.app == AppKind::Code
        {
            self.ide.reveal(&reveal.path, reveal.line);
        }
    }

    fn drain_port(&mut self, ctx: &egui::Context) {
        if self.sample_mode {
            return;
        }
        let mut events = Vec::new();
        if let Some(port) = &mut self.port {
            events = port.drain_events(Duration::from_millis(2));
        }
        for event in events {
            let opened = match &event {
                PortEvent::Command {
                    result: Ok(crate::agent::PortOutcome::ProjectOpened { project, .. }),
                    ..
                } if self.state.project.as_ref().map(|open| open.id) != Some(project.id) => {
                    Some(project.clone())
                }
                _ => None,
            };
            if opened.is_some() {
                self.leave_workspace();
            }
            self.on_workspace_loaded(&event);
            self.on_workspace_cleanup(&event);
            self.on_notify_prefs(&event);
            self.on_automation_event(ctx, &event);
            self.usage.on_event(&event);
            self.on_assist_event(&event);
            self.on_stop_event(&event);
            if let PortEvent::Daemon(daemon) = &event
                && daemon.kind == forge_core::surface::settings::SETTINGS_CHANGED
            {
                self.notify_stale = true;
            }
            if let PortEvent::Command {
                id,
                result: Ok(crate::agent::PortOutcome::SessionCreated { session }),
                ..
            } = &event
                && let Some(draft) = self.inflight_drafts.remove(id)
            {
                self.send_inflight_draft(session, draft);
            }
            if let PortEvent::Command {
                result: Ok(crate::agent::PortOutcome::ProjectLayoutLoaded { root, json }),
                ..
            } = &event
                && Some(root) == self.layout_project_root.as_ref()
                && self.mode == self.layout_requested_mode
            {
                self.apply_project_layout_json(json.as_deref());
            }
            let mut draft_session = None;
            if let PortEvent::Command { id, result, .. } = &event
                && self.draft.creating == Some(*id)
            {
                self.draft.creating = None;
                match result {
                    Ok(crate::agent::PortOutcome::SessionCreated { session }) => {
                        draft_session = Some(session.session.id);
                    }
                    Err(message) => self.draft.ui.last_error = Some(message.clone()),
                    Ok(_) => {}
                }
            }
            if let Some(acted) = self.palette.on_event(&event) {
                self.after_act(&acted.action, &acted.data);
            }
            self.settings.on_port_event(&event);
            self.crash_notice.on_port_event(&event);
            self.pc.on_port_event(&event);
            self.planner.on_port_event(&event);
            self.artifacts.on_port_event(&event);
            self.evidence.on_port_event(&event);
            self.brain.on_port_event(&event);
            self.seo.on_port_event(&event);
            self.automations.on_port_event(&event);
            let selected = self.state.selected;
            self.on_refused_send(&event);
            self.state.apply(&event);
            self.on_assistant_event(ctx, &event, selected);
            if matches!(
                &event,
                PortEvent::Command {
                    result: Ok(crate::agent::PortOutcome::SessionCreated { .. }
                        | crate::agent::PortOutcome::SessionsListed { .. }),
                    ..
                }
            ) {
                self.sync_event_interest();
            }
            if let Some(project) = &opened {
                self.enter_workspace(project);
            }
            if let PortEvent::Command {
                id,
                result: Err(message),
                ..
            } = &event
                && let Some(inflight) = self.inflight_drafts.remove(id)
            {
                self.return_inflight_draft(inflight, message);
            }
            if let PortEvent::Command { id, result, .. } = &event
                && self.draft.carry == Some(*id)
            {
                self.draft.carry = None;
                if let Ok(crate::agent::PortOutcome::SessionCreated { session }) = result {
                    self.carry_draft_to(session.session.id);
                }
            }
            if let Some(session) = draft_session {
                self.send_draft_to(session);
            }
            if let Some(port) = &mut self.port {
                self.ide.apply_port_event(&event, port.as_mut());
            }
        }
    }

    fn modal_open(&self) -> bool {
        self.close.is_some()
            || self.removal.is_some()
            || self.state.rewind_dialog.is_some()
            || self.state.goal_dialog.is_some()
            || self.state.delete_dialog.is_some()
            || self.state.merge_dialog.is_some()
            || self.state.index.install_dialog.is_some()
            || self.palette.is_open()
            || self.planner.new_task.open
            || (self.route == Route::Brain && self.brain.modal_open())
    }

    /// An agent asked for another project through `project.switch`: open it the way a click
    /// in the project menu does, unless the window is not connected or a dialog is up.
    fn apply_project_switch(&mut self) {
        let Some(project) = self.state.pending_switch.take() else {
            return;
        };
        let connected = matches!(
            self.state.connection,
            crate::agent::port::PortConnection::Connected { .. }
        );
        if !connected
            || self.modal_open()
            || self
                .state
                .project
                .as_ref()
                .is_some_and(|open| open.id == project)
        {
            return;
        }
        let root = self
            .state
            .recent_projects
            .iter()
            .find(|known| known.id == project)
            .map(|known| known.root.clone());
        if let Some(root) = root {
            self.open_project(root);
        }
    }

    /// The person is looking at the open project: what ended there is seen. Written to the
    /// port when it changed, which is rare.
    fn pump_seen(&mut self, ctx: &egui::Context) {
        if self.sample_mode {
            return;
        }
        if let Some(project) = self.state.project.as_ref().map(|project| project.id)
            && ctx.input(|input| input.focused)
        {
            self.state.activity.mark_seen(project);
        }
        if let Some(json) = self.state.activity.take_seen_json()
            && let Some(port) = &mut self.port
        {
            port.save_project_seen(json);
        }
    }

    /// Turn the daemon's activity rows into notices: a toast with "Open project", and the
    /// taskbar asked for attention when the window is in the background.
    fn pump_notifications(&mut self, ctx: &egui::Context) {
        if self.sample_mode {
            return;
        }
        let focus = FocusCtx {
            open: self.state.project.as_ref().map(|project| project.id),
            window_focused: ctx.input(|input| input.raw.focused),
        };
        let now = Instant::now();
        if let Some(rows) = self.state.activity.take_snapshot() {
            self.note_others(&rows);
            self.notifier.baseline(&rows);
        }
        for (row, name) in self.state.activity.take_fresh() {
            self.note_others(std::slice::from_ref(&row));
            self.notifier
                .on_activity(&row, &name, focus, self.notify_prefs, now);
        }
        let mut notices = self.notifier.tick(focus, self.notify_prefs, now);
        notices.retain(|notice| !self.told_aloud(notice));
        for notice in &notices {
            self.assistant.talk.others_ran.remove(&notice.project);
        }
        if !notices.is_empty() {
            self.show_notices(ctx, &notices, focus.window_focused);
        }
        if let Some(wait) = self.notifier.next_due(now) {
            ctx.request_repaint_after(wait);
        }
    }

    fn show_notices(&mut self, ctx: &egui::Context, notices: &[Notice], window_focused: bool) {
        let Some(first) = notices.first() else {
            return;
        };
        let more = notices.len() - 1;
        let (title, sub) = if more == 0 {
            (first.title(), first.sub())
        } else {
            (
                first.title(),
                format!("{} And {more} more project(s) need a look.", first.sub()),
            )
        };
        self.toast = Some(Toast {
            tone: ToastTone::Notice,
            title,
            sub,
            undo: None,
        });
        let root = self
            .state
            .recent_projects
            .iter()
            .find(|known| known.id == first.project)
            .map(|known| known.root.clone())
            .or_else(|| {
                self.parked_meta
                    .get(&first.project)
                    .map(|(_, root)| root.clone())
            })
            .filter(|_| self.state.project.as_ref().map(|open| open.id) != Some(first.project));
        self.notice_toast = Some(NoticeToast {
            project: first.project,
            root,
            kind: first.kind,
            workflow: first.workflow.clone(),
        });
        if !window_focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
    }

    fn on_automation_event(&mut self, ctx: &egui::Context, event: &PortEvent) {
        let PortEvent::Daemon(event) = event else {
            return;
        };
        let watching = self.app == AppKind::Automations
            && self.route == Route::Main
            && ctx.input(|input| input.raw.focused);
        if watching {
            return;
        }
        if event.kind == WORKFLOW_RUN_FINISHED
            && let Some(run) = RunFinishedEvent::from_payload(&event.payload)
        {
            let name = self.project_name(run.project);
            self.notifier.on_run_ended(run, name, self.notify_prefs);
        } else if event.kind == WORKFLOW_GATE_WAITING
            && let Some(gate) = GateWaitingEvent::from_payload(&event.payload)
        {
            let name = self.project_name(gate.project);
            self.notifier.on_run_waiting(gate, name, self.notify_prefs);
        }
    }

    /// The notification switches came back from a settings read.
    fn on_notify_prefs(&mut self, event: &PortEvent) {
        let PortEvent::Command { id, result, .. } = event else {
            return;
        };
        if self.notify_read != Some(*id) {
            return;
        }
        self.notify_read = None;
        let Ok(crate::agent::PortOutcome::Read { outcome, .. }) = result else {
            return;
        };
        let Ok(view) =
            crate::agent::port::decode_view::<forge_core::ipc_settings::SettingsView>(outcome)
        else {
            return;
        };
        for row in view.rows {
            match row.key.as_str() {
                forge_core::settings::NOTIFY_FINISHED => {
                    self.notify_prefs.finished = row.value.as_bool().unwrap_or(true);
                }
                forge_core::settings::NOTIFY_NEEDS_YOU => {
                    self.notify_prefs.needs_you = row.value.as_bool().unwrap_or(true);
                }
                key => self.assistant_pref(key, &row.value),
            }
        }
    }

    fn issue_followups(&mut self) {
        if self.sample_mode {
            return;
        }
        if let (Some(pane), Some(port), Some(project)) = (
            self.browser.as_mut(),
            self.browser_port.as_mut(),
            self.state.project.as_ref().map(|project| project.id),
        ) && pane.take_view_needed()
        {
            port.view(project);
        }
        self.sync_event_interest();
        let person = self.person_target();
        if let Some(port) = &mut self.port {
            // Startup, once: the link thread reads the kv and the outcome opens the project.
            if !self.state.last_project_requested {
                port.load_last_project();
                self.state.last_project_requested = true;
            }
            // The project menu's recent list: at startup and again after each project opens.
            if !self.state.projects_requested {
                port.list_projects();
                self.state.projects_requested = true;
            }
            self.palette.sync_plugins(port.as_mut());
            self.settings.remote.poll(port.as_mut());
            self.settings.flush(port.as_mut());
            self.usage.pump(
                port.as_mut(),
                person,
                self.state.selected,
                forge_core::now_ms() as f64 / 1000.0,
            );
            if let Some(root) = self.state.pending_open_root.take() {
                port.open_project(root);
            }
            if self.state.sessions_stale
                && let Some(project) = &self.state.project
            {
                port.list_sessions(project.id);
                self.state.sessions_stale = false;
            }
            if !self.state.engines_requested
                && (self.state.project.is_some() || self.route == Route::Assistant)
            {
                port.engines();
                self.state.engines_requested = true;
            }
            if let Some(session) = self.state.selected
                && self.state.transcript_needs_load(session)
            {
                let command = port.load_transcript(session);
                self.state.track_transcript_load(command, session);
            }
            if let Some(guest) = self.state.guest.as_ref().map(|row| row.session.id)
                && self.state.transcript_needs_load(guest)
            {
                let command = port.load_transcript(guest);
                self.state.track_transcript_load(command, guest);
            }
            if let Some(day) = self.assistant.talk.day()
                && self.state.transcript_needs_load(day)
            {
                let command = port.load_transcript(day);
                self.state.track_transcript_load(command, day);
            }
            for session in self.state.head_transcripts_to_load() {
                let command = port.load_transcript(session);
                self.state.track_transcript_load(command, session);
            }
            for call in std::mem::take(&mut self.state.lesson_calls) {
                let command = port.brain(call);
                self.state.lesson_call_sent(command);
            }
            let stale_skills = self.state.take_stale_skills();
            self.state
                .skill_calls
                .pump(port.as_mut(), person, stale_skills);
            let stale = self.state.take_stale_lessons();
            if !stale.is_empty() {
                port.brain(forge_core::ipc_brain::BrainCall::Lessons { ids: stale });
            }
            if let Some(session) = self.state.selected
                && self.state.goal_get_wanted(session)
            {
                let command = port.goal(
                    session,
                    forge_core::ipc_session::SessionCall::GoalGet { session },
                );
                self.state.track_command(command, session);
            }
            if let Some(session) = self.state.selected
                && let Some(ui) = self.state.session_ui.get_mut(&session)
            {
                ui.context.pump(port.as_mut(), session, person);
            }
            if let Some(session) = self.state.selected
                && self.state.question_get_wanted(session)
            {
                let command = port.question(
                    session,
                    forge_core::ipc_session::SessionCall::QuestionGet { session },
                );
                self.state.track_command(command, session);
            }
            if self.state.project.is_some() {
                let with_strip = self.mode == LayoutMode::Ide;
                for session in self.state.switcher.links_to_request(
                    self.state.selected,
                    &self.state.sessions,
                    with_strip,
                ) {
                    port.session_links(session);
                }
            }
            if self.state.project.is_some()
                && matches!(
                    self.state.connection,
                    crate::agent::port::PortConnection::Connected { .. }
                )
                && !self.state.index.status_requested
            {
                port.index_call(forge_core::index::IndexCall::Status);
                self.state.index.status_requested = true;
            }
            if matches!(
                self.state.connection,
                crate::agent::port::PortConnection::Connected { .. }
            ) && !self.state.approvals.listed
            {
                port.approval(forge_core::surface::approval::ApprovalCall::List { project: None });
                self.state.approvals.listed = true;
            }
            if let Some(project) = &self.state.project
                && matches!(
                    self.state.connection,
                    crate::agent::port::PortConnection::Connected { .. }
                )
            {
                self.state
                    .approvals
                    .allow
                    .sync(port.as_mut(), project.id, person);
            }
            let connected = matches!(
                self.state.connection,
                crate::agent::port::PortConnection::Connected { .. }
            );
            if connected && !self.state.activity.requested {
                port.project_activity();
                self.state.activity.requested = true;
            }
            if !self.state.activity.seen_requested {
                port.load_project_seen();
                self.state.activity.seen_requested = true;
            }
            let asked_for = Some(person.project);
            if connected
                && self.notify_read.is_none()
                && (self.notify_stale || self.notify_read_for != asked_for)
            {
                self.notify_read = Some(port.read("settings", serde_json::json!({}), person));
                self.notify_read_for = asked_for;
                self.notify_stale = false;
            }
            if matches!(
                self.state.connection,
                crate::agent::port::PortConnection::Connected { .. }
            ) && self.state.pairs.needs_read()
            {
                self.state.pairs.request(port.as_mut(), person);
            }
            if let Some(session) = self.state.selected {
                let pair_on = self
                    .state
                    .row_of(session)
                    .and_then(|row| row.settings.pair.as_ref())
                    .is_some();
                if pair_on && self.state.heads_requested.insert(session) {
                    let command = port.head_call(session, forge_core::hydra::HeadCall::List);
                    self.state.track_command(command, session);
                }
            }
            if let Some((session, plan_turn)) = self.pending_approve.take()
                && !self.state.plan_approve_in_flight(session)
            {
                let settings = self.state.settings_of(session);
                let mut build = settings.clone();
                build.mode = AgentMode::Build;
                let start = crate::agent::state::build_start_turn_with(
                    session,
                    "Build the approved plan.".to_owned(),
                    &build,
                    &self.state.pairs,
                    Vec::new(),
                    Some(plan_turn),
                );
                let command = port.start_turn(start);
                self.state.track_plan_approve(command, session);
            }
        }
        let due: Vec<SessionId> = self
            .state
            .session_ui
            .iter()
            .filter(|(_, ui)| ui.queue.is_due())
            .map(|(session, _)| *session)
            .collect();
        for session in due {
            self.start_queued(session, true);
        }
    }

    fn apply_sessions_output(&mut self, output: SessionsOutput) {
        if let Some(id) = output.select {
            self.state.selected = Some(id);
        }
        let menu = output.menu;
        if let Some(id) = menu.delete {
            self.state.delete_dialog = Some(id);
        }
        if let Some(id) = menu.rename {
            let title = self
                .state
                .sessions
                .iter()
                .find(|row| row.session.id == id)
                .map(|row| row.session.title.clone())
                .unwrap_or_default();
            self.state.ui_for(id).rename = Some(title);
        }
        if let Some(id) = output.rename_cancel {
            self.state.ui_for(id).rename = None;
        }
        if let Some((id, title)) = output.rename_commit {
            self.state.ui_for(id).rename = None;
            if let Some(port) = &mut self.port {
                let command = port.update_session(
                    id,
                    SessionPatch {
                        title: Some(title),
                        settings: None,
                    },
                );
                self.state.track_command(command, id);
            }
        }
        let patch_settings =
            |shell: &mut Self, id, change: &dyn Fn(&mut forge_core::agent::SessionSettings)| {
                if let Some(row) = shell
                    .state
                    .sessions
                    .iter()
                    .find(|row| row.session.id == id)
                    .cloned()
                    && let Some(port) = &mut shell.port
                {
                    let mut settings = row.settings.clone();
                    change(&mut settings);
                    let command = port.update_session(
                        id,
                        SessionPatch {
                            title: None,
                            settings: Some(settings),
                        },
                    );
                    shell.state.track_command(command, id);
                }
            };
        if let Some((id, pinned)) = menu.pin {
            patch_settings(self, id, &move |settings| settings.pinned = pinned);
            if let Some(row) = self
                .state
                .sessions
                .iter_mut()
                .find(|row| row.session.id == id)
            {
                row.settings.pinned = pinned;
            }
        }
        if let Some((id, seconds)) = menu.idle_timeout {
            patch_settings(self, id, &move |settings| {
                settings.idle_timeout_s = Some(seconds)
            });
        }
        if let Some((id, model)) = menu.ask_model {
            patch_settings(self, id, &move |settings| {
                settings.ask_model = model.clone()
            });
        }
        if output.new_session {
            self.new_session_or_open_folder();
        }
    }

    fn apply_ide_output(&mut self, mut output: crate::ide::IdeOutput) {
        self.apply_heads_actions(output.right.heads_actions.clone());
        self.apply_heads_actions(output.head_actions.clone());
        if output.browser_closed {
            self.hide_browser();
        }
        for action in output.actions {
            match action {
                IdeAction::OpenFile(_) => {
                    // The IDE opened the file before reporting it.
                }
                IdeAction::OpenFolder => self.open_folder_clicked = true,
            }
        }
        if let Some((session, composer)) = output.right.composer {
            self.apply_composer_output(session, composer);
        }
        if let Some((session, turn)) = output.right.approve_plan {
            self.pending_approve = Some((session, turn));
        }
        if let Some((session, checkpoint)) = output.right.rewind {
            self.state.rewind_dialog = Some((session, checkpoint));
        }
        for (session, action) in std::mem::take(&mut output.right.resend) {
            self.resend_action(session, action);
        }
        if output.right.new_session {
            self.new_session_or_open_folder();
        }
        if output.layout_dirty {
            self.layout_was_resizing = true;
        }
        if self.layout_was_resizing && !output.layout_resizing {
            self.layout_was_resizing = false;
            self.save_project_layout();
        }
    }

    fn close_dialog(&mut self, ui: &mut Ui) {
        let Some(state) = &self.close else {
            return;
        };
        let lines = state.report.lines();
        let view = CloseView {
            lines: &lines,
            has_unsaved: !state.report.unsaved.is_empty(),
            can_stop: !state.report.running.is_empty(),
            busy: state.stop.is_some(),
            error: state.error.as_deref(),
            not_kept: state.not_kept,
        };
        match popups::close_dialog(ui, &self.theme, &view) {
            CloseChoice::Pending => {}
            CloseChoice::Cancelled => self.close = None,
            CloseChoice::KeepEdits => {
                if let Some(notes) = self.save_notes_to_close() {
                    if let Some(state) = &mut self.close {
                        state.report.unsaved = vec![notes];
                    }
                    return;
                }
                self.ide.finish_restore();
                self.finish_leave(ui.ctx());
            }
            CloseChoice::Discard => {
                self.close_discards = true;
                self.finish_leave(ui.ctx());
            }
            CloseChoice::SaveAll => {
                let left = self.save_everything();
                if left.is_empty() {
                    self.finish_leave(ui.ctx());
                } else if let Some(state) = &mut self.close {
                    state.report.unsaved = left;
                }
            }
            CloseChoice::StopAll => self.begin_stop(),
        }
    }

    /// Save every unsaved file that is safe to save: the open project's tabs and the buffers
    /// of the projects switched away from. A file something else changed since it was read is
    /// left as it is on disk and stays listed. Returns what is still unsaved.
    fn save_everything(&mut self) -> Vec<UnsavedFile> {
        let mut left = Vec::new();
        if let Some(open) = self.state.project.clone() {
            for (path, block) in self.ide.save_unsaved(SaveMode::IfUnchangedOnDisk) {
                left.push(UnsavedFile {
                    project: open.name.clone(),
                    path: relative_to(&open.root, path),
                    why: Some(block),
                });
            }
            if let Some(port) = self.port.as_deref_mut() {
                self.ide.tell_saved(Some(open.id), port);
            }
        }
        let parked: Vec<ProjectId> = self.workspaces.iter().map(|(id, _)| id).collect();
        for id in parked {
            let Some((name, root)) = self.parked_meta.get(&id).cloned() else {
                continue;
            };
            if let Some(workspace) = self.workspaces.get_mut(id) {
                for (path, block) in workspace.save_unsaved(&root) {
                    left.push(UnsavedFile {
                        project: name.clone(),
                        path: relative_to(&root, path),
                        why: Some(block),
                    });
                }
            }
        }
        self.save_disk_only(&mut left);
        left.extend(self.save_notes_to_close());
        left
    }

    fn relist_close(&mut self) {
        let unsaved = self.close_report().unsaved;
        if let Some(state) = &mut self.close {
            state.report.unsaved = unsaved;
        }
    }

    /// Save the workspaces that live only on disk. One whose snapshot has not been read yet is
    /// left listed; one that is saved has its snapshot written again without the saved text.
    fn save_disk_only(&mut self, left: &mut Vec<UnsavedFile>) {
        let ids: Vec<ProjectId> = self.disk_only.keys().copied().collect();
        for id in ids {
            let Some((name, root)) = self.parked_meta.get(&id).cloned() else {
                continue;
            };
            let Some(disk) = self.disk_only.get_mut(&id) else {
                continue;
            };
            let Some(mut workspace) = disk.workspace.take() else {
                for path in &disk.unsaved {
                    left.push(UnsavedFile {
                        project: name.clone(),
                        path: relative_to(&root, path.clone()),
                        why: Some(UnsavedBlock::Failed(
                            "its saved copy is still being read".to_owned(),
                        )),
                    });
                }
                continue;
            };
            let blocked = workspace.save_unsaved(&root);
            disk.unsaved = workspace.unsaved_paths();
            self.write_workspace(id, &workspace);
            if blocked.is_empty() {
                self.disk_only.remove(&id);
                continue;
            }
            if let Some(disk) = self.disk_only.get_mut(&id) {
                disk.workspace = Some(workspace);
            }
            for (path, block) in blocked {
                left.push(UnsavedFile {
                    project: name.clone(),
                    path: relative_to(&root, path),
                    why: Some(block),
                });
            }
        }
    }

    /// Ask the daemon which sessions are busy in each project that has work, then stop them.
    fn begin_stop(&mut self) {
        let Some(port) = &mut self.port else {
            if let Some(state) = &mut self.close {
                state.error = Some("Forge is not connected to its background service, so it cannot stop anything. Close without stopping, or reconnect first.".to_owned());
            }
            return;
        };
        let busy: Vec<ProjectId> = self
            .state
            .activity
            .rows()
            .filter(|row| row.running > 0)
            .map(|row| row.project)
            .collect();
        let mut progress = StopProgress {
            lists: HashMap::new(),
            stops: HashSet::new(),
            started: Instant::now(),
            failures: Vec::new(),
        };
        for project in busy {
            let id = port.list_sessions(project);
            progress.lists.insert(id, project);
        }
        if let Some(state) = &mut self.close {
            state.error = None;
            state.stop = Some(progress);
        }
    }

    /// Fold the replies of "Stop everything": a project's sessions arrive, each running one is
    /// asked to stop, and the answers come back.
    fn on_stop_event(&mut self, event: &PortEvent) {
        let PortEvent::Command { id, result, .. } = event else {
            return;
        };
        let Some(progress) = self.close.as_mut().and_then(|state| state.stop.as_mut()) else {
            return;
        };
        if let Some(project) = progress.lists.remove(id) {
            match result {
                Ok(crate::agent::PortOutcome::SessionsListed { sessions, .. }) => {
                    let person = forge_core::ipc::PersonTarget {
                        project: Some(project),
                        session: None,
                    };
                    for row in sessions
                        .iter()
                        .filter(|row| row.status == SessionStatus::Running)
                    {
                        if let Some(port) = &mut self.port {
                            let command = port.act(
                                "session.interrupt",
                                serde_json::json!({"session": row.session.id.0}),
                                person,
                            );
                            progress.stops.insert(command);
                        }
                    }
                }
                Err(message) => progress.failures.push(format!(
                    "Could not list the sessions of a project: {message}"
                )),
                Ok(_) => {}
            }
        } else if progress.stops.remove(id)
            && let Err(message) = result
        {
            progress.failures.push(message.clone());
        }
    }

    /// Close once everything asked to stop has answered; say so when it could not.
    fn pump_stop(&mut self, ctx: &egui::Context) {
        let Some(progress) = self.close.as_ref().and_then(|state| state.stop.as_ref()) else {
            return;
        };
        let waiting = !progress.lists.is_empty() || !progress.stops.is_empty();
        let timed_out = progress.started.elapsed() >= STOP_PATIENCE;
        if waiting && !timed_out {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let failures = progress.failures.clone();
        if failures.is_empty() && !waiting {
            self.ide.finish_restore();
            self.finish_leave(ctx);
            return;
        }
        if let Some(state) = &mut self.close {
            state.stop = None;
            state.error = Some(if waiting {
                "The background service did not answer in time. Nothing was closed; try again, or close without stopping.".to_owned()
            } else {
                format!(
                    "Some work could not be stopped ({}). Nothing was closed; try again, or close without stopping.",
                    failures.join("; ")
                )
            });
        }
    }

    /// Let the window close: unsaved edits that were not written stay in the workspace
    /// snapshots for the next launch.
    fn finish_leave(&mut self, ctx: &egui::Context) {
        if self.close.take().is_some() {
            self.close_cleared = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn dialogs(&mut self, ui: &mut Ui) {
        self.close_dialog(ui);
        if let Some(state) = &self.removal {
            match popups::remove_dialog(ui, &self.theme, &state.name, &state.lines) {
                DialogChoice::Confirmed => {
                    let project = state.project;
                    self.removal = None;
                    self.drop_workspace(project);
                }
                DialogChoice::Cancelled => {
                    let project = state.project;
                    self.removal = None;
                    self.removal_declined.insert(project);
                }
                DialogChoice::Pending => {}
            }
        }
        if let Some((session, checkpoint)) = self.state.rewind_dialog {
            match popups::rewind_dialog(ui, &self.theme, checkpoint) {
                DialogChoice::Confirmed => {
                    if let Some(port) = &mut self.port {
                        port.rewind(session, checkpoint);
                    }
                    self.state.rewind_dialog = None;
                }
                DialogChoice::Cancelled => self.state.rewind_dialog = None,
                DialogChoice::Pending => {}
            }
        }
        if let Some(mut dialog) = self.state.goal_dialog.take() {
            match popups::goal_dialog(ui, &self.theme, &mut dialog.text, dialog.changing) {
                popups::GoalChoice::Set => {
                    self.send_goal(
                        dialog.session,
                        forge_core::ipc_session::SessionCall::GoalSet {
                            session: dialog.session,
                            text: dialog.text,
                        },
                    );
                    self.state.focus_composer = true;
                }
                popups::GoalChoice::Cancelled => self.state.focus_composer = true,
                popups::GoalChoice::Pending => self.state.goal_dialog = Some(dialog),
            }
        }
        if self.state.index.install_dialog.is_some() {
            let action = {
                let dialog = self.state.index.install_dialog.as_mut();
                match dialog {
                    Some(dialog) => show_install_dialog(ui, &self.theme, dialog),
                    None => InstallAction::Pending,
                }
            };
            match action {
                InstallAction::Pending => {}
                InstallAction::PickFolder => self.index_dest_clicked = true,
                InstallAction::Cancel => self.state.index.install_dialog = None,
                InstallAction::Install {
                    dest,
                    version,
                    c_confirmed,
                } => {
                    if let Some(port) = &mut self.port {
                        port.index_call(forge_core::index::IndexCall::Install {
                            dest,
                            version,
                            c_confirmed,
                        });
                        self.state.index.installing = true;
                        if let Some(dialog) = &mut self.state.index.install_dialog {
                            dialog.installing = true;
                            dialog.error = None;
                        }
                    }
                }
            }
        }
        if let Some((lead, head)) = self.state.merge_dialog {
            match popups::merge_head_dialog(ui, &self.theme, head) {
                DialogChoice::Confirmed => {
                    self.state.merge_dialog = None;
                    self.merge_head(lead, head);
                }
                DialogChoice::Cancelled => self.state.merge_dialog = None,
                DialogChoice::Pending => {}
            }
        }
        if let Some(session) = self.state.delete_dialog {
            let title = self
                .state
                .sessions
                .iter()
                .find(|row| row.session.id == session)
                .map(|row| row.session.title.clone())
                .unwrap_or_default();
            match popups::delete_dialog(ui, &self.theme, &title) {
                DialogChoice::Confirmed => {
                    if let Some(port) = &mut self.port {
                        port.delete_session(session);
                    }
                    self.state.delete_dialog = None;
                }
                DialogChoice::Cancelled => self.state.delete_dialog = None,
                DialogChoice::Pending => {}
            }
        }
    }

    /// "+", "New session" and "Start a session": with a project, create a session; without
    /// one, open the folder picker (sessions live in a project), never a dead button.
    fn new_session_or_open_folder(&mut self) {
        match (&mut self.port, &self.state.project) {
            (Some(port), Some(project)) => {
                let command = port.create_session(project.id);
                if crate::composer::draft_has_content(&self.draft.ui) {
                    self.draft.carry = Some(command);
                }
            }
            (_, None) => self.open_folder_clicked = true,
            (None, Some(_)) => {}
        }
    }

    /// A project is open and no session is selected: the composer is still there, and
    /// the first Send creates the session and sends the draft into it.
    fn draft_center(&mut self, ui: &mut Ui) {
        let c = self.theme.colors;
        let max = ui.max_rect();
        let reserve = self.draft_reserve(ui, max, None);
        let composer_height = reserve.height;
        let prompt_rect = egui::Rect::from_min_max(
            egui::pos2(max.left(), ui.cursor().top()),
            egui::pos2(max.right(), max.bottom() - composer_height),
        );
        ui.painter().text(
            prompt_rect.center(),
            egui::Align2::CENTER_CENTER,
            "What should we work on?",
            font_regular(self.theme.text.page_title),
            c.text_muted,
        );
        self.draft_composer(ui, max, reserve, crate::composer::Host::Chat);
    }

    fn draft_reserve(
        &mut self,
        ui: &Ui,
        max: egui::Rect,
        cards: Option<f32>,
    ) -> crate::composer::place::Reserve {
        self.state.approvals.prepare(Some(SessionId(0)), "");
        self.state.approvals.allow.draft = self.draft.allow_all;
        self.note_his_chats();
        self.state.approvals.limit_to(max.height(), cards);
        let attach_extra = crate::composer::extra_height(
            ui,
            &self.theme,
            &self.draft.settings,
            &self.state.pairs,
            &self.draft.ui,
            max.width(),
        );
        let estimate = crate::composer::place::BASE_ESTIMATE
            + self.state.approvals.height(&self.theme)
            + attach_extra;
        crate::composer::place::reserve(ui.ctx(), "draft", SessionId(0), estimate)
    }

    fn draft_composer(
        &mut self,
        ui: &mut Ui,
        max: egui::Rect,
        reserve: crate::composer::place::Reserve,
        host: crate::composer::Host,
    ) {
        let composer_height = reserve.height;
        let composer_rect = crate::composer::place::inset(
            &self.theme,
            egui::Rect::from_min_max(
                egui::pos2(max.left(), max.bottom() - composer_height),
                max.max,
            ),
        );
        let mut composer_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(composer_rect)
                .layout(*ui.layout()),
        );
        composer_ui.add_space(6.0);
        let now = now_ms();
        let row = forge_core::agent::SessionRow {
            session: forge_core::Session {
                id: SessionId(0),
                project: self
                    .state
                    .project
                    .as_ref()
                    .map(|project| project.id)
                    .unwrap_or(forge_core::ProjectId(0)),
                title: String::new(),
                created_at_ms: now,
            },
            status: SessionStatus::Idle,
            last_active_ms: now,
            checkpoint: None,
            settings: self.draft.settings.clone(),
        };
        let focus = std::mem::take(&mut self.state.focus_composer);
        let engines = self.state.engines.clone();
        let any_installed = self.state.any_engine_installed() || engines.is_empty();
        self.draft.ui.sending = self.draft.creating.is_some();
        let output = crate::composer::show_composer_hinted(
            &mut composer_ui,
            host,
            &self.theme,
            &row,
            &mut self.draft.ui,
            &engines,
            self.state.model_updates,
            &self.state.agent_lists,
            &self.state.pairs,
            any_installed,
            focus,
            None,
            Some(&mut self.state.approvals),
        );
        crate::composer::place::settle(
            ui.ctx(),
            &self.theme,
            "draft",
            SessionId(0),
            &composer_ui,
            composer_rect.top(),
            reserve,
        );
        crate::composer::place::record(ui.ctx(), "draft", max, output.frame);
        if let Some(decision) = output.decide {
            self.decide_approval(decision);
        }
        if let Some(his) = output.his {
            self.choose_his(his);
        }
        if let Some(choice) = output.allow {
            self.choose_allow(SessionId(0), choice);
            self.draft.allow_all = self.state.approvals.allow.draft;
        }
        if let Some(on) = output.model_updates {
            self.set_model_updates(on);
        }
        self.agent_requests(&output.agent_requests);
        if output.open_pairs {
            self.open_settings(Page::Agents);
        }
        if let Some(path) = output.remove_attachment {
            self.draft.ui.attachments.retain(|p| p != &path);
        }
        if output.attach_file {
            self.attach_clicked = true;
        }
        self.assistant.talk.pressed |= output.talk;
        if output.settings_changed
            && let Some(settings) = output.settings
        {
            self.draft.settings = settings;
            self.draft.chosen = true;
        }
        if output.dismiss_error {
            self.draft.ui.last_error = None;
        }
        if output.send
            && self.draft.creating.is_none()
            && crate::composer::draft_has_content(&self.draft.ui)
        {
            if self.route == Route::Assistant {
                self.draft.ui.last_error = None;
                self.open_assistant_session();
            } else if let Some(port) = &mut self.port
                && let Some(project) = &self.state.project
            {
                self.draft.ui.last_error = None;
                self.draft.creating = Some(port.create_session(project.id));
            }
        }
    }

    /// "New session" was pressed over a filled-in draft: the new session starts with that
    /// text and those attachments, unless it already has a draft of its own.
    fn carry_draft_to(&mut self, session: SessionId) {
        let target = self.state.ui_for(session);
        if !target.draft.is_empty() || !target.attachments.is_empty() {
            return;
        }
        target.draft = std::mem::take(&mut self.draft.ui.draft);
        target.attachments = std::mem::take(&mut self.draft.ui.attachments);
        target.images = std::mem::take(&mut self.draft.ui.images);
        let allow = std::mem::take(&mut self.draft.allow_all);
        if allow != crate::composer::allow::AllowAll::Ask {
            self.choose_allow(session, allow);
        }
    }

    /// The session created for the draft exists: move the draft into it and send.
    fn send_draft_to(&mut self, session: SessionId) {
        let draft = std::mem::take(&mut self.draft);
        if draft.allow_all != crate::composer::allow::AllowAll::Ask {
            self.choose_allow(session, draft.allow_all);
        }
        if draft.chosen || self.assistant.state.session() != Some(session) {
            if let Some(row) = self.state.row_mut(session) {
                row.settings = draft.settings.clone();
            }
            if let Some(port) = &mut self.port {
                port.update_session(
                    session,
                    SessionPatch {
                        title: None,
                        settings: Some(draft.settings),
                    },
                );
            }
        }
        let target = self.state.ui_for(session);
        target.draft = draft.ui.draft;
        target.attachments = draft.ui.attachments;
        self.apply_composer_output(
            session,
            ComposerOutput {
                send: true,
                ..ComposerOutput::default()
            },
        );
    }

    fn interrupt_lead_turn(&mut self, session_id: SessionId) {
        if self.assistant.state.session() == Some(session_id) {
            self.assistant.state.voice.stop_talking();
        }
        let turn = self
            .state
            .session_ui
            .get(&session_id)
            .and_then(|ui_state| ui_state.running_turn);
        if let (Some(port), Some(turn)) = (&mut self.port, turn) {
            let command = port.interrupt_turn(turn);
            self.state.track_command(command, session_id);
        }
    }

    fn stop_all(&mut self, lead: SessionId) {
        let head_ids = self
            .state
            .heads
            .get(&lead)
            .map(|model| model.running_ids())
            .unwrap_or_default();
        if let Some(port) = &mut self.port {
            for head in head_ids {
                let command = port.head_call(lead, forge_core::hydra::HeadCall::Interrupt { head });
                self.state.track_command(command, lead);
            }
        }
        self.interrupt_lead_turn(lead);
    }

    fn apply_heads_actions(&mut self, actions: Vec<HeadsAction>) {
        for action in actions {
            if let HeadsAction::Focus { lead, head } = action {
                self.focus_head(lead, head);
                continue;
            }
            if let HeadsAction::StopAll { lead } = action {
                self.stop_all(lead);
                continue;
            }
            if let HeadsAction::Changes { lead, head } = action {
                self.open_head_tab(lead, head, crate::ide::head_page::PageTab::Changes);
                continue;
            }
            if let HeadsAction::Merge { lead, head } = action {
                self.state.merge_dialog = Some((lead, head));
                continue;
            }
            let lead = match &action {
                HeadsAction::Focus { lead, .. }
                | HeadsAction::Interrupt { lead, .. }
                | HeadsAction::StopAll { lead }
                | HeadsAction::Send { lead, .. }
                | HeadsAction::Diff { lead, .. }
                | HeadsAction::Open { lead, .. }
                | HeadsAction::Changes { lead, .. }
                | HeadsAction::Merge { lead, .. }
                | HeadsAction::Close { lead, .. } => *lead,
            };
            if let Some(call) = head_action_call(&action)
                && let Some(port) = &mut self.port
            {
                let sent = match &action {
                    HeadsAction::Send { head, message, .. } => self
                        .state
                        .heads
                        .get(&lead)
                        .and_then(|model| model.head(*head))
                        .map(|entry| (entry.row.session, message.clone())),
                    _ => None,
                };
                let command = port.head_call(lead, call);
                self.state.track_command(command, lead);
                if let Some(sent) = sent {
                    self.state.head_sends.insert(command, sent);
                }
            }
        }
    }

    /// The picker's "Update model lists" switch: show the new state at once and tell the
    /// daemon, which answers with the refreshed lists.
    fn set_model_updates(&mut self, on: bool) {
        self.state.model_updates = on;
        if let Some(port) = &mut self.port {
            port.set_model_updates(on);
        }
    }

    fn agent_requests(&mut self, requests: &[crate::composer::AgentRequest]) {
        let Some(port) = &mut self.port else {
            return;
        };
        let project = self.state.project.as_ref().map(|project| project.id);
        for request in requests {
            match request {
                crate::composer::AgentRequest::ReadOptions(agent) => {
                    let command = port.read_agent_options(agent.clone(), project);
                    self.state.agent_lists.track_read(command, agent.clone());
                }
                crate::composer::AgentRequest::Add(agent) => {
                    port.add_agent(agent.clone());
                }
                crate::composer::AgentRequest::Remove(agent) => {
                    port.remove_agent(agent.clone());
                }
            }
        }
    }

    fn choose_allow(&mut self, session: SessionId, choice: crate::composer::allow::AllowAll) {
        let person = self.person_target();
        if let (Some(port), Some(project)) = (&mut self.port, &self.state.project) {
            self.state.approvals.allow.choose(
                port.as_mut(),
                project.id,
                session,
                choice,
                now_ms(),
                person,
            );
        }
    }

    fn decide_approval(&mut self, decision: crate::approvals::Decision) {
        if let Some(port) = &mut self.port {
            let command = port.approval(forge_core::surface::approval::ApprovalCall::Decide {
                id: decision.id,
                allow: decision.allow,
                rule: decision.rule,
            });
            self.state.approvals.track_decide(command, decision.id);
        }
    }

    fn send_goal(&mut self, session: SessionId, call: forge_core::ipc_session::SessionCall) {
        if let Some(port) = &mut self.port {
            let command = port.goal(session, call);
            self.state.track_command(command, session);
        }
    }

    fn send_question(&mut self, session: SessionId, call: forge_core::ipc_session::SessionCall) {
        if let Some(port) = &mut self.port {
            let command = port.question(session, call);
            self.state.track_command(command, session);
        }
    }

    fn question_request(
        &mut self,
        session: SessionId,
        request: crate::composer::question::QuestionRequest,
    ) {
        use crate::composer::question::QuestionRequest;
        use forge_core::ipc_session::SessionCall;
        let answers = matches!(request, QuestionRequest::Answer { .. });
        let call = match request {
            QuestionRequest::Answer { id, text } => SessionCall::QuestionAnswer {
                session,
                question_id: id,
                answer: text,
            },
            QuestionRequest::Skip { id } => SessionCall::QuestionSkip {
                session,
                question_id: id,
            },
        };
        self.send_question(session, call);
        if answers {
            self.question_answered(session);
        }
    }

    fn goal_request(&mut self, session: SessionId, request: crate::composer::GoalRequest) {
        use crate::composer::GoalRequest;
        use forge_core::ipc_session::SessionCall;
        match request {
            GoalRequest::Open => {
                let current = self
                    .state
                    .session_ui
                    .get(&session)
                    .and_then(|ui| ui.goal.as_ref());
                self.state.goal_dialog = Some(crate::agent::state::GoalDialog {
                    session,
                    text: current.map(|goal| goal.text.clone()).unwrap_or_default(),
                    changing: current.is_some(),
                });
            }
            GoalRequest::Clear => self.send_goal(session, SessionCall::GoalClear { session }),
            GoalRequest::Resume => self.send_goal(session, SessionCall::GoalResume { session }),
        }
    }

    fn apply_composer_output(&mut self, session_id: SessionId, output: ComposerOutput) {
        if let Some(request) = output.goal {
            self.goal_request(session_id, request);
        }
        if let Some(request) = output.question.clone() {
            self.question_request(session_id, request);
        }
        if let Some(checkpoint) = output.rewind {
            self.state.rewind_dialog = Some((session_id, checkpoint));
        }
        if let Some(decision) = output.decide {
            self.decide_approval(decision);
        }
        if let Some(his) = output.his {
            self.choose_his(his);
        }
        if let Some(choice) = output.allow {
            self.choose_allow(session_id, choice);
        }
        if let Some(ask) = output.context {
            let person = self.person_target();
            if let Some(port) = &mut self.port {
                self.state
                    .ui_for(session_id)
                    .context
                    .ask(port.as_mut(), session_id, person, ask);
            }
        }
        if let Some(on) = output.model_updates {
            self.set_model_updates(on);
        }
        self.agent_requests(&output.agent_requests);
        if output.open_pairs {
            self.open_settings(Page::Agents);
        }
        if let Some(session) = output.open_session {
            if self.route == Route::Assistant {
                self.goto = Some(Goto::Session(session));
            } else {
                self.state.selected = Some(session);
            }
        }
        if output.menu != crate::sessions::SessionMenuOutput::default() {
            self.apply_sessions_output(SessionsOutput {
                menu: output.menu.clone(),
                ..SessionsOutput::default()
            });
        }
        if self.route == Route::Assistant {
            self.assistant_composed(session_id, &output);
            self.assistant.talk.pressed |= output.talk;
        }
        if let Some(path) = output.remove_attachment
            && let Some(ui_state) = self.state.selected_ui()
        {
            ui_state.attachments.retain(|p| p != &path);
        }
        if output.attach_file {
            // The shell cannot open a native picker; the app owns it and reports the
            // choice back through `attach_file`.
            self.attach_clicked = true;
        }
        if let (true, Some(settings)) = (output.settings_changed, output.settings.clone()) {
            if let Some(port) = &mut self.port {
                let command = port.update_session(
                    session_id,
                    SessionPatch {
                        title: None,
                        settings: Some(settings.clone()),
                    },
                );
                self.state.track_command(command, session_id);
            }
            // Optimistic update so the composer reflects the choice at once.
            if let Some(row) = self.state.row_mut(session_id) {
                row.settings = settings;
            }
        }
        if output.stop_all {
            self.stop_all(session_id);
        } else if output.stop {
            self.interrupt_lead_turn(session_id);
        }
        if output.queue {
            self.queue_draft(session_id);
        }
        if let Some(index) = output.queue_remove {
            self.state.ui_for(session_id).queue.remove(index);
        }
        if output.queue_clear {
            self.state.ui_for(session_id).queue.clear();
        }
        if output.dismiss_error {
            self.state.ui_for(session_id).last_error = None;
        }
        if output.send_queued {
            self.start_queued(session_id, false);
        }
        if output.send {
            // The draft and attachments stay in the composer until TurnStarted: a failed
            // start loses nothing, and the sending flag disables Send for the wait.
            let (prompt, attachments) = match self.state.session_ui.get(&session_id) {
                Some(ui_state) => {
                    let Some(prompt) = forge_core::attach::prompt_for_send(
                        &ui_state.draft,
                        ui_state.attachments.len(),
                    ) else {
                        return;
                    };
                    (prompt, ui_state.attachments.clone())
                }
                None => return,
            };
            let settings = self.state.settings_of(session_id);
            let start = crate::agent::state::build_start_turn_with(
                session_id,
                prompt,
                &settings,
                &self.state.pairs,
                attachments,
                None,
            );
            if let Some(port) = &mut self.port {
                let command = port.start_turn(start);
                self.state.track_send(command, session_id);
            }
        }
    }

    fn resend_action(&mut self, session: SessionId, action: TranscriptAction) {
        match action {
            TranscriptAction::Retry {
                prompt,
                attachments,
            } => {
                let settings = self.state.settings_of(session);
                let start = crate::agent::state::build_start_turn_with(
                    session,
                    prompt,
                    &settings,
                    &self.state.pairs,
                    attachments,
                    None,
                );
                if let Some(port) = &mut self.port {
                    let command = port.start_turn(start);
                    self.state.track_send(command, session);
                }
            }
            TranscriptAction::EditResend {
                prompt,
                attachments,
            } => {
                let ui = self.state.ui_for(session);
                ui.draft = prompt;
                ui.attachments = attachments;
                self.state.focus_composer = true;
            }
            _ => {}
        }
    }

    /// Enter while the turn runs: the draft and its attachments wait in the session's queue.
    fn queue_draft(&mut self, session: SessionId) {
        let ui = self.state.ui_for(session);
        let Some(prompt) = forge_core::attach::prompt_for_send(&ui.draft, ui.attachments.len())
        else {
            return;
        };
        let running = ui.running_turn;
        let attachments = std::mem::take(&mut ui.attachments);
        ui.queue.arm(ui.transcript_seq);
        ui.queue.push(
            crate::agent::queue::QueuedMessage {
                prompt,
                attachments,
                spoken: false,
            },
            running,
        );
        ui.draft.clear();
        ui.list.set_stick_to_bottom(true);
    }

    /// Start the turn for the oldest queued message: `due` when the previous turn ended
    /// normally, otherwise because the person pressed Send on a queue that was waiting.
    fn start_queued(&mut self, session: SessionId, due: bool) {
        let ui = self.state.ui_for(session);
        let message = if due {
            ui.queue.take_due()
        } else {
            ui.queue.take_next()
        };
        let Some(message) = message else {
            return;
        };
        let Some(port) = &mut self.port else {
            ui.queue.send_failed(message);
            return;
        };
        let settings = self.state.settings_of(session);
        let start = crate::agent::state::build_start_turn_with(
            session,
            message.prompt.clone(),
            &settings,
            &self.state.pairs,
            message.attachments.clone(),
            None,
        );
        let command = if message.spoken {
            port.start_spoken_turn(start)
        } else {
            port.start_turn(start)
        };
        self.state.track_queue_send(command, session, message);
    }

    /// Attach a file chosen in the native picker to the selected session's draft.
    pub fn attach_file(&mut self, path: PathBuf) {
        if let Some(id) = self.state.selected {
            self.state.ui_for(id).attachments.push(path);
        } else {
            self.draft.ui.attachments.push(path);
        }
    }
}

fn parked_draft(draft: &DraftSession, root: &Path) -> ParkedDraft {
    ParkedDraft {
        text: draft.ui.draft.clone(),
        attachments: draft
            .ui
            .attachments
            .iter()
            .map(|path| root.join(path))
            .collect(),
        queued: Vec::new(),
    }
}

fn draft_into(draft: &DraftSession, root: &Path, workspace: &mut ParkedWorkspace) {
    workspace.no_session_draft = parked_draft(draft, root);
    workspace.no_session_settings = Some(draft.settings.clone());
}

fn restore_draft(draft: &mut DraftSession, parked: &ParkedDraft) -> bool {
    let empty = draft.ui.draft.is_empty() && draft.ui.attachments.is_empty();
    if empty {
        draft.ui.draft.clone_from(&parked.text);
        draft.ui.attachments.clone_from(&parked.attachments);
    }
    empty
}

fn put_before(text: &mut String, first: &str) {
    if !text.is_empty() && !first.is_empty() {
        text.insert(0, '\n');
    }
    text.insert_str(0, first);
}

fn theme_text(shell: &Shell, size: f32) -> f32 {
    let _ = shell;
    size
}

fn empty_state(ui: &mut Ui, theme: &Theme, title: &str, body: &str, action: Option<&str>) -> bool {
    let c = theme.colors;
    let mut clicked = false;
    ui.add_space(ui.available_height() / 3.0);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(title)
                .font(font_medium(theme.text.page_title))
                .color(c.text_muted),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(body)
                .font(font_regular(theme.text.dense))
                .color(c.text_disabled),
        );
        if let Some(label) = action {
            ui.add_space(theme.space.s12);
            let button = ui
                .add(primary_button(theme, label))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            crate::drive::AgentControl::button("empty.action", label).attach(ui, &button);
            clicked = button.clicked();
        }
    });
    clicked
}

pub(crate) fn primary_button<'a>(theme: &'a Theme, label: &str) -> Push<'a> {
    Push::new(theme, label, Tone::Primary).min_width(120.0)
}
