use std::collections::{HashMap, HashSet};

use egui::epaint::StrokeKind;
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Layout};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, pos2, vec2,
};
use forge_core::hydra::RoleId;
use forge_core::ipc_m8::RuleId;
use forge_core::settings::{AGENTS_APPEARANCE, MCP_AGENT_ADD, PC_CONTROL};
use forge_core::surface::Class;
use forge_core::surface::approval::{AUTO, EVERYTHING, RULE_CHANGED, rule_refusal};
use forge_core::surface::catalogue;
use forge_core::surface::grants::{
    APPROVAL_RULE_ADD, APPROVAL_RULE_REMOVE, GRANT_LEADS_SET, GRANT_SET, LEAD_ROLE,
};
use forge_core::surface::settings::{SETTINGS_CHANGED, SETTINGS_SET};
use forge_core::views_m8::{GrantValue, GrantsView, RuleRow};
use forge_core::{Event, ProjectId, UnixMs, now_ms};
use serde::Deserialize;
use serde_json::{Value, json};

use super::kit::{self, Btn, Seg, Switch, TextBox};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::approvals::PEOPLE_ONLY;
use crate::drive::mark::{AgentControl, scroll_bars};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const HOUR_MS: UnixMs = 3_600_000;
const DAY_MS: UnixMs = 24 * HOUR_MS;
const SHOWN_ACTIONS: usize = 6;
const EXPIRY: [(&str, &str, Option<u16>); 4] = [
    ("none", "No expiry", None),
    ("1", "1 day", Some(1)),
    ("7", "7 days", Some(7)),
    ("30", "30 days", Some(30)),
];
const NO_RULES: &str = "No rules. External and destructive actions ask you each time.";
const GRID_HINT: &str = "Click a cell to cycle None → Read → Write. The first row is the project's own value; role rows override it for heads in that role.";
const PC_SWITCH: &str = "Agents may work in one other program when I ask";
const PC_ALLOWS: &str = "Every use asks you first and ends with the answer, after 15 minutes at most. The agent reads what that program shows, presses its buttons and fills in its fields. It never moves your mouse or uses your keyboard.";
const PC_NEVER: &str = "Never: passwords, browsers, terminals or Windows settings. A bar with Stop stays on screen while a program is in use.";
const PC_WINDOWS_ONLY: &str = "Windows only for now";
const DENIED_LINE: &str = " grant.set changes permissions; only people can do this";
const DENIED_NEXT: &str = "next: ask the user (Settings › Permissions)";

#[derive(Clone, Debug, Deserialize)]
struct RoleLine {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct Roles {
    roles: Vec<RoleLine>,
}

#[derive(Debug, Deserialize)]
struct SettingRow {
    key: String,
    value: Value,
}

#[derive(Debug, Deserialize)]
struct SettingRows {
    rows: Vec<SettingRow>,
}

#[derive(Clone, Debug)]
struct RuleItem {
    row: RuleRow,
    what: String,
    class: Option<Class>,
}

#[derive(Debug, Default)]
struct Form {
    filter: String,
    picked: Option<String>,
    days: Option<u16>,
}

#[derive(Debug)]
enum Pending {
    Projects,
    Roles,
    Grants(ProjectId),
    Settings,
    Cell {
        project: ProjectId,
        role: Option<String>,
        was: GrantValue,
        words: String,
    },
    Leads {
        was: bool,
    },
    RuleAdd {
        project: ProjectId,
        action: String,
    },
    RuleRemove {
        id: RuleId,
        action: String,
    },
    Appearance {
        was_off: bool,
    },
    Mode {
        was_tell: bool,
    },
    Pc {
        was: bool,
    },
}

enum Do {
    Cell {
        project: ProjectId,
        role: Option<String>,
        to: GrantValue,
        words: String,
    },
    AllNone,
    Leads(bool),
    OpenForm,
    CloseForm,
    AddRule,
    AskRemoveRule(RuleId),
    CancelRemoveRule,
    RemoveRule(RuleId),
    Appearance(bool),
    Mode(bool),
    Pc(bool),
    Retry,
}

#[derive(Debug, Default)]
pub struct State {
    asked: bool,
    seen: u64,
    project: Option<ProjectId>,
    names: HashMap<ProjectId, String>,
    roles: Vec<RoleLine>,
    grants: HashMap<ProjectId, GrantsView>,
    requested: HashSet<ProjectId>,
    stale: HashSet<ProjectId>,
    text: String,
    appearance_off: bool,
    tell: bool,
    pc: bool,
    pending: HashMap<PortCommandId, Pending>,
    columns: Vec<(ProjectId, String)>,
    rules: Vec<RuleItem>,
    error: Option<String>,
    last: Option<String>,
    form: Option<Form>,
    confirm_rule: Option<RuleId>,
    ruleable: Vec<(&'static str, &'static str)>,
}

fn grant_word(value: GrantValue) -> &'static str {
    match value {
        GrantValue::None => "None",
        GrantValue::Read => "Read",
        GrantValue::Write => "Write",
        GrantValue::Project => "as project",
    }
}

fn grant_text(value: GrantValue) -> &'static str {
    match value {
        GrantValue::None => "none",
        GrantValue::Read => "read",
        GrantValue::Write => "write",
        GrantValue::Project => "project",
    }
}

