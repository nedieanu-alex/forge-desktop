use std::collections::BTreeMap;

use forge_core::ipc_workflow::{
    DRAFT_TEXT_MAX, WorkflowCall, WorkflowRefusal, WorkflowReply, WorkflowSlug,
};
use forge_core::surface::SurfaceErrorCode;

use super::{
    AutomationsState, Dialog, Do, ERROR_CAP, Entry, HookTokenBox, InputField, LOG_CAP, LogView,
    Mode, NEEDS_PROJECT, Page, Pending, STALE_RUN, Target, YamlEdit, cap, clean, refusal_text,
    sample,
};
use crate::agent::port::refusal_code;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::settings::Cx;
use crate::shell::{Goto, ToastTone};
use forge_core::ipc_workflow::{RunNo, StepId, ValidationView};

const MISMATCH: &str = "the daemon answered with something else";

struct Failure {
    text: String,
    refusal: Option<WorkflowRefusal>,
    stale: bool,
}

fn reply_of(result: &Result<PortOutcome, String>) -> Result<WorkflowReply, Failure> {
    match result {
        Ok(PortOutcome::Workflow { reply, .. }) => match reply.as_ref() {
            WorkflowReply::Refused(refusal) => Err(Failure {
                text: refusal_text(refusal),
                stale: matches!(refusal, WorkflowRefusal::Stale { .. }),
                refusal: Some(refusal.clone()),
            }),
            other => Ok(other.clone()),
        },
        Ok(_) => Err(Failure {
            text: MISMATCH.to_owned(),
            refusal: None,
            stale: false,
        }),
        Err(message) => Err(Failure {
            text: message.clone(),
            refusal: None,
            stale: refusal_code(message) == Some(SurfaceErrorCode::Stale),
        }),
    }
}

