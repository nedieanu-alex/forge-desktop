use egui::{Align2, Color32, CursorIcon, Frame, Rect, ScrollArea, Sense, Stroke, Ui, pos2, vec2};
use forge_core::acp::AgentId;
use forge_core::agent::ModelId;
use forge_core::engine::EngineKind;
use forge_core::hydra::{EngineSpec, builtin_recipes};
use forge_core::ipc::EngineInfo;
use forge_core::ipc_settings::SettingsView;
use forge_core::{Event, ProjectId};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Cx;
use super::kit::{self, Btn, Choice, Dropdown, TextBox};
use super::skills::is_stale;
use crate::agent::pairs::{DEFAULT_KEY, PairList, PairListRow};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::composer::agent_picker::{engine_dot, model_efforts};
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::popups::{self, DialogChoice};
use crate::shell::{Toast, ToastTone};
use crate::theme::{Theme, font_medium, font_regular};

const VISIBLE_ROWS: f32 = 6.0;
const MAX_ROLES: usize = 6;
const MIN_HEADS: u8 = 1;
const MAX_HEADS: u8 = 8;
const LABEL_MAX: usize = 60;
const ID_MAX: usize = 24;
const BUILT_IN: &str = "Built into Forge, so it can't be changed here.";
const ENGINES: [(&str, &str); 3] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
];
const EFFORTS: [&str; 5] = ["", "low", "medium", "high", "max"];

#[derive(Clone, Debug, Default, PartialEq)]
struct Spec {
    engine: String,
    agent: String,
    model: String,
    effort: String,
}

impl Spec {
    fn of(engine: &str) -> Self {
        Spec {
            engine: engine.to_owned(),
            ..Spec::default()
        }
    }

    fn from_spec(spec: &EngineSpec) -> Self {
        let engine = serde_json::to_value(spec.engine)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        Spec {
            engine,
            agent: spec
                .agent
                .as_ref()
                .map(|agent| agent.as_str().to_owned())
                .unwrap_or_default(),
            model: spec
                .model
                .as_ref()
                .map(|model| model.as_str().to_owned())
                .unwrap_or_default(),
            effort: spec
                .effort
                .as_ref()
                .map(|effort| effort.as_str().to_owned())
                .unwrap_or_default(),
        }
    }

    fn json(&self) -> Value {
        let text = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        let mut out = json!({
            "engine": self.engine,
            "model": text(&self.model),
            "effort": text(&self.effort),
        });
        if let Some(agent) = text(&self.agent) {
            out["agent"] = json!(agent);
        }
        out
    }

    fn engine_name(&self) -> String {
        ENGINES
            .iter()
            .find(|(slug, _)| *slug == self.engine)
            .map_or_else(|| self.engine.clone(), |(_, name)| (*name).to_owned())
    }

    fn short(&self) -> String {
        if self.model.is_empty() {
            self.engine_name()
        } else {
            self.model.clone()
        }
    }

    fn engine_kind(&self) -> Option<EngineKind> {
        serde_json::from_value(json!(self.engine)).ok()
    }

    fn info<'a>(&self, engines: &'a [EngineInfo]) -> Option<&'a EngineInfo> {
        let kind = self.engine_kind()?;
        let agent = AgentId::try_from(self.agent.as_str()).ok();
        engines.iter().find(|info| info.is(kind, agent.as_ref()))
    }

    fn change_engine(&mut self, engine: &str) {
        if self.engine != engine {
            self.engine = engine.to_owned();
            self.agent.clear();
            self.model.clear();
            self.effort.clear();
        }
    }

    fn change_model(&mut self, model: &str, info: Option<&EngineInfo>) {
        self.model = model.to_owned();
        let efforts = info
            .zip(ModelId::try_from(model).ok())
            .map_or_else(Vec::new, |(info, id)| model_efforts(info, Some(&id)));
        if !self.effort.is_empty()
            && !efforts.is_empty()
            && !efforts.iter().any(|level| level.as_str() == self.effort)
        {
            self.effort.clear();
        }
    }
}

struct Options {
    values: Vec<String>,
    choices: Vec<Choice>,
    current: usize,
}

type Item = (String, String, Option<Color32>);