fn next_value(value: GrantValue, project_row: bool) -> GrantValue {
    match (value, project_row) {
        (GrantValue::None, _) => GrantValue::Read,
        (GrantValue::Read, _) => GrantValue::Write,
        (GrantValue::Write, true) | (GrantValue::Project, _) => GrantValue::None,
        (GrantValue::Write, false) => GrantValue::Project,
    }
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn left_text(ms: UnixMs) -> String {
    match ms {
        ..HOUR_MS => "under an hour left".to_owned(),
        HOUR_MS..DAY_MS => format!("{}h left", (ms + HOUR_MS - 1) / HOUR_MS),
        _ => match (ms + DAY_MS - 1) / DAY_MS {
            1 => "1 day left".to_owned(),
            days => format!("{days} days left"),
        },
    }
}

fn ends_text(ms: UnixMs) -> String {
    left_text(ms).replace(" left", "")
}

impl State {
    fn name_of(&self, project: ProjectId) -> String {
        self.names
            .get(&project)
            .cloned()
            .unwrap_or_else(|| format!("project {}", project.0))
    }

    fn rebuild(&mut self) {
        let mut ids: Vec<ProjectId> = self.names.keys().copied().collect();
        ids.sort();
        if let Some(current) = self.project {
            ids.retain(|id| *id != current);
            ids.insert(0, current);
        }
        self.columns = ids
            .into_iter()
            .map(|id| {
                let label = if Some(id) == self.project {
                    format!("{} (this)", self.name_of(id))
                } else {
                    self.name_of(id)
                };
                (id, label)
            })
            .collect();
        let mut rules: Vec<RuleItem> = self
            .grants
            .values()
            .flat_map(|view| view.rules.iter())
            .map(|row| {
                let spec = catalogue().action(&row.action).ok();
                RuleItem {
                    what: match spec {
                        Some(spec) => spec.label.to_owned(),
                        None if row.action == EVERYTHING => "Allow all".to_owned(),
                        None if row.action == AUTO => "Auto".to_owned(),
                        None => row.action.clone(),
                    },
                    class: spec.map(|spec| spec.class),
                    row: row.clone(),
                }
            })
            .collect();
        rules.sort_by_key(|item| {
            (
                item.row.expires_ms.is_none(),
                item.row.expires_ms,
                item.row.id,
            )
        });
        rules.dedup_by_key(|item| item.row.id);
        self.rules = rules;
    }

    fn role_rows(&self) -> Vec<(String, String)> {
        let mut rows = vec![(LEAD_ROLE.to_owned(), "Lead".to_owned())];
        rows.extend(
            self.roles
                .iter()
                .filter(|role| role.id != LEAD_ROLE)
                .map(|role| (role.id.clone(), role.name.clone())),
        );
        rows
    }

    fn cell(&self, project: ProjectId, role: Option<&str>) -> Option<GrantValue> {
        let view = self.grants.get(&project)?;
        Some(match role {
            None => match view.project_value {
                GrantValue::Project => GrantValue::None,
                other => other,
            },
            Some(role) => view
                .roles
                .iter()
                .find(|(id, _)| id.as_str() == role)
                .map_or(GrantValue::Project, |(_, value)| *value),
        })
    }

    fn set_cell(&mut self, project: ProjectId, role: Option<&str>, value: GrantValue) {
        let Some(view) = self.grants.get_mut(&project) else {
            return;
        };
        match role {
            None => view.project_value = value,
            Some(role) => {
                view.roles.retain(|(id, _)| id.as_str() != role);
                if value != GrantValue::Project
                    && let Ok(id) = RoleId::try_from(role)
                {
                    view.roles.push((id, value));
                }
            }
        }
    }

    fn leads(&self) -> bool {
        self.project
            .and_then(|project| self.grants.get(&project))
            .or_else(|| self.grants.values().next())
            .is_some_and(|view| view.leads)
    }

    fn set_leads(&mut self, on: bool) {
        for view in self.grants.values_mut() {
            view.leads = on;
        }
    }

    fn reach(&self) -> String {
        let (mut reads, mut writes) = (0, 0);
        for (project, view) in &self.grants {
            if Some(*project) == self.project {
                continue;
            }
            let values = std::iter::once(&view.project_value)
                .chain(view.roles.iter().map(|(_, value)| value));
            for value in values {
                match value {
                    GrantValue::Read => reads += 1,
                    GrantValue::Write => writes += 1,
                    GrantValue::None | GrantValue::Project => {}
                }
            }
        }
        let lead = if self.leads() {
            "Lead sessions reach everything · "
        } else {
            ""
        };
        format!("{lead}{reads} read and {writes} write grants outside the own project")
    }

    fn rule_status(&self, now: UnixMs) -> String {
        let count = self.rules.len();
        if count == 0 {
            return "No rules · everything external or destructive asks you".to_owned();
        }
        let noun = if count == 1 { "rule" } else { "rules" };
        match self.rules.iter().find_map(|item| item.row.expires_ms) {
            Some(ends) => format!(
                "{count} {noun} · next one ends in {}",
                ends_text((ends - now).max(0))
            ),
            None => format!("{count} {noun} · none expire"),
        }
    }

    fn ask_status(&self) -> String {
        format!(
            "Appearance {} · MCP servers: {}",
            if self.appearance_off { "off" } else { "on" },
            if self.tell {
                "add and tell me"
            } else {
                "ask me first"
            }
        )
    }

    fn ask(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        resource: &str,
        params: Value,
        pending: Pending,
    ) {
        let id = port.read(resource, params, cx.person);
        self.pending.insert(id, pending);
    }

    fn act(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        action: &str,
        input: Value,
        pending: Pending,
    ) {
        let id = port.act(action, input, cx.person);
        self.pending.insert(id, pending);
    }

    fn ask_grants(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId) {
        self.requested.insert(project);
        let params = json!({"project": project.0});
        self.ask(port, cx, "grants", params, Pending::Grants(project));
    }

    fn sync(&mut self, ui: &Ui, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId) {
        let gone = kit::revisited(ui, &mut self.seen);
        if self.project != Some(project) {
            *self = State {
                seen: self.seen,
                project: Some(project),
                ..State::default()
            };
        }
        if gone || !self.asked {
            self.asked = true;
            self.requested.clear();
            self.stale.clear();
            let id = port.list_projects();
            self.pending.insert(id, Pending::Projects);
            self.ask(
                port,
                cx,
                "roles",
                json!({"project": project.0}),
                Pending::Roles,
            );
            self.ask(port, cx, "settings", json!({}), Pending::Settings);
            self.ask_grants(port, cx, project);
        }
        let stale: Vec<ProjectId> = self.stale.drain().collect();
        for id in stale {
            self.ask_grants(port, cx, id);
        }
        let missing: Vec<ProjectId> = self
            .columns
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !self.requested.contains(id))
            .collect();
        for id in missing {
            self.ask_grants(port, cx, id);
        }
    }

    fn run(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, todo: Vec<Do>) {
        for step in todo {
            match step {
                Do::Cell {
                    project,
                    role,
                    to,
                    words,
                } => self.send_cell(port, cx, project, role, to, words),
                Do::AllNone => self.all_none(port, cx),
                Do::Leads(on) => {
                    let was = self.leads();
                    self.set_leads(on);
                    self.act(
                        port,
                        cx,
                        GRANT_LEADS_SET,
                        json!({"on": on}),
                        Pending::Leads { was },
                    );
                }
                Do::OpenForm => {
                    if self.ruleable.is_empty() {
                        self.ruleable = catalogue()
                            .actions
                            .iter()
                            .filter(|spec| rule_refusal(spec.id).is_none())
                            .map(|spec| (spec.id, spec.label))
                            .collect();
                        self.ruleable.sort();
                    }
                    self.form = Some(Form::default());
                }
                Do::CloseForm => self.form = None,
                Do::AddRule => {
                    let (Some(form), Some(project)) = (&self.form, self.project) else {
                        continue;
                    };
                    let Some(action) = form.picked.clone() else {
                        continue;
                    };
                    let mut input = json!({"action": action, "project": project.0});
                    if let Some(days) = form.days {
                        input["days"] = json!(days);
                    }
                    self.act(
                        port,
                        cx,
                        APPROVAL_RULE_ADD,
                        input,
                        Pending::RuleAdd { project, action },
                    );
                }
                Do::AskRemoveRule(id) => self.confirm_rule = Some(id),
                Do::CancelRemoveRule => self.confirm_rule = None,
                Do::RemoveRule(id) => {
                    self.confirm_rule = None;
                    let action = self
                        .rules
                        .iter()
                        .find(|item| item.row.id == id)
                        .map(|item| item.row.action.clone())
                        .unwrap_or_default();
                    self.act(
                        port,
                        cx,
                        APPROVAL_RULE_REMOVE,
                        json!({"id": id.0}),
                        Pending::RuleRemove { id, action },
                    );
                }
                Do::Appearance(on) => {
                    let was_off = self.appearance_off;
                    self.appearance_off = !on;
                    self.act(
                        port,
                        cx,
                        SETTINGS_SET,
                        json!({"key": AGENTS_APPEARANCE, "flag": on, "layer": "app"}),
                        Pending::Appearance { was_off },
                    );
                }
                Do::Mode(tell) => {
                    let was_tell = self.tell;
                    self.tell = tell;
                    self.act(
                        port,
                        cx,
                        SETTINGS_SET,
                        json!({
                            "key": MCP_AGENT_ADD,
                            "text": if tell { "tell" } else { "ask" },
                            "layer": "app"
                        }),
                        Pending::Mode { was_tell },
                    );
                }
                Do::Pc(on) => {
                    let was = self.pc;
                    self.pc = on;
                    self.act(
                        port,
                        cx,
                        SETTINGS_SET,
                        json!({"key": PC_CONTROL, "flag": on, "layer": "app"}),
                        Pending::Pc { was },
                    );
                }
                Do::Retry => {
                    self.asked = false;
                    self.error = None;
                }
            }
        }
    }

    fn send_cell(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        project: ProjectId,
        role: Option<String>,
        to: GrantValue,
        words: String,
    ) {
        let Some(was) = self.cell(project, role.as_deref()) else {
            return;
        };
        self.set_cell(project, role.as_deref(), to);
        let mut input = json!({"project": project.0, "value": grant_text(to)});
        if let Some(role) = &role {
            input["role"] = json!(role);
        }
        self.act(
            port,
            cx,
            GRANT_SET,
            input,
            Pending::Cell {
                project,
                role,
                was,
                words,
            },
        );
    }

    fn all_none(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        let columns: Vec<(ProjectId, String)> = self.columns.clone();
        for (project, _) in columns {
            let name = self.name_of(project);
            if self
                .cell(project, None)
                .is_some_and(|v| v != GrantValue::None)
            {
                let words = format!("Project value in {name} → None");
                self.send_cell(port, cx, project, None, GrantValue::None, words);
            }
            let overrides: Vec<String> = self
                .grants
                .get(&project)
                .map(|view| {
                    view.roles
                        .iter()
                        .map(|(role, _)| role.as_str().to_owned())
                        .collect()
                })
                .unwrap_or_default();
            for role in overrides {
                let words = format!("{} in {name} → as project", capital(&role));
                self.send_cell(port, cx, project, Some(role), GrantValue::Project, words);
            }
        }
    }
}

