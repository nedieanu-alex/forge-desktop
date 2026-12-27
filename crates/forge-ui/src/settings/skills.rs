use egui::epaint::StrokeKind;
use egui::{
    Align, Align2, CornerRadius, CursorIcon, FontId, Frame, Layout, Rect, RichText, ScrollArea,
    Sense, Stroke, Ui, pos2, vec2,
};
use forge_core::surface::library::SKILL_CHANGED;
use forge_core::surface::settings::SETTINGS_CHANGED;
use forge_core::{Event, ProjectId};
use serde::Deserialize;
use serde_json::json;

use super::Cx;
use super::kit::{self, Btn, Switch, TextBox};
use super::skill_import;
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::icons;
use crate::popups::{self, DialogChoice};
use crate::shell::{Toast, ToastTone, ToastUndo};
use crate::theme::{Theme, font_regular, font_semibold};

const VISIBLE_ROWS: f32 = 7.0;
const ROWS_WHILE_EDITING: f32 = 3.0;
const NAME_MAX: usize = 48;
const TABLE_ID: &str = "skills.table";
const SUMMARY: &str = "Short instructions an agent loads only when they are needed.";
const PACK_AT: &str = "pack";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Source {
    #[default]
    All,
    Project,
    Yours,
}

impl Source {
    const ALL: [Source; 3] = [Source::All, Source::Project, Source::Yours];

