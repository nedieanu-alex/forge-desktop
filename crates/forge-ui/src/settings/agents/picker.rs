//! The window where an agent's skills are chosen: everything on in the project, or a list.

use std::collections::BTreeSet;

use egui::{
    Align, Align2, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Ui, UiBuilder, pos2, vec2,
};

use super::model::{Agent, PROJECT, SKILLS_MAX};
use super::widgets;
use super::{Act, State};
use crate::drive::mark::{AgentControl, scroll_bars};
use crate::icons;
use crate::popups;
use crate::settings::kit::{self, Btn, Seg};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::transcript::missing::{Why, gap_words};

/// How many of a pack's skills show before the rest are asked for.
const FIRST: usize = 5;
/// The id of the group of chosen skills that are nowhere to be found.
const LOST: &str = "?lost";
const YOURS_GROUP: &str = "?yours";
const PROJECT_GROUP: &str = "?project";
const NO_SKILLS: &str = "No skills yet. Settings › Skills adds them.";
const NO_MATCH: &str = "No skill matches.";
const EVERY: &str = "It has every skill that is on";
const TOO_MANY: &str = "An agent lists no more skills than this";

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Group {
        id: String,
        title: String,
        note: String,
        /// Every name of the group, for "Choose all".
        all: Vec<String>,
        /// A pack that is off, which opens to show its skills.
        folded: Option<bool>,
    },
    Skill {
        name: String,
        description: String,
        /// What keeps it from being used here, said at the end of the row.
        note: String,
        usable: bool,
    },
    More {
        id: String,
        left: usize,
    },
    Note(&'static str),
}

#[derive(Debug)]
pub struct Picker {
    agent: String,
    only: bool,
    chosen: BTreeSet<String>,
    query: String,
    /// Packs that show every skill.
    opened: BTreeSet<String>,
    changed: u64,
    built: Option<(u64, u64, String)>,
    rows: Vec<Row>,
    tops: Vec<f32>,
}

impl Picker {
    pub fn open(agent: &Agent) -> Self {
        Picker {
            agent: agent.name.trim().to_owned(),
            only: agent.skills.is_some(),
            chosen: agent.skills.iter().flatten().cloned().collect(),
            query: String::new(),
            opened: BTreeSet::new(),
            changed: 0,
            built: None,
            rows: Vec::new(),
            tops: Vec::new(),
        }
    }