fn put(ui: &Ui, at: egui::Pos2, width: f32, text: &str, font: FontId, ink: Color32) {
    let galley = kit::elided(ui, text, font, ink, width);
    ui.painter().galley(at, galley, ink);
}

fn card_title(ui: &mut Ui, theme: &Theme, title: &str, description: &str) {
    ui.label(
        RichText::new(title)
            .font(font_semibold(theme.text.dense))
            .color(theme.colors.text),
    );
    if !description.is_empty() {
        ui.label(
            RichText::new(description)
                .font(font_regular(theme.text.meta))
                .color(theme.colors.text_muted),
        );
    }
}

fn cell_colors(theme: &Theme, value: Option<GrantValue>) -> (Color32, Color32, Color32) {
    let c = theme.colors;
    match value {
        Some(GrantValue::Write) => (c.border_strong, c.text_strong, c.line_number),
        Some(GrantValue::Read) => (c.hover, c.text, c.border_strong),
        Some(GrantValue::None) => (c.surface, c.text_muted, c.border_strong),
        Some(GrantValue::Project) => (Color32::TRANSPARENT, c.text_disabled, c.border),
        None => (Color32::TRANSPARENT, c.text_disabled, c.border),
    }
}

fn grid_cell(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    id: &str,
    label: &str,
    value: Option<GrantValue>,
) -> bool {
    let (fill, ink, line) = cell_colors(theme, value);
    let response = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let fill = if response.is_pointer_button_down_on() && value.is_some() {
        theme.colors.selected
    } else if response.hovered() && value.is_some() {
        theme.colors.hover_strong
    } else {
        fill
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        fill,
        Stroke::new(1.0, line),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        value.map_or("…", grant_word),
        font_medium(theme.text.meta),
        ink,
    );
    let mut control = AgentControl::button(id, label)
        .action(GRANT_SET)
        .protected();
    if value.is_none() {
        control = control.disabled("still loading the grants");
    }
    control.attach(ui, &response);
    value.is_some() && response.on_hover_text(PEOPLE_ONLY).clicked()
}

