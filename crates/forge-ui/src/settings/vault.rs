use std::collections::HashMap;

use egui::{Align, Layout, RichText, Ui};
use forge_core::Event;
use forge_core::ipc_m8::{
    CallRefusal, Consumer, SecretKind, SecretText, VaultCall, VaultName, VaultReply,
};
use forge_core::surface::vault::VAULT_CHANGED;
use forge_core::views_m8::VaultRow;

use super::Cx;
use super::kit::{self, TextBox};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::theme::{font_regular, font_semibold};

pub const BANNER_HEAD: &str = "Agents never see secret values.";
pub const BANNER_BODY: &str = "Not in prompts, tool results, logs or events. Forge puts a value where it is needed; agents only see its name. This page never shows values either: you can replace a secret, not read it back.";
pub const STORED_NOTE: &str =
    "Stored encrypted; the field is cleared and the value is never shown again.";
pub const AGENT_NOTE: &str = "Agents can list names, kinds and who may use each, so they can tell you what is missing. Adding, replacing, removing and giving access are yours.";

pub const KINDS: [(SecretKind, &str, &str); 6] = [
    (SecretKind::EngineKey, "engine_key", "Engine key"),
    (SecretKind::McpSecret, "mcp_secret", "MCP secret"),
    (SecretKind::DeployKey, "deploy_key", "Deploy key"),
    (SecretKind::OAuth, "oauth", "OAuth client"),
    (SecretKind::SignIn, "sign_in", "Sign-in"),
    (SecretKind::Other, "other", "Other"),
];

const FILTERS: [(&str, &str); 6] = [
    ("all", "All"),
    ("engine", "Engine keys"),
    ("mcp", "MCP"),
    ("deploy", "Deploy"),
    ("oauth", "OAuth"),
    ("sign_in", "Sign-ins"),
];

pub fn kind_label(kind: SecretKind) -> &'static str {
    match kind {
        SecretKind::EngineKey => "Engine API key",
        SecretKind::McpSecret => "MCP server secret",
        SecretKind::DeployKey => "Deploy key",
        SecretKind::OAuth => "OAuth client",
        SecretKind::SignIn => "Browser sign-in",
        SecretKind::Other => "Other",
    }
}

