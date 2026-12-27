//! The Brain page (canvas `brain/B`): what agents know about this project and about all of
//! Forge, and what changed lately.

mod list;
mod side;
pub mod words;

use std::collections::HashMap;

use egui::{Id, Rect, Ui, UiBuilder, pos2};
use forge_core::ProjectId;
use forge_core::brain::{BrainScope, LessonId, LessonKind, LessonState};
use forge_core::ipc_brain::{
    BrainCall, BrainPage, BrainReply, CHANGED_KIND, GIVEN_KIND, LEARNED_KIND, LessonDraft,
    LessonView,
};

use crate::agent::port::{
    AgentPort, PortCommandId, PortConnection, PortEvent, PortOperation, PortOutcome,
};
use crate::kit::{Block, gap};
use crate::popups::DialogChoice;
use crate::settings::Cx;
use crate::shell::{Toast, ToastTone};
use crate::theme::Theme;

/// One part of the middle column, named in the left panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Waiting,
    Kind(LessonKind),
    Asleep,
    Off,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Waiting => "Waiting for your OK",
            Section::Kind(kind) => words::kind_title(kind),
            Section::Asleep => "Asleep",
            Section::Off => "Switched off",
        }
    }

    /// The title in the narrow left panel.
    pub fn short(self) -> &'static str {
        match self {
            Section::Kind(kind) => words::kind_short(kind),
            other => other.title(),
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Section::Waiting => "waiting",
            Section::Kind(kind) => kind.word(),
            Section::Asleep => "asleep",
            Section::Off => "off",
        }
    }
}

/// The kinds a scope holds, in the order the page lists them.
pub fn kinds(scope: BrainScope) -> [LessonKind; 3] {
    match scope {
        BrainScope::Forge => [
            LessonKind::Preference,
            LessonKind::Strength,
            LessonKind::Idea,
        ],
        BrainScope::Project(_) => [LessonKind::Start, LessonKind::Trap, LessonKind::Preference],
    }
}

/// The lesson being written or changed, in place in the list.
#[derive(Debug, Clone)]
pub struct Editor {
    /// `None` is a new lesson.
    pub target: Option<LessonId>,
    pub kind: LessonKind,
    pub text: String,
    pub why: String,
    pub problem: Option<String>,
    pub sending: bool,
    pub focus: bool,
    /// The text and the reason as they were when it opened.
    was: (String, String),
}

impl Editor {
    fn new_lesson(kind: LessonKind) -> Self {
        Editor {
            target: None,
            kind,
            text: String::new(),
            why: String::new(),
            problem: None,
            sending: false,
            focus: true,
            was: Default::default(),
        }
    }

    /// Whether closing it would lose something the person typed.
    fn changed(&self) -> bool {
        self.text.trim() != self.was.0.trim() || self.why.trim() != self.was.1.trim()
    }

