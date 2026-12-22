use egui::{
    Align, Align2, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui,
    vec2,
};
use forge_core::surface::planner::{BRIEF_MAX, PLANNER_TASK_CREATE, TITLE_MAX};
use forge_core::{Event, Project, ProjectId, SessionId};

use super::board;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::Cx;
use crate::settings::kit::{Btn, Check, TextBox};
use crate::shell::{Toast, ToastTone};
use crate::theme::{Theme, font_regular, font_semibold};

pub const HEADING: &str = "New task";
pub const TITLE_LABEL: &str = "Title";
pub const BRIEF_LABEL: &str = "Brief";
pub const PROJECT_LABEL: &str = "Project";
pub const START_NOW: &str = "Start now";
pub const ADD: &str = "Add task";
pub const CANCEL: &str = "Cancel";
const TITLE_HINT: &str = "What is the task?";
const BRIEF_HINT: &str = "What should the agent do? This is its first prompt.";
const RETRY: &str = "Try again";
const READING: &str = "Reading your projects\u{2026}";
const MISMATCH: &str = "the daemon answered with something else";
const ADDING: &str = "adding the task";
const BRIEF_ROWS: usize = 6;
const PROJECT_ROWS: f32 = 5.0;

#[derive(Debug, Default)]
pub struct State {
    pub open: bool,
    shown: bool,
    title: String,
    brief: String,
    start: bool,
    project: Option<ProjectId>,
    projects: Vec<(ProjectId, String)>,
    projects_cmd: Option<PortCommandId>,
    projects_error: Option<String>,
    create_cmd: Option<(PortCommandId, bool)>,
    error: Option<String>,
    notice: Option<Toast>,
    focus: bool,
}

impl State {
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn brief(&self) -> &str {
        &self.brief
    }

    pub fn project(&self) -> Option<ProjectId> {
        self.project
    }

    pub fn projects(&self) -> &[(ProjectId, String)] {
        &self.projects
    }

    fn reset(&mut self, project: Option<ProjectId>) {
        self.title.clear();
        self.brief.clear();
        self.start = false;
        self.project = project;
        self.error = None;
        self.projects_error = None;
        self.focus = true;
    }

    fn off(&self) -> Option<&'static str> {
        let title = self.title.trim();
        if self.create_cmd.is_some() {
            Some(ADDING)
        } else if title.is_empty() {
            Some("say what the task is")
        } else if title.chars().count() > TITLE_MAX {
            Some("the title is too long")
        } else if self.brief.trim().is_empty() {
            Some("tell the agent what to do")
        } else if self.brief.len() > BRIEF_MAX {
            Some("the brief is too long")
        } else if self.project.is_none() {
            Some("pick a project")
        } else {
            None
        }
    }
}

pub fn apply(
    state: &mut State,
    board: &mut board::State,
    id: PortCommandId,
    result: &Result<PortOutcome, String>,
) {
    if state.projects_cmd == Some(id) {
        state.projects_cmd = None;
        match result {
            Ok(PortOutcome::ProjectsListed { projects }) => {
                state.projects = projects.iter().map(named).collect();
                state.projects_error = None;
            }
            Ok(_) => state.projects_error = Some(MISMATCH.to_owned()),
            Err(message) => state.projects_error = Some(message.clone()),
        }
        return;
    }
    let Some((cmd, started)) = state.create_cmd else {
        return;
    };
    if cmd != id {
        return;
    }
    state.create_cmd = None;
    match result {
        Ok(PortOutcome::Acted { outcome, .. }) => {
            state.open = false;
            state.shown = false;
            state.error = None;
            state.notice = Some(Toast {
                tone: ToastTone::Changed,
                title: "Task added".to_owned(),
                sub: if started {
                    "It runs in its own session.".to_owned()
                } else {
                    "Queued. Start it from its card.".to_owned()
                },
                undo: None,
            });
            board.refresh();
            if let Some(session) = outcome
                .data
                .get("session")
                .and_then(serde_json::Value::as_i64)
            {
                board.select(SessionId(session));
            }
        }
        Ok(_) => state.error = Some(MISMATCH.to_owned()),
        Err(message) => state.error = Some(message.clone()),
    }
}

fn named(project: &Project) -> (ProjectId, String) {
    (project.id, project.name.clone())
}

pub fn event(_state: &mut State, _board: &mut board::State, _event: &Event) {}

#[derive(Default)]
struct Out {
    cancel: bool,
    add: bool,
    retry: bool,
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }
    if !state.open {
        state.shown = false;
        return;
    }
    if !state.shown {
        state.shown = true;
        state.reset(cx.project);
        state.projects_cmd = Some(port.list_projects());
    }
    let theme = *cx.theme;
    let mut out = Out::default();
    sheet(ui, &theme, state, &mut out);
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        out.cancel = true;
    }
    if out.cancel && state.create_cmd.is_none() {
        state.open = false;
        state.shown = false;
    }
    if out.retry && state.projects_cmd.is_none() {
        state.projects_error = None;
        state.projects_cmd = Some(port.list_projects());
    }
    if out.add && state.off().is_none() {
        let Some(project) = state.project else {
            return;
        };
        let input = serde_json::json!({
            "project": project.0,
            "title": state.title.trim(),
            "brief": state.brief.trim(),
            "start": state.start,
        });
        state.error = None;
        let command = port.act(PLANNER_TASK_CREATE, input, cx.person);
        state.create_cmd = Some((command, state.start));
    }
}