    fn admits(self, at: &str) -> bool {
        match self {
            Source::All => true,
            Source::Project => at == "project",
            Source::Yours => at == "yours",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Row {
    name: String,
    description: String,
    at: String,
    off: bool,
}

#[derive(Debug, Deserialize)]
struct List {
    skills: Vec<Row>,
}

#[derive(Debug, Deserialize)]
struct Full {
    name: String,
    description: String,
    at: String,
    rev: u64,
    text: String,
}

#[derive(Clone, Debug)]
struct Item {
    row: Row,
    key: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    name: String,
    description: String,
    text: String,
    at: String,
    rev: Option<u64>,
    is_new: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Notice {
    text: String,
    stale: bool,
}

#[derive(Clone, Debug)]
enum Pending {
    Save { name: String, snapshot: Draft },
    Remove { name: String, at: String },
    Off,
    Pack,
}

#[derive(Clone, Debug, Deserialize)]
struct Pack {
    id: String,
    label: String,
    description: String,
    source: String,
    licence: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    icon: String,
    on: bool,
}

#[derive(Debug, Deserialize)]
struct Packs {
    packs: Vec<Pack>,
}

const CARD_ORDER: [&str; 4] = ["engineering", "seo", "blog", "ads"];

#[derive(Clone, Debug, Deserialize)]
struct Part {
    name: String,
    description: String,
}

#[derive(Clone, Debug, Deserialize)]
struct Inside {
    id: String,
    url: String,
    note: String,
    licence_text: String,
    skills: Vec<Part>,
    #[serde(default)]
    roles: Vec<Part>,
}

#[derive(Debug, Default)]
pub struct State {
    filter: String,
    source: Source,
    items: Vec<Item>,
    loaded_for: Option<ProjectId>,
    reload: bool,
    last_pass: Option<u64>,
    list_read: Option<PortCommandId>,
    open_read: Option<PortCommandId>,
    opening: Option<String>,
    acts: Vec<(PortCommandId, Pending)>,
    draft: Option<Draft>,
    base: Option<Draft>,
    ask: Option<Ask>,
    notice: Option<Notice>,
    list_error: Option<String>,
    import: skill_import::State,
    toast: Option<Toast>,
    packs: Vec<Pack>,
    packs_read: Option<PortCommandId>,
    opened_pack: Option<String>,
    inside: Option<Inside>,
    inside_read: Option<PortCommandId>,
    packs_error: Option<String>,
}

#[derive(Clone, Debug)]
enum Ask {
    New,
    Open(String),
    Close,
}

enum RowAct {
    Toggle(usize),
    Edit(String),
}

enum PackAct {
    Set(usize),
    Open(String),
}

enum EditAct {
    Save,
    Trash,
    Reload,
}

pub(super) fn tokens_of(text: &str) -> usize {
    text.len().div_ceil(4)
}

pub(super) fn is_stale(message: &str) -> bool {
    message.contains("changed since")
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= NAME_MAX
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn source_word(at: &str) -> &'static str {
    if at == "yours" {
        "yours · all projects"
    } else {
        "this project"
    }
}

fn path_of(name: &str, at: &str) -> String {
    if at == "yours" {
        format!("Forge data · skills/{name}.md")
    } else {
        format!(".forge/skills/{name}.md")
    }
}

fn off_names(items: &[Item], flip: Option<usize>) -> Vec<String> {
    items
        .iter()
        .enumerate()
        .filter(|(index, item)| item.row.off != (Some(*index) == flip))
        .map(|(_, item)| item.row.name.clone())
        .collect()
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
            self.packs.clear();
            self.opened_pack = None;
            self.inside = None;
            self.import = skill_import::State::default();
            self.reload = true;
        }
        if self.reload {
            self.reload = false;
            self.list_read = Some(port.read("skills", json!({"project": project.0}), cx.person));
            self.packs_read = Some(port.read("packs", json!({"project": project.0}), cx.person));
        }
    }

    fn open_pack(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId, id: String) {
        self.inside = None;
        self.inside_read =
            Some(port.read("pack", json!({"id": id, "project": project.0}), cx.person));
        self.opened_pack = Some(id);
    }

    fn open(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId, name: &str) {
        self.opening = Some(name.to_owned());
        self.notice = None;
        self.open_read = Some(port.read(
            "skill",
            json!({"name": name, "project": project.0}),
            cx.person,
        ));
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

    fn request(&mut self, ask: Ask, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId) {
        if self.dirty() {
            self.ask = Some(ask);
        } else {
            self.go(ask, port, cx, project);
        }
    }

    fn go(&mut self, ask: Ask, port: &mut dyn AgentPort, cx: &Cx<'_>, project: ProjectId) {
        match ask {
            Ask::New => {
                self.opening = None;
                self.notice = None;
                self.begin(Draft {
                    name: String::new(),
                    description: String::new(),
                    text: String::new(),
                    at: "project".to_owned(),
                    rev: None,
                    is_new: true,
                });
            }
            Ask::Open(name) => self.open(port, cx, project, &name),
            Ask::Close => {
                self.draft = None;
                self.base = None;
            }
        }
    }

    fn visible(&self) -> Vec<usize> {
        let needle = self.filter.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.row.at != PACK_AT
                    && self.source.admits(&item.row.at)
                    && (needle.is_empty() || item.key.contains(&needle))
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn own(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.row.at != PACK_AT)
            .count()
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if let Some(toast) = state.toast.take() {
        *cx.toast = Some(toast);
    }
    let (new_clicked, import_clicked) = header(ui, &theme, cx.project.is_some());
    ui.add_space(theme.space.s18);
    let Some(project) = cx.project else {
        kit::note(ui, &theme, "Open a project to see its skills.");
        return;
    };
    state.sync(port, cx, project, ui.ctx().cumulative_pass_nr());
    let asking = state.ask.is_some();
    ui.spacing_mut().item_spacing.y = theme.space.s8;
    if import_clicked {
        state.opened_pack = None;
        state.import.toggle();
    }
    if new_clicked {
        state.import.close();
        state.opened_pack = None;
        state.request(Ask::New, port, cx, project);
    }
    if state.import.open {
        skill_import::show(ui, &theme, &mut state.import, port, project);
        if state.draft.is_none() && kit::form_escape(ui) {
            state.import.close();
        }
    } else if let Some(line) = state.import.done() {
        kit::banner(ui, &theme, line, None);
    }
    if let Some(error) = state.list_error.as_ref().or(state.packs_error.as_ref()) {
        kit::banner(ui, &theme, error, None);
    }
    if state.draft.is_none()
        && let Some(notice) = &state.notice
    {
        kit::banner(ui, &theme, &notice.text, None);
    }
    let editing = state.draft.is_some() || state.opening.is_some();
    if state.opened_pack.is_some() {
        if pack_view(ui, &theme, state) || (state.draft.is_none() && kit::form_escape(ui)) {
            state.opened_pack = None;
            state.inside = None;
        }
    } else if !editing
        && !state.import.open
        && let Some(act) = pack_cards(ui, &theme, state)
    {
        match act {
            PackAct::Set(at) => {
                if let Some(pack) = state.packs.get_mut(at) {
                    pack.on = !pack.on;
                    state.notice = None;
                    let input = json!({"id": pack.id, "on": pack.on, "project": project.0});
                    let id = port.act("pack.set", input, cx.person);
                    state.acts.push((id, Pending::Pack));
                }
            }
            PackAct::Open(id) => state.open_pack(port, cx, project, id),
        }
    }
    if state.opened_pack.is_none() {
        if !editing {
            ui.add_space(theme.space.s10);
        }
        if let Some(act) = own_skills(ui, &theme, state) {
            match act {
                RowAct::Toggle(index) => {
                    state.notice = None;
                    let off = off_names(&state.items, Some(index));
                    if let Some(item) = state.items.get_mut(index) {
                        item.row.off = !item.row.off;
                    }
                    let mut input =
                        json!({"key": "skills.off", "layer": "project", "project": project.0});
                    if off.is_empty() {
                        input["clear"] = json!(true);
                    } else {
                        input["list"] = json!(off);
                    }
                    let id = port.act("settings.set", input, cx.person);
                    state.acts.push((id, Pending::Off));
                }
                RowAct::Edit(name) => state.request(Ask::Open(name), port, cx, project),
            }
        }
    }
    ui.add_space(theme.space.s10);
    if let Some(act) = editor(ui, &theme, state) {
        run_edit(state, act, port, cx, project);
    }
    if asking {
        match popups::discard_dialog(ui, &theme) {
            DialogChoice::Confirmed => {
                if let Some(ask) = state.ask.take() {
                    state.go(ask, port, cx, project);
                }
            }
            DialogChoice::Cancelled => state.ask = None,
            DialogChoice::Pending => {}
        }
    } else if state.draft.is_some() && kit::form_escape(ui) {
        state.request(Ask::Close, port, cx, project);
    }
}

fn header(ui: &mut Ui, theme: &Theme, ready: bool) -> (bool, bool) {
    let mut new_clicked = false;
    let mut import_clicked = false;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), theme.sizes.settings_item),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if ready {
                new_clicked = Btn::new("skills.new", "New skill")
                    .primary()
                    .clicked(ui, theme);
                import_clicked = Btn::new("skills.import", "Import folder…").clicked(ui, theme);
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                kit::page_header(ui, theme, "Skills", SUMMARY);
            });
        },
    );
    (new_clicked, import_clicked)
}

