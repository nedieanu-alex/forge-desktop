use egui::epaint::StrokeKind;
use egui::{CornerRadius, Rect, Sense, Ui, pos2, vec2};
use forge_core::Event;
use serde::Deserialize;
use serde_json::json;

use super::kit::{self, Btn};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::AgentControl;
use crate::shell::Goto;
use crate::theme::{font_medium, font_regular};

const BUDGET: u64 = 3_125;
const ENTRY: [(&str, &str); 5] = [
    (
        "forge_find",
        "Find an action or a readable resource by what it does.",
    ),
    (
        "forge_read",
        "Read state as compact text: sessions, settings, the board.",
    ),
    (
        "forge_do",
        "Run an action, checked against its class and this turn's grant.",
    ),
    (
        "forge_wait",
        "Wait for events in its own project or session.",
    ),
    ("forge_batch", "Several reads and actions in one call."),
];

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Named {
    name: String,
    tokens: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Kind {
    kind: String,
    tokens: u64,
    tools: Vec<Named>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
struct Tools {
    kinds: Vec<Kind>,
    features: Vec<Named>,
}

#[derive(Debug, Default)]
pub struct State {
    tools: Option<Tools>,
    selected: usize,
    error: Option<String>,
    pending: Option<PortCommandId>,
    asked: bool,
}

fn kind_label(kind: &str) -> String {
    match kind {
        "head" => "Pair lead".to_owned(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    if !state.asked {
        state.asked = true;
        state.pending = Some(port.read("agent.tools", json!({}), cx.person));
    }
    kit::page_header(
        ui,
        &theme,
        Page::AgentTools.title(),
        "What every agent turn is given. A short tool list costs fewer tokens on every turn; everything else is found through forge_find.",
    );
    ui.add_space(theme.space.s22);

    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "Every turn gets");
        kit::note(
            ui,
            &theme,
            "the five entry tools, the same for every engine",
        );
    });
    ui.add_space(theme.space.s10);
    let name_width = ENTRY
        .iter()
        .map(|(name, _)| kit::text_width(ui, name, egui::FontId::monospace(theme.text.meta)))
        .fold(0.0, f32::max);
    kit::card(ui, &theme, None, 12, |ui| {
        for (index, (name, what)) in ENTRY.iter().enumerate() {
            if index > 0 {
                kit::row_line(ui, &theme);
            }
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                ui.set_min_width(ui.available_width());
                ui.allocate_ui_with_layout(
                    vec2(name_width + theme.space.s14, theme.sizes.button),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| kit::mono(ui, &theme, name, c.text),
                );
                kit::muted(ui, &theme, what);
                kit::right(ui, |ui| kit::chip(ui, &theme, "always on", c.text_2));
            });
        }
    });

    ui.add_space(theme.space.s22);
    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "Tool-list budget");
        kit::note(
            ui,
            &theme,
            "what the tool list costs at the start of every turn",
        );
    });
    ui.add_space(theme.space.s10);
    if let Some(error) = &state.error {
        kit::card(ui, &theme, Some(c.error), 11, |ui| {
            ui.label(
                egui::RichText::new(format!("Could not read the agent tools: {error}"))
                    .font(font_regular(theme.text.dense))
                    .color(c.error),
            );
        });
    } else if let Some(tools) = &state.tools {
        budget(ui, &theme, tools, &mut state.selected);
    } else {
        kit::muted(ui, &theme, "Reading the agent tools…");
    }

    ui.add_space(theme.space.s22);
    kit::heading(ui, &theme, "Native tools");
    ui.add_space(theme.space.s10);
    kit::card(ui, &theme, None, 12, |ui| {
        native_row(
            ui,
            &theme,
            "index_explore",
            "Code index · built in (codegraph_explore when CodeGraph is picked)",
            Some(("agent_tools.goto.code_index", "Code index", Page::CodeIndex)),
            cx.goto,
        );
        kit::row_line(ui, &theme);
        native_row(
            ui,
            &theme,
            "browser_*",
            "The agent browser: fewer tools in Ask and Plan than in Build",
            None,
            cx.goto,
        );
        kit::row_line(ui, &theme);
        native_row(
            ui,
            &theme,
            "subagent_*",
            "Only for the lead of a Hydra pair",
            Some(("agent_tools.goto.pairs", "Agents and pairs", Page::Agents)),
            cx.goto,
        );
        kit::row_line(ui, &theme);
        native_row(
            ui,
            &theme,
            "forge_ui_*",
            "Window driving: read and drive tools, in development builds of the Forge project only",
            None,
            cx.goto,
        );
    });
    ui.add_space(theme.space.s8);
    kit::note(
        ui,
        &theme,
        "Window driving is not switchable here. A development build reads FORGE_DEV_UI_ACCESS when it starts; a normal build never offers it.",
    );

    ui.add_space(theme.space.s22);
    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "What switched-on features add");
        kit::note(ui, &theme, "tokens on top of a Build turn");
    });
    ui.add_space(theme.space.s10);
    if let Some(tools) = &state.tools {
        features(ui, &theme, tools);
    }
    ui.add_space(theme.space.s8);
    kit::note(
        ui,
        &theme,
        "New features add catalogue entries, never tools here, so this list does not grow. This page only shows the lists; nothing here changes them.",
    );
}