impl Options {
    fn build(mut items: Vec<Item>, current: &str) -> Self {
        if !items.iter().any(|(value, ..)| value == current) {
            items.push((current.to_owned(), current.to_owned(), None));
        }
        let at = items.iter().position(|(value, ..)| value == current);
        let mut values = Vec::new();
        let mut choices = Vec::new();
        for (value, label, dot) in items {
            let key = if value.is_empty() { "default" } else { &value };
            let choice = Choice::new(key, &label);
            choices.push(match dot {
                Some(dot) => choice.dot(dot),
                None => choice,
            });
            values.push(value);
        }
        Options {
            values,
            choices,
            current: at.unwrap_or(0),
        }
    }

    fn pick(&self, index: Option<usize>) -> Option<&str> {
        index
            .and_then(|index| self.values.get(index))
            .map(String::as_str)
    }
}

type Row = PairListRow;

#[derive(Clone, Debug, Deserialize)]
struct RoleRow {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct Roles {
    roles: Vec<RoleRow>,
}

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    id: String,
    label: String,
    lead: Spec,
    roles: Vec<(String, Spec)>,
    per_role: bool,
    max_heads: u8,
    rev: Option<u64>,
    built_in: bool,
    is_new: bool,
}

impl Draft {
    fn of(row: &Row) -> Self {
        let roles: Vec<(String, Spec)> = row
            .role_specs
            .iter()
            .map(|(id, spec)| (id.clone(), Spec::from_spec(spec)))
            .collect();
        let per_role = roles.windows(2).any(|pair| pair[0].1 != pair[1].1);
        Draft {
            id: row.id.clone(),
            label: row.label.clone(),
            lead: Spec::from_spec(&row.lead_spec),
            roles,
            per_role,
            max_heads: row.max_heads.clamp(MIN_HEADS, MAX_HEADS),
            rev: row.rev,
            built_in: row.built_in,
            is_new: false,
        }
    }

    fn fresh(known: &[RoleRow]) -> Self {
        let ids: Vec<String> = if known.is_empty() {
            vec!["worker".to_owned()]
        } else {
            known
                .iter()
                .take(MAX_ROLES)
                .map(|role| role.id.clone())
                .collect()
        };
        Draft {
            id: String::new(),
            label: String::new(),
            lead: Spec::of("claude"),
            roles: ids.into_iter().map(|id| (id, Spec::of("codex"))).collect(),
            per_role: false,
            max_heads: 2,
            rev: None,
            built_in: false,
            is_new: true,
        }
    }

    fn copy(&self) -> Self {
        let label: String = format!("{} copy", self.label)
            .chars()
            .take(LABEL_MAX)
            .collect();
        Draft {
            id: String::new(),
            label,
            rev: None,
            built_in: false,
            is_new: true,
            ..self.clone()
        }
    }

    fn pair_id(&self) -> String {
        if self.is_new {
            slug(&self.label)
        } else {
            self.id.clone()
        }
    }

    fn why_not(&self) -> Option<&'static str> {
        if self.built_in {
            Some("Built in, so it can't be changed here")
        } else if self.label.trim().is_empty() {
            Some("Name the pair first")
        } else if self.label.trim().chars().count() > LABEL_MAX {
            Some("Name: 60 characters at most")
        } else if self.pair_id().is_empty() {
            Some("Name needs a letter or a digit")
        } else if self.roles.is_empty() {
            Some("Add at least one role")
        } else {
            None
        }
    }

    fn doc(&self) -> String {
        let roles: serde_json::Map<String, Value> = self
            .roles
            .iter()
            .map(|(id, spec)| (id.clone(), spec.json()))
            .collect();
        json!({
            "id": self.pair_id(),
            "label": self.label.trim(),
            "lead": self.lead.json(),
            "roles": roles,
            "max_heads": self.max_heads.clamp(MIN_HEADS, MAX_HEADS),
        })
        .to_string()
    }

    fn summary(&self) -> String {
        summary_of(
            &self.lead,
            self.roles.iter().map(|(_, spec)| spec),
            self.max_heads,
        )
    }
}

