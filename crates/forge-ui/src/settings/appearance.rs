use std::collections::{HashMap, HashSet};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use forge_core::Event;
use forge_core::ipc::PersonTarget;
use forge_core::ipc_m8::{ThemeCall, ThemeKind, ThemeReply};
use forge_core::ipc_settings::SettingsView;
use forge_core::settings::{
    APPEARANCE_FOLLOW_SYSTEM, APPEARANCE_ICONS, APPEARANCE_THEME, APPEARANCE_THEME_LIGHT,
    EDITOR_AGENT_MARKS, EDITOR_FONT_SIZE, ICONS_FORGE, ICONS_NONE, UI_DENSITY, UI_FONT_SIZE,
    UI_OPEN_IN, UI_REDUCE_MOTION,
};
use forge_core::views_m8::{Appearance, IconSetRow, Origin, StoreRow, ThemeRow, ThemeView};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Cx;
use super::kit::{self, Btn, Check, Seg, TextBox};
use crate::agent::port::{decode_view, refusal_code};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::appearance_toast::{self as notice, Change};
use crate::drive::mark::AgentControl;
use crate::ide::file_icons::{Entry as FileEntry, FileIcons};
use crate::shell::Toast;
use crate::theme::{Density, Theme, color_of, font_medium, font_regular, font_semibold};
use crate::theme_zed;

const BUILTIN_DARK: &str = "Forge Dark";
const BUILTIN_LIGHT: &str = "Forge Light";
const SAMPLE_FILES: [&str; 4] = ["app.ts", "main.rs", "README.md", "package.json"];
const SETTINGS_REFUSED: &str = "settings.refused";
const UI_FONT_RANGE: (i64, i64) = (11, 18);
const EDITOR_FONT_RANGE: (i64, i64) = (10, 24);

#[derive(Deserialize)]
struct Listing<T> {
    rows: Vec<T>,
}

#[derive(Debug)]
enum Pending {
    Settings,
    Themes,
    Icons,
    IconSet(String),
    Theme(String),
    Set {
        key: String,
        previous: Option<Value>,
    },
    Search,
    Install(String),
    Import,
    Remove,
}

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    tag: &'static str,
    appearance: Appearance,
    strip: [Color32; 6],
}

#[derive(Clone, Debug)]
struct IconCard {
    value: String,
    title: String,
    by: String,
}

#[derive(Debug, Default)]
struct Store {
    rows: Vec<StoreRow>,
    message: Option<String>,
    busy: bool,
}

#[derive(Debug, Default)]
pub struct State {
    started: bool,
    refresh: bool,
    dirty: bool,
    pending: HashMap<PortCommandId, Pending>,
    themes: Vec<ThemeRow>,
    icon_sets: Vec<IconSetRow>,
    entries: Vec<Entry>,
    shown: Vec<usize>,
    values: HashMap<String, Value>,
    cache: HashMap<String, Theme>,
    loading: HashSet<String>,
    failed: HashSet<String>,
    forge_icons: FileIcons,
    /// One per imported set whose card has been on screen.
    set_icons: HashMap<String, FileIcons>,
    selected: Option<String>,
    preview: Option<String>,
    filter: String,
    manage: bool,
    store: Option<Store>,
    import_path: String,
    note: Option<String>,
    toast: Option<Toast>,
    agent_change: Option<Change>,
    system_dark: Option<bool>,
    last: Option<Theme>,
    motion: Option<bool>,
    pinned: bool,
}

enum Do {
    PreviewIcons(String),
    Select(String),
    Preview(String),
    StopPreview,
    Apply(String),
    Store,
    CloseStore,
    Install(String),
    Manage,
    Import,
    Remove(String, ThemeKind),
    Set(&'static str, Value),
}

fn builtin_theme(name: &str) -> Option<Theme> {
    match name {
        BUILTIN_DARK => Some(Theme::forge_dark()),
        BUILTIN_LIGHT => Some(Theme::forge_light()),
        _ => None,
    }
}

fn builtin_entry(name: &str, theme: &Theme, appearance: Appearance) -> Entry {
    let c = theme.colors;
    let accent = match appearance {
        Appearance::Dark => c.step_info,
        Appearance::Light => c.review,
    };
    Entry {
        name: name.to_owned(),
        tag: "built in",
        appearance,
        strip: [c.bg, c.surface, c.text, accent, c.ok, c.error],
    }
}

fn origin_tag(origin: &Origin) -> &'static str {
    match origin {
        Origin::BuiltIn => "built in",
        Origin::Store | Origin::List => "downloaded",
        Origin::Person => "imported",
        Origin::Agent { .. } => "agent",
        Origin::Plugin { .. } => "plugin",
    }
}

fn entry_of(row: &ThemeRow) -> Entry {
    Entry {
        name: row.name.clone(),
        tag: origin_tag(&row.origin),
        appearance: row.appearance,
        strip: row.strip.map(color_of),
    }
}

fn read_view<T: serde::de::DeserializeOwned>(
    result: &Result<PortOutcome, String>,
) -> Result<T, String> {
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => decode_view(outcome),
        Ok(_) => Err("the daemon answered with something else".to_owned()),
        Err(message) => Err(message.clone()),
    }
}

fn value_input(key: &str, value: &Value) -> Value {
    let mut input = notice::restore_input(key, Some(value));
    if value.is_null() {
        input["clear"] = json!(true);
    }
    input
}

impl State {
    pub fn show_sample_list(&mut self) {
        let row = |(id, name, author): (&str, &str, &str)| StoreRow {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: ThemeKind::Theme,
            author: Some(author.to_owned()),
            description: "MIT licence · github.com/example/theme".to_owned(),
            downloads: None,
        };
        self.store = Some(Store {
            rows: [
                ("dracula", "Dracula", "Sample author"),
                ("nord", "Nord", "Sample author"),
                (
                    "long",
                    "A theme with quite a long name",
                    "An author with a long name too",
                ),
            ]
            .map(row)
            .to_vec(),
            ..Store::default()
        });
        self.pending
            .insert(PortCommandId(0), Pending::Install("nord".to_owned()));
    }

