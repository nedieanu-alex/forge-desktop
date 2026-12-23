use std::collections::HashMap;

use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder};
use forge_core::ipc_seo::SiteId;
use forge_core::ipc_workflow::{
    HookToken, Phase, ProblemRow, RunNo, RunState, RunStepRow, RunSummary, RunView, StepId,
    StepKind, StepState, ValidationView, WfBy, WfState, WorkflowCall, WorkflowRefusal, WorkflowRow,
    WorkflowSlug, WorkflowView,
};
use forge_core::surface::Class;
use forge_core::surface::workflows::{
    WORKFLOW_CHANGED, WORKFLOW_GATE_WAITING, WORKFLOW_RUN_FINISHED, WORKFLOW_RUN_STARTED,
    WORKFLOW_RUN_STEP,
};
use forge_core::{Event, ProjectId, SessionId};

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent};
use crate::drive::mark::VIEW_ONLY_CLASS;
use crate::settings::Cx;
use crate::shell::{Toast, ToastTone};
use crate::workspace::ParkedAutomations;

pub mod dialogs;
mod edit;
mod editor;
mod fields;
pub mod home;
mod look;
mod run;
pub mod sample;
pub mod yaml;

pub const RELOAD_GAP: f64 = 0.25;
pub const NAME_CAP: usize = 80;
pub const ERROR_CAP: usize = 300;
pub const LOG_CAP: usize = 64 * 1024;
pub const HEAD: &str = "Automations";
pub const NEW_AUTOMATION: &str = "New automation";
pub const YOURS_HEAD: &str = "Yours";
pub const TEMPLATES_HEAD: &str = "Start from a template";
pub const TEMPLATES_BUTTON: &str = "Templates";
pub const RUN_NOW: &str = "Run now";
pub const DESCRIBE_LABEL: &str = "Describe an automation";
pub const DESCRIBE_HINT: &str = "Tell Forge what to do and when: \u{201c}every Monday, check my site and fix broken links\u{201d}";
pub const BUILD_WORKFLOW: &str = "Create";
pub const TOUCH_HEAD: &str = "What it can touch";
pub const RUNS_HEAD: &str = "Last runs";
pub const GROUP_CODE: &str = "Code";
pub const GROUP_SEO: &str = "SEO";
pub const GROUP_BOTH: &str = "Code + SEO";
pub const NO_WORKFLOWS: &str = "No automations yet";
pub const NO_WORKFLOWS_BODY: &str = "Start from a template above, describe one, or ask an agent to draft one. Nothing runs until you turn it on.";
pub const NO_PROJECT_BODY: &str = "Open a project to see its automations.";
pub const PEOPLE_ONLY_GATE: &str = "people only";
pub const PEOPLE_ONLY_GATE_PHONE: &str = "people only · also on your phone";
pub const VIEW_NOTE: &str = "workflows, runs, steps and gates are listed here; read them with workflows and workflow.run, templates with workflow.templates";
pub const NEEDS_PROJECT: &str = "open a project first";
pub const NEEDS_TEXT: &str = "describe the automation first";
pub const NEEDS_ON: &str = "turn the automation on first";
pub const NEEDS_PICK: &str = "pick an automation first";
pub const NEEDS_FIX: &str = "fix its problems first";
pub const NEEDS_SAVE: &str = "save it first";
pub const RUN_ACTIVE: &str = "a run is already in progress";
pub const STALE_RUN: &str = "The automation file changed since you opened it. Open the automation again, check it, then run it";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Flow,
    Yaml,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Home,
    Editor,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub project: ProjectId,
    pub row: WorkflowRow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Code,
    Seo,
    Both,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Code, Group::Seo, Group::Both];

    pub fn title(self) -> &'static str {
        match self {
            Group::Code => GROUP_CODE,
            Group::Seo => GROUP_SEO,
            Group::Both => GROUP_BOTH,
        }
    }

    pub fn of(row: &WorkflowRow) -> Group {
        match (
            !row.touches.projects.is_empty(),
            !row.touches.sites.is_empty(),
        ) {
            (true, true) => Group::Both,
            (false, true) => Group::Seo,
            (true, false) | (false, false) => Group::Code,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    TurnOn {
        rotate: bool,
        error: Option<String>,
    },
    Token(HookTokenBox),
    Inputs {
        of: Target,
        hash: Option<String>,
        fields: Vec<InputField>,
        error: Option<String>,
        focused: bool,
    },
    Stop {
        of: Target,
        run: RunNo,
    },
    Delete,
    Lost,
    Touches,
    Log(LogView),
    Discard {
        then: Box<Do>,
    },
}

#[derive(Clone, PartialEq)]
pub struct HookTokenBox(pub HookToken);

impl std::fmt::Debug for HookTokenBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[token]")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputField {
    pub name: String,
    pub required: bool,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogView {
    pub of: Option<Target>,
    pub run: Option<RunNo>,
    pub title: String,
    pub step: StepId,
    pub text: String,
    pub more: Option<u32>,
    pub loading: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct YamlEdit {
    pub text: String,
    pub original: String,
    pub base_hash: Option<String>,
    pub new: bool,
    pub slug: String,
    pub seed: (String, String),
    pub validation: Option<ValidationView>,
    pub stale: bool,
    pub error: Option<String>,
}

impl YamlEdit {
    pub fn dirty(&self) -> bool {
        self.text != self.original
    }

    pub fn edited(&self) -> bool {
        if self.new {
            self.text != self.seed.0 || self.slug != self.seed.1
        } else {
            self.dirty()
        }
    }
}

pub type Target = (ProjectId, WorkflowSlug);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pending {
    List(ProjectId),
    Show(Target),
    Runs {
        append: bool,
        of: Target,
    },
    Run {
        of: Target,
        pick: Option<RunNo>,
    },
    Log(StepId, bool, Target),
    Tail {
        of: Target,
        run: RunNo,
        step: StepId,
    },
    Validate,
    Check(String),
    Sites,
    Save {
        slug: WorkflowSlug,
    },
    Draft,
    Enable,
    Disable,
    Start,
    Stop,
    Gate(bool),
    Delete(WorkflowSlug),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Select(ProjectId, WorkflowSlug),
    Home,
    ShowTemplates,
    OpenNew,
    SetMode(Mode),
    Pick(usize),
    PickTrigger,
    PickRun(RunNo),
    RunsMore,
    NewOpen,
    Template(&'static str),
    Describe,
    OpenSession(SessionId),
    RunNow,
    RunRow(Target),
    StartSubmit,
    StopAsk(Target, RunNo),
    StopConfirm,
    GatePass(StepId),
    GateFail(StepId),
    Decide {
        of: Target,
        run: RunNo,
        step: StepId,
        pass: bool,
    },
    Notes {
        of: Target,
        run: RunNo,
        step: StepId,
    },
    ReadNotes(StepId),
    LogOpen(StepId),
    LogMore,
    TurnOnOpen {
        project: ProjectId,
        slug: WorkflowSlug,
        rotate: bool,
    },
    TurnOnConfirm,
    TurnOff,
    TurnOffRow(Target),
    DeleteAsk,
    DeleteConfirm,
    DialogCancel,
    DiscardConfirm,
    TokenCopy,
    YamlValidate,
    YamlSave,
    YamlReload,
    Review(ProjectId, WorkflowSlug),
    ClearFilter,
    Retry,
    AddStep(usize, &'static str),
    MoveStep(usize, usize),
    RemoveStep(usize),
    UndoRemove,
    Save,
    SaveAnyway,
    Revert,
    TouchesOpen,
}

#[derive(Default)]
pub struct AutomationsState {
    pub sample: bool,
    pub phone_gate: bool,
    pub loaded: bool,
    pub projects: Vec<(ProjectId, String)>,
    pub project: Option<ProjectId>,
    pub entries: Vec<Entry>,
    pub open: Option<(ProjectId, WorkflowSlug)>,
    pub view: Option<WorkflowView>,
    pub runs: Vec<RunSummary>,
    pub runs_more: Option<u32>,
    pub run: Option<RunView>,
    pub pick_run: Option<RunNo>,
    pub step: Option<usize>,
    pub page: Page,
    pub trigger_pick: bool,
    pub(crate) scroll_templates: bool,
    pub(crate) form: edit::Form,
    pub(crate) tail: Option<(RunNo, StepId, String)>,
    pub mode: Mode,
    pub yaml: YamlEdit,
    pub describe: String,
    pub last_draft: Option<SessionId>,
    pub focus_project: Option<ProjectId>,
    pub focus_site: Option<SiteId>,
    pub dialog: Option<Dialog>,
    pub sites: Vec<(SiteId, String)>,
    asked_sites: bool,
    pub beside: HashMap<String, String>,
    pub(crate) pending: Vec<(PortCommandId, Pending)>,
    pub(crate) to_copy: Option<String>,
    started: bool,
    dirty_list: bool,
    dirty_view: bool,
    dirty_runs: bool,
    dirty_run: bool,
    last_load: f64,
    notice: Option<Toast>,
    list_rev: u64,
}

pub fn clean(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    cap(&flat, max)
}

pub fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('\u{2026}');
    out
}

pub fn class_label(class: Class) -> &'static str {
    match class {
        Class::Read => "read",
        Class::Write => "write",
        Class::External => "external",
        Class::Destructive => "destructive",
        Class::Admin => "admin",
    }
}

pub fn state_label(state: WfState) -> &'static str {
    match state {
        WfState::Off => "off",
        WfState::On => "on",
        WfState::Changed => "changed",
        WfState::Invalid => "invalid",
    }
}

pub fn run_label(state: RunState) -> &'static str {
    match state {
        RunState::Running => "running",
        RunState::Waiting => "waiting",
        RunState::Passed => "passed",
        RunState::Failed => "failed",
        RunState::RolledBack => "rolled back",
        RunState::Stopped => "stopped",
        RunState::Skipped => "skipped",
    }
}