    /// Lay the rows out, when something they show changed. Returns the packs whose skills
    /// have to be asked for.
    fn build(&mut self, theme: &Theme, state: &State) -> Vec<String> {
        let mut ask = Vec::new();
        let key = (state.revision, self.changed, self.query.clone());
        if self.built.as_ref() == Some(&key) {
            return ask;
        }
        let query = key.2.trim().to_lowercase();
        let matches = |name: &str, description: &str| {
            query.is_empty()
                || name.to_lowercase().contains(&query)
                || description.to_lowercase().contains(&query)
        };
        let off_here = gap_words(Why::Off, state.project_word());
        let row = |name: &str, description: &str, off: bool| Row::Skill {
            name: name.to_owned(),
            description: description.to_owned(),
            note: if off { off_here.clone() } else { String::new() },
            usable: !off,
        };
        let header = |id: &str, title: String| Row::Group {
            id: id.to_owned(),
            title,
            note: String::new(),
            all: Vec::new(),
            folded: None,
        };
        let mut rows = Vec::new();
        for (id, title, project) in [
            (YOURS_GROUP, "Yours".to_owned(), false),
            (
                PROJECT_GROUP,
                format!("Only in {}", state.project_word()),
                true,
            ),
        ] {
            let own: Vec<Row> = state
                .skills
                .iter()
                .filter(|skill| skill.pack.is_none() && (skill.at == PROJECT) == project)
                .filter(|skill| matches(&skill.name, &skill.description))
                .map(|skill| row(&skill.name, &skill.description, skill.off))
                .collect();
            if !own.is_empty() {
                rows.push(header(id, title));
                rows.extend(own);
            }
        }
        let mut packs: Vec<_> = state.packs.iter().collect();
        packs.sort_by_key(|pack| !pack.on);
        for pack in packs {
            let open = self.opened.contains(&pack.id);
            if pack.on {
                let inside: Vec<_> = state
                    .skills
                    .iter()
                    .filter(|skill| skill.pack.as_deref() == Some(pack.id.as_str()))
                    .collect();
                let shown: Vec<_> = inside
                    .iter()
                    .filter(|skill| matches(&skill.name, &skill.description))
                    .collect();
                if shown.is_empty() {
                    continue;
                }
                rows.push(Row::Group {
                    id: pack.id.clone(),
                    title: pack.label.clone(),
                    note: skills_count(inside.len()),
                    all: inside.iter().map(|skill| skill.name.clone()).collect(),
                    folded: None,
                });
                let most = if open || !query.is_empty() {
                    shown.len()
                } else {
                    FIRST
                };
                rows.extend(
                    shown
                        .iter()
                        .take(most)
                        .map(|skill| row(&skill.name, &skill.description, skill.off)),
                );
                if shown.len() > most {
                    rows.push(Row::More {
                        id: pack.id.clone(),
                        left: shown.len() - most,
                    });
                }
                continue;
            }
            let inside = state.inside.get(&pack.id);
            let shown: Vec<Row> = inside
                .iter()
                .flat_map(|skills| skills.iter())
                .filter(|skill| matches(&skill.name, &skill.description))
                .map(|skill| Row::Skill {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    note: String::new(),
                    usable: false,
                })
                .collect();
            let found = !query.is_empty() && !shown.is_empty();
            if !query.is_empty() && !found && !pack.label.to_lowercase().contains(&query) {
                continue;
            }
            let count = inside.map_or(pack.skills as usize, Vec::len);
            rows.push(Row::Group {
                id: pack.id.clone(),
                title: pack.label.clone(),
                note: format!(
                    "{} \u{b7} {}",
                    skills_count(count),
                    gap_words(Why::PackOff, state.project_word())
                ),
                all: Vec::new(),
                folded: Some(!(open || found)),
            });
            if open || found {
                if inside.is_none() {
                    ask.push(pack.id.clone());
                    rows.push(Row::Note("Loading the pack…"));
                }
                rows.extend(shown);
            }
        }
        if state.skills_listed {
            let lost: Vec<Row> = self
                .chosen
                .iter()
                .filter(|name| !state.skills.iter().any(|skill| skill.name == **name))
                .filter(|name| state.skill_pack(name).is_none_or(|id| !state.pack_off(id)))
                .filter(|name| matches(name, ""))
                .map(|name| Row::Skill {
                    name: name.clone(),
                    description: "Saving a changed list leaves it out.".to_owned(),
                    note: gap_words(Why::Gone, state.project_word()),
                    usable: false,
                })
                .collect();
            if !lost.is_empty() {
                rows.push(header(LOST, "Not found here".to_owned()));
                rows.extend(lost);
            }
        }
        if rows.is_empty() {
            rows.push(Row::Note(if !state.skills_listed {
                "Loading the skills…"
            } else if query.is_empty() {
                NO_SKILLS
            } else {
                NO_MATCH
            }));
        }
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut top = 0.0;
        for row in &rows {
            tops.push(top);
            top += row_height(theme, row);
        }
        tops.push(top);
        self.rows = rows;
        self.tops = tops;
        self.built = Some(key);
        ask
    }

    /// `height`, or less so that the list opens on a whole last row.
    fn whole_rows(&self, height: f32) -> f32 {
        if self.tops.last().is_none_or(|total| *total <= height) {
            return height;
        }
        let fits = self.tops.partition_point(|top| *top <= height);
        self.tops
            .get(fits.saturating_sub(1))
            .copied()
            .filter(|top| *top > 0.0)
            .unwrap_or(height)
    }

    /// Whether `more` further names still fit.
    fn room_for(&self, more: usize) -> bool {
        self.chosen.len() + more <= SKILLS_MAX
    }
}

fn skills_count(count: usize) -> String {
    match count {
        1 => "1 skill".to_owned(),
        count => format!("{count} skills"),
    }
}