    fn value(&self, key: &str) -> Value {
        self.values
            .get(key)
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| notice::default_value(key))
    }

    fn text(&self, key: &str) -> String {
        self.value(key).as_str().unwrap_or_default().to_owned()
    }

    fn flag(&self, key: &str) -> bool {
        self.value(key).as_bool().unwrap_or_default()
    }

    fn number(&self, key: &str) -> i64 {
        self.value(key).as_i64().unwrap_or_default()
    }

    fn density(&self) -> Density {
        Density::from_setting(&self.text(UI_DENSITY))
    }

    fn shown_name(&self, system_dark: Option<bool>) -> String {
        if let Some(preview) = &self.preview {
            return preview.clone();
        }
        if self.flag(APPEARANCE_FOLLOW_SYSTEM) && system_dark == Some(false) {
            self.text(APPEARANCE_THEME_LIGHT)
        } else {
            self.text(APPEARANCE_THEME)
        }
    }

    fn base_theme(&self, name: &str) -> Option<Theme> {
        builtin_theme(name).or_else(|| self.cache.get(name).copied())
    }

    fn selected_name(&self) -> String {
        self.selected
            .clone()
            .unwrap_or_else(|| self.text(APPEARANCE_THEME))
    }

    fn rebuild(&mut self) {
        let dark = Theme::forge_dark();
        let light = Theme::forge_light();
        self.entries = vec![
            builtin_entry(BUILTIN_DARK, &dark, Appearance::Dark),
            builtin_entry(BUILTIN_LIGHT, &light, Appearance::Light),
        ];
        self.entries.extend(self.themes.iter().map(entry_of));
        self.refilter();
    }

    fn refilter(&mut self) {
        let needle = self.filter.trim().to_lowercase();
        self.shown = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| needle.is_empty() || entry.name.to_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect();
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    fn card_icons(&self, value: &str) -> Option<&FileIcons> {
        match value {
            ICONS_FORGE => {
                self.forge_icons.use_forge();
                Some(&self.forge_icons)
            }
            value => self.set_icons.get(value),
        }
    }

    fn icon_cards(&self) -> Vec<IconCard> {
        let built_in = |value: &str, title: &str, by: &str| IconCard {
            value: value.to_owned(),
            title: title.to_owned(),
            by: by.to_owned(),
        };
        let mut cards = vec![
            built_in(ICONS_FORGE, "Forge", "built in"),
            built_in(ICONS_NONE, "None", "no icons"),
        ];
        cards.extend(self.icon_sets.iter().map(|row| {
            IconCard {
                value: row.name.clone(),
                title: row.name.clone(),
                by: row
                    .author
                    .clone()
                    .unwrap_or_else(|| origin_tag(&row.origin).to_owned()),
            }
        }));
        cards
    }

    fn ask(
        &mut self,
        port: &mut dyn AgentPort,
        person: PersonTarget,
        resource: &str,
        params: Value,
        pending: Pending,
    ) {
        let id = port.read(resource, params, person);
        self.pending.insert(id, pending);
    }

    pub fn pump(&mut self, port: &mut dyn AgentPort, person: PersonTarget) {
        if !self.started {
            self.started = true;
            self.rebuild();
            self.ask(port, person, "settings", json!({}), Pending::Settings);
            self.refresh = true;
        }
        if self.refresh {
            self.refresh = false;
            self.ask(port, person, "themes", json!({}), Pending::Themes);
            self.ask(port, person, "icons", json!({}), Pending::Icons);
        }
        let mut wanted = vec![
            self.text(APPEARANCE_THEME),
            self.text(APPEARANCE_THEME_LIGHT),
            self.selected_name(),
        ];
        wanted.extend(self.preview.clone());
        for name in wanted {
            let missing = self.base_theme(&name).is_none()
                && !self.loading.contains(&name)
                && !self.failed.contains(&name);
            if missing {
                self.loading.insert(name.clone());
                let params = json!({ "name": name });
                self.ask(port, person, "theme", params, Pending::Theme(name));
            }
        }
    }

    pub fn pin(&mut self, theme: Theme) {
        self.last = Some(theme);
        self.pinned = true;
    }

    pub fn take_live(&mut self, ctx: &egui::Context) -> Option<Theme> {
        let motion = self.flag(UI_REDUCE_MOTION);
        if self.motion != Some(motion) {
            self.motion = Some(motion);
            let time = if motion {
                0.0
            } else {
                egui::Style::default().animation_time
            };
            ctx.global_style_mut(|style| style.animation_time = time);
        }
        if self.pinned {
            return None;
        }
        let system = ctx.system_theme().map(|mode| mode == egui::Theme::Dark);
        if !self.dirty && system == self.system_dark && self.last.is_some() {
            return None;
        }
        self.system_dark = system;
        self.dirty = false;
        let base = self.base_theme(&self.shown_name(system))?;
        let theme = base
            .with_density(self.density())
            .with_ui_font_size(self.number(UI_FONT_SIZE) as f32)
            .with_editor_font_size(self.number(EDITOR_FONT_SIZE) as f32);
        if self.last == Some(theme) {
            return None;
        }
        self.last = Some(theme);
        Some(theme)
    }

    pub fn reconnected(&mut self) {
        self.started = false;
        self.failed.clear();
        self.loading.clear();
        self.note = None;
    }

    pub fn take_toast(&mut self) -> Option<Toast> {
        self.toast.take()
    }

    pub fn note_refusal(&mut self, session: i64, key: &str) {
        if let Some(toast) = notice::refused(session, key) {
            self.toast = Some(toast);
        }
    }

    pub fn previewing(&self) -> Option<&str> {
        self.preview.as_deref()
    }

    fn set(&mut self, port: &mut dyn AgentPort, person: PersonTarget, key: &str, value: Value) {
        let previous = self.values.insert(key.to_owned(), value.clone());
        self.dirty = true;
        let id = port.act("settings.set", value_input(key, &value), person);
        self.pending.insert(
            id,
            Pending::Set {
                key: key.to_owned(),
                previous,
            },
        );
    }

    fn run(&mut self, port: &mut dyn AgentPort, person: PersonTarget, todo: Vec<Do>) {
        for action in todo {
            match action {
                Do::PreviewIcons(name) => {
                    let icons = FileIcons::default();
                    icons.use_none();
                    self.set_icons.insert(name.clone(), icons);
                    let id = port.themes(ThemeCall::IconSet { name: name.clone() });
                    self.pending.insert(id, Pending::IconSet(name));
                }
                Do::Select(name) => {
                    self.failed.remove(&name);
                    self.selected = Some(name);
                }
                Do::Preview(name) => {
                    self.failed.remove(&name);
                    self.selected = Some(name.clone());
                    self.preview = Some(name);
                    self.dirty = true;
                }
                Do::StopPreview => {
                    self.preview = None;
                    self.dirty = true;
                }
                Do::Apply(name) => {
                    let light =
                        self.entry(&name).map(|entry| entry.appearance) == Some(Appearance::Light);
                    let key = if light && self.flag(APPEARANCE_FOLLOW_SYSTEM) {
                        APPEARANCE_THEME_LIGHT
                    } else {
                        APPEARANCE_THEME
                    };
                    self.preview = None;
                    self.note = None;
                    self.set(port, person, key, json!(name));
                }
                Do::Store => {
                    self.store = Some(Store {
                        busy: true,
                        ..Store::default()
                    });
                    let id = port.act("theme.search", json!({"kind": "theme"}), person);
                    self.pending.insert(id, Pending::Search);
                }
                Do::CloseStore => self.store = None,
                Do::Install(theme) => {
                    if let Some(store) = &mut self.store {
                        store.message = None;
                    }
                    let input = json!({"id": theme, "kind": "theme"});
                    let id = port.act("theme.install", input, person);
                    self.pending.insert(id, Pending::Install(theme));
                }
                Do::Manage => self.manage = !self.manage,
                Do::Import => {
                    let path = self.import_path.trim().to_owned();
                    if !path.is_empty() {
                        let id = port.act("theme.import", json!({"path": path}), person);
                        self.pending.insert(id, Pending::Import);
                    }
                }
                Do::Remove(name, kind) => {
                    let kind = match kind {
                        ThemeKind::Theme => "theme",
                        ThemeKind::Icons => "icons",
                    };
                    let id = port.act("theme.remove", json!({"name": name, "kind": kind}), person);
                    self.pending.insert(id, Pending::Remove);
                }
                Do::Set(key, value) => {
                    self.note = None;
                    self.set(port, person, key, value);
                }
            }
        }
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(pending) = state.pending.remove(&id) else {
        return;
    };
    match pending {
        Pending::Settings => match read_view::<SettingsView>(result) {
            Ok(view) => {
                for row in view.rows {
                    state.values.insert(row.key, row.value);
                }
                state.dirty = true;
            }
            Err(message) => state.note = Some(message),
        },
        Pending::Themes => match read_view::<Listing<ThemeRow>>(result) {
            Ok(list) => {
                state.themes = list.rows;
                state.rebuild();
            }
            Err(message) => state.note = Some(message),
        },
        Pending::Icons => match read_view::<Listing<IconSetRow>>(result) {
            Ok(list) => {
                state.icon_sets = list.rows;
                state.set_icons.clear();
            }
            Err(message) => state.note = Some(message),
        },
        Pending::IconSet(name) => {
            if let Ok(PortOutcome::Themes {
                reply: ThemeReply::IconSet(view),
            }) = result
                && let Some(icons) = state.set_icons.get(&name)
            {
                icons.use_set(view.clone());
            }
        }
        Pending::Theme(name) => {
            state.loading.remove(&name);
            match read_view::<ThemeView>(result) {
                Ok(view) => {
                    state.cache.insert(name, theme_zed::theme_from_view(&view));
                    state.dirty = true;
                }
                Err(message) => {
                    state.failed.insert(name.clone());
                    state.note = Some(format!("Could not load {name}: {message}"));
                }
            }
        }
        Pending::Set { key, previous } => {
            if let Err(message) = result {
                match previous {
                    Some(value) => state.values.insert(key, value),
                    None => state.values.remove(&key),
                };
                state.dirty = true;
                state.note = Some(message.clone());
            }
        }
        Pending::Search => {
            let Some(store) = &mut state.store else {
                return;
            };
            store.busy = false;
            match result {
                Ok(PortOutcome::Acted { outcome, .. }) => {
                    let rows = outcome.data.get("rows").cloned().unwrap_or(Value::Null);
                    store.rows = serde_json::from_value(rows).unwrap_or_default();
                    store.message = store
                        .rows
                        .is_empty()
                        .then(|| "The list is empty.".to_owned());
                }
                Ok(_) => {
                    store.message = Some(
                        "Forge got an answer it does not know. Close the list and open it again."
                            .to_owned(),
                    )
                }
                Err(message) => store.message = Some(plain_refusal(message)),
            }
        }
        Pending::Install(_) => {
            state.refresh = true;
            if let Err(message) = result {
                let message = Some(plain_refusal(message));
                match &mut state.store {
                    Some(store) => store.message = message,
                    None => state.note = message,
                }
            }
        }
        Pending::Import | Pending::Remove => match result {
            Ok(_) => {
                state.note = None;
                state.refresh = true;
            }
            Err(message) => state.note = Some(message.clone()),
        },
    }
}

fn plain_refusal(message: &str) -> String {
    let said = match refusal_code(message) {
        Some(_) => message.split_once(": ").map_or(message, |(_, rest)| rest),
        None => message,
    };
    let said = said.split(" (forge_").next().unwrap_or(said);
    let said = said.strip_prefix("the theme list failed: ").unwrap_or(said);
    let mut letters = said.chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == SETTINGS_REFUSED {
        let key = event.payload.get("key").and_then(Value::as_str);
        let session = event
            .payload
            .get("by")
            .and_then(Value::as_str)
            .and_then(|by| by.strip_prefix("session:"))
            .and_then(|id| id.parse::<i64>().ok());
        if let (Some(key), Some(session)) = (key, session) {
            state.note_refusal(session, key);
        }
        return;
    }
    if event.payload.get("project").is_some() {
        return;
    }
    let Some(change) = notice::from_event(event) else {
        return;
    };
    match &change.value {
        Some(value) if !value.is_null() => {
            state.values.insert(change.key.clone(), value.clone());
        }
        Some(_) | None => {
            state.values.remove(&change.key);
        }
    }
    state.dirty = true;
    if change.by.is_some() {
        if let Some(toast) = notice::changed(&change) {
            state.toast = Some(toast);
            state.agent_change = Some(change);
        }
        return;
    }
    let normalised = |value: &Option<Value>| value.clone().filter(|value| !value.is_null());
    let reverses = state.agent_change.as_ref().is_some_and(|agent| {
        agent.key == change.key && normalised(&agent.previous) == normalised(&change.value)
    });
    if reverses && let Some(agent) = state.agent_change.take() {
        let session = agent.by.unwrap_or_default();
        state.toast = notice::undone(&change.key, change.value.as_ref(), session);
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    state.pump(port, cx.person);
    if let Some(toast) = state.toast.take() {
        *cx.toast = Some(toast);
    }
    let theme = *cx.theme;
    let mut todo = Vec::new();
    let mut filter = std::mem::take(&mut state.filter);
    let mut import_path = std::mem::take(&mut state.import_path);

    kit::page_header(
        ui,
        &theme,
        "Appearance",
        "Pick how Forge looks. Themes and file icons apply at once, and each one stays its author's work under its own licence.",
    );
    if let Some(note) = &state.note {
        ui.add_space(theme.space.s8);
        ui.label(
            RichText::new(note)
                .font(font_regular(theme.text.small))
                .color(theme.colors.warn),
        );
    }
    ui.add_space(theme.space.s22);
    theme_section(ui, &theme, state, &mut filter, &mut todo);
    if let Some(store) = &state.store {
        ui.add_space(theme.space.s12);
        let getting = state.pending.values().find_map(|pending| match pending {
            Pending::Install(id) => Some(id.as_str()),
            _ => None,
        });
        store_panel(ui, &theme, store, getting, &state.themes, &mut todo);
    }
    if state.manage {
        ui.add_space(theme.space.s12);
        manage_panel(ui, &theme, state, &mut import_path, &mut todo);
    }
    ui.add_space(theme.space.s22);
    icons_section(ui, &theme, state, &mut todo);
    ui.add_space(theme.space.s22);
    settings_columns(ui, &theme, state, &mut todo);

    let filter_changed = filter != state.filter;
    state.filter = filter;
    state.import_path = import_path;
    if filter_changed {
        state.refilter();
    }
    state.run(port, cx.person, todo);
}

fn theme_section(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    filter: &mut String,
    todo: &mut Vec<Do>,
) {
    ui.horizontal(|ui| {
        kit::heading(ui, theme, "Theme");
        ui.add_space(theme.space.s4);
        kit::note(ui, theme, &format!("{} installed", state.entries.len()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s12;
            let follow = state.flag(APPEARANCE_FOLLOW_SYSTEM);
            let system = state.system_dark;
            kit::Chip::new(&format!("Light · {}", state.text(APPEARANCE_THEME_LIGHT)))
                .mono(false)
                .active(follow && system == Some(false))
                .show(ui, theme);
            kit::Chip::new(&format!("Dark · {}", state.text(APPEARANCE_THEME)))
                .mono(false)
                .active(follow && system == Some(true))
                .show(ui, theme);
            if Check::new("appearance.follow_system", "Follow system:", follow)
                .off(None)
                .action("settings.set")
                .note_off()
                .show(ui, theme)
            {
                todo.push(Do::Set(APPEARANCE_FOLLOW_SYSTEM, json!(!follow)));
            }
        });
    });
    ui.add_space(theme.space.s12);
    let gap = theme.space.s16;
    let left_w = (ui.available_width() - gap) / 2.15;
    let right_w = left_w * 1.15;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.vertical(|ui| {
            ui.set_width(left_w);
            theme_list(ui, theme, state, filter, todo);
        });
        ui.vertical(|ui| {
            ui.set_width(right_w);
            preview_card(ui, theme, state, todo);
        });
    });
}

