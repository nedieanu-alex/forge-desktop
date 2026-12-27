//! The panel beside the team: the chosen agent or the lead.

use egui::epaint::StrokeKind;
use egui::{
    Align, CornerRadius, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2,
    vec2,
};
use forge_core::ipc::EngineInfo;

use super::model::{Agent, PACK, PROJECT, YOURS};
use super::widgets::{self, Item};
use super::{Act, Editor, Notice, Panel, State, lists, read_only_words};
use crate::drive::mark::{AgentControl, scroll_bars};
use crate::icons;
use crate::settings::kit::{self, Btn, Check, Seg, TextBox};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::transcript::missing::{Gap, Why, gap_words};

const MODES: [(&str, &str); 3] = [("build", "Build"), ("plan", "Plan"), ("ask", "Ask")];
const PROMPT_HEIGHT_ROWS: f32 = 6.0;
/// How much taller than it is wide the panel has to be to give its parts the board's room.
const ROOMY: f32 = 1.45;

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    state: &mut State,
    rect: Rect,
    cover: bool,
    acts: &mut Vec<Act>,
) {
    // With no pair on the page there is nothing to choose from: no empty box.
    if matches!(state.panel, Panel::Closed) && state.shown().is_none() {
        return;
    }
    let c = theme.colors;
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.bg,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(theme.space.s16);
    let mut panel_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    let ui = &mut panel_ui;
    ui.set_clip_rect(rect);
    ui.spacing_mut().item_spacing.y = theme.space.s10;
    let mut taken = std::mem::take(&mut state.panel);
    match &mut taken {
        Panel::Closed => {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Choose the lead or an agent to see it here.")
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
            });
        }
        Panel::Lead { spec, base } => lead(ui, theme, engines, state, spec, base, cover, acts),
        Panel::Agent(editor) => agent(ui, theme, engines, state, editor, cover, acts),
        Panel::List { what, swapping } => {
            lists::show(ui, theme, state, *what, swapping.as_deref(), cover, acts);
        }
    }
    state.panel = taken;
}

/// The title row: a back arrow where the panel covers the team, the name and what it is, and
/// the buttons on the right.
#[allow(clippy::too_many_arguments)]
pub fn head(
    ui: &mut Ui,
    theme: &Theme,
    title: &str,
    sub: &str,
    cover: bool,
    closable: bool,
    reserve: f32,
    acts: &mut Vec<Act>,
    buttons: impl FnOnce(&mut Ui, &mut Vec<Act>),
) {
    let c = theme.colors;
    let side = theme.sizes.pill;
    let title_h = widgets::line(theme, theme.text.panel_title);
    let height = if sub.is_empty() {
        title_h.max(side)
    } else {
        title_h + widgets::line(theme, theme.text.dense)
    };
    let room = ui.available_width() - reserve - theme.space.s8;
    // A line too long to stand beside the buttons goes under them, across the panel.
    let under = reserve > 0.0 && kit::text_width(ui, sub, font_regular(theme.text.dense)) > room;
    let line = widgets::line(theme, theme.text.dense);
    let height = if under {
        title_h.max(side) + line
    } else {
        height
    };
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let beside = if under {
        Rect::from_min_size(row.min, vec2(row.width(), title_h.max(side)))
    } else {
        row
    };
    let mut left = row.left();
    let mut back = ui.new_child(
        UiBuilder::new()
            .max_rect(beside)
            .layout(Layout::left_to_right(Align::Center)),
    );
    if cover {
        if widgets::square("agents.back", "Back to the team", icons::BACK, side)
            .clicked(&mut back, theme)
        {
            acts.push(Act::Close);
        }
        left += side + theme.space.s10;
    }
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(beside)
            .layout(Layout::right_to_left(Align::Center)),
    );
    right.spacing_mut().item_spacing.x = theme.space.s6;
    if closable
        && !cover
        && widgets::square("agents.close", "Close", icons::CLOSE, side).clicked(&mut right, theme)
    {
        acts.push(Act::Close);
    }
    buttons(&mut right, acts);
    let edge = right.min_rect().left() - theme.space.s8;
    let width = (edge - left).max(0.0);
    let top = if under {
        beside.center().y - title_h / 2.0
    } else {
        row.center().y - height / 2.0
    };
    let name_at = if sub.is_empty() {
        row.center().y - title_h / 2.0
    } else {
        top
    };
    widgets::text_at(
        ui,
        pos2(left, name_at),
        title,
        font_semibold(theme.text.panel_title),
        c.text,
        width,
    );
    if sub.is_empty() {
        return;
    }
    let (at, width) = if under {
        (pos2(row.left(), beside.bottom()), row.width())
    } else {
        (pos2(left, top + title_h), width)
    };
    let font = font_regular(theme.text.dense);
    let galley = kit::elided(ui, sub, font, c.text_muted, width);
    let cut = galley.elided;
    let place = Rect::from_min_size(at, galley.size());
    ui.painter().galley(at, galley, c.text_muted);
    if cut {
        ui.interact(place, ui.scope_id().with("agents.about"), Sense::hover())
            .on_hover_text(sub);
    }
}