fn grid(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let label_w = theme.space.s22 * 7.0;
    let gap = theme.space.s6;
    let count = state.columns.len().max(1);
    let wide = ui.available_width();
    let col_w = ((wide - label_w - gap * count as f32) / count as f32).max(theme.space.s22 * 4.0);
    let width = label_w + (col_w + gap) * count as f32;
    let row_h = theme.sizes.small_btn;
    let pitch = row_h + gap;
    let roles = state.role_rows();
    let total = 2 + roles.len();
    let scroll = ScrollArea::horizontal()
        .id_salt("permissions_grid")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let (area, _) =
                ui.allocate_exact_size(vec2(width, pitch * total as f32 - gap), Sense::hover());
            let clip = ui.clip_rect();
            let first = (((clip.top() - area.top()) / pitch).floor().max(0.0) as usize).min(total);
            let last = (((clip.bottom() - area.top()) / pitch).ceil().max(0.0) as usize).min(total);
            for index in first..last {
                let top = area.top() + pitch * index as f32;
                let label_rect =
                    Rect::from_min_size(pos2(area.left(), top), vec2(label_w - gap, row_h));
                let (name, role) = match index {
                    0 => ("Role ╲ agents in…".to_owned(), None),
                    1 => ("Project value".to_owned(), None),
                    n => {
                        let (id, name) = &roles[n - 2];
                        (name.clone(), Some(id.clone()))
                    }
                };
                let (font, ink) = match index {
                    0 => (font_regular(theme.text.micro), c.text_muted),
                    1 => (font_semibold(theme.text.dense), c.text),
                    _ => (font_regular(theme.text.dense), c.text),
                };
                kit::cell(ui, label_rect, &name, font, ink);
                for (column, (project, project_name)) in state.columns.iter().enumerate() {
                    let rect = Rect::from_min_size(
                        pos2(area.left() + label_w + (col_w + gap) * column as f32, top),
                        vec2(col_w, row_h),
                    );
                    if index == 0 {
                        kit::cell(
                            ui,
                            rect,
                            project_name,
                            font_regular(theme.text.micro),
                            c.text_muted,
                        );
                        continue;
                    }
                    let value = state.cell(*project, role.as_deref());
                    let id = match &role {
                        None => format!("permissions.cell:{}", project.0),
                        Some(role) => format!("permissions.cell.{role}:{}", project.0),
                    };
                    let place = state.name_of(*project);
                    let label =
                        format!("{name} in {place}: {}", value.map_or("loading", grant_word));
                    if grid_cell(ui, theme, rect, &id, &label, value)
                        && let Some(value) = value
                    {
                        let to = next_value(value, role.is_none());
                        todo.push(Do::Cell {
                            project: *project,
                            role: role.clone(),
                            to,
                            words: format!("{name} in {place} → {}", grant_word(to)),
                        });
                    }
                }
            }
        });
    scroll_bars(ui, scroll.id);
}

fn reach_card(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    kit::card(ui, theme, None, 12, |ui| {
        let all_none = Btn::new("permissions.all_none", "Set all to None")
            .protected()
            .action(GRANT_SET);
        let width = all_none.natural_width(ui, theme);
        kit::row(
            ui,
            theme,
            width,
            |ui| card_title(ui, theme, "Who may reach other projects", &state.reach()),
            |ui| {
                if all_none.clicked(ui, theme) {
                    todo.push(Do::AllNone);
                }
            },
        );
        let on = state.leads();
        kit::row(
            ui,
            theme,
            Switch::size(theme).x,
            |ui| {
                kit::title_desc(
                    ui,
                    theme,
                    "My lead sessions may act across the workspace",
                    "Leads get Read and Write everywhere; their heads keep the cells below.",
                )
            },
            |ui| {
                let response = Switch::new(
                    "permissions.leads",
                    "Lead sessions may act across the workspace",
                    on,
                )
                .protected()
                .action(GRANT_LEADS_SET)
                .show(ui, theme)
                .on_hover_text(PEOPLE_ONLY);
                if response.clicked() {
                    todo.push(Do::Leads(!on));
                }
            },
        );
        ui.add_space(theme.space.s10);
        grid(ui, theme, state, todo);
        ui.add_space(theme.space.s8);
        kit::muted_sized(ui, theme, GRID_HINT, theme.text.micro);
    });
}

fn days_left(item: &RuleItem, now: UnixMs) -> (String, f32) {
    match item.row.expires_ms {
        None => ("no expiry".to_owned(), 1.0),
        Some(ends) => {
            let span = (ends - item.row.created_ms).max(1) as f32;
            let left = (ends - now).max(0);
            (left_text(left), (left as f32 / span).clamp(0.0, 1.0))
        }
    }
}

