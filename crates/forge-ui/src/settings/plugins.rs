use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use egui::epaint::StrokeKind;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Label, Layout, Margin, RichText,
    Sense, Stroke, Ui, vec2,
};
use forge_core::Event;
use forge_core::ipc_m8::CallRefusal;
use forge_core::ipc_plugins::{
    EntryRow, GrantState, PluginCall, PluginId, PluginReply, PluginRow, PluginState, SignerRow,
    Trust,
};
use forge_core::settings::PLUGINS_DIR;
use forge_core::surface::Class;
use forge_core::surface::plugins::{
    PLUGIN_CHANGED, PLUGIN_ENABLE, PLUGIN_GRANT, PLUGIN_INSTALL, PLUGIN_REMOVE, PLUGIN_RESTART,
    PLUGIN_SIGNER_SET,
};
use forge_core::surface::settings::{SETTINGS_CHANGED, SETTINGS_SET};
use serde_json::json;

use super::kit::{self, Btn, Check, Chip, Switch, TextBox};
use super::plugin_consent::{self, Choice, Sheet, SheetKind, class_ink, class_name};
use super::{Cx, Page};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const ARRIVES_LATER: &str = "not in this Forge yet";
pub const NET_OFF_WHY: &str = "no plugin can be given a site in this Forge, and Forge cannot block a plugin's own connections";
const FOLDER_LOCKED: &str =
    "Remove your plugins first: the folder cannot change while plugins are installed.";
const NO_PATH: &str = "Type the folder first.";
const COLUMNS: [(Class, &str, &str); 4] = [
    (Class::Read, "Reads", "runs freely"),
    (Class::Write, "Writes", "Build turns, in reach"),
    (Class::External, "External", "asks you each call"),
    (Class::Destructive, "Destructive", "asks you each call"),
];

#[derive(Debug, Clone, PartialEq)]
enum Pending {
    List,
    Signers,
    Plugin(String),
    Remove(String),
    Install,
    Dir { path: String, then: Option<String> },
    Signer,
}

#[derive(Debug)]
struct SheetState {
    plugin: PluginId,
    kind: SheetKind,
    keys: Vec<String>,
    busy: bool,
}

#[derive(Debug, Default)]
struct Install {
    path: String,
    error: Option<String>,
    busy: bool,
}

#[derive(Debug, Default)]
struct Folder {
    path: String,
    error: Option<String>,
    busy: bool,
    then: Option<String>,
}

#[derive(Debug, Default)]
struct Publishers {
    key: String,
    name: String,
    error: Option<String>,
    removing: Option<String>,
}

#[derive(Debug)]
struct Removing {
    plugin: String,
    keep: bool,
}

#[derive(Debug)]
struct Last {
    text: String,
    at_ms: i64,
}

#[derive(Debug, Default)]
pub struct State {
    started: bool,
    loaded: bool,
    stale: bool,
    rows: Vec<PluginRow>,
    dir: Option<PathBuf>,
    logs: PathBuf,
    signers: Vec<SignerRow>,
    open: BTreeSet<String>,
    open_logs: BTreeSet<String>,
    refusals: HashMap<String, String>,
    notice: Option<String>,
    pending: HashMap<PortCommandId, Pending>,
    sheet: Option<SheetState>,
    install: Option<Install>,
    install_next: Option<String>,
    folder: Option<Folder>,
    publishers: Option<Publishers>,
    removing: Option<Removing>,
    revoking: Option<String>,
    last: Option<Last>,
    heights: HashMap<String, f32>,
}

enum Do {
    OpenInstall,
    InstallSubmit,
    InstallCancel,
    Allow(String),
    Switch(String, bool),
    SheetConfirm,
    SheetCancel,
    Restart(String),
    Approve(String),
    Entry(String, String, bool),
    AskRevoke(String),
    RevokeCancel,
    RevokeAll(String),
    Expand(String),
    Log(String),
    AskRemove(String),
    RemoveConfirm,
    RemoveCancel,
    RemoveKeep(bool),
    PublishersOpen,
    PublishersClose,
    SignerAdd,
    SignerAsk(String),
    SignerCancel,
    SignerRemove(String),
    FolderOpen,
    FolderSubmit,
    FolderCancel,
}

pub fn pending_keys(row: &PluginRow) -> Vec<String> {
    let entries = plugin_consent::entries(row)
        .filter(|entry| entry.grant == GrantState::Pending)
        .map(|entry| entry.key.clone());
    let grants = row
        .grants
        .iter()
        .filter(|grant| grant.active && grant.grant == GrantState::Pending)
        .map(|grant| grant.key.clone());
    entries.chain(grants).collect()
}

fn granted_keys(row: &PluginRow) -> Vec<String> {
    let entries = plugin_consent::entries(row)
        .filter(|entry| entry.grant == GrantState::Granted)
        .map(|entry| entry.key.clone());
    let grants = row
        .grants
        .iter()
        .filter(|grant| grant.active && grant.grant == GrantState::Granted)
        .map(|grant| grant.key.clone());
    entries.chain(grants).collect()
}

fn never_allowed(row: &PluginRow) -> bool {
    !row.enabled
        && row.held.is_none()
        && !matches!(row.state, PluginState::Unavailable { .. })
        && !pending_keys(row).is_empty()
}

fn needs_you(row: &PluginRow) -> bool {
    row.held.is_some()
        || (row.enabled
            && matches!(
                row.state,
                PluginState::Crashed { .. } | PluginState::Hung | PluginState::Blocked { .. }
            ))
}

fn call(state: &mut State, port: &mut dyn AgentPort, call: PluginCall, kind: Pending) {
    let id = port.plugins(call);
    state.pending.insert(id, kind);
}

fn sync(state: &mut State, port: &mut dyn AgentPort) {
    if !state.started {
        state.started = true;
        state.stale = true;
    }
    if std::mem::take(&mut state.stale) {
        call(state, port, PluginCall::List, Pending::List);
        call(state, port, PluginCall::Signers, Pending::Signers);
    }
    if let Some(path) = state.install_next.take() {
        state.install = Some(Install {
            path: path.clone(),
            error: None,
            busy: true,
        });
        call(
            state,
            port,
            PluginCall::Install {
                path: PathBuf::from(path),
            },
            Pending::Install,
        );
    }
}

pub fn reconnected(state: &mut State) {
    state.started = false;
    state.refusals.clear();
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(kind) = state.pending.remove(&id) else {
        return;
    };
    match result {
        Err(message) => failed(state, kind, message),
        Ok(PortOutcome::Plugins { reply, .. }) => done(state, kind, reply),
        Ok(PortOutcome::Acted { .. }) => {
            if let Pending::Dir { path, then } = kind {
                state.dir = Some(PathBuf::from(path));
                state.folder = None;
                state.stale = true;
                state.install_next = then;
            }
        }
        Ok(_) => {}
    }
}

