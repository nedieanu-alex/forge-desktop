use std::collections::HashMap;

use egui::{Align, Align2, Layout, RichText, Sense, Ui, pos2, vec2};
use forge_core::Event;
use forge_core::acp::{AcpAgentInfo, AgentState, UserAgent};
use forge_core::engine::EngineKind;
use forge_core::ipc::EngineInfo;
use forge_core::ipc_m8::{Consumer, SecretKind, SecretText, VaultCall, VaultName, VaultReply};
use forge_core::surface::vault::VAULT_CHANGED;
use forge_core::views_m8::VaultRow;

use super::kit::{self, TextBox};
use super::vault::{clear_text_state, day_month, refusal_text};
use super::{Cx, Page};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::theme::{Theme, font_regular};

pub const KEYS_NOTE: &str = "Only for engines that call a provider directly. Stored in the Vault; shown masked, never given to an agent.";
pub const KEYS_LATER: &str = "Keys are used when API-key engines arrive.";

const PROVIDERS: [(&str, &str, &str); 2] = [
    ("anthropic", "Anthropic", "anthropic-api-key"),
    ("openai", "OpenAI", "openai-api-key"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyOp {
    List,
    Save(String),
    Remove(String),
}

struct KeyForm {
    name: String,
    replace: bool,
    value: String,
    error: Option<String>,
    saving: bool,
    value_id: Option<egui::Id>,
}

impl std::fmt::Debug for KeyForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyForm")
            .field("name", &self.name)
            .field("replace", &self.replace)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct AddForm {
    name: String,
    command: String,
    args: String,
    error: Option<String>,
}

#[derive(Debug, Default)]
pub struct State {
    engines: Vec<EngineInfo>,
    model_updates: bool,
    loaded: bool,
    checking: Option<PortCommandId>,
    checked_ms: Option<i64>,
    add: Option<AddForm>,
    add_cmd: Option<PortCommandId>,
    lists_cmd: Option<(PortCommandId, bool)>,
    keys: Vec<VaultRow>,
    keys_loaded: bool,
    keys_stale: bool,
    keys_listing: bool,
    key_form: Option<KeyForm>,
    confirm: Option<String>,
    vault_cmds: HashMap<PortCommandId, KeyOp>,
    error: Option<String>,
    keys_error: Option<String>,
}

fn engine_name(info: &EngineInfo) -> String {
    if let Some(acp) = &info.acp {
        return acp.name.clone();
    }
    match info.kind {
        EngineKind::Claude => "Claude Code",
        EngineKind::Codex => "Codex",
        EngineKind::CursorAgent => "Cursor",
        EngineKind::Opencode => "OpenCode",
        EngineKind::AnthropicApi => "Anthropic API",
        EngineKind::OpenAiApi => "OpenAI API",
        EngineKind::Ollama => "Ollama",
        EngineKind::Acp => "Agent",
    }
    .to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Ok,
    Warn,
    Error,
    Muted,
}

fn status_of(state: Option<&AgentState>, installed: bool) -> (&'static str, Tone) {
    match state {
        Some(AgentState::Ready) => ("signed in", Tone::Ok),
        Some(AgentState::NotSignedIn { .. }) => ("signed out", Tone::Warn),
        Some(AgentState::NotInstalled { .. }) => ("not found", Tone::Muted),
        Some(AgentState::Failed { .. }) => ("failed", Tone::Error),
        Some(AgentState::Unread) => ("found", Tone::Ok),
        None if installed => ("found", Tone::Ok),
        None => ("not found", Tone::Muted),
    }
}

fn engine_status(theme: &Theme, info: &EngineInfo) -> (&'static str, egui::Color32) {
    let colors = theme.colors;
    let state = info.acp.as_ref().map(|acp: &AcpAgentInfo| &acp.state);
    let (label, tone) = status_of(state, info.installed);
    let color = match tone {
        Tone::Ok => colors.ok,
        Tone::Warn => colors.warn,
        Tone::Error => colors.error,
        Tone::Muted => colors.text_muted,
    };
    (label, color)
}

fn found_first<T>(rows: &mut [T], installed: impl Fn(&T) -> bool) {
    rows.sort_by_key(|row| !installed(row));
}

fn engine_hint(info: &EngineInfo) -> Option<String> {
    match info.acp.as_ref().map(|acp| &acp.state) {
        Some(AgentState::NotSignedIn { .. }) => Some("Sign in from a terminal".to_owned()),
        Some(AgentState::Failed { message }) => Some(message.clone()),
        Some(AgentState::NotInstalled { .. }) => Some("Not installed".to_owned()),
        None if !info.installed => Some("Not installed".to_owned()),
        _ => None,
    }
}

const NAME_LEFT: f32 = 18.0;
const STATUS_DOT: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Columns {
    version: f32,
    status: f32,
    detail: f32,
}

fn columns(name_w: f32, version_w: f32, status_w: f32, gap: f32) -> Columns {
    let version = (NAME_LEFT + name_w + gap).max(190.0);
    let status = (version + version_w + gap).max(290.0);
    let detail = (status + STATUS_DOT + status_w + gap).max(410.0);
    Columns {
        version,
        status,
        detail,
    }
}

fn checked_text(state: &State, now: i64) -> String {
    if state.checking.is_some() {
        return "Checking PATH and known folders…".to_owned();
    }
    match state.checked_ms {
        None => "Not checked yet".to_owned(),
        Some(at) => {
            let minutes = (now - at).max(0) / 60_000;
            match minutes {
                0 => "Last checked just now".to_owned(),
                1..=59 => format!("Last checked {minutes} min ago"),
                _ => format!("Last checked {} h ago", minutes / 60),
            }
        }
    }
}

fn start_keys(state: &mut State, port: &mut dyn AgentPort) {
    state.keys_listing = true;
    state.keys_stale = false;
    let id = port.vault(VaultCall::List);
    state.vault_cmds.insert(id, KeyOp::List);
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let colors = theme.colors;
    if !state.loaded && state.checking.is_none() {
        state.checking = Some(port.engines());
    }
    if (!state.keys_loaded || state.keys_stale) && !state.keys_listing {
        start_keys(state, port);
    }
    kit::page_header(
        ui,
        &theme,
        Page::Engines.title(),
        "The coding agent CLIs on this PC. Forge starts them with your own sign-in; it never sees or stores it.",
    );
    ui.add_space(theme.space.s22);
    if let Some(error) = &state.error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(colors.error),
        );
        ui.add_space(theme.space.s8);
    }
    show_found(ui, state, port, &theme);
    ui.add_space(theme.space.s22);
    show_defaults(ui, state, &theme);
    ui.add_space(theme.space.s22);
    show_lists(ui, state, port, &theme);
    ui.add_space(theme.space.s22);
    show_keys(ui, state, port, &theme);
}

