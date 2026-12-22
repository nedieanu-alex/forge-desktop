use egui::{Align2, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, vec2};
use forge_core::SessionId;
use forge_core::ipc::PersonTarget;
use forge_core::settings::COMPACT_AT;
use forge_core::surface::compact::SESSION_COMPACT;
use forge_core::surface::handoff::SESSION_FORK;
use forge_core::surface::ledger::SESSION_CONTEXT;
use forge_core::surface::settings::SETTINGS_SET;
use serde::Deserialize;
use serde_json::json;

use crate::agent::port::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::AgentControl;
use crate::kit::PopupSolid;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const WIDTH: f32 = 300.0;
const RING: f32 = 16.0;
const PAD: f32 = 8.0;
const GAP: f32 = 7.0;
const BAR: f32 = 8.0;
const NEARLY_FULL: f32 = 0.9;
const GROWTHS_NEEDED: usize = 2;
const COMPACT_STEP: u8 = 5;
const COMPACT_RANGE: std::ops::RangeInclusive<u8> = 30..=95;
const NOT_STARTED: &str = "there is nothing in this chat yet";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Reading {
    pub window: Option<u64>,
    pub used: Option<u64>,
    #[serde(default)]
    pub turns: Vec<ReadingTurn>,
    pub compact_at_pct: u8,
    #[serde(default)]
    pub compact_pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReadingTurn {
    pub context: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextAsk {
    Compact,
    NewChat,
    CompactAt(u8),
}

#[derive(Debug, Default)]
pub struct ContextUi {
    reading: Option<Reading>,
    read: Option<PortCommandId>,
    fresh: bool,
    call: Option<(PortCommandId, ContextAsk)>,
    changing: bool,
    error: Option<String>,
}

impl Reading {
    pub fn fraction(&self) -> Option<f32> {
        let window = self.window.filter(|window| *window > 0)?;
        Some((self.used? as f32 / window as f32).clamp(0.0, 1.0))
    }

    pub fn messages_left(&self) -> Option<u64> {
        let left = self.window?.checked_sub(self.used?)?;
        let sizes: Vec<u64> = self.turns.iter().filter_map(|turn| turn.context).collect();
        let growths: Vec<u64> = sizes
            .windows(2)
            .filter_map(|pair| pair[1].checked_sub(pair[0]).filter(|more| *more > 0))
            .collect();
        if growths.len() < GROWTHS_NEEDED {
            return None;
        }
        let mean = growths.iter().sum::<u64>() / growths.len() as u64;
        left.checked_div(mean).filter(|messages| *messages > 0)
    }

    fn sentence(&self) -> String {
        match (self.used, self.window) {
            (Some(used), Some(window)) => {
                let mut text = format!("{} of {} tokens.", tokens(used), tokens(window));
                if let Some(left) = self.messages_left() {
                    let word = if left == 1 { "message" } else { "messages" };
                    text.push_str(&format!(
                        " Room for about {left} more {word} like the last ones."
                    ));
                }
                text
            }
            (Some(used), None) => format!(
                "{} tokens used. This agent does not say how much fits.",
                tokens(used)
            ),
            (None, _) if !self.turns.is_empty() => {
                "This agent does not say how much of its context is used.".to_owned()
            }
            (None, Some(window)) => {
                format!("Nothing counted yet. {} tokens fit.", tokens(window))
            }
            (None, None) => "Nothing counted yet.".to_owned(),
        }
    }
}

impl ContextUi {
    pub fn stale(&mut self) {
        self.fresh = false;
    }

    pub fn reset_connection(&mut self) {
        self.fresh = false;
        self.read = None;
        self.call = None;
    }

    #[doc(hidden)]
    pub fn set_reading(&mut self, reading: Reading) {
        self.reading = Some(reading);
        self.fresh = true;
    }

    pub fn pump(&mut self, port: &mut dyn AgentPort, session: SessionId, person: PersonTarget) {
        if self.fresh || self.read.is_some() || session.0 == 0 {
            return;
        }
        self.fresh = true;
        self.read = Some(port.read(SESSION_CONTEXT, json!({"session": session.0}), person));
    }

    pub fn ask(
        &mut self,
        port: &mut dyn AgentPort,
        session: SessionId,
        person: PersonTarget,
        ask: ContextAsk,
    ) {
        if self.call.is_some() || session.0 == 0 {
            return;
        }
        self.error = None;
        let (action, input) = match ask {
            ContextAsk::Compact => (SESSION_COMPACT, json!({"session": session.0})),
            ContextAsk::NewChat => (SESSION_FORK, json!({"session": session.0})),
            ContextAsk::CompactAt(percent) => (
                SETTINGS_SET,
                json!({
                    "key": COMPACT_AT,
                    "number": percent,
                    "layer": "project",
                    "project": person.project.map(|project| project.0),
                }),
            ),
        };
        self.call = Some((port.act(action, input, person), ask));
    }

    pub fn apply(
        &mut self,
        command: PortCommandId,
        result: &Result<PortOutcome, String>,
    ) -> Option<Option<SessionId>> {
        if self.read == Some(command) {
            self.read = None;
            match result {
                Ok(PortOutcome::Read { outcome, .. }) => {
                    self.reading = serde_json::from_value(outcome.data.clone()).ok();
                }
                Ok(_) => {}
                Err(message) => {
                    tracing::debug!(%message, "the context of a session could not be read");
                }
            }
            return Some(None);
        }
        let (_, ask) = self.call.filter(|(waiting, _)| *waiting == command)?;
        self.call = None;
        self.fresh = false;
        match result {
            Ok(PortOutcome::Acted { outcome, .. }) if ask == ContextAsk::NewChat => Some(
                outcome
                    .data
                    .get("session")
                    .and_then(serde_json::Value::as_i64)
                    .map(SessionId),
            ),
            Ok(_) => Some(None),
            Err(message) => {
                self.error = Some(message.clone());
                Some(None)
            }
        }
    }

    pub fn label(&self) -> Option<String> {
        let fraction = self.reading.as_ref()?.fraction()?;
        Some(format!("{:.0}%", fraction * 100.0))
    }

    fn waiting(&self, running: bool) -> Option<&'static str> {
        let pending = self
            .reading
            .as_ref()
            .is_some_and(|reading| reading.compact_pending);
        match (pending, running) {
            (true, true) => Some("It waits for this reply, then compacts with your next message."),
            (true, false) => Some("Compacts with your next message."),
            (false, true) => {
                Some("A reply is running, so Compact now takes effect with your next message.")
            }
            (false, false) => None,
        }
    }
}

fn tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}k", (count + 500) / 1_000),
        _ if count % 1_000_000 < 50_000 => format!("{}M", count / 1_000_000),
        _ => format!("{:.1}M", count as f64 / 1_000_000.0),
    }
}

