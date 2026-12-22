use egui::{
    Align2, CornerRadius, CursorIcon, Popup, PopupCloseBehavior, RichText, ScrollArea, Sense, Ui,
    pos2, vec2,
};
use forge_core::agent::{ModelChoice, ModelId};
use forge_core::ipc::EngineInfo;
use forge_core::ipc_m8::Column;
use forge_core::ipc_session::HandoffSpec;
use forge_core::views_m8::CardRow;

use crate::composer::agent_picker::info_name;
use crate::drive::mark::AgentControl;
use crate::kit::surface::PopupSolid;
use crate::settings::kit::Btn;
use crate::theme::{Theme, font_regular};

pub const GIVE: &str = "Give to another agent";
pub const CHANGES_AGENT: &str = "Changes which agent will do this task.";
pub const STARTS_CHAT: &str =
    "Starts a new chat with this task's brief, steps and note. It uses a turn.";
pub const NO_ENGINE: &str = "no engine is installed";
pub const STILL_WORKING: &str = "stop the task or wait until it finishes";
pub const OPEN_HEADS: &str = "merge or close its Hydra heads first";
const WAITING: &str = "waiting for the daemon's answer";
const MENU_ROWS: f32 = 9.0;

pub enum Pick {
    Configure(serde_json::Value),
    Handoff(HandoffSpec),
}

struct Choice<'a> {
    engine: &'a EngineInfo,
    model: Option<&'a ModelId>,
    name: &'a str,
}

fn choices(engines: &[EngineInfo]) -> Vec<Choice<'_>> {
    let mut out = Vec::new();
    for engine in engines.iter().filter(|engine| engine.installed) {
        out.push(Choice {
            engine,
            model: None,
            name: info_name(engine),
        });
        if engine.models.is_empty() {
            out.extend(
                engine
                    .model_choices
                    .iter()
                    .filter_map(|choice| match choice {
                        ModelChoice::Model { model } => Some(Choice {
                            engine,
                            model: Some(model),
                            name: model.as_str(),
                        }),
                        ModelChoice::Default | ModelChoice::Custom => None,
                    }),
            );
        } else {
            out.extend(engine.models.iter().map(|model| Choice {
                engine,
                model: Some(&model.id),
                name: &model.name,
            }));
        }
    }
    out
}

fn pick(card: &CardRow, choice: &Choice<'_>) -> Pick {
    let engine = choice.engine;
    let agent = engine.acp.as_ref().map(|acp| acp.agent.clone());
    if card.column == Column::Queued {
        let mut input = serde_json::json!({
            "engine": engine.kind,
            "model": choice.model.map_or("default", ModelId::as_str),
            "pair": "none",
        });
        if let Some(agent) = agent {
            input["agent"] = serde_json::json!(agent);
        }
        return Pick::Configure(input);
    }
    Pick::Handoff(HandoffSpec {
        from: card.session,
        to: None,
        brief: None,
        engine: Some(engine.kind),
        agent,
        model: choice.model.cloned(),
        mode: None,
        title: None,
    })
}

fn off_reason(
    (card, turn_running): (&CardRow, bool),
    engines: &[EngineInfo],
    busy: bool,
) -> Option<&'static str> {
    if busy {
        return Some(WAITING);
    }
    if !engines.iter().any(|engine| engine.installed) {
        return Some(NO_ENGINE);
    }
    if card.column == Column::Queued {
        return None;
    }
    if turn_running || card.heads.0 > 0 {
        return Some(STILL_WORKING);
    }
    (card.heads.1 > 0).then_some(OPEN_HEADS)
}

pub fn button(
    ui: &mut Ui,
    theme: &Theme,
    (card, turn_running): (&CardRow, bool),
    engines: &[EngineInfo],
    busy: bool,
) -> Option<Pick> {
    let off = off_reason((card, turn_running), engines, busy);
    let response = Btn::new("planner.side.give", GIVE).off(off).show(ui, theme);
    if off.is_some() {
        return None;
    }
    let c = theme.colors;
    let row = theme.sizes.small_btn;
    let width = theme.sizes.planner_panel - 2.0 * theme.space.s16;
    let mut picked = None;
    Popup::menu(&response)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .width(width)
        .show_solid(&response.ctx, |ui| {
            ui.set_width(width - 2.0 * theme.space.s6);
            ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s2);
            ui.label(
                RichText::new(if card.column == Column::Queued {
                    CHANGES_AGENT
                } else {
                    STARTS_CHAT
                })
                .font(font_regular(theme.text.small))
                .color(c.text_muted),
            );
            ui.add_space(theme.space.s6);
            let list = choices(engines);
            ScrollArea::vertical()
                .id_salt("planner.side.give.list")
                .max_height(row * MENU_ROWS)
                .show_rows(ui, row, list.len(), |ui, range| {
                    for choice in &list[range] {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(ui.available_width(), row), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(theme.radii.r6),
                                c.hover,
                            );
                        }
                        let (indent, ink) = match choice.model {
                            Some(_) => (theme.space.s18, c.text_2),
                            None => (theme.space.s8, c.text),
                        };
                        ui.painter().text(
                            pos2(rect.left() + indent, rect.center().y),
                            Align2::LEFT_CENTER,
                            choice.name,
                            font_regular(theme.text.dense),
                            ink,
                        );
                        let id = format!(
                            "planner.side.give:{}:{}",
                            info_name(choice.engine),
                            choice.model.map_or("default", ModelId::as_str)
                        );
                        AgentControl::button(id, choice.name)
                            .protected()
                            .attach(ui, &response);
                        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            picked = Some(pick(card, choice));
                            Popup::close_all(ui.ctx());
                        }
                    }
                });
        });
    picked
}