    fn of(view: &LessonView) -> Self {
        Editor {
            target: Some(view.lesson.id),
            kind: view.lesson.kind,
            text: view.lesson.text.clone(),
            why: view.lesson.why.clone(),
            problem: None,
            sending: false,
            focus: true,
            was: (view.lesson.text.clone(), view.lesson.why.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Do {
    Scope { forge: bool },
    Jump(Section),
    Learning(bool),
    Add,
    Edit(LessonId),
    CloseEditor,
    Save,
    Switch(LessonId, bool),
    Delete(LessonId),
    Undo(LessonId),
    Keep(LessonId),
    Refuse(LessonId),
    Export,
    AskForget,
    Retry,
}

#[derive(Default)]
pub struct BrainState {
    /// Set by the shell before the page is shown.
    pub project_name: Option<String>,
    project: Option<ProjectId>,
    forge_chosen: bool,
    page: Option<BrainPage>,
    asked: Option<(PortCommandId, BrainScope)>,
    stale: bool,
    failed: Option<String>,
    pub(crate) editor: Option<Editor>,
    calls: HashMap<PortCommandId, BrainCall>,
    forget_open: bool,
    /// What waits while the person says whether the draft may be lost.
    ask: Option<Do>,
    /// The line whose deletion waits for a yes.
    deleting: Option<LessonId>,
    export: Option<(String, String)>,
    pub(crate) jump: Option<Section>,
    notice: Option<Toast>,
    /// Bumped whenever the page or what is open on it changes, so the list lays out again.
    version: u64,
    layout: list::Layout,
    sample: bool,
    /// What was open in the projects left behind, so a switch loses no draft.
    left: HashMap<Option<ProjectId>, (bool, Option<Editor>)>,
}

impl BrainState {
    pub fn scope(&self) -> BrainScope {
        match self.project {
            Some(project) if !self.forge_chosen => BrainScope::Project(project),
            _ => BrainScope::Forge,
        }
    }

    /// The loaded page, only while it is the one for the scope on screen.
    pub(crate) fn shown(&self) -> Option<&BrainPage> {
        let scope = self.scope();
        self.page.as_ref().filter(|page| page.scope == scope)
    }

    pub fn modal_open(&self) -> bool {
        self.forget_open || self.ask.is_some() || self.deleting.is_some()
    }

    /// A page to show with no daemon, for pictures and tests.
    pub fn load_sample(&mut self, project: Option<(ProjectId, String)>, page: BrainPage) {
        self.sample = true;
        self.project = project.as_ref().map(|(id, _)| *id);
        self.project_name = project.map(|(_, name)| name);
        self.forge_chosen = page.scope == BrainScope::Forge;
        self.page = Some(page);
        self.failed = None;
        self.version += 1;
    }

    fn set_project(&mut self, project: Option<ProjectId>) {
        if self.sample || self.project == project {
            return;
        }
        let mut left = std::mem::take(&mut self.left);
        left.insert(self.project, (self.forge_chosen, self.editor.take()));
        let (forge_chosen, editor) = left.remove(&project).unwrap_or_default();
        *self = BrainState {
            project_name: self.project_name.take(),
            project,
            forge_chosen,
            editor: editor.map(|editor| Editor {
                sending: false,
                ..editor
            }),
            left,
            version: self.version + 1,
            ..BrainState::default()
        };
    }

    fn drive(&mut self, port: &mut dyn AgentPort) {
        if self.sample {
            return;
        }
        let scope = self.scope();
        if self.asked.is_some_and(|(_, asked)| asked == scope) {
            return;
        }
        let wanted = self.stale || (self.shown().is_none() && self.failed.is_none());
        if !wanted {
            return;
        }
        self.stale = false;
        let call = BrainCall::Page {
            scope,
            project: self.project,
        };
        self.asked = Some((port.brain(call), scope));
    }

    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Command {
                id,
                operation: PortOperation::Brain,
                result,
            } => {
                if self.asked.is_some_and(|(asked, _)| asked == *id) {
                    self.loaded(result);
                } else if let Some(call) = self.calls.remove(id) {
                    self.answered(&call, result);
                } else if !matches!(
                    result,
                    Ok(PortOutcome::Brain {
                        reply: BrainReply::Lessons { .. } | BrainReply::Page(_),
                        ..
                    })
                ) {
                    self.stale = true;
                }
            }
            PortEvent::Daemon(daemon)
                if [CHANGED_KIND, GIVEN_KIND, LEARNED_KIND].contains(&daemon.kind.as_str()) =>
            {
                self.stale = true;
            }
            PortEvent::Connection(connection) => {
                // A save sent over a connection that is gone is never answered.
                if let Some(editor) = self.editor.as_mut().filter(|editor| editor.sending) {
                    editor.sending = false;
                    editor.problem =
                        Some("The connection dropped while saving. Try again.".to_owned());
                }
                if matches!(connection, PortConnection::Connected { .. }) {
                    self.asked = None;
                    self.calls.clear();
                    self.failed = None;
                    self.stale = true;
                }
            }
            _ => {}
        }
    }

    fn loaded(&mut self, result: &Result<PortOutcome, String>) {
        let Some((_, asked)) = self.asked.take() else {
            return;
        };
        match result {
            Ok(PortOutcome::Brain {
                reply: BrainReply::Page(page),
                ..
            }) if page.scope == asked => {
                self.page = Some((**page).clone());
                self.failed = None;
                // Only a page that was read can say a line is gone.
                self.keep_lost_draft();
            }
            Ok(PortOutcome::Brain {
                reply: BrainReply::Refused(refusal),
                ..
            }) => self.failed = Some(words::refusal(refusal)),
            Err(message) => self.failed = Some(words::sentence(message)),
            Ok(_) => self.failed = Some("Forge got an answer it did not expect.".to_owned()),
        }
        self.version += 1;
    }

    /// The line being changed can be deleted, or set waiting, while it is open. What was
    /// typed stays as a new line; an untouched one closes. Either way the page says so.
    fn keep_lost_draft(&mut self) {
        let Some(id) = self.editor.as_ref().and_then(|editor| editor.target) else {
            return;
        };
        if self.shown().is_none() {
            return;
        }
        let what = match self.lesson(id) {
            Some(view) if view.lesson.state != LessonState::Waiting => return,
            Some(_) => "That line now waits for your OK",
            None => "That line was deleted",
        };
        match self.editor.as_mut() {
            Some(editor) if editor.changed() => {
                editor.target = None;
                editor.was = Default::default();
                editor.sending = false;
                editor.problem = Some(format!("{what}. Save adds your text as a new line."));
            }
            _ => {
                self.editor = None;
                self.notice = Some(Toast {
                    tone: ToastTone::Refused,
                    title: what.to_owned(),
                    sub: "It closed without changes.".to_owned(),
                    undo: None,
                });
            }
        }
    }

    fn answered(&mut self, call: &BrainCall, result: &Result<PortOutcome, String>) {
        self.stale = true;
        self.version += 1;
        let problem = match result {
            Ok(PortOutcome::Brain {
                reply: BrainReply::Refused(refusal),
                ..
            }) => Some(words::refusal(refusal)),
            Err(message) => Some(words::sentence(message)),
            Ok(_) => None,
        };
        let written = matches!(call, BrainCall::Learn { .. } | BrainCall::Correct { .. });
        if let Some(problem) = problem {
            match self.editor.as_mut().filter(|_| written) {
                Some(editor) => {
                    editor.sending = false;
                    editor.problem = Some(problem);
                }
                None => {
                    self.notice = Some(Toast {
                        tone: ToastTone::Refused,
                        title: "The brain did not change".to_owned(),
                        sub: problem,
                        undo: None,
                    });
                }
            }
            return;
        }
        if written && self.editor.as_ref().is_some_and(|editor| editor.sending) {
            self.editor = None;
        }
        if let Ok(PortOutcome::Brain {
            reply: BrainReply::Markdown { text },
            call: BrainCall::Export { scope },
        }) = result
        {
            let name = match scope {
                BrainScope::Project(_) => self.project_name.as_deref(),
                BrainScope::Forge => None,
            };
            self.export = Some((words::export_name(name), text.clone()));
        }
    }

    fn lesson(&self, id: LessonId) -> Option<&LessonView> {
        self.shown()?
            .lessons
            .iter()
            .find(|view| view.lesson.id == id)
    }

    fn call(&mut self, port: &mut dyn AgentPort, call: BrainCall) {
        let id = port.brain(call.clone());
        self.calls.insert(id, call);
    }

    /// Whether doing `action` now would lose typed text.
    fn loses_draft(&self, action: Do) -> bool {
        let Some(editor) = self.editor.as_ref().filter(|editor| editor.changed()) else {
            return false;
        };
        match action {
            Do::Add => editor.target.is_some(),
            Do::Edit(id) => editor.target != Some(id),
            Do::Undo(id) => editor.target == Some(id),
            Do::Scope { forge } => forge != (self.scope() == BrainScope::Forge),
            Do::CloseEditor | Do::Switch(..) => true,
            _ => false,
        }
    }

    pub(crate) fn run(&mut self, port: &mut dyn AgentPort, action: Do) {
        if self.loses_draft(action) {
            self.ask = Some(action);
            return;
        }
        let scope = self.scope();
        self.version += 1;
        match action {
            Do::Scope { forge } => {
                if forge != (scope == BrainScope::Forge) {
                    self.forge_chosen = forge;
                    self.editor = None;
                    self.failed = None;
                }
            }
            Do::Jump(section) => self.jump = Some(section),
            Do::Learning(on) => self.call(port, BrainCall::Learning { scope, on }),
            Do::Add => match self
                .editor
                .as_mut()
                .filter(|editor| editor.target.is_none())
            {
                Some(editor) => editor.focus = true,
                None => self.editor = Some(Editor::new_lesson(kinds(scope)[0])),
            },
            Do::Edit(id) => self.editor = self.lesson(id).map(Editor::of),
            Do::CloseEditor => self.editor = None,
            Do::Save => self.save(port),
            Do::Switch(id, on) => {
                self.editor = None;
                self.call(port, BrainCall::Switch { id, on });
            }
            Do::Delete(id) => self.deleting = Some(id),
            Do::Undo(id) => self.delete(port, id),
            Do::Keep(id) => self.call(port, BrainCall::Keep { id }),
            Do::Refuse(id) => self.call(port, BrainCall::Refuse { id }),
            Do::Export => self.call(port, BrainCall::Export { scope }),
            Do::AskForget => self.forget_open = true,
            Do::Retry => self.failed = None,
        }
    }

    fn delete(&mut self, port: &mut dyn AgentPort, id: LessonId) {
        if self.editor.as_ref().is_some_and(|e| e.target == Some(id)) {
            self.editor = None;
        }
        self.call(port, BrainCall::Delete { id });
    }

    fn save(&mut self, port: &mut dyn AgentPort) {
        let scope = self.scope();
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.sending || words::draft_problem(&editor.text, &editor.why).is_some() {
            return;
        }
        editor.sending = true;
        editor.problem = None;
        let text = editor.text.trim().to_owned();
        let why = editor.why.trim().to_owned();
        let call = match editor.target {
            Some(id) => BrainCall::Correct {
                session: None,
                id,
                text,
                why: Some(why),
            },
            None => BrainCall::Learn {
                session: None,
                scope,
                draft: LessonDraft {
                    kind: editor.kind,
                    text,
                    why,
                    when: Default::default(),
                    commit: None,
                    replaces: None,
                },
            },
        };
        self.call(port, call);
    }
}

const EXPORT_SLOT: &str = "forge.brain.export";

/// The exported file waiting for the person to choose where it goes: its name and text.
pub fn take_export_save(ctx: &egui::Context) -> Option<(String, String)> {
    ctx.data_mut(|data| data.remove_temp::<(String, String)>(Id::unique(EXPORT_SLOT)))
}

pub fn show(ui: &mut Ui, state: &mut BrainState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    state.set_project(cx.project);
    state.drive(port);
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }
    if let Some(export) = state.export.take() {
        ui.ctx()
            .data_mut(|data| data.insert_temp(Id::unique(EXPORT_SLOT), export));
        ui.ctx().request_repaint();
    }

    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, theme.colors.bg);
    let columns = Columns::of(&theme, full, state.shown());