pub(super) fn chip_width(ui: &Ui, theme: &Theme, label: Option<&str>) -> f32 {
    label.map_or(theme.sizes.ring, |label| {
        2.0 * PAD
            + RING
            + GAP
            + crate::theme::text_width(ui.painter(), label, font_regular(theme.text.chip))
    })
}

fn paint_ring(ui: &Ui, theme: &Theme, centre: Pos2, fraction: Option<f32>) {
    let c = theme.colors;
    let radius = RING / 2.0 - 1.5;
    ui.painter().circle_stroke(
        centre,
        radius,
        Stroke::new(2.0, c.text_muted.gamma_multiply(0.45)),
    );
    let Some(fraction) = fraction.filter(|fraction| *fraction > 0.005) else {
        return;
    };
    let points = (8.0 + 64.0 * fraction) as usize;
    let arc = (0..=points)
        .map(|step| {
            let turned = fraction * step as f32 / points as f32;
            let angle = (turned - 0.25) * std::f32::consts::TAU;
            centre + radius * vec2(angle.cos(), angle.sin())
        })
        .collect();
    let colour = if fraction > NEARLY_FULL {
        c.warn
    } else {
        c.primary_bg
    };
    ui.painter()
        .add(egui::Shape::line(arc, Stroke::new(2.0, colour)));
}