fn summary_of<'a>(lead: &Spec, mut heads: impl Iterator<Item = &'a Spec>, max: u8) -> String {
    let first = heads.next();
    let same = first.is_some_and(|first| heads.all(|spec| spec == first));
    let word = match first {
        Some(first) if same => first.short(),
        _ => "per role".to_owned(),
    };
    format!("{} → {word} ×{max}", lead.short())
}

fn slug(label: &str) -> String {
    let mut out = String::new();
    for ch in label.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(ID_MAX);
    out.trim_matches('-').to_owned()
}

#[derive(Clone, Debug, PartialEq)]
struct Notice {
    text: String,
    stale: bool,
}

#[derive(Clone, Debug)]
enum Pending {
    Save { id: String, label: String },
    Remove { id: String, label: String },
    Restore,
    Default { id: String },
}

#[derive(Debug, Default)]
pub struct State {
    rows: Vec<Row>,
    listed: bool,
    roles: Vec<RoleRow>,
    default: Option<String>,
    loaded_for: Option<Option<ProjectId>>,
    reload: bool,
    list_read: Option<PortCommandId>,
    roles_read: Option<PortCommandId>,
    settings_read: Option<PortCommandId>,
    acts: Vec<(PortCommandId, Pending)>,
    draft: Option<Draft>,
    base: Option<Draft>,
    ask: Option<Ask>,
    confirm_remove: bool,
    roles_error: Option<String>,
    settings_error: Option<String>,
    reselect: Option<String>,
    auto_opened: bool,
    notice: Option<Notice>,
    toast: Option<Toast>,
}

#[derive(Clone, Debug)]
enum Ask {
    New,
    Open(String),
    Duplicate,
    Close,
}

enum EditAct {
    Save,
    AskRemove,
    CancelRemove,
    Remove,
    MakeDefault,
    Duplicate,
    Reload,
}

impl State {
    fn sync(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        if self.loaded_for != Some(cx.project) {
            self.loaded_for = Some(cx.project);
            self.reload = true;
        }
        if self.reload {
            self.reload = false;
            self.roles_error = None;
            self.settings_error = None;
            self.list_read = Some(port.read("pairs", json!({}), cx.person));
            self.settings_read = Some(port.read("settings", json!({}), cx.person));
            let params = cx
                .project
                .map_or_else(|| json!({}), |project| json!({"project": project.0}));
            self.roles_read = Some(port.read("roles", params, cx.person));
        }
        if !self.auto_opened
            && self.draft.is_none()
            && let Some(first) = self.rows.first()
        {
            self.auto_opened = true;
            let first = Draft::of(first);
            self.set_draft(Some(first));
        }
    }

    fn set_draft(&mut self, draft: Option<Draft>) {
        self.base.clone_from(&draft);
        self.draft = draft;
    }

    fn built_in_missing(&self) -> bool {
        self.listed
            && builtin_recipes()
                .iter()
                .any(|pair| !self.rows.iter().any(|row| row.id == pair.id.as_str()))
    }

