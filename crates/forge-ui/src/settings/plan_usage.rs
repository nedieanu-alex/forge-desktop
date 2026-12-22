use std::time::Duration;

use egui::{RichText, Ui};
use forge_core::Event;
use serde::Deserialize;
use serde_json::json;

use super::kit;
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::theme::font_regular;

const REFRESH_SECONDS: u64 = 10;
const NOT_REPORTED: &str = "not reported by this engine";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct EngineUsage {
    engine: String,
    turns: u32,
    input_tokens: u64,
    output_tokens: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct SessionUsage {
    engine: String,
    session: Option<i64>,
    turns: u32,
    input_tokens: u64,
    output_tokens: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
struct Usage {
    engines: Vec<EngineUsage>,
    rows: Vec<SessionUsage>,
}

#[derive(Debug, Default)]
pub struct State {
    usage: Option<Usage>,
    error: Option<String>,
    pending: Option<PortCommandId>,
    seen: u64,
    asked_at: Option<f64>,
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    let now = ui.input(|input| input.time);
    let revisited = kit::revisited(ui, &mut state.seen);
    let due = state
        .asked_at
        .is_none_or(|at| revisited || now - at >= REFRESH_SECONDS as f64);
    if due && state.pending.is_none() {
        state.asked_at = Some(now);
        state.pending = Some(port.read("plan.usage", json!({}), cx.person));
    }
    ui.ctx()
        .request_repaint_after(Duration::from_secs(REFRESH_SECONDS));

    kit::page_header(
        ui,
        &theme,
        Page::PlanUsage.title(),
        "The tokens Forge's sessions used, per engine and per session. Read on this computer; nothing is sent anywhere.",
    );
    ui.add_space(theme.space.s22);
    if let Some(error) = &state.error {
        kit::card(ui, &theme, Some(c.error), 11, |ui| {
            ui.label(
                RichText::new(format!("Could not read plan usage: {error}"))
                    .font(font_regular(theme.text.dense))
                    .color(c.error),
            );
        });
        ui.add_space(theme.space.s12);
    }
    let Some(usage) = state.usage.clone() else {
        if state.error.is_none() {
            kit::muted(ui, &theme, "Reading plan usage…");
        }
        return;
    };

    kit::heading(ui, &theme, "Engines");
    ui.add_space(theme.space.s10);
    let engine_fr = [1.3, 1.6, 0.7, 0.7, 0.6];
    kit::card(ui, &theme, None, 12, |ui| {
        kit::header_row(
            ui,
            &theme,
            &engine_fr,
            0.0,
            &["Engine", "Plan window", "Tokens in", "Tokens out", "Turns"],
        );
        if usage.engines.is_empty() {
            ui.add_space(theme.space.s8);
            kit::muted(
                ui,
                &theme,
                "No turns yet. Usage appears here once a session has run.",
            );
            ui.add_space(theme.space.s8);
            return;
        }
        let height = theme.sizes.button + theme.space.s10;
        kit::rows(
            ui,
            &theme,
            usage.engines.len(),
            height,
            |ui, index, rect| {
                let row = &usage.engines[index];
                let cells = kit::split(rect, &engine_fr, 0.0, theme.space.s10);
                kit::cell(
                    ui,
                    cells[0],
                    &row.engine,
                    font_regular(theme.text.dense),
                    c.text,
                );
                let plan = match row.engine.as_str() {
                    "claude" | "codex" => "see the Usage window",
                    _ => NOT_REPORTED,
                };
                kit::cell(
                    ui,
                    cells[1],
                    plan,
                    font_regular(theme.text.dense),
                    c.text_muted,
                );
                kit::cell(
                    ui,
                    cells[2],
                    &kit::tokens_text(row.input_tokens),
                    font_regular(theme.text.dense),
                    c.text,
                );
                kit::cell(
                    ui,
                    cells[3],
                    &kit::tokens_text(row.output_tokens),
                    font_regular(theme.text.dense),
                    c.text,
                );
                kit::cell(
                    ui,
                    cells[4],
                    &row.turns.to_string(),
                    font_regular(theme.text.dense),
                    c.text_muted,
                );
            },
        );
    });
    ui.add_space(theme.space.s8);
    kit::note(
        ui,
        &theme,
        "\"Not reported by this engine\" means the engine's output does not include it; Forge never guesses. Tokens are counted by Forge from each turn's own reply.",
    );

    ui.add_space(theme.space.s22);
    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "Sessions");
        kit::note(
            ui,
            &theme,
            &format!(
                "largest first · heads count toward their lead's session · {} shown",
                usage.rows.len()
            ),
        );
    });
    ui.add_space(theme.space.s10);
    let session_fr = [1.8, 1.2, 0.7, 0.7, 0.5];
    kit::card(ui, &theme, None, 12, |ui| {
        kit::header_row(
            ui,
            &theme,
            &session_fr,
            0.0,
            &["Session", "Engine", "In", "Out", "Turns"],
        );
        if usage.rows.is_empty() {
            ui.add_space(theme.space.s8);
            kit::muted(ui, &theme, "No sessions have used tokens yet.");
            ui.add_space(theme.space.s8);
            return;
        }
        let height = theme.sizes.button + theme.space.s4;
        kit::rows(ui, &theme, usage.rows.len(), height, |ui, index, rect| {
            let row = &usage.rows[index];
            let cells = kit::split(rect, &session_fr, 0.0, theme.space.s10);
            let name = row
                .session
                .map_or_else(|| "No session".to_owned(), |session| format!("#{session}"));
            kit::cell(ui, cells[0], &name, font_regular(theme.text.dense), c.text);
            kit::cell(
                ui,
                cells[1],
                &row.engine,
                font_regular(theme.text.dense),
                c.text_muted,
            );
            kit::cell(
                ui,
                cells[2],
                &kit::tokens_text(row.input_tokens),
                font_regular(theme.text.dense),
                c.text,
            );
            kit::cell(
                ui,
                cells[3],
                &kit::tokens_text(row.output_tokens),
                font_regular(theme.text.dense),
                c.text,
            );
            kit::cell(
                ui,
                cells[4],
                &row.turns.to_string(),
                font_regular(theme.text.dense),
                c.text_muted,
            );
        });
    });
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if state.pending != Some(id) {
        return;
    }
    state.pending = None;
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Usage>(outcome) {
            Ok(usage) => {
                state.usage = Some(usage);
                state.error = None;
            }
            Err(message) => state.error = Some(message),
        },
        Ok(_) => {}
        Err(message) => state.error = Some(message.clone()),
    }
}

pub fn event(_state: &mut State, _event: &Event) {}
