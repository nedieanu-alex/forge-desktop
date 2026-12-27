//! The list beside the team: the agents to add, to swap in, or all of them. Only the rows on
//! screen are drawn.

use egui::{Align2, CornerRadius, CursorIcon, Rect, RichText, ScrollArea, Sense, Ui, pos2, vec2};

use super::model::{BUILT_IN, MAX_AGENTS, PACK, PROJECT, YOURS};
use super::widgets;
use super::{Act, ListFor, State, panel};
use crate::drive::mark::{AgentControl, scroll_bars};
use crate::icons;
use crate::settings::kit::{self, Btn};
use crate::theme::{Theme, font_medium, font_regular};

const NONE_YET: &str = "None yet. Press New agent, or copy one from below and change it.";
const NO_MATCH: &str = "No agent matches.";
const FULL: &str = "A pair holds 6 agents at most";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Yours,
    Project,
    Packs,
    BuiltIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Group(Group),
    Note(&'static str),
    Row { agent: usize, inside: bool },
}

#[derive(Debug, Default)]
pub struct Lists {
    query: String,
    built: Option<(u64, String, ListFor)>,
    entries: Vec<Entry>,
    /// Where each entry starts, and after the last one where the list ends.
    tops: Vec<f32>,
}

impl Lists {
    pub fn clear_query(&mut self) {
        self.query.clear();
        self.built = None;
    }
}

fn group_of(at: &str) -> Group {
    match at {
        YOURS => Group::Yours,
        PROJECT => Group::Project,
        PACK => Group::Packs,
        BUILT_IN => Group::BuiltIn,
        _ => Group::Yours,
    }
}

fn row_height(theme: &Theme) -> f32 {
    theme.sizes.input + theme.space.s18
}

fn entry_height(theme: &Theme, entry: Entry) -> f32 {
    match entry {
        Entry::Group(_) => theme.sizes.small_btn + theme.space.s6,
        Entry::Note(_) => theme.sizes.input + theme.space.s10,
        Entry::Row { .. } => row_height(theme),
    }
}

fn build(state: &mut State, theme: &Theme, what: ListFor) {
    let key = (state.revision, state.lists.query.clone(), what);
    if state.lists.built.as_ref() == Some(&key) {
        return;
    }
    let query = key.1.trim().to_lowercase();
    let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
    let mut entries = Vec::new();
    let mut found = false;
    let pair = if what == ListFor::All {
        None
    } else {
        state.shown()
    };
    for group in [Group::Yours, Group::Project, Group::Packs, Group::BuiltIn] {
        let rows: Vec<Entry> = state
            .agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| group_of(&agent.at) == group)
            .filter(|(_, agent)| matches(&agent.name) || matches(&agent.purpose))
            .map(|(at, agent)| Entry::Row {
                agent: at,
                inside: pair.is_some_and(|pair| pair.holds(&agent.id)),
            })
            .collect();
        found |= !rows.is_empty();
        if rows.is_empty() {
            if group == Group::Yours && query.is_empty() {
                entries.push(Entry::Group(group));
                entries.push(Entry::Note(NONE_YET));
            }
            continue;
        }
        entries.push(Entry::Group(group));
        entries.extend(rows);
    }
    if !found && !query.is_empty() {
        entries.push(Entry::Note(NO_MATCH));
    }
    let mut tops = Vec::with_capacity(entries.len() + 1);
    let mut top = 0.0;
    for entry in &entries {
        tops.push(top);
        top += entry_height(theme, *entry);
    }
    tops.push(top);
    state.lists.entries = entries;
    state.lists.tops = tops;
    state.lists.built = Some(key);
}

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut State,
    what: ListFor,
    swapping: Option<&str>,
    cover: bool,
    acts: &mut Vec<Act>,
) {
    let title = match (what, swapping) {
        (ListFor::All, _) => "All agents".to_owned(),
        (ListFor::Swap, Some(old)) => format!("Swap {}", state.agent_name(old)),
        _ => "Add an agent".to_owned(),
    };
    let project = state.project().is_some();
    panel::head(ui, theme, &title, "", cover, true, 0.0, acts, |ui, acts| {
        let off = (!project).then_some("Open a project to make an agent");
        if Btn::new("agents.new", "New agent")
            .lead(icons::PLUS)
            .height(theme.sizes.pill)
            .off(off)
            .clicked(ui, theme)
        {
            acts.push(Act::NewAgent);
        }
    });
    if !project {
        quiet(ui, theme, "Open a project to see and change agents.");
        return;
    }
    widgets::search(
        ui,
        theme,
        "agents.search",
        "Find an agent",
        &mut state.lists.query,
    );
    if !state.agents_listed {
        quiet(ui, theme, "Loading the agents…");
        return;
    }
    build(state, theme, what);
    let lists = &state.lists;
    let total = lists.tops.last().copied().unwrap_or_default();
    widgets::gutter(ui, theme, |ui, width| {
        let out = ScrollArea::vertical()
            .id_salt("agents.list")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let origin = ui.max_rect().min;
                ui.set_height(total);
                let first = lists
                    .tops
                    .partition_point(|top| *top <= viewport.min.y)
                    .saturating_sub(1);
                for (index, entry) in lists.entries.iter().enumerate().skip(first) {
                    let top = lists.tops.get(index).copied().unwrap_or_default();
                    if top > viewport.max.y {
                        break;
                    }
                    let rect = Rect::from_min_size(
                        origin + vec2(0.0, top),
                        vec2(width, entry_height(theme, *entry)),
                    );
                    match *entry {
                        Entry::Group(group) => heading(ui, theme, state, group, rect),
                        Entry::Note(text) => note(ui, theme, text, rect),
                        Entry::Row { agent, inside } => {
                            row(ui, theme, state, what, agent, inside, rect, acts);
                        }
                    }
                }
            });
        scroll_bars(ui, out.id);
    });
}