fn refusal_text(refusal: &CallRefusal) -> String {
    match refusal {
        CallRefusal::Stale { .. } => {
            "The plugin changed while you were looking. Look again, then confirm.".to_owned()
        }
        other => other.to_string(),
    }
}

fn failed(state: &mut State, kind: Pending, message: &str) {
    match kind {
        Pending::List => state.notice = Some(format!("Could not read the plugins: {message}")),
        Pending::Signers => {}
        Pending::Plugin(id) | Pending::Remove(id) => {
            state.sheet = None;
            state.removing = None;
            state.refusals.insert(id, message.to_owned());
        }
        Pending::Install => {
            if let Some(install) = state.install.as_mut() {
                install.busy = false;
                install.error = Some(message.to_owned());
            }
        }
        Pending::Dir { .. } => {
            if let Some(folder) = state.folder.as_mut() {
                folder.busy = false;
                folder.error = Some(message.to_owned());
            }
        }
        Pending::Signer => {
            if let Some(publishers) = state.publishers.as_mut() {
                publishers.error = Some(message.to_owned());
            }
        }
    }
}

fn upsert(state: &mut State, row: &PluginRow) {
    match state.rows.iter_mut().find(|known| known.id == row.id) {
        Some(known) => *known = row.clone(),
        None => state.rows.push(row.clone()),
    }
    refresh_sheet(state);
}

fn refresh_sheet(state: &mut State) {
    let Some(sheet) = state.sheet.as_mut() else {
        return;
    };
    let row = state.rows.iter().find(|row| row.id == sheet.plugin);
    match row {
        Some(row) if !pending_keys(row).is_empty() => {
            sheet.keys = pending_keys(row);
            sheet.kind = if row.held.is_some() {
                SheetKind::Approve
            } else {
                SheetKind::Allow
            };
        }
        _ => state.sheet = None,
    }
}

fn done(state: &mut State, kind: Pending, reply: &PluginReply) {
    match (kind, reply) {
        (
            Pending::List,
            PluginReply::Plugins {
                rows, dir, logs, ..
            },
        ) => {
            state.rows.clone_from(rows);
            state.dir.clone_from(dir);
            state.logs.clone_from(logs);
            state.loaded = true;
            let ids: BTreeSet<&str> = state.rows.iter().map(|row| row.id.as_str()).collect();
            state.refusals.retain(|id, _| ids.contains(id.as_str()));
            state.open.retain(|id| ids.contains(id.as_str()));
            refresh_sheet(state);
        }
        (Pending::List, PluginReply::Refused(refusal)) => {
            state.notice = Some(format!("Could not read the plugins: {refusal}"));
        }
        (Pending::Signers | Pending::Signer, PluginReply::Signers(rows)) => {
            state.signers.clone_from(rows);
            if let Some(publishers) = state.publishers.as_mut() {
                publishers.error = None;
            }
        }
        (Pending::Signer, PluginReply::Refused(refusal)) => {
            if let Some(publishers) = state.publishers.as_mut() {
                publishers.error = Some(refusal_text(refusal));
            }
        }
        (Pending::Plugin(id), PluginReply::Changed(row)) => {
            state.refusals.remove(&id);
            if state
                .sheet
                .as_ref()
                .is_some_and(|sheet| sheet.plugin == row.id)
            {
                state.sheet = None;
            }
            upsert(state, row);
        }
        (Pending::Plugin(id), PluginReply::Refused(refusal)) => {
            state.sheet = None;
            state.refusals.insert(id, refusal_text(refusal));
            state.stale = true;
        }
        (Pending::Remove(id), PluginReply::Removed { .. }) => {
            state.rows.retain(|row| row.id.as_str() != id);
            state.refusals.remove(&id);
            state.open.remove(&id);
            state.removing = None;
            state.stale = true;
        }
        (Pending::Remove(id), PluginReply::Refused(refusal)) => {
            state.removing = None;
            state.refusals.insert(id, refusal_text(refusal));
        }
        (Pending::Install, PluginReply::Changed(row)) => {
            state.install = None;
            upsert(state, row);
            state.stale = true;
        }
        (Pending::Install, PluginReply::Refused(refusal)) => {
            if let Some(install) = state.install.as_mut() {
                install.busy = false;
                install.error = Some(refusal_text(refusal));
            }
        }
        _ => {}
    }
}

fn verb(change: &str) -> &'static str {
    match change {
        "installed" => "installed",
        "updated" => "updated",
        "held" => "held an update of",
        "approved" => "approved",
        "enabled" => "turned on",
        "disabled" => "turned off",
        "granted" => "granted permissions of",
        "revoked" => "revoked permissions of",
        "crashed" => "stopped after a crash:",
        "restarted" => "restarted",
        "blocked" => "blocked",
        "removed" => "removed",
        _ => "changed",
    }
}

