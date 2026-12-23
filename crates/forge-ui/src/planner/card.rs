use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use forge_core::ipc_m8::Column;
use forge_core::views_m8::{CardRow, ChecksLine};
use forge_core::{Event, ProjectId, UnixMs};

use crate::agent::{PortCommandId, PortOutcome};
use crate::drive::mark::AgentControl;
use crate::icons::{self, Icon};
use crate::kit::StateDot;
use crate::settings::kit::{Interaction, Tone, face, interaction, paint_face};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const MARK_DONE: &str = "Mark done";
pub const REVIEW: &str = "Review and decide →";
pub const ANSWER: &str = "Answer";
pub const AGENT_SAYS_DONE: &str = "agent says done";
pub const RAN_BEFORE_CLAIM: &str = "ran before the claim";
pub const PEOPLE_ONLY: &str = "People only: an agent can never press this";
pub const BRIEF_READY: &str = "Brief ready";
pub const NOT_STARTED: &str = "not started";
pub const YOUR_CHECK: &str = "your check";
pub const DONE_ACTION: &str = "planner.card.done";
const BORDER: f32 = 1.0;
const LIFTED: f32 = 0.4;
const TITLE_ROWS: usize = 2;
const TEXT_ROWS: usize = 2;
const ASK_ROWS: usize = 4;

#[derive(Debug, Default)]
pub struct State {}

pub fn apply(_state: &mut State, _id: PortCommandId, _result: &Result<PortOutcome, String>) {}

pub fn event(_state: &mut State, _event: &Event) {}

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub gap: f32,
    pub inset: egui::Vec2,
    pub all_projects: bool,
}

impl Metrics {
    pub fn of(theme: &Theme) -> Self {
        let s = theme.space;
        Metrics {
            gap: (s.s6 + s.s8) / 2.0,
            inset: vec2((s.s10 + s.s12) / 2.0 + BORDER, s.s10 + BORDER),
            all_projects: false,
        }
    }

    pub fn height(
        &self,
        painter: &Painter,
        theme: &Theme,
        card: &CardRow,
        ask: Option<AskKind>,
        width: f32,
    ) -> f32 {
        let blocks = blocks(painter, theme, self, card, (None, ask), width);
        let stacked: f32 = blocks.iter().map(|block| block.height(theme)).sum();
        2.0 * self.inset.y + stacked + self.gap * blocks.len().saturating_sub(1) as f32
    }
}

struct Chip {
    at: egui::Vec2,
    size: egui::Vec2,
    text: Arc<Galley>,
}