impl AutomationsState {
    pub(super) fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        if let Ok(outcome) = result
            && self.apply_sites(id, outcome)
        {
            return;
        }
        let Some(at) = self.pending.iter().position(|(cmd, _)| *cmd == id) else {
            return;
        };
        let (_, kind) = self.pending.remove(at);
        if self.is_stale(&kind) {
            return;
        }
        match reply_of(result) {
            Ok(reply) => self.succeeded(kind, reply),
            Err(failure) => self.failed(kind, failure),
        }
    }

    fn is_stale(&self, kind: &Pending) -> bool {
        match kind {
            Pending::Show(of) | Pending::Runs { of, .. } | Pending::Tail { of, .. } => {
                self.open.as_ref() != Some(of)
            }
            Pending::Run { of, pick } => self.open.as_ref() != Some(of) || self.pick_run != *pick,
            _ => false,
        }
    }

    fn failed(&mut self, kind: Pending, failure: Failure) {
        let message = cap(&failure.text, ERROR_CAP);
        match kind {
            Pending::List(_) => {
                self.beside.insert("list".to_owned(), message);
            }
            Pending::Show(_) => {
                if matches!(failure.refusal, Some(WorkflowRefusal::NotFound { .. })) {
                    self.open = None;
                    self.view = None;
                    self.mark_list();
                }
                self.beside.insert("view".to_owned(), message);
            }
            Pending::Runs { .. } => {
                self.beside.insert("runs".to_owned(), message);
            }
            Pending::Run { .. } => {
                self.beside.insert("run".to_owned(), message);
            }
            Pending::Log(..) => {
                if let Some(Dialog::Log(log)) = &mut self.dialog {
                    log.loading = false;
                }
                self.beside.insert("log".to_owned(), message);
            }
            Pending::Validate => self.yaml.error = Some(message),
            Pending::Check(text) => {
                let view = ValidationView {
                    ok: true,
                    class: None,
                    touches: None,
                    problems: Vec::new(),
                    warnings: Vec::new(),
                    hash: String::new(),
                };
                self.form.check = Some((text, view));
            }
            Pending::Tail { run, step, .. } => self.tail = Some((run, step, String::new())),
            Pending::Sites => {}
            Pending::Save { .. } => {
                self.yaml.stale = failure.stale;
                self.yaml.error = Some(message);
            }
            Pending::Draft => self.toast(ToastTone::Refused, "Could not start the draft", message),
            Pending::Enable => {
                if failure.stale {
                    self.dirty_view = true;
                }
                if let Some(Dialog::TurnOn { error, .. }) = &mut self.dialog {
                    *error = Some(message);
                } else {
                    self.toast(ToastTone::Refused, "Could not turn it on", message);
                }
            }
            Pending::Disable => self.toast(ToastTone::Refused, "Could not turn it off", message),
            Pending::Start => {
                if matches!(failure.refusal, Some(WorkflowRefusal::Busy { .. })) {
                    self.mark_all_dirty();
                }
                let message = if failure.stale {
                    self.mark_all_dirty();
                    STALE_RUN.to_owned()
                } else {
                    message
                };
                if let Some(Dialog::Inputs { error, .. }) = &mut self.dialog {
                    *error = Some(message);
                } else {
                    self.toast(ToastTone::Refused, "Could not start the run", message);
                }
            }
            Pending::Stop => self.toast(ToastTone::Refused, "Could not stop the run", message),
            Pending::Gate(_) => {
                self.mark_all_dirty();
                self.toast(ToastTone::Refused, "The gate was not decided", message);
            }
            Pending::Delete(_) => self.toast(ToastTone::Refused, "Could not delete it", message),
        }
    }

    fn mark_list(&mut self) {
        self.dirty_list = true;
    }

    fn succeeded(&mut self, kind: Pending, reply: WorkflowReply) {
        match (kind, reply) {
            (Pending::List(project), WorkflowReply::List { rows }) => {
                self.beside.remove("list");
                self.loaded = true;
                self.entries.retain(|entry| entry.project != project);
                self.entries
                    .extend(rows.into_iter().map(|row| Entry { project, row }));
                self.list_rev += 1;
                self.settle_open(project);
            }
            (Pending::Show(_), WorkflowReply::Show(view)) => {
                self.beside.remove("view");
                self.view = Some(*view);
                self.sync_yaml();
                self.pick_problem_step();
            }
            (Pending::Runs { append, .. }, WorkflowReply::Runs(page)) => {
                self.beside.remove("runs");
                if !append {
                    self.runs.clear();
                }
                self.runs.extend(page.rows);
                self.runs
                    .truncate(forge_core::ipc_workflow::RUNS_KEPT as usize);
                self.runs_more = page.more;
            }
            (Pending::Run { .. }, WorkflowReply::Run(view)) => {
                self.beside.remove("run");
                self.run = Some(*view);
            }
            (Pending::Log(step, append, _), WorkflowReply::Run(view)) => {
                self.beside.remove("log");
                let page = view.log;
                if let Some(Dialog::Log(log)) = &mut self.dialog
                    && log.step == step
                    && log.of.is_some()
                {
                    log.loading = false;
                    if let Some(page) = page {
                        if !append {
                            log.text.clear();
                        }
                        log.text.push_str(&page.text);
                        log.text = tail(&log.text);
                        log.more = page.more;
                    }
                }
            }
            (Pending::Check(text), WorkflowReply::Validated(view)) => {
                self.form.check = Some((text, view));
            }
            (Pending::Tail { run, step, .. }, WorkflowReply::Run(view)) => {
                let text = view.log.map(|page| tail(&page.text)).unwrap_or_default();
                self.tail = Some((run, step, text));
            }
            (Pending::Validate, WorkflowReply::Validated(view)) => {
                self.yaml.error = None;
                self.yaml.validation = Some(view);
            }
            (Pending::Save { slug }, WorkflowReply::Saved { row }) => {
                self.yaml.error = None;
                self.yaml.stale = false;
                self.yaml.validation = None;
                self.yaml.original.clone_from(&self.yaml.text);
                self.yaml.new = false;
                self.yaml.base_hash = Some(row.hash.clone());
                self.form.removed.clear();
                self.form.template = None;
                self.mark_all_dirty();
                if let Some(project) = self
                    .open
                    .as_ref()
                    .map(|(project, _)| *project)
                    .or(self.project)
                {
                    self.open = Some((project, slug.clone()));
                }
                self.toast(
                    ToastTone::Changed,
                    "Saved",
                    format!("{} \u{b7} off until you turn it on", clean(&row.name, 60)),
                );
            }
            (Pending::Draft, WorkflowReply::Drafted { card }) => {
                self.describe.clear();
                self.last_draft = Some(card);
                self.toast(
                    ToastTone::Changed,
                    "Drafting your automation",
                    format!(
                        "session #{} \u{b7} the draft stays off until you turn it on",
                        card.0
                    ),
                );
            }
            (Pending::Enable, WorkflowReply::Enabled { row, hook_token }) => {
                self.mark_all_dirty();
                self.dialog = hook_token.map(|token| Dialog::Token(HookTokenBox(token)));
                self.toast(
                    ToastTone::Changed,
                    "Turned on",
                    format!(
                        "{} \u{b7} this exact content is approved",
                        clean(&row.name, 60)
                    ),
                );
            }
            (Pending::Disable, WorkflowReply::Disabled { row }) => {
                self.mark_all_dirty();
                self.toast(ToastTone::Changed, "Turned off", clean(&row.name, 60));
            }
            (Pending::Start, WorkflowReply::Started { run }) => {
                if matches!(self.dialog, Some(Dialog::Inputs { .. })) {
                    self.dialog = None;
                }
                self.pick_run = None;
                self.mark_all_dirty();
                self.toast(ToastTone::Changed, "Run started", format!("run #{}", run.0));
            }
            (Pending::Stop, WorkflowReply::Stopped { run }) => {
                self.dialog = None;
                self.mark_all_dirty();
                self.toast(ToastTone::Changed, "Run stopped", format!("run #{}", run.0));
            }
            (Pending::Gate(_), WorkflowReply::GateDecided { run, pass, .. }) => {
                self.mark_all_dirty();
                self.toast(
                    ToastTone::Changed,
                    if pass { "Gate passed" } else { "Gate failed" },
                    format!("run #{}", run.0),
                );
            }
            (Pending::Delete(slug), WorkflowReply::Deleted { runs }) => {
                self.dialog = None;
                if self.open.as_ref().map(|(_, open)| open) == Some(&slug) {
                    self.page = Page::Home;
                    self.yaml = YamlEdit::default();
                    self.open = None;
                    self.view = None;
                    self.run = None;
                    self.runs.clear();
                }
                self.mark_list();
                self.toast(
                    ToastTone::Changed,
                    "Automation deleted",
                    format!(
                        "{slug} and {}",
                        crate::copy::plural(runs as usize, "run", "runs")
                    ),
                );
            }
            _ => {
                self.beside.insert("list".to_owned(), MISMATCH.to_owned());
            }
        }
    }

    fn settle_open(&mut self, listed: forge_core::ProjectId) {
        let gone = self.open.as_ref().is_some_and(|(project, slug)| {
            *project == listed
                && !self
                    .entries
                    .iter()
                    .any(|entry| entry.project == *project && entry.row.slug == *slug)
        });
        if gone && !self.yaml.edited() {
            self.open = None;
            self.view = None;
            self.run = None;
            self.runs.clear();
            self.page = Page::Home;
        }
    }

    fn leaves_edits(&self, action: &Do) -> bool {
        if !self.yaml.edited() {
            return false;
        }
        let stays = |project, slug: &WorkflowSlug| {
            self.view.is_some() && self.open.as_ref() == Some(&(project, slug.clone()))
        };
        match action {
            Do::NewOpen | Do::Template(_) => true,
            Do::Select(project, slug)
            | Do::Review(project, slug)
            | Do::TurnOnOpen { project, slug, .. } => !stays(*project, slug),
            _ => false,
        }
    }

    pub(super) fn open_new(&mut self, text: &str, slug: &str) {
        self.open = None;
        self.view = None;
        self.run = None;
        self.runs.clear();
        self.step = None;
        self.trigger_pick = false;
        self.tail = None;
        self.form = super::edit::Form::default();
        self.mode = Mode::Flow;
        self.page = Page::Editor;
        self.yaml = YamlEdit {
            text: text.to_owned(),
            slug: slug.to_owned(),
            seed: (text.to_owned(), slug.to_owned()),
            new: true,
            ..YamlEdit::default()
        };
    }

    pub(super) fn run(&mut self, port: &mut dyn AgentPort, cx: &mut Cx<'_>, action: Do) {
        if self.leaves_edits(&action) {
            self.dialog = Some(Dialog::Discard {
                then: Box::new(action),
            });
            return;
        }
        match action {
            Do::DiscardConfirm => {
                if let Some(Dialog::Discard { then }) = self.dialog.take() {
                    self.yaml = YamlEdit::default();
                    self.run(port, cx, *then);
                }
            }
            Do::Select(project, slug) => {
                self.yaml.new = false;
                self.select(project, slug);
                self.page = Page::Editor;
                self.mode = Mode::Flow;
                self.pick_problem_step();
            }
            Do::Home => {
                self.page = Page::Home;
                if matches!(self.dialog, Some(Dialog::Log(_))) {
                    self.dialog = None;
                }
            }
            Do::ShowTemplates => {
                self.page = Page::Home;
                self.scroll_templates = true;
            }
            Do::OpenNew => {
                self.page = Page::Editor;
            }
            Do::SetMode(Mode::Flow) => self.mode = Mode::Flow,
            Do::SetMode(mode) => {
                self.mode = mode;
                self.sync_yaml();
            }
            Do::Pick(index) => {
                self.step = Some(index);
                self.trigger_pick = false;
                self.form.buffers.clear();
            }
            Do::PickTrigger => {
                self.trigger_pick = true;
                self.step = None;
                self.form.buffers.clear();
            }
            Do::PickRun(run) => {
                self.pick_run = Some(run);
                self.run = None;
                self.tail = None;
                self.dirty_run = true;
            }
            Do::RunsMore => {
                if self.waiting(|kind| matches!(kind, Pending::Runs { append: true, .. })) {
                    return;
                }
                if let (Some((project, slug)), Some(cursor)) = (self.open.clone(), self.runs_more) {
                    self.issue(
                        port,
                        WorkflowCall::Runs {
                            project,
                            workflow: slug.clone(),
                            cursor: Some(cursor),
                        },
                        Pending::Runs {
                            append: true,
                            of: (project, slug),
                        },
                    );
                }
            }
            Do::NewOpen => self.new_automation(),
            Do::Template(id) => self.open_template(id),
            Do::AddStep(at, kind) => self.add_step(at, kind),
            Do::MoveStep(from, to) => self.move_step(from, to),
            Do::RemoveStep(at) => self.remove_step(at),
            Do::UndoRemove => self.undo_remove(),
            Do::Save => self.save_from_editor(port),
            Do::SaveAnyway => {
                self.dialog = None;
                self.save_now(port);
            }
            Do::Revert => self.revert(),
            Do::TouchesOpen => self.dialog = Some(Dialog::Touches),
            Do::Describe => self.describe_submit(port),
            Do::OpenSession(session) => *cx.goto = Some(Goto::Session(session)),
            Do::RunNow => {
                if let Some(of) = self.open.clone() {
                    let inputs = self
                        .view
                        .as_ref()
                        .map(|view| view.inputs.clone())
                        .unwrap_or_default();
                    let hash = self.seen_hash();
                    self.start(port, of, inputs, hash);
                }
            }
            Do::RunRow(of) => {
                if let Some(entry) = self.entry_of(&of) {
                    let inputs = entry.row.inputs.clone();
                    let hash = Some(entry.row.hash.clone());
                    self.start(port, of, inputs, hash);
                }
            }
            Do::StartSubmit => self.start_submit(port),
            Do::StopAsk(of, run) => self.dialog = Some(Dialog::Stop { of, run }),
            Do::StopConfirm => {
                if let Some(Dialog::Stop { of, run }) = self.dialog.clone() {
                    let (project, workflow) = of;
                    self.issue(
                        port,
                        WorkflowCall::Stop {
                            project,
                            workflow,
                            run,
                        },
                        Pending::Stop,
                    );
                }
            }
            Do::GatePass(step) => self.decide_open(port, step, true),
            Do::GateFail(step) => self.decide_open(port, step, false),
            Do::Decide {
                of,
                run,
                step,
                pass,
            } => self.decide(port, of, run, step, pass),
            Do::Notes { of, run, step } => {
                let title = self
                    .entry_of(&of)
                    .map(|entry| clean(&entry.row.name, 60))
                    .unwrap_or_default();
                self.open_log(port, of, run, step, title);
            }
            Do::ReadNotes(step) | Do::LogOpen(step) => {
                let title = self.step_name(&step);
                if let (Some(of), Some(run)) = (
                    self.open.clone(),
                    self.run.as_ref().map(|run| run.summary.n),
                ) {
                    self.open_log(port, of, run, step, title);
                }
            }
            Do::LogMore => {
                if let Some(Dialog::Log(log)) = &mut self.dialog
                    && let (Some(cursor), Some(of), Some(run)) = (log.more, log.of.clone(), log.run)
                {
                    log.loading = true;
                    let step = log.step.clone();
                    self.read_log(port, of, run, step, Some(cursor));
                }
            }
            Do::TurnOnOpen {
                project,
                slug,
                rotate,
            } => {
                self.select(project, slug);
                self.dialog = Some(Dialog::TurnOn {
                    rotate,
                    error: None,
                });
            }
            Do::TurnOnConfirm => self.turn_on(port),
            Do::TurnOffRow((project, slug)) => {
                self.issue(
                    port,
                    WorkflowCall::Disable {
                        project,
                        workflow: slug,
                    },
                    Pending::Disable,
                );
            }
            Do::TurnOff => {
                if let Some((project, slug)) = self.open.clone() {
                    self.issue(
                        port,
                        WorkflowCall::Disable {
                            project,
                            workflow: slug,
                        },
                        Pending::Disable,
                    );
                }
            }
            Do::DeleteAsk => self.dialog = Some(Dialog::Delete),
            Do::DeleteConfirm => {
                if let Some((project, slug)) = self.open.clone() {
                    self.issue(
                        port,
                        WorkflowCall::Delete {
                            project,
                            workflow: slug.clone(),
                        },
                        Pending::Delete(slug),
                    );
                }
            }
            Do::DialogCancel => self.dialog = None,
            Do::TokenCopy => {
                if let Some(Dialog::Token(token)) = &self.dialog {
                    self.to_copy = Some(token.0.expose().to_owned());
                }
            }
            Do::YamlValidate => self.yaml_validate(port),
            Do::YamlSave => self.yaml_save(port),
            Do::YamlReload => {
                self.yaml = YamlEdit::default();
                self.dirty_view = true;
            }
            Do::Review(project, slug) => {
                self.select(project, slug);
                self.page = Page::Editor;
                self.mode = Mode::Yaml;
                self.sync_yaml();
            }
            Do::ClearFilter => {
                self.focus_project = None;
                self.focus_site = None;
                self.dirty_list = true;
                self.list_rev += 1;
            }
            Do::Retry => self.mark_all_dirty(),
        }
    }

    fn describe_submit(&mut self, port: &mut dyn AgentPort) {
        let text = self.describe.trim();
        let Some(project) = self.target_project() else {
            self.toast(ToastTone::Refused, "No project", NEEDS_PROJECT);
            return;
        };
        if text.is_empty() {
            return;
        }
        let text: String = text.chars().take(DRAFT_TEXT_MAX).collect();
        self.issue(port, WorkflowCall::Draft { project, text }, Pending::Draft);
    }

    fn seen_hash(&self) -> Option<String> {
        self.view
            .as_ref()
            .map(|view| view.row.hash.clone())
            .or_else(|| self.current().map(|entry| entry.row.hash.clone()))
    }

    fn entry_of(&self, of: &Target) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.project == of.0 && entry.row.slug == of.1)
    }

    fn start(
        &mut self,
        port: &mut dyn AgentPort,
        of: Target,
        inputs: Vec<(String, bool)>,
        hash: Option<String>,
    ) {
        if inputs.is_empty() {
            let (project, workflow) = of;
            self.issue(
                port,
                WorkflowCall::Start {
                    project,
                    workflow,
                    inputs: BTreeMap::new(),
                    hash,
                },
                Pending::Start,
            );
            return;
        }
        self.dialog = Some(Dialog::Inputs {
            of,
            hash,
            fields: inputs
                .into_iter()
                .map(|(name, required)| InputField {
                    name,
                    required,
                    value: String::new(),
                })
                .collect(),
            error: None,
            focused: false,
        });
    }

    fn start_submit(&mut self, port: &mut dyn AgentPort) {
        let Some(Dialog::Inputs {
            of, hash, fields, ..
        }) = self.dialog.clone()
        else {
            return;
        };
        let inputs: BTreeMap<String, String> = fields
            .into_iter()
            .filter(|field| !field.value.trim().is_empty())
            .map(|field| (field.name, field.value.trim().to_owned()))
            .collect();
        let (project, workflow) = of;
        self.issue(
            port,
            WorkflowCall::Start {
                project,
                workflow,
                inputs,
                hash,
            },
            Pending::Start,
        );
    }

    fn decide_open(&mut self, port: &mut dyn AgentPort, step: StepId, pass: bool) {
        let (Some(of), Some(run)) = (
            self.open.clone(),
            self.run.as_ref().map(|run| run.summary.n),
        ) else {
            return;
        };
        self.decide(port, of, run, step, pass);
    }

    fn decide(
        &mut self,
        port: &mut dyn AgentPort,
        of: Target,
        run: RunNo,
        step: StepId,
        pass: bool,
    ) {
        let (project, workflow) = of;
        self.issue(
            port,
            WorkflowCall::GateDecide {
                project,
                workflow,
                run,
                step,
                pass,
                note: None,
            },
            Pending::Gate(pass),
        );
    }

    fn open_log(
        &mut self,
        port: &mut dyn AgentPort,
        of: Target,
        run: RunNo,
        step: StepId,
        title: String,
    ) {
        let text = if self.sample {
            sample::log(&step).text
        } else {
            String::new()
        };
        self.dialog = Some(Dialog::Log(LogView {
            of: Some(of.clone()),
            run: Some(run),
            title,
            step: step.clone(),
            text,
            more: None,
            loading: !self.sample,
        }));
        if !self.sample {
            self.read_log(port, of, run, step, None);
        }
    }

    fn read_log(
        &mut self,
        port: &mut dyn AgentPort,
        of: Target,
        run: RunNo,
        step: StepId,
        cursor: Option<u32>,
    ) {
        let (project, workflow) = of.clone();
        self.issue(
            port,
            WorkflowCall::Run {
                project,
                workflow,
                run: Some(run),
                step: Some(step.clone()),
                cursor,
            },
            Pending::Log(step, cursor.is_some(), of),
        );
    }

    fn turn_on(&mut self, port: &mut dyn AgentPort) {
        let (Some((project, slug)), Some(view), Some(Dialog::TurnOn { rotate, .. })) =
            (self.open.clone(), self.view.as_ref(), self.dialog.clone())
        else {
            return;
        };
        let hash = view.row.hash.clone();
        self.issue(
            port,
            WorkflowCall::Enable {
                project,
                workflow: slug,
                hash,
                rotate_token: rotate,
            },
            Pending::Enable,
        );
    }

    fn yaml_validate(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.target_project() else {
            self.yaml.error = Some(NEEDS_PROJECT.to_owned());
            return;
        };
        let yaml = self.yaml.text.clone();
        self.yaml.error = None;
        self.issue(
            port,
            WorkflowCall::Validate { project, yaml },
            Pending::Validate,
        );
    }

    pub(super) fn yaml_save(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.target_project() else {
            self.yaml.error = Some(NEEDS_PROJECT.to_owned());
            return;
        };
        let slug = if self.yaml.new {
            WorkflowSlug::try_from(self.yaml.slug.trim())
        } else {
            match &self.open {
                Some((_, slug)) => Ok(slug.clone()),
                None => return,
            }
        };
        let slug = match slug {
            Ok(slug) => slug,
            Err(err) => {
                self.yaml.error = Some(err.to_string());
                return;
            }
        };
        let hash = if self.yaml.new {
            None
        } else {
            self.yaml.base_hash.clone()
        };
        let yaml = self.yaml.text.clone();
        self.yaml.error = None;
        self.issue(
            port,
            WorkflowCall::Save {
                project,
                workflow: slug.clone(),
                yaml,
                hash,
            },
            Pending::Save { slug },
        );
    }
}

fn tail(text: &str) -> String {
    if text.len() <= LOG_CAP {
        return text.to_owned();
    }
    let mut start = text.len() - LOG_CAP;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}