pub fn duration_text(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..=59 => format!("{seconds} s"),
        60..=3599 if seconds.is_multiple_of(60) => format!("{} m", seconds / 60),
        60..=3599 => format!("{} m {} s", seconds / 60, seconds % 60),
        _ if seconds % 3600 < 60 => format!("{} h", seconds / 3600),
        _ => format!("{} h {} m", seconds / 3600, seconds % 3600 / 60),
    }
}

pub fn wait_text(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match seconds {
        0..=59 => format!("{seconds} s"),
        60..=3599 => format!("{} m", seconds / 60),
        _ => format!("{} h {} m", seconds / 3600, seconds % 3600 / 60),
    }
}

pub fn run_took(summary: &RunSummary) -> Option<String> {
    summary
        .finished_ms
        .map(|end| duration_text((end - summary.started_ms).max(0) as u64))
}

pub fn problems_text(problems: &[ProblemRow]) -> String {
    let shown: Vec<String> = problems
        .iter()
        .take(3)
        .map(|problem| {
            format!(
                "{} {}",
                clean(&problem.path, NAME_CAP),
                clean(&problem.why, ERROR_CAP)
            )
        })
        .collect();
    let more = problems.len().saturating_sub(3);
    if more > 0 {
        format!(
            "{} problems: {}; and {more} more",
            problems.len(),
            shown.join("; ")
        )
    } else {
        format!("{} problems: {}", problems.len(), shown.join("; "))
    }
}