    fn dirty(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| self.base.as_ref() != Some(draft))
    }

    fn request(&mut self, ask: Ask) {
        if self.dirty() {
            self.ask = Some(ask);
        } else {
            self.go(ask);
        }
    }

    fn go(&mut self, ask: Ask) {
        self.notice = None;
        let next = match ask {
            Ask::New => Some(Draft::fresh(&self.roles)),
            Ask::Open(id) => self.rows.iter().find(|row| row.id == id).map(Draft::of),
            Ask::Duplicate => self.draft.as_ref().map(Draft::copy),
            Ask::Close => None,
        };
        self.set_draft(next);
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
    kit::page_header(
        ui,
        &theme,
        "Hydra pairs",
        "A lead plus the heads it may start. The pair is binding: the lead can't change a head's model.",
    );
    ui.add_space(theme.space.s18);
    state.sync(port, cx);
    let asking = state.ask.is_some();
    ui.spacing_mut().item_spacing.y = theme.space.s8;
    let read_error = [&state.roles_error, &state.settings_error]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    if !read_error.is_empty()
        && kit::banner(
            ui,
            &theme,
            &format!("Could not read the pairs setup: {read_error}"),
            Some(("pairs.reads.retry", "Try again")),
        )
    {
        state.reload = true;
    }
    let mut new_pair = false;
    let mut restore = false;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::heading(ui, &theme, "Pairs");
        kit::right_row(ui, &theme, |ui| {
            new_pair = Btn::new("pairs.new", "New pair")
                .primary()
                .clicked(ui, &theme);
            if state.built_in_missing() {
                restore = Btn::new("pairs.restore", "Restore built-in pairs")
                    .action("pair.restore")
                    .protected()
                    .clicked(ui, &theme);
            }
        });
    });
    if restore {
        let command = port.act("pair.restore", json!({}), cx.person);
        state.acts.push((command, Pending::Restore));
    }
    if new_pair {
        state.request(Ask::New);
    }
    if let Some(index) = list(ui, &theme, state)
        && let Some(id) = state.rows.get(index).map(|row| row.id.clone())
    {
        state.request(Ask::Open(id));
    }
    if state.draft.is_none()
        && let Some(notice) = &state.notice
    {
        kit::banner(ui, &theme, &notice.text, None);
    }
    ui.add_space(theme.space.s10);
    if let Some(act) = editor(ui, &theme, cx.engines, state) {
        run(state, act, port, cx);
    }
    if asking {
        match popups::discard_dialog(ui, &theme) {
            DialogChoice::Confirmed => {
                if let Some(ask) = state.ask.take() {
                    state.go(ask);
                }
            }
            DialogChoice::Cancelled => state.ask = None,
            DialogChoice::Pending => {}
        }
    } else if state.draft.is_some() && kit::form_escape(ui) {
        state.request(Ask::Close);
    }
}

fn list(ui: &mut Ui, theme: &Theme, state: &State) -> Option<usize> {
    let c = theme.colors;
    let row_h = theme.space.s10 * 2.0 + theme.text.dense * theme.text.line;
    let selected = state
        .draft
        .as_ref()
        .filter(|draft| !draft.is_new)
        .map(|draft| draft.id.as_str());
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(theme.radii.r9)
        .inner_margin(theme.space.s4)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            if state.rows.is_empty() {
                let (empty, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h * 2.0), Sense::hover());
                ui.painter().text(
                    empty.center(),
                    Align2::CENTER_CENTER,
                    "No pairs yet. New pair makes the first one.",
                    font_regular(theme.text.dense),
                    c.text_muted,
                );
                return None;
            }
            let out = ScrollArea::vertical()
                .id_salt("pairs.list")
                .max_height(row_h * VISIBLE_ROWS)
                .auto_shrink([false, true])
                .show_rows(ui, row_h, state.rows.len(), |ui, range| {
                    let mut picked = None;
                    for index in range {
                        let row = &state.rows[index];
                        let is_default = state.default.as_deref() == Some(row.id.as_str());
                        let on = selected == Some(row.id.as_str());
                        if pair_row(ui, theme, row, on, is_default, row_h) {
                            picked = Some(index);
                        }
                    }
                    picked
                });
            let shown = out.inner_rect.height() / row_h;
            let first = (out.state.clamped_offset().y / row_h) as usize + 1;
            agent_list(
                ui,
                out.id,
                state.rows.len(),
                first,
                (first + shown as usize).min(state.rows.len()),
            );
            scroll_bars(ui, out.id);
            out.inner
        })
        .inner
}