fn filter_matches(filter: usize, kind: SecretKind) -> bool {
    match filter {
        1 => kind == SecretKind::EngineKey,
        2 => kind == SecretKind::McpSecret,
        3 => kind == SecretKind::DeployKey,
        4 => kind == SecretKind::OAuth,
        5 => kind == SecretKind::SignIn,
        _ => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    List,
    Save(VaultName),
    Remove(VaultName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Add,
    Replace(VaultName),
}

struct Form {
    mode: Mode,
    name: String,
    kind: usize,
    value: String,
    consumers: String,
    error: Option<String>,
    saving: bool,
    value_id: Option<egui::Id>,
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Form")
            .field("mode", &self.mode)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
pub struct State {
    rows: Vec<VaultRow>,
    loaded: bool,
    stale: bool,
    listing: bool,
    error: Option<String>,
    filter: usize,
    form: Option<Form>,
    confirm: Option<VaultName>,
    pending: HashMap<PortCommandId, Pending>,
}

impl State {
    pub fn names(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|row| row.name.as_str().to_owned())
            .collect()
    }
}

pub fn refusal_text(refusal: &CallRefusal) -> String {
    refusal.to_string()
}

pub fn day_month(ms: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let index = usize::try_from(month - 1).unwrap_or(0).min(11);
    format!("{day} {}", MONTHS[index])
}

fn last_used(ms: Option<i64>, now: i64) -> (String, bool) {
    let Some(ms) = ms else {
        return ("never used".to_owned(), true);
    };
    let day = 86_400_000;
    let days = (now - ms).div_euclid(day);
    match days {
        i64::MIN..=0 => ("last used today".to_owned(), false),
        1 => ("last used yesterday".to_owned(), false),
        2..=29 => (format!("last used {}", day_month(ms)), false),
        _ => ("not used in 30 days".to_owned(), true),
    }
}

fn impact(row: &VaultRow) -> String {
    if row.consumers.is_empty() {
        return "Nothing uses it today.".to_owned();
    }
    let used: Vec<String> = row.consumers.iter().cloned().map(String::from).collect();
    format!("{} stops working until you add a new one.", used.join(", "))
}

fn consumers_text(consumers: &[Consumer]) -> String {
    if consumers.is_empty() {
        return "no one yet".to_owned();
    }
    let used: Vec<String> = consumers.iter().cloned().map(String::from).collect();
    used.join(", ")
}

fn parse_consumers(text: &str) -> Result<Vec<Consumer>, String> {
    text.split([',', ' ', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| Consumer::try_from(part.to_owned()))
        .collect()
}

pub fn clear_text_state(ctx: &egui::Context, id: egui::Id) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
        state.clear_undoer();
        egui::TextEdit::store_state(ctx, id, state);
    }
}

fn start_list(state: &mut State, port: &mut dyn AgentPort) {
    state.listing = true;
    state.stale = false;
    let id = port.vault(VaultCall::List);
    state.pending.insert(id, Pending::List);
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let colors = theme.colors;
    if (!state.loaded || state.stale) && !state.listing {
        start_list(state, port);
    }
    kit::page_header(
        ui,
        &theme,
        "Vault",
        "Secrets Forge uses for you: engine API keys, MCP server secrets, deploy keys, OAuth clients and browser sign-ins. Encrypted on this computer.",
    );
    ui.add_space(theme.space.s22);
    kit::card(ui, &theme, None, 11, |ui| {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = ui.available_width();
        job.append(
            BANNER_HEAD,
            0.0,
            egui::TextFormat::simple(font_semibold(theme.text.dense), colors.text),
        );
        job.append(
            &format!(" {BANNER_BODY}"),
            0.0,
            egui::TextFormat::simple(font_regular(theme.text.dense), colors.text_muted),
        );
        ui.label(job);
    });
    ui.add_space(theme.space.s22);
    if let Some(error) = &state.error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(colors.error),
        );
        ui.add_space(theme.space.s8);
    }

    let mut open_add = false;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::heading(ui, &theme, "Secrets");
        ui.add_space(theme.space.s10);
        if let Some(index) = kit::seg(ui, &theme, "vault.filter", &FILTERS, state.filter, None) {
            state.filter = index;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if kit::Btn::new("vault.add", "Add secret")
                .primary()
                .protected()
                .clicked(ui, &theme)
            {
                open_add = true;
            }
        });
    });
    ui.add_space(theme.space.s10);
    if open_add {
        state.form = Some(Form {
            mode: Mode::Add,
            name: String::new(),
            kind: 1,
            value: String::new(),
            consumers: String::new(),
            error: None,
            saving: false,
            value_id: None,
        });
    }
    show_form(ui, state, port, cx);
    show_table(ui, state, port, cx);
    ui.add_space(theme.space.s10);
    kit::muted_sized(ui, &theme, AGENT_NOTE, theme.text.meta);
}