fn who_text(item: &RuleItem) -> String {
    match (&item.row.role, item.row.session) {
        (Some(role), _) => format!("{} role", capital(role.as_str())),
        (None, Some(session)) => format!("session #{}", session.0),
        (None, None) => "Any agent".to_owned(),
    }
}

fn rule_row(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    item: &RuleItem,
    rect: Rect,
    now: UnixMs,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let inner = rect.shrink2(vec2(0.0, theme.space.s8));
    let icon_w = theme.sizes.icon_button;
    let exp_w = theme.space.s22 * 7.0;
    let chip_w = theme.space.s22 * 4.0;
    let gap = theme.space.s10;
    let remove = Rect::from_min_size(
        pos2(inner.right() - icon_w, rect.center().y - icon_w / 2.0),
        vec2(icon_w, icon_w),
    );
    let exp = Rect::from_min_max(
        pos2(remove.left() - gap - exp_w, inner.top()),
        pos2(remove.left() - gap, inner.bottom()),
    );
    let chip = Rect::from_min_size(
        pos2(
            inner.left(),
            rect.center().y - theme.text.chip * theme.text.line / 2.0 - 2.0,
        ),
        vec2(chip_w, theme.text.chip * theme.text.line + 4.0),
    );
    let text = Rect::from_min_max(
        pos2(chip.right() + gap, inner.top()),
        pos2(exp.left() - gap, inner.bottom()),
    );
    let ink = match item.class {
        Some(Class::External) => c.warn,
        Some(Class::Destructive) => c.error,
        _ => c.text_2,
    };
    let label = item.class.map_or("Rule".to_owned(), |class| {
        capital(crate::approvals::class_label(class))
    });
    ui.painter().rect(
        chip,
        CornerRadius::same(theme.radii.r6),
        c.surface,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    ui.painter().text(
        chip.center(),
        Align2::CENTER_CENTER,
        label,
        font_regular(theme.text.chip),
        ink,
    );
    let what = kit::elided(
        ui,
        &item.what,
        font_regular(theme.text.dense),
        c.text,
        text.width(),
    );
    let what_width = what.size().x;
    ui.painter().galley(text.left_top(), what, c.text);
    let id_x = text.left() + what_width + theme.space.s6;
    if id_x < text.right() {
        let drop = (theme.text.dense - theme.text.micro) * theme.text.line / 2.0;
        put(
            ui,
            pos2(id_x, text.top() + drop),
            text.right() - id_x,
            &item.row.action,
            FontId::monospace(theme.text.micro),
            c.text_muted,
        );
    }
    let sub = format!("{} · {}", who_text(item), state.name_of(item.row.project));
    put(
        ui,
        pos2(text.left(), text.top() + theme.text.dense * theme.text.line),
        text.width(),
        &sub,
        font_regular(theme.text.meta),
        c.text_muted,
    );
    let (words, share) = days_left(item, now);
    put(
        ui,
        exp.left_top(),
        exp.width(),
        &words,
        font_regular(theme.text.meta),
        c.text,
    );
    let bar_h = theme.space.s2 + 1.0;
    let track = Rect::from_min_size(
        pos2(
            exp.left(),
            exp.top() + theme.text.meta * theme.text.line + theme.space.s4,
        ),
        vec2(exp.width(), bar_h),
    );
    ui.painter()
        .rect_filled(track, CornerRadius::same(2), c.border);
    ui.painter().rect_filled(
        Rect::from_min_size(track.min, vec2(track.width() * share, bar_h)),
        CornerRadius::same(2),
        c.text_muted,
    );
    let id = format!("permissions.rule.remove:{}", item.row.id.0);
    let response = ui.interact(remove, ui.scope_id().with(&id), Sense::click());
    ui.painter().rect_filled(
        remove,
        CornerRadius::same(theme.radii.r7),
        kit::state_fill(
            theme,
            Some(kit::interaction(&response)),
            Color32::TRANSPARENT,
        ),
    );
    let arm = theme.sizes.icon_small / 2.0 - 1.0;
    let at = remove.center();
    let stroke = Stroke::new(
        1.5,
        if response.hovered() {
            c.text
        } else {
            c.text_muted
        },
    );
    ui.painter()
        .line_segment([at + vec2(-arm, -arm), at + vec2(arm, arm)], stroke);
    ui.painter()
        .line_segment([at + vec2(-arm, arm), at + vec2(arm, -arm)], stroke);
    let name = format!("Remove rule {}", item.what);
    AgentControl::button(id, name.as_str())
        .action(APPROVAL_RULE_REMOVE)
        .protected()
        .attach(ui, &response);
    if response.on_hover_text(PEOPLE_ONLY).clicked() {
        todo.push(Do::AskRemoveRule(item.row.id));
    }
}

fn form_view(ui: &mut Ui, theme: &Theme, state: &State, form: &mut Form, todo: &mut Vec<Do>) {
    let c = theme.colors;
    ui.add_space(theme.space.s8);
    let adding = state
        .pending
        .values()
        .any(|pending| matches!(pending, Pending::RuleAdd { .. }));
    let filter = TextBox::new("permissions.rule.filter", "Find an action")
        .hint("Find an action to allow without asking")
        .protected()
        .show(ui, theme, &mut form.filter);
    if kit::form_escape(ui) {
        todo.push(Do::CloseForm);
    } else if kit::entered(&filter) && form.picked.is_some() && !adding {
        todo.push(Do::AddRule);
    }
    let needle = form.filter.trim().to_lowercase();
    let matches: Vec<&(&str, &str)> = state
        .ruleable
        .iter()
        .filter(|(id, label)| {
            needle.is_empty()
                || id.to_lowercase().contains(&needle)
                || label.to_lowercase().contains(&needle)
        })
        .collect();
    ui.add_space(theme.space.s4);
    let row_h = theme.sizes.button;
    for (id, label) in matches.iter().take(SHOWN_ACTIONS).map(|pair| **pair) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
        let on = form.picked.as_deref() == Some(id);
        let control = format!("permissions.rule.pick:{}", id.replace('.', "_"));
        let response = ui.interact(rect, ui.scope_id().with(&control), Sense::click());
        AgentControl::row(control, label)
            .selected(on)
            .protected()
            .attach(ui, &response);
        let fill = if on {
            c.selected
        } else {
            kit::state_fill(
                theme,
                Some(kit::interaction(&response)),
                Color32::TRANSPARENT,
            )
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), fill);
        let inset = rect.shrink2(vec2(theme.space.s8, 0.0));
        let galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), font_regular(theme.text.dense), c.text);
        let label_w = galley.size().x;
        ui.painter().galley(
            pos2(inset.left(), rect.center().y - galley.size().y / 2.0),
            galley,
            c.text,
        );
        kit::cell(
            ui,
            Rect::from_min_max(
                pos2(inset.left() + label_w + theme.space.s8, rect.top()),
                inset.max,
            ),
            id,
            FontId::monospace(theme.text.micro),
            c.text_muted,
        );
        if response.on_hover_text(PEOPLE_ONLY).clicked() {
            form.picked = Some(id.to_owned());
        }
    }
    if matches.len() > SHOWN_ACTIONS {
        kit::muted_sized(
            ui,
            theme,
            &format!(
                "{} more match. Type to narrow the list.",
                matches.len() - SHOWN_ACTIONS
            ),
            theme.text.micro,
        );
    } else if matches.is_empty() {
        kit::muted_sized(
            ui,
            theme,
            "No action matches. Only actions that ask can have a rule.",
            theme.text.micro,
        );
    }
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        kit::muted(ui, theme, "Ends");
        let items: Vec<(&str, &str)> = EXPIRY.iter().map(|(id, label, _)| (*id, *label)).collect();
        let selected = EXPIRY.iter().position(|(_, _, days)| *days == form.days);
        if let Some(index) = Seg::new("permissions.rule.days", &items, selected)
            .protected()
            .show(ui, theme)
        {
            form.days = EXPIRY[index].2;
        }
    });
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        let off = if form.picked.is_none() {
            Some("Pick an action first")
        } else if adding {
            Some("waiting for the daemon's answer")
        } else {
            None
        };
        if Btn::new("permissions.rule.add.save", "Add rule")
            .primary()
            .off(off)
            .protected()
            .action(APPROVAL_RULE_ADD)
            .clicked(ui, theme)
        {
            todo.push(Do::AddRule);
        }
        if Btn::new("permissions.rule.add.cancel", "Cancel").clicked(ui, theme) {
            todo.push(Do::CloseForm);
        }
    });
    ui.add_space(theme.space.s8);
}