/// A section's title, with a quiet word after it.
fn section(ui: &mut Ui, theme: &Theme, title: &str, quiet: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        ui.label(
            RichText::new(title)
                .font(font_semibold(theme.text.card_title))
                .color(theme.colors.text),
        );
        if !quiet.is_empty() {
            ui.label(
                RichText::new(quiet)
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text_muted),
            );
        }
    });
}

fn divider(ui: &mut Ui, theme: &Theme) {
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0.0, theme.colors.border);
}

fn muted(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_muted),
        )
        .wrap(),
    );
}

/// The room for the scrolling part, above a footer of one row of buttons.
fn middle(ui: &mut Ui, theme: &Theme, salt: &str, add: impl FnOnce(&mut Ui)) -> Rect {
    let footer = theme.sizes.button + theme.space.s10;
    let area = ui.available_rect_before_wrap();
    let height = (area.height() - footer).max(0.0);
    widgets::gutter(ui, theme, |ui, width| {
        let out = ScrollArea::vertical()
            .id_salt(salt)
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(width);
                ui.spacing_mut().item_spacing.y = theme.space.s10;
                add(ui);
            });
        scroll_bars(ui, out.id);
    });
    Rect::from_min_max(
        pos2(area.left(), area.bottom() - theme.sizes.button),
        area.max,
    )
}

fn row_of_buttons(ui: &mut Ui, theme: &Theme, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = theme.space.s8;
    add(&mut row);
}

#[allow(clippy::too_many_arguments)]
fn lead(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    state: &State,
    spec: &mut super::Spec,
    base: &super::Spec,
    cover: bool,
    acts: &mut Vec<Act>,
) {
    let Some(pair) = state.shown() else {
        return;
    };
    let sub = if state.fresh.is_some() {
        "In the new pair".to_owned()
    } else {
        format!("In {}", pair.label)
    };
    head(ui, theme, "Lead", &sub, cover, true, 0.0, acts, |_, _| {});
    notices(ui, theme, state, cover, state.notice.as_ref(), acts);
    let off = pair
        .built_in
        .then_some("Built in, so it can't be changed here");
    section(ui, theme, "In this pair", "");
    widgets::places(ui, theme, engines, "pairs.lead", spec, off);
    divider(ui, theme);
    muted(
        ui,
        theme,
        "The lead plans, splits the work, checks it and merges. It starts only the agents of this pair.",
    );
    let foot = Rect::from_min_max(
        pos2(
            ui.min_rect().left(),
            ui.max_rect().bottom() - theme.sizes.button,
        ),
        ui.max_rect().max,
    );
    row_of_buttons(ui, theme, foot, |ui| {
        let off = off
            .or(state.placing.is_some().then_some("Saving…"))
            .or((spec == base).then_some("Nothing to save"));
        if Btn::new("pairs.lead.save", "Save")
            .primary()
            .off(off)
            .action("pair.save")
            .protected()
            .clicked(ui, theme)
        {
            acts.push(Act::SaveLead);
        }
    });
}

/// `Yours, in every project · also in Night crew`
fn about(state: &State, editor: &Editor, agent: &Agent) -> String {
    let scope = match agent.at.as_str() {
        YOURS => "Yours, in every project".to_owned(),
        PROJECT => format!("Only in {}", state.word_of(editor)),
        PACK => format!(
            "From the {} pack",
            state.pack_label(agent.pack.as_deref().unwrap_or_default())
        ),
        _ => "Built into Forge".to_owned(),
    };
    if editor.is_new() {
        return scope;
    }
    let placed = editor.spec.is_some() && state.fresh.is_none();
    let shown = state.shown().map(|pair| pair.id.as_str());
    let others: Vec<&str> = state
        .pairs_with(&agent.id)
        .filter(|pair| !placed || Some(pair.id.as_str()) != shown)
        .map(|pair| pair.label.as_str())
        .collect();
    let among = match others.split_last() {
        None if placed => return scope,
        None => "in no pair".to_owned(),
        Some((last, rest)) => {
            let also = if placed { "also in" } else { "in" };
            match rest.is_empty() {
                true => format!("{also} {last}"),
                false => format!("{also} {} and {last}", rest.join(", ")),
            }
        }
    };
    format!("{scope} \u{b7} {among}")
}

