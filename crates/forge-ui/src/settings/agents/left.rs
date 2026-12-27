//! The pair as a team: its picker or name, the lead, the agents joined to it, and how many
//! may run at once.

use egui::{
    Align, Align2, CursorIcon, Layout, Rect, Response, RichText, ScrollArea, Sense, Stroke, Ui,
    UiBuilder, pos2, vec2,
};
use forge_core::ipc::EngineInfo;

use super::model::{BUILT_IN, LABEL_MAX, MAX_AGENTS, MAX_HEADS, MIN_HEADS, Spec};
use super::widgets::{self, Card, Item};
use super::{Act, ListFor, Panel, State};
use crate::composer::agent_picker::engine_dot;
use crate::drive::mark::{AgentControl, scroll_bars};
use crate::icons;
use crate::settings::kit::{self, Btn, TextBox};
use crate::theme::{Theme, font_regular, font_semibold};
use crate::transcript::missing::{Why, gap_words};

const BUILT_IN_PAIR: &str = "Built in, so it can't be changed here";

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    state: &mut State,
    rect: Rect,
    acts: &mut Vec<Act>,
) {
    let mut column = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    let ui = &mut column;
    ui.spacing_mut().item_spacing.y = theme.space.s8;
    banners(ui, theme, state, acts);
    if !state.listed {
        let text = if state.read_errors.is_empty() {
            "Loading the pairs…"
        } else {
            "The pairs could not be read."
        };
        kit::muted(ui, theme, text);
        return;
    }
    if state.shown().is_none() {
        kit::muted(ui, theme, "No pairs yet. New pair makes the first one.");
        restore(ui, theme, state, acts);
        return;
    }
    if state.fresh.is_some() || state.rename.is_some() {
        name_field(ui, theme, state, acts);
    } else {
        picker(ui, theme, state, acts);
    }
    let built_in = state.shown().is_some_and(|pair| pair.built_in);
    if built_in {
        built_in_line(ui, theme, acts);
    }
    ui.add_space(theme.space.s8);
    let bottom = theme.sizes.stepper + theme.space.s14;
    let height = (ui.available_height() - bottom).max(theme.sizes.agent_card * 2.0);
    widgets::gutter(ui, theme, |ui, width| {
        let out = ScrollArea::vertical()
            .id_salt("pairs.team")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(width);
                team(ui, theme, engines, state, acts);
            });
        scroll_bars(ui, out.id);
    });
    let foot = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - theme.sizes.stepper),
        rect.max,
    );
    footer(ui, theme, state, foot, acts);
}

fn banners(ui: &mut Ui, theme: &Theme, state: &State, acts: &mut Vec<Act>) {
    if !state.read_errors.is_empty() {
        let why: Vec<&str> = state.read_errors.values().map(String::as_str).collect();
        if kit::banner(
            ui,
            theme,
            &format!("Could not read agents and pairs: {}", why.join(" ")),
            Some(("pairs.reads.retry", "Try again")),
        ) {
            acts.push(Act::Retry);
        }
    }
    if let Some(error) = &state.pair_error {
        kit::banner(ui, theme, error, None);
    }
}

/// Why nothing here can be changed, and the way to a pair that can.
fn built_in_line(ui: &mut Ui, theme: &Theme, acts: &mut Vec<Act>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        // So that the words stand level with the button after them.
        ui.set_row_height(theme.sizes.pill);
        ui.label(
            RichText::new("Built into Forge. Copy it to change it.")
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_muted),
        );
        if Btn::new("pairs.copy", "Make a copy")
            .height(theme.sizes.pill)
            .clicked(ui, theme)
        {
            acts.push(Act::CopyPair);
        }
    });
}

fn restore(ui: &mut Ui, theme: &Theme, state: &State, acts: &mut Vec<Act>) {
    if state.built_in_missing()
        && Btn::new("pairs.restore", "Restore built-in pairs")
            .action("pair.restore")
            .protected()
            .clicked(ui, theme)
    {
        acts.push(Act::RestorePairs);
    }
}