fn quiet(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_muted),
        )
        .wrap(),
    );
}

fn heading(ui: &Ui, theme: &Theme, state: &State, group: Group, rect: Rect) {
    let text = match group {
        Group::Yours => "Yours".to_owned(),
        Group::Project => format!("Only in {}", state.project_word()),
        Group::Packs => "From your packs".to_owned(),
        Group::BuiltIn => "Built in".to_owned(),
    };
    ui.painter().text(
        pos2(rect.left() + theme.space.s6, rect.bottom() - theme.space.s6),
        Align2::LEFT_BOTTOM,
        text,
        font_medium(theme.text.dense),
        theme.colors.text_muted,
    );
}

fn note(ui: &Ui, theme: &Theme, text: &str, rect: Rect) {
    let inner = rect.shrink2(vec2(theme.space.s6, theme.space.s4));
    let galley = ui.painter().layout(
        text.to_owned(),
        font_regular(theme.text.dense),
        theme.colors.text_muted,
        inner.width(),
    );
    ui.painter()
        .galley(inner.min, galley, theme.colors.text_muted);
}

#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    what: ListFor,
    at: usize,
    inside: bool,
    rect: Rect,
    acts: &mut Vec<Act>,
) {
    let Some(agent) = state.agents.get(at) else {
        return;
    };
    let c = theme.colors;
    let adds = what != ListFor::All && !inside;
    let full = what == ListFor::Add
        && adds
        && state
            .shown()
            .is_some_and(|pair| pair.agents.len() >= MAX_AGENTS);
    let id = if adds {
        format!("agents.add.{}", agent.id)
    } else {
        format!("agents.open.{}", agent.id)
    };
    let body = rect.shrink2(vec2(0.0, 1.0));
    let response = ui.interact(
        body,
        ui.scope_id().with(("agents.row", &agent.id)),
        Sense::click(),
    );
    let hot = response.hovered() || response.has_focus();
    if hot {
        ui.painter()
            .rect_filled(body, CornerRadius::same(theme.radii.r9), c.surface_2);
    }
    let dim = |color: egui::Color32| {
        if inside {
            color.gamma_multiply(0.5)
        } else {
            color
        }
    };
    let left = body.left() + theme.space.s10;
    let mut right = body.right() - theme.space.s8;
    let verb = if what == ListFor::Swap {
        "Swap in"
    } else {
        "Add"
    };
    if adds && hot && !full {
        let font = font_medium(theme.text.dense);
        let width = kit::text_width(ui, verb, font.clone()) + theme.space.s12 * 2.0;
        let button = Rect::from_min_max(
            pos2(right - width, body.center().y - theme.sizes.pill / 2.0),
            pos2(right, body.center().y + theme.sizes.pill / 2.0),
        );
        let look = kit::face(theme, kit::Tone::Primary, Some(kit::interaction(&response)));
        kit::paint_face(ui.painter(), theme, button, look);
        ui.painter()
            .text(button.center(), Align2::CENTER_CENTER, verb, font, look.ink);
        right = button.left() - theme.space.s10;
    } else {
        let tag = if inside {
            "in this pair".to_owned()
        } else if agent.at == PACK {
            state.pack_label(agent.pack.as_deref().unwrap_or_default())
        } else {
            match agent.skills.as_ref().map(Vec::len) {
                Some(1) => "1 skill".to_owned(),
                Some(count) => format!("{count} skills"),
                None => String::new(),
            }
        };
        if !tag.is_empty() {
            let font = font_regular(theme.text.small);
            let width = kit::text_width(ui, &tag, font.clone());
            ui.painter().text(
                pos2(right, body.center().y),
                Align2::RIGHT_CENTER,
                tag,
                font,
                dim(c.text_muted),
            );
            right -= width + theme.space.s10;
        }
    }
    let room = (right - left).max(0.0);
    let name_h = widgets::line(theme, theme.text.card_title);
    let sub_h = widgets::line(theme, theme.text.dense);
    let top = body.center().y - (name_h + sub_h) / 2.0;
    widgets::text_at(
        ui,
        pos2(left, top),
        &agent.name,
        font_medium(theme.text.card_title),
        dim(c.text),
        room,
    );
    widgets::text_at(
        ui,
        pos2(left, top + name_h),
        &agent.purpose,
        font_regular(theme.text.dense),
        dim(c.text_muted),
        room,
    );
    let label = if adds {
        format!("{verb} {}", agent.name)
    } else {
        format!("Open {}", agent.name)
    };
    let mut control = AgentControl::row(&id, label);
    if full {
        control = control.disabled(FULL);
    } else if adds && state.fresh.is_none() {
        control = control.action("pair.save").protected();
    }
    control.attach(ui, &response);
    let response = match full {
        true => response.on_hover_text(FULL),
        false => response.on_hover_cursor(CursorIcon::PointingHand),
    };
    if response.clicked() && !full {
        acts.push(if adds {
            Act::Add(agent.id.clone())
        } else {
            Act::OpenAgent(agent.id.clone())
        });
    }
}