fn section_head(ui: &mut Ui, theme: &Theme, title: &str, about: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        ui.set_min_height(theme.sizes.button);
        ui.label(
            RichText::new(title)
                .font(font_semibold(theme.text.session_title))
                .color(theme.colors.text),
        );
        kit::muted_sized(ui, theme, about, theme.text.dense);
    });
}

fn pack_icon(name: &str) -> icons::Icon {
    match name {
        "search" => icons::SEARCH,
        "bolt" => icons::BOLT,
        "pencil" => icons::PENCIL,
        "megaphone" => icons::MEGAPHONE,
        _ => icons::SKILLS,
    }
}

fn pack_cards(ui: &mut Ui, theme: &Theme, state: &State) -> Option<PackAct> {
    if state.packs.is_empty() {
        return None;
    }
    section_head(
        ui,
        theme,
        "Ready-made packs",
        "Nothing to download. Turn on what you want.",
    );
    let gap = theme.space.s12;
    let room = ui.available_width();
    let across = if room >= theme.sizes.settings_nav * 2.0 - gap {
        2
    } else {
        1
    };
    let width = (room - gap * (across - 1) as f32) / across as f32;
    let mut act = None;
    for (row, packs) in state.packs.chunks(across).enumerate() {
        let inner = width - theme.space.s14 * 2.0;
        let descriptions: Vec<_> = packs
            .iter()
            .map(|pack| {
                ui.painter().layout(
                    pack.description.clone(),
                    font_regular(theme.text.button),
                    theme.colors.text_2,
                    inner,
                )
            })
            .collect();
        let tallest = descriptions
            .iter()
            .map(|galley| galley.size().y)
            .fold(0.0, f32::max);
        let footer = theme.text.dense * theme.text.line;
        let height =
            theme.space.s12 * 2.0 + theme.sizes.pack_tile + theme.space.s8 * 2.0 + tallest + footer;
        let (line, _) = ui.allocate_exact_size(vec2(room, height), Sense::hover());
        for (column, (pack, description)) in packs.iter().zip(descriptions).enumerate() {
            let rect = Rect::from_min_size(
                pos2(line.left() + column as f32 * (width + gap), line.top()),
                vec2(width, height),
            );
            if let Some(done) = pack_card(ui, theme, rect, pack, row * across + column, description)
            {
                act = Some(done);
            }
        }
    }
    act
}

