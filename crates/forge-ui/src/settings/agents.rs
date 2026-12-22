use egui::{Align, Align2, CursorIcon, Frame, Layout, RichText, Sense, Stroke, Ui, pos2, vec2};
use forge_core::surface::settings::SETTINGS_CHANGED;
use forge_core::views_m8::{GrantValue, GrantsView};
use forge_core::{Event, ProjectId};
use serde::Deserialize;
use serde_json::json;

use super::kit::{self, Btn, Check, TextBox, banner, form_row, note, page_header, text_width};
use super::skills::{is_stale, tokens_of};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::mark::AgentControl;
use crate::icons;
use crate::popups::{self, DialogChoice};
use crate::shell::{Goto, Toast, ToastTone, ToastUndo};
use crate::theme::{Theme, font_medium, font_regular};

const BUILT_IN: &str = "built-in";
const PACK: &str = "pack";
const MODES: [&str; 3] = ["build", "plan", "ask"];
const ID_MAX: usize = 24;
const READ_ONLY: &str = "Built in, so it can't be changed here";

#[derive(Clone, Debug, Deserialize)]
struct Row {
    id: String,
    name: String,
    at: String,
}

#[derive(Debug, Deserialize)]
struct List {
    roles: Vec<Row>,
}

#[derive(Debug, Deserialize)]
struct Full {
    id: String,
    name: String,
    purpose: String,
    at: String,
    edit: bool,
    index: bool,
    mcp: bool,
    mode: String,
    rev: u64,
    prompt: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    id: String,
    name: String,
    purpose: String,
    prompt: String,
    at: String,
    edit: bool,
    index: bool,
    mcp: bool,
    mode: String,
    rev: Option<u64>,
    is_new: bool,
}

impl Draft {
    fn read_only(&self) -> bool {
        self.at == BUILT_IN || self.at == PACK
    }