fn pair_row(
    ui: &mut Ui,
    theme: &Theme,
    row: &Row,
    selected: bool,
    is_default: bool,
    row_h: f32,
) -> bool {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
    let id = format!("pairs.pick.{}", row.id);
    let response = ui.interact(rect, ui.scope_id().with(&id), Sense::click());
    let rest = if selected {
        c.hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(
        rect,
        theme.radii.r7,
        kit::state_fill(theme, Some(kit::interaction(&response)), rest),
    );
    let y = rect.center().y;
    let radio = pos2(rect.left() + theme.space.s14, y);
    let ring = if selected { c.text } else { c.border_strong };
    ui.painter()
        .circle_stroke(radio, theme.space.s6 + 1.0, Stroke::new(1.5, ring));
    if selected {
        ui.painter()
            .circle_filled(radio, theme.space.s4 - 1.0, c.text);
    }
    let name_x = radio.x + theme.space.s22;
    let name_w = theme.space.s22 * 7.0;
    let name = kit::elided(
        ui,
        &row.label,
        font_medium(theme.text.dense),
        c.text,
        name_w,
    );
    ui.painter()
        .galley(pos2(name_x, y - name.size().y / 2.0), name, c.text);
    let draft = Draft::of(row);
    let summary_x = name_x + name_w + theme.space.s10;
    let src = if row.built_in {
        "built-in recipe"
    } else {
        "yours"
    };
    let src_w = theme.space.s22 * 6.0;
    let chip_w = kit::chip_width(ui, theme, "default");
    let tail = rect.right() - theme.space.s10 - chip_w;
    let src_x = tail - theme.space.s10 - src_w;
    let summary = kit::elided(
        ui,
        &draft.summary(),
        egui::FontId::monospace(theme.text.small),
        c.text_2,
        (src_x - summary_x - theme.space.s10).max(0.0),
    );
    ui.painter().galley(
        pos2(summary_x, y - summary.size().y / 2.0),
        summary,
        c.text_2,
    );
    let src = kit::elided(ui, src, font_regular(theme.text.meta), c.text_muted, src_w);
    ui.painter()
        .galley(pos2(src_x, y - src.size().y / 2.0), src, c.text_muted);
    if is_default {
        let mut chip_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
            pos2(tail, y - theme.space.s10),
            vec2(chip_w, theme.space.s10 * 2.0),
        )));
        kit::chip(&mut chip_ui, theme, "default", c.text_2);
    }
    AgentControl::button(id, row.label.clone())
        .selected(selected)
        .attach(ui, &response);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn spec_row(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    prefix: &str,
    spec: &mut Spec,
    off: Option<&str>,
) -> bool {
    let colors = theme.colors;
    let engine_items: Vec<Item> = ENGINES
        .iter()
        .map(|(slug, name)| {
            let dot = serde_json::from_value(json!(slug))
                .ok()
                .map(|kind| engine_dot(&colors, kind));
            ((*slug).to_owned(), (*name).to_owned(), dot)
        })
        .collect();
    let mut engine_options = Options::build(engine_items, &spec.engine);
    if let Some(dot) = spec.engine_kind().map(|kind| engine_dot(&colors, kind))
        && let Some(choice) = engine_options.choices.get_mut(engine_options.current)
    {
        choice.dot = Some(dot);
        choice.label = spec.engine_name();
    }
    let picked = Dropdown::new(
        &format!("{prefix}.engine"),
        &engine_options.choices,
        engine_options.current,
    )
    .off(off)
    .show(ui, theme);
    if let Some(engine) = engine_options.pick(picked) {
        spec.change_engine(engine);
    }

    let info = spec.info(engines);
    let models: Vec<Item> = info
        .map(|info| {
            info.models
                .iter()
                .map(|row| (row.id.as_str().to_owned(), row.name.clone(), None))
                .collect()
        })
        .unwrap_or_default();
    let model_id = format!("{prefix}.model");
    let mut entered = false;
    if models.is_empty() {
        let field = TextBox::new(&model_id, "Model")
            .hint("default model")
            .width(theme.space.s22 * 7.0)
            .off(off)
            .show(ui, theme, &mut spec.model);
        entered = kit::entered(&field);
    } else {
        let mut items: Vec<Item> = vec![(String::new(), "default model".to_owned(), None)];
        items.extend(models);
        let options = Options::build(items, &spec.model);
        let picked = Dropdown::new(&model_id, &options.choices, options.current)
            .width(theme.space.s22 * 7.0)
            .off(off)
            .show(ui, theme);
        if let Some(model) = options.pick(picked) {
            spec.change_model(model, info);
        }
    }

    let known = ModelId::try_from(spec.model.as_str()).ok();
    let levels: Vec<String> = match info {
        Some(info) => model_efforts(info, known.as_ref())
            .iter()
            .map(|level| level.as_str().to_owned())
            .collect(),
        None => EFFORTS
            .iter()
            .filter(|level| !level.is_empty())
            .map(|level| (*level).to_owned())
            .collect(),
    };
    let mut items: Vec<Item> = vec![(String::new(), "default".to_owned(), None)];
    items.extend(
        levels
            .iter()
            .map(|level| (level.clone(), level.clone(), None)),
    );
    let options = Options::build(items, &spec.effort);
    let none_off = (info.is_some() && levels.is_empty() && spec.effort.is_empty())
        .then_some("This engine takes no effort setting");
    let picked = Dropdown::new(
        &format!("{prefix}.effort"),
        &options.choices,
        options.current,
    )
    .off(off.or(none_off))
    .show(ui, theme);
    if let Some(effort) = options.pick(picked) {
        spec.effort = effort.to_owned();
    }
    entered
}