fn pack_card(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    pack: &Pack,
    at: usize,
    description: std::sync::Arc<egui::Galley>,
) -> Option<PackAct> {
    let c = theme.colors;
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        c.surface_2,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let pad = theme.space.s14;
    let side = theme.sizes.pack_tile;
    let tile = Rect::from_min_size(
        pos2(rect.left() + pad, rect.top() + theme.space.s12),
        vec2(side, side),
    );
    let (tile_fill, tile_ink) = if pack.on {
        (theme.accent_tint(c.surface_2), c.accent_ink)
    } else {
        (c.selected, c.text_2)
    };
    ui.painter()
        .rect_filled(tile, CornerRadius::same(theme.radii.r9), tile_fill);
    let glyph = theme.sizes.settings_glyph + theme.space.s2;
    pack_icon(&pack.icon).paint(
        ui,
        Rect::from_center_size(tile.center(), vec2(glyph, glyph)),
        tile_ink,
    );
    let switch = Rect::from_min_size(
        pos2(
            rect.right() - pad - theme.sizes.switch_w,
            tile.center().y - theme.sizes.switch_h / 2.0,
        ),
        vec2(theme.sizes.switch_w, theme.sizes.switch_h),
    );
    let mut act = None;
    if Switch::new(
        &format!("skills.pack.{}", pack.id),
        &format!("Use the {} pack in this project", pack.label),
        pack.on,
    )
    .action("pack.set")
    .protected()
    .show_at(ui, theme, switch)
    .clicked()
    {
        act = Some(PackAct::Set(at));
    }
    let left = tile.right() + theme.space.s12;
    let room = switch.left() - theme.space.s8 - left;
    let name = kit::elided(
        ui,
        &pack.label,
        font_semibold(theme.text.session_title),
        c.text,
        room,
    );
    let from = kit::elided(
        ui,
        &format!("{} · {}", pack.source, pack.licence),
        font_regular(theme.text.small),
        c.text_muted,
        room,
    );
    let top = tile.center().y - (name.size().y + from.size().y) / 2.0;
    let below = top + name.size().y;
    ui.painter().galley(pos2(left, top), name, c.text);
    ui.painter().galley(pos2(left, below), from, c.text_muted);
    let about_top = tile.bottom() + theme.space.s8;
    ui.painter()
        .galley(pos2(rect.left() + pad, about_top), description, c.text_2);
    let foot = rect.bottom() - theme.space.s12 - theme.text.dense * theme.text.line / 2.0;
    ui.painter().text(
        pos2(rect.left() + pad, foot),
        Align2::LEFT_CENTER,
        if pack.on { "On in this project" } else { "Off" },
        font_regular(theme.text.dense),
        c.text_muted,
    );
    let words = ui.painter().layout_no_wrap(
        "See what is inside".to_owned(),
        font_regular(theme.text.dense),
        c.text_2,
    );
    let chevron = theme.sizes.icon_small;
    let link = Rect::from_center_size(
        pos2(
            rect.right() - pad - (words.size().x + theme.space.s6 + chevron) / 2.0,
            foot,
        ),
        vec2(
            words.size().x + theme.space.s6 + chevron,
            theme.text.dense * theme.text.line,
        ),
    );
    let id = format!("skills.pack.{}.open", pack.id);
    let response = ui.interact(link, ui.scope_id().with(&id), Sense::click());
    let ink = if response.hovered() { c.text } else { c.text_2 };
    ui.painter().galley_with_override_text_color(
        pos2(link.left(), foot - words.size().y / 2.0),
        words,
        ink,
    );
    icons::CHEVRON_RIGHT.paint(
        ui,
        Rect::from_center_size(
            pos2(link.right() - chevron / 2.0, foot),
            vec2(chevron, chevron),
        ),
        ink,
    );
    AgentControl::button(id, format!("See what is inside the {} pack", pack.label))
        .attach(ui, &response);
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        act = Some(PackAct::Open(pack.id.clone()));
    }
    act
}