    fn role_id(&self) -> String {
        if self.id.is_empty() {
            slug(&self.name)
        } else {
            self.id.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Notice {
    text: String,
    stale: bool,
}

#[derive(Clone, Debug)]
enum Pending {
    Save { id: String, snapshot: Draft },
    Remove { id: String, at: String },
}

#[derive(Debug, Default)]
pub struct State {
    items: Vec<Row>,
    loaded_for: Option<ProjectId>,
    reload: bool,
    last_pass: Option<u64>,
    auto_opened: bool,
    list_read: Option<PortCommandId>,
    open_read: Option<PortCommandId>,
    grants_read: Option<PortCommandId>,
    opening: Option<String>,
    grants: Option<GrantsView>,
    acts: Vec<(PortCommandId, Pending)>,
    draft: Option<Draft>,
    base: Option<Draft>,
    ask: Option<Act>,
    confirm_remove: bool,
    grants_error: Option<String>,
    notice: Option<Notice>,
    toast: Option<Toast>,
}

#[derive(Clone, Debug)]
enum Act {
    Open(String),
    New,
    Duplicate,
    Save,
    AskRemove,
    CancelRemove,
    Remove,
    Reload,
    Permissions,
    Close,
    RetryGrants,
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(ID_MAX);
    out.trim_end_matches('-').to_owned()
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && (2..=ID_MAX).contains(&id.len())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn source_word(at: &str) -> &'static str {
    match at {
        BUILT_IN => "built in",
        "yours" => "yours · all projects",
        PACK => "from a pack",
        _ => "this project",
    }
}

fn grant_word(value: GrantValue) -> &'static str {
    match value {
        GrantValue::None => "No access",
        GrantValue::Read => "This project · read",
        GrantValue::Write => "This project · write",
        GrantValue::Project => "Every project · write",
    }
}

fn copy_id(base: &str, items: &[Row]) -> String {
    let stem: String = base.chars().take(ID_MAX - 5).collect();
    let mut candidate = format!("{stem}-copy");
    let mut n = 2;
    while items.iter().any(|row| row.id == candidate) {
        candidate = format!("{stem}-copy{n}");
        n += 1;
    }
    candidate
}

impl State {
    fn sync(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId, pass: u64) {
        if self.last_pass.is_some_and(|last| pass > last + 1) {
            self.reload = true;
        }
        self.last_pass = Some(pass);
        if self.loaded_for != Some(project) {
            self.loaded_for = Some(project);
            self.items.clear();
            self.draft = None;
            self.base = None;
            self.ask = None;
            self.opening = None;
            self.notice = None;
            self.grants = None;
            self.grants_error = None;
            self.auto_opened = false;
            self.reload = true;
        }
        if self.reload {
            self.reload = false;
            let params = json!({"project": project.0});
            self.list_read = Some(port.read("roles", params.clone(), cx.person));
            self.grants_error = None;
            self.grants_read = Some(port.read("grants", params, cx.person));
        }
        if !self.auto_opened
            && self.draft.is_none()
            && self.opening.is_none()
            && let Some(first) = self.items.first()
        {
            let id = first.id.clone();
            self.auto_opened = true;
            self.open(port, cx, project, &id);
        }
    }

    fn open(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId, id: &str) {
        self.opening = Some(id.to_owned());
        self.notice = None;
        self.open_read =
            Some(port.read("role", json!({"id": id, "project": project.0}), cx.person));
    }

    fn dirty(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| self.base.as_ref() != Some(draft))
    }

    fn begin(&mut self, draft: Draft) {
        self.base = Some(draft.clone());
        self.draft = Some(draft);
    }

    fn fail(&mut self, why: String) {
        self.notice = Some(Notice {
            stale: is_stale(&why),
            text: why,
        });
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if let Some(toast) = state.toast.take() {
        *cx.toast = Some(toast);
    }
    page_header(
        ui,
        &theme,
        "Agents",
        "Roles a head can run as. The lead picks one when it starts a head; you can pick one in the composer.",
    );
    ui.add_space(theme.space.s18);
    let Some(project) = cx.project else {
        note(ui, &theme, "Open a project to see its roles.");
        return;
    };
    state.sync(port, cx, project, ui.ctx().cumulative_pass_nr());
    let asking = state.ask.is_some();
    let mut act = None;
    let room = ui.available_width();
    let beside = room - theme.space.s22 * 10.0 - theme.space.s18;
    let stacked = beside < theme.space.s22 * 20.0;
    let across = if stacked {
        egui::Layout::top_down(egui::Align::Min)
    } else {
        egui::Layout::left_to_right(egui::Align::Min)
    };
    ui.with_layout(across, |ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s18;
        let (left, right) = if stacked {
            (room, room)
        } else {
            (theme.space.s22 * 10.0, beside)
        };
        ui.vertical(|ui| {
            ui.set_width(left);
            if let Some(picked) = role_list(ui, &theme, state, left) {
                act = Some(picked);
            }
        });
        ui.vertical(|ui| {
            ui.set_width(right);
            if let Some(picked) = detail(ui, &theme, state, right) {
                act = Some(picked);
            }
        });
    });
    if let Some(act) = act {
        run(state, act, port, cx, project);
    }
    if asking {
        match popups::discard_dialog(ui, &theme) {
            DialogChoice::Confirmed => {
                if let Some(ask) = state.ask.take() {
                    perform(state, ask, port, cx, project);
                }
            }
            DialogChoice::Cancelled => state.ask = None,
            DialogChoice::Pending => {}
        }
    } else if state.draft.is_some() && kit::form_escape(ui) {
        run(state, Act::Close, port, cx, project);
    }
}

fn role_list(ui: &mut Ui, theme: &Theme, state: &State, width: f32) -> Option<Act> {
    let c = theme.colors;
    let selected = state
        .draft
        .as_ref()
        .filter(|draft| !draft.is_new)
        .map(|draft| draft.id.as_str())
        .or(state.opening.as_deref());
    let item_h = theme.space.s6 * 2.0 + (theme.text.dense + theme.text.micro) * theme.text.line;
    let mut act = None;
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(theme.radii.r9)
        .inner_margin(theme.space.s6 as i8)
        .show(ui, |ui| {
            ui.set_width(width - theme.space.s6 * 2.0 - 2.0);
            ui.spacing_mut().item_spacing.y = theme.space.s2;
            for row in &state.items {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), item_h), Sense::click());
                let on = selected == Some(row.id.as_str());
                let fill = if on {
                    c.selected
                } else {
                    kit::state_fill(
                        theme,
                        Some(kit::interaction(&response)),
                        egui::Color32::TRANSPARENT,
                    )
                };
                ui.painter().rect_filled(rect, theme.radii.r7, fill);
                let left = rect.left() + theme.space.s8;
                ui.painter().text(
                    pos2(left, rect.top() + theme.space.s6),
                    Align2::LEFT_TOP,
                    &row.name,
                    font_medium(theme.text.dense),
                    c.text,
                );
                ui.painter().text(
                    pos2(
                        left,
                        rect.top() + theme.space.s6 + theme.text.dense * theme.text.line,
                    ),
                    Align2::LEFT_TOP,
                    source_word(&row.at),
                    font_regular(theme.text.micro),
                    c.text_muted,
                );
                AgentControl::row(format!("agents.role.{}", row.id), row.name.clone())
                    .selected(on)
                    .attach(ui, &response);
                if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    act = Some(Act::Open(row.id.clone()));
                }
            }
            ui.add_space(theme.space.s4);
            let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(line, 0.0, c.border);
            ui.add_space(theme.space.s4);
            let wide = ui.available_width();
            ui.allocate_ui(vec2(wide, theme.sizes.button), |ui| {
                ui.set_width(wide);
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    if Btn::new("agents.new", "New role").clicked(ui, theme) {
                        act = Some(Act::New);
                    }
                });
            });
        });
    act
}