#[allow(deprecated)]
fn sheet(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Out) {
    let c = theme.colors;
    crate::backdrop::dim(
        ui.ctx(),
        theme,
        egui::Id::new(("planner.new_task", "dim")),
        ui.max_rect(),
    );
    crate::kit::popup_area(egui::Id::new("planner.new_task"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r12))
                .inner_margin(Margin::same(theme.space.s18 as i8))
                .show(ui, |ui| {
                    ui.set_width(theme.sizes.toast_width + theme.space.s22 * 2.0);
                    ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s6);
                    ui.label(
                        RichText::new(HEADING)
                            .font(font_semibold(theme.text.base))
                            .color(c.text),
                    );
                    ui.add_space(theme.space.s6);
                    field(ui, theme, TITLE_LABEL);
                    let title = TextBox::new("planner.new_task.title", TITLE_LABEL)
                        .hint(TITLE_HINT)
                        .off(state.create_cmd.is_some().then_some(ADDING))
                        .show(ui, theme, &mut state.title);
                    if state.focus {
                        state.focus = false;
                        title.request_focus();
                    }
                    field(ui, theme, BRIEF_LABEL);
                    TextBox::new("planner.new_task.brief", BRIEF_LABEL)
                        .hint(BRIEF_HINT)
                        .rows(BRIEF_ROWS)
                        .off(state.create_cmd.is_some().then_some(ADDING))
                        .show(ui, theme, &mut state.brief);
                    field(ui, theme, PROJECT_LABEL);
                    projects(ui, theme, state, out);
                    ui.add_space(theme.space.s4);
                    if Check::new("planner.new_task.start", START_NOW, state.start)
                        .off(state.create_cmd.is_some().then_some(ADDING))
                        .show(ui, theme)
                    {
                        state.start = !state.start;
                    }
                    if let Some(error) = &state.error {
                        ui.label(
                            RichText::new(error)
                                .font(font_regular(theme.text.small))
                                .color(c.error),
                        );
                    }
                    ui.add_space(theme.space.s8);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Btn::new("planner.new_task.add", ADD)
                            .primary()
                            .action(PLANNER_TASK_CREATE)
                            .off(state.off())
                            .clicked(ui, theme)
                        {
                            out.add = true;
                        }
                        if Btn::new("planner.new_task.cancel", CANCEL)
                            .off(state.create_cmd.is_some().then_some(ADDING))
                            .clicked(ui, theme)
                        {
                            out.cancel = true;
                        }
                    });
                });
        });
}

fn field(ui: &mut Ui, theme: &Theme, label: &str) {
    ui.label(
        RichText::new(label)
            .font(font_regular(theme.text.meta))
            .color(theme.colors.text_muted),
    );
}

fn projects(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Out) {
    let c = theme.colors;
    let row = theme.sizes.small_btn;
    let total = state.projects.len();
    if total == 0 {
        if let Some(error) = &state.projects_error {
            ui.label(
                RichText::new(error)
                    .font(font_regular(theme.text.small))
                    .color(c.error),
            );
            if Btn::new("planner.new_task.projects.retry", RETRY)
                .small()
                .off(state.projects_cmd.is_some().then_some(READING))
                .clicked(ui, theme)
            {
                out.retry = true;
            }
            return;
        }
        let text = if state.projects_cmd.is_some() {
            READING
        } else {
            "No projects are open yet"
        };
        ui.label(
            RichText::new(text)
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
        return;
    }
    let busy = state.create_cmd.is_some();
    let mut picked = None;
    let selected = state.project;
    let list = ScrollArea::vertical()
        .id_salt("planner.new_task.projects")
        .max_height(row * PROJECT_ROWS)
        .auto_shrink([false, true])
        .show_rows(ui, row, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            for (id, name) in &state.projects[range] {
                let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), row),
                    if busy { Sense::hover() } else { Sense::click() },
                );
                let on = selected == Some(*id);
                let fill = if on || (response.is_pointer_button_down_on() && !busy) {
                    c.selected
                } else if response.hovered() && !busy {
                    c.hover
                } else {
                    c.surface
                };
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(theme.radii.r7), fill);
                ui.painter().text(
                    rect.left_center() + vec2(theme.space.s8, 0.0),
                    Align2::LEFT_CENTER,
                    name,
                    font_regular(theme.text.dense),
                    if on { c.text_strong } else { c.text_2 },
                );
                let control =
                    AgentControl::row(format!("planner.new_task.project:{}", id.0), name.as_str())
                        .selected(on);
                let control = if busy {
                    control.disabled(ADDING)
                } else {
                    control
                };
                control.attach(ui, &response);
                if response.clicked() {
                    picked = Some(*id);
                }
            }
        });
    scroll_bars(ui, list.id);
    if let Some(id) = picked {
        state.project = Some(id);
    }
}