fn name_field(ui: &mut Ui, theme: &Theme, state: &mut State, acts: &mut Vec<Act>) {
    let width = theme.sizes.pair_picker.min(ui.available_width());
    if let Some(label) = &mut state.rename {
        ui.horizontal(|ui| {
            let field = TextBox::new("pairs.name", "Pair name")
                .hint("Name the pair")
                .width(width)
                .protected()
                .show(ui, theme, label);
            let off = label.trim().is_empty().then_some("Name the pair first.");
            let off = off
                .or((label.chars().count() > LABEL_MAX)
                    .then_some("Keep the name to 60 characters."));
            if kit::entered(&field) && off.is_none() {
                acts.push(Act::RenameDone);
            }
            if Btn::new("pairs.rename_save", "Rename")
                .primary()
                .off(off)
                .action("pair.save")
                .protected()
                .clicked(ui, theme)
            {
                acts.push(Act::RenameDone);
            }
            if Btn::new("pairs.rename_cancel", "Cancel").clicked(ui, theme) {
                acts.push(Act::RenameCancel);
            }
        });
        return;
    }
    if let Some(pair) = &mut state.fresh {
        let field = TextBox::new("pairs.name", "Pair name")
            .hint("Name the pair")
            .width(width)
            .protected()
            .show(ui, theme, &mut pair.label);
        if kit::entered(&field) && pair.why_not().is_none() {
            acts.push(Act::SaveNew);
        }
    }
}

fn picker(ui: &mut Ui, theme: &Theme, state: &State, acts: &mut Vec<Act>) {
    let c = theme.colors;
    let Some(pair) = state.shown() else {
        return;
    };
    let width = theme.sizes.pair_picker.min(ui.available_width());
    let height = theme.sizes.input + theme.space.s4;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let look = kit::face(theme, kit::Tone::Plain, Some(kit::interaction(&response)));
    kit::paint_face(ui.painter(), theme, rect, look);
    let side = theme.sizes.icon_small + 1.0;
    let mut right = rect.right() - theme.space.s12;
    icons::CHEVRON_DOWN.paint(
        ui,
        Rect::from_center_size(pos2(right - side / 2.0, rect.center().y), vec2(side, side)),
        c.text_muted,
    );
    right -= side + theme.space.s10;
    if state.default.as_deref() == Some(pair.id.as_str()) {
        let font = font_regular(theme.text.small);
        ui.painter().text(
            pos2(right, rect.center().y),
            Align2::RIGHT_CENTER,
            "default",
            font.clone(),
            c.text_muted,
        );
        right -= kit::text_width(ui, "default", font) + theme.space.s10;
    }
    let left = rect.left() + theme.space.s12;
    let name = kit::elided(
        ui,
        &pair.label,
        font_semibold(theme.text.session_title),
        c.text,
        (right - left).max(0.0),
    );
    ui.painter().galley(
        pos2(left, rect.center().y - name.size().y / 2.0),
        name,
        c.text,
    );
    AgentControl::button("pairs.pick", &pair.label).attach(ui, &response);
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    pick_menu(theme, &response, width, state, acts);
}

fn pick_menu(theme: &Theme, response: &Response, width: f32, state: &State, acts: &mut Vec<Act>) {
    widgets::menu(theme, response, width, |ui| {
        widgets::menu_list(
            ui,
            theme,
            "pairs.pick.list",
            state.pairs.len(),
            |ui, index| {
                let Some(pair) = state.pairs.get(index) else {
                    return;
                };
                let id = format!("pairs.pick.{}", pair.id);
                let mut item = Item::new(&id, &pair.label);
                item.checked = state.current.as_deref() == Some(pair.id.as_str());
                if state.default.as_deref() == Some(pair.id.as_str()) {
                    item.note = "default";
                }
                if item.show(ui, theme) {
                    acts.push(Act::PickPair(pair.id.clone()));
                }
            },
        );
        if state.built_in_missing() {
            widgets::menu_line(ui, theme);
            let mut item = Item::new("pairs.restore", "Restore built-in pairs");
            item.protected = true;
            item.action = Some("pair.restore");
            if item.show(ui, theme) {
                acts.push(Act::RestorePairs);
            }
        }
    });
}

/// What a card says about one agent of the pair.
struct Told {
    name: String,
    sub: String,
    warning: Option<String>,
}