    let mut todo = Vec::new();
    Block::new(&theme)
        .pad(0.0)
        .salt("brain_nav_block")
        .show(ui, columns.nav, |ui| {
            side::nav(ui, state, &theme, columns.nav, &mut todo);
        });
    if let Some(rect) = columns.changes {
        Block::new(&theme)
            .pad(0.0)
            .salt("brain_changes_block")
            .show(ui, rect, |ui| {
                side::changes(ui, state, &theme, rect, &mut todo);
            });
    }
    Block::new(&theme)
        .pad(0.0)
        .salt("brain_centre_block")
        .show(ui, columns.centre, |ui| {
            let changes_inside = columns.changes.is_none();
            list::show(ui, state, &theme, columns.centre, changes_inside, &mut todo);
        });
    if state.forget_open {
        forget(ui, state, port, &theme);
    } else if let Some(id) = state.deleting {
        confirm_delete(ui, state, port, &theme, id);
    } else if state.ask.is_some() {
        confirm_discard(ui, state, port, &theme);
    }
    for action in todo {
        state.run(port, action);
        ui.ctx().request_repaint();
    }
    ui.advance_cursor_after_rect(full);
}

struct Columns {
    nav: Rect,
    centre: Rect,
    changes: Option<Rect>,
}

impl Columns {
    /// The changes column stands apart only while the middle keeps its least width; a
    /// narrow window lists the changes under the lessons.
    fn of(theme: &Theme, full: Rect, page: Option<&BrainPage>) -> Columns {
        let sizes = theme.sizes;
        let nav = Rect::from_min_max(full.min, pos2(full.left() + sizes.brain_nav, full.bottom()));
        let room = full.width() - sizes.brain_nav - sizes.brain_changes - 2.0 * gap(theme);
        let empty = page.is_some_and(|page| page.lessons.is_empty() && page.changes.is_empty());
        let changes = (room >= sizes.centre_min && !empty).then(|| {
            Rect::from_min_max(
                pos2(full.right() - sizes.brain_changes, full.top()),
                full.max,
            )
        });
        let right = changes.map_or(full.right(), |rect| rect.left() - gap(theme));
        let centre = Rect::from_min_max(
            pos2(nav.right() + gap(theme), full.top()),
            pos2(right, full.bottom()),
        );
        Columns {
            nav,
            centre,
            changes,
        }
    }
}