fn show_found(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, theme: &Theme) {
    let colors = theme.colors;
    let mut detect = false;
    let mut open_add = false;
    ui.horizontal(|ui| {
        kit::heading(ui, theme, "Found on this PC");
        ui.add_space(theme.space.s10);
        kit::muted_sized(
            ui,
            theme,
            &checked_text(state, forge_core::now_ms()),
            theme.text.meta,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if kit::Btn::new("engines.add_agent", "Add agent by command…")
                .protected()
                .clicked(ui, theme)
            {
                open_add = true;
            }
            let mut button = kit::Btn::new("engines.detect", "Detect again");
            if state.checking.is_some() {
                button = button.disabled("checking now");
            }
            if button.clicked(ui, theme) {
                detect = true;
            }
        });
    });
    ui.add_space(theme.space.s8);
    if detect {
        state.checking = Some(port.engines());
    }
    if open_add && state.add.is_none() {
        state.add = Some(AddForm::default());
    }
    show_add_form(ui, state, port, theme);
    kit::card(ui, theme, None, 11, |ui| {
        if state.engines.is_empty() {
            kit::muted_sized(
                ui,
                theme,
                if state.loaded {
                    "No engines found. Install one, then press Detect again."
                } else {
                    "Looking for engines…"
                },
                theme.text.dense,
            );
        }
        let row_h = theme.text.dense * theme.text.line + theme.space.s10 * 2.0;
        let clip = ui.clip_rect();
        let version_font = egui::FontId::monospace(theme.text.meta);
        let widest = |text: &dyn Fn(&EngineInfo) -> f32| {
            state.engines.iter().map(text).fold(0.0_f32, f32::max)
        };
        let name_w = widest(&|info| {
            kit::text_width(ui, &engine_name(info), font_regular(theme.text.dense))
                + theme.space.s8
                + kit::text_width(
                    ui,
                    if info.acp.is_some() { "ACP" } else { "native" },
                    font_regular(theme.text.micro),
                )
        });
        let version_w = widest(&|info| {
            kit::text_width(
                ui,
                info.version.as_deref().unwrap_or("—"),
                version_font.clone(),
            )
        });
        let status_w = widest(&|info| {
            kit::text_width(
                ui,
                engine_status(theme, info).0,
                font_regular(theme.text.small),
            )
        });
        let cols = columns(name_w, version_w, status_w, theme.space.s22);
        for info in &state.engines {
            let top = ui.cursor().top();
            if top + row_h < clip.top() || top > clip.bottom() {
                ui.add_space(row_h);
                continue;
            }
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
            let (status, tone) = engine_status(theme, info);
            let mid = rect.center().y;
            ui.painter()
                .circle_filled(pos2(rect.left() + 4.0, mid), 4.0, tone);
            let name_end = ui
                .painter()
                .text(
                    pos2(rect.left() + NAME_LEFT, mid),
                    Align2::LEFT_CENTER,
                    engine_name(info),
                    font_regular(theme.text.dense),
                    colors.text,
                )
                .right();
            ui.painter().text(
                pos2(name_end + theme.space.s8, mid),
                Align2::LEFT_CENTER,
                if info.acp.is_some() { "ACP" } else { "native" },
                font_regular(theme.text.micro),
                colors.text_muted,
            );
            ui.painter().text(
                pos2(rect.left() + cols.version, mid),
                Align2::LEFT_CENTER,
                info.version.clone().unwrap_or_else(|| "—".to_owned()),
                version_font.clone(),
                colors.text_2,
            );
            ui.painter()
                .circle_filled(pos2(rect.left() + cols.status, mid), 3.0, tone);
            ui.painter().text(
                pos2(rect.left() + cols.status + STATUS_DOT, mid),
                Align2::LEFT_CENTER,
                status,
                font_regular(theme.text.small),
                tone,
            );
            let detail = engine_hint(info).unwrap_or_else(|| info.command.clone());
            ui.painter().with_clip_rect(rect).text(
                pos2(rect.left() + cols.detail, mid),
                Align2::LEFT_CENTER,
                detail,
                egui::FontId::monospace(theme.text.micro),
                colors.text_muted,
            );
            ui.painter().hline(
                rect.x_range(),
                rect.bottom(),
                egui::Stroke::new(1.0, colors.border),
            );
        }
        ui.add_space(theme.space.s8);
        kit::muted_sized(
            ui,
            theme,
            "More agents (ACP registry) are in the composer's agent picker. Forge never runs an agent through npx or uvx.",
            theme.text.meta,
        );
    });
}