fn pack_view(ui: &mut Ui, theme: &Theme, state: &State) -> bool {
    let c = theme.colors;
    let back = Btn::new("skills.pack.close", "Back to skills").clicked(ui, theme);
    let Some(id) = state.opened_pack.as_deref() else {
        return back;
    };
    let pack = state.packs.iter().find(|pack| pack.id == id);
    let inside = state.inside.as_ref().filter(|inside| inside.id == id);
    let (Some(pack), Some(inside)) = (pack, inside) else {
        kit::note(ui, theme, "Reading the pack…");
        return back;
    };
    let state_word = if pack.on { "On in this project" } else { "Off" };
    section_head(ui, theme, &format!("{} pack", pack.label), state_word);
    kit::muted_sized(
        ui,
        theme,
        &format!(
            "{} {} · {} licence · {}",
            pack.source, pack.version, pack.licence, inside.url
        ),
        theme.text.dense,
    );
    kit::muted_sized(ui, theme, &inside.note, theme.text.dense);
    for (title, parts, slash) in [
        ("Skills in this pack", &inside.skills, "/"),
        ("Roles in this pack", &inside.roles, ""),
    ] {
        if parts.is_empty() {
            continue;
        }
        ui.add_space(theme.space.s10);
        section_head(ui, theme, title, &parts.len().to_string());
        list_frame(theme).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(ui.available_width());
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    let (line, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(line, 0.0, c.border);
                }
                Frame::new()
                    .inner_margin(egui::Margin::symmetric(
                        theme.space.s14 as i8,
                        theme.space.s8 as i8,
                    ))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(format!("{slash}{}", part.name))
                                .font(FontId::monospace(theme.text.button))
                                .color(c.text),
                        );
                        kit::muted_sized(ui, theme, &part.description, theme.text.dense);
                    });
            }
        });
    }
    ui.add_space(theme.space.s10);
    section_head(ui, theme, "Licence", &pack.licence);
    list_frame(theme)
        .inner_margin(egui::Margin::same(theme.space.s14 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(&inside.licence_text)
                    .font(FontId::monospace(theme.text.micro))
                    .color(c.text_2),
            );
        });
    back
}

fn list_frame(theme: &Theme) -> Frame {
    Frame::new()
        .fill(theme.colors.surface_2)
        .stroke(Stroke::new(1.0, theme.colors.border))
        .corner_radius(CornerRadius::same(theme.radii.r10))
}

fn own_skills(ui: &mut Ui, theme: &Theme, state: &mut State) -> Option<RowAct> {
    let own = state.own();
    let count = match own {
        1 => "1 skill".to_owned(),
        n => format!("{n} skills"),
    };
    section_head(ui, theme, "Your skills", &count);
    if own > VISIBLE_ROWS as usize {
        filter_row(ui, theme, state);
    }
    list(ui, theme, state)
}

fn filter_row(ui: &mut Ui, theme: &Theme, state: &mut State) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        TextBox::new("skills.filter", "Filter skills")
            .hint("Filter skills")
            .width(theme.space.s22 * 10.0)
            .show(ui, theme, &mut state.filter);
        let current = Source::ALL
            .iter()
            .position(|source| *source == state.source)
            .unwrap_or(0);
        let items = [("all", "All"), ("project", "Project"), ("yours", "Yours")];
        if let Some(picked) = kit::seg(ui, theme, "skills.source", &items, current, None) {
            state.source = Source::ALL[picked];
        }
    });
}

