use std::time::Duration;

use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Galley, Painter, Pos2, Rect, Response, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use std::sync::Arc;

use forge_core::SessionId;
use forge_core::hydra::{HeadCall, HeadId, HeadPhase, HeadRow};

use crate::agent::state::{AgentState, Focus};
use crate::composer::agent_picker::{agent_short_name, model_name};
use crate::drive::AgentControl;
use crate::elide::one_line;
use crate::heads::model::{HeadUi, HeadsModel, age_label, head_display_name};
use crate::icons::{ARROW_UP, FILES, HALT, Icon, OPEN_EXTERNAL, SESSIONS};
use crate::kit::{Btn, StateDot};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const HEADS_EMPTY_TITLE: &str = "No heads yet.";
const HEADS_HOWTO: [&str; 2] = [
    "Pick Hydra on the agent chip in the composer;",
    "the lead then spawns heads here.",
];
pub const HEADS_NO_PROJECT: [&str; 2] = [
    "Open a folder, then pick Hydra in a chat;",
    "its heads show up here.",
];
pub const HEADS_WAITING_TITLE: &str = "The lead spawns heads when it needs them.";

const HEADER_HEIGHT: f32 = 30.0;
const FOOTER_HEIGHT: f32 = 32.0;
const CARD_PAD_X: f32 = 11.0;
const CARD_PAD_Y: f32 = 9.0;
const LINE_GAP: f32 = 4.0;
const REFRESH_SECONDS: u64 = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadsAction {
    Focus {
        lead: SessionId,
        head: Option<HeadId>,
    },
    Interrupt {
        lead: SessionId,
        head: HeadId,
    },
    StopAll {
        lead: SessionId,
    },
    Send {
        lead: SessionId,
        head: HeadId,
        message: String,
    },
    Diff {
        lead: SessionId,
        head: HeadId,
    },
    Open {
        lead: SessionId,
        head: HeadId,
    },
    Changes {
        lead: SessionId,
        head: HeadId,
    },
    Merge {
        lead: SessionId,
        head: HeadId,
    },
    Close {
        lead: SessionId,
        head: HeadId,
    },
}

pub fn head_action_call(action: &HeadsAction) -> Option<HeadCall> {
    match *action {
        HeadsAction::Focus { .. }
        | HeadsAction::StopAll { .. }
        | HeadsAction::Changes { .. }
        | HeadsAction::Merge { .. } => None,
        HeadsAction::Interrupt { head, .. } => Some(HeadCall::Interrupt { head }),
        HeadsAction::Send {
            head, ref message, ..
        } => Some(HeadCall::Send {
            head,
            message: message.clone(),
        }),
        HeadsAction::Diff { head, .. } => Some(HeadCall::Diff { head }),
        HeadsAction::Open { head, .. } => Some(HeadCall::Open { head }),
        HeadsAction::Close { head, .. } => Some(HeadCall::Close {
            head,
            discard: false,
        }),
    }
}

pub fn head_dot(head: &HeadUi) -> StateDot {
    if head.row.merged {
        return StateDot::Done;
    }
    match head.row.phase {
        HeadPhase::Running => StateDot::Running,
        HeadPhase::Paused => StateDot::Waiting,
        HeadPhase::Done => StateDot::Done,
        HeadPhase::Failed | HeadPhase::Escaped => StateDot::Failed,
        HeadPhase::Closed => StateDot::Idle,
    }
}

pub fn open_off_reason(head: &HeadUi) -> Option<&'static str> {
    if head.row.merged {
        Some("the head is merged and its folder is gone")
    } else if head.row.phase == HeadPhase::Closed {
        Some("the head is closed and its folder is gone")
    } else if head.row.branch.is_none() {
        Some("the head has no branch yet")
    } else {
        None
    }
}

pub fn state_sentence(phase: HeadPhase) -> Option<&'static str> {
    match phase {
        HeadPhase::Paused => Some("Paused. Send a message to resume."),
        HeadPhase::Done => Some("Done. The lead reviews and merges."),
        HeadPhase::Failed => Some("The turn failed. The lead was told."),
        HeadPhase::Escaped => Some("Escaped its worktree. Merge is refused."),
        HeadPhase::Closed => Some("Closed."),
        HeadPhase::Running => None,
    }
}

pub fn engine_effort(row: &HeadRow, engines: &[forge_core::ipc::EngineInfo]) -> String {
    let mut parts = vec![agent_short_name(
        engines,
        row.spec.engine,
        row.spec.agent.as_ref(),
    )];
    if let Some(effort) = &row.spec.effort {
        parts.push(effort.as_str().to_owned());
    }
    parts.join(" · ")
}

pub fn row_height(theme: &Theme, size: f32) -> f32 {
    (size * theme.text.line).ceil()
}