fn told(state: &State, id: &str) -> Told {
    let Some(agent) = state.agent(id) else {
        let sub = if state.project().is_none() {
            "Open a project to see this agent"
        } else if state.found.contains_key(id) {
            "This agent is gone. Take it out or swap it."
        } else {
            "Loading…"
        };
        return Told {
            name: id.to_owned(),
            sub: sub.to_owned(),
            warning: None,
        };
    };
    let listed = agent.skills.as_ref().map(Vec::len);
    let gaps = state.gaps_of(id, false, agent);
    let mut sub = agent.purpose.clone();
    if agent.at == BUILT_IN {
        sub.push_str(" \u{b7} built in");
    }
    let skills = listed.map(|count| match count {
        1 => "1 skill".to_owned(),
        count => format!("{count} skills"),
    });
    let warning = match (&skills, &*gaps) {
        (Some(skills), []) => {
            sub.push_str(&format!(" \u{b7} {skills}"));
            None
        }
        (Some(skills), gaps) => {
            let verb = if gaps.len() == 1 { "is" } else { "are" };
            let how = if gaps.iter().any(|gap| gap.why == Why::Gone) {
                "missing here".to_owned()
            } else {
                gap_words(Why::Off, state.project_word())
            };
            Some(format!("{skills}, {} {verb} {how}", gaps.len()))
        }
        (None, _) => None,
    };
    Told {
        name: agent.name.clone(),
        sub,
        warning,
    }
}

fn dot_of(theme: &Theme, spec: &Spec) -> egui::Color32 {
    spec.engine_kind().map_or(theme.colors.dot_idle, |kind| {
        engine_dot(&theme.colors, kind)
    })
}