fn list(ui: &mut Ui, theme: &Theme, state: &State) -> Option<RowAct> {
    let c = theme.colors;
    let visible = state.visible();
    let row_h = theme.sizes.skill_row;
    let rows = if state.draft.is_some() || state.opening.is_some() {
        ROWS_WHILE_EDITING
    } else {
        VISIBLE_ROWS
    };
    let selected = state
        .draft
        .as_ref()
        .filter(|draft| !draft.is_new)
        .map(|draft| draft.name.as_str())
        .or(state.opening.as_deref());
    list_frame(theme)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(ui.available_width());
            if visible.is_empty() {
                let (empty, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                let text = if state.own() == 0 {
                    "No skills yet. New skill makes the first one."
                } else {
                    "No skill matches the filter."
                };
                ui.painter().text(
                    empty.center(),
                    Align2::CENTER_CENTER,
                    text,
                    font_regular(theme.text.dense),
                    c.text_muted,
                );
                return None;
            }
            let out = ScrollArea::vertical()
                .id_salt(TABLE_ID)
                .max_height(row_h * rows)
                .auto_shrink([false, true])
                .show_rows(ui, row_h, visible.len(), |ui, range| {
                    let mut act = None;
                    for slot in range {
                        let index = visible[slot];
                        let item = &state.items[index];
                        let last = slot + 1 == visible.len();
                        let on = selected == Some(item.row.name.as_str());
                        if let Some(done) = skill_row(ui, theme, item, index, on, last) {
                            act = Some(done);
                        }
                    }
                    act
                });
            scroll_bars(ui, out.id);
            let shown = out.inner_rect.height() / row_h;
            let first = (out.state.clamped_offset().y / row_h) as usize + 1;
            agent_list(
                ui,
                out.id,
                visible.len(),
                first,
                (first + shown as usize).min(visible.len()),
            );
            out.inner
        })
        .inner
}

fn skill_row(
    ui: &mut Ui,
    theme: &Theme,
    item: &Item,
    index: usize,
    selected: bool,
    last: bool,
) -> Option<RowAct> {
    let c = theme.colors;
    let row = &item.row;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.skill_row),
        Sense::hover(),
    );
    let pad = theme.space.s14;
    let y = rect.center().y;
    let switch = Rect::from_min_size(
        pos2(
            rect.right() - pad - theme.sizes.switch_w,
            y - theme.sizes.switch_h / 2.0,
        ),
        vec2(theme.sizes.switch_w, theme.sizes.switch_h),
    );
    let place = ui.painter().layout_no_wrap(
        if row.at == "yours" {
            "all projects"
        } else {
            "this project"
        }
        .to_owned(),
        font_regular(theme.text.dense),
        c.text_muted,
    );
    let place_left = switch.left() - pad - place.size().x;
    let clip = ui.clip_rect();
    let body =
        Rect::from_min_max(rect.min, pos2(place_left - pad / 2.0, rect.bottom())).intersect(clip);
    let reachable = body.height() > theme.space.s6 && switch.bottom() <= clip.bottom();
    let edit_id = format!("skills.edit.{}", row.name);
    let response = (body.height() > theme.space.s6)
        .then(|| ui.interact(body, ui.scope_id().with(&edit_id), Sense::click()));
    if selected || response.as_ref().is_some_and(|response| response.hovered()) {
        ui.painter().rect_filled(
            rect.shrink(1.0),
            CornerRadius::same(theme.radii.r9),
            c.hover,
        );
    }
    if !last {
        ui.painter()
            .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, c.border));
    }
    let room = body.right() - rect.left() - pad;
    let name = kit::elided(
        ui,
        &format!("/{}", row.name),
        FontId::monospace(theme.text.button),
        c.text,
        room,
    );
    let desc = kit::elided(
        ui,
        &row.description,
        font_regular(theme.text.dense),
        c.text_muted,
        room,
    );
    let top = y - (name.size().y + desc.size().y) / 2.0;
    let below = top + name.size().y;
    ui.painter()
        .galley(pos2(rect.left() + pad, top), name, c.text);
    ui.painter()
        .galley(pos2(rect.left() + pad, below), desc, c.text_muted);
    ui.painter().galley(
        pos2(place_left, y - place.size().y / 2.0),
        place,
        c.text_muted,
    );
    let mut act = None;
    if reachable
        && Switch::new(
            &format!("skills.use.{}", row.name),
            &format!("Use /{} in this project", row.name),
            !row.off,
        )
        .action("settings.set")
        .show_at(ui, theme, switch)
        .clicked()
    {
        act = Some(RowAct::Toggle(index));
    }
    if let Some(response) = response {
        AgentControl::button(edit_id, format!("Edit /{}", row.name)).attach(ui, &response);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            act = Some(RowAct::Edit(row.name.clone()));
        }
    }
    act
}