enum Block {
    Text(Arc<Galley>),
    Marked {
        icon: Icon,
        ink: Color32,
        text: Arc<Galley>,
    },
    Progress {
        done: u8,
        total: u8,
        count: Arc<Galley>,
        next: Option<Arc<Galley>>,
    },
    Ask {
        text: Arc<Galley>,
        lock: bool,
    },
    Chips {
        chips: Vec<Chip>,
        height: f32,
    },
    Button(&'static str),
    Foot {
        left: Arc<Galley>,
        right: Option<Arc<Galley>>,
    },
}

fn button_height(theme: &Theme) -> f32 {
    theme.sizes.small_btn + theme.space.s2
}

fn progress_row(theme: &Theme, count: &Galley) -> f32 {
    count.size().y.max(theme.space.s14)
}

impl Block {
    fn height(&self, theme: &Theme) -> f32 {
        match self {
            Block::Text(text) => text.size().y,
            Block::Marked { text, .. } => text.size().y.max(theme.space.s14),
            Block::Progress { count, next, .. } => {
                progress_row(theme, count)
                    + next
                        .as_ref()
                        .map_or(0.0, |next| next.size().y + theme.space.s4)
            }
            Block::Ask { text, .. } => text.size().y + 2.0 * theme.space.s6,
            Block::Chips { height, .. } => *height,
            Block::Button(_) => button_height(theme),
            Block::Foot { left, right } => right
                .as_ref()
                .map_or(left.size().y, |right| left.size().y.max(right.size().y)),
        }
    }
}

struct Type {
    font: FontId,
    ink: Color32,
    line: f32,
    rows: usize,
}

fn set(painter: &Painter, text: &str, width: f32, look: Type) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: look.font,
            color: look.ink,
            line_height: Some(look.line),
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: width.max(0.0),
        max_rows: look.rows,
        break_anywhere: look.rows == 1,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

fn chips(
    painter: &Painter,
    theme: &Theme,
    labels: &[(&str, Color32)],
    width: f32,
) -> (Vec<Chip>, f32) {
    let t = theme.text;
    let s = theme.space;
    let pad = vec2((s.s6 + s.s8) / 2.0, s.s2 / 2.0);
    let gap = (s.s4 + s.s6) / 2.0;
    let mut out = Vec::new();
    let mut at = egui::Vec2::ZERO;
    let mut row = 0.0f32;
    for (label, ink) in labels {
        let look = Type {
            font: font_regular(t.chip),
            ink: *ink,
            line: t.chip * t.line,
            rows: 1,
        };
        let text = set(painter, label, width - 2.0 * pad.x, look);
        let size = text.size() + 2.0 * pad;
        if at.x > 0.0 && at.x + size.x > width {
            at = vec2(0.0, at.y + row + gap);
            row = 0.0;
        }
        out.push(Chip { at, size, text });
        at.x += size.x + gap;
        row = row.max(size.y);
    }
    (out, at.y + row)
}

pub fn agent_line(card: &CardRow) -> String {
    match card.heads.1 {
        0 => card.agent.clone(),
        1 => format!("{} + 1 head", card.agent),
        n => format!("{} + {n} heads", card.agent),
    }
}

fn blocks(
    painter: &Painter,
    theme: &Theme,
    m: &Metrics,
    card: &CardRow,
    (names, asked): (Option<&HashMap<ProjectId, String>>, Option<AskKind>),
    width: f32,
) -> Vec<Block> {
    let c = theme.colors;
    let t = theme.text;
    let s = theme.space;
    let inner = width - 2.0 * m.inset.x;
    let done = card.column == Column::Done;
    let small = |ink: Color32, rows: usize| Type {
        font: font_regular(t.small),
        ink,
        line: t.small * 1.4,
        rows,
    };
    let fine = |ink: Color32| Type {
        font: font_regular(t.chip),
        ink,
        line: t.chip * t.line,
        rows: 1,
    };
    let marked = inner - s.s14 - s.s6;
    let title = Type {
        font: font_semibold(t.card_title),
        ink: if done { c.text_muted } else { c.text },
        line: t.card_title * 1.3,
        rows: TITLE_ROWS,
    };
    let mut out = vec![Block::Text(set(painter, &card.title, inner, title))];
    if m.all_projects {
        let mut scratch = String::new();
        let name = match names {
            Some(names) => project_name(names, card.project, &mut scratch),
            None => "project",
        };
        out.push(Block::Text(set(
            painter,
            name,
            inner,
            small(c.text_muted, 1),
        )));
    }
    if card.column == Column::Queued && card.brief {
        out.push(Block::Marked {
            icon: icons::FILES,
            ink: c.text_muted,
            text: set(painter, BRIEF_READY, marked, small(c.text_2, 1)),
        });
    }
    let (finished, total) = card.steps;
    if total > 0 && !done {
        let next = match card.column {
            Column::Review => Some(YOUR_CHECK),
            Column::Queued | Column::Running | Column::NeedsYou | Column::Done => {
                card.next.as_deref()
            }
        };
        out.push(Block::Progress {
            done: finished,
            total,
            count: set(
                painter,
                &format!("{finished} of {total}"),
                inner,
                fine(c.text_2),
            ),
            next: next.map(|next| {
                set(
                    painter,
                    &format!("Next: {next}"),
                    inner,
                    small(c.text_2, TEXT_ROWS),
                )
            }),
        });
    }
    match card.column {
        Column::NeedsYou => {
            if let Some(ask) = &card.ask {
                let lock = asked == Some(AskKind::Approval);
                let room = inner - 2.0 * s.s8 - if lock { s.s14 + s.s6 } else { 0.0 };
                out.push(Block::Ask {
                    text: set(painter, &ask.what, room, small(c.needs_text, ASK_ROWS)),
                    lock,
                });
                if let Some(kind) = asked {
                    out.push(Block::Button(match kind {
                        AskKind::Approval => REVIEW,
                        AskKind::Plan => ANSWER,
                    }));
                }
            }
        }
        Column::Review => {
            let mut labels: Vec<(Cow<'static, str>, Color32)> = Vec::new();
            if card.claim.is_some() {
                labels.push((Cow::Borrowed(AGENT_SAYS_DONE), c.text_2));
            }
            if let Some(checks) = &card.checks {
                let claimed = card.claim.as_ref().map(|claim| claim.at_ms);
                let (label, tone, before) = checks_chip(checks, claimed);
                let ink = match tone {
                    CheckTone::Pass => c.ok,
                    CheckTone::Fail => c.error,
                    CheckTone::Pending => c.text_muted,
                };
                labels.push((label, ink));
                if before {
                    labels.push((Cow::Borrowed(RAN_BEFORE_CLAIM), c.text_muted));
                }
            }
            if !labels.is_empty() {
                let labels: Vec<(&str, Color32)> = labels
                    .iter()
                    .map(|(label, ink)| (label.as_ref(), *ink))
                    .collect();
                let (chips, height) = chips(painter, theme, &labels, inner);
                out.push(Block::Chips { chips, height });
            }
            out.push(Block::Button(MARK_DONE));
        }
        Column::Done => {
            if let Some(result) = &card.result {
                out.push(Block::Marked {
                    icon: icons::CHECK,
                    ink: c.ok,
                    text: set(painter, result, marked, small(c.text_muted, TEXT_ROWS)),
                });
            }
        }
        Column::Running | Column::Queued => {}
    }
    let right = match (card.column, card.days_left) {
        (Column::Queued, _) => None,
        (Column::Done, Some(days)) if days > 0 => Some(days_left_text(days)),
        _ => (card.tokens > 0).then(|| format!("{} tokens", tokens_text(card.tokens))),
    }
    .map(|text| set(painter, &text, inner, fine(c.text_muted)));
    let room = inner - right.as_ref().map_or(0.0, |right| right.size().x + s.s6);
    let left = if card.column == Column::Queued {
        NOT_STARTED.to_owned()
    } else {
        agent_line(card)
    };
    out.push(Block::Foot {
        left: set(painter, &left, room, fine(c.text_muted)),
        right,
    });
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Select,
    Open,
    MarkDone,
    Review,
    Answer,
    DragStart,
}

pub struct Output {
    pub body: Response,
    pub intent: Option<Intent>,
}

pub struct View<'a> {
    pub names: &'a HashMap<ProjectId, String>,
    pub selected: bool,
    pub lifted: bool,
    pub ask: Option<AskKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskKind {
    Approval,
    Plan,
}

pub fn state_dot(column: Column) -> Option<StateDot> {
    match column {
        Column::Queued => Some(StateDot::Idle),
        Column::Running => Some(StateDot::Running),
        Column::NeedsYou => Some(StateDot::Waiting),
        Column::Review => None,
        Column::Done => Some(StateDot::Done),
    }
}

pub fn dot_colour(theme: &Theme, column: Column) -> Color32 {
    state_dot(column).map_or(theme.colors.review, |dot| dot.ink(theme))
}

pub fn tokens_text(tokens: u64) -> Cow<'static, str> {
    match tokens {
        0..=999 => Cow::Owned(tokens.to_string()),
        1_000..=9_999 => Cow::Owned(format!("{:.1}k", tokens as f64 / 1_000.0)),
        10_000..=999_999 => Cow::Owned(format!("{}k", tokens / 1_000)),
        _ => Cow::Owned(format!("{:.1}m", tokens as f64 / 1_000_000.0)),
    }
}

pub fn days_left_text(days: u8) -> String {
    match days {
        1 => "leaves in 1 day".to_owned(),
        n => format!("leaves in {n} days"),
    }
}

pub fn checks_chip(
    checks: &ChecksLine,
    claimed_ms: Option<UnixMs>,
) -> (Cow<'static, str>, CheckTone, bool) {
    match checks.finished_ms {
        None => (Cow::Borrowed("checks running"), CheckTone::Pending, false),
        Some(finished) if checks.failed == 0 && checks.passed == checks.total => (
            Cow::Borrowed("checks pass"),
            CheckTone::Pass,
            claimed_ms.is_some_and(|claimed| finished <= claimed),
        ),
        Some(_) => (
            Cow::Owned(format!(
                "checks fail · {} of {}",
                checks.failed, checks.total
            )),
            CheckTone::Fail,
            false,
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckTone {
    Pending,
    Pass,
    Fail,
}

struct Pen<'a> {
    ui: Option<&'a Ui>,
    painter: Painter,
    theme: &'a Theme,
}

impl Pen<'_> {
    fn button(&self, spec: ButtonSpec, left_top: Pos2, room: f32) -> bool {
        let theme = self.theme;
        let font = font_medium(theme.text.small);
        let width = (crate::theme::text_width(&self.painter, spec.label, font.clone())
            + 2.0 * theme.space.s10)
            .min(room.max(0.0));
        let rect = Rect::from_min_size(left_top, vec2(width, button_height(theme)));
        let mut hovered = false;
        let mut pressed = false;
        let mut clicked = false;
        if let Some(ui) = self.ui {
            let response = ui.interact(rect, ui.scope_id().with(&spec.id), Sense::click());
            let mut control = AgentControl::button(spec.id.as_str(), spec.label)
                .enabled(spec.enabled, "waiting for the daemon's answer");
            if let Some(action) = spec.action {
                control = control.action(action);
            }
            if spec.protected {
                control = control.protected();
            }
            control.attach(ui, &response);
            hovered = response.hovered() && spec.enabled;
            pressed = response.is_pointer_button_down_on() && spec.enabled;
            clicked = response.clicked() && spec.enabled;
            if spec.protected {
                let _ = response.on_hover_text(PEOPLE_ONLY);
            }
        }
        let state = match (pressed, hovered) {
            (true, _) => Interaction::Pressed,
            (false, true) => Interaction::Hovered,
            (false, false) => Interaction::Rest,
        };
        let look = face(theme, Tone::Plain, spec.enabled.then_some(state));
        paint_face(&self.painter, theme, rect, look);
        let ink = look.ink;
        let label = crate::elide::one_line(
            &self.painter,
            spec.label,
            font,
            ink,
            width - 2.0 * theme.space.s10,
        );
        let top_left = rect.center() - label.size() / 2.0;
        self.painter.galley(top_left, label, ink);
        clicked
    }
}

struct ButtonSpec {
    id: String,
    label: &'static str,
    protected: bool,
    enabled: bool,
    action: Option<&'static str>,
}

pub fn show(
    ui: &Ui,
    theme: &Theme,
    m: &Metrics,
    rect: Rect,
    card: &CardRow,
    view: &View<'_>,
) -> Output {
    let body = ui.interact(
        rect,
        ui.scope_id().with(("planner.card", card.session.0)),
        Sense::click_and_drag(),
    );
    AgentControl::row(
        format!("planner.card:{}", card.session.0),
        card.title.as_str(),
    )
    .selected(view.selected)
    .attach(ui, &body);
    let mut intent = None;
    if body.drag_started() {
        intent = Some(Intent::DragStart);
    } else if body.double_clicked() {
        intent = Some(Intent::Open);
    } else if body.clicked() {
        intent = Some(Intent::Select);
    }
    let mut painter = ui.painter().clone();
    if view.lifted {
        painter.multiply_opacity(LIFTED);
    }
    let fill = match interaction(&body) {
        Interaction::Pressed => theme.colors.selected,
        _ if (body.contains_pointer() || view.selected) && !view.lifted => theme.colors.hover,
        _ => theme.colors.card_bg(),
    };
    let pen = Pen {
        ui: Some(ui),
        painter,
        theme,
    };
    if let Some(found) = draw(&pen, m, rect, card, view, fill) {
        intent = Some(found);
    }
    Output { body, intent }
}

pub fn paint_ghost(
    painter: Painter,
    theme: &Theme,
    m: &Metrics,
    rect: Rect,
    card: &CardRow,
    names: &HashMap<ProjectId, String>,
) {
    let pen = Pen {
        ui: None,
        painter,
        theme,
    };
    let view = View {
        names,
        selected: true,
        lifted: false,
        ask: None,
    };
    draw(&pen, m, rect, card, &view, theme.colors.card_bg());
}

fn border_colour(theme: &Theme, card: &CardRow, selected: bool) -> Color32 {
    let c = theme.colors;
    if selected {
        return dot_colour(theme, card.column);
    }
    match card.column {
        Column::NeedsYou => c.needs_border,
        Column::Running | Column::Queued | Column::Review | Column::Done => c.border_strong,
    }
}

fn project_name<'a>(
    names: &'a HashMap<ProjectId, String>,
    project: ProjectId,
    scratch: &'a mut String,
) -> &'a str {
    match names.get(&project) {
        Some(name) => name.as_str(),
        None => {
            scratch.clear();
            scratch.push_str("project ");
            scratch.push_str(&project.0.to_string());
            scratch.as_str()
        }
    }
}

