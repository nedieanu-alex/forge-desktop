use std::collections::HashMap;

use forge_auto::form::{
    BodyDoc, CmdDoc, Doc, Lost, RollbackDoc, StepDoc, TouchesDoc, TriggerDoc, has_comments,
};
use forge_auto::templates::{self, Values};
use forge_auto::{ValidateCtx, validate};
use forge_core::ipc_seo::{SeoCall, SeoReply};
use forge_core::ipc_workflow::{
    Phase, ProblemRow, StepId, StepState, ValidationView, WorkflowCall, WorkflowSlug,
};

use super::{AutomationsState, Dialog, Mode, NEW_AUTOMATION, Page, Pending, Target, sample};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};

pub const STEP_KINDS: [(&str, &str); 12] = [
    ("script", "Run a command"),
    ("agent", "Ask an agent"),
    ("gate", "Ask me"),
    ("merge", "Merge a branch"),
    ("tag", "Add a git tag"),
    ("push", "Push to a remote"),
    ("branch", "Start a branch"),
    ("back", "Go back to my branch"),
    ("deploy", "Deploy"),
    ("browser", "Check pages"),
    ("seo", "Audit a site"),
    ("do", "Do a Forge action"),
];

#[derive(Clone, Debug)]
pub(crate) struct Removed {
    at: usize,
    step: StepDoc,
    rollback: Option<RollbackDoc>,
    touches: TouchesDoc,
}

#[derive(Debug, Default)]
pub(crate) struct Form {
    pub(crate) doc: Option<Doc>,
    from: String,
    pub(crate) error: Option<String>,
    pub(crate) lost: Lost,
    lost_from: String,
    original: Option<Doc>,
    written: String,
    pub(crate) removed: Vec<Removed>,
    pub(crate) template: Option<(String, Values)>,
    pub(crate) buffers: HashMap<String, String>,
    pub(crate) check: Option<(String, ValidationView)>,
    pub(crate) scroll_to_step: bool,
}

impl Form {
    pub(crate) fn restored(template: Option<(String, Values)>) -> Form {
        Form {
            template,
            ..Form::default()
        }
    }

    pub(crate) fn template_parked(&self) -> Option<(String, Values)> {
        self.template.clone()
    }

    pub(crate) fn wrote(&self, text: &str) -> bool {
        self.written == text
    }

    pub(crate) fn problems_for(&self, text: &str) -> &[ProblemRow] {
        match &self.check {
            Some((checked, view)) if checked == text => &view.problems,
            _ => &[],
        }
    }

    fn read(&mut self, text: &str) {
        self.from = text.to_owned();
        self.buffers.clear();
        if text.is_empty() {
            self.doc = None;
            self.error = None;
            return;
        }
        match Doc::read(text) {
            Ok((doc, _)) => {
                self.doc = Some(doc);
                self.error = None;
            }
            Err(err) => {
                self.doc = None;
                self.error = Some(err);
            }
        }
    }

    fn read_original(&mut self, original: &str) {
        self.lost_from = original.to_owned();
        let read = Doc::read(original).ok();
        self.lost = Lost {
            comments: has_comments(original),
            keys: read
                .as_ref()
                .map(|(_, keys)| keys.clone())
                .unwrap_or_default(),
        };
        self.original = read.map(|(doc, _)| doc);
    }
}

fn step_body(kind: &str) -> BodyDoc {
    match kind {
        "agent" => BodyDoc::Agent {
            prompt: String::new(),
            mode: String::new(),
            engine: String::new(),
            model: String::new(),
            effort: String::new(),
        },
        "gate" => BodyDoc::Gate {
            message: "Look at what happened so far, then approve.".to_owned(),
        },
        "merge" => BodyDoc::Merge {
            from: String::new(),
            into: "main".to_owned(),
        },
        "tag" => BodyDoc::Tag { tag: String::new() },
        "branch" => BodyDoc::Branch {
            name: String::new(),
            from: "main".to_owned(),
        },
        "back" => BodyDoc::Back,
        "push" => BodyDoc::Push {
            remote: "origin".to_owned(),
            refs: Vec::new(),
        },
        "deploy" => BodyDoc::Deploy {
            how: forge_auto::form::DeployDoc::Run {
                cmd: CmdDoc::Argv(Vec::new()),
                cwd: String::new(),
            },
            health: None,
        },
        "browser" => BodyDoc::Browser {
            server: "web".to_owned(),
            pages: vec!["/".to_owned()],
            contains: Vec::new(),
            console_errors: String::new(),
        },
        "seo" => BodyDoc::Seo {
            site: String::new(),
            max_errors: String::new(),
        },
        "do" => BodyDoc::Do {
            action: String::new(),
            input: String::new(),
        },
        _ => BodyDoc::Script {
            cmd: CmdDoc::Argv(Vec::new()),
            cwd: String::new(),
            class: String::new(),
        },
    }
}