fn team(ui: &mut Ui, theme: &Theme, engines: &[EngineInfo], state: &State, acts: &mut Vec<Act>) {
    let Some(pair) = state.shown() else {
        return;
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    let open_agent = match &state.panel {
        Panel::Agent(editor) => Some(editor.id.as_str()),
        Panel::List { swapping, .. } => swapping.as_deref(),
        Panel::Closed | Panel::Lead { .. } => None,
    };
    let lead = widgets::card(
        ui,
        theme,
        &Card {
            id: "pairs.lead",
            name: "Lead",
            sub: "Plans, splits the work, checks it and merges",
            warning: None,
            dot: dot_of(theme, &pair.lead),
            engine: &pair.lead.words(engines),
            selected: matches!(state.panel, Panel::Lead { .. }),
        },
    );
    if lead.clicked() {
        acts.push(Act::OpenLead);
    }
    let indent = theme.sizes.tree_indent;
    let gap = theme.space.s10;
    let elbow = theme.sizes.agent_card / 2.0;
    let child = |ui: &mut Ui, add: &mut dyn FnMut(&mut Ui) -> Rect| -> Rect {
        ui.add_space(gap);
        ui.horizontal_top(|ui| {
            ui.add_space(indent);
            ui.vertical(|ui| add(ui)).inner
        })
        .inner
    };
    let mut branches = Vec::new();
    for (id, spec) in &state.ordered(pair) {
        let said = told(state, id);
        let control = format!("pairs.agent.{id}");
        let at = child(ui, &mut |ui| {
            let card = widgets::card(
                ui,
                theme,
                &Card {
                    id: &control,
                    name: &said.name,
                    sub: &said.sub,
                    warning: said.warning.as_deref(),
                    dot: dot_of(theme, spec),
                    engine: &spec.words(engines),
                    selected: open_agent == Some(id.as_str()),
                },
            );
            if card.clicked() {
                acts.push(Act::OpenAgent(id.clone()));
            }
            card.rect
        });
        branches.push(at.top() + elbow);
    }
    let adding = matches!(
        state.panel,
        Panel::List {
            what: ListFor::Add,
            ..
        }
    );
    // A built-in pair is copied first, so that the agent has somewhere to go.
    let off = (pair.agents.len() >= MAX_AGENTS).then_some("A pair holds 6 agents at most");
    let row = child(ui, &mut |ui| {
        let row = widgets::add_row(ui, theme, adding, off);
        if row.clicked() {
            acts.push(if pair.built_in {
                Act::CopyToAdd
            } else {
                Act::OpenAdd
            });
        }
        row.rect
    });
    branches.push(row.center().y);
    let trunk = lead.rect.left() + theme.sizes.tree_trunk;
    let ink = Stroke::new(1.0, theme.colors.text_disabled);
    if let Some(&last) = branches.last() {
        ui.painter().vline(trunk, lead.rect.bottom()..=last, ink);
    }
    for y in branches {
        ui.painter()
            .hline(trunk..=lead.rect.left() + indent, y, ink);
    }
    if state.fresh.is_some()
        && let Some(why) = pair.why_not()
    {
        ui.add_space(theme.space.s14);
        ui.horizontal(|ui| {
            ui.add_space(indent);
            ui.add(
                egui::Label::new(
                    RichText::new(why)
                        .font(font_regular(theme.text.dense))
                        .color(theme.colors.text_muted),
                )
                .wrap(),
            );
        });
    }
}

fn footer(ui: &mut Ui, theme: &Theme, state: &State, rect: Rect, acts: &mut Vec<Act>) {
    let Some(pair) = state.shown() else {
        return;
    };
    let c = theme.colors;
    let side = theme.sizes.stepper;
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui = &mut row;
    ui.spacing_mut().item_spacing.x = theme.space.s8;
    ui.label(
        RichText::new("At once, at most")
            .font(font_regular(theme.text.button))
            .color(c.text_2),
    );
    let built_in = pair.built_in.then_some(BUILT_IN_PAIR);
    let less = built_in.or((pair.max <= MIN_HEADS).then_some("At least 1"));
    if widgets::square("pairs.heads.less", "One fewer at once", icons::MINUS, side)
        .off(less)
        .action("pair.save")
        .protected()
        .clicked(ui, theme)
    {
        acts.push(Act::AtMost(pair.max.saturating_sub(1).max(MIN_HEADS)));
    }
    let (count, _) = ui.allocate_exact_size(vec2(theme.space.s18, side), Sense::hover());
    ui.painter().text(
        count.center(),
        Align2::CENTER_CENTER,
        pair.max.to_string(),
        font_semibold(theme.text.base),
        c.text,
    );
    AgentControl::info("pairs.heads", format!("At once, at most {}", pair.max)).attach(
        ui,
        &ui.interact(count, ui.scope_id().with("pairs.heads"), Sense::hover()),
    );
    let more = built_in.or((pair.max >= MAX_HEADS).then_some("At most 8"));
    if widgets::square("pairs.heads.more", "One more at once", icons::PLUS, side)
        .off(more)
        .action("pair.save")
        .protected()
        .clicked(ui, theme)
    {
        acts.push(Act::AtMost((pair.max + 1).min(MAX_HEADS)));
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if state.fresh.is_some() {
            let off = pair
                .why_not()
                .or(state.saving_new_pair().then_some("Saving…"));
            if Btn::new("pairs.save", "Save pair")
                .primary()
                .height(theme.sizes.button)
                .off(off)
                .action("pair.save")
                .protected()
                .clicked(ui, theme)
            {
                acts.push(Act::SaveNew);
            }
            if Btn::new("pairs.cancel", "Cancel").clicked(ui, theme) {
                acts.push(Act::CancelNew);
            }
        } else {
            let more = widgets::square(
                "pairs.menu",
                "More: rename, copy, make default, remove",
                icons::MORE,
                side,
            )
            .show(ui, theme);
            let width = theme.sizes.pair_picker - theme.space.s22 * 2.0;
            widgets::menu(theme, &more, width, |ui| {
                pair_menu(ui, theme, state, acts);
            });
        }
    });
}

fn pair_menu(ui: &mut Ui, theme: &Theme, state: &State, acts: &mut Vec<Act>) {
    let Some(pair) = state.shown() else {
        return;
    };
    let mut rename = Item::new("pairs.rename", "Rename");
    rename.off = pair.built_in.then_some(BUILT_IN_PAIR);
    if rename.show(ui, theme) {
        acts.push(Act::Rename);
    }
    if Item::new("pairs.duplicate", "Copy").show(ui, theme) {
        acts.push(Act::CopyPair);
    }
    let mut default = Item::new("pairs.default", "Make default");
    default.off =
        (state.default.as_deref() == Some(pair.id.as_str())).then_some("Already the default");
    default.action = Some("settings.set");
    if default.show(ui, theme) {
        acts.push(Act::MakeDefault);
    }
    widgets::menu_line(ui, theme);
    let mut remove = Item::new("pairs.remove", "Remove");
    remove.protected = true;
    remove.action = Some("pair.remove");
    if remove.show(ui, theme) {
        acts.push(Act::AskRemovePair);
    }
}