pub fn paint_role_chip(
    painter: &Painter,
    theme: &Theme,
    left_centre: Pos2,
    text: &str,
    fill: Color32,
) -> f32 {
    let c = theme.colors;
    let galley = painter.layout_no_wrap(text.to_owned(), font_regular(theme.text.chip), c.text_2);
    let width = galley.size().x + theme.space.s6 * 2.0 + 2.0;
    let height = galley.size().y + 2.0;
    let rect = Rect::from_min_size(
        pos2(left_centre.x, left_centre.y - height / 2.0),
        vec2(width, height),
    );
    painter.rect_filled(rect, CornerRadius::same(theme.radii.r6), fill);
    painter.galley(rect.center() - galley.size() / 2.0, galley, c.text_2);
    width
}

pub fn role_chip_width(painter: &Painter, theme: &Theme, text: &str) -> f32 {
    crate::theme::text_width(painter, text, font_regular(theme.text.chip))
        + theme.space.s6 * 2.0
        + 2.0
}

pub fn has_changes(head: &HeadUi) -> bool {
    head.row.added > 0 || head.row.removed > 0
}

pub fn change_counts(
    painter: &Painter,
    theme: &Theme,
    head: &HeadUi,
) -> (Arc<Galley>, Arc<Galley>) {
    let c = theme.colors;
    let font = FontId::monospace(theme.text.chip);
    (
        painter.layout_no_wrap(format!("+{}", head.row.added), font.clone(), c.ok),
        painter.layout_no_wrap(format!("−{}", head.row.removed), font, c.error),
    )
}

fn counts_width(painter: &Painter, theme: &Theme, head: &HeadUi) -> f32 {
    let (plus, minus) = change_counts(painter, theme, head);
    plus.size().x + theme.space.s4 + minus.size().x
}

pub fn paint_counts_right(
    painter: &Painter,
    theme: &Theme,
    head: &HeadUi,
    right_centre: Pos2,
) -> f32 {
    if !has_changes(head) {
        return 0.0;
    }
    let (plus, minus) = change_counts(painter, theme, head);
    let gap = theme.space.s4;
    let width = plus.size().x + gap + minus.size().x;
    let left = right_centre.x - width;
    let top = right_centre.y - plus.size().y / 2.0;
    let plus_width = plus.size().x;
    painter.galley(pos2(left, top), plus, theme.colors.ok);
    painter.galley(
        pos2(left + plus_width + gap, top),
        minus,
        theme.colors.error,
    );
    width
}

pub fn lead_label(state: &AgentState, lead: SessionId) -> (String, Option<String>) {
    let settings = state
        .sessions
        .iter()
        .find(|row| row.session.id == lead)
        .map(|row| row.settings.clone())
        .unwrap_or_default();
    let spec = state
        .heads
        .get(&lead)
        .and_then(|model| model.pair())
        .map(|pair| pair.lead.clone())
        .unwrap_or_else(|| state.pairs.lead_spec(&settings));
    let info = state
        .engines
        .iter()
        .find(|info| info.is(spec.engine, spec.agent.as_ref()));
    let name = spec.model.as_ref().map_or_else(
        || agent_short_name(&state.engines, spec.engine, spec.agent.as_ref()),
        |model| model_name(info, model),
    );
    (name, spec.effort.as_ref().map(|e| e.as_str().to_owned()))
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first, last] => format!("{first} and {last}"),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn lead_waits_for(state: &AgentState, lead: SessionId) -> String {
    let Some(model) = state.heads.get(&lead) else {
        return waiting_fallback(state, lead);
    };
    let running: Vec<String> = model
        .rows()
        .filter(|head| head.row.phase == HeadPhase::Running)
        .map(|head| head_display_name(&head.row))
        .collect();
    if !running.is_empty() {
        return format!("Waiting for {}", join_names(&running));
    }
    let ready: Vec<String> = model
        .rows()
        .filter(|head| head.row.phase == HeadPhase::Done && !head.row.merged)
        .map(|head| head_display_name(&head.row))
        .collect();
    if !ready.is_empty() {
        return format!("Ready to review {}", join_names(&ready));
    }
    waiting_fallback(state, lead)
}

fn waiting_fallback(state: &AgentState, lead: SessionId) -> String {
    let working = state
        .session_ui
        .get(&lead)
        .is_some_and(|ui| ui.running_turn.is_some());
    if working { "Working" } else { "Idle" }.to_owned()
}

pub fn counts_text(model: &HeadsModel) -> String {
    let open = model.open_count();
    let mut parts = vec![format!("{open} head{}", if open == 1 { "" } else { "s" })];
    let running = model.running_count();
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    let waiting = model.waiting_count();
    if waiting > 0 {
        parts.push(format!("{waiting} waiting"));
    }
    let done = model.done_count();
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    parts.join(" · ")
}

fn capitalised(name: &str) -> String {
    let mut letters = name.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

pub fn footer_text(state: &AgentState, lead: SessionId) -> String {
    let Some(model) = state.heads.get(&lead) else {
        return String::new();
    };
    let mut engines: Vec<(String, usize)> = Vec::new();
    for head in model.rows().filter(|head| head.is_open()) {
        let name = agent_short_name(
            &state.engines,
            head.row.spec.engine,
            head.row.spec.agent.as_ref(),
        );
        match engines.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => engines.push((name, 1)),
        }
    }
    let mut text = String::new();
    if !engines.is_empty() {
        let (lead_name, _) = lead_label(state, lead);
        let heads: Vec<String> = engines
            .iter()
            .map(|(name, count)| {
                if *count > 1 {
                    format!("{name} ×{count}")
                } else {
                    name.clone()
                }
            })
            .collect();
        text = format!("{} leads {}", capitalised(&lead_name), heads.join(", "));
    }
    let closed = model.closed_count();
    if closed > 0 {
        if !text.is_empty() {
            text.push_str(" · ");
        }
        text.push_str(&format!("{closed} closed"));
    }
    text
}