fn show_form(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let Some(form) = state.form.as_mut() else {
        return;
    };
    let mut cancel = kit::form_escape(ui);
    let mut save = false;
    kit::card(ui, &theme, None, 11, |ui| {
        let label_w = 110.0;
        let field_w = 300.0;
        match &form.mode {
            Mode::Add => {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [label_w, theme.sizes.button],
                        egui::Label::new(
                            RichText::new("Name")
                                .font(font_regular(theme.text.dense))
                                .color(theme.colors.text_muted),
                        ),
                    );
                    let response = TextBox::new("vault.form.name", "Name")
                        .width(field_w)
                        .mono(true)
                        .protected()
                        .show(ui, &theme, &mut form.name);
                    save |= kit::entered(&response) && !form.saving;
                });
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [label_w, theme.sizes.button],
                        egui::Label::new(
                            RichText::new("Kind")
                                .font(font_regular(theme.text.dense))
                                .color(theme.colors.text_muted),
                        ),
                    );
                    let options: Vec<(&str, &str)> = KINDS
                        .iter()
                        .map(|(_, slug, label)| (*slug, *label))
                        .collect();
                    if let Some(index) =
                        kit::seg(ui, &theme, "vault.form.kind", &options, form.kind, None)
                    {
                        form.kind = index;
                    }
                });
            }
            Mode::Replace(name) => {
                ui.horizontal(|ui| {
                    kit::muted_sized(ui, &theme, "Replace the value of", theme.text.dense);
                    kit::mono(ui, &theme, name.as_str(), theme.colors.text_2);
                });
            }
        }
        ui.horizontal(|ui| {
            ui.add_sized(
                [label_w, theme.sizes.button],
                egui::Label::new(
                    RichText::new("Value")
                        .font(font_regular(theme.text.dense))
                        .color(theme.colors.text_muted),
                ),
            );
            let response = TextBox::new("vault.form.value", "Value")
                .width(field_w)
                .secret()
                .show(ui, &theme, &mut form.value);
            form.value_id = Some(response.id);
            save |= kit::entered(&response) && !form.saving;
        });
        if form.mode == Mode::Add {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [label_w, theme.sizes.button],
                    egui::Label::new(
                        RichText::new("May be used by")
                            .font(font_regular(theme.text.dense))
                            .color(theme.colors.text_muted),
                    ),
                );
                let response = TextBox::new("vault.form.consumers", "May be used by")
                    .width(field_w)
                    .mono(true)
                    .protected()
                    .show(ui, &theme, &mut form.consumers);
                save |= kit::entered(&response) && !form.saving;
            });
            kit::muted_sized(
                ui,
                &theme,
                "Separate with commas: mcp:<name>, engine:<id>, plugin:<id>.",
                theme.text.meta,
            );
        }
        if let Some(error) = &form.error {
            ui.label(
                RichText::new(error)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.error),
            );
        }
        ui.add_space(theme.space.s8);
        ui.horizontal(|ui| {
            kit::muted_sized(ui, &theme, STORED_NOTE, theme.text.meta);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut button = kit::Btn::new("vault.form.save", "Save secret")
                    .primary()
                    .protected();
                if form.saving {
                    button = button.disabled("waiting for the daemon's answer");
                }
                if button.clicked(ui, &theme) {
                    save = true;
                }
                if kit::Btn::new("vault.form.cancel", "Cancel").clicked(ui, &theme) {
                    cancel = true;
                }
            });
        });
    });
    ui.add_space(theme.space.s10);
    if cancel {
        close_form(ui.ctx(), state);
        return;
    }
    if save {
        submit_form(ui.ctx(), state, port);
    }
}

fn close_form(ctx: &egui::Context, state: &mut State) {
    if let Some(form) = state.form.take()
        && let Some(id) = form.value_id
    {
        clear_text_state(ctx, id);
    }
}

fn submit_form(ctx: &egui::Context, state: &mut State, port: &mut dyn AgentPort) {
    let Some(form) = state.form.as_mut() else {
        return;
    };
    form.error = None;
    let call = match &form.mode {
        Mode::Add => {
            let name = match VaultName::try_from(form.name.trim().to_owned()) {
                Ok(name) => name,
                Err(err) => {
                    form.error = Some(format!("Name: {err}"));
                    return;
                }
            };
            let consumers = match parse_consumers(&form.consumers) {
                Ok(consumers) => consumers,
                Err(err) => {
                    form.error = Some(err);
                    return;
                }
            };
            if form.value.is_empty() {
                form.error = Some("Type the value first.".to_owned());
                return;
            }
            let kind = KINDS[form.kind.min(KINDS.len() - 1)].0;
            let value = SecretText::new(std::mem::take(&mut form.value));
            (
                Pending::Save(name.clone()),
                VaultCall::Put {
                    name,
                    kind,
                    value,
                    consumers,
                },
            )
        }
        Mode::Replace(name) => {
            if form.value.is_empty() {
                form.error = Some("Type the value first.".to_owned());
                return;
            }
            let value = SecretText::new(std::mem::take(&mut form.value));
            (
                Pending::Save(name.clone()),
                VaultCall::Replace {
                    name: name.clone(),
                    value,
                },
            )
        }
    };
    form.saving = true;
    if let Some(id) = form.value_id {
        clear_text_state(ctx, id);
    }
    let (pending, call) = call;
    let id = port.vault(call);
    state.pending.insert(id, pending);
}