fn row_height(theme: &Theme, row: &Row) -> f32 {
    match row {
        Row::Group { .. } => theme.sizes.input,
        Row::Skill { .. } => theme.sizes.input + theme.space.s12,
        Row::More { .. } => theme.sizes.pill + theme.space.s2,
        Row::Note(_) => theme.sizes.input + theme.space.s12,
    }
}

/// What a click in the list asked for.
#[derive(Default)]
struct Clicks {
    ticks: Vec<(Vec<String>, bool)>,
    unfold: Option<String>,
}

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut State,
    acts: &mut Vec<Act>,
    ask: &mut Vec<String>,
) {
    let Some(mut picker) = state.picker.take() else {
        return;
    };
    ask.extend(
        picker
            .build(theme, state)
            .into_iter()
            .filter(|pack| !state.opening_packs.iter().any(|(_, sent)| sent == pack)),
    );
    kit::holds_escape(ui.ctx());
    let c = theme.colors;
    let screen = ui.ctx().input(|input| input.viewport_rect());
    let width = theme
        .sizes
        .skills_window
        .min(screen.width() - theme.space.s18 * 2.0);
    let pad = Margin::symmetric(theme.space.s18 as i8, theme.space.s14 as i8);
    // Half the window, and never so tall that the card reaches the title bar.
    let room =
        screen.height() - 2.0 * (theme.sizes.title_bar + theme.space.s10) - theme.sizes.input * 7.0;
    let list_height = (screen.height() / 2.0)
        .min(room)
        .max(theme.sizes.input * 3.0);
    let list_height = picker.whole_rows(list_height);
    let mut open = true;
    popups::modal(ui, theme, "skills_for", width, 0, |ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s12);
        Frame::new().inner_margin(pad).show(ui, |ui| {
            head(ui, theme, &picker, &mut open);
            let items = [
                ("every", "Everything on in the project"),
                ("only", "Only these"),
            ];
            let at = usize::from(picker.only);
            if let Some(picked) = Seg::new("skills_for.mode", &items, Some(at)).show(ui, theme) {
                picker.only = picked == 1;
            }
            widgets::search(
                ui,
                theme,
                "skills_for.search",
                "Find a skill",
                &mut picker.query,
            );
            list(ui, theme, &mut picker, list_height);
        });
        let (line, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, c.border);
        Frame::new().inner_margin(pad).show(ui, |ui| {
            let row = vec2(width - theme.space.s18 * 2.0, theme.sizes.button);
            ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(row.x);
                let count = if picker.only {
                    format!("{} chosen", picker.chosen.len())
                } else {
                    "Every skill that is on".to_owned()
                };
                ui.label(
                    RichText::new(count)
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Btn::new("skills_for.use", "Use these")
                        .primary()
                        .clicked(ui, theme)
                    {
                        let chosen = picker.only.then(|| picker.chosen.iter().cloned().collect());
                        acts.push(Act::SkillsChosen(chosen));
                        open = false;
                    }
                    if Btn::new("skills_for.cancel", "Cancel").clicked(ui, theme) {
                        open = false;
                    }
                });
            });
        });
    });
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        open = false;
    }
    if open {
        state.picker = Some(picker);
    }
}

fn head(ui: &mut Ui, theme: &Theme, picker: &Picker, open: &mut bool) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.set_width(ui.available_width());
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s2;
            let room = (ui.available_width() - theme.sizes.input).max(0.0);
            let name = if picker.agent.is_empty() {
                "the new agent"
            } else {
                &picker.agent
            };
            let title = kit::elided(
                ui,
                &format!("Skills for {name}"),
                font_semibold(theme.text.panel_title),
                c.text,
                room,
            );
            let (at, _) = ui.allocate_exact_size(title.size(), Sense::hover());
            ui.painter().galley(at.min, title, c.text);
            ui.label(
                RichText::new("It reads a skill only when the task needs it.")
                    .font(font_regular(theme.text.dense))
                    .color(c.text_muted),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if widgets::square(
                "skills_for.close",
                "Close",
                icons::CLOSE,
                theme.sizes.stepper,
            )
            .clicked(ui, theme)
            {
                *open = false;
            }
        });
    });
}