fn agent(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    state: &State,
    editor: &mut Editor,
    cover: bool,
    acts: &mut Vec<Act>,
) {
    let Some(draft) = editor.draft.clone() else {
        unread(ui, theme, state, editor, cover, acts);
        return;
    };
    let pair = state.shown();
    let built_in_pair = pair.is_some_and(|pair| pair.built_in);
    let placed = editor.spec.is_some();
    let in_saved_pair = placed && editor.adding.is_none();
    let title = if editor.is_new() && draft.name.trim().is_empty() {
        "New agent".to_owned()
    } else {
        draft.name.clone()
    };
    let sub = about(state, editor, &draft);
    let built_off = built_in_pair.then_some("The pair is built in");
    place_head(ui, theme, state, &title, &sub, cover, in_saved_pair, acts);
    notices(ui, theme, state, cover, state.notice.as_ref(), acts);
    if editor.is_new() {
        let asked = (state.revision, draft.name.clone());
        if editor.clash.checked.as_ref() != Some(&asked) {
            editor.clash.why = state.name_clash(&asked.1);
            editor.clash.checked = Some(asked);
        }
    }
    let clash = editor.clash.why.filter(|_| editor.is_new());
    let read_only = read_only_words(&draft);
    let off = read_only.map(|_| "It can't be changed here. Make a copy to change it.");
    let mut entered = false;
    // A save that reaches every project, or a place in a pair, needs the person.
    let places = editor.spec_dirty() || editor.adding.is_some();
    let was = editor.base.as_ref().map(|base| base.at.as_str());
    let guarded = places || draft.at == YOURS || was == Some(YOURS) || was != Some(&draft.at);
    let word = state.word_of(editor).to_owned();
    // The board gives the parts more room than a low window has.
    let air = if ui.max_rect().height() >= theme.sizes.agent_panel * ROOMY {
        theme.space.s6
    } else {
        0.0
    };
    let foot = middle(ui, theme, "agents.panel", |ui| {
        if let Some(spec) = &mut editor.spec {
            ui.add_space(air);
            section(ui, theme, "In this pair", "");
            widgets::places(ui, theme, engines, "pairs.role", spec, built_off);
            ui.add_space(air);
            divider(ui, theme);
            ui.add_space(air);
        }
        let Some(agent) = &mut editor.draft else {
            return;
        };
        let quiet = if placed { "the same in every pair" } else { "" };
        section(ui, theme, "The agent", quiet);
        if let Some(words) = read_only {
            muted(ui, theme, words);
        }
        // Enter in these saves.
        let guard = |field: TextBox<'static>| {
            if guarded { field.protected() } else { field }
        };
        if editor.renaming && off.is_none() {
            let field = guard(TextBox::new("agents.name", "Name"))
                .hint("Name the agent")
                .show(ui, theme, &mut agent.name);
            entered |= kit::entered(&field);
            if let Some(why) = clash {
                muted(ui, theme, why);
            }
        }
        let field = guard(TextBox::new("agents.purpose", "What it is good for"))
            .hint("What it is good for, in one line")
            .off(off)
            .show(ui, theme, &mut agent.purpose);
        entered |= kit::entered(&field);
        let rows = PROMPT_HEIGHT_ROWS - 1.0;
        TextBox::new("agents.prompt", "Instructions")
            .hint("How it should work")
            .rows(PROMPT_HEIGHT_ROWS as usize - 1)
            .prose()
            .tall(rows * widgets::line(theme, theme.text.card_title))
            .off(off)
            .show(ui, theme, &mut agent.prompt);
        if agent.rev.is_none() {
            scope(ui, theme, state, &word, agent);
        }
        let changed = agent.rev.is_none()
            || editor
                .base
                .as_ref()
                .is_some_and(|base| base.skills != agent.skills);
        ui.add_space(air);
        skills(ui, theme, state, agent, off, acts);
        let gone: Vec<String> = state
            .gaps_of(&editor.id, true, agent)
            .iter()
            .filter(|gap| gap.why == Why::Gone)
            .map(|gap| gap.name.clone())
            .collect();
        if changed && !gone.is_empty() {
            muted(
                ui,
                theme,
                &format!(
                    "Saving leaves out what is not installed: {}.",
                    gone.join(", ")
                ),
            );
        }
        ui.add_space(air);
        may_use(ui, theme, agent, off);
    });
    let why_not = draft.why_not();
    let busy = state.saving_agent() || state.placing.is_some();
    let saving = busy.then_some("Saving…");
    let writes_agent = editor.is_new() || editor.agent_dirty();
    let save_off = saving
        .or(
            (!writes_agent && !editor.spec_dirty() && editor.adding.is_none())
                .then_some("Nothing to save"),
        )
        .or(clash)
        .or(why_not.filter(|_| writes_agent));
    row_of_buttons(ui, theme, foot, |ui| {
        let save = Btn::new("agents.save", "Save").primary().off(save_off);
        let save = save.action(if places { "pair.save" } else { "role.save" });
        let save = if guarded { save.protected() } else { save };
        if save.clicked(ui, theme) || (entered && save_off.is_none()) {
            acts.push(Act::SaveAgent);
        }
        if !editor.is_new() {
            let copy_off = saving.or(why_not);
            let copy = Btn::new("agents.duplicate", "Make a copy").off(copy_off);
            // A copy is the person's, in every project.
            let takes_place = read_only.is_some() && in_saved_pair && !built_in_pair;
            let copy = copy
                .action(if takes_place {
                    "pair.save"
                } else {
                    "role.save"
                })
                .protected();
            if copy.clicked(ui, theme) {
                acts.push(Act::CopyAgent);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = widgets::square(
                "agents.menu",
                "More: starts in, other projects, remove",
                icons::MORE,
                theme.sizes.button,
            )
            .show(ui, theme);
            let width = theme.sizes.pair_picker;
            widgets::menu(theme, &more, width, |ui| {
                agent_menu(ui, theme, state, editor, acts);
            });
        });
    });
}