fn detail(ui: &mut Ui, theme: &Theme, state: &mut State, width: f32) -> Option<Act> {
    let c = theme.colors;
    let confirming = state.confirm_remove;
    let Some(draft) = state.draft.as_mut() else {
        let text = if state.opening.is_some() {
            "Loading the role…"
        } else {
            "Pick a role, or make a new one."
        };
        note(ui, theme, text);
        return state.notice.clone().and_then(|notice| {
            banner(ui, theme, &notice.text, None);
            None
        });
    };
    let saving = state
        .acts
        .iter()
        .any(|(_, pending)| matches!(pending, Pending::Save { .. }));
    let grants_error = state.grants_error.clone();
    let mut entered = false;
    let mut act = None;
    ui.spacing_mut().item_spacing.y = theme.space.s10;
    let read_only = draft.read_only();
    let off = read_only.then_some(READ_ONLY);
    if read_only {
        banner(
            ui,
            theme,
            if draft.at == PACK {
                "It comes with a pack, so it can't be changed here. Duplicate it to make a project role you can edit."
            } else {
                "Built into Forge, so it can't be changed here. Duplicate it to make a project role you can edit."
            },
            None,
        );
    }
    if let Some(notice) = state.notice.clone() {
        let retry = notice
            .stale
            .then_some(("agents.reload", "Load the newer version"));
        if banner(ui, theme, &notice.text, retry) {
            act = Some(Act::Reload);
        }
    }
    if let Some(error) = &grants_error
        && banner(
            ui,
            theme,
            &format!("Could not read the workspace grant: {error}"),
            Some(("agents.grants.retry", "Try again")),
        )
    {
        act = Some(Act::RetryGrants);
    }
    let label_w = theme.space.s22 * 5.5;
    let rest = (width - label_w - theme.space.s12).max(0.0);
    form_row(ui, theme, label_w, "Name", |ui| {
        let field = TextBox::new("agents.name", "Role name")
            .hint("Role name")
            .width(theme.space.s22 * 11.0)
            .off(off)
            .show(ui, theme, &mut draft.name);
        entered |= kit::entered(&field);
    });
    form_row(ui, theme, label_w, "Purpose", |ui| {
        let field = TextBox::new("agents.purpose", "Purpose")
            .hint("Purpose")
            .width(rest)
            .off(off)
            .show(ui, theme, &mut draft.purpose);
        entered |= kit::entered(&field);
    });
    form_row(ui, theme, label_w, "Prompt", |ui| {
        ui.vertical(|ui| {
            ui.set_width(rest);
            TextBox::new("agents.prompt", "Prompt")
                .rows(8)
                .off(off)
                .show(ui, theme, &mut draft.prompt);
            note(
                ui,
                theme,
                &format!(
                    "{} tokens, sent once when the head starts",
                    tokens_of(&draft.prompt)
                ),
            );
        });
    });
    form_row(ui, theme, label_w, "Tools allowed", |ui| {
        egui::Grid::new("agents.tools")
            .num_columns(2)
            .spacing(vec2(
                text_width(ui, "MCP servers", font_regular(theme.text.dense)) + theme.space.s22,
                theme.space.s6,
            ))
            .show(ui, |ui| {
                let tool = |ui: &mut Ui, id: &str, label: &str, on: &mut bool, off| {
                    if Check::new(id, label, *on).off(off).show(ui, theme) {
                        *on = !*on;
                    }
                };
                tool(ui, "agents.tool.edit", "Edit files", &mut draft.edit, off);
                let mut follows = draft.edit;
                tool(
                    ui,
                    "agents.tool.run",
                    "Run commands",
                    &mut follows,
                    Some("Follows Edit files"),
                );
                ui.end_row();
                tool(ui, "agents.tool.index", "Code index", &mut draft.index, off);
                tool(ui, "agents.tool.mcp", "MCP servers", &mut draft.mcp, off);
                ui.end_row();
            });
    });
    form_row(ui, theme, label_w, "Default mode", |ui| {
        let current = MODES
            .iter()
            .position(|mode| *mode == draft.mode)
            .unwrap_or(0);
        let items = [("build", "Build"), ("plan", "Plan"), ("ask", "Ask")];
        let off = read_only.then_some(READ_ONLY);
        if let Some(picked) = kit::seg(ui, theme, "agents.mode", &items, current, off) {
            draft.mode = MODES[picked].to_owned();
        }
    });
    let grant = state.grants.as_ref().map(|grants| {
        let id = draft.role_id();
        let value = grants
            .roles
            .iter()
            .find(|(role, _)| role.as_str() == id)
            .map_or(grants.project_value, |(_, value)| *value);
        grant_word(value)
    });
    form_row(ui, theme, label_w, "Workspace grant", |ui| {
        let (icon, _) =
            ui.allocate_exact_size(vec2(theme.space.s14, theme.space.s14), Sense::hover());
        icons::LOCK.paint(ui, icon, c.text_2);
        ui.label(
            RichText::new(match (grant, &grants_error) {
                (Some(word), _) => word,
                (None, Some(_)) => "Could not read the grant",
                (None, None) => "Reading the grant…",
            })
            .font(font_regular(theme.text.dense))
            .color(c.text_2),
        );
        kit::right_row(ui, theme, |ui| {
            if Btn::new("agents.grant.change", "Change in Permissions").clicked(ui, theme) {
                act = Some(Act::Permissions);
            }
        });
    });
    let why_not = if read_only {
        Some(READ_ONLY)
    } else if !valid_id(&draft.role_id()) {
        Some("Name: start with a letter, 2 to 24 of a-z, 0-9 and hyphens once made into an id")
    } else if draft.purpose.trim().is_empty() || draft.prompt.trim().is_empty() {
        Some("Add a purpose and a prompt first")
    } else {
        None
    };
    let remove_off = if read_only {
        Some(READ_ONLY)
    } else if draft.is_new {
        Some("Nothing saved yet")
    } else {
        None
    };
    ui.add_space(theme.space.s2);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        if Btn::new("agents.save", "Save role")
            .primary()
            .off(why_not.or(saving.then_some("waiting for the daemon's answer")))
            .action("role.save")
            .clicked(ui, theme)
        {
            act = Some(Act::Save);
        }
        if Btn::new("agents.duplicate", "Duplicate").clicked(ui, theme) {
            act = Some(Act::Duplicate);
        }
        kit::right_row(ui, theme, |ui| {
            if confirming && remove_off.is_none() {
                if Btn::new("agents.remove_confirm", "Remove role")
                    .danger()
                    .protected()
                    .action("role.remove")
                    .clicked(ui, theme)
                {
                    act = Some(Act::Remove);
                }
                if Btn::new("agents.remove_cancel", "Cancel").clicked(ui, theme) {
                    act = Some(Act::CancelRemove);
                }
            } else if Btn::new("agents.remove", "Remove role")
                .danger()
                .protected()
                .off(remove_off)
                .action("role.remove")
                .clicked(ui, theme)
            {
                act = Some(Act::AskRemove);
            }
        });
    });
    if entered && why_not.is_none() && !saving {
        act = Some(Act::Save);
    }
    act
}