fn theme_list(ui: &mut Ui, theme: &Theme, state: &State, filter: &mut String, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let applied = state.text(APPEARANCE_THEME);
    let selected = state.selected_name();
    kit::card_frame(theme, None)
        .inner_margin(Margin::same(theme.space.s6 as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s2;
            TextBox::new("appearance.filter", "Filter installed themes")
                .hint("Filter installed themes")
                .width(ui.available_width())
                .show(ui, theme, filter);
            ui.add_space(theme.space.s6);
            egui::ScrollArea::vertical()
                .id_salt("appearance_themes")
                .max_height(theme.sizes.theme_list)
                .auto_shrink([false, true])
                .show_rows(ui, theme.sizes.theme_row, state.shown.len(), |ui, range| {
                    for position in range {
                        let Some(entry) = state.entries.get(state.shown[position]) else {
                            continue;
                        };
                        theme_row(
                            ui,
                            theme,
                            entry,
                            entry.name == applied,
                            entry.name == selected,
                            todo,
                        );
                    }
                });
            ui.add_space(theme.space.s4);
            let line = ui.available_rect_before_wrap().top();
            ui.painter()
                .hline(ui.max_rect().x_range(), line, Stroke::new(1.0, c.border));
            ui.add_space(theme.space.s8);
            kit::right_row(ui, theme, |ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s6;
                let manage = Btn::new("appearance.manage", "Manage")
                    .selected(state.manage)
                    .show(ui, theme);
                if manage.clicked() {
                    todo.push(Do::Manage);
                }
                let store_w = ui.available_width();
                let store = Btn::new("appearance.store", "Get themes")
                    .action("theme.search")
                    .width(store_w)
                    .show(ui, theme);
                if store.clicked() {
                    todo.push(Do::Store);
                }
            });
        });
}