fn show_table(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let colors = theme.colors;
    let now = forge_core::now_ms();
    let shown: Vec<usize> = state
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| filter_matches(state.filter, row.kind))
        .map(|(index, _)| index)
        .collect();
    let mut ask: Option<VaultName> = None;
    let mut replace: Option<VaultName> = None;
    let mut confirmed: Option<VaultName> = None;
    let mut cancel_confirm = false;
    kit::card(ui, &theme, None, 11, |ui| {
        if shown.is_empty() {
            let text = if state.loaded {
                "No secrets here yet."
            } else {
                "Reading the Vault…"
            };
            kit::muted_sized(ui, &theme, text, theme.text.dense);
            return;
        }
        for &index in &shown {
            let row = &state.rows[index];
            let name = row.name.as_str();
            let (last, warn) = last_used(row.last_used_ms, now);
            let remove_w = kit::Btn::new("", "Remove").natural_width(ui, &theme);
            let replace_w = kit::Btn::new("", "Replace").natural_width(ui, &theme);
            kit::row(
                ui,
                &theme,
                remove_w + replace_w + theme.space.s6,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(name)
                                .font(egui::FontId::monospace(theme.text.small))
                                .color(colors.text),
                        );
                        kit::muted_sized(ui, &theme, kind_label(row.kind), theme.text.meta);
                    });
                    ui.horizontal_wrapped(|ui| {
                        kit::muted_sized(
                            ui,
                            &theme,
                            &format!("May be used by {}", consumers_text(&row.consumers)),
                            theme.text.meta,
                        );
                        ui.label(
                            RichText::new(format!("· {last}"))
                                .font(font_regular(theme.text.meta))
                                .color(if warn { colors.warn } else { colors.text_muted }),
                        );
                        kit::muted_sized(
                            ui,
                            &theme,
                            &format!("· •••• set {}", day_month(row.set_ms)),
                            theme.text.meta,
                        );
                    });
                },
                |ui| {
                    if kit::Btn::new(&format!("vault.remove:{name}"), "Remove")
                        .danger()
                        .protected()
                        .clicked(ui, &theme)
                    {
                        ask = Some(row.name.clone());
                    }
                    ui.add_space(theme.space.s6);
                    if kit::Btn::new(&format!("vault.replace:{name}"), "Replace")
                        .protected()
                        .clicked(ui, &theme)
                    {
                        replace = Some(row.name.clone());
                    }
                },
            );
            if state.confirm.as_ref() == Some(&row.name) {
                cancel_confirm |= kit::form_escape(ui);
                ui.add_space(theme.space.s6);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Remove {name}? {}", impact(row)))
                            .font(font_regular(theme.text.small))
                            .color(colors.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if kit::Btn::new(&format!("vault.remove_confirm:{name}"), "Remove")
                            .danger()
                            .protected()
                            .clicked(ui, &theme)
                        {
                            confirmed = Some(row.name.clone());
                        }
                        if kit::Btn::new(&format!("vault.remove_cancel:{name}"), "Cancel")
                            .clicked(ui, &theme)
                        {
                            cancel_confirm = true;
                        }
                    });
                });
                ui.add_space(theme.space.s6);
            }
        }
    });
    if let Some(name) = ask {
        state.confirm = Some(name);
    }
    if cancel_confirm {
        state.confirm = None;
    }
    if let Some(name) = replace {
        state.form = Some(Form {
            mode: Mode::Replace(name),
            name: String::new(),
            kind: 1,
            value: String::new(),
            consumers: String::new(),
            error: None,
            saving: false,
            value_id: None,
        });
    }
    if let Some(name) = confirmed {
        state.confirm = None;
        let id = port.vault(VaultCall::Remove { name: name.clone() });
        state.pending.insert(id, Pending::Remove(name));
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(pending) = state.pending.remove(&id) else {
        return;
    };
    let reply = match result {
        Ok(PortOutcome::Vault { reply }) => reply,
        Ok(_) => return,
        Err(why) => {
            fail(state, &pending, why.clone());
            return;
        }
    };
    match (pending, reply) {
        (Pending::List, VaultReply::Names(rows)) => {
            state.rows.clone_from(rows);
            state.loaded = true;
            state.listing = false;
            state.error = None;
        }
        (Pending::Save(_), VaultReply::Saved { .. }) => {
            state.form = None;
            state.stale = true;
        }
        (Pending::Remove(_), VaultReply::Removed { .. }) => {
            state.stale = true;
        }
        (pending, VaultReply::Refused(refusal)) => fail(state, &pending, refusal_text(refusal)),
        (pending, _) => fail(
            state,
            &pending,
            "the daemon answered something else".to_owned(),
        ),
    }
}

fn fail(state: &mut State, pending: &Pending, why: String) {
    match pending {
        Pending::List => {
            state.listing = false;
            state.loaded = true;
            state.error = Some(why);
        }
        Pending::Save(_) => {
            if let Some(form) = state.form.as_mut() {
                form.saving = false;
                form.error = Some(format!("{why}. Type the value again to retry."));
            }
        }
        Pending::Remove(_) => state.error = Some(why),
    }
}

pub fn reconnected(state: &mut State) {
    state.stale = true;
    state.listing = false;
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == VAULT_CHANGED {
        state.stale = true;
    }
}