struct Team<'a> {
    theme: &'a Theme,
    lead: SessionId,
    focus: Focus,
    engines: &'a [forge_core::ipc::EngineInfo],
    now: i64,
}

struct Reply {
    head: HeadId,
    session: SessionId,
    draft: String,
    focus: bool,
    error: Option<String>,
    close: bool,
}

struct Compact {
    open: Option<HeadId>,
    reply: Option<Reply>,
    toggle: Option<HeadId>,
}

fn paint_text(
    painter: &Painter,
    left_top: Pos2,
    text: &str,
    font: FontId,
    ink: Color32,
    room: f32,
) -> Arc<Galley> {
    let galley = one_line(painter, text, font, ink, room.max(0.0));
    painter.galley(left_top, galley.clone(), ink);
    galley
}

fn card_fill(theme: &Theme, selected: bool, hovered: bool) -> (Color32, Stroke) {
    let c = theme.colors;
    if selected {
        (theme.accent_tint(c.panel), Stroke::new(1.5, c.accent))
    } else if hovered {
        (c.hover, Stroke::new(1.0, c.border))
    } else {
        (c.surface, Stroke::new(1.0, c.border))
    }
}

fn chip_fill(theme: &Theme) -> Color32 {
    theme.colors.panel
}

fn card_response(ui: &Ui, rect: Rect, id: egui::Id) -> Response {
    ui.interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}

fn lead_card_height(team: &Team<'_>) -> f32 {
    let theme = team.theme;
    CARD_PAD_Y * 2.0
        + row_height(theme, theme.text.card_title)
        + 3.0
        + row_height(theme, theme.text.dense)
}

fn paint_lead_card(ui: &Ui, team: &Team<'_>, state: &AgentState, rect: Rect) -> Response {
    let theme = team.theme;
    let c = theme.colors;
    let selected = team.focus == Focus::Lead;
    let response = card_response(ui, rect, ui.scope_id().with(("team-lead", team.lead)));
    let (fill, stroke) = card_fill(theme, selected, response.hovered());
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    let header_h = row_height(theme, theme.text.card_title);
    let centre_y = rect.top() + CARD_PAD_Y + header_h / 2.0;
    let left = rect.left() + CARD_PAD_X;
    let side = StateDot::size(theme);
    painter.rect_filled(
        Rect::from_center_size(pos2(left + side / 2.0, centre_y), vec2(side, side)),
        CornerRadius::same(2),
        c.accent,
    );
    let name = painter.layout_no_wrap(
        "Lead".to_owned(),
        font_semibold(theme.text.card_title),
        c.text,
    );
    let name_left = left + side + theme.space.s6 + 1.0;
    let name_width = name.size().x;
    painter.galley(
        pos2(name_left, centre_y - name.size().y / 2.0),
        name,
        c.text,
    );
    let (model, effort) = lead_label(state, team.lead);
    let line = match effort {
        Some(effort) => format!("{model} · {effort}"),
        None => model,
    };
    let room = rect.right() - CARD_PAD_X - (name_left + name_width + theme.space.s8);
    let galley = one_line(
        painter,
        &line,
        font_regular(theme.text.chip),
        c.text_muted,
        room,
    );
    let at = pos2(
        rect.right() - CARD_PAD_X - galley.size().x,
        centre_y - galley.size().y / 2.0,
    );
    painter.galley(at, galley, c.text_muted);
    let waits = lead_waits_for(state, team.lead);
    paint_text(
        painter,
        pos2(left, rect.top() + CARD_PAD_Y + header_h + 3.0),
        &waits,
        font_regular(theme.text.dense),
        c.text_2,
        rect.width() - CARD_PAD_X * 2.0,
    );
    AgentControl::row("team.lead", "Lead")
        .selected(selected)
        .attach(ui, &response);
    response
}

struct HeadLines {
    now: Option<(String, Color32)>,
    meta: String,
}