/// The agent id tail for a theme name: lowercase words joined by `-`, at most 32 characters,
/// or a hash when the name has no ASCII letters or digits.
fn theme_key(name: &str) -> String {
    let mut key = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            key.push(ch.to_ascii_lowercase());
        } else if !key.is_empty() && !key.ends_with('-') {
            key.push('-');
        }
    }
    key.truncate(32);
    let key = key.trim_end_matches('-');
    if key.is_empty() {
        crate::ide::agent_id::fnv_hex(name.as_bytes())
    } else {
        key.to_owned()
    }
}

fn theme_row(
    ui: &mut Ui,
    theme: &Theme,
    entry: &Entry,
    applied: bool,
    selected: bool,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.theme_row),
        Sense::click(),
    );
    AgentControl::row(
        format!("appearance.theme:{}", theme_key(&entry.name)),
        entry.name.as_str(),
    )
    .selected(selected)
    .attach(ui, &response);
    let fill = if selected {
        c.selected
    } else {
        kit::state_fill(
            theme,
            Some(kit::interaction(&response)),
            egui::Color32::TRANSPARENT,
        )
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r7), fill);
    let painter = ui.painter();
    let radio = theme.sizes.radio;
    let center = pos2(rect.left() + theme.space.s8 + radio / 2.0, rect.center().y);
    kit::radio(painter, theme, center, applied);
    let mut x = center.x + radio / 2.0 + theme.space.s8;
    let cell = vec2(theme.sizes.theme_cell_w, theme.sizes.theme_cell_h);
    let strip = Rect::from_min_size(
        pos2(x, rect.center().y - cell.y / 2.0),
        vec2(cell.x * 4.0, cell.y),
    );
    for (index, at) in [0usize, 2, 3, 4].into_iter().enumerate() {
        let part = Rect::from_min_size(strip.min + vec2(cell.x * index as f32, 0.0), cell);
        let round = match index {
            0 => CornerRadius {
                nw: theme.radii.r6 / 2,
                sw: theme.radii.r6 / 2,
                ..CornerRadius::ZERO
            },
            3 => CornerRadius {
                ne: theme.radii.r6 / 2,
                se: theme.radii.r6 / 2,
                ..CornerRadius::ZERO
            },
            _ => CornerRadius::ZERO,
        };
        painter.rect_filled(part, round, entry.strip[at]);
    }
    painter.rect_stroke(
        strip,
        CornerRadius::same(theme.radii.r6 / 2),
        Stroke::new(1.0, c.text_disabled),
        egui::StrokeKind::Outside,
    );
    x = strip.right() + theme.space.s8;
    let tag = painter.layout_no_wrap(
        entry.tag.to_owned(),
        font_regular(theme.text.chip_small),
        c.text_muted,
    );
    let tag_x = rect.right() - theme.space.s8 - tag.size().x;
    let tag_y = rect.center().y - tag.size().y / 2.0;
    painter.galley(pos2(tag_x, tag_y), tag, c.text_muted);
    let name = painter.layout_no_wrap(entry.name.clone(), font_regular(theme.text.dense), c.text);
    let name_y = rect.center().y - name.size().y / 2.0;
    painter
        .with_clip_rect(Rect::from_min_max(
            pos2(x, rect.top()),
            pos2(tag_x - theme.space.s8, rect.bottom()),
        ))
        .galley(pos2(x, name_y), name, c.text);
    if response.clicked() {
        todo.push(Do::Select(entry.name.clone()));
    }
}