fn who(by: &str) -> String {
    match by {
        "user" => "You".to_owned(),
        "forge" => "Forge".to_owned(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

pub fn event(state: &mut State, event: &Event) {
    match event.kind.as_str() {
        PLUGIN_CHANGED => {
            state.stale = true;
            let field = |key: &str| event.payload.get(key).and_then(|value| value.as_str());
            let Some(plugin) = field("plugin") else {
                return;
            };
            state.refusals.remove(plugin);
            let name = state
                .rows
                .iter()
                .find(|row| row.id.as_str() == plugin)
                .map_or(plugin, |row| row.display_name.as_str());
            state.last = Some(Last {
                text: format!(
                    "{} · {} {name}",
                    who(field("by").unwrap_or("forge")),
                    verb(field("change").unwrap_or_default()),
                ),
                at_ms: event.at_ms,
            });
        }
        SETTINGS_CHANGED => {
            let key = event.payload.get("key").and_then(|value| value.as_str());
            if key.is_none_or(|key| key == PLUGINS_DIR) {
                state.stale = true;
            }
        }
        _ => {}
    }
}

fn open_sheet(state: &mut State, plugin: &str) {
    let Some(row) = state.rows.iter().find(|row| row.id.as_str() == plugin) else {
        return;
    };
    let keys = pending_keys(row);
    if keys.is_empty() {
        return;
    }
    state.sheet = Some(SheetState {
        plugin: row.id.clone(),
        kind: if row.held.is_some() {
            SheetKind::Approve
        } else {
            SheetKind::Allow
        },
        keys,
        busy: false,
    });
}

fn id_of(state: &State, plugin: &str) -> Option<PluginId> {
    state
        .rows
        .iter()
        .find(|row| row.id.as_str() == plugin)
        .map(|row| row.id.clone())
}

fn run(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>, action: Do) {
    state.notice = None;
    match action {
        Do::OpenInstall => state.install = Some(Install::default()),
        Do::InstallCancel => state.install = None,
        Do::InstallSubmit => {
            let path = state
                .install
                .as_ref()
                .map(|install| install.path.trim().to_owned())
                .unwrap_or_default();
            if path.is_empty() {
                return;
            }
            if state.dir.is_none() {
                state.install = None;
                state.folder = Some(Folder {
                    then: Some(path),
                    ..Folder::default()
                });
                return;
            }
            if let Some(install) = state.install.as_mut() {
                install.busy = true;
                install.error = None;
            }
            call(
                state,
                port,
                PluginCall::Install {
                    path: PathBuf::from(path),
                },
                Pending::Install,
            );
        }
        Do::Allow(plugin) => {
            state.refusals.remove(&plugin);
            open_sheet(state, &plugin);
        }
        Do::Approve(plugin) => {
            state.refusals.remove(&plugin);
            open_sheet(state, &plugin);
        }
        Do::Switch(plugin, on) => {
            state.refusals.remove(&plugin);
            let Some(id) = id_of(state, &plugin) else {
                return;
            };
            if on
                && state
                    .rows
                    .iter()
                    .any(|row| row.id == id && !pending_keys(row).is_empty())
            {
                open_sheet(state, &plugin);
                return;
            }
            call(
                state,
                port,
                PluginCall::Enable {
                    plugin: id,
                    on,
                    accept: Vec::new(),
                },
                Pending::Plugin(plugin),
            );
        }
        Do::SheetCancel => state.sheet = None,
        Do::SheetConfirm => {
            let Some(sheet) = state.sheet.as_mut() else {
                return;
            };
            sheet.busy = true;
            let (plugin, keys, kind) = (sheet.plugin.clone(), sheet.keys.clone(), sheet.kind);
            let message = match kind {
                SheetKind::Allow => PluginCall::Enable {
                    plugin: plugin.clone(),
                    on: true,
                    accept: keys,
                },
                SheetKind::Approve => PluginCall::Grant {
                    plugin: plugin.clone(),
                    keys,
                    on: true,
                },
            };
            call(
                state,
                port,
                message,
                Pending::Plugin(plugin.as_str().to_owned()),
            );
        }
        Do::Restart(plugin) => {
            state.refusals.remove(&plugin);
            if let Some(id) = id_of(state, &plugin) {
                call(
                    state,
                    port,
                    PluginCall::Restart { plugin: id },
                    Pending::Plugin(plugin),
                );
            }
        }
        Do::Entry(plugin, key, on) => {
            if let Some(id) = id_of(state, &plugin) {
                call(
                    state,
                    port,
                    PluginCall::Grant {
                        plugin: id,
                        keys: vec![key],
                        on,
                    },
                    Pending::Plugin(plugin),
                );
            }
        }
        Do::AskRevoke(plugin) => state.revoking = Some(plugin),
        Do::RevokeCancel => state.revoking = None,
        Do::RevokeAll(plugin) => {
            state.revoking = None;
            let keys = state
                .rows
                .iter()
                .find(|row| row.id.as_str() == plugin)
                .map(granted_keys)
                .unwrap_or_default();
            if let (Some(id), false) = (id_of(state, &plugin), keys.is_empty()) {
                call(
                    state,
                    port,
                    PluginCall::Grant {
                        plugin: id,
                        keys,
                        on: false,
                    },
                    Pending::Plugin(plugin),
                );
            }
        }
        Do::Expand(plugin) => {
            if !state.open.remove(&plugin) {
                state.open.insert(plugin);
            }
        }
        Do::Log(plugin) => {
            if !state.open_logs.remove(&plugin) {
                state.open_logs.insert(plugin);
            }
        }
        Do::AskRemove(plugin) => {
            state.removing = Some(Removing {
                plugin,
                keep: false,
            });
        }
        Do::RemoveCancel => state.removing = None,
        Do::RemoveKeep(keep) => {
            if let Some(removing) = state.removing.as_mut() {
                removing.keep = keep;
            }
        }
        Do::RemoveConfirm => {
            let Some(removing) = state.removing.as_ref() else {
                return;
            };
            let (plugin, keep_data) = (removing.plugin.clone(), removing.keep);
            if let Some(id) = id_of(state, &plugin) {
                call(
                    state,
                    port,
                    PluginCall::Remove {
                        plugin: id,
                        keep_data,
                    },
                    Pending::Remove(plugin),
                );
            }
        }
        Do::PublishersOpen => state.publishers = Some(Publishers::default()),
        Do::PublishersClose => state.publishers = None,
        Do::SignerAdd => {
            let Some(publishers) = state.publishers.as_mut() else {
                return;
            };
            let key = publishers.key.trim().to_owned();
            let name = publishers.name.trim().to_owned();
            if key.is_empty() || name.is_empty() {
                publishers.error = Some("Both the publisher's name and key are needed.".to_owned());
                return;
            }
            publishers.key.clear();
            publishers.name.clear();
            call(
                state,
                port,
                PluginCall::Signer {
                    key,
                    name: Some(name),
                    on: true,
                },
                Pending::Signer,
            );
        }
        Do::SignerAsk(key) => {
            if let Some(publishers) = state.publishers.as_mut() {
                publishers.removing = Some(key);
            }
        }
        Do::SignerCancel => {
            if let Some(publishers) = state.publishers.as_mut() {
                publishers.removing = None;
            }
        }
        Do::SignerRemove(key) => {
            if let Some(publishers) = state.publishers.as_mut() {
                publishers.removing = None;
            }
            call(
                state,
                port,
                PluginCall::Signer {
                    key,
                    name: None,
                    on: false,
                },
                Pending::Signer,
            );
        }
        Do::FolderOpen => {
            state.folder = Some(Folder {
                path: state
                    .dir
                    .as_ref()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default(),
                ..Folder::default()
            });
        }
        Do::FolderCancel => state.folder = None,
        Do::FolderSubmit => {
            let Some(folder) = state.folder.as_mut() else {
                return;
            };
            let path = folder.path.trim().to_owned();
            if path.is_empty() {
                return;
            }
            folder.busy = true;
            folder.error = None;
            let then = folder.then.clone();
            let id = port.act(
                SETTINGS_SET,
                json!({"key": PLUGINS_DIR, "text": path, "layer": "app"}),
                cx.person,
            );
            state.pending.insert(id, Pending::Dir { path, then });
        }
    }
}

fn rich(text: impl Into<String>, font: FontId, color: Color32) -> RichText {
    RichText::new(text).font(font).color(color)
}

fn mono(theme: &Theme) -> FontId {
    FontId::monospace(theme.text.meta)
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn rule(ui: &mut Ui, theme: &Theme) {
    let half = ui.spacing().item_spacing.y / 2.0;
    let rect = ui.min_rect();
    ui.painter().hline(
        rect.x_range(),
        ui.cursor().top() - half,
        Stroke::new(1.0, theme.colors.border),
    );
}

fn adds(row: &PluginRow) -> String {
    let mut parts = Vec::new();
    if !row.tools.is_empty() {
        parts.push(plural(row.tools.len(), "tool"));
    }
    if !row.panels.is_empty() {
        parts.push(plural(row.panels.len(), "panel"));
    }
    if !row.commands.is_empty() {
        parts.push(plural(row.commands.len(), "command"));
    }
    if !row.mcp_servers.is_empty() {
        parts.push(format!(
            "{} (off)",
            plural(row.mcp_servers.len(), "MCP server")
        ));
    }
    if parts.is_empty() {
        "adds nothing yet".to_owned()
    } else {
        parts.join(", ")
    }
}

enum Act {
    None,
    Restart,
    Approve(String),
    Allow,
}

struct Status {
    dot: Color32,
    text: String,
    detail: Option<String>,
    act: Act,
}

fn status(theme: &Theme, row: &PluginRow) -> Status {
    let c = theme.colors;
    let plain = |dot, text: &str| Status {
        dot,
        text: text.to_owned(),
        detail: None,
        act: Act::None,
    };
    match &row.state {
        PluginState::Unavailable { reason } => {
            let lead = if reason.to_lowercase().contains("newer forge") {
                "Needs a newer Forge"
            } else {
                "Not available on this PC"
            };
            plain(c.dot_idle, &format!("{lead}: {reason}"))
        }
        PluginState::Blocked { reason } => plain(c.error, &format!("Blocked: {reason}")),
        _ if !row.enabled && never_allowed(row) => Status {
            act: Act::Allow,
            ..plain(
                c.dot_idle,
                "Installed off. Nothing runs until you allow it.",
            )
        },
        _ if !row.enabled => plain(
            c.dot_idle,
            "Turned off. Its tools, panels and commands are hidden.",
        ),
        PluginState::Crashed { message, restarts } => Status {
            detail: (!message.is_empty()).then(|| message.clone()),
            act: Act::Restart,
            ..plain(
                c.error,
                &format!(
                    "Crashed {} in 10 min; stopped. Other plugins are fine.",
                    plural((*restarts).max(1) as usize, "time")
                ),
            )
        },
        PluginState::Hung => Status {
            act: Act::Restart,
            ..plain(
                c.error,
                "Did not answer in time; stopped. Other plugins are fine.",
            )
        },
        _ if row.held.is_some() => {
            let held = row.held.as_ref();
            let to = held.map_or("", |held| held.to.as_str());
            let from = held.map_or("", |held| held.from.as_str());
            let keys = held.map_or(String::new(), |held| held.pending.join(", "));
            Status {
                act: Act::Approve(to.to_owned()),
                ..plain(c.warn, &format!("{to} wants {keys} · {from} keeps working"))
            }
        }
        PluginState::Starting => plain(c.ok, "Starting…"),
        PluginState::Running => plain(c.ok, "Running"),
        PluginState::Ready => plain(c.ok, "Ready · starts when a tool or panel is used"),
        PluginState::Off => plain(c.dot_idle, "Turned off."),
    }
}

fn header(ui: &mut Ui, theme: &Theme, state: &State, out: &mut Vec<Do>) {
    let summary = if state.rows.is_empty() {
        "none installed".to_owned()
    } else {
        format!(
            "{} installed · {} on · {} need you",
            state.rows.len(),
            state.rows.iter().filter(|row| row.enabled).count(),
            state.rows.iter().filter(|row| needs_you(row)).count()
        )
    };
    ui.horizontal(|ui| {
        ui.vertical(|ui| kit::page_header(ui, theme, Page::Plugins.title(), &summary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if Btn::new("plugins.install.folder", "Install from folder…")
                .primary()
                .protected()
                .action(PLUGIN_INSTALL)
                .clicked(ui, theme)
            {
                out.push(Do::OpenInstall);
            }
            Btn::new("plugins.install.git", "Install from git URL…")
                .disabled(ARRIVES_LATER)
                .clicked(ui, theme);
        });
    });
}

struct CardView<'a> {
    open: bool,
    log_open: bool,
    removing: Option<bool>,
    revoking: bool,
    refusal: Option<&'a str>,
    log: PathBuf,
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    sync(state, port);
    let theme = *cx.theme;
    let c = theme.colors;
    let mut out = Vec::new();
    header(ui, &theme, state, &mut out);
    ui.add_space(theme.space.s22);
    ui.spacing_mut().item_spacing.y = theme.space.s12;
    if let Some(notice) = &state.notice {
        ui.label(rich(
            notice.as_str(),
            font_regular(theme.text.dense),
            c.error,
        ));
    }
    let gap = theme.space.s18;
    let side_w = theme.sizes.theme_list + theme.space.s22 * 2.0;
    let main_w = (ui.available_width() - side_w - gap).max(0.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(main_w);
            ui.spacing_mut().item_spacing.y = theme.space.s12;
            cards(ui, &theme, state, &mut out);
        });
        ui.allocate_ui_with_layout(vec2(side_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(side_w);
            ui.spacing_mut().item_spacing.y = theme.space.s12;
            side(ui, &theme, state, &mut out);
        });
    });
    dialogs(ui.ctx(), &theme, state, &mut out);
    for action in out {
        run(state, port, cx, action);
    }
}