fn stem(kind: &str) -> &str {
    match kind {
        "script" => "command",
        "agent" => "agent",
        "gate" => "approve",
        other => other,
    }
}

pub(crate) fn slug_from(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if out.len() >= 40 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "automation".to_owned()
    } else {
        out.to_owned()
    }
}

impl AutomationsState {
    pub(super) fn follow_form(&mut self) {
        if self.form.from != self.yaml.text
            || (self.form.doc.is_none() && self.form.error.is_none() && !self.yaml.text.is_empty())
        {
            let text = self.yaml.text.clone();
            self.form.read(&text);
        }
        if self.form.lost_from != self.yaml.original {
            let original = self.yaml.original.clone();
            self.form.read_original(&original);
        }
        if self.sample {
            self.check_locally();
            if let Some((run, step)) = self.tail_wanted()
                && self
                    .tail
                    .as_ref()
                    .is_none_or(|(n, id, _)| *n != run || *id != step)
            {
                let text = sample::log(&step).text;
                self.tail = Some((run, step, text));
            }
        }
    }

    pub(crate) fn free_slug(&self, wanted: &str) -> String {
        let project = self.target_project();
        let taken = |slug: &str| {
            self.entries
                .iter()
                .any(|entry| Some(entry.project) == project && entry.row.slug.as_str() == slug)
        };
        if !taken(wanted) {
            return wanted.to_owned();
        }
        (2..)
            .map(|n| format!("{wanted}-{n}"))
            .find(|slug| !taken(slug))
            .unwrap_or_else(|| wanted.to_owned())
    }

    fn check_slug(&self) -> Option<WorkflowSlug> {
        if self.yaml.new {
            WorkflowSlug::try_from(self.yaml.slug.trim()).ok()
        } else {
            self.open.as_ref().map(|(_, slug)| slug.clone())
        }
    }

    fn check_locally(&mut self) {
        if self.page != Page::Editor || self.yaml.text.is_empty() {
            return;
        }
        if self
            .form
            .check
            .as_ref()
            .is_some_and(|(text, _)| *text == self.yaml.text)
        {
            return;
        }
        let (Some(project), Some(slug)) = (self.target_project(), self.check_slug()) else {
            return;
        };
        let projects: Vec<_> = self.projects.iter().map(|(id, _)| *id).collect();
        let sites: Vec<_> = self.sites.iter().map(|(id, _)| *id).collect();
        let ctx = ValidateCtx {
            own: project,
            projects: &projects,
            sites: &sites,
        };
        let problems: Vec<ProblemRow> = match validate(&self.yaml.text, &slug, &ctx) {
            Ok(_) => Vec::new(),
            Err(problems) => problems
                .into_iter()
                .map(|problem| ProblemRow {
                    path: problem.path,
                    why: problem.why,
                })
                .collect(),
        };
        let view = ValidationView {
            ok: problems.is_empty(),
            class: None,
            touches: None,
            problems,
            warnings: Vec::new(),
            hash: String::new(),
        };
        self.form.check = Some((self.yaml.text.clone(), view));
    }

    pub(super) fn drive_check(&mut self, port: &mut dyn AgentPort) {
        if self.page != Page::Editor || self.mode == Mode::Yaml {
            return;
        }
        if !self.asked_sites {
            self.asked_sites = true;
            let id = port.seo(SeoCall::Sites);
            self.pending.push((id, Pending::Sites));
        }
        if self.yaml.text.is_empty()
            || self.waiting(|kind| matches!(kind, Pending::Check(_)))
            || self
                .form
                .check
                .as_ref()
                .is_some_and(|(text, _)| *text == self.yaml.text)
        {
            return;
        }
        if self.open.is_some() && !self.yaml.new && self.view.is_none() {
            return;
        }
        let Some(project) = self.target_project() else {
            return;
        };
        let yaml = self.yaml.text.clone();
        self.issue(
            port,
            WorkflowCall::Validate {
                project,
                yaml: yaml.clone(),
            },
            Pending::Check(yaml),
        );
    }