/// The head of an agent with its place's two buttons.
#[allow(clippy::too_many_arguments)]
fn place_head(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    title: &str,
    sub: &str,
    cover: bool,
    in_saved_pair: bool,
    acts: &mut Vec<Act>,
) {
    let pair = state.shown();
    let built_in = pair.is_some_and(|pair| pair.built_in);
    let small = theme.sizes.pill;
    let as_wide = |ui: &Ui, label: &str| {
        let font = font_medium(theme.text.button);
        kit::text_width(ui, label, font) + theme.space.s10 * 2.0 + theme.space.s2
    };
    let (swap, take_out) = (as_wide(ui, "Swap"), as_wide(ui, "Take out"));
    let reserve = if in_saved_pair {
        let close = if cover { 0.0 } else { small + theme.space.s6 };
        swap + take_out + theme.space.s6 + close
    } else {
        0.0
    };
    head(
        ui,
        theme,
        title,
        sub,
        cover,
        true,
        reserve,
        acts,
        |ui, acts| {
            if !in_saved_pair {
                return;
            }
            let only = pair.is_some_and(|pair| pair.agents.len() <= 1);
            let out_off = built_in
                .then_some("The pair is built in")
                .or(only.then_some("A pair needs at least one agent"));
            if Btn::new("agents.take_out", "Take out")
                .height(small)
                .width(take_out)
                .off(out_off)
                .action("pair.save")
                .protected()
                .clicked(ui, theme)
            {
                acts.push(Act::TakeOut);
            }
            // A built-in pair is copied first, so that the swap has somewhere to go.
            if Btn::new("agents.swap", "Swap")
                .height(small)
                .width(swap)
                .clicked(ui, theme)
            {
                acts.push(if built_in { Act::CopyToSwap } else { Act::Swap });
            }
        },
    );
}