fn editor(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    state: &mut State,
) -> Option<EditAct> {
    let notice = state.notice.clone();
    let known = state.roles.clone();
    let default = state.default.clone();
    let confirming = state.confirm_remove;
    let saving = state
        .acts
        .iter()
        .any(|(_, pending)| matches!(pending, Pending::Save { .. }));
    let mut entered = false;
    let draft = state.draft.as_mut()?;
    let mut act = None;
    let off = draft
        .built_in
        .then_some("Built in, so it can't be changed here");
    ui.horizontal(|ui| {
        kit::heading(ui, theme, &format!("Edit · {}", draft.label));
        if draft.built_in {
            kit::note(ui, theme, BUILT_IN);
        }
    });
    if let Some(notice) = notice {
        let retry = notice
            .stale
            .then_some(("pairs.reload", "Load the newer version"));
        if kit::banner(ui, theme, &notice.text, retry) {
            act = Some(EditAct::Reload);
        }
    }
    let label_w = theme.space.s22 * 7.0;
    kit::form_row(ui, theme, label_w, "Name", |ui| {
        let field = TextBox::new("pairs.name", "Pair name")
            .width(theme.space.s22 * 12.0)
            .off(off)
            .show(ui, theme, &mut draft.label);
        entered |= kit::entered(&field);
    });
    kit::form_row(ui, theme, label_w, "Lead", |ui| {
        entered |= spec_row(ui, theme, engines, "pairs.lead", &mut draft.lead, off);
        kit::right_row(ui, theme, |ui| {
            kit::note(ui, theme, "plans, splits, reviews, merges");
        });
    });
    kit::form_row(ui, theme, label_w, "Heads", |ui| {
        let items = [("same", "Same for every head"), ("role", "Per role")];
        let current = usize::from(draft.per_role);
        if let Some(picked) = kit::seg(ui, theme, "pairs.mode", &items, current, off) {
            draft.per_role = picked == 1;
            if !draft.per_role
                && let Some(first) = draft.roles.first().map(|(_, spec)| spec.clone())
            {
                draft
                    .roles
                    .iter_mut()
                    .for_each(|(_, spec)| *spec = first.clone());
            }
        }
    });
    if draft.per_role {
        entered |= per_role_rows(ui, theme, engines, draft, &known, off, label_w);
    } else if let Some(mut shared) = draft.roles.first().map(|(_, spec)| spec.clone()) {
        kit::form_row(ui, theme, label_w, "Every head", |ui| {
            entered |= spec_row(ui, theme, engines, "pairs.every", &mut shared, off);
        });
        draft
            .roles
            .iter_mut()
            .for_each(|(_, spec)| *spec = shared.clone());
    }
    kit::form_row(ui, theme, label_w, "Max heads at once", |ui| {
        let less = Btn::new("pairs.heads.less", "−")
            .off(off.or((draft.max_heads <= MIN_HEADS).then_some("At least 1 head")))
            .width(theme.sizes.button)
            .clicked(ui, theme);
        ui.label(
            egui::RichText::new(draft.max_heads.to_string())
                .font(egui::FontId::monospace(theme.text.small))
                .color(theme.colors.text),
        );
        let more = Btn::new("pairs.heads.more", "+")
            .off(off.or((draft.max_heads >= MAX_HEADS).then_some("At most 8 heads")))
            .width(theme.sizes.button)
            .clicked(ui, theme);
        if less {
            draft.max_heads = draft.max_heads.saturating_sub(1).max(MIN_HEADS);
        }
        if more {
            draft.max_heads = (draft.max_heads + 1).min(MAX_HEADS);
        }
        kit::note(
            ui,
            theme,
            "Each running head uses its engine's plan. 1 to 8.",
        );
    });
    ui.add_space(theme.space.s8);
    let why_not = draft.why_not();
    let is_default = default.as_deref() == Some(draft.id.as_str()) && !draft.is_new;
    let remove_off = draft.is_new.then_some("Nothing saved yet");
    let default_off = if draft.is_new {
        Some("Save the pair first")
    } else if is_default {
        Some("Already the default")
    } else {
        None
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        if Btn::new("pairs.save", "Save pair")
            .primary()
            .off(why_not.or(saving.then_some("waiting for the daemon's answer")))
            .action("pair.save")
            .protected()
            .clicked(ui, theme)
        {
            act = Some(EditAct::Save);
        }
        if Btn::new("pairs.default", "Make default")
            .off(default_off)
            .action("settings.set")
            .clicked(ui, theme)
        {
            act = Some(EditAct::MakeDefault);
        }
        if Btn::new("pairs.duplicate", "Duplicate").clicked(ui, theme) {
            act = Some(EditAct::Duplicate);
        }
        kit::right_row(ui, theme, |ui| {
            if confirming && remove_off.is_none() {
                if Btn::new("pairs.remove_confirm", "Remove pair")
                    .danger()
                    .action("pair.remove")
                    .protected()
                    .clicked(ui, theme)
                {
                    act = Some(EditAct::Remove);
                }
                if Btn::new("pairs.remove_cancel", "Cancel").clicked(ui, theme) {
                    act = Some(EditAct::CancelRemove);
                }
            } else if Btn::new("pairs.remove", "Remove pair")
                .danger()
                .off(remove_off)
                .action("pair.remove")
                .protected()
                .clicked(ui, theme)
            {
                act = Some(EditAct::AskRemove);
            }
        });
    });
    if entered && why_not.is_none() && !saving {
        act = Some(EditAct::Save);
    }
    act
}