fn code_line(
    painter: &egui::Painter,
    at: Pos2,
    font: &FontId,
    parts: &[(&str, Color32)],
    fallback: Color32,
) {
    let mut job = LayoutJob::default();
    for (text, color) in parts {
        job.append(text, 0.0, TextFormat::simple(font.clone(), *color));
    }
    let galley = painter.layout_job(job);
    painter.galley(at, galley, fallback);
}

fn preview_card(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let selected = state.selected_name();
    let applied = state.text(APPEARANCE_THEME);
    let shown = state.shown_name(state.system_dark);
    let previewing = state.preview.is_some();
    let strip = state
        .entry(&selected)
        .map_or([c.bg, c.surface, c.text, c.step_info, c.ok, c.error], |e| {
            e.strip
        });
    kit::card_frame(theme, None)
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let head_h = theme.text.small * theme.text.line + theme.space.s8 * 2.0;
            let (head, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), head_h), Sense::hover());
            let p = ui.painter();
            p.hline(head.x_range(), head.bottom(), Stroke::new(1.0, c.border));
            p.text(
                pos2(head.left() + theme.space.s10, head.center().y),
                Align2::LEFT_CENTER,
                format!("Preview · {selected}"),
                font_semibold(theme.text.small),
                c.text,
            );
            p.text(
                pos2(head.right() - theme.space.s10, head.center().y),
                Align2::RIGHT_CENTER,
                "applies to the whole app",
                font_regular(theme.text.micro),
                c.text_muted,
            );
            let (body, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), theme.sizes.preview_height),
                Sense::hover(),
            );
            mock_app(ui, theme, body, strip);
            let (foot, _) = ui.allocate_exact_size(
                vec2(
                    ui.available_width(),
                    theme.sizes.button + theme.space.s8 * 2.0,
                ),
                Sense::hover(),
            );
            ui.painter()
                .hline(foot.x_range(), foot.top(), Stroke::new(1.0, c.border));
            let status = if previewing {
                format!("Previewing {shown} · not saved")
            } else {
                String::new()
            };
            ui.painter().text(
                pos2(foot.left() + theme.space.s10, foot.center().y),
                Align2::LEFT_CENTER,
                status,
                font_regular(theme.text.micro),
                c.text_muted,
            );
            let mut buttons = ui.new_child(
                UiBuilder::new()
                    .max_rect(foot.shrink2(vec2(theme.space.s10, theme.space.s8)))
                    .layout(Layout::right_to_left(Align::Center)),
            );
            buttons.spacing_mut().item_spacing.x = theme.space.s6;
            let same = selected == applied;
            let apply = Btn::new("appearance.apply", "Apply")
                .action("settings.set")
                .off((!(!same || previewing)).then_some("already applied"))
                .primary()
                .show(&mut buttons, theme);
            if apply.clicked() {
                todo.push(Do::Apply(selected.clone()));
            }
            if previewing {
                let stop =
                    Btn::new("appearance.preview.stop", "Stop preview").show(&mut buttons, theme);
                if stop.clicked() {
                    todo.push(Do::StopPreview);
                }
            }
            let can_preview = shown != selected;
            let preview = Btn::new("appearance.preview", "Preview")
                .off((!(can_preview)).then_some("already showing"))
                .show(&mut buttons, theme);
            if preview.clicked() {
                todo.push(Do::Preview(selected.clone()));
            }
        });
}