/// An agent the daemon has not sent: still on its way, or gone.
fn unread(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    editor: &Editor,
    cover: bool,
    acts: &mut Vec<Act>,
) {
    let name = state.agent_name(&editor.id);
    let gone = state.agent(&editor.id).is_none() && state.found.contains_key(&editor.id);
    let held = gone && editor.spec.is_some() && editor.adding.is_none();
    place_head(ui, theme, state, &name, "", cover, held, acts);
    // For an agent that is gone, the daemon's "not found" would only say it twice.
    let notice = state.notice.as_ref().filter(|_| !gone);
    notices(ui, theme, state, cover, notice, acts);
    if state.project().is_none() {
        muted(ui, theme, "Open a project to see and change this agent.");
    } else if gone {
        muted(ui, theme, "This agent is gone. Take it out or swap it.");
    } else if notice.is_none() {
        muted(ui, theme, "Loading the agent…");
    }
}

/// What was refused, above the part that scrolls.
fn notices(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    cover: bool,
    notice: Option<&Notice>,
    acts: &mut Vec<Act>,
) {
    // Where the panel covers the team, the team's own line about the pair is not seen.
    if cover && let Some(error) = &state.pair_error {
        kit::banner(ui, theme, error, None);
    }
    if let Some(notice) = notice {
        problem(ui, theme, notice, acts);
    }
}

fn problem(ui: &mut Ui, theme: &Theme, notice: &Notice, acts: &mut Vec<Act>) {
    let retry = notice
        .stale
        .then_some(("agents.reload", "Load the newer version"));
    if kit::banner(ui, theme, &notice.text, retry) {
        acts.push(Act::Reload);
    }
}

/// Where a new agent belongs: every project, or only the open one.
fn scope(ui: &mut Ui, theme: &Theme, state: &State, word: &str, agent: &mut Agent) {
    if state.project().is_none() {
        return;
    }
    let only = format!("Only in {word}");
    let items = [(YOURS, "In every project"), (PROJECT, only.as_str())];
    let at = usize::from(agent.at == PROJECT);
    if let Some(picked) = Seg::new("agents.scope", &items, Some(at)).show(ui, theme) {
        agent.at = items[picked].0.to_owned();
    }
}

fn skills(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    agent: &Agent,
    off: Option<&str>,
    acts: &mut Vec<Act>,
) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.pill);
        ui.label(
            RichText::new("Skills")
                .font(font_semibold(theme.text.card_title))
                .color(c.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let off = off.or(state
                .project()
                .is_none()
                .then_some("Open a project to choose skills"));
            if Btn::new("agents.skills.choose", "Choose skills")
                .height(theme.sizes.pill)
                .off(off)
                .clicked(ui, theme)
            {
                acts.push(Act::ChooseSkills);
            }
        });
    });
    let Some(listed) = &agent.skills else {
        muted(ui, theme, "Every skill that is on in the project.");
        return;
    };
    if listed.is_empty() {
        muted(ui, theme, "No skills.");
        return;
    }
    let row_h = theme.sizes.button;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for name in listed {
            let (row, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
            if ui.is_rect_visible(row) {
                skill_row(ui, theme, state, agent, name, row, acts);
            }
        }
    });
}

fn skill_row(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    agent: &Agent,
    name: &str,
    row: Rect,
    acts: &mut Vec<Act>,
) {
    let c = theme.colors;
    let gap = state.gap(agent, name);
    let side = theme.sizes.icon_inline;
    let mark = Rect::from_center_size(
        pos2(row.left() + side / 2.0, row.center().y),
        vec2(side, side),
    );
    match &gap {
        Some(_) => icons::WARNING.paint(ui, mark, c.warn),
        None => icons::CHECK.paint(ui, mark, c.ok),
    }
    let mut right = row.right();
    if let Some(gap) = gap.as_ref().filter(|gap| gap.why != Why::Gone) {
        let height = theme.sizes.pill;
        let label = format!("Turn on {name}");
        let id = format!("agents.skills.on.{name}");
        let button = Btn::new(&id, "Turn on").named(&label).height(height);
        let width = button.natural_width(ui, theme);
        let at = Rect::from_min_size(
            pos2(row.right() - width, row.center().y - height / 2.0),
            vec2(width, height),
        );
        let mut cell = ui.new_child(UiBuilder::new().max_rect(at));
        let action = if gap.why == Why::PackOff {
            "pack.set"
        } else {
            "settings.set"
        };
        if button.action(action).protected().clicked(&mut cell, theme) {
            acts.push(Act::TurnOn(vec![gap.clone()]));
        }
        right = at.left() - theme.space.s10;
    }
    let left = mark.right() + theme.space.s10;
    let name_font = font_regular(theme.text.button);
    let galley = kit::elided(ui, name, name_font, c.text, (right - left).max(0.0));
    let after = left + galley.size().x + theme.space.s10;
    ui.painter().galley(
        pos2(left, row.center().y - galley.size().y / 2.0),
        galley,
        c.text,
    );
    let note = note_of(state, name, gap.as_ref());
    if !note.is_empty() && right > after {
        let small = font_regular(theme.text.small);
        let galley = kit::elided(ui, &note, small, c.text_muted, right - after);
        ui.painter().galley(
            pos2(after, row.center().y - galley.size().y / 2.0),
            galley,
            c.text_muted,
        );
    }
    let words = match &gap {
        Some(gap) => format!("{name}, {}", gap_words(gap.why, state.project_word())),
        None => name.to_owned(),
    };
    let response = ui.interact(
        row.with_max_x(right.min(after)),
        ui.scope_id().with(name),
        Sense::hover(),
    );
    AgentControl::info(format!("agents.skill.{name}"), words).attach(ui, &response);
}

