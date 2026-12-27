//! The note a chat gets when an agent started without a skill on its list, with the one button
//! that turns it on in this project (canvas `agents/Chat`).

use std::collections::BTreeSet;

use egui::{Align, Layout, Margin, Rect, RichText, Sense, Ui, vec2};
use forge_core::ProjectId;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::icons;
use crate::kit::{Btn, card_frame};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const PROJECT_LAYER: &str = "project";

/// Why a skill on an agent's list is not usable in this project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Off,
    PackOff,
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Gap {
    pub name: String,
    pub why: Why,
    #[serde(default)]
    pub pack: Option<String>,
    /// With `PackOff`: the skill is switched off too, so both have to be turned on.
    #[serde(default)]
    pub also_off: bool,
}

impl Gap {
    pub fn pack_label(&self) -> Option<String> {
        let id = self.pack.as_deref()?;
        Some(forge_packs::pack(id).map_or_else(|| id.to_owned(), |pack| pack.label.to_owned()))
    }
}

/// `off in acmeweb-v2`, the words next to a skill that is not usable.
pub fn gap_words(why: Why, project: &str) -> String {
    match why {
        Why::Off => format!("off in {project}"),
        Why::PackOff => format!("pack is off in {project}"),
        Why::Gone => "not installed".to_owned(),
    }
}

/// The settings calls that make every skill of `gaps` usable, given the names that
/// `skills.off` holds now.
pub fn turn_on_calls(
    gaps: &[Gap],
    off: &[String],
    project: ProjectId,
) -> Vec<(&'static str, Value)> {
    let wanted: BTreeSet<&str> = gaps
        .iter()
        .filter(|gap| gap.why != Why::Gone)
        .map(|gap| gap.name.as_str())
        .collect();
    let mut calls = Vec::new();
    if off.iter().any(|name| wanted.contains(name.as_str())) {
        let left: Vec<&String> = off
            .iter()
            .filter(|name| !wanted.contains(name.as_str()))
            .collect();
        let mut input = json!({"key": "skills.off", "layer": PROJECT_LAYER, "project": project.0});
        if left.is_empty() {
            input["clear"] = json!(true);
        } else {
            input["list"] = json!(left);
        }
        calls.push(("settings.set", input));
    }
    let packs: BTreeSet<&str> = gaps
        .iter()
        .filter(|gap| gap.why == Why::PackOff)
        .filter_map(|gap| gap.pack.as_deref())
        .collect();
    for pack in packs {
        calls.push((
            "pack.set",
            json!({"id": pack, "on": true, "project": project.0}),
        ));
    }
    calls
}

/// The `skills.off` list in a `settings` read.
pub fn off_in(view: &forge_core::ipc_settings::SettingsView) -> Vec<String> {
    view.rows
        .iter()
        .find(|row| row.key == forge_core::settings::SKILLS_OFF)
        .and_then(|row| row.value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect()
}

#[derive(Debug, Deserialize)]
struct Offered {
    skills: Vec<OfferedSkill>,
}

#[derive(Debug, Deserialize)]
struct OfferedSkill {
    name: String,
    #[serde(default)]
    off: bool,
}

/// What an answer changes for the notes on screen.
pub enum Answer {
    Nothing,
    /// The notes may be answered now: read the skills again.
    Stale,
    Usable(BTreeSet<String>),
    Refused(String),
}

/// The calls the chat's notes make. The button's answer first asks which skills are off, so
/// that only the wanted names leave the list.
#[derive(Debug, Default)]
pub struct SkillCalls {
    pub asks: Vec<Vec<Gap>>,
    reading: Vec<(PortCommandId, ProjectId, Vec<Gap>)>,
    calls: Vec<(&'static str, Value)>,
    acting: Vec<PortCommandId>,
    listing: Option<PortCommandId>,
}

impl SkillCalls {
    pub fn pump(
        &mut self,
        port: &mut dyn AgentPort,
        person: forge_core::ipc::PersonTarget,
        stale: bool,
    ) {
        let Some(project) = person.project else {
            return;
        };
        for gaps in std::mem::take(&mut self.asks) {
            let id = port.read("settings", json!({}), person);
            self.reading.push((id, project, gaps));
        }
        for (action, input) in std::mem::take(&mut self.calls) {
            self.acting.push(port.act(action, input, person));
        }
        if stale {
            self.listing = Some(port.read("skills", json!({"project": project.0}), person));
        }
    }

    pub fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) -> Answer {
        if let Some(at) = self.reading.iter().position(|(read, ..)| *read == id) {
            let (_, project, gaps) = self.reading.remove(at);
            let view = match result {
                Ok(PortOutcome::Read { outcome, .. }) => decode_view(outcome),
                Ok(_) => return Answer::Nothing,
                Err(why) => Err(why.clone()),
            };
            return match view {
                Ok(view) => {
                    let calls = turn_on_calls(&gaps, &off_in(&view), project);
                    if calls.is_empty() {
                        return Answer::Stale;
                    }
                    self.calls.extend(calls);
                    Answer::Nothing
                }
                Err(why) => Answer::Refused(why),
            };
        }
        if let Some(at) = self.acting.iter().position(|act| *act == id) {
            self.acting.remove(at);
            return match result {
                Ok(_) => Answer::Stale,
                Err(why) => Answer::Refused(why.clone()),
            };
        }
        if self.listing == Some(id) {
            self.listing = None;
            if let Ok(PortOutcome::Read { outcome, .. }) = result
                && let Ok(offered) = decode_view::<Offered>(outcome)
            {
                let usable = offered.skills.into_iter().filter(|skill| !skill.off);
                return Answer::Usable(usable.map(|skill| skill.name).collect());
            }
        }
        Answer::Nothing
    }
}

/// One agent that started short of a skill, as the chat shows it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MissingNote {
    #[serde(rename = "name")]
    pub agent: String,
    pub missing: Vec<Gap>,
    #[serde(skip)]
    pub done: bool,
    #[serde(skip)]
    pub asked: bool,
    #[serde(skip)]
    pub problem: Option<String>,
}