pub fn refusal_text(refusal: &WorkflowRefusal) -> String {
    match refusal {
        WorkflowRefusal::NotFound { what, valid } if valid.is_empty() => {
            format!("{} was not found", clean(what, ERROR_CAP))
        }
        WorkflowRefusal::NotFound { what, valid } => format!(
            "{} was not found; valid: {}",
            clean(what, ERROR_CAP),
            valid.join(", ")
        ),
        WorkflowRefusal::Invalid { problems } => problems_text(problems),
        WorkflowRefusal::Stale { .. } => {
            "The file changed since you read it. Reload to see the new version".to_owned()
        }
        WorkflowRefusal::NotOn { state } => {
            format!(
                "This automation is {}. Turn it on first",
                state_label(*state)
            )
        }
        WorkflowRefusal::Busy { run } => format!("Run #{} is still running", run.0),
        WorkflowRefusal::NoGate { run, .. } => {
            format!("Run #{} is not waiting at a gate", run.0)
        }
        WorkflowRefusal::OutsideTouches { what } => format!(
            "{} is outside what this automation may touch",
            clean(what, ERROR_CAP)
        ),
        WorkflowRefusal::Unavailable { reason } => clean(reason, ERROR_CAP),
    }
}

pub fn is_active(state: RunState) -> bool {
    !state.is_finished()
}