fn cards(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    let c = theme.colors;
    if state.rows.is_empty() {
        if !state.loaded && state.notice.is_none() {
            ui.label(rich(
                "Reading the plugins…",
                font_regular(theme.text.meta),
                c.text_muted,
            ));
            return;
        }
        kit::card(
            ui,
            theme,
            Some(c.border_strong),
            theme.space.s22 as i8,
            |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(rich(
                        "No plugins yet",
                        font_semibold(theme.text.dense),
                        c.text,
                    ));
                    ui.label(rich(
                        "Install one from a folder or a git URL you trust. It arrives off; you allow it on a sheet that lists every permission and the class of every tool.",
                        font_regular(theme.text.small),
                        c.text_muted,
                    ));
                });
            },
        );
        return;
    }
    for row in &state.rows {
        let id = row.id.as_str();
        let view = CardView {
            open: state.open.contains(id),
            log_open: state.open_logs.contains(id),
            removing: state
                .removing
                .as_ref()
                .filter(|removing| removing.plugin == id)
                .map(|removing| removing.keep),
            revoking: state.revoking.as_deref() == Some(id),
            refusal: state.refusals.get(id).map(String::as_str),
            log: state.logs.join(format!("{id}.log")),
        };
        kit::virtual_row(ui, &mut state.heights, id, |ui| {
            card(ui, theme, row, &view, out);
        });
    }
}

fn section(ui: &mut Ui, theme: &Theme, top_rule: bool, add: impl FnOnce(&mut Ui)) {
    let top = ui.cursor().top();
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s14 as i8,
            theme.space.s10 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    if top_rule {
        ui.painter().hline(
            ui.min_rect().x_range(),
            top,
            Stroke::new(1.0, theme.colors.border),
        );
    }
}