fn list(ui: &mut Ui, theme: &Theme, picker: &mut Picker, height: f32) {
    let total = picker.tops.last().copied().unwrap_or_default();
    let mut clicks = Clicks::default();
    widgets::gutter(ui, theme, |ui, width| {
        let out = ScrollArea::vertical()
            .id_salt("skills_for.list")
            .max_height(height)
            .auto_shrink([false, true])
            .show_viewport(ui, |ui, viewport| {
                let origin = ui.max_rect().min;
                ui.set_height(total);
                let first = picker
                    .tops
                    .partition_point(|top| *top <= viewport.min.y)
                    .saturating_sub(1);
                for (index, row) in picker.rows.iter().enumerate().skip(first) {
                    let top = picker.tops.get(index).copied().unwrap_or_default();
                    if top > viewport.max.y {
                        break;
                    }
                    let rect = Rect::from_min_size(
                        origin + vec2(0.0, top),
                        vec2(width, row_height(theme, row)),
                    );
                    draw(ui, theme, picker, row, rect, &mut clicks);
                }
            });
        scroll_bars(ui, out.id);
    });
    let touched = !clicks.ticks.is_empty() || clicks.unfold.is_some();
    for (names, on) in clicks.ticks {
        for name in names {
            if on {
                picker.chosen.insert(name);
            } else {
                picker.chosen.remove(&name);
            }
        }
    }
    if let Some(id) = clicks.unfold {
        if !picker.opened.remove(&id) {
            picker.opened.insert(id);
        }
        picker.changed += 1;
    }
    if touched {
        ui.ctx().request_repaint();
    }
}

fn draw(ui: &mut Ui, theme: &Theme, picker: &Picker, row: &Row, rect: Rect, clicks: &mut Clicks) {
    match row {
        Row::Group {
            id,
            title,
            note,
            all,
            folded,
        } => group(
            ui,
            theme,
            picker,
            (id, title, note),
            all,
            *folded,
            rect,
            clicks,
        ),
        Row::Skill {
            name,
            description,
            note,
            usable,
        } => skill(
            ui,
            theme,
            picker,
            (name, description, note),
            *usable,
            rect,
            clicks,
        ),
        Row::More { id, left } => {
            let text = format!("{left} more");
            let control = format!("skills_for.more.{id}");
            let indent = theme.space.s8 + theme.sizes.check_box + theme.space.s12;
            let at = pos2(rect.left() + indent, rect.center().y);
            if more(ui, theme, &control, &text, at) {
                clicks.unfold = Some(id.clone());
            }
        }
        Row::Note(text) => {
            ui.painter().text(
                pos2(rect.left() + theme.space.s8, rect.center().y),
                Align2::LEFT_CENTER,
                *text,
                font_regular(theme.text.dense),
                theme.colors.text_muted,
            );
        }
    }
}