fn mock_app(ui: &mut Ui, theme: &Theme, body: Rect, strip: [Color32; 6]) {
    let [bg, panel, fg, acc, acc2, _] = strip;
    let p = ui.painter().with_clip_rect(body);
    p.rect_filled(body, 0.0, bg);
    let activity = Rect::from_min_size(body.min, vec2(theme.sizes.preview_activity, body.height()));
    let side = Rect::from_min_size(
        pos2(activity.right(), body.top()),
        vec2(theme.sizes.preview_sidebar, body.height()),
    );
    for rect in [activity, side] {
        p.rect_filled(rect, 0.0, panel);
        p.vline(
            rect.right() - 0.5,
            rect.y_range(),
            Stroke::new(1.0, fg.gamma_multiply(0.12)),
        );
    }
    let mut y = side.top() + theme.space.s10;
    let x = side.left() + theme.space.s8;
    let inner = side.width() - theme.space.s8 * 2.0;
    let bars = [
        (0.6, 0.5, true),
        (1.0, 0.12, false),
        (0.75, 0.6, true),
        (0.55, 0.6, true),
        (0.7, 0.6, true),
    ];
    for (share, alpha, thin) in bars {
        let height = if thin {
            theme.space.s6
        } else {
            theme.space.s16
        };
        let rect = Rect::from_min_size(pos2(x, y), vec2(inner * share, height));
        p.rect_filled(
            rect,
            CornerRadius::same(theme.radii.r6 / 2),
            fg.gamma_multiply(alpha),
        );
        y += height + theme.space.s6 + theme.space.s2 / 2.0;
    }
    let font = FontId::monospace(theme.text.micro);
    let step = theme.text.terminal_line;
    let left = side.right() + theme.space.s12;
    let top = body.top() + theme.space.s12;
    let dim = fg.gamma_multiply(0.55);
    let lines: [Vec<(&str, Color32)>; 7] = [
        vec![
            ("import", acc),
            (" { getPosts } ", fg),
            ("from", acc),
            (" ", fg),
            ("'@/lib/posts'", acc2),
        ],
        vec![],
        vec![("export async function", acc), (" BlogPage() {", fg)],
        vec![
            ("  ", fg),
            ("const", acc),
            (" posts = ", fg),
            ("await", acc),
            (" getPosts()", fg),
        ],
        vec![("  // 10 per page", dim)],
        vec![
            ("  ", fg),
            ("return", acc),
            (" <Pager total={", fg),
            ("42", acc2),
            ("} />", fg),
        ],
        vec![("}", fg)],
    ];
    let code = p.with_clip_rect(Rect::from_min_max(
        body.min,
        pos2(body.right() - theme.space.s12, body.bottom()),
    ));
    for (index, parts) in lines.iter().enumerate() {
        code_line(
            &code,
            pos2(left, top + step * index as f32),
            &font,
            parts,
            fg,
        );
    }
    let send_font = font_semibold(theme.text.small);
    let galley = p.layout_no_wrap("Send".to_owned(), send_font, bg);
    let pad = vec2(theme.space.s10, theme.space.s4);
    let send = Rect::from_min_size(
        pos2(left, top + step * lines.len() as f32 + theme.space.s14),
        galley.size() + pad * 2.0,
    );
    p.rect_filled(send, CornerRadius::same(theme.radii.r6), acc);
    p.galley(send.min + pad, galley, bg);
}

fn store_panel(
    ui: &mut Ui,
    theme: &Theme,
    store: &Store,
    getting: Option<&str>,
    themes: &[ThemeRow],
    todo: &mut Vec<Do>,
) {
    kit::card_frame(theme, None)
        .inner_margin(Margin::same(theme.space.s10 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                kit::heading(ui, theme, "Get themes");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close = Btn::new("appearance.store.close", "Close").show(ui, theme);
                    if close.clicked() {
                        todo.push(Do::CloseStore);
                    }
                });
            });
            kit::note(
                ui,
                theme,
                "Install downloads the theme from its author's GitHub page. Other Zed theme files work too: Manage, then Import.",
            );
            ui.add_space(theme.space.s8);
            if store.busy {
                kit::note(ui, theme, "Loading…");
            }
            if let Some(message) = &store.message {
                ui.label(
                    RichText::new(message)
                        .font(font_regular(theme.text.dense))
                        .color(theme.colors.text_2),
                );
            }
            for row in &store.rows {
                ui.horizontal(|ui| {
                    let about = match &row.author {
                        Some(author) => format!("{author} · {}", row.description),
                        None => row.description.clone(),
                    };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let installed = themes.iter().any(|theme| theme.family == row.name);
                        let (label, off) = if getting == Some(row.id.as_str()) {
                            ("Installing…", Some("Forge is downloading it"))
                        } else if installed {
                            (
                                "Installed",
                                Some("A theme with this name is already in your themes. Remove it in Manage to install this one."),
                            )
                        } else if getting.is_some() {
                            ("Install", Some("Another theme is downloading"))
                        } else {
                            ("Install", None)
                        };
                        let id = format!("appearance.store.install:{}", row.id);
                        let mut button = Btn::new(&id, label).action("theme.install").protected();
                        if let Some(reason) = off {
                            button = button.disabled(reason);
                        }
                        let install = button.show(ui, theme);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.label(
                                RichText::new(&row.name)
                                    .font(font_regular(theme.text.dense))
                                    .color(theme.colors.text),
                            );
                            let about = RichText::new(&about)
                                .font(font_regular(theme.text.meta))
                                .color(theme.colors.text_muted);
                            ui.add(egui::Label::new(about).truncate());
                        });
                        if install.clicked() {
                            todo.push(Do::Install(row.id.clone()));
                        }
                    });
                });
            }
        });
}