fn show_add_form(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, theme: &Theme) {
    let pending = state.add_cmd.is_some();
    let Some(form) = state.add.as_mut() else {
        return;
    };
    let mut submit = false;
    let mut cancel = kit::form_escape(ui);
    kit::card(ui, theme, None, 11, |ui| {
        for (label, id, field, mono) in [
            ("Name", "engines.add.name", &mut form.name, false),
            ("Command", "engines.add.command", &mut form.command, true),
            ("Arguments", "engines.add.args", &mut form.args, true),
        ] {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [90.0, theme.sizes.button],
                    egui::Label::new(
                        RichText::new(label)
                            .font(font_regular(theme.text.dense))
                            .color(theme.colors.text_muted),
                    ),
                );
                let response = TextBox::new(id, label)
                    .width(320.0)
                    .mono(mono)
                    .protected()
                    .show(ui, theme, field);
                submit |= kit::entered(&response);
            });
        }
        if let Some(error) = &form.error {
            ui.label(
                RichText::new(error)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.error),
            );
        }
        ui.horizontal(|ui| {
            kit::muted_sized(
                ui,
                theme,
                "Forge runs this command as an ACP agent with your own sign-in.",
                theme.text.meta,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if kit::Btn::new("engines.add.save", "Add agent")
                    .primary()
                    .protected()
                    .action("engine.agent.add")
                    .off(pending.then_some("waiting for the daemon's answer"))
                    .clicked(ui, theme)
                {
                    submit = true;
                }
                if kit::Btn::new("engines.add.cancel", "Cancel").clicked(ui, theme) {
                    cancel = true;
                }
            });
        });
    });
    ui.add_space(theme.space.s8);
    if cancel {
        state.add = None;
    } else if submit && !pending {
        let name = form.name.trim().to_owned();
        let command = form.command.trim().to_owned();
        if name.is_empty() || command.is_empty() {
            form.error = Some("Give the agent a name and the command that starts it.".to_owned());
            return;
        }
        let args = form.args.split_whitespace().map(str::to_owned).collect();
        form.error = None;
        state.add_cmd = Some(port.add_agent(UserAgent {
            name,
            command,
            args,
        }));
    }
}

