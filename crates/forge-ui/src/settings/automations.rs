use std::collections::HashMap;

use egui::{RichText, Ui};
use forge_core::Event;
use forge_core::ipc_settings::SettingsView;
use forge_core::settings::{AUTOMATIONS_WEBHOOK, AUTOMATIONS_WEBHOOK_PORT};
use forge_core::surface::settings::{SETTINGS_CHANGED, SETTINGS_SET};
use serde_json::json;

use super::kit::{self, Btn, Switch, TextBox};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::approvals::PEOPLE_ONLY;
use crate::theme::font_regular;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Settings,
    Set,
}

#[derive(Debug, Default)]
pub struct State {
    asked: bool,
    stale: bool,
    waiting: HashMap<PortCommandId, Wait>,
    webhook: bool,
    port: Option<u64>,
    port_text: String,
    error: Option<String>,
    read_error: Option<String>,
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if !state.asked || state.stale {
        state.asked = true;
        state.stale = false;
        let id = port.read("settings", json!({}), cx.person);
        state.waiting.insert(id, Wait::Settings);
    }
    kit::page_header(
        ui,
        &theme,
        Page::Automations.title(),
        "Automations can start from a webhook on this computer. Off until you turn it on; only you can change it.",
    );
    ui.add_space(theme.space.s22);
    if let Some(error) = &state.read_error {
        ui.label(
            RichText::new(format!("Could not read the settings: {error}"))
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
        ui.add_space(theme.space.s8);
    }
    kit::heading(ui, &theme, "Webhook");
    ui.add_space(theme.space.s10);
    let mut flip = false;
    kit::row(
        ui,
        &theme,
        Switch::size(&theme).x,
        |ui| {
            kit::title_desc(
                ui,
                &theme,
                "Listen for webhook triggers",
                "Opens a port on 127.0.0.1 only. Each automation's webhook needs its own secret.",
            );
        },
        |ui| {
            flip = Switch::new(
                "automations.webhook",
                "Listen for webhook triggers",
                state.webhook,
            )
            .protected()
            .action(SETTINGS_SET)
            .show(ui, &theme)
            .on_hover_text(PEOPLE_ONLY)
            .clicked();
        },
    );
    let setting = state.waiting.values().any(|wait| *wait == Wait::Set);
    let save = Btn::new("automations.webhook_port.save", "Save")
        .off(setting.then_some("waiting for the daemon's answer"))
        .protected()
        .action(SETTINGS_SET);
    let mut save_port = false;
    kit::row(
        ui,
        &theme,
        save.natural_width(ui, &theme) + 120.0 + theme.space.s6 + ui.spacing().item_spacing.x * 2.0,
        |ui| {
            kit::title_desc(ui, &theme, "Port", "The local port the webhook listens on.");
        },
        |ui| {
            save_port = save.clicked(ui, &theme);
            ui.add_space(theme.space.s6);
            let field = TextBox::new("automations.webhook_port", "Webhook port")
                .width(120.0)
                .mono(true)
                .protected()
                .show(ui, &theme, &mut state.port_text);
            save_port |= kit::entered(&field) && !setting;
        },
    );
    if let Some(error) = &state.error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    if flip {
        state.error = None;
        state.webhook = !state.webhook;
        let input = json!({"key": AUTOMATIONS_WEBHOOK, "flag": state.webhook, "layer": "app"});
        let id = port.act(SETTINGS_SET, input, cx.person);
        state.waiting.insert(id, Wait::Set);
    }
    if save_port {
        match state
            .port_text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|number| *number >= 1024)
        {
            Some(number) => {
                state.error = None;
                let input =
                    json!({"key": AUTOMATIONS_WEBHOOK_PORT, "number": number, "layer": "app"});
                let id = port.act(SETTINGS_SET, input, cx.person);
                state.waiting.insert(id, Wait::Set);
            }
            None => {
                state.error =
                    Some("The port must be a whole number from 1024 to 65535.".to_owned());
            }
        }
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(wait) = state.waiting.remove(&id) else {
        return;
    };
    match (wait, result) {
        (Wait::Settings, Err(why)) => state.read_error = Some(why.clone()),
        (Wait::Settings, Ok(PortOutcome::Read { outcome, .. })) => {
            state.read_error = None;
            if let Ok(view) = decode_view::<SettingsView>(outcome) {
                for row in view.rows {
                    match row.key.as_str() {
                        AUTOMATIONS_WEBHOOK => {
                            state.webhook = row.value.as_bool().unwrap_or(false);
                        }
                        AUTOMATIONS_WEBHOOK_PORT => {
                            let port = row.value.as_u64();
                            if port != state.port {
                                state.port = port;
                                state.port_text = port.map(|p| p.to_string()).unwrap_or_default();
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        (Wait::Set, Ok(_)) => state.stale = true,
        (Wait::Set, Err(why)) => {
            state.error = Some(why.clone());
            state.stale = true;
        }
        _ => {}
    }
}

pub fn reconnected(state: &mut State) {
    state.asked = false;
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == SETTINGS_CHANGED {
        state.stale = true;
    }
}