fn per_role_rows(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    draft: &mut Draft,
    known: &[RoleRow],
    off: Option<&str>,
    label_w: f32,
) -> bool {
    let mut drop = None;
    let mut entered = false;
    let only_one = draft.roles.len() <= 1;
    for (index, (id, spec)) in draft.roles.iter_mut().enumerate() {
        let name = known
            .iter()
            .find(|role| &role.id == id)
            .map_or_else(|| id.clone(), |role| role.name.clone());
        kit::form_row(ui, theme, label_w, &name, |ui| {
            entered |= spec_row(ui, theme, engines, &format!("pairs.role.{id}"), spec, off);
            kit::right_row(ui, theme, |ui| {
                let why = off.or(only_one.then_some("A pair needs a role"));
                if Btn::new(&format!("pairs.role.{id}.remove"), "Remove role")
                    .off(why)
                    .clicked(ui, theme)
                {
                    drop = Some(index);
                }
            });
        });
    }
    if let Some(index) = drop {
        draft.roles.remove(index);
    }
    let next = known
        .iter()
        .find(|role| !draft.roles.iter().any(|(id, _)| *id == role.id))
        .map(|role| role.id.clone());
    let add_off = if let Some(off) = off {
        Some(off)
    } else if draft.roles.len() >= MAX_ROLES {
        Some("A pair has at most 6 roles")
    } else if next.is_none() {
        Some("Every role is already in this pair")
    } else {
        None
    };
    kit::form_row(ui, theme, label_w, "", |ui| {
        if Btn::new("pairs.role.add", "Add role")
            .off(add_off)
            .clicked(ui, theme)
            && let Some(id) = next
        {
            let spec = draft
                .roles
                .last()
                .map_or_else(|| Spec::of("codex"), |(_, spec)| spec.clone());
            draft.roles.push((id, spec));
        }
    });
    entered
}