/// "13 more", a quiet word that shows the rest of a pack.
fn more(ui: &mut Ui, theme: &Theme, id: &str, text: &str, at: egui::Pos2) -> bool {
    let c = theme.colors;
    let font = font_medium(theme.text.dense);
    let width = kit::text_width(ui, text, font.clone());
    let rect = Align2::LEFT_CENTER.anchor_size(at, vec2(width, theme.sizes.pill));
    let response = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let ink = if response.hovered() || response.has_focus() {
        c.text
    } else {
        c.text_2
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, ink);
    AgentControl::button(id, text).attach(ui, &response);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

#[allow(clippy::too_many_arguments)]
fn group(
    ui: &mut Ui,
    theme: &Theme,
    picker: &Picker,
    (id, title, note): (&str, &str, &str),
    all: &[String],
    folded: Option<bool>,
    rect: Rect,
    clicks: &mut Clicks,
) {
    let c = theme.colors;
    let mut right = rect.right() - theme.space.s8;
    if !all.is_empty() {
        let new = all
            .iter()
            .filter(|name| !picker.chosen.contains(*name))
            .count();
        let text = if new == 0 {
            "Choose none".to_owned()
        } else {
            format!("Choose all {}", all.len())
        };
        let off = if !picker.only {
            Some(EVERY)
        } else if !picker.room_for(new) {
            Some(TOO_MANY)
        } else {
            None
        };
        let control = format!("skills_for.all.{id}");
        let height = theme.sizes.pill;
        let button = Btn::new(&control, &text).height(height).off(off);
        let width = button.natural_width(ui, theme);
        let at = Rect::from_min_size(
            pos2(right - width, rect.center().y - height / 2.0),
            vec2(width, height),
        );
        let mut cell = ui.new_child(UiBuilder::new().max_rect(at));
        if button.clicked(&mut cell, theme) {
            clicks.ticks.push((all.to_vec(), new > 0));
        }
        right = at.left() - theme.space.s10;
    }
    let left = rect.left() + theme.space.s8;
    if let Some(folded) = folded {
        let side = theme.sizes.icon_small;
        let chevron = if folded {
            icons::CHEVRON_RIGHT
        } else {
            icons::CHEVRON_DOWN
        };
        chevron.paint(
            ui,
            Rect::from_center_size(pos2(right - side / 2.0, rect.center().y), vec2(side, side)),
            c.text_2,
        );
        right -= side + theme.space.s8;
        let control = format!("skills_for.pack.{id}");
        let response = ui.interact(rect, ui.scope_id().with(&control), Sense::click());
        AgentControl::row(&control, title)
            .selected(!folded)
            .attach(ui, &response);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            clicks.unfold = Some(id.to_owned());
        }
    }
    let name = kit::elided(
        ui,
        title,
        font_semibold(theme.text.card_title),
        c.text,
        (right - left).max(0.0),
    );
    let after = left + name.size().x + theme.space.s10;
    ui.painter().galley(
        pos2(left, rect.center().y - name.size().y / 2.0),
        name,
        c.text,
    );
    if !note.is_empty() && right > after {
        let font = font_regular(theme.text.dense);
        let note = kit::elided(ui, note, font, c.text_muted, right - after);
        ui.painter().galley(
            pos2(after, rect.center().y - note.size().y / 2.0),
            note,
            c.text_muted,
        );
    }
}

fn skill(
    ui: &mut Ui,
    theme: &Theme,
    picker: &Picker,
    (name, description, note): (&str, &str, &str),
    usable: bool,
    rect: Rect,
    clicks: &mut Clicks,
) {
    let c = theme.colors;
    let listed = picker.chosen.contains(name);
    let on = if picker.only { listed } else { usable };
    let why = if !picker.only {
        Some(EVERY)
    } else if !listed && !picker.room_for(1) {
        Some(TOO_MANY)
    } else {
        None
    };
    let sense = if why.is_none() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(("skills_for.skill", name)), sense);
    if why.is_none() && (response.hovered() || response.has_focus()) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
    }
    let side = theme.sizes.check_box;
    let boxed = Rect::from_min_size(
        pos2(rect.left() + theme.space.s8, rect.center().y - side / 2.0),
        vec2(side, side),
    );
    kit::paint_check(ui, theme, boxed, on, why.is_none(), &response);
    let mut right = rect.right() - theme.space.s8;
    if !note.is_empty() {
        let font = font_regular(theme.text.small);
        let width = kit::text_width(ui, note, font.clone());
        ui.painter().text(
            pos2(right, rect.center().y),
            Align2::RIGHT_CENTER,
            note,
            font,
            c.warn,
        );
        right -= width + theme.space.s12;
    }
    let left = boxed.right() + theme.space.s12;
    let room = (right - left).max(0.0);
    let name_h = widgets::line(theme, theme.text.card_title);
    let sub_h = if description.is_empty() {
        0.0
    } else {
        widgets::line(theme, theme.text.dense)
    };
    let top = rect.center().y - (name_h + sub_h) / 2.0;
    widgets::text_at(
        ui,
        pos2(left, top),
        name,
        font_medium(theme.text.card_title),
        c.text,
        room,
    );
    if !description.is_empty() {
        widgets::text_at(
            ui,
            pos2(left, top + name_h),
            description,
            font_regular(theme.text.dense),
            c.text_muted,
            room,
        );
    }
    let id = format!("skills_for.skill.{name}");
    let mut control = AgentControl::checkbox(&id, name).selected(on);
    if let Some(reason) = why {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    let response = match why {
        Some(_) => response,
        None => response.on_hover_cursor(CursorIcon::PointingHand),
    };
    if why.is_none() && response.clicked() {
        clicks.ticks.push((vec![name.to_owned()], !listed));
    }
}