fn card(ui: &mut Ui, theme: &Theme, row: &PluginRow, view: &CardView<'_>, out: &mut Vec<Do>) {
    let c = theme.colors;
    let status = status(theme, row);
    let ring = if needs_you(row) {
        c.text_muted
    } else {
        c.border_strong
    };
    kit::card(ui, theme, Some(ring), 0, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        section(ui, theme, false, |ui| top_row(ui, theme, row, out));
        section(ui, theme, true, |ui| {
            status_row(ui, theme, row, &status, view.open, out)
        });
        if let Some(message) = view.refusal {
            section(ui, theme, true, |ui| {
                ui.label(rich(message, font_regular(theme.text.small), c.error));
            });
        }
        if let Some(detail) = &status.detail {
            section(ui, theme, true, |ui| {
                ui.label(rich(detail.as_str(), mono(theme), c.text_muted));
            });
        }
        if view.open {
            section(ui, theme, true, |ui| columns(ui, theme, row, out));
            section(ui, theme, true, |ui| {
                permissions(ui, theme, row, view, out);
            });
            if view.log_open {
                section(ui, theme, true, |ui| {
                    ui.label(rich(view.log.display().to_string(), mono(theme), c.text_2));
                });
            }
            if let Some(keep) = view.removing {
                section(ui, theme, true, |ui| {
                    remove_confirm(ui, theme, row, keep, out)
                });
            }
        }
    });
}

fn top_row(ui: &mut Ui, theme: &Theme, row: &PluginRow, out: &mut Vec<Do>) {
    let c = theme.colors;
    let id = row.id.as_str();
    let line = (theme.text.dense * theme.text.line).max(ui.spacing().interact_size.y);
    let text_h = 2.0 * line;
    ui.horizontal(|ui| {
        ui.set_min_height(text_h.max(theme.sizes.icon_button));
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        plugin_consent::glyph(ui, theme, &row.display_name, theme.sizes.icon_button);
        let switch_w = Switch::size(theme).x;
        let width = (ui.available_width() - switch_w - theme.space.s10).max(0.0);
        ui.allocate_ui_with_layout(vec2(width, text_h), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s6;
                ui.add(
                    Label::new(rich(
                        row.display_name.as_str(),
                        font_semibold(theme.text.dense),
                        c.text,
                    ))
                    .truncate(),
                );
                ui.label(rich(row.version.as_str(), mono(theme), c.text_muted));
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s4;
                let muted = font_regular(theme.text.meta);
                let dot = rich("·", muted.clone(), c.text_muted);
                if let Some(publisher) = &row.publisher {
                    ui.label(rich(publisher.as_str(), muted.clone(), c.text_muted));
                    ui.label(dot.clone());
                }
                let (trust, ink) = match &row.trust {
                    Trust::Unsigned => ("Unsigned".to_owned(), c.warn),
                    Trust::Signed { name, .. } => (format!("Signed by {name}"), c.text_2),
                };
                ui.label(rich(trust, muted.clone(), ink));
                ui.label(dot);
                ui.add(Label::new(rich(adds(row), muted, c.text_muted)).truncate());
            });
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let can = !matches!(row.state, PluginState::Unavailable { .. }) && !never_allowed(row);
            if can
                && Switch::new(
                    &format!("plugins.switch:{id}"),
                    &format!("Turn {} on or off", row.display_name),
                    row.enabled,
                )
                .protected()
                .action(PLUGIN_ENABLE)
                .show(ui, theme)
                .clicked()
            {
                out.push(Do::Switch(id.to_owned(), !row.enabled));
            }
        });
    });
}

fn status_row(
    ui: &mut Ui,
    theme: &Theme,
    row: &PluginRow,
    status: &Status,
    open: bool,
    out: &mut Vec<Do>,
) {
    let c = theme.colors;
    let id = row.id.as_str();
    let expand_id = format!("plugins.expand:{id}");
    let expand_label = if open { "Hide" } else { "Tools" };
    let expand = Btn::new(&expand_id, expand_label).selected(open);
    let (act_id, act_label, act_action) = match &status.act {
        Act::None => (String::new(), String::new(), PLUGIN_GRANT),
        Act::Restart => (
            format!("plugins.restart:{id}"),
            "Restart".to_owned(),
            PLUGIN_RESTART,
        ),
        Act::Approve(to) => (
            format!("plugins.approve:{id}"),
            format!("Approve {to}"),
            PLUGIN_GRANT,
        ),
        Act::Allow => (
            format!("plugins.allow:{id}"),
            "Review and allow…".to_owned(),
            PLUGIN_ENABLE,
        ),
    };
    let act = (!matches!(status.act, Act::None)).then(|| {
        Btn::new(&act_id, &act_label)
            .primary()
            .protected()
            .action(act_action)
    });
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        let line = theme.text.dense * theme.text.line;
        let (dot, _) = ui.allocate_exact_size(vec2(theme.sizes.chip_dot, line), Sense::hover());
        ui.painter()
            .circle_filled(dot.center(), theme.sizes.chip_dot / 2.0, status.dot);
        let buttons = expand.natural_width(ui, theme)
            + act
                .as_ref()
                .map_or(0.0, |act| act.natural_width(ui, theme) + theme.space.s10);
        let width = (ui.available_width() - buttons - theme.space.s10 * 2.0).max(0.0);
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.label(rich(
                status.text.as_str(),
                font_regular(theme.text.dense),
                c.text,
            ));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if expand.clicked(ui, theme) {
                out.push(Do::Expand(id.to_owned()));
            }
            if let Some(act) = act
                && act.clicked(ui, theme)
            {
                out.push(match &status.act {
                    Act::Restart => Do::Restart(id.to_owned()),
                    Act::Approve(_) => Do::Approve(id.to_owned()),
                    Act::Allow | Act::None => Do::Allow(id.to_owned()),
                });
            }
        });
    });
}

fn shown_id(row: &PluginRow, entry: &EntryRow) -> (String, String) {
    if row.tools.iter().any(|other| other.key == entry.key) {
        let short = entry
            .id
            .strip_prefix(&format!("plugin.{}.", row.id))
            .unwrap_or(&entry.id)
            .to_owned();
        return (short, entry.id.clone());
    }
    if row.commands.iter().any(|other| other.key == entry.key) {
        return (
            format!("cmd {}", entry.id),
            format!("plugin.command {}", entry.id),
        );
    }
    match row
        .panels
        .iter()
        .find(|panel| panel.actions.iter().any(|other| other.key == entry.key))
    {
        Some(panel) => (
            format!("{}.{}", panel.id, entry.id),
            format!("plugin.invoke {}.{}", panel.id, entry.id),
        ),
        None => (entry.id.clone(), entry.id.clone()),
    }
}