fn confirm_delete(
    ui: &mut Ui,
    state: &mut BrainState,
    port: &mut dyn AgentPort,
    theme: &Theme,
    id: LessonId,
) {
    let Some(view) = state.lesson(id) else {
        state.deleting = None;
        return;
    };
    let body = format!(
        "\u{201c}{}\u{201d} will be deleted. This cannot be undone.",
        view.lesson.text
    );
    match crate::popups::delete_lesson_dialog(ui, theme, &body) {
        DialogChoice::Pending => return,
        DialogChoice::Cancelled => state.deleting = None,
        DialogChoice::Confirmed => {
            state.deleting = None;
            state.version += 1;
            state.delete(port, id);
        }
    }
    ui.ctx().request_repaint();
}

fn confirm_discard(ui: &mut Ui, state: &mut BrainState, port: &mut dyn AgentPort, theme: &Theme) {
    match crate::popups::discard_dialog(ui, theme) {
        DialogChoice::Pending => return,
        DialogChoice::Cancelled => state.ask = None,
        DialogChoice::Confirmed => {
            if let Some(action) = state.ask.take() {
                state.editor = None;
                state.run(port, action);
            }
        }
    }
    ui.ctx().request_repaint();
}

fn forget(ui: &mut Ui, state: &mut BrainState, port: &mut dyn AgentPort, theme: &Theme) {
    let scope = state.scope();
    let count = state.shown().map_or(0, |page| page.lessons.len());
    let of = match scope {
        BrainScope::Project(_) => state.project_name.as_deref().unwrap_or("this project"),
        BrainScope::Forge => "all of Forge",
    };
    let body = format!(
        "All {} for {of} will be deleted, with their history. This cannot be undone.",
        words::lessons_of(count)
    );
    match crate::popups::forget_dialog(ui, theme, &body) {
        DialogChoice::Pending => {}
        DialogChoice::Cancelled => state.forget_open = false,
        DialogChoice::Confirmed => {
            state.forget_open = false;
            state.editor = None;
            state.call(port, BrainCall::DeleteAll { scope });
        }
    }
}

/// A place in a child of `ui` that draws inside `rect`.
pub(crate) fn inside(ui: &mut Ui, rect: Rect, salt: &str) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(salt));
    child.shrink_clip_rect(rect);
    child
}