fn manage_panel(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    import_path: &mut String,
    todo: &mut Vec<Do>,
) {
    kit::card_frame(theme, None)
        .inner_margin(Margin::same(theme.space.s10 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            kit::heading(ui, theme, "Manage");
            ui.add_space(theme.space.s8);
            let removable: Vec<(&str, ThemeKind)> = state
                .themes
                .iter()
                .map(|row| (row.name.as_str(), ThemeKind::Theme))
                .chain(
                    state
                        .icon_sets
                        .iter()
                        .map(|row| (row.name.as_str(), ThemeKind::Icons)),
                )
                .collect();
            if removable.is_empty() {
                kit::note(
                    ui,
                    theme,
                    "Nothing imported yet. Built-in themes cannot be removed.",
                );
            }
            for (name, kind) in removable {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(name)
                            .font(font_regular(theme.text.dense))
                            .color(theme.colors.text),
                    );
                    let word = match kind {
                        ThemeKind::Theme => "theme",
                        ThemeKind::Icons => "file icons",
                    };
                    kit::note(ui, theme, word);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let remove =
                            Btn::new(&format!("appearance.remove:{word}:{name}"), "Remove")
                                .action("theme.remove")
                                .protected()
                                .show(ui, theme);
                        if remove.clicked() {
                            todo.push(Do::Remove(name.to_owned(), kind));
                        }
                    });
                });
            }
            ui.add_space(theme.space.s10);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s6;
                let import_w = ui
                    .painter()
                    .layout_no_wrap(
                        "Import".to_owned(),
                        font_medium(theme.text.small),
                        theme.colors.text,
                    )
                    .size()
                    .x
                    + theme.space.s10 * 2.0;
                let width = ui.available_width() - import_w - theme.space.s6;
                let import_field = TextBox::new(
                    "appearance.import.path",
                    "Path of a Zed theme file or an icon set folder",
                )
                .hint("Path of a Zed theme file or an icon set folder")
                .width(width)
                .show(ui, theme, import_path);
                let ready = !import_path.trim().is_empty();
                let import = Btn::new("appearance.import", "Import")
                    .action("theme.import")
                    .off((!(ready)).then_some("type a path first"))
                    .show(ui, theme);
                if import.clicked() || (ready && kit::entered(&import_field)) {
                    todo.push(Do::Import);
                }
            });
        });
}

fn icons_section(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    kit::heading(ui, theme, "File icons");
    ui.add_space(theme.space.s12);
    let cards = state.icon_cards();
    let current = state.text(APPEARANCE_ICONS);
    let gap = theme.space.s12;
    let width = (ui.available_width() - gap * 2.0) / 3.0;
    let rows = cards.len().div_ceil(3);
    let row_height = theme.sizes.icon_card;
    let scroll = egui::ScrollArea::vertical()
        .id_salt("appearance_icons")
        .max_height(row_height * 3.0 + gap * 2.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_height, rows, |ui, range| {
            ui.spacing_mut().item_spacing.y = gap;
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for card in cards.iter().skip(row * 3).take(3) {
                        let icons = state.card_icons(&card.value);
                        if icons.is_none() && card.value != ICONS_NONE {
                            todo.push(Do::PreviewIcons(card.value.clone()));
                        }
                        icon_card(ui, theme, card, icons, card.value == current, width, todo);
                    }
                });
            }
        });
    crate::drive::mark::scroll_bars(ui, scroll.id);
}

fn icon_card(
    ui: &mut Ui,
    theme: &Theme,
    card: &IconCard,
    icons: Option<&FileIcons>,
    on: bool,
    width: f32,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, theme.sizes.icon_card), Sense::click());
    let control_id = format!("appearance.icons:{}", card.value);
    AgentControl::button(control_id, format!("File icons: {}", card.title))
        .selected(on)
        .action("settings.set")
        .attach(ui, &response);
    let fill = kit::state_fill(theme, Some(kit::interaction(&response)), c.card_bg());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        fill,
        Stroke::new(1.0, if on { c.accent } else { c.border }),
        StrokeKind::Inside,
    );
    let pad = theme.space.s10;
    let top_left = rect.min + vec2(pad, pad);
    let swatch = theme.sizes.icon_swatch;
    if card.value == ICONS_NONE {
        ui.painter().text(
            pos2(top_left.x, top_left.y + swatch / 2.0),
            Align2::LEFT_CENTER,
            SAMPLE_FILES[..2].join("    "),
            font_regular(theme.text.dense),
            c.text_2,
        );
    } else {
        let size = theme.sizes.icon_inline;
        for (index, file) in SAMPLE_FILES.into_iter().enumerate() {
            let at = Rect::from_min_size(
                top_left + vec2((swatch + theme.space.s6) * index as f32, 0.0),
                vec2(swatch, swatch),
            );
            ui.painter()
                .rect_filled(at, CornerRadius::same(theme.radii.r6), c.panel);
            if let Some(icons) = icons
                && ui.is_rect_visible(at)
            {
                let left = pos2(at.center().x - size / 2.0, at.center().y);
                icons.paint(
                    ui.painter(),
                    theme,
                    FileEntry::File(file),
                    left,
                    size,
                    false,
                );
            }
        }
    }
    let name_y = rect.top() + pad + swatch + theme.space.s10;
    let name = ui.painter().text(
        pos2(rect.left() + pad, name_y),
        Align2::LEFT_TOP,
        &card.title,
        font_regular(theme.text.dense),
        c.text,
    );
    ui.painter().text(
        pos2(rect.left() + pad, name.bottom()),
        Align2::LEFT_TOP,
        &card.by,
        font_regular(theme.text.micro),
        c.text_muted,
    );
    if response.clicked() && !on {
        todo.push(Do::Set(APPEARANCE_ICONS, json!(card.value)));
    }
}