fn head_lines(team: &Team<'_>, head: &HeadUi) -> HeadLines {
    let c = team.theme.colors;
    let phase = head.row.phase;
    let now = match phase {
        HeadPhase::Running => Some((
            format!("Now: {}", head.row.now.as_deref().unwrap_or("starting")),
            c.text_2,
        )),
        HeadPhase::Paused => None,
        HeadPhase::Escaped => Some((
            state_sentence(HeadPhase::Escaped)
                .unwrap_or_default()
                .to_owned(),
            c.error,
        )),
        _ => head
            .last_step()
            .map(|step| (format!("Last: {step}"), c.text_2)),
    };
    let mut parts = Vec::new();
    let word = match (phase, head.row.now.as_deref()) {
        (HeadPhase::Paused, Some(why)) if !head.row.merged => format!("waiting, {why}"),
        _ => head.state_word().to_owned(),
    };
    parts.push(word);
    if phase == HeadPhase::Running && head.row.created_ms > 0 {
        parts.push(age_label(head.age_ms(team.now)));
    }
    parts.push(engine_effort(&head.row, team.engines));
    if head.row.files > 0 {
        parts.push(format!(
            "{} file{}",
            head.row.files,
            if head.row.files == 1 { "" } else { "s" }
        ));
    }
    HeadLines {
        now,
        meta: parts.join(" · "),
    }
}

fn head_card_height(team: &Team<'_>, head: &HeadUi) -> f32 {
    let theme = team.theme;
    let header = row_height(theme, theme.text.card_title);
    let lines = head_lines(team, head);
    let mut height = CARD_PAD_Y * 2.0
        + header
        + LINE_GAP
        + row_height(theme, theme.text.button)
        + LINE_GAP
        + row_height(theme, theme.text.chip);
    if lines.now.is_some() {
        height += LINE_GAP + row_height(theme, theme.text.dense);
    }
    height
}

fn paint_card_header(painter: &Painter, team: &Team<'_>, head: &HeadUi, rect: Rect) {
    let theme = team.theme;
    let c = theme.colors;
    let header_h = row_height(theme, theme.text.card_title);
    let centre_y = rect.top() + CARD_PAD_Y + header_h / 2.0;
    let dimmed = !head.is_open() || head.row.merged;
    let left = rect.left() + CARD_PAD_X;
    let side = StateDot::size(theme);
    head_dot(head).paint(painter, pos2(left + side / 2.0, centre_y), theme);
    let name_left = left + side + theme.space.s6 + 1.0;
    let name = painter.layout_no_wrap(
        head_display_name(&head.row),
        font_semibold(theme.text.card_title),
        if dimmed { c.text_muted } else { c.text },
    );
    let name_width = name.size().x;
    painter.galley(
        pos2(name_left, centre_y - name.size().y / 2.0),
        name,
        c.text,
    );
    let right_edge = rect.right() - CARD_PAD_X;
    let chip_left = name_left + name_width + theme.space.s6 + 1.0;
    let right_width = if chip_left + counts_width(painter, theme, head) <= right_edge {
        paint_counts_right(painter, theme, head, pos2(right_edge, centre_y))
    } else {
        0.0
    };
    let chip_room = right_edge - right_width - theme.space.s8 - chip_left;
    let role = head.row.role.as_str();
    if role_chip_width(painter, theme, role) <= chip_room {
        paint_role_chip(
            painter,
            theme,
            pos2(chip_left, centre_y),
            role,
            chip_fill(theme),
        );
    }
}

fn paint_head_card(
    ui: &Ui,
    team: &Team<'_>,
    head: &HeadUi,
    rect: Rect,
    actions: &mut Vec<HeadsAction>,
) {
    let theme = team.theme;
    let c = theme.colors;
    let selected = team.focus == Focus::Head(head.row.id);
    let id = head.row.id;
    let response = card_response(ui, rect, ui.scope_id().with(("team-head", id)));
    let (fill, stroke) = card_fill(theme, selected, response.hovered());
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    let dimmed = !head.is_open() || head.row.merged;
    let room = rect.width() - CARD_PAD_X * 2.0;
    let left = rect.left() + CARD_PAD_X;
    let header_h = row_height(theme, theme.text.card_title);
    let mut y = rect.top() + CARD_PAD_Y + header_h;
    let lines = head_lines(team, head);
    paint_card_header(painter, team, head, rect);
    y += LINE_GAP;
    let task = head.task();
    paint_text(
        painter,
        pos2(left, y),
        &task,
        font_medium(theme.text.button),
        if dimmed { c.text_muted } else { c.text },
        room,
    );
    y += row_height(theme, theme.text.button);
    if let Some((text, ink)) = &lines.now {
        y += LINE_GAP;
        paint_text(
            painter,
            pos2(left, y),
            text,
            font_regular(theme.text.dense),
            *ink,
            room,
        );
        y += row_height(theme, theme.text.dense);
    }
    y += LINE_GAP;
    paint_text(
        painter,
        pos2(left, y),
        &lines.meta,
        font_regular(theme.text.chip),
        if selected { c.text_2 } else { c.text_muted },
        room,
    );
    let label = format!(
        "{}, {}, {}: {}",
        head_display_name(&head.row),
        head.row.role.as_str(),
        head.state_word(),
        head.task()
    );
    AgentControl::row(format!("team.head:{}", id.0), label)
        .selected(selected)
        .attach(ui, &response);
    if response.clicked() {
        actions.push(HeadsAction::Focus {
            lead: team.lead,
            head: Some(id),
        });
    }
}

fn ide_gap(theme: &Theme) -> f32 {
    theme.space.s6 + 1.0
}