fn run(state: &mut State, act: Act, port: &mut dyn AgentPort, cx: &mut Cx<'_>, project: ProjectId) {
    if !matches!(act, Act::AskRemove | Act::Remove) {
        state.confirm_remove = false;
    }
    let drops = matches!(act, Act::Open(_) | Act::New | Act::Duplicate | Act::Close);
    if drops && state.dirty() {
        state.ask = Some(act);
    } else {
        perform(state, act, port, cx, project);
    }
}

fn perform(
    state: &mut State,
    act: Act,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    project: ProjectId,
) {
    match act {
        Act::Open(id) => state.open(port, cx, project, &id),
        Act::Reload => {
            let id = state.draft.as_ref().map(Draft::role_id);
            if let Some(id) = id {
                state.open(port, cx, project, &id);
            }
        }
        Act::Permissions => *cx.goto = Some(Goto::Settings(Page::Permissions)),
        Act::RetryGrants => state.reload = true,
        Act::Close => {
            state.draft = None;
            state.base = None;
        }
        Act::New => {
            state.opening = None;
            state.notice = None;
            state.begin(Draft {
                id: String::new(),
                name: String::new(),
                purpose: String::new(),
                prompt: String::new(),
                at: "project".to_owned(),
                edit: false,
                index: true,
                mcp: false,
                mode: "build".to_owned(),
                rev: None,
                is_new: true,
            });
        }
        Act::Duplicate => {
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let mut copy = draft.clone();
            copy.id = copy_id(&draft.role_id(), &state.items);
            copy.name = format!("{} copy", draft.name);
            copy.at = "project".to_owned();
            copy.rev = None;
            copy.is_new = true;
            state.notice = None;
            state.begin(copy);
        }
        Act::Save => {
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let id = draft.role_id();
            let snapshot = draft.clone();
            let mut input = json!({
                "id": id,
                "name": draft.name.trim(),
                "purpose": draft.purpose.trim(),
                "prompt": draft.prompt,
                "edit": draft.edit,
                "index": draft.index,
                "mcp": draft.mcp,
                "mode": draft.mode,
                "at": draft.at,
                "project": project.0,
            });
            if let Some(rev) = draft.rev {
                input["rev"] = json!(rev);
            }
            state.notice = None;
            let call = port.act("role.save", input, cx.person);
            state.acts.push((call, Pending::Save { id, snapshot }));
        }
        Act::AskRemove => state.confirm_remove = true,
        Act::CancelRemove => state.confirm_remove = false,
        Act::Remove => {
            state.confirm_remove = false;
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let (id, at) = (draft.role_id(), draft.at.clone());
            let input = json!({"id": id, "at": at, "project": project.0});
            let call = port.act("role.remove", input, cx.person);
            state.acts.push((call, Pending::Remove { id, at }));
        }
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if state.list_read == Some(id) {
        state.list_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<List>(outcome) {
                Ok(list) => state.items = list.roles,
                Err(why) => state.fail(why),
            },
            Ok(_) => {}
            Err(why) => state.fail(why.clone()),
        }
    } else if state.grants_read == Some(id) {
        state.grants_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<GrantsView>(outcome) {
                Ok(view) => {
                    state.grants = Some(view);
                    state.grants_error = None;
                }
                Err(why) => state.grants_error = Some(why),
            },
            Ok(_) => {}
            Err(why) => state.grants_error = Some(why.clone()),
        }
    } else if state.open_read == Some(id) {
        state.open_read = None;
        state.opening = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Full>(outcome) {
                Ok(full) => {
                    state.notice = None;
                    state.begin(Draft {
                        id: full.id,
                        name: full.name,
                        purpose: full.purpose,
                        prompt: full.prompt,
                        at: full.at,
                        edit: full.edit,
                        index: full.index,
                        mcp: full.mcp,
                        mode: full.mode,
                        rev: Some(full.rev),
                        is_new: false,
                    });
                }
                Err(why) => state.fail(why),
            },
            Ok(_) => {}
            Err(why) => state.fail(why.clone()),
        }
    } else if let Some(position) = state.acts.iter().position(|(pending, _)| *pending == id) {
        let (_, pending) = state.acts.remove(position);
        state.finish(pending, result);
    } else if let Ok(PortOutcome::Acted { action, .. }) = result
        && action == "role.restore"
    {
        state.reload = true;
    }
}