impl MissingNote {
    fn can_turn_on(&self) -> bool {
        self.missing.iter().any(|gap| gap.why != Why::Gone)
    }

    /// `usable` holds the names the project offers now.
    pub fn refresh(&mut self, usable: &BTreeSet<String>) {
        self.done = self.can_turn_on()
            && self
                .missing
                .iter()
                .filter(|gap| gap.why != Why::Gone)
                .all(|gap| usable.contains(&gap.name));
        if self.done {
            self.problem = None;
        }
        self.asked = false;
    }

    fn names(&self, gone: bool) -> String {
        let names: Vec<&str> = self
            .missing
            .iter()
            .filter(|gap| gone || gap.why != Why::Gone)
            .map(|gap| gap.name.as_str())
            .collect();
        match names.split_last() {
            None => String::new(),
            Some((last, [])) => (*last).to_owned(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        }
    }

    pub fn title(&self) -> String {
        match self.missing.as_slice() {
            [one] => format!("{} started without {}", self.agent, one.name),
            many => format!("{} started without {} skills", self.agent, many.len()),
        }
    }

    pub fn why(&self) -> String {
        match self.missing.as_slice() {
            [one] => match (one.why, one.pack_label()) {
                (Why::Off, _) => format!("{} is off in this project.", one.name),
                (Why::PackOff, Some(pack)) if one.also_off => format!(
                    "{}, from the {pack} pack. The pack and the skill are off in this project.",
                    one.name
                ),
                (Why::PackOff, Some(pack)) => format!(
                    "{}, from the {pack} pack, which is off in this project.",
                    one.name
                ),
                (Why::PackOff, None) => format!("The pack of {} is off.", one.name),
                (Why::Gone, _) => format!("{} is not installed.", one.name),
            },
            many => {
                let gone = many.iter().all(|gap| gap.why == Why::Gone);
                let how = if gone {
                    "installed"
                } else {
                    "on in this project"
                };
                format!("{} are not {how}.", self.names(true))
            }
        }
    }

    fn done_line(&self) -> String {
        let turned = self.missing.iter().filter(|gap| gap.why != Why::Gone);
        let (verb, them) = if turned.count() > 1 {
            ("are", "them")
        } else {
            ("is", "it")
        };
        format!(
            "{} {verb} on in this project now. {} has {them} from its next start.",
            self.names(false),
            self.agent
        )
    }
}

/// Returns the skills to turn on when the button is pressed.
pub(crate) fn missing_block(
    ui: &mut Ui,
    theme: &Theme,
    note: &MissingNote,
    index: usize,
) -> Option<Vec<Gap>> {
    let c = theme.colors;
    let icon = theme.sizes.icon_inline;
    let gap = theme.space.s12;
    if note.done {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            let (cell, _) = ui.allocate_exact_size(vec2(icon, icon), Sense::hover());
            icons::CHECK.paint(ui, cell, c.ok);
            ui.add(
                egui::Label::new(
                    RichText::new(note.done_line())
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                )
                .wrap(),
            );
        });
        return None;
    }
    let mut pressed = false;
    card_frame(theme, None)
        .inner_margin(Margin::symmetric(
            theme.space.s14 as i8,
            theme.space.s12 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(gap, theme.space.s2);
            ui.horizontal_top(|ui| {
                let (cell, _) = ui.allocate_exact_size(
                    vec2(icon, theme.text.card_title * theme.text.line),
                    Sense::hover(),
                );
                icons::WARNING.paint(
                    ui,
                    Rect::from_center_size(cell.center(), vec2(icon, icon)),
                    c.warn,
                );
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(note.title())
                                .font(font_semibold(theme.text.card_title))
                                .color(c.text),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(note.why())
                                .font(font_regular(theme.text.dense))
                                .color(c.text_muted),
                        )
                        .wrap(),
                    );
                    if let Some(problem) = &note.problem {
                        ui.label(
                            RichText::new(problem)
                                .font(font_regular(theme.text.small))
                                .color(c.error),
                        );
                    }
                    if !note.can_turn_on() {
                        return;
                    }
                    ui.add_space(theme.space.s8);
                    ui.horizontal(|ui| {
                        let label = if note.missing.len() > 1 {
                            "Turn them on here"
                        } else {
                            "Turn it on here"
                        };
                        let id = format!("transcript.skills.on:{index}");
                        let named = format!("{label}: {}", note.names(false));
                        pressed = Btn::new(&id, label)
                            .named(&named)
                            .primary()
                            .protected()
                            .action("settings.set")
                            .off(note.asked.then_some("Waiting for the answer"))
                            .clicked(ui, theme);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new("Asked once for this project")
                                    .font(font_medium(theme.text.small))
                                    .color(c.text_muted),
                            );
                        });
                    });
                });
            });
        });
    pressed.then(|| note.missing.clone())
}

pub(crate) fn estimate_missing(note: &MissingNote, theme: &Theme) -> f32 {
    let line = theme.text.dense * theme.text.line;
    if note.done {
        return line;
    }
    let buttons = if note.can_turn_on() {
        theme.sizes.button + theme.space.s8
    } else {
        0.0
    };
    theme.text.card_title * theme.text.line + line + buttons + 2.0 * theme.space.s12 + 2.0
}