fn rules_card(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    form: &mut Option<Form>,
    todo: &mut Vec<Do>,
) {
    let now = now_ms();
    kit::card(ui, theme, None, 12, |ui| {
        let add = Btn::new("permissions.rule.add", "Add rule…")
            .primary()
            .protected();
        let width = add.natural_width(ui, theme);
        kit::row(
            ui,
            theme,
            width,
            |ui| {
                card_title(
                    ui,
                    theme,
                    "Actions agents may take without asking",
                    &state.rule_status(now),
                )
            },
            |ui| {
                if add.clicked(ui, theme) {
                    todo.push(if form.is_some() {
                        Do::CloseForm
                    } else {
                        Do::OpenForm
                    });
                }
            },
        );
        if let Some(form) = form {
            form_view(ui, theme, state, form, todo);
        }
        if let Some(item) = state
            .confirm_rule
            .and_then(|id| state.rules.iter().find(|item| item.row.id == id))
        {
            confirm_rule_removal(ui, theme, item, todo);
        }
        if state.rules.is_empty() {
            ui.add_space(theme.space.s10);
            ui.vertical_centered(|ui| kit::muted(ui, theme, NO_RULES));
            ui.add_space(theme.space.s10);
            return;
        }
        let row_h = (theme.text.dense + theme.text.meta) * theme.text.line + theme.space.s8 * 2.0;
        kit::rows(ui, theme, state.rules.len(), row_h, |ui, index, rect| {
            rule_row(ui, theme, state, &state.rules[index], rect, now, todo);
        });
    });
}

fn confirm_rule_removal(ui: &mut Ui, theme: &Theme, item: &RuleItem, todo: &mut Vec<Do>) {
    let c = theme.colors;
    if kit::form_escape(ui) {
        todo.push(Do::CancelRemoveRule);
    }
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "Remove the rule for {}? Agents will ask again.",
                item.what
            ))
            .font(font_regular(theme.text.small))
            .color(c.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let id = item.row.id.0;
            if Btn::new(&format!("permissions.rule.remove_confirm:{id}"), "Remove")
                .danger()
                .protected()
                .action(APPROVAL_RULE_REMOVE)
                .clicked(ui, theme)
            {
                todo.push(Do::RemoveRule(item.row.id));
            }
            if Btn::new(&format!("permissions.rule.remove_cancel:{id}"), "Cancel")
                .clicked(ui, theme)
            {
                todo.push(Do::CancelRemoveRule);
            }
        });
    });
    ui.add_space(theme.space.s8);
}