fn show_defaults(ui: &mut Ui, state: &State, theme: &Theme) {
    kit::heading(ui, theme, "Defaults for new sessions");
    ui.add_space(theme.space.s10);
    let first = state.engines.iter().find(|info| info.installed);
    let engine = first.map_or_else(|| "—".to_owned(), engine_name);
    let model = first
        .and_then(|info| info.models.first().map(|m| m.id.as_str().to_owned()))
        .unwrap_or_else(|| "—".to_owned());
    for (title, description, value) in [
        ("Engine", "", engine),
        ("Model", "", model),
        ("Effort", "", "—".to_owned()),
        (
            "Small jobs",
            "Session titles, commit messages and Ask mode.",
            "—".to_owned(),
        ),
    ] {
        kit::read_row(ui, theme, title, description, &value);
    }
    ui.add_space(theme.space.s4);
    kit::muted_sized(
        ui,
        theme,
        "Shown for reference. Pick the engine and model per session in the composer.",
        theme.text.meta,
    );
}

fn show_lists(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, theme: &Theme) {
    kit::heading(ui, theme, "Model lists");
    ui.add_space(theme.space.s10);
    let text = if state.model_updates {
        "Reads models.dev and the ACP registry at most once a day."
    } else {
        "Off: Forge uses the lists built into the app and makes no call."
    };
    let mut flip = false;
    let waiting = state
        .lists_cmd
        .is_some()
        .then_some("waiting for the daemon's answer");
    kit::row(
        ui,
        theme,
        40.0,
        |ui| kit::title_desc(ui, theme, "Update model lists", text),
        |ui| {
            flip = kit::switch(
                ui,
                theme,
                "engines.model_lists",
                "Update model lists",
                state.model_updates,
                waiting,
            )
            .clicked();
        },
    );
    if flip {
        let previous = state.model_updates;
        state.model_updates = !previous;
        let id = port.set_model_updates(state.model_updates);
        state.lists_cmd = Some((id, previous));
        state.checking = Some(id);
    }
}