impl AutomationsState {
    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Command { id, result, .. } => self.apply(*id, result),
            PortEvent::Daemon(daemon) => self.on_event(daemon),
            PortEvent::Connection(PortConnection::Connected { .. }) => self.reconnected(),
            PortEvent::Connection(_)
            | PortEvent::TerminalData { .. }
            | PortEvent::TerminalDropped { .. } => {}
        }
    }

    pub fn reconnected(&mut self) {
        self.pending.clear();
        self.mark_all_dirty();
    }

    fn mark_all_dirty(&mut self) {
        self.dirty_list = true;
        self.dirty_view = true;
        self.dirty_runs = true;
        self.dirty_run = true;
    }

    pub fn load_sample(&mut self) {
        self.sample = true;
        self.loaded = true;
        self.projects = vec![(sample::PROJECT, sample::PROJECT_NAME.to_owned())];
        self.project = Some(sample::PROJECT);
        self.entries = sample::rows()
            .into_iter()
            .map(|(project, row)| Entry { project, row })
            .collect();
        self.list_rev += 1;
        self.sites = vec![(sample::SITE, sample::SITE_NAME.to_owned())];
        self.select(sample::PROJECT, sample::slug(sample::RELEASE));
    }

    pub fn list_rev(&self) -> u64 {
        self.list_rev
    }

    pub fn current(&self) -> Option<&Entry> {
        let (project, slug) = self.open.as_ref()?;
        self.entries
            .iter()
            .find(|entry| entry.project == *project && entry.row.slug == *slug)
    }

    pub fn workflows_on(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.row.state == WfState::On)
            .count()
    }

    pub fn project_name(&self, project: ProjectId) -> String {
        self.projects
            .iter()
            .find(|(id, _)| *id == project)
            .map_or_else(
                || format!("project {}", project.0),
                |(_, name)| clean(name, NAME_CAP),
            )
    }

    pub fn step_name(&self, id: &StepId) -> String {
        self.view
            .iter()
            .flat_map(|view| {
                view.steps
                    .iter()
                    .chain(view.rollback.iter().flat_map(|(_, steps)| steps.iter()))
            })
            .find(|step| step.id == *id)
            .map_or_else(
                || id.as_str().to_owned(),
                |step| clean(&step.name, NAME_CAP),
            )
    }

    pub fn active_run(&self) -> Option<&RunSummary> {
        self.run
            .as_ref()
            .map(|run| &run.summary)
            .filter(|summary| is_active(summary.state))
    }

    pub fn latest_run(&self) -> Option<&RunSummary> {
        self.current()
            .and_then(|entry| entry.row.last_run.as_ref())
            .or_else(|| self.runs.first())
    }

    pub fn run_now_off(&self) -> Option<&'static str> {
        let Some(entry) = self.current() else {
            return Some(NEEDS_PICK);
        };
        if entry.row.state != WfState::On {
            return Some(NEEDS_ON);
        }
        if self
            .latest_run()
            .is_some_and(|summary| is_active(summary.state))
        {
            return Some(RUN_ACTIVE);
        }
        None
    }

    pub fn run_now_protected(&self) -> bool {
        self.current().is_none_or(|entry| {
            entry.row.state != WfState::On || !matches!(entry.row.class, Class::Read | Class::Write)
        })
    }

    pub fn focus_project(&mut self, project: Option<ProjectId>) {
        self.focus_project = project;
        self.focus_site = None;
        self.mark_filter_changed();
    }

    pub fn focus_site(&mut self, project: Option<ProjectId>, site: SiteId) {
        self.focus_project = project;
        self.focus_site = Some(site);
        self.mark_filter_changed();
    }

    fn mark_filter_changed(&mut self) {
        self.page = Page::Home;
        self.entries.clear();
        self.list_rev += 1;
        self.open = None;
        self.view = None;
        self.run = None;
        self.runs.clear();
        self.dirty_list = true;
        self.loaded = self.sample;
    }

    pub fn open_workflow(&self) -> Option<(ProjectId, &str)> {
        self.open
            .as_ref()
            .map(|(project, slug)| (*project, slug.as_str()))
    }

    pub fn select(&mut self, project: ProjectId, slug: WorkflowSlug) {
        if self.open.as_ref() == Some(&(project, slug.clone())) && self.view.is_some() {
            return;
        }
        self.open = Some((project, slug.clone()));
        self.view = None;
        self.runs.clear();
        self.runs_more = None;
        self.run = None;
        self.pick_run = None;
        self.step = None;
        self.trigger_pick = false;
        self.form = edit::Form::default();
        self.tail = None;
        self.dialog = None;
        self.yaml = YamlEdit::default();
        self.beside.retain(|key, _| key == "list");
        if self.sample {
            self.view = sample::view(slug.as_str());
            self.pick_run = None;
            self.runs = sample::runs(slug.as_str());
            self.run = sample::run(slug.as_str());
            self.sync_yaml();
        } else {
            self.dirty_view = true;
            self.dirty_runs = true;
            self.dirty_run = true;
        }
    }

    pub fn draft_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (self.yaml.edited(), self.yaml.new).hash(&mut hasher);
        if self.yaml.edited() {
            self.yaml.text.hash(&mut hasher);
            self.yaml.slug.hash(&mut hasher);
        }
        self.describe.hash(&mut hasher);
        hasher.finish()
    }

    pub fn draft(&self) -> Option<ParkedAutomations> {
        if self.sample || (!self.yaml.edited() && self.describe.trim().is_empty()) {
            return None;
        }
        let yaml = &self.yaml;
        Some(ParkedAutomations {
            text: yaml.text.clone(),
            original: yaml.original.clone(),
            base_hash: yaml.base_hash.clone(),
            new: yaml.new,
            slug: yaml.slug.clone(),
            seed: yaml.seed.clone(),
            open: self
                .open
                .as_ref()
                .map(|(project, slug)| (*project, slug.as_str().to_owned())),
            yaml_mode: self.mode == Mode::Yaml,
            describe: self.describe.clone(),
            template: self.form.template_parked(),
        })
    }

    pub fn park_draft(&mut self) -> Option<ParkedAutomations> {
        let parked = self.draft()?;
        self.yaml = YamlEdit::default();
        self.form = edit::Form::default();
        self.describe.clear();
        if parked.new {
            self.mode = Mode::Flow;
            self.page = Page::Home;
        }
        if matches!(self.dialog, Some(Dialog::Discard { .. })) {
            self.dialog = None;
        }
        self.sync_yaml();
        Some(parked)
    }

    pub fn restore_draft(&mut self, parked: ParkedAutomations) {
        if self.sample {
            return;
        }
        if parked.new {
            self.open_new(&parked.seed.0, &parked.seed.1);
        } else if let Some((project, slug)) = &parked.open
            && let Ok(slug) = WorkflowSlug::try_from(slug.clone())
        {
            self.select(*project, slug);
        }
        self.yaml = YamlEdit {
            text: parked.text,
            original: parked.original,
            base_hash: parked.base_hash,
            new: parked.new,
            slug: parked.slug,
            seed: parked.seed,
            validation: None,
            stale: false,
            error: None,
        };
        self.mode = if parked.yaml_mode {
            Mode::Yaml
        } else {
            Mode::Flow
        };
        if self.yaml.edited() || parked.template.is_some() {
            self.page = Page::Editor;
        }
        self.form = edit::Form::restored(parked.template);
        self.describe = parked.describe;
    }

    pub fn sync_yaml(&mut self) {
        let Some(view) = &self.view else {
            return;
        };
        if self.yaml.dirty() && !self.yaml.new {
            match &self.yaml.base_hash {
                Some(base) if *base != view.row.hash => self.yaml.stale = true,
                _ => self.yaml.base_hash = Some(view.row.hash.clone()),
            }
            return;
        }
        if self.yaml.new {
            self.yaml.base_hash = Some(view.row.hash.clone());
            return;
        }
        self.yaml.text.clone_from(&view.yaml);
        self.yaml.original.clone_from(&view.yaml);
        self.yaml.base_hash = Some(view.row.hash.clone());
        self.yaml.stale = false;
    }

    pub(crate) fn toast(&mut self, tone: ToastTone, title: &str, sub: impl Into<String>) {
        self.notice = Some(Toast {
            tone,
            title: title.to_owned(),
            sub: sub.into(),
            undo: None,
        });
    }

    fn on_event(&mut self, event: &Event) {
        let kind = event.kind.as_str();
        if !matches!(
            kind,
            WORKFLOW_CHANGED
                | WORKFLOW_RUN_STARTED
                | WORKFLOW_RUN_STEP
                | WORKFLOW_GATE_WAITING
                | WORKFLOW_RUN_FINISHED
        ) {
            return;
        }
        self.dirty_list = true;
        if self.open.is_none() {
            return;
        }
        self.dirty_runs = true;
        self.dirty_run = true;
        if kind == WORKFLOW_CHANGED {
            self.dirty_view = true;
        }
    }

    fn list_projects(&self) -> Vec<ProjectId> {
        if let Some(project) = self.focus_project {
            return vec![project];
        }
        let mut ids: Vec<ProjectId> = self.projects.iter().map(|(id, _)| *id).collect();
        if let Some(project) = self.project
            && !ids.contains(&project)
        {
            ids.insert(0, project);
        }
        ids
    }

    pub(crate) fn drive(&mut self, now_f: f64, port: &mut dyn AgentPort) {
        if self.sample {
            return;
        }
        if !self.started {
            self.started = true;
            self.dirty_list = true;
            self.last_load = now_f - RELOAD_GAP;
        }
        if self.dirty_list
            && now_f - self.last_load >= RELOAD_GAP
            && !self.waiting(|kind| matches!(kind, Pending::List(_)))
        {
            let ids = self.list_projects();
            if !ids.is_empty() {
                self.dirty_list = false;
                self.last_load = now_f;
                for project in ids {
                    let site = self.focus_site;
                    self.issue(
                        port,
                        WorkflowCall::List { project, site },
                        Pending::List(project),
                    );
                }
            }
        }
        self.drive_check(port);
        let Some((project, slug)) = self.open.clone() else {
            return;
        };
        if self.dirty_view && !self.waiting(|kind| matches!(kind, Pending::Show(_))) {
            self.dirty_view = false;
            self.issue(
                port,
                WorkflowCall::Show {
                    project,
                    workflow: slug.clone(),
                },
                Pending::Show((project, slug.clone())),
            );
        }
        if self.dirty_runs && !self.waiting(|kind| matches!(kind, Pending::Runs { .. })) {
            self.dirty_runs = false;
            self.issue(
                port,
                WorkflowCall::Runs {
                    project,
                    workflow: slug.clone(),
                    cursor: None,
                },
                Pending::Runs {
                    append: false,
                    of: (project, slug.clone()),
                },
            );
        }
        self.drive_editor(port, &(project, slug.clone()));
        let has_runs = self
            .current()
            .is_some_and(|entry| entry.row.last_run.is_some())
            || !self.runs.is_empty();
        if self.dirty_run && has_runs && !self.waiting(|kind| matches!(kind, Pending::Run { .. })) {
            self.dirty_run = false;
            let pick = self.pick_run;
            self.issue(
                port,
                WorkflowCall::Run {
                    project,
                    workflow: slug.clone(),
                    run: pick,
                    step: None,
                    cursor: None,
                },
                Pending::Run {
                    of: (project, slug),
                    pick,
                },
            );
        }
    }

    pub(crate) fn issue(&mut self, port: &mut dyn AgentPort, call: WorkflowCall, kind: Pending) {
        let id = port.workflow(call);
        self.pending.push((id, kind));
    }

    pub(crate) fn waiting(&self, matcher: impl Fn(&Pending) -> bool) -> bool {
        self.pending.iter().any(|(_, kind)| matcher(kind))
    }

    pub fn busy(&self) -> bool {
        self.waiting(|kind| {
            matches!(
                kind,
                Pending::Enable
                    | Pending::Disable
                    | Pending::Start
                    | Pending::Stop
                    | Pending::Gate(_)
                    | Pending::Delete(_)
                    | Pending::Save { .. }
            )
        })
    }

    pub fn step_state(&self, id: &StepId) -> Option<StepState> {
        self.run.as_ref().and_then(|run| {
            run.steps
                .iter()
                .find(|row| row.phase == Phase::Main && row.id == *id)
                .map(|row| row.state)
        })
    }

    pub fn target_project(&self) -> Option<ProjectId> {
        self.open
            .as_ref()
            .map(|(project, _)| *project)
            .or(self.project)
            .or_else(|| self.projects.first().map(|(id, _)| *id))
    }

    pub fn target_project_known(&self) -> bool {
        self.target_project().is_some()
    }

    pub fn site_name(&self, site: SiteId) -> String {
        self.sites.iter().find(|(id, _)| *id == site).map_or_else(
            || format!("site {}", site.0),
            |(_, name)| clean(name, NAME_CAP),
        )
    }

    pub fn run_row(&self, id: &StepId) -> Option<&RunStepRow> {
        self.run.as_ref().and_then(|run| {
            run.steps
                .iter()
                .find(|row| row.phase == Phase::Main && row.id == *id)
        })
    }

    pub fn previous_step(&self, id: &StepId) -> Option<StepId> {
        let steps = &self.view.as_ref()?.steps;
        let at = steps.iter().position(|step| step.id == *id)?;
        at.checked_sub(1).map(|before| steps[before].id.clone())
    }

    pub fn selected_step(&self) -> Option<usize> {
        let view = self.view.as_ref()?;
        if let Some(index) = self.step.filter(|index| *index < view.steps.len()) {
            return Some(index);
        }
        let hot = view.steps.iter().position(|step| {
            matches!(
                self.step_state(&step.id),
                Some(StepState::Waiting | StepState::Failed | StepState::Running)
            )
        });
        let agent = view
            .steps
            .iter()
            .position(|step| step.kind == StepKind::Agent);
        hot.or(agent)
            .or_else(|| (!view.steps.is_empty()).then_some(0))
    }

    pub fn shown_run(&self) -> Option<RunNo> {
        self.pick_run
            .or_else(|| self.run.as_ref().map(|run| run.summary.n))
            .or_else(|| self.runs.first().map(|run| run.n))
    }

    pub fn drafted_by(row: &WorkflowRow) -> Option<SessionId> {
        match row.by {
            WfBy::Session(session) => Some(session),
            WfBy::You | WfBy::Workflow(_) | WfBy::Device(_) => None,
        }
    }
}

pub fn show(ui: &mut Ui, state: &mut AutomationsState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let now_f = ui.input(|input| input.time);
    state.project = cx.project;
    state.drive(now_f, port);
    state.follow_form();
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }
    if let Some(text) = state.to_copy.take() {
        ui.ctx().copy_text(text);
    }

    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, theme.colors.bg);
    let view = ui.interact(full, ui.scope_id().with("automations.view"), Sense::hover());
    ui.ctx().accesskit_node_builder(view.id, |node| {
        node.set_author_id("automations.view");
        node.set_label("Automations view");
        node.set_description(VIEW_NOTE);
        node.set_class_name(VIEW_ONLY_CLASS);
    });
    let mut todo = match state.page {
        Page::Home => home::show(ui, state, &theme, full),
        Page::Editor => editor::show(ui, state, &theme, full),
    };
    todo.extend(dialogs::show(ui, state, &theme));
    for action in todo {
        state.run(port, cx, action);
    }
    ui.advance_cursor_after_rect(full);
}

fn child(ui: &mut Ui, rect: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.shrink_clip_rect(rect);
    child
}