fn asks_card(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    kit::card(ui, theme, None, 12, |ui| {
        kit::row(
            ui,
            theme,
            0.0,
            |ui| {
                card_title(
                    ui,
                    theme,
                    "Settings agents may change for you",
                    &state.ask_status(),
                )
            },
            |_| {},
        );
        let on = !state.appearance_off;
        kit::row(
            ui,
            theme,
            Switch::size(theme).x,
            |ui| {
                kit::title_desc(
                    ui,
                    theme,
                    "Agents may change appearance when I ask",
                    "Theme, icons, density, fonts. You get a notice with Undo.",
                )
            },
            |ui| {
                let response = Switch::new(
                    "permissions.appearance",
                    "Agents may change appearance when I ask",
                    on,
                )
                .protected()
                .action(SETTINGS_SET)
                .show(ui, theme)
                .on_hover_text(PEOPLE_ONLY);
                if response.clicked() {
                    todo.push(Do::Appearance(!on));
                }
            },
        );
        let items = [
            ("permissions.mcp_add.ask", "Ask me first"),
            ("permissions.mcp_add.tell", "Add and tell me"),
        ];
        kit::row(
            ui,
            theme,
            theme.space.s22 * 10.0,
            |ui| {
                kit::title_desc(
                    ui,
                    theme,
                    "Agents may add MCP servers",
                    "A server an agent adds stays off until you turn it on.",
                )
            },
            |ui| {
                if let Some(index) = Seg::new("", &items, Some(usize::from(state.tell)))
                    .protected()
                    .action(SETTINGS_SET)
                    .show(ui, theme)
                    && (index == 1) != state.tell
                {
                    todo.push(Do::Mode(index == 1));
                }
            },
        );
    });
}

fn pc_card(ui: &mut Ui, theme: &Theme, on: bool, windows: bool, todo: &mut Vec<Do>) {
    let off = (!windows).then_some(PC_WINDOWS_ONLY);
    let on = on && windows;
    kit::card(ui, theme, None, 12, |ui| {
        kit::row(
            ui,
            theme,
            0.0,
            |ui| {
                card_title(
                    ui,
                    theme,
                    "Other programs on this PC",
                    match (off, on) {
                        (Some(reason), _) => reason,
                        (None, true) => "On · every use asks you first",
                        (None, false) => "Off · agents cannot see or use your other programs",
                    },
                )
            },
            |_| {},
        );
        kit::row(
            ui,
            theme,
            Switch::size(theme).x,
            |ui| kit::title_desc(ui, theme, PC_SWITCH, PC_ALLOWS),
            |ui| {
                let response = Switch::new("permissions.pc", PC_SWITCH, on)
                    .off(off)
                    .protected()
                    .action(SETTINGS_SET)
                    .show(ui, theme);
                if off.is_none() && response.on_hover_text(PEOPLE_ONLY).clicked() {
                    todo.push(Do::Pc(!on));
                }
            },
        );
        ui.add_space(theme.space.s8);
        kit::muted_sized(ui, theme, PC_NEVER, theme.text.micro);
    });
}

fn denied_box(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let font = FontId::monospace(theme.text.micro);
    let mut job = LayoutJob::default();
    job.append(
        "not_allowed:",
        0.0,
        TextFormat {
            font_id: font.clone(),
            color: c.error,
            ..Default::default()
        },
    );
    job.append(
        DENIED_LINE,
        0.0,
        TextFormat {
            font_id: font.clone(),
            color: c.text_2,
            ..Default::default()
        },
    );
    job.append(
        &format!("\n{DENIED_NEXT}"),
        0.0,
        TextFormat {
            font_id: font,
            color: c.text_2,
            ..Default::default()
        },
    );
    Frame::new()
        .fill(c.bg)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(theme.radii.r7))
        .inner_margin(Margin::same(theme.space.s8 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(job);
        });
}

fn rail(ui: &mut Ui, theme: &Theme, state: &State) {
    let c = theme.colors;
    Frame::new()
        .fill(c.panel)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r9))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s4;
            kit::heading(ui, theme, "What agents may do here");
            ui.add_space(theme.space.s8);
            ui.label(
                RichText::new("Read")
                    .font(font_semibold(theme.text.meta))
                    .color(c.ok),
            );
            kit::mono(ui, theme, "forge_read(\"grants\")", c.text_2);
            kit::note(ui, theme, "what this turn may reach and why a call was refused");
            ui.add_space(theme.space.s8);
            ui.label(
                RichText::new("Change · nothing")
                    .font(font_semibold(theme.text.meta))
                    .color(c.error),
            );
            kit::note(
                ui,
                theme,
                "Every control on this page is people-only. Agents can never approve their own requests or change their own permissions.",
            );
            ui.add_space(theme.space.s8);
            kit::note(ui, theme, "If an agent tries, it gets:");
            denied_box(ui, theme);
            if !state.text.is_empty() {
                ui.add_space(theme.space.s8);
                kit::note(ui, theme, "This project now, as an agent reads it");
                kit::mono(ui, theme, &state.text, c.text_2);
            }
            ui.add_space(theme.space.s8);
            kit::row_line(ui, theme);
            ui.add_space(theme.space.s8);
            kit::muted_sized(ui, theme, "Last change", theme.text.micro);
            kit::muted(
                ui,
                theme,
                state
                    .last
                    .as_deref()
                    .unwrap_or("No change yet in this window"),
            );
            kit::muted_sized(
                ui,
                theme,
                "Changes here are always yours.",
                theme.text.micro,
            );
        });
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let top = ui.cursor().top();
    let right = ui.max_rect().right();
    kit::page_header(
        ui,
        &theme,
        Page::Permissions.title(),
        Page::Permissions.summary(),
    );
    let title_top = top + theme.text.dense * theme.text.line + theme.space.s4;
    let title_row = egui::Rect::from_min_max(
        egui::pos2(ui.max_rect().left(), title_top),
        egui::pos2(right, title_top + theme.text.page_title * theme.text.line),
    );
    let mut chip_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(title_row)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    kit::chip(&mut chip_ui, &theme, "People only", theme.colors.text_2);
    ui.add_space(theme.space.s22);
    let Some(project) = cx.project else {
        kit::note(ui, &theme, "Open a project to see its permissions.");
        return;
    };
    state.sync(ui, port, cx, project);
    let mut todo = Vec::new();
    if let Some(error) = state.error.clone()
        && kit::banner(ui, &theme, &error, Some(("permissions.retry", "Retry")))
    {
        todo.push(Do::Retry);
    }
    let mut form = state.form.take();
    let rail_w = theme.space.s22 * 13.0 + theme.space.s14;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s18;
        let left = (ui.available_width() - rail_w - theme.space.s18).max(0.0);
        ui.vertical(|ui| {
            ui.set_width(left);
            ui.spacing_mut().item_spacing.y = theme.space.s14;
            reach_card(ui, &theme, state, &mut todo);
            rules_card(ui, &theme, state, &mut form, &mut todo);
            asks_card(ui, &theme, state, &mut todo);
            pc_card(ui, &theme, state.pc, cfg!(windows), &mut todo);
        });
        ui.vertical(|ui| {
            ui.set_width(rail_w);
            rail(ui, &theme, state);
        });
    });
    state.form = form;
    state.run(port, cx, todo);
}