    pub(super) fn drive_editor(&mut self, port: &mut dyn AgentPort, of: &Target) {
        if self.page != Page::Editor || self.waiting(|kind| matches!(kind, Pending::Tail { .. })) {
            return;
        }
        let Some((run, step)) = self.tail_wanted() else {
            return;
        };
        if self
            .tail
            .as_ref()
            .is_some_and(|(n, id, _)| *n == run && *id == step)
        {
            return;
        }
        let (project, workflow) = of.clone();
        self.issue(
            port,
            WorkflowCall::Run {
                project,
                workflow,
                run: Some(run),
                step: Some(step.clone()),
                cursor: None,
            },
            Pending::Tail {
                of: of.clone(),
                run,
                step,
            },
        );
    }

    pub(crate) fn tail_wanted(&self) -> Option<(forge_core::ipc_workflow::RunNo, StepId)> {
        let run = self.run.as_ref()?;
        let id = self.selected_step_id()?;
        let row = run
            .steps
            .iter()
            .find(|row| row.phase == Phase::Main && row.id == id)?;
        (!matches!(row.state, StepState::Pending | StepState::Skipped))
            .then_some((run.summary.n, id))
    }

    pub(crate) fn apply_sites(&mut self, id: PortCommandId, outcome: &PortOutcome) -> bool {
        let Some(at) = self
            .pending
            .iter()
            .position(|(cmd, kind)| *cmd == id && *kind == Pending::Sites)
        else {
            return false;
        };
        self.pending.remove(at);
        if let PortOutcome::Seo {
            reply: SeoReply::Sites { rows, .. },
            ..
        } = outcome
        {
            self.sites = rows.iter().map(|row| (row.id, row.name.clone())).collect();
            self.form.check = None;
        }
        true
    }

    pub fn selected_step_id(&self) -> Option<StepId> {
        if self.trigger_pick {
            return None;
        }
        let doc = self.form.doc.as_ref()?;
        let step = doc.steps.get(self.selected_step()?)?;
        StepId::try_from(step.id.as_str()).ok()
    }

    pub(crate) fn commit(&mut self, mut doc: Doc) {
        if self.form.doc.as_ref() == Some(&doc) {
            return;
        }
        doc.link();
        if self.yaml.new {
            let old = self.form.doc.as_ref().map(|doc| doc.name.clone());
            if let Some(old) = old
                && old != doc.name
                && self.yaml.slug == self.free_slug(&slug_from(&old))
            {
                self.yaml.slug = self.free_slug(&slug_from(&doc.name));
            }
        }
        let text = if !self.yaml.new && self.form.original.as_ref() == Some(&doc) {
            self.yaml.original.clone()
        } else {
            doc.to_yaml()
        };
        self.form.written.clone_from(&text);
        self.form.from.clone_from(&text);
        self.form.doc = Some(doc);
        self.form.error = None;
        self.yaml.text = text;
        self.yaml.validation = None;
        self.yaml.error = None;
    }

    fn start_new(&mut self, doc: &Doc, slug: &str) {
        let text = doc.to_yaml();
        let slug = self.free_slug(slug);
        self.open_new(&text, &slug);
        self.follow_form();
        self.form.written = text;
        self.page = Page::Editor;
        self.mode = Mode::Flow;
    }

    pub(super) fn new_automation(&mut self) {
        let doc = Doc {
            name: NEW_AUTOMATION.to_owned(),
            triggers: vec![TriggerDoc::Manual],
            ..Doc::default()
        };
        self.start_new(&doc, &slug_from(NEW_AUTOMATION));
        self.trigger_pick = true;
    }

    pub(super) fn open_template(&mut self, id: &str) {
        let Some(template) = templates::find(id) else {
            return;
        };
        let mut values = template.defaults();
        if let [(site, _)] = self.sites.as_slice() {
            for need in template.needs {
                if need.kind == templates::NeedKind::Site {
                    values.insert(need.key.to_owned(), site.0.to_string());
                }
            }
        }
        let doc = match template.render(&values) {
            Ok(doc) => doc,
            Err(err) => {
                self.toast(
                    crate::shell::ToastTone::Refused,
                    "Could not open the template",
                    err,
                );
                return;
            }
        };
        self.start_new(&doc, template.id);
        self.form.template = Some((template.id.to_owned(), values));
    }