fn editor(ui: &mut Ui, theme: &Theme, state: &mut State) -> Option<EditAct> {
    let c = theme.colors;
    let notice = state.notice.clone();
    let saving = state
        .acts
        .iter()
        .any(|(_, pending)| matches!(pending, Pending::Save { .. }));
    let mut entered = false;
    let draft = state.draft.as_mut()?;
    let mut act = None;
    ui.horizontal(|ui| {
        kit::heading(ui, theme, &format!("Edit · /{}", draft.name));
        ui.add(
            egui::Label::new(
                RichText::new(path_of(&draft.name, &draft.at))
                    .font(FontId::monospace(theme.text.micro))
                    .color(c.text_muted),
            )
            .truncate(),
        );
    });
    if let Some(notice) = notice {
        let retry = notice
            .stale
            .then_some(("skills.reload", "Load the newer version"));
        if kit::banner(ui, theme, &notice.text, retry) {
            act = Some(EditAct::Reload);
        }
    }
    let label_w = theme.space.s22 * 5.5;
    if draft.is_new {
        kit::form_row(ui, theme, label_w, "Name", |ui| {
            let field = TextBox::new("skills.edit.name", "review-checklist")
                .hint("review-checklist")
                .width(theme.space.s22 * 11.0)
                .show(ui, theme, &mut draft.name);
            entered |= kit::entered(&field);
        });
        kit::form_row(ui, theme, label_w, "Saved in", |ui| {
            let current = usize::from(draft.at == "yours");
            let items = [("project", "Project"), ("yours", "Yours")];
            if let Some(picked) = kit::seg(ui, theme, "skills.edit.at", &items, current, None) {
                draft.at = items[picked].0.to_owned();
            }
        });
    }
    kit::form_row(ui, theme, label_w, "Description", |ui| {
        let field = TextBox::new("skills.edit.description", "What it does and when to use it")
            .hint("What it does and when to use it")
            .show(ui, theme, &mut draft.description);
        entered |= kit::entered(&field);
    });
    kit::form_row(ui, theme, label_w, "Instructions", |ui| {
        TextBox::new("skills.edit.text", "Instructions")
            .rows(8)
            .show(ui, theme, &mut draft.text);
    });
    let why_not = if !valid_name(&draft.name) {
        Some("Name: a-z, 0-9 and hyphens, starting with a letter")
    } else if draft.description.trim().is_empty() {
        Some("Add a description first")
    } else {
        None
    };
    let head = tokens_of(&draft.name) + tokens_of(&draft.description);
    let is_new = draft.is_new;
    let tokens = tokens_of(&draft.text);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        kit::note(
            ui,
            theme,
            &format!("{tokens} tokens when loaded · its name and description cost {head} tokens every turn"),
        );
        kit::right_row(ui, theme, |ui| {
            let trash_off = is_new.then_some("Nothing saved yet");
            if Btn::new("skills.trash", "Move to trash")
                .danger()
                .off(trash_off)
                .action("skill.remove")
                .clicked(ui, theme)
            {
                act = Some(EditAct::Trash);
            }
            if Btn::new("skills.save", "Save")
                .primary()
                .off(why_not.or(saving.then_some("waiting for the daemon's answer")))
                .action("skill.save")
                .clicked(ui, theme)
            {
                act = Some(EditAct::Save);
            }
        });
    });
    if entered && why_not.is_none() && !saving {
        act = Some(EditAct::Save);
    }
    act
}