fn draw(
    pen: &Pen<'_>,
    m: &Metrics,
    rect: Rect,
    card: &CardRow,
    view: &View<'_>,
    fill: Color32,
) -> Option<Intent> {
    let theme = pen.theme;
    let c = theme.colors;
    let s = theme.space;
    let painter = &pen.painter;
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        fill,
        Stroke::new(BORDER, border_colour(theme, card, view.selected)),
        StrokeKind::Inside,
    );
    let left = rect.left() + m.inset.x;
    let inner = rect.width() - 2.0 * m.inset.x;
    let right = left + inner;
    let mut y = rect.top() + m.inset.y;
    let mut intent = None;
    let icon = |at: Pos2, row: f32, icon: Icon, ink: Color32| {
        if let Some(ui) = pen.ui {
            let side = vec2(s.s14, s.s14);
            let top = at.y + (row - side.y).max(0.0) / 2.0;
            icon.paint(ui, Rect::from_min_size(pos2(at.x, top), side), ink);
        }
    };
    let shown = (Some(view.names), view.ask);
    for block in blocks(painter, theme, m, card, shown, rect.width()) {
        let height = block.height(theme);
        match block {
            Block::Text(text) => painter.galley(pos2(left, y), text, c.text),
            Block::Marked {
                icon: mark,
                ink,
                text,
            } => {
                let first = text.rows.first().map_or(height, |row| row.rect().height());
                icon(pos2(left, y), first, mark, ink);
                painter.galley(pos2(left + s.s14 + s.s6, y), text, c.text_2);
            }
            Block::Progress {
                done,
                total,
                count,
                next,
            } => {
                let row = progress_row(theme, &count);
                icon(pos2(left, y), row, icons::STEPS, c.text_muted);
                let gap = (s.s6 + s.s8) / 2.0;
                let from = left + s.s14 + gap;
                let to = right - count.size().x - gap;
                let bar = Rect::from_min_size(
                    pos2(from, y + (row - s.s4) / 2.0),
                    vec2((to - from).max(0.0), s.s4),
                );
                let radius = CornerRadius::same(s.s2 as u8);
                painter.rect_filled(bar, radius, c.border_strong);
                let part = f32::from(done.min(total)) / f32::from(total.max(1));
                let filled = Rect::from_min_size(bar.min, vec2(bar.width() * part, bar.height()));
                painter.rect_filled(filled, radius, c.ok);
                let at = pos2(right - count.size().x, y + (row - count.size().y) / 2.0);
                painter.galley(at, count, c.text_2);
                if let Some(next) = next {
                    painter.galley(pos2(left, y + row + s.s4), next, c.text_2);
                }
            }
            Block::Ask { text, lock } => {
                let box_rect = Rect::from_min_size(pos2(left, y), vec2(inner, height));
                painter.rect_filled(box_rect, CornerRadius::same(theme.radii.r8), c.ask_bg);
                let mut x = box_rect.left() + s.s8;
                if lock {
                    icon(pos2(x, y + s.s6), s.s14, icons::LOCK, c.needs_text);
                    x += s.s14 + s.s6;
                }
                painter.galley(pos2(x, y + s.s6), text, c.needs_text);
            }
            Block::Chips { chips, .. } => {
                for chip in chips {
                    let at = pos2(left, y) + chip.at;
                    painter.rect_filled(
                        Rect::from_min_size(at, chip.size),
                        CornerRadius::same(theme.radii.r6),
                        c.panel,
                    );
                    let inside = at + (chip.size - chip.text.size()) / 2.0;
                    painter.galley(inside, chip.text, c.text_2);
                }
            }
            Block::Button(label) => {
                let done = label == MARK_DONE;
                let kind = match label {
                    MARK_DONE => "planner.card.done",
                    REVIEW => "planner.review",
                    _ => "planner.answer",
                };
                let spec = ButtonSpec {
                    id: format!("{kind}:{}", card.session.0),
                    label,
                    protected: label != REVIEW,
                    enabled: true,
                    action: done.then_some(DONE_ACTION),
                };
                if pen.button(spec, pos2(left, y), inner) {
                    intent = Some(match label {
                        MARK_DONE => Intent::MarkDone,
                        REVIEW => Intent::Review,
                        _ => Intent::Answer,
                    });
                }
            }
            Block::Foot {
                left: agent,
                right: tail,
            } => {
                painter.galley(pos2(left, y), agent, c.text_muted);
                if let Some(tail) = tail {
                    painter.galley(pos2(right - tail.size().x, y), tail, c.text_muted);
                }
            }
        }
        y += height + m.gap;
    }
    intent
}