/// The pack a usable skill comes from, or why it is not usable.
fn note_of(state: &State, name: &str, gap: Option<&Gap>) -> String {
    match gap {
        Some(gap) => gap_words(gap.why, state.project_word()),
        None => state
            .skill_pack(name)
            .map(|pack| state.pack_label(pack))
            .unwrap_or_default(),
    }
}

fn may_use(ui: &mut Ui, theme: &Theme, agent: &mut Agent, off: Option<&str>) {
    section(ui, theme, "May use", "");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s22, theme.space.s10);
        let tick = |ui: &mut Ui, id: &str, label: &str, on: &mut bool, off| {
            if Check::new(id, label, *on).off(off).show(ui, theme) {
                *on = !*on;
            }
        };
        tick(ui, "agents.tool.edit", "Edit files", &mut agent.edit, off);
        let mut follows = agent.edit;
        tick(
            ui,
            "agents.tool.run",
            "Run commands",
            &mut follows,
            Some("Follows Edit files"),
        );
        tick(ui, "agents.tool.index", "Code index", &mut agent.index, off);
        tick(ui, "agents.tool.mcp", "MCP servers", &mut agent.mcp, off);
    });
}

fn agent_menu(ui: &mut Ui, theme: &Theme, state: &State, editor: &mut Editor, acts: &mut Vec<Act>) {
    let c = theme.colors;
    let new = editor.is_new();
    let base_at = editor.base.as_ref().map(|base| base.at.clone());
    let only = format!("Only in {}", state.word_of(editor));
    let Some(agent) = &mut editor.draft else {
        return;
    };
    let fixed = read_only_words(agent).map(|_| "It can't be changed here");
    if fixed.is_none() && !new {
        let mut rename = Item::new("agents.rename", "Rename");
        rename.off = editor.renaming.then_some("The name can be changed now");
        if rename.show(ui, theme) {
            acts.push(Act::RenameAgent);
        }
        widgets::menu_line(ui, theme);
    }
    let heading = |ui: &mut Ui, text: &str| {
        ui.add_space(theme.space.s4);
        ui.horizontal(|ui| {
            ui.add_space(theme.space.s10);
            ui.label(
                RichText::new(text)
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
        });
    };
    heading(ui, "Starts in");
    for (mode, label) in MODES {
        let id = format!("agents.mode.{mode}");
        let mut item = Item::new(&id, label);
        item.checked = agent.mode == mode;
        item.off = fixed;
        if item.show(ui, theme) {
            agent.mode = mode.to_owned();
        }
    }
    if fixed.is_none() {
        widgets::menu_line(ui, theme);
        for (id, at, label) in [
            ("agents.scope.yours", YOURS, "In every project"),
            ("agents.scope.project", PROJECT, only.as_str()),
        ] {
            let mut item = Item::new(id, label);
            item.checked = agent.at == at;
            item.off = state.project().is_none().then_some("Open a project first");
            if item.show(ui, theme) {
                agent.at = at.to_owned();
            }
        }
        if base_at.is_some_and(|at| at != agent.at) && !new {
            heading(ui, "Moves when you save");
        }
    }
    widgets::menu_line(ui, theme);
    let mut remove = Item::new("agents.remove", "Remove");
    remove.protected = true;
    remove.action = Some("role.remove");
    remove.off = fixed.or(new.then_some("Nothing saved yet"));
    if remove.show(ui, theme) {
        acts.push(Act::AskRemoveAgent);
    }
}