fn run_edit(
    state: &mut State,
    act: EditAct,
    port: &mut dyn AgentPort,
    cx: &Cx<'_>,
    project: ProjectId,
) {
    match act {
        EditAct::Reload => {
            let name = state.draft.as_ref().map(|draft| draft.name.clone());
            if let Some(name) = name {
                state.open(port, cx, project, &name);
            }
        }
        EditAct::Save => {
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let mut input = json!({
                "name": draft.name,
                "description": draft.description.trim(),
                "text": draft.text,
                "at": draft.at,
                "project": project.0,
            });
            if let Some(rev) = draft.rev {
                input["rev"] = json!(rev);
            }
            let name = draft.name.clone();
            let snapshot = draft.clone();
            state.notice = None;
            let id = port.act("skill.save", input, cx.person);
            state.acts.push((id, Pending::Save { name, snapshot }));
        }
        EditAct::Trash => {
            let Some(draft) = state.draft.as_ref() else {
                return;
            };
            let (name, at) = (draft.name.clone(), draft.at.clone());
            let input = json!({"name": name, "at": at, "project": project.0});
            let id = port.act("skill.remove", input, cx.person);
            state.acts.push((id, Pending::Remove { name, at }));
        }
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if let Some(saved) = state.import.apply(id, result) {
        state.reload |= saved;
    } else if state.list_read == Some(id) {
        state.list_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<List>(outcome) {
                Ok(list) => {
                    state.items = list
                        .skills
                        .into_iter()
                        .map(|row| Item {
                            key: format!("{} {}", row.name, row.description).to_lowercase(),
                            row,
                        })
                        .collect();
                    state.list_error = None;
                }
                Err(why) => state.list_error = Some(why),
            },
            Ok(_) => {}
            Err(why) => state.list_error = Some(why.clone()),
        }
    } else if state.packs_read == Some(id) {
        state.packs_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Packs>(outcome) {
                Ok(list) => {
                    state.packs = list.packs;
                    state.packs.sort_by_key(|pack| {
                        CARD_ORDER
                            .iter()
                            .position(|id| *id == pack.id)
                            .unwrap_or(CARD_ORDER.len())
                    });
                    state.packs_error = None;
                }
                Err(why) => state.packs_error = Some(why),
            },
            Ok(_) => {}
            Err(why) => state.packs_error = Some(why.clone()),
        }
    } else if state.inside_read == Some(id) {
        state.inside_read = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Inside>(outcome) {
                Ok(inside) => state.inside = Some(inside),
                Err(why) => state.fail(why),
            },
            Ok(_) => {}
            Err(why) => state.fail(why.clone()),
        }
    } else if state.open_read == Some(id) {
        state.open_read = None;
        state.opening = None;
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Full>(outcome) {
                Ok(full) => {
                    state.notice = None;
                    state.begin(Draft {
                        name: full.name,
                        description: full.description,
                        text: full.text,
                        at: full.at,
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
        && action == "skill.restore"
    {
        state.reload = true;
    }
}

impl State {
    fn fail(&mut self, why: String) {
        self.notice = Some(Notice {
            stale: is_stale(&why),
            text: why,
        });
    }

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
            Pending::Off | Pending::Pack => {}
            Pending::Save { name, snapshot } => {
                if let Some(draft) = self.draft.as_mut().filter(|draft| draft.name == name) {
                    draft.rev = outcome
                        .data
                        .get("rev")
                        .and_then(|rev| rev.as_u64())
                        .or(draft.rev);
                    draft.is_new = false;
                    self.base = Some(Draft {
                        rev: draft.rev,
                        is_new: false,
                        ..snapshot
                    });
                    let place = source_word(&draft.at);
                    self.toast = Some(Toast {
                        tone: ToastTone::Changed,
                        title: format!("Saved /{name}"),
                        sub: place.to_owned(),
                        undo: None,
                    });
                }
                self.notice = None;
            }
            Pending::Remove { name, at } => {
                self.draft = None;
                self.base = None;
                self.notice = None;
                let project = self.loaded_for.map(|project| project.0);
                self.toast = Some(Toast {
                    tone: ToastTone::Changed,
                    title: format!("Moved /{name} to trash"),
                    sub: "Undo puts it back".to_owned(),
                    undo: Some(ToastUndo {
                        action: "skill.restore".to_owned(),
                        input: json!({"name": name, "at": at, "project": project}),
                    }),
                });
            }
        }
        self.reload = true;
    }
}

pub fn reconnected(state: &mut State) {
    state.list_read = None;
    state.packs_read = None;
    state.import.reconnected();
    state.reload = true;
}

pub fn event(state: &mut State, event: &Event) {
    let off_changed = event.kind == SETTINGS_CHANGED
        && event
            .payload
            .get("key")
            .and_then(|key| key.as_str())
            .is_some_and(|key| key.starts_with("skills.") || key.starts_with("packs."));
    if off_changed || event.kind == SKILL_CHANGED {
        state.reload = true;
    }
}