pub(super) fn show(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut ContextUi,
    label: Option<&str>,
    running: bool,
) -> Option<ContextAsk> {
    let c = theme.colors;
    let size = vec2(chip_width(ui, theme, label), theme.sizes.small_btn);
    let (rect, button) = ui.allocate_exact_size(size, Sense::click());
    let said = state.label().map_or_else(
        || "Context".to_owned(),
        |percent| format!("Context: {percent} full"),
    );
    AgentControl::button("composer.context", said.as_str()).attach(ui, &button);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&button));
    if open || button.hovered() || button.has_focus() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme.radii.r8),
            if open { c.border_strong } else { c.hover },
        );
    }
    let centre = match label {
        Some(_) => Pos2::new(rect.left() + PAD + RING / 2.0, rect.center().y),
        None => rect.center(),
    };
    let fraction = state.reading.as_ref().and_then(Reading::fraction);
    paint_ring(ui, theme, centre, fraction);
    if let Some(label) = label {
        ui.painter().text(
            Pos2::new(rect.right() - PAD, rect.center().y),
            Align2::RIGHT_CENTER,
            label,
            font_regular(theme.text.chip),
            c.text_2,
        );
    }
    if button.clicked() {
        state.changing = false;
        state.error = None;
        state.stale();
    }
    let mut asked = None;
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .width(WIDTH)
        .frame(crate::sessions::popup_frame(theme))
        .show_solid(&button.ctx, |ui| {
            ui.set_width(WIDTH);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                asked = window(ui, theme, state, running);
            });
        });
    asked
}

fn words(ui: &mut Ui, theme: &Theme, text: &str, colour: egui::Color32) {
    ui.label(
        egui::RichText::new(text)
            .font(font_regular(theme.text.small))
            .color(colour),
    );
}

fn window(ui: &mut Ui, theme: &Theme, state: &mut ContextUi, running: bool) -> Option<ContextAsk> {
    let c = theme.colors;
    let mut asked = None;
    let pad = theme.space.s10;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(pad as i8, theme.space.s8 as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 11.0;
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Context")
                        .font(font_semibold(15.0))
                        .color(c.text_strong),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(percent) = state.label() {
                        words(ui, theme, &format!("{percent} full"), c.text_2);
                    }
                });
            });
            let fraction = state.reading.as_ref().and_then(Reading::fraction);
            if let Some(fraction) = fraction {
                let (bar, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), BAR), Sense::hover());
                let round = CornerRadius::same(3);
                ui.painter().rect_filled(bar, round, c.border);
                let full = Rect::from_min_size(bar.min, vec2(bar.width() * fraction, BAR));
                let colour = if fraction > NEARLY_FULL {
                    c.warn
                } else {
                    c.primary_bg
                };
                ui.painter().rect_filled(full, round, colour);
            }
            let sentence = state
                .reading
                .as_ref()
                .map_or_else(|| "Nothing counted yet.".to_owned(), Reading::sentence);
            words(ui, theme, &sentence, c.text_2);
            if let Some(waiting) = state.waiting(running) {
                words(ui, theme, waiting, c.text_muted);
            }
            if let Some(error) = &state.error {
                words(ui, theme, &format!("Not done: {error}"), c.error);
            }
            asked = buttons(ui, theme, state);
        });
    if let Some(percent) = state.reading.as_ref().map(|reading| reading.compact_at_pct) {
        ui.separator();
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(pad as i8, theme.space.s4 as i8))
            .show(ui, |ui| {
                asked = asked.or(compact_at(ui, theme, state, percent));
            });
    }
    asked
}