fn row_label(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.dense))
            .color(theme.colors.text),
    );
}

fn stepper(
    ui: &mut Ui,
    theme: &Theme,
    prefix: &str,
    text: &str,
    mono: bool,
    range: (i64, i64),
    value: i64,
) -> Option<i64> {
    let mut changed = None;
    ui.spacing_mut().item_spacing.x = theme.space.s6;
    let can_up = value < range.1;
    let can_down = value > range.0;
    let plus = step_button(ui, theme, &format!("{prefix}.inc"), "Larger", "+", can_up);
    let minus = step_button(
        ui,
        theme,
        &format!("{prefix}.dec"),
        "Smaller",
        "−",
        can_down,
    );
    if plus {
        changed = Some(value + 1);
    }
    if minus {
        changed = Some(value - 1);
    }
    kit::Chip::new(text)
        .mono(mono)
        .active(false)
        .show(ui, theme);
    changed
}

fn step_button(ui: &mut Ui, theme: &Theme, id: &str, label: &str, glyph: &str, on: bool) -> bool {
    let c = theme.colors;
    let size = vec2(theme.sizes.small_btn, theme.sizes.small_btn);
    let sense = if on { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let fill = if on && response.is_pointer_button_down_on() {
        c.selected
    } else if on && response.hovered() {
        c.hover_strong
    } else {
        c.surface_2
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r7),
        fill,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    let ink = if on { c.text } else { c.text_disabled };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        font_medium(theme.text.base),
        ink,
    );
    let mut control = AgentControl::button(id, label).action("settings.set");
    if !on {
        control = control.disabled("at the limit");
    }
    control.attach(ui, &response);
    response.clicked()
}

fn settings_columns(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    let gap = theme.space.s18;
    let width = (ui.available_width() - gap) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.vertical(|ui| {
            ui.set_width(width);
            interface_column(ui, theme, state, todo);
        });
        ui.vertical(|ui| {
            ui.set_width(width);
            editor_column(ui, theme, state, todo);
        });
    });
}

fn interface_column(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    ui.spacing_mut().item_spacing.y = theme.space.s10;
    kit::heading(ui, theme, "Interface");
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        row_label(ui, theme, "Density");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let options = [("compact", "Compact"), ("comfortable", "Comfortable")];
            let current = state.density().setting();
            let on = options.iter().position(|(slug, _)| *slug == current);
            if let Some(index) = Seg::new("appearance.density", &options, on)
                .action("settings.set")
                .show(ui, theme)
                .filter(|index| Some(*index) != on)
            {
                todo.push(Do::Set(UI_DENSITY, json!(options[index].0)));
            }
        });
    });
    let size = state.number(UI_FONT_SIZE);
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        row_label(ui, theme, "UI font size");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let shown = format!("{size} px");
            if let Some(next) = stepper(
                ui,
                theme,
                "appearance.font_size",
                &shown,
                false,
                UI_FONT_RANGE,
                size,
            ) {
                todo.push(Do::Set(UI_FONT_SIZE, json!(next)));
            }
        });
    });
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        row_label(ui, theme, "Open projects in");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let options = [
                ("agentic", "Agentic"),
                ("ide", "IDE"),
                ("last", "Last used"),
            ];
            let current = state.text(UI_OPEN_IN);
            let on = options.iter().position(|(slug, _)| *slug == current);
            if let Some(index) = Seg::new("appearance.open_in", &options, on)
                .action("settings.set")
                .show(ui, theme)
                .filter(|index| Some(*index) != on)
            {
                todo.push(Do::Set(UI_OPEN_IN, json!(options[index].0)));
            }
        });
    });
    let motion = state.flag(UI_REDUCE_MOTION);
    if Check::new("appearance.reduce_motion", "Reduce motion", motion)
        .off(None)
        .action("settings.set")
        .note_off()
        .show(ui, theme)
    {
        todo.push(Do::Set(UI_REDUCE_MOTION, json!(!motion)));
    }
}

fn editor_column(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Vec<Do>) {
    ui.spacing_mut().item_spacing.y = theme.space.s10;
    kit::heading(ui, theme, "Editor");
    let size = state.number(EDITOR_FONT_SIZE);
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        row_label(ui, theme, "Font");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let shown = format!("{} · {size}", crate::theme::EDITOR_FONT_NAME);
            if let Some(next) = stepper(
                ui,
                theme,
                "appearance.editor_font_size",
                &shown,
                true,
                EDITOR_FONT_RANGE,
                size,
            ) {
                todo.push(Do::Set(EDITOR_FONT_SIZE, json!(next)));
            }
        });
    });
    ui.label(
        RichText::new("The font family is fixed for now; only the size changes.")
            .font(font_regular(theme.text.micro))
            .color(theme.colors.text_muted),
    );
    Check::new("appearance.ligatures", "Ligatures", true)
        .off(Some("not supported"))
        .action("settings.set")
        .note_off()
        .show(ui, theme);
    let marks = state.flag(EDITOR_AGENT_MARKS);
    if Check::new("appearance.agent_marks", "Mark lines agents changed", marks)
        .off(None)
        .action("settings.set")
        .note_off()
        .show(ui, theme)
    {
        todo.push(Do::Set(EDITOR_AGENT_MARKS, json!(!marks)));
    }
    Check::new(
        "appearance.local_autocomplete",
        "Autocomplete with a local model",
        false,
    )
    .off(Some("not planned yet"))
    .action("settings.set")
    .note_off()
    .show(ui, theme);
}