fn ide_card_height(team: &Team<'_>, head: &HeadUi, reply: Option<&Reply>) -> f32 {
    let theme = team.theme;
    let gap = ide_gap(theme);
    let mut height = theme.space.s10 * 2.0
        + row_height(theme, theme.text.card_title)
        + gap
        + row_height(theme, theme.text.button)
        + gap
        + theme.sizes.pill;
    if let Some(reply) = reply.filter(|reply| reply.head == head.row.id) {
        height += gap + theme.sizes.input;
        if reply.error.is_some() {
            height += gap + row_height(theme, theme.text.small);
        }
    }
    height
}

pub fn follow_up_off(head: &HeadUi) -> Option<&'static str> {
    if head.row.merged {
        Some("This head is merged, so it cannot get messages.")
    } else if head.row.phase == HeadPhase::Closed {
        Some("This head is closed, so it cannot get messages.")
    } else if head.row.phase == HeadPhase::Escaped {
        Some("This head left its folder, so it cannot be resumed.")
    } else {
        None
    }
}

fn sentence(text: &str) -> String {
    capitalised(text.trim())
}

fn ide_activity(head: &HeadUi) -> String {
    match head.row.phase {
        HeadPhase::Running | HeadPhase::Paused => {
            sentence(head.row.now.as_deref().unwrap_or("starting"))
        }
        HeadPhase::Escaped => state_sentence(HeadPhase::Escaped)
            .unwrap_or_default()
            .to_owned(),
        _ => head.last_step().map_or_else(|| head.task(), sentence),
    }
}

struct IconSpec<'a> {
    id: String,
    label: &'a str,
    icon: Icon,
    ink: Color32,
    off: Option<&'a str>,
    selected: Option<bool>,
}