fn buttons(ui: &mut Ui, theme: &Theme, state: &ContextUi) -> Option<ContextAsk> {
    let c = theme.colors;
    let started = state
        .reading
        .as_ref()
        .is_some_and(|reading| !reading.turns.is_empty());
    let pending = state
        .reading
        .as_ref()
        .is_some_and(|reading| reading.compact_pending);
    let busy = state.call.is_some();
    let mut asked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s4;
        ui.spacing_mut().button_padding.x = theme.space.s12;
        let mut button = |ui: &mut Ui, id, name: &'static str, action, reason, hover, ask, main| {
            let enabled = started && !busy && !(ask == ContextAsk::Compact && pending);
            let text = egui::RichText::new(name)
                .font(font_regular(theme.text.dense))
                .color(if main { c.text_strong } else { c.text_muted });
            let mut look = egui::Button::new(text)
                .corner_radius(CornerRadius::same(theme.radii.r8))
                .min_size(vec2(0.0, 30.0));
            look = if main {
                look.fill(c.hover).stroke(Stroke::new(1.0, c.border_strong))
            } else {
                look.fill(egui::Color32::TRANSPARENT).stroke(Stroke::NONE)
            };
            let response = ui.add_enabled(enabled, look).on_hover_text(hover);
            AgentControl::button(id, name)
                .action(action)
                .enabled(enabled, reason)
                .attach(ui, &response);
            if response.clicked() {
                asked = Some(ask);
            }
        };
        let compact_reason = if !started {
            NOT_STARTED
        } else if pending {
            "it is already waiting for the next message"
        } else {
            "the last choice is still being saved"
        };
        let chat_reason = if started {
            "the last choice is still being saved"
        } else {
            NOT_STARTED
        };
        button(
            ui,
            "composer.context.compact",
            "Compact now",
            SESSION_COMPACT,
            compact_reason,
            "Starts fresh from short notes and the last two turns. The chat stays readable.",
            ContextAsk::Compact,
            true,
        );
        button(
            ui,
            "composer.context.new_chat",
            "New chat",
            SESSION_FORK,
            chat_reason,
            "Opens a new chat with short notes from this one. Nothing runs until you write.",
            ContextAsk::NewChat,
            false,
        );
    });
    asked
}

fn compact_at(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut ContextUi,
    percent: u8,
) -> Option<ContextAsk> {
    let c = theme.colors;
    let mut asked = None;
    ui.horizontal(|ui| {
        words(
            ui,
            theme,
            &format!("Agent is told to compact at {percent}%"),
            c.text_muted,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s4;
            let busy = state.call.is_some();
            let link = |ui: &mut Ui, id, name: &str, text: &str, enabled| {
                let response = ui.add_enabled(
                    enabled,
                    egui::Button::new(
                        egui::RichText::new(text)
                            .font(font_medium(theme.text.small))
                            .color(c.text_2),
                    )
                    .fill(egui::Color32::TRANSPARENT)
                    .stroke(Stroke::NONE),
                );
                AgentControl::button(id, name)
                    .action(SETTINGS_SET)
                    .enabled(enabled, "it is at its limit, or still being saved")
                    .protected()
                    .attach(ui, &response);
                response.clicked()
            };
            if !state.changing {
                state.changing = link(
                    ui,
                    "composer.context.change",
                    "Change when it compacts",
                    "Change",
                    true,
                );
                return;
            }
            let (more, less) = (
                percent.saturating_add(COMPACT_STEP),
                percent.saturating_sub(COMPACT_STEP),
            );
            let can = |to: u8| !busy && COMPACT_RANGE.contains(&to);
            if link(
                ui,
                "composer.context.later",
                "Compact later",
                "+",
                can(more),
            ) {
                asked = Some(ContextAsk::CompactAt(more));
            }
            if link(
                ui,
                "composer.context.sooner",
                "Compact sooner",
                "−",
                can(less),
            ) {
                asked = Some(ContextAsk::CompactAt(less));
            }
        });
    });
    asked
}