fn show_keys(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, theme: &Theme) {
    let colors = theme.colors;
    kit::heading(ui, theme, "API keys (optional)");
    kit::muted_sized(ui, theme, KEYS_NOTE, theme.text.meta);
    kit::muted_sized(ui, theme, KEYS_LATER, theme.text.meta);
    if let Some(error) = &state.keys_error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(colors.error),
        );
    }
    ui.add_space(theme.space.s4);
    let mut names: Vec<(String, String)> = PROVIDERS
        .iter()
        .map(|(_, label, name)| ((*label).to_owned(), (*name).to_owned()))
        .collect();
    for row in &state.keys {
        if row.kind == SecretKind::EngineKey
            && !names.iter().any(|(_, name)| name == row.name.as_str())
        {
            names.push((row.name.as_str().to_owned(), row.name.as_str().to_owned()));
        }
    }
    let mut add: Option<(String, bool)> = None;
    let mut ask: Option<String> = None;
    let mut confirmed: Option<String> = None;
    let mut cancel_confirm = false;
    for (label, name) in &names {
        let existing = state
            .keys
            .iter()
            .find(|row| row.name.as_str() == name.as_str());
        let width = if existing.is_some() {
            kit::Btn::new("", "Replace").natural_width(ui, theme)
                + kit::Btn::new("", "Remove").natural_width(ui, theme)
                + theme.space.s6
        } else {
            kit::Btn::new("", "Add key").natural_width(ui, theme)
        };
        kit::row(
            ui,
            theme,
            width,
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(label)
                            .font(font_regular(theme.text.dense))
                            .color(colors.text),
                    );
                    match existing {
                        Some(row) => {
                            ui.label(
                                RichText::new("••••••••••••")
                                    .font(egui::FontId::monospace(theme.text.small))
                                    .color(colors.text_2),
                            );
                            kit::muted_sized(
                                ui,
                                theme,
                                &format!("in the Vault · added {}", day_month(row.set_ms)),
                                theme.text.meta,
                            );
                        }
                        None => kit::muted_sized(ui, theme, "Not set", theme.text.small),
                    }
                });
            },
            |ui| match existing {
                Some(_) => {
                    if kit::Btn::new(&format!("engines.key.remove:{name}"), "Remove")
                        .danger()
                        .protected()
                        .clicked(ui, theme)
                    {
                        ask = Some(name.clone());
                    }
                    ui.add_space(theme.space.s6);
                    if kit::Btn::new(&format!("engines.key.replace:{name}"), "Replace")
                        .protected()
                        .clicked(ui, theme)
                    {
                        add = Some((name.clone(), true));
                    }
                }
                None => {
                    if kit::Btn::new(&format!("engines.key.add:{name}"), "Add key")
                        .protected()
                        .clicked(ui, theme)
                    {
                        add = Some((name.clone(), false));
                    }
                }
            },
        );
        if state.confirm.as_deref() == Some(name.as_str()) {
            cancel_confirm |= kit::form_escape(ui);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Remove {name}? Nothing uses it yet."))
                        .font(font_regular(theme.text.small))
                        .color(colors.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if kit::Btn::new(&format!("engines.key.remove_confirm:{name}"), "Remove")
                        .danger()
                        .protected()
                        .clicked(ui, theme)
                    {
                        confirmed = Some(name.clone());
                    }
                    if kit::Btn::new(&format!("engines.key.remove_cancel:{name}"), "Cancel")
                        .clicked(ui, theme)
                    {
                        cancel_confirm = true;
                    }
                });
            });
        }
        if state
            .key_form
            .as_ref()
            .is_some_and(|form| &form.name == name)
        {
            show_key_form(ui, state, port, theme);
        }
    }
    if let Some((name, replace)) = add {
        state.key_form = Some(KeyForm {
            name,
            replace,
            value: String::new(),
            error: None,
            saving: false,
            value_id: None,
        });
    }
    if let Some(name) = ask {
        state.confirm = Some(name);
    }
    if cancel_confirm {
        state.confirm = None;
    }
    if let Some(name) = confirmed {
        state.confirm = None;
        if let Ok(vault_name) = VaultName::try_from(name.clone()) {
            let id = port.vault(VaultCall::Remove { name: vault_name });
            state.vault_cmds.insert(id, KeyOp::Remove(name));
        }
    }
    let ollama = state
        .engines
        .iter()
        .find(|info| info.kind == EngineKind::Ollama && info.installed);
    let left = match ollama {
        Some(info) => format!(
            "Ollama · {} models",
            info.models.len().max(info.model_choices.len())
        ),
        None => "Not found".to_owned(),
    };
    kit::row(
        ui,
        theme,
        0.0,
        |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Local models")
                        .font(font_regular(theme.text.dense))
                        .color(colors.text),
                );
                kit::muted_sized(ui, theme, &left, theme.text.small);
            });
        },
        |_| {},
    );
}

fn show_key_form(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, theme: &Theme) {
    let Some(form) = state.key_form.as_mut() else {
        return;
    };
    let mut save = false;
    let mut cancel = kit::form_escape(ui);
    ui.horizontal(|ui| {
        let response = TextBox::new("engines.key.value", "API key")
            .width(320.0)
            .secret()
            .show(ui, theme, &mut form.value);
        if form.value_id.is_none() {
            response.scroll_to_me(None);
        }
        form.value_id = Some(response.id);
        save |= kit::entered(&response) && !form.saving;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut button = kit::Btn::new("engines.key.save", "Save key")
                .primary()
                .protected();
            if form.saving {
                button = button.disabled("waiting for the daemon's answer");
            }
            if button.clicked(ui, theme) {
                save = true;
            }
            if kit::Btn::new("engines.key.cancel", "Cancel").clicked(ui, theme) {
                cancel = true;
            }
        });
    });
    if let Some(error) = &form.error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    kit::muted_sized(ui, theme, super::vault::STORED_NOTE, theme.text.meta);
    if cancel {
        if let Some(form) = state.key_form.take()
            && let Some(id) = form.value_id
        {
            clear_text_state(ui.ctx(), id);
        }
        return;
    }
    if save {
        submit_key(ui.ctx(), state, port);
    }
}