fn icon_button(ui: &Ui, theme: &Theme, at: Pos2, spec: IconSpec<'_>) -> bool {
    let c = theme.colors;
    let side = theme.sizes.pill;
    let rect = Rect::from_min_size(at, vec2(side, side));
    let enabled = spec.off.is_none();
    let response = ui.interact(
        rect,
        ui.scope_id().with(spec.id.as_str()),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let fill = if spec.selected == Some(true) {
        c.selected
    } else if enabled && response.hovered() {
        c.hover
    } else {
        c.surface
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let glyph = theme.sizes.icon_button_glyph + 1.0;
    spec.icon.paint(
        ui,
        Rect::from_center_size(rect.center(), vec2(glyph, glyph)),
        if enabled { spec.ink } else { c.text_disabled },
    );
    let mut control = AgentControl::button(spec.id, spec.label);
    if let Some(reason) = spec.off {
        control = control.disabled(reason);
    }
    if let Some(on) = spec.selected {
        control = control.selected(on);
    }
    control.attach(ui, &response);
    let response = match spec.off {
        Some(reason) => response.on_hover_text(reason),
        None => response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(spec.label),
    };
    response.clicked()
}

fn paint_ide_card(
    ui: &mut Ui,
    team: &Team<'_>,
    head: &HeadUi,
    rect: Rect,
    compact: &mut Compact,
    actions: &mut Vec<HeadsAction>,
) {
    let theme = team.theme;
    let c = theme.colors;
    let id = head.row.id;
    let hid = id.0;
    let lead = team.lead;
    let open = compact.open == Some(id);
    let response = card_response(ui, rect, ui.scope_id().with(("team-head", id)));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        if response.hovered() && !open {
            c.hover
        } else {
            c.surface
        },
        Stroke::new(1.0, if open { c.accent } else { c.border }),
        StrokeKind::Inside,
    );
    let label = format!(
        "{}, {}, {}: {}",
        head_display_name(&head.row),
        head.row.role.as_str(),
        head.state_word(),
        head.task()
    );
    AgentControl::row(format!("team.head:{hid}"), label)
        .selected(open)
        .attach(ui, &response);
    if response.clicked() {
        actions.push(HeadsAction::Focus {
            lead,
            head: Some(id),
        });
    }

    let dimmed = !head.is_open() || head.row.merged;
    let gap = ide_gap(theme);
    let left = rect.left() + CARD_PAD_X;
    let right = rect.right() - CARD_PAD_X;
    let painter = ui.painter();
    let header_h = row_height(theme, theme.text.card_title);
    let mut y = rect.top() + theme.space.s10;
    let centre_y = y + header_h / 2.0;
    let side = StateDot::size(theme);
    head_dot(head).paint(painter, pos2(left + side / 2.0, centre_y), theme);
    let name_left = left + side + theme.space.s8;
    let time = if head.row.phase == HeadPhase::Running && head.row.created_ms > 0 {
        age_label(head.age_ms(team.now))
    } else {
        head.state_word().to_owned()
    };
    let time = painter.layout_no_wrap(time, font_regular(theme.text.small), c.text_muted);
    let time_w = time.size().x;
    painter.galley(
        pos2(right - time_w, centre_y - time.size().y / 2.0),
        time,
        c.text_muted,
    );
    let name = one_line(
        painter,
        &head_display_name(&head.row),
        font_semibold(theme.text.card_title),
        if dimmed { c.text_muted } else { c.text },
        right - time_w - theme.space.s8 - name_left,
    );
    let name_w = name.size().x;
    painter.galley(
        pos2(name_left, centre_y - name.size().y / 2.0),
        name,
        c.text,
    );
    let chip_left = name_left + name_w + theme.space.s8;
    let role = head.row.role.as_str();
    if chip_left + role_chip_width(painter, theme, role) <= right - time_w - theme.space.s8 {
        paint_role_chip(
            painter,
            theme,
            pos2(chip_left, centre_y),
            role,
            chip_fill(theme),
        );
    }
    y += header_h + gap;
    paint_text(
        painter,
        pos2(left, y),
        &ide_activity(head),
        font_regular(theme.text.button),
        if dimmed { c.text_muted } else { c.text_2 },
        right - left,
    );
    y += row_height(theme, theme.text.button) + gap;

    let button = theme.sizes.pill;
    let running = head.row.phase == HeadPhase::Running && !head.row.merged;
    let count = if running { 4.0 } else { 3.0 };
    let step = button + theme.space.s6;
    let mut x = right - count * button - (count - 1.0) * theme.space.s6;
    let (plus, minus) = change_counts(painter, theme, head);
    if left + plus.size().x + theme.space.s6 + minus.size().x + theme.space.s6 <= x {
        let top = y + button / 2.0 - plus.size().y / 2.0;
        let plus_w = plus.size().x;
        painter.galley(pos2(left, top), plus, c.ok);
        painter.galley(pos2(left + plus_w + theme.space.s6, top), minus, c.error);
    }
    if icon_button(
        ui,
        theme,
        pos2(x, y),
        IconSpec {
            id: format!("team.head.watch:{hid}"),
            label: &format!("Open {}", head_display_name(&head.row)),
            icon: OPEN_EXTERNAL,
            ink: if open { c.accent } else { c.text_2 },
            off: None,
            selected: None,
        },
    ) {
        actions.push(HeadsAction::Focus {
            lead,
            head: Some(id),
        });
    }
    x += step;
    if icon_button(
        ui,
        theme,
        pos2(x, y),
        IconSpec {
            id: format!("team.head.diff:{hid}"),
            label: "View changes",
            icon: FILES,
            ink: c.text_2,
            off: None,
            selected: None,
        },
    ) {
        actions.push(HeadsAction::Changes { lead, head: id });
    }
    x += step;
    let replying = compact.reply.as_ref().is_some_and(|reply| reply.head == id);
    if icon_button(
        ui,
        theme,
        pos2(x, y),
        IconSpec {
            id: format!("team.head.followup:{hid}"),
            label: "Send a follow-up",
            icon: SESSIONS,
            ink: c.text_2,
            off: follow_up_off(head),
            selected: Some(replying),
        },
    ) {
        compact.toggle = Some(id);
    }
    x += step;
    if running
        && icon_button(
            ui,
            theme,
            pos2(x, y),
            IconSpec {
                id: format!("team.head.stop:{hid}"),
                label: "Stop",
                icon: HALT,
                ink: c.text_2,
                off: None,
                selected: None,
            },
        )
    {
        actions.push(HeadsAction::Interrupt { lead, head: id });
    }
    y += button + gap;
    if let Some(reply) = compact.reply.as_mut().filter(|reply| reply.head == id) {
        let row = Rect::from_min_size(pos2(left, y), vec2(right - left, theme.sizes.input));
        reply_row(ui, theme, head, row, reply, lead, actions);
    }
}

fn reply_row(
    ui: &mut Ui,
    theme: &Theme,
    head: &HeadUi,
    row: Rect,
    reply: &mut Reply,
    lead: SessionId,
    actions: &mut Vec<HeadsAction>,
) {
    let c = theme.colors;
    let id = head.row.id;
    let hid = id.0;
    let send_side = theme.sizes.send_btn;
    let send_rect = Rect::from_center_size(
        pos2(row.right() - send_side / 2.0, row.center().y),
        vec2(send_side, send_side),
    );
    let field = Rect::from_min_max(
        row.min,
        pos2(send_rect.left() - theme.space.s8, row.bottom()),
    );
    let hint = crate::composer::head::hint_for(&head_display_name(&head.row));
    let edit_id = ui.scope_id().with(("team-reply", hid));
    let focused = ui.memory(|memory| memory.has_focus(edit_id));
    ui.painter().rect(
        field,
        CornerRadius::same(theme.radii.r9),
        c.bg,
        Stroke::new(1.0, if focused { c.accent } else { c.border }),
        StrokeKind::Inside,
    );
    let mut input_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(field.shrink2(vec2(theme.space.s10, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let edit = egui::TextEdit::singleline(&mut reply.draft)
        .id(edit_id)
        .hint_text(
            egui::RichText::new(&hint)
                .font(font_regular(theme.text.button))
                .color(c.text_muted),
        )
        .frame(egui::Frame::NONE)
        .font(font_regular(theme.text.button))
        .desired_width(f32::INFINITY);
    let response = input_ui.add(edit);
    AgentControl::text_input(format!("team.head.reply:{hid}"), hint.as_str()).attach(ui, &response);
    if reply.focus {
        response.request_focus();
        response.scroll_to_me(None);
    }
    let can_send = !reply.draft.trim().is_empty();
    let send = ui.interact(
        send_rect,
        ui.scope_id().with(("team-reply-send", hid)),
        if can_send {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    ui.painter().circle_filled(
        send_rect.center(),
        send_side / 2.0,
        if can_send { c.primary_bg } else { c.border },
    );
    let glyph = theme.sizes.icon_button_glyph + 1.0;
    ARROW_UP.paint(
        ui,
        Rect::from_center_size(send_rect.center(), vec2(glyph, glyph)),
        theme.send_ink(can_send),
    );
    AgentControl::button(format!("team.head.reply.send:{hid}"), "Send")
        .enabled(can_send, "type a message first")
        .attach(ui, &send);
    let entered = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let escaped = (response.has_focus() || response.lost_focus())
        && ui.input(|input| input.key_pressed(egui::Key::Escape));
    if escaped {
        reply.close = true;
    } else if (entered || send.clicked()) && can_send {
        actions.push(HeadsAction::Send {
            lead,
            head: id,
            message: reply.draft.trim().to_owned(),
        });
        reply.draft.clear();
        response.request_focus();
    }
    if let Some(error) = &reply.error {
        let top = row.bottom() + ide_gap(theme);
        paint_text(
            ui.painter(),
            pos2(row.left(), top),
            error,
            font_regular(theme.text.small),
            c.error,
            row.width(),
        );
    }
}

fn empty_note(ui: &mut Ui, theme: &Theme, rect: Rect, pair_on: bool, project: bool) {
    let c = theme.colors;
    let title = if pair_on {
        HEADS_WAITING_TITLE
    } else {
        HEADS_EMPTY_TITLE
    };
    let painter = ui.painter();
    let mut y = rect.top() + theme.space.s22;
    let galley = one_line(
        painter,
        title,
        font_regular(theme.text.dense),
        c.text_muted,
        rect.width(),
    );
    let h = galley.size().y;
    painter.galley(
        pos2(rect.center().x - galley.size().x / 2.0, y),
        galley,
        c.text_muted,
    );
    y += h + theme.space.s6;
    if !pair_on {
        let lines = if project {
            HEADS_HOWTO
        } else {
            HEADS_NO_PROJECT
        };
        for line in lines {
            let galley = one_line(
                painter,
                line,
                font_regular(theme.text.small),
                c.text_disabled,
                rect.width(),
            );
            let h = galley.size().y;
            painter.galley(
                pos2(rect.center().x - galley.size().x / 2.0, y),
                galley,
                c.text_disabled,
            );
            y += h;
        }
    }
}

pub fn show_team_panel(ui: &mut Ui, theme: &Theme, state: &AgentState) -> Vec<HeadsAction> {
    show_team(ui, theme, state, None)
}

pub fn show_team_compact(ui: &mut Ui, theme: &Theme, state: &mut AgentState) -> Vec<HeadsAction> {
    let mut compact = Compact {
        open: state.head_tab,
        reply: None,
        toggle: None,
    };
    let lead = state.selected;
    let replying = state.head_reply.and_then(|id| {
        let head = state.heads.get(&lead?)?.head(id)?;
        follow_up_off(head)
            .is_none()
            .then_some((id, head.row.session))
    });
    if let Some((head, session)) = replying {
        let error = lead
            .and_then(|lead| state.session_ui.get(&lead))
            .and_then(|ui| ui.head_error.clone());
        compact.reply = Some(Reply {
            head,
            session,
            draft: std::mem::take(&mut state.ui_for(session).draft),
            focus: std::mem::take(&mut state.head_reply_focus),
            error,
            close: false,
        });
    }
    let actions = show_team(ui, theme, state, Some(&mut compact));
    if let Some(reply) = compact.reply {
        state.ui_for(reply.session).draft = reply.draft;
        if reply.close {
            state.head_reply = None;
        }
    }
    if let Some(head) = compact.toggle {
        state.head_reply = (state.head_reply != Some(head)).then_some(head);
        state.head_reply_focus = state.head_reply.is_some();
        ui.ctx().request_repaint();
    }
    actions
}

fn show_team(
    ui: &mut Ui,
    theme: &Theme,
    state: &AgentState,
    mut compact: Option<&mut Compact>,
) -> Vec<HeadsAction> {
    let c = theme.colors;
    let mut actions = Vec::new();
    let area = ui.max_rect();
    let gap = theme.space.s8;
    let lead = state.selected;
    let empty = HeadsModel::default();
    let model = lead
        .and_then(|lead| state.heads.get(&lead))
        .unwrap_or(&empty);

    let painter = ui.painter().clone();
    let ide = compact.is_some();
    let lead_top = if ide {
        area.top()
    } else {
        area.top() + HEADER_HEIGHT + gap
    };
    if !ide {
        let title =
            painter.layout_no_wrap("Team".to_owned(), font_semibold(theme.text.base), c.text);
        let title_width = title.size().x;
        let line = area.top() + theme.title_line() - theme.sizes.panel_pad;
        let top = line - title.size().y / 2.0;
        let baseline = top + title.size().y;
        painter.galley(pos2(area.left() + theme.space.s4, top), title, c.text);
        let counts = if lead.is_some() && model.open_count() > 0 {
            counts_text(model)
        } else {
            "none".to_owned()
        };
        let room = area.width() - title_width - theme.space.s4 * 2.0 - gap;
        let counts_galley = one_line(
            &painter,
            &counts,
            font_regular(theme.text.small),
            c.text_muted,
            room,
        );
        painter.galley(
            pos2(
                area.left() + theme.space.s4 + title_width + gap,
                baseline - counts_galley.size().y - 1.0,
            ),
            counts_galley,
            c.text_muted,
        );
    }

    let Some(lead) = lead else {
        let rect = Rect::from_min_max(pos2(area.left(), lead_top), area.max);
        empty_note(ui, theme, rect, false, state.project.is_some());
        return actions;
    };

    let pair_on = state
        .sessions
        .iter()
        .find(|row| row.session.id == lead)
        .is_some_and(|row| row.settings.pair.is_some())
        || model.pair().is_some();
    let now = forge_core::now_ms();
    let team = Team {
        theme,
        lead,
        focus: match &compact {
            Some(compact) => compact.open.map_or(Focus::Lead, Focus::Head),
            None => state.focus_of(lead),
        },
        engines: &state.engines,
        now,
    };

    let lead_rect = Rect::from_min_size(
        pos2(area.left(), lead_top),
        vec2(area.width(), lead_card_height(&team)),
    );
    if paint_lead_card(ui, &team, state, lead_rect).clicked() {
        actions.push(HeadsAction::Focus { lead, head: None });
    }

    let footer_height = if ide { 0.0 } else { FOOTER_HEIGHT };
    let footer = Rect::from_min_max(pos2(area.left(), area.bottom() - footer_height), area.max);
    let list_rect = Rect::from_min_max(
        pos2(area.left(), lead_rect.bottom() + gap),
        pos2(area.right(), footer.top() - if ide { 0.0 } else { gap }),
    );

    let shown: Vec<&HeadUi> = model
        .rows()
        .filter(|head| head.is_open() || team.focus == Focus::Head(head.row.id))
        .collect();
    if shown.is_empty() {
        empty_note(ui, theme, list_rect, pair_on, state.project.is_some());
    } else if list_rect.height() > 1.0 {
        let mut list_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(list_rect)
                .id_salt(("team-list", ide)),
        );
        list_ui.set_clip_rect(list_rect.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut list_ui, |ui| {
                let heights: Vec<f32> = shown
                    .iter()
                    .map(|head| match &compact {
                        Some(compact) => ide_card_height(&team, head, compact.reply.as_ref()),
                        None => head_card_height(&team, head),
                    })
                    .collect();
                let total = heights.iter().sum::<f32>() + gap * (heights.len() - 1) as f32;
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::hover());
                let visible = ui.clip_rect();
                let mut y = rect.top();
                for (head, height) in shown.iter().zip(&heights) {
                    let card =
                        Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), *height));
                    y += height + gap;
                    let typing = compact.as_ref().is_some_and(|compact| {
                        compact
                            .reply
                            .as_ref()
                            .is_some_and(|reply| reply.head == head.row.id)
                    });
                    if !typing && (card.bottom() < visible.top() || card.top() > visible.bottom()) {
                        continue;
                    }
                    match compact.as_deref_mut() {
                        Some(compact) => {
                            paint_ide_card(ui, &team, head, card, compact, &mut actions);
                        }
                        None => paint_head_card(ui, &team, head, card, &mut actions),
                    }
                }
            });
    }

    if model.running_count() > 0 {
        ui.ctx()
            .request_repaint_after(Duration::from_secs(REFRESH_SECONDS));
    }
    if ide {
        return actions;
    }
    let text = footer_text(state, lead);
    let stoppable = state.stop_all_off(lead).is_none();
    let stop = Btn::new("team.stop_all", "Stop all").danger().protected();
    let stop_width = if stoppable {
        stop.natural_width(ui, theme)
    } else {
        0.0
    };
    let stop_rect = Rect::from_min_size(
        pos2(
            footer.right() - stop_width,
            footer.center().y - theme.sizes.button / 2.0,
        ),
        vec2(stop_width, theme.sizes.button),
    );
    if stoppable {
        let mut footer_ui = ui.new_child(UiBuilder::new().max_rect(stop_rect));
        if stop.show(&mut footer_ui, theme).clicked() {
            actions.push(HeadsAction::StopAll { lead });
        }
    }
    let galley = one_line(
        &painter,
        &text,
        font_regular(theme.text.small),
        c.text_muted,
        footer.width() - stop_width - gap - theme.space.s4,
    );
    painter.galley(
        pos2(
            footer.left() + theme.space.s4,
            footer.center().y - galley.size().y / 2.0,
        ),
        galley,
        c.text_muted,
    );
    actions
}