fn rules_of(value: &Value) -> Option<RuleRow> {
    serde_json::from_value(value.get("rule")?.clone()).ok()
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(pending) = state.pending.remove(&id) else {
        return;
    };
    match (pending, result) {
        (Pending::Projects, Ok(PortOutcome::ProjectsListed { projects })) => {
            for project in projects {
                state.names.insert(project.id, project.name.clone());
            }
            if let Some(current) = state.project {
                state
                    .names
                    .entry(current)
                    .or_insert_with(|| "this project".to_owned());
            }
            state.rebuild();
        }
        (Pending::Roles, Ok(PortOutcome::Read { outcome, .. })) => {
            match decode_view::<Roles>(outcome) {
                Ok(list) => state.roles = list.roles,
                Err(message) => state.error = Some(message),
            }
        }
        (Pending::Grants(project), Ok(PortOutcome::Read { outcome, .. })) => {
            match decode_view::<GrantsView>(outcome) {
                Ok(view) => {
                    state.grants.insert(project, view);
                    if Some(project) == state.project {
                        state.text = outcome.text.clone();
                        state
                            .names
                            .entry(project)
                            .or_insert_with(|| "this project".to_owned());
                    }
                    state.error = None;
                    state.rebuild();
                }
                Err(message) => state.error = Some(message),
            }
        }
        (Pending::Settings, Ok(PortOutcome::Read { outcome, .. })) => {
            if let Ok(view) = decode_view::<SettingRows>(outcome) {
                for row in view.rows {
                    match (row.key.as_str(), &row.value) {
                        (AGENTS_APPEARANCE, Value::Bool(on)) => state.appearance_off = !on,
                        (MCP_AGENT_ADD, Value::String(mode)) => state.tell = mode == "tell",
                        (PC_CONTROL, Value::Bool(on)) => state.pc = *on,
                        _ => {}
                    }
                }
            }
        }
        (
            Pending::Cell {
                project,
                role,
                was,
                words,
            },
            result,
        ) => match result {
            Ok(_) => state.last = Some(format!("You · {words} · just now")),
            Err(message) => {
                state.set_cell(project, role.as_deref(), was);
                state.error = Some(message.clone());
            }
        },
        (Pending::Leads { was }, result) => match result {
            Ok(_) => {
                let on = !was;
                state.last = Some(format!(
                    "You · lead switch {} · just now",
                    if on { "on" } else { "off" }
                ));
            }
            Err(message) => {
                state.set_leads(was);
                state.error = Some(message.clone());
            }
        },
        (Pending::RuleAdd { project, action }, result) => match result {
            Ok(PortOutcome::Acted { outcome, .. }) => {
                match rules_of(&outcome.data) {
                    Some(row) => {
                        if let Some(view) = state.grants.get_mut(&project) {
                            view.rules.push(row);
                        }
                        state.rebuild();
                    }
                    None => {
                        state.stale.insert(project);
                    }
                }
                state.form = None;
                state.last = Some(format!("You · added rule {action} · just now"));
            }
            Ok(_) => {}
            Err(message) => state.error = Some(message.clone()),
        },
        (Pending::RuleRemove { id, action }, result) => match result {
            Ok(_) => {
                for view in state.grants.values_mut() {
                    view.rules.retain(|rule| rule.id != id);
                }
                state.rebuild();
                state.last = Some(format!("You · removed rule {action} · just now"));
            }
            Err(message) => state.error = Some(message.clone()),
        },
        (Pending::Appearance { was_off }, result) => match result {
            Ok(_) => {
                state.last = Some(format!(
                    "You · agents may change appearance {} · just now",
                    if state.appearance_off { "off" } else { "on" }
                ));
            }
            Err(message) => {
                state.appearance_off = was_off;
                state.error = Some(message.clone());
            }
        },
        (Pending::Pc { was }, result) => match result {
            Ok(_) => {
                state.last = Some(format!(
                    "You · other programs on this PC {} · just now",
                    if state.pc { "on" } else { "off" }
                ));
            }
            Err(message) => {
                state.pc = was;
                state.error = Some(message.clone());
            }
        },
        (Pending::Mode { was_tell }, result) => match result {
            Ok(_) => {
                state.last = Some(format!(
                    "You · MCP servers: {} · just now",
                    if state.tell {
                        "add and tell me"
                    } else {
                        "ask me first"
                    }
                ));
            }
            Err(message) => {
                state.tell = was_tell;
                state.error = Some(message.clone());
            }
        },
        (_, Err(message)) => state.error = Some(message.clone()),
        (_, Ok(_)) => {}
    }
}

pub fn reconnected(state: &mut State) {
    state.asked = false;
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == RULE_CHANGED && state.pending.is_empty() {
        state.asked = false;
    }
    if event.kind != SETTINGS_CHANGED {
        return;
    }
    let grant_key = event
        .payload
        .get("key")
        .and_then(Value::as_str)
        .is_some_and(|key| key.starts_with("workspace.grant") || key == PC_CONTROL);
    if grant_key {
        state.asked = false;
    }
}