fn run(state: &mut State, act: EditAct, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    if !matches!(act, EditAct::AskRemove | EditAct::Remove) {
        state.confirm_remove = false;
    }
    match act {
        EditAct::AskRemove => state.confirm_remove = true,
        EditAct::CancelRemove => state.confirm_remove = false,
        EditAct::Reload => {
            state.reselect = state.draft.as_ref().map(|draft| draft.id.clone());
            state.notice = None;
            state.reload = true;
        }
        EditAct::Duplicate => state.request(Ask::Duplicate),
        EditAct::MakeDefault => {
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let id = draft.id.clone();
            let input = json!({"key": DEFAULT_KEY, "text": id, "layer": "app"});
            let command = port.act("settings.set", input, cx.person);
            state.acts.push((command, Pending::Default { id }));
        }
        EditAct::Save => {
            let Some(draft) = state
                .draft
                .as_ref()
                .filter(|draft| draft.why_not().is_none())
            else {
                return;
            };
            let mut input = json!({"doc": draft.doc()});
            if let Some(rev) = draft.rev {
                input["rev"] = json!(rev);
            }
            let pending = Pending::Save {
                id: draft.pair_id(),
                label: draft.label.trim().to_owned(),
            };
            state.notice = None;
            let command = port.act("pair.save", input, cx.person);
            state.acts.push((command, pending));
        }
        EditAct::Remove => {
            state.confirm_remove = false;
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let pending = Pending::Remove {
                id: draft.id.clone(),
                label: draft.label.clone(),
            };
            let command = port.act("pair.remove", json!({"id": draft.id}), cx.person);
            state.acts.push((command, pending));
        }
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if state.list_read == Some(id) {
        state.list_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<PairList>(outcome) {
                Ok(list) => state.take_rows(list.pairs),
                Err(why) => state.fail(why),
            },
            Ok(_) => {}
            Err(why) => state.fail(why.clone()),
        }
    } else if state.roles_read == Some(id) {
        state.roles_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Roles>(outcome) {
                Ok(list) => {
                    state.roles = list.roles;
                    state.roles_error = None;
                }
                Err(why) => state.roles_error = Some(why),
            },
            Ok(_) => {}
            Err(why) => state.roles_error = Some(why.clone()),
        }
    } else if state.settings_read == Some(id) {
        state.settings_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<SettingsView>(outcome) {
                Ok(view) => {
                    state.default = view
                        .rows
                        .iter()
                        .find(|row| row.key == DEFAULT_KEY)
                        .and_then(|row| row.value.as_str())
                        .filter(|name| *name != "none")
                        .map(str::to_owned);
                    state.settings_error = None;
                }
                Err(why) => state.settings_error = Some(why),
            },
            Ok(_) => {}
            Err(why) => state.settings_error = Some(why.clone()),
        }
    } else if let Some(position) = state.acts.iter().position(|(pending, _)| *pending == id) {
        let (_, pending) = state.acts.remove(position);
        state.finish(pending, result);
    }
}

impl State {
    fn take_rows(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        self.listed = true;
        if let Some(id) = self.reselect.take()
            && let Some(row) = self.rows.iter().find(|row| row.id == id)
        {
            let draft = Draft::of(row);
            self.set_draft(Some(draft));
        }
    }

    fn finish(&mut self, pending: Pending, result: &Result<PortOutcome, String>) {
        if let Err(why) = result {
            self.fail(why.clone());
            self.reload = true;
            return;
        }
        match pending {
            Pending::Save { id, label } => {
                self.reselect = Some(id);
                self.toast = Some(Toast {
                    tone: ToastTone::Changed,
                    title: format!("Saved {label}"),
                    sub: "yours · Hydra pairs".to_owned(),
                    undo: None,
                });
            }
            Pending::Remove { id, label } => {
                self.rows.retain(|row| row.id != id);
                let was_default = self.default.as_deref() == Some(id.as_str());
                self.default.take_if(|_| was_default);
                let first = self.rows.first().map(Draft::of);
                self.set_draft(first);
                self.toast = Some(Toast {
                    tone: ToastTone::Changed,
                    title: format!("Removed {label}"),
                    sub: if was_default {
                        "It was the default. New teams start without a pair.".to_owned()
                    } else {
                        "Hydra pairs".to_owned()
                    },
                    undo: None,
                });
            }
            Pending::Restore => {
                self.toast = Some(Toast {
                    tone: ToastTone::Changed,
                    title: "Restored the built-in pairs".to_owned(),
                    sub: "Hydra pairs".to_owned(),
                    undo: None,
                });
            }
            Pending::Default { id } => {
                self.default = Some(id);
            }
        }
        self.notice = None;
        self.reload = true;
    }
}

pub fn event(_state: &mut State, _event: &Event) {}

pub fn reconnected(state: &mut State) {
    state.reload = true;
}