fn native_row(
    ui: &mut Ui,
    theme: &crate::theme::Theme,
    name: &str,
    what: &str,
    link: Option<(&str, &str, Page)>,
    goto: &mut Option<Goto>,
) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        ui.set_min_width(ui.available_width());
        let (rect, _) = ui.allocate_exact_size(vec2(150.0, theme.sizes.button), Sense::hover());
        kit::cell(
            ui,
            rect,
            name,
            egui::FontId::monospace(theme.text.meta),
            theme.colors.text,
        );
        kit::muted(ui, theme, what);
        if let Some((id, label, page)) = link {
            kit::right(ui, |ui| {
                if Btn::new(id, label).show(ui, theme).clicked() {
                    *goto = Some(Goto::Settings(page));
                }
            });
        }
    });
}

fn budget(ui: &mut Ui, theme: &crate::theme::Theme, tools: &Tools, selected: &mut usize) {
    let c = theme.colors;
    if tools.kinds.is_empty() {
        kit::muted(ui, theme, "No turn kinds reported.");
        return;
    }
    *selected = (*selected).min(tools.kinds.len() - 1);
    let fr = [1.2, 2.4, 1.4];
    let row_height = theme.sizes.button + theme.space.s6;
    kit::card(ui, theme, None, 12, |ui| {
        kit::header_row(
            ui,
            theme,
            &fr,
            0.0,
            &["Turn", "Of 3,125 tokens", "Tokens · tools"],
        );
        let kinds = &tools.kinds;
        kit::rows(ui, theme, kinds.len(), row_height, |ui, index, rect| {
            let kind = &kinds[index];
            let on = index == *selected;
            let slug = kind.kind.replace([' ', '/'], "_");
            let label = kind_label(&kind.kind);
            let response = ui.interact(
                rect,
                ui.scope_id().with(("agent_tools.kind", index)),
                Sense::click(),
            );
            AgentControl::row(format!("agent_tools.kind.{slug}"), label.as_str())
                .selected(on)
                .attach(ui, &response);
            if on || response.hovered() {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(theme.radii.r6), c.hover);
            }
            if response.clicked() {
                *selected = index;
            }
            let cells = kit::split(rect, &fr, 0.0, theme.space.s10);
            kit::cell(ui, cells[0], &label, font_medium(theme.text.dense), c.text);
            let bar_h = 8.0;
            let track = Rect::from_min_size(
                pos2(cells[1].left(), cells[1].center().y - bar_h / 2.0),
                vec2(cells[1].width(), bar_h),
            );
            ui.painter()
                .rect_filled(track, CornerRadius::same(4), c.seg_bg);
            let share = (kind.tokens as f32 / BUDGET as f32).clamp(0.0, 1.0);
            let hot = kind.tokens * 100 > BUDGET * 95;
            let fill = Rect::from_min_size(track.min, vec2(track.width() * share, bar_h));
            ui.painter().rect(
                fill,
                CornerRadius::same(4),
                if hot { c.warn } else { c.text_2 },
                egui::Stroke::NONE,
                StrokeKind::Inside,
            );
            kit::cell(
                ui,
                cells[2],
                &format!(
                    "{} · {}",
                    kit::thousands(kind.tokens),
                    crate::copy::plural(kind.tools.len(), "tool", "tools")
                ),
                font_regular(theme.text.dense),
                c.text,
            );
        });
        if let Some(kind) = tools.kinds.get(*selected) {
            ui.add_space(theme.space.s8);
            ui.horizontal_wrapped(|ui| {
                for tool in &kind.tools {
                    kit::chip(
                        ui,
                        theme,
                        &format!("{} · {}", tool.name, tool.tokens),
                        c.text_2,
                    );
                }
            });
            ui.add_space(theme.space.s4);
            let left = BUDGET.saturating_sub(kind.tokens);
            kit::note(
                ui,
                theme,
                &format!(
                    "{} tokens left of {}",
                    kit::thousands(left),
                    kit::thousands(BUDGET)
                ),
            );
        }
    });
}

fn features(ui: &mut Ui, theme: &crate::theme::Theme, tools: &Tools) {
    if tools.features.is_empty() {
        kit::muted(ui, theme, "No optional features add tokens.");
        return;
    }
    kit::card(ui, theme, None, 12, |ui| {
        for (index, feature) in tools.features.iter().enumerate() {
            if index > 0 {
                kit::row_line(ui, theme);
            }
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                ui.set_min_width(ui.available_width());
                kit::body(ui, theme, &feature.name);
                kit::right(ui, |ui| {
                    kit::muted(
                        ui,
                        theme,
                        &format!("+{} tokens", kit::thousands(feature.tokens)),
                    );
                });
            });
        }
    });
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if state.pending != Some(id) {
        return;
    }
    state.pending = None;
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<Tools>(outcome) {
            Ok(tools) => {
                state.tools = Some(tools);
                state.error = None;
            }
            Err(message) => state.error = Some(message),
        },
        Ok(_) => {}
        Err(message) => state.error = Some(message.clone()),
    }
}

pub fn reconnected(state: &mut State) {
    state.asked = false;
}

pub fn event(_state: &mut State, _event: &Event) {}