fn state_word(grant: GrantState) -> &'static str {
    match grant {
        GrantState::Granted => "Granted",
        GrantState::Pending => "Pending",
        GrantState::Off => "Off",
    }
}

fn columns(ui: &mut Ui, theme: &Theme, row: &PluginRow, out: &mut Vec<Do>) {
    let c = theme.colors;
    ui.spacing_mut().item_spacing = vec2(theme.space.s10, theme.space.s4);
    kit::columns(ui, COLUMNS.len(), theme.space.s10, |ui, index| {
        if let Some((class, title, sub)) = COLUMNS.get(index) {
            let ink = class_ink(theme, *class);
            ui.label(rich(*title, font_semibold(theme.text.meta), ink));
            ui.label(rich(*sub, font_regular(theme.text.micro), c.text_muted));
            let mut none = true;
            for entry in plugin_consent::entries(row).filter(|entry| entry.class == *class) {
                none = false;
                let (shown, full) = shown_id(row, entry);
                let on = entry.grant == GrantState::Granted;
                let label = format!(
                    "{full} {}; click to {}",
                    state_word(entry.grant),
                    if on { "revoke" } else { "grant" }
                );
                let control = format!("plugins.entry:{}:{}", row.id, entry.key);
                if entry_chip(ui, theme, &control, &shown, &label, entry.grant, ink) {
                    out.push(Do::Entry(
                        row.id.as_str().to_owned(),
                        entry.key.clone(),
                        !on,
                    ));
                }
            }
            if none {
                ui.label(rich("none", font_regular(theme.text.meta), c.text_muted));
            }
        }
    });
}

fn entry_chip(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    shown: &str,
    label: &str,
    grant: GrantState,
    ink: Color32,
) -> bool {
    let c = theme.colors;
    let pad = theme.space.s6;
    let dot = theme.sizes.chip_dot_small;
    let on = grant == GrantState::Granted;
    let text_ink = if on { c.text } else { c.text_disabled };
    let dot_ink = match grant {
        GrantState::Granted => ink,
        GrantState::Pending => c.warn,
        GrantState::Off => c.border_strong,
    };
    let width = ui.available_width();
    let galley = kit::elided(ui, shown, mono(theme), text_ink, width - pad * 3.0 - dot);
    let height = galley.size().y + theme.space.s4 * 2.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let fill = kit::state_fill(theme, Some(kit::interaction(&response)), c.surface);
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    ui.painter().circle_filled(
        egui::pos2(rect.left() + pad + dot / 2.0, rect.center().y),
        dot / 2.0,
        dot_ink,
    );
    ui.painter().galley(
        egui::pos2(
            rect.left() + pad * 2.0 + dot,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        text_ink,
    );
    AgentControl::button(id, label)
        .selected(on)
        .protected()
        .action(PLUGIN_GRANT)
        .attach(ui, &response);
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(label)
        .clicked()
}

fn permissions(
    ui: &mut Ui,
    theme: &Theme,
    row: &PluginRow,
    view: &CardView<'_>,
    out: &mut Vec<Do>,
) {
    let c = theme.colors;
    let id = row.id.as_str();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s6, theme.space.s6);
        ui.label(rich(
            "Permissions",
            font_regular(theme.text.small),
            c.text_muted,
        ));
        if row.grants.is_empty() {
            ui.label(rich(
                "none requested",
                font_regular(theme.text.meta),
                c.text_muted,
            ));
        }
        for grant in &row.grants {
            let (state, ink) = if !grant.active {
                ("not used yet", c.text_disabled)
            } else {
                match grant.grant {
                    GrantState::Granted => ("Granted", c.text_2),
                    GrantState::Pending => ("Pending", c.warn),
                    GrantState::Off => ("Off", c.text_disabled),
                }
            };
            Chip::new(&format!("{} · {state}", grant.key))
                .mono(true)
                .ink(ink)
                .small()
                .show(ui, theme);
        }
    });
    ui.add_space(theme.space.s6);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let remove_id = format!("plugins.remove:{id}");
        let remove = Btn::new(&remove_id, "Remove…")
            .danger()
            .protected()
            .action(PLUGIN_REMOVE)
            .selected(view.removing.is_some());
        if remove.clicked(ui, theme) {
            out.push(Do::AskRemove(id.to_owned()));
        }
        let log_id = format!("plugins.log:{id}");
        if Btn::new(&log_id, "Log")
            .selected(view.log_open)
            .clicked(ui, theme)
        {
            out.push(Do::Log(id.to_owned()));
        }
        let nothing = granted_keys(row).is_empty().then_some("nothing is granted");
        if view.revoking && nothing.is_none() {
            let confirm_id = format!("plugins.revoke_confirm:{id}");
            if Btn::new(&confirm_id, "Revoke all")
                .danger()
                .protected()
                .action(PLUGIN_GRANT)
                .clicked(ui, theme)
            {
                out.push(Do::RevokeAll(id.to_owned()));
            }
            let cancel_id = format!("plugins.revoke_cancel:{id}");
            if Btn::new(&cancel_id, "Cancel").clicked(ui, theme) {
                out.push(Do::RevokeCancel);
            }
        } else {
            let revoke_id = format!("plugins.revoke_all:{id}");
            let revoke = Btn::new(&revoke_id, "Revoke all")
                .protected()
                .action(PLUGIN_GRANT)
                .off(nothing);
            if revoke.clicked(ui, theme) {
                out.push(Do::AskRevoke(id.to_owned()));
            }
        }
    });
}

fn remove_confirm(ui: &mut Ui, theme: &Theme, row: &PluginRow, keep: bool, out: &mut Vec<Do>) {
    let c = theme.colors;
    let id = row.id.as_str();
    if kit::form_escape(ui) {
        out.push(Do::RemoveCancel);
    }
    ui.label(rich(
        format!(
            "Remove {}? Agents stop getting its tools, panels and commands from their next turn.",
            row.display_name
        ),
        font_regular(theme.text.small),
        c.text,
    ));
    ui.add_space(theme.space.s6);
    ui.horizontal(|ui| {
        let label = format!("Keep its data ({})", kit::bytes_text(row.data_bytes));
        let keep_id = format!("plugins.remove.keep_data:{id}");
        if Check::new(&keep_id, &label, keep)
            .protected()
            .action(PLUGIN_REMOVE)
            .show(ui, theme)
        {
            out.push(Do::RemoveKeep(!keep));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let confirm_id = format!("plugins.remove.confirm:{id}");
            if Btn::new(&confirm_id, "Remove")
                .danger()
                .protected()
                .action(PLUGIN_REMOVE)
                .clicked(ui, theme)
            {
                out.push(Do::RemoveConfirm);
            }
            let cancel_id = format!("plugins.remove.cancel:{id}");
            if Btn::new(&cancel_id, "Cancel").clicked(ui, theme) {
                out.push(Do::RemoveCancel);
            }
        });
    });
}