impl State {
    fn finish(&mut self, pending: Pending, result: &Result<PortOutcome, String>) {
        let outcome = match result {
            Ok(PortOutcome::Acted { outcome, .. }) => outcome,
            Ok(_) => return,
            Err(why) => {
                self.fail(why.clone());
                self.reload = true;
                return;
            }
        };
        match pending {
            Pending::Save { id, snapshot } => {
                if let Some(draft) = self.draft.as_mut() {
                    draft.id = id.clone();
                    draft.is_new = false;
                    draft.rev = outcome
                        .data
                        .get("rev")
                        .and_then(|rev| rev.as_u64())
                        .or(draft.rev);
                    self.base = Some(Draft {
                        id: id.clone(),
                        rev: draft.rev,
                        is_new: false,
                        ..snapshot
                    });
                    self.toast = Some(Toast {
                        tone: ToastTone::Changed,
                        title: format!("Saved role {}", draft.name),
                        sub: source_word(&draft.at).to_owned(),
                        undo: None,
                    });
                }
                self.notice = None;
            }
            Pending::Remove { id, at } => {
                self.draft = None;
                self.base = None;
                self.auto_opened = false;
                self.notice = None;
                let project = self.loaded_for.map(|project| project.0);
                self.toast = Some(Toast {
                    tone: ToastTone::Changed,
                    title: format!("Moved role {id} to trash"),
                    sub: "Undo puts it back".to_owned(),
                    undo: Some(ToastUndo {
                        action: "role.restore".to_owned(),
                        input: json!({"id": id, "at": at, "project": project}),
                    }),
                });
            }
        }
        self.reload = true;
    }
}

pub fn reconnected(state: &mut State) {
    state.list_read = None;
    state.grants_read = None;
    state.reload = true;
}

pub fn event(state: &mut State, event: &Event) {
    let grants_changed = event.kind == SETTINGS_CHANGED
        && event
            .payload
            .get("key")
            .and_then(|key| key.as_str())
            .is_some_and(|key| key.starts_with("workspace.grant"));
    if grants_changed {
        state.reload = true;
    }
}