fn submit_key(ctx: &egui::Context, state: &mut State, port: &mut dyn AgentPort) {
    let Some(form) = state.key_form.as_mut() else {
        return;
    };
    if form.value.is_empty() {
        form.error = Some("Type the key first.".to_owned());
        return;
    }
    let Ok(name) = VaultName::try_from(form.name.clone()) else {
        form.error = Some("That key name is not allowed.".to_owned());
        return;
    };
    let value = SecretText::new(std::mem::take(&mut form.value));
    if let Some(id) = form.value_id {
        clear_text_state(ctx, id);
    }
    form.error = None;
    form.saving = true;
    let call = if form.replace {
        VaultCall::Replace {
            name: name.clone(),
            value,
        }
    } else {
        let engine = form.name.split('-').next().unwrap_or_default().to_owned();
        let consumers = VaultName::try_from(engine)
            .map(Consumer::Engine)
            .into_iter()
            .collect();
        VaultCall::Put {
            name: name.clone(),
            kind: SecretKind::EngineKey,
            value,
            consumers,
        }
    };
    let id = port.vault(call);
    state
        .vault_cmds
        .insert(id, KeyOp::Save(name.as_str().to_owned()));
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if let Some(op) = state.vault_cmds.remove(&id) {
        apply_vault(state, &op, result);
        return;
    }
    if let Some((_, previous)) = state.lists_cmd.filter(|(cmd, _)| *cmd == id) {
        state.lists_cmd = None;
        if result.is_err() {
            state.model_updates = previous;
        }
    }
    if state.add_cmd == Some(id) {
        state.add_cmd = None;
        match result {
            Ok(_) => state.add = None,
            Err(why) => {
                if let Some(form) = state.add.as_mut() {
                    form.error = Some(why.clone());
                }
            }
        }
    }
    match result {
        Ok(PortOutcome::Engines {
            engines,
            model_updates,
        }) => {
            state.engines.clone_from(engines);
            found_first(&mut state.engines, |info| info.installed);
            state.model_updates = *model_updates;
            state.loaded = true;
            state.error = None;
            if state.checking.is_none_or(|checking| checking == id) {
                state.checking = None;
                state.checked_ms = Some(forge_core::now_ms());
            }
        }
        Err(why) if state.checking == Some(id) => {
            state.checking = None;
            state.loaded = true;
            state.error = Some(why.clone());
        }
        _ => {}
    }
}

fn apply_vault(state: &mut State, op: &KeyOp, result: &Result<PortOutcome, String>) {
    let fail = |state: &mut State, why: String| match op {
        KeyOp::List => {
            state.keys_listing = false;
            state.keys_loaded = true;
            state.keys_error = Some(why);
        }
        KeyOp::Save(_) => {
            if let Some(form) = state.key_form.as_mut() {
                form.saving = false;
                form.error = Some(format!("{why}. Type the key again to retry."));
            }
        }
        KeyOp::Remove(_) => state.keys_error = Some(why),
    };
    let reply = match result {
        Ok(PortOutcome::Vault { reply }) => reply,
        Ok(_) => return,
        Err(why) => return fail(state, why.clone()),
    };
    match (op, reply) {
        (KeyOp::List, VaultReply::Names(rows)) => {
            state.keys.clone_from(rows);
            state.keys_loaded = true;
            state.keys_listing = false;
            state.keys_error = None;
        }
        (KeyOp::Save(_), VaultReply::Saved { .. }) => {
            state.key_form = None;
            state.keys_stale = true;
        }
        (KeyOp::Remove(_), VaultReply::Removed { .. }) => state.keys_stale = true,
        (_, VaultReply::Refused(refusal)) => fail(state, refusal_text(refusal)),
        _ => fail(state, "the daemon answered something else".to_owned()),
    }
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == VAULT_CHANGED {
        state.keys_stale = true;
    }
}