fn side(ui: &mut Ui, theme: &Theme, state: &State, out: &mut Vec<Do>) {
    agents_card(ui, theme, state);
    settings_card(ui, theme, state, out);
}

fn agents_card(ui: &mut Ui, theme: &Theme, state: &State) {
    let c = theme.colors;
    let first = state
        .rows
        .iter()
        .find_map(|row| row.tools.first().map(|tool| (row, tool)));
    let (plugin, tool, title, class) = match first {
        Some((row, tool)) => (
            row.id.as_str().to_owned(),
            tool.id.rsplit('.').next().unwrap_or(&tool.id).to_owned(),
            tool.title.to_lowercase(),
            tool.class,
        ),
        None => (
            "release-notes".to_owned(),
            "publish".to_owned(),
            "release notes".to_owned(),
            Class::External,
        ),
    };
    let find = format!("forge_find(\"{title}\")");
    let line = format!(
        "plugin.{plugin}.{tool} [{}]",
        class_name(class).to_lowercase()
    );
    let refused = format!("not_allowed: plugin {plugin}: tool {tool} was turned off by the user");
    kit::card_frame(theme, Some(c.border_strong))
        .fill(c.panel)
        .inner_margin(Margin::same(theme.space.s10 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s10;
            kit::heading(ui, theme, "What agents may do here");
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s2;
                ui.label(rich(
                    "Find and read",
                    font_semibold(theme.text.meta),
                    c.ok,
                ));
                kit::mono(ui, theme, "forge_read(\"plugins\")", c.text_2);
                kit::mono(ui, theme, &find, c.text_2);
                kit::mono(ui, theme, &line, c.text_muted);
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s2;
                ui.label(rich(
                    "Call granted tools",
                    font_semibold(theme.text.meta),
                    c.warn,
                ));
                kit::note(
                    ui,
                    theme,
                    "Read and write tools run in reach. External and destructive tools wait for your Allow each call, unless a standing rule in Permissions covers them.",
                );
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s2;
                ui.label(rich(
                    "Ask you first, with a card",
                    font_semibold(theme.text.meta),
                    c.warn,
                ));
                kit::note(ui, theme, &crate::reach::PLUGINS.asks_line());
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s2;
                ui.label(rich("Never", font_semibold(theme.text.meta), c.error));
                kit::note(ui, theme, &crate::reach::PLUGINS.never_line());
            });
            Frame::new()
                .fill(c.bg)
                .stroke(Stroke::new(1.0, c.border))
                .corner_radius(CornerRadius::same(theme.radii.r7))
                .inner_margin(Margin::same(theme.space.s8 as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = theme.space.s2;
                    ui.label(rich(refused, FontId::monospace(theme.text.micro), c.text_2));
                    ui.label(rich(
                        "next: ask the user (Settings › Plugins)",
                        FontId::monospace(theme.text.micro),
                        c.text_2,
                    ));
                });
            rule(ui, theme);
            ui.label(rich("Last change", font_regular(theme.text.micro), c.text_muted));
            let last = match &state.last {
                Some(last) => format!("{} · {}", last.text, super::mcp::age(last.at_ms)),
                None => "Nothing yet".to_owned(),
            };
            ui.label(rich(last, font_regular(theme.text.dense), c.text));
        });
}

fn settings_card(ui: &mut Ui, theme: &Theme, state: &State, out: &mut Vec<Do>) {
    let c = theme.colors;
    kit::card(
        ui,
        theme,
        Some(c.border_strong),
        theme.space.s10 as i8,
        |ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s10;
            ui.horizontal(|ui| {
                ui.label(rich(
                    "Plugins may use the network",
                    font_regular(theme.text.dense),
                    c.text,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Switch::new("plugins.network", "Plugins may use the network", false)
                        .off(Some(NET_OFF_WHY))
                        .show(ui, theme);
                });
            });
            kit::note(
                ui,
                theme,
                "Forge gives no plugin a site: permissions for sites are shown on the card and never granted, and there is no fetch for plugins. A plugin is a program on your PC; Forge does not block its own connections, so install only plugins you trust.",
            );
            ui.horizontal(|ui| {
                ui.label(rich(
                    "Trusted publishers",
                    font_regular(theme.text.dense),
                    c.text,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = format!("{} · Manage", state.signers.len());
                    if Btn::new("plugins.publishers.manage", &label).clicked(ui, theme) {
                        out.push(Do::PublishersOpen);
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(rich("Folder", font_regular(theme.text.dense), c.text));
                let move_btn = Btn::new("plugins.folder.move", "Move…")
                    .protected()
                    .action(PLUGIN_INSTALL)
                    .off((!state.rows.is_empty()).then_some(FOLDER_LOCKED));
                let width = move_btn.natural_width(ui, theme);
                let text = state
                    .dir
                    .as_ref()
                    .map_or("not chosen yet".to_owned(), |dir| dir.display().to_string());
                let room = (ui.available_width() - width - theme.space.s10).max(0.0);
                let galley = kit::elided(ui, &text, mono(theme), c.text_muted, room);
                ui.label(galley);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if move_btn.clicked(ui, theme) {
                        out.push(Do::FolderOpen);
                    }
                });
            });
        },
    );
}

fn dialogs(ctx: &egui::Context, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    if let Some(sheet) = &state.sheet
        && let Some(row) = state.rows.iter().find(|row| row.id == sheet.plugin)
    {
        let view = Sheet {
            row,
            kind: sheet.kind,
            keys: &sheet.keys,
            busy: sheet.busy,
        };
        match plugin_consent::show(ctx, theme, &view) {
            Choice::Confirm => out.push(Do::SheetConfirm),
            Choice::Cancel => out.push(Do::SheetCancel),
            Choice::Open => {}
        }
        return;
    }
    if let Some(install) = state.install.as_mut() {
        install_dialog(ctx, theme, install, out);
        return;
    }
    if let Some(folder) = state.folder.as_mut() {
        folder_dialog(ctx, theme, folder, out);
        return;
    }
    if state.publishers.is_some() {
        publishers_dialog(ctx, theme, state, out);
    }
}

fn dialog_title(ui: &mut Ui, theme: &Theme, title: &str, text: &str) {
    ui.label(rich(
        title,
        font_semibold(theme.text.base),
        theme.colors.text,
    ));
    ui.add_space(theme.space.s4);
    ui.label(rich(
        text,
        font_regular(theme.text.dense),
        theme.colors.text_muted,
    ));
    ui.add_space(theme.space.s10);
}

fn dialog_error(ui: &mut Ui, theme: &Theme, error: Option<&String>) {
    if let Some(error) = error {
        ui.add_space(theme.space.s8);
        ui.label(rich(
            error.as_str(),
            font_regular(theme.text.dense),
            theme.colors.error,
        ));
    }
}