    pub(crate) fn set_need(&mut self, key: &str, value: String) {
        let Some((id, old)) = self.form.template.clone() else {
            return;
        };
        let (Some(template), Some(mut doc)) = (templates::find(&id), self.form.doc.clone()) else {
            return;
        };
        let mut new = old.clone();
        new.insert(key.to_owned(), value);
        if template.refill(&mut doc, &old, &new).is_ok() {
            self.form.template = Some((id, new));
            self.form.buffers.retain(|key, _| key.starts_with("need:"));
            self.commit(doc);
        }
    }

    pub(super) fn add_step(&mut self, at: usize, kind: &str) {
        let Some(mut doc) = self.form.doc.clone() else {
            return;
        };
        let at = doc.add_step(at, stem(kind), step_body(kind));
        self.form.buffers.clear();
        self.commit(doc);
        self.step = Some(at);
        self.trigger_pick = false;
        self.form.scroll_to_step = true;
    }

    pub(super) fn move_step(&mut self, from: usize, to: usize) {
        let Some(mut doc) = self.form.doc.clone() else {
            return;
        };
        if doc.move_step(from, to) {
            self.form.buffers.clear();
            self.commit(doc);
            self.step = Some(to);
        }
    }

    pub(super) fn remove_step(&mut self, at: usize) {
        let Some(mut doc) = self.form.doc.clone() else {
            return;
        };
        let rollback = doc.rollback.clone();
        let touches = doc.touches.clone();
        let Some(step) = doc.remove_step(at) else {
            return;
        };
        self.form.removed.push(Removed {
            at,
            step,
            rollback,
            touches,
        });
        self.form.buffers.clear();
        self.step = (!doc.steps.is_empty()).then(|| at.min(doc.steps.len() - 1));
        self.commit(doc);
    }

    pub(crate) fn removed_title(&self) -> Option<String> {
        self.form
            .removed
            .last()
            .map(|removed| super::look::step_title(&removed.step))
    }

    pub(super) fn undo_remove(&mut self) {
        let Some(mut doc) = self.form.doc.clone() else {
            return;
        };
        let Some(removed) = self.form.removed.pop() else {
            return;
        };
        let at = removed.at.min(doc.steps.len());
        doc.steps.insert(at, removed.step);
        if removed.rollback.is_some() {
            doc.rollback = removed.rollback;
        }
        for server in removed.touches.servers {
            if doc.server(&server.name).is_none() {
                doc.touches.servers.push(server);
            }
        }
        for site in removed.touches.sites {
            if !doc.touches.sites.contains(&site) {
                doc.touches.sites.push(site);
            }
        }
        for name in removed.touches.vault {
            if !doc.touches.vault.contains(&name) {
                doc.touches.vault.push(name);
            }
        }
        self.form.buffers.clear();
        self.commit(doc);
        self.step = Some(at);
        self.trigger_pick = false;
    }

    pub(super) fn save_from_editor(&mut self, port: &mut dyn AgentPort) {
        if self.form.lost.any() && self.form.wrote(&self.yaml.text) {
            self.dialog = Some(Dialog::Lost);
            return;
        }
        self.save_now(port);
    }

    pub(super) fn save_now(&mut self, port: &mut dyn AgentPort) {
        if self.sample {
            return;
        }
        self.yaml_save(port);
    }

    pub(super) fn revert(&mut self) {
        self.form.removed.clear();
        self.form.buffers.clear();
        if self.yaml.new {
            self.yaml = super::YamlEdit::default();
            self.form = Form::default();
            self.page = Page::Home;
            return;
        }
        self.form.template = None;
        self.yaml = super::YamlEdit::default();
        if self.sample {
            if let Some((_, slug)) = &self.open {
                self.view = sample::view(slug.as_str());
            }
            self.sync_yaml();
        } else if self.view.is_some() {
            self.sync_yaml();
            self.dirty_view = true;
        } else {
            self.dirty_view = true;
        }
    }

    pub(super) fn pick_problem_step(&mut self) {
        if self.step.is_some() || self.trigger_pick {
            return;
        }
        let Some(problem) = self
            .view
            .as_ref()
            .and_then(|view| view.problems.first().or(view.row.problem.as_ref()))
        else {
            return;
        };
        if let Some(index) = problem
            .path
            .strip_prefix("steps[")
            .and_then(|rest| rest.split_once(']'))
            .and_then(|(index, _)| index.parse::<usize>().ok())
        {
            self.step = Some(index);
            self.form.scroll_to_step = true;
        } else if problem.path.starts_with("triggers") {
            self.trigger_pick = true;
        }
    }
}