fn install_dialog(ctx: &egui::Context, theme: &Theme, install: &mut Install, out: &mut Vec<Do>) {
    plugin_consent::modal(
        ctx,
        theme,
        "plugins_install_dialog",
        plugin_consent::dialog_width(theme),
        |ui| {
            dialog_title(
                ui,
                theme,
                "Install a plugin",
                "Choose the folder that holds forge-plugin.toml. The plugin arrives off; you review what it asks for before it runs.",
            );
            let field = TextBox::new("plugins.install.path", "Plugin folder")
                .hint("D:\\plugins-src\\hello-notes")
                .mono(true)
                .off(install.busy.then_some("installing"))
                .protected()
                .show(ui, theme, &mut install.path);
            if install.busy {
                ui.add_space(theme.space.s8);
                ui.label(rich(
                    "Reading the folder…",
                    font_regular(theme.text.meta),
                    theme.colors.text_muted,
                ));
            }
            dialog_error(ui, theme, install.error.as_ref());
            ui.add_space(theme.space.s14);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let reason = if install.busy {
                    Some("installing")
                } else if install.path.trim().is_empty() {
                    Some(NO_PATH)
                } else {
                    None
                };
                if kit::entered(&field) && reason.is_none() {
                    out.push(Do::InstallSubmit);
                }
                if Btn::new("plugins.install.confirm", "Install")
                    .primary()
                    .protected()
                    .action(PLUGIN_INSTALL)
                    .off(reason)
                    .clicked(ui, theme)
                {
                    out.push(Do::InstallSubmit);
                }
                if Btn::new("plugins.install.cancel", "Cancel")
                    .off(install.busy.then_some("installing"))
                    .clicked(ui, theme)
                    || (!install.busy && ui.input(|input| input.key_pressed(egui::Key::Escape)))
                {
                    out.push(Do::InstallCancel);
                }
            });
        },
    );
}

fn folder_dialog(ctx: &egui::Context, theme: &Theme, folder: &mut Folder, out: &mut Vec<Do>) {
    plugin_consent::modal(
        ctx,
        theme,
        "plugins_folder_dialog",
        plugin_consent::dialog_width(theme),
        |ui| {
            dialog_title(
                ui,
                theme,
                "Choose where plugins go",
                "Forge keeps each plugin's files and data in one folder. Pick a drive with room: plugin data can grow, and Forge keeps it off C: unless you choose that.",
            );
            let field = TextBox::new("plugins.folder.path", "Plugins folder")
                .hint("D:\\ForgeData\\plugins")
                .mono(true)
                .off(folder.busy.then_some("saving"))
                .protected()
                .show(ui, theme, &mut folder.path);
            dialog_error(ui, theme, folder.error.as_ref());
            ui.add_space(theme.space.s14);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let reason = if folder.busy {
                    Some("saving")
                } else if folder.path.trim().is_empty() {
                    Some(NO_PATH)
                } else {
                    None
                };
                if kit::entered(&field) && reason.is_none() {
                    out.push(Do::FolderSubmit);
                }
                if Btn::new("plugins.folder.confirm", "Use this folder")
                    .primary()
                    .protected()
                    .action(SETTINGS_SET)
                    .off(reason)
                    .clicked(ui, theme)
                {
                    out.push(Do::FolderSubmit);
                }
                if Btn::new("plugins.folder.cancel", "Cancel")
                    .off(folder.busy.then_some("saving"))
                    .clicked(ui, theme)
                    || (!folder.busy && ui.input(|input| input.key_pressed(egui::Key::Escape)))
                {
                    out.push(Do::FolderCancel);
                }
            });
        },
    );
}

fn publishers_dialog(ctx: &egui::Context, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    let c = theme.colors;
    let State {
        publishers,
        signers,
        ..
    } = state;
    let Some(publishers) = publishers.as_mut() else {
        return;
    };
    plugin_consent::modal(
        ctx,
        theme,
        "plugins_publishers_dialog",
        plugin_consent::dialog_width(theme),
        |ui| {
            dialog_title(
                ui,
                theme,
                "Trusted publishers",
                "A plugin signed by a publisher listed here can be installed. A plugin signed by anyone else is refused until you add them. Unsigned plugins install too, marked Unsigned.",
            );
            if signers.is_empty() {
                kit::note(ui, theme, "No publishers trusted yet.");
            }
            for signer in signers.iter() {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(rich(
                            signer.name.as_str(),
                            font_medium(theme.text.dense),
                            c.text,
                        ));
                        ui.label(rich(signer.key.as_str(), mono(theme), c.text_muted));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if publishers.removing.as_deref() == Some(signer.key.as_str()) {
                            let id = format!("plugins.publishers.remove_confirm:{}", signer.key);
                            if Btn::new(&id, "Remove")
                                .small()
                                .danger()
                                .protected()
                                .action(PLUGIN_SIGNER_SET)
                                .clicked(ui, theme)
                            {
                                out.push(Do::SignerRemove(signer.key.clone()));
                            }
                            let id = format!("plugins.publishers.remove_cancel:{}", signer.key);
                            if Btn::new(&id, "Cancel").small().clicked(ui, theme) {
                                out.push(Do::SignerCancel);
                            }
                        } else {
                            let id = format!("plugins.publishers.remove:{}", signer.key);
                            if Btn::new(&id, "Remove")
                                .small()
                                .danger()
                                .protected()
                                .action(PLUGIN_SIGNER_SET)
                                .clicked(ui, theme)
                            {
                                out.push(Do::SignerAsk(signer.key.clone()));
                            }
                        }
                    });
                });
                ui.add_space(theme.space.s6);
            }
            ui.add_space(theme.space.s8);
            kit::heading(ui, theme, "Trust a publisher");
            ui.add_space(theme.space.s4);
            let name_field = TextBox::new("plugins.publishers.name", "Publisher name")
                .hint("Name")
                .protected()
                .show(ui, theme, &mut publishers.name);
            ui.add_space(theme.space.s4);
            let key_field = TextBox::new("plugins.publishers.key", "Publisher key")
                .hint("ed25519:…")
                .mono(true)
                .protected()
                .show(ui, theme, &mut publishers.key);
            if kit::entered(&name_field) || kit::entered(&key_field) {
                out.push(Do::SignerAdd);
            }
            dialog_error(ui, theme, publishers.error.as_ref());
            ui.add_space(theme.space.s14);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Btn::new("plugins.publishers.add", "Trust this publisher")
                    .primary()
                    .protected()
                    .action(PLUGIN_SIGNER_SET)
                    .clicked(ui, theme)
                {
                    out.push(Do::SignerAdd);
                }
                if Btn::new("plugins.publishers.close", "Close").clicked(ui, theme)
                    || ui.input(|input| input.key_pressed(egui::Key::Escape))
                {
                    out.push(Do::PublishersClose);
                }
            });
        },
    );
}
