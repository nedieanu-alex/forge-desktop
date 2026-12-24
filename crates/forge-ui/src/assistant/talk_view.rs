use std::sync::Arc;

use egui::epaint::text::LayoutJob;
use egui::text::TextFormat;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::shape::{Place, REACH};
use super::view::WorkPlace;
use crate::drive::AgentControl;
use crate::icons::{self, Icon};
use crate::theme::{Theme, font_medium, font_regular, font_semibold, text_width};

const WORDS: f32 = 660.0;
const CARDS: f32 = 620.0;
const WORK: f32 = 206.0;
const LINE: f32 = 1.42;
const HIT: f32 = 1.33;
const LEAST_BALL: f32 = 36.0;
const LEAST_BALL_OVER_CARDS: f32 = 24.0;
const LEAST_CARDS: f32 = 186.0;
const LEAST_ROWS: f32 = 3.0;
const TOP: f32 = 58.0;
const RAISED: f32 = 0.18;
const BALANCED_ROWS: usize = 5;
const STATE_COLUMN: f32 = 112.0;
const SPARE_WORDS: f32 = 170.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TalkAction {
    Ball,
    Mute,
    Unmute,
    Minimize,
    FullScreen,
    Type,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Main<'a> {
    Hint(&'a str),
    Heard(&'a str),
    Said {
        lines: &'a [String],
        begun: usize,
    },
    Invite {
        title: &'a str,
        body: &'a str,
        bad: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Words<'a> {
    pub above: Option<&'a str>,
    pub main: Main<'a>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Needs {
    pub foot: f32,
    pub cards: f32,
    pub work: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Plan {
    pub header: Rect,
    pub ball: Place,
    pub state: Rect,
    pub words: Rect,
    pub cards: Rect,
    pub work: WorkPlace,
}

fn line_height(theme: &Theme) -> f32 {
    (theme.text.page_title * LINE).round()
}

fn state_height(theme: &Theme) -> f32 {
    (theme.text.base * theme.text.line).round()
}

pub fn cards_room(theme: &Theme, height: f32, foot: f32) -> f32 {
    let ball = 2.0 * HIT * LEAST_BALL_OVER_CARDS;
    let words = theme.space.s18 + state_height(theme) + theme.space.s16 + 2.0 * line_height(theme);
    let left = height - TOP - ball - words - 2.0 * theme.space.s14 - foot;
    left.min(height * 0.45).max(LEAST_CARDS)
}

pub fn pills_foot(theme: &Theme) -> f32 {
    theme.sizes.talk_pill + theme.space.s22 + theme.space.s8
}

impl Plan {
    pub fn new(theme: &Theme, area: Rect, needs: &Needs) -> Self {
        let pad = theme.space.s14;
        let header = Rect::from_min_size(
            area.min + vec2(pad, theme.space.s10),
            vec2(area.width() - 2.0 * pad, theme.sizes.button),
        );
        let bottom = area.bottom() - needs.foot;
        let full = theme.sizes.talk_ball;
        let side_width = WORK + theme.space.s22;
        let wide = (area.width() - WORDS) / 2.0 >= side_width;
        let strip = if needs.work && !wide && needs.cards == 0.0 {
            theme.sizes.row + theme.space.s8
        } else {
            0.0
        };
        let cards = if needs.cards > 0.0 {
            needs.cards + theme.space.s14
        } else {
            0.0
        };
        let gap = theme.space.s18;
        let above = state_height(theme) + theme.space.s14;
        let least = LEAST_ROWS * line_height(theme) + above;
        let fixed = gap + state_height(theme) + theme.space.s16 + cards + strip + theme.space.s14;
        let start = area.top() + TOP;
        let room = bottom - start - fixed - least;
        let smallest = if needs.cards > 0.0 {
            LEAST_BALL_OVER_CARDS
        } else {
            LEAST_BALL
        };
        let radius = (room / (2.0 * HIT)).clamp(smallest, full);
        let slack = (room - 2.0 * HIT * radius).max(0.0) * RAISED;
        let centre = pos2(area.center().x, start + slack + HIT * radius);
        let width = WORDS.min(area.width() - 2.0 * theme.space.s22);
        let state = Rect::from_center_size(
            pos2(
                centre.x,
                centre.y + HIT * radius + gap + state_height(theme) / 2.0,
            ),
            vec2(width, state_height(theme)),
        );
        let end = (bottom - theme.space.s14 - strip - cards).max(state.bottom());
        let words = Rect::from_min_max(
            pos2(centre.x - width / 2.0, state.bottom() + theme.space.s16),
            pos2(centre.x + width / 2.0, end),
        );
        let card_width = CARDS.min(area.width() - 2.0 * theme.space.s14);
        let work = if !needs.work {
            WorkPlace::None
        } else if wide {
            WorkPlace::Side(Rect::from_min_max(
                pos2(area.right() - side_width, area.top() + TOP),
                pos2(area.right() - theme.space.s12, bottom),
            ))
        } else if needs.cards > 0.0 {
            WorkPlace::None
        } else {
            WorkPlace::Strip(Rect::from_min_size(
                pos2(words.left(), bottom - theme.space.s14 - theme.sizes.row),
                vec2(width, theme.sizes.row),
            ))
        };
        Plan {
            header,
            ball: Place { centre, radius },
            state,
            words,
            cards: Rect::from_min_size(
                pos2(
                    centre.x - card_width / 2.0,
                    words.bottom() + theme.space.s14,
                ),
                vec2(card_width, needs.cards),
            ),
            work,
        }
    }

    pub fn cards_under(&self, theme: &Theme, words: Rect) -> Rect {
        let lift = (self.cards.top() - words.bottom() - theme.space.s22).max(0.0);
        self.cards.translate(vec2(0.0, -lift * (1.0 - RAISED)))
    }
}

pub fn ball(ui: &mut Ui, theme: &Theme, place: Place, label: &str, protected: bool) -> Response {
    let rect = Rect::from_center_size(place.centre, vec2(2.0, 2.0) * place.radius * HIT);
    let response = ui.interact(rect, egui::Id::unique("assistant.ball"), Sense::click());
    let mut control = AgentControl::button("assistant.ball", label);
    if protected {
        control = control.protected();
    }
    control.attach(ui, &response);
    if response.has_focus() {
        ui.painter().circle_stroke(
            place.centre,
            place.radius * (REACH + 0.05),
            Stroke::new(1.0, theme.colors.border_focus),
        );
    }
    let hint = if protected {
        format!("{label}. {}", crate::approvals::PEOPLE_ONLY)
    } else {
        label.to_owned()
    };
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hint)
}

pub fn chip(ui: &mut Ui, theme: &Theme, right: Pos2, name: &str, most: f32) -> Response {
    let c = theme.colors;
    let side = theme.text.base;
    let pad = theme.space.s12;
    let font = font_semibold(theme.text.card_title);
    let room = most - 2.0 * pad - side - theme.space.s6;
    let line = crate::elide::one_line(ui.painter(), name, font, c.text, room);
    let width = line.size().x + 2.0 * pad + side + theme.space.s6;
    let rect = Align2::RIGHT_CENTER.anchor_size(right, vec2(width, theme.sizes.input));
    let response = ui.interact(rect, egui::Id::unique("assistant.menu"), Sense::click());
    AgentControl::button(
        "assistant.menu",
        format!("{name}: name, voice and microphone"),
    )
    .attach(ui, &response);
    let focused = response.has_focus();
    let fill = if response.hovered() || focused {
        c.hover
    } else {
        c.surface
    };
    let edge = if focused { c.border_focus } else { c.border };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r9),
        fill,
        Stroke::new(1.0, edge),
        StrokeKind::Inside,
    );
    let at = pos2(rect.left() + pad, rect.center().y - line.size().y / 2.0);
    ui.painter().galley(at, line, c.text);
    let arrow = pos2(rect.right() - pad - side / 2.0, rect.center().y);
    icons::CHEVRON_DOWN.paint(
        ui,
        Rect::from_center_size(arrow, vec2(side, side)),
        c.text_2,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn state_line(ui: &mut Ui, theme: &Theme, rect: Rect, text: &str, ink: Color32) {
    if text.is_empty() {
        return;
    }
    let line = crate::elide::one_line(
        ui.painter(),
        text,
        font_regular(theme.text.base),
        ink,
        rect.width(),
    );
    let place = Align2::CENTER_CENTER.align_size_within_rect(line.size(), rect);
    let response = ui.interact(place, egui::Id::unique("assistant.state"), Sense::hover());
    AgentControl::info("assistant.state", text).attach(ui, &response);
    if line.elided {
        response.on_hover_text(text);
    }
    ui.painter().galley(place.min, line, ink);
}

fn job(theme: &Theme, sections: &[(&str, Color32)], width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    job.halign = Align::Center;
    for (text, ink) in sections {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font_medium(theme.text.page_title),
                color: *ink,
                line_height: Some(line_height(theme)),
                ..TextFormat::default()
            },
        );
    }
    job
}

fn balanced(ui: &Ui, theme: &Theme, sections: &[(&str, Color32)], width: f32) -> Arc<Galley> {
    let whole = ui.painter().layout_job(job(theme, sections, width));
    let rows = whole.rows.len();
    if !(2..=BALANCED_ROWS).contains(&rows) {
        return whole;
    }
    let (mut low, mut high) = (width / 3.0, width);
    let mut best = whole;
    for _ in 0..6 {
        let middle = ((low + high) / 2.0).round();
        let tried = ui.painter().layout_job(job(theme, sections, middle));
        if tried.rows.len() > rows {
            low = middle;
        } else {
            high = middle;
            best = tried;
        }
    }
    best
}

fn spoken(lines: &[String], begun: usize) -> (String, String) {
    let (now, left) = lines.split_at(begun.min(lines.len()));
    let mut now = now.join(" ");
    if !now.is_empty() && !left.is_empty() {
        now.push(' ');
    }
    (now, left.join(" "))
}

fn row_of(galley: &Galley, chars: usize) -> usize {
    let mut seen = 0;
    for (index, row) in galley.rows.iter().enumerate() {
        seen += row.char_count_including_newline().0;
        if chars < seen {
            return index;
        }
    }
    galley.rows.len().saturating_sub(1)
}

pub fn words(ui: &mut Ui, theme: &Theme, rect: Rect, words: &Words<'_>) -> Rect {
    let c = theme.colors;
    let mut top = rect.top();
    if let Some(above) = words.above {
        let line = crate::elide::one_line(
            ui.painter(),
            above,
            font_regular(theme.text.base),
            c.text_muted,
            rect.width(),
        );
        let place = Rect::from_center_size(
            pos2(rect.center().x, top + line.size().y / 2.0),
            line.size(),
        );
        let response = ui.interact(place, egui::Id::unique("assistant.asked"), Sense::hover());
        AgentControl::info("assistant.asked", above).attach(ui, &response);
        ui.painter().galley(place.min, line, c.text_muted);
        top = place.bottom() + theme.space.s14;
    }
    let (text, galley, focus) = match words.main {
        Main::Hint(text) => (
            text.to_owned(),
            balanced(ui, theme, &[(text, c.text_muted)], rect.width()),
            0,
        ),
        Main::Invite { title, .. } => (
            title.to_owned(),
            balanced(ui, theme, &[(title, c.text)], rect.width()),
            0,
        ),
        Main::Heard(text) => {
            let galley = balanced(ui, theme, &[(text, c.text)], rect.width());
            let last = galley.rows.len().saturating_sub(1);
            (text.to_owned(), galley, last)
        }
        Main::Said { lines, begun } => {
            let (now, left) = spoken(lines, begun);
            let galley = balanced(
                ui,
                theme,
                &[(&now, c.text), (&left, c.unsaid)],
                rect.width(),
            );
            let before = lines
                .iter()
                .take(begun.saturating_sub(1))
                .map(|line| line.chars().count() + 1)
                .sum();
            let row = row_of(&galley, before);
            (format!("{now}{left}"), galley, row)
        }
    };
    let rows = galley.rows.len();
    let fits = (((rect.bottom() - top) / line_height(theme)) as usize).max(1);
    let first = match words.main {
        Main::Heard(_) => rows.saturating_sub(fits),
        _ => focus.min(rows.saturating_sub(fits)),
    };
    let shown = fits.min(rows) as f32 * line_height(theme);
    let place = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), shown));
    let response = ui.interact(place, egui::Id::unique("assistant.words"), Sense::hover());
    AgentControl::info("assistant.words", text).attach(ui, &response);
    let at = pos2(rect.center().x, top - first as f32 * line_height(theme));
    let clip = if rows > fits {
        place.intersect(ui.clip_rect())
    } else {
        ui.clip_rect()
    };
    ui.painter().with_clip_rect(clip).galley(at, galley, c.text);
    let mut used = Rect::from_min_max(rect.min, place.max);
    if let Main::Invite { body, bad, .. } = words.main {
        let ink = if bad { c.error } else { c.text_muted };
        let mut job = LayoutJob::simple(
            body.to_owned(),
            font_regular(theme.text.base),
            ink,
            rect.width(),
        );
        job.halign = Align::Center;
        job.wrap.max_rows = 3;
        let line = ui.painter().layout_job(job);
        let top = place.bottom() + theme.space.s8;
        let place = Rect::from_min_size(
            pos2(rect.center().x - line.size().x / 2.0, top),
            line.size(),
        );
        let response = ui.interact(place, egui::Id::unique("assistant.invite"), Sense::hover());
        AgentControl::info("assistant.invite", body).attach(ui, &response);
        ui.painter().galley(pos2(rect.center().x, top), line, ink);
        used.max.y = place.bottom();
    }
    used
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Raised,
    Plain,
    Inverted,
}

struct Pill<'a> {
    id: &'a str,
    label: &'a str,
    icon: Icon,
    look: Look,
    ink: Color32,
    protected: bool,
    action: TalkAction,
}

#[derive(Debug, Clone, Copy)]
struct PillSize {
    height: f32,
    pad: f32,
    icon: f32,
    gap: f32,
    round: u8,
    font: f32,
    words: bool,
}

impl PillSize {
    fn big(theme: &Theme) -> Self {
        PillSize {
            height: theme.sizes.talk_pill,
            pad: theme.space.s18,
            icon: 18.0,
            gap: theme.space.s8,
            round: theme.radii.r12,
            font: theme.text.base,
            words: true,
        }
    }

    fn small(theme: &Theme, words: bool) -> Self {
        PillSize {
            height: 36.0,
            pad: if words {
                theme.space.s12
            } else {
                theme.space.s10
            },
            icon: 16.0,
            gap: theme.space.s8,
            round: theme.radii.r9,
            font: theme.text.button,
            words,
        }
    }

    fn width(&self, ui: &Ui, label: &str) -> f32 {
        let words = if self.words {
            text_width(ui.painter(), label, font_medium(self.font)) + self.gap
        } else {
            0.0
        };
        (2.0 * self.pad + self.icon + words).ceil()
    }
}

fn pill(ui: &mut Ui, theme: &Theme, pill: &Pill<'_>, size: PillSize, left_centre: Pos2) -> bool {
    let c = theme.colors;
    let rect =
        Align2::LEFT_CENTER.anchor_size(left_centre, vec2(size.width(ui, pill.label), size.height));
    let response = ui.interact(rect, egui::Id::unique(pill.id), Sense::click());
    let mut control = AgentControl::button(pill.id, pill.label);
    if pill.protected {
        control = control.protected();
    }
    control.attach(ui, &response);
    let focused = response.has_focus();
    let hot = response.hovered() || focused;
    let (fill, line, ink) = match pill.look {
        Look::Raised => (if hot { c.hover } else { c.surface_2 }, c.border, pill.ink),
        Look::Plain => (
            if hot { c.hover } else { Color32::TRANSPARENT },
            Color32::TRANSPARENT,
            pill.ink,
        ),
        Look::Inverted => (
            if hot { c.text_2 } else { c.text },
            Color32::TRANSPARENT,
            c.panel,
        ),
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(size.round),
        fill,
        Stroke::new(1.0, if focused { c.border_focus } else { line }),
        StrokeKind::Inside,
    );
    let icon = Rect::from_center_size(
        pos2(rect.left() + size.pad + size.icon / 2.0, rect.center().y),
        vec2(size.icon, size.icon),
    );
    pill.icon.paint(ui, icon, ink);
    if size.words {
        ui.painter().text(
            pos2(icon.right() + size.gap, rect.center().y),
            Align2::LEFT_CENTER,
            pill.label,
            font_medium(size.font),
            ink,
        );
    }
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let response = if pill.protected {
        response.on_hover_text(crate::approvals::PEOPLE_ONLY)
    } else if size.words {
        response
    } else {
        response.on_hover_text(pill.label)
    };
    response.clicked()
}

fn mute_pill<'a>(theme: &Theme, muted: bool) -> Pill<'a> {
    if muted {
        Pill {
            id: "assistant.unmute",
            label: "Unmute",
            icon: icons::MIC_OFF,
            look: Look::Inverted,
            ink: theme.colors.panel,
            protected: true,
            action: TalkAction::Unmute,
        }
    } else {
        Pill {
            id: "assistant.mute",
            label: "Mute",
            icon: icons::MIC,
            look: Look::Raised,
            ink: theme.colors.text,
            protected: false,
            action: TalkAction::Mute,
        }
    }
}

fn end_pill<'a>(theme: &Theme, look: Look) -> Pill<'a> {
    Pill {
        id: "assistant.end",
        label: "End",
        icon: icons::END,
        look,
        ink: theme.colors.error,
        protected: false,
        action: TalkAction::End,
    }
}

fn row(
    ui: &mut Ui,
    theme: &Theme,
    pills: &[Pill<'_>],
    size: PillSize,
    gap: f32,
    left_centre: Pos2,
) -> Option<TalkAction> {
    let mut at = left_centre;
    let mut action = None;
    for one in pills {
        if pill(ui, theme, one, size, at) {
            action = Some(one.action);
        }
        at.x += size.width(ui, one.label) + gap;
    }
    action
}

fn row_width(ui: &Ui, pills: &[Pill<'_>], size: PillSize, gap: f32) -> f32 {
    let all: f32 = pills.iter().map(|pill| size.width(ui, pill.label)).sum();
    all + gap * pills.len().saturating_sub(1) as f32
}

pub fn pills(
    ui: &mut Ui,
    theme: &Theme,
    bottom: Pos2,
    room: f32,
    muted: bool,
    typing: bool,
) -> Option<TalkAction> {
    let c = theme.colors;
    let mut all = vec![
        mute_pill(theme, muted),
        Pill {
            id: "assistant.minimize",
            label: "Minimize",
            icon: icons::TO_BAR,
            look: Look::Raised,
            ink: c.text,
            protected: false,
            action: TalkAction::Minimize,
        },
    ];
    if !typing {
        all.push(Pill {
            id: "assistant.type",
            label: "Type",
            icon: icons::KEYBOARD,
            look: Look::Raised,
            ink: c.text,
            protected: false,
            action: TalkAction::Type,
        });
    }
    all.push(end_pill(theme, Look::Raised));
    let mut size = PillSize::big(theme);
    let gap = theme.space.s10;
    if row_width(ui, &all, size, gap) > room {
        size.words = false;
    }
    let width = row_width(ui, &all, size, gap);
    let left = pos2(
        (bottom.x - width / 2.0).round(),
        bottom.y - size.height / 2.0,
    );
    row(ui, theme, &all, size, gap, left)
}

pub fn small_controls(
    ui: &mut Ui,
    theme: &Theme,
    right_centre: Pos2,
    room: f32,
    muted: bool,
) -> Option<TalkAction> {
    let c = theme.colors;
    let all = [
        mute_pill(theme, muted),
        Pill {
            id: "assistant.words_view",
            label: "Talk view",
            icon: icons::WAVE,
            look: Look::Plain,
            ink: c.text_2,
            protected: false,
            action: TalkAction::FullScreen,
        },
        end_pill(theme, Look::Plain),
    ];
    let mut size = PillSize::small(theme, true);
    size.height = theme.sizes.input;
    let gap = theme.space.s4;
    if row_width(ui, &all, size, gap) > room {
        size.words = false;
        size.pad = theme.space.s8;
    }
    let width = row_width(ui, &all, size, gap);
    let left = pos2(right_centre.x - width, right_centre.y);
    row(ui, theme, &all, size, gap, left)
}

pub struct Bar<'a> {
    pub name: &'a str,
    pub state: &'a str,
    pub state_ink: Color32,
    pub main: Main<'a>,
    pub muted: bool,
    pub ball: &'a str,
}

pub fn bar_ball(theme: &Theme, rect: Rect) -> Place {
    let hit = rect.height() - theme.space.s8 - 1.0;
    Place {
        centre: pos2(rect.left() + theme.space.s8 + hit / 2.0, rect.center().y),
        radius: hit / (2.0 * HIT),
    }
}

pub fn bar_frame(ui: &Ui, theme: &Theme, rect: Rect) {
    let c = theme.colors;
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r14),
        c.surface_2,
        Stroke::new(1.0, c.edge),
        StrokeKind::Inside,
    );
}

pub fn bar(ui: &mut Ui, theme: &Theme, rect: Rect, view: &Bar<'_>) -> Option<TalkAction> {
    let c = theme.colors;
    let mut action = None;
    let place = bar_ball(theme, rect);
    if ball(ui, theme, place, view.ball, false).clicked() {
        action = Some(TalkAction::Ball);
    }
    let gap = theme.space.s14;
    let left = place.centre.x + place.radius * HIT + gap;
    let buttons = [
        mute_pill(theme, view.muted),
        Pill {
            id: "assistant.full_screen",
            label: "Full screen",
            icon: icons::FULL_SCREEN,
            look: Look::Plain,
            ink: c.text,
            protected: false,
            action: TalkAction::FullScreen,
        },
        end_pill(theme, Look::Plain),
    ];
    let mut size = PillSize::small(theme, true);
    let right = rect.right() - theme.space.s12;
    let between = theme.space.s4;
    let texts = left + STATE_COLUMN + gap;
    if right - row_width(ui, &buttons, size, between) - gap - texts < SPARE_WORDS {
        size = PillSize::small(theme, false);
    }
    let buttons_left = right - row_width(ui, &buttons, size, between);
    if let Some(pressed) = row(
        ui,
        theme,
        &buttons,
        size,
        between,
        pos2(buttons_left, rect.center().y),
    ) {
        action = Some(pressed);
    }

    let half = theme.text.base * theme.text.line / 2.0;
    let line = |ui: &Ui, text: &str, font: FontId, ink: Color32, y: f32, width: f32| {
        let line = crate::elide::one_line(ui.painter(), text, font, ink, width);
        let at = pos2(left, y - line.size().y / 2.0);
        ui.painter().galley(at, line, ink);
    };
    let name_font = font_semibold(theme.text.base);
    line(
        ui,
        view.name,
        name_font,
        c.text,
        rect.center().y - half + 1.0,
        STATE_COLUMN,
    );
    line(
        ui,
        view.state,
        font_regular(theme.text.small),
        view.state_ink,
        rect.center().y + half - 1.0,
        STATE_COLUMN,
    );
    let state = Rect::from_min_max(
        pos2(left, rect.top()),
        pos2(left + STATE_COLUMN, rect.bottom()),
    );
    let response = ui.interact(state, egui::Id::unique("assistant.state"), Sense::hover());
    AgentControl::info("assistant.state", view.state).attach(ui, &response);

    let place = Rect::from_min_max(
        pos2(texts, rect.top()),
        pos2(buttons_left - gap, rect.bottom()),
    );
    if place.width() < theme.sizes.talk_bar {
        return action;
    }
    let (now, left_over) = match view.main {
        Main::Hint(_) => (String::new(), String::new()),
        Main::Heard(text) => (text.to_owned(), String::new()),
        Main::Said { lines, begun } => {
            let from = begun.saturating_sub(1).min(lines.len());
            spoken(&lines[from..], begun.min(1))
        }
        Main::Invite { title, .. } => (title.to_owned(), String::new()),
    };
    let hint = match view.main {
        Main::Hint(text) => text,
        _ => "",
    };
    let font = font_medium(theme.text.session_title);
    let mut job = LayoutJob::default();
    job.wrap.max_width = place.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let now = match view.main {
        Main::Heard(_) => tail(ui, &now, &font, place.width()),
        _ => now,
    };
    for (text, ink) in [
        (now.as_str(), c.text),
        (left_over.as_str(), c.unsaid),
        (hint, c.text_muted),
    ] {
        job.append(text, 0.0, TextFormat::simple(font.clone(), ink));
    }
    let galley = ui.painter().layout_job(job);
    let response = ui.interact(place, egui::Id::unique("assistant.words"), Sense::hover());
    let whole = format!("{now}{left_over}{hint}");
    AgentControl::info("assistant.words", whole.as_str()).attach(ui, &response);
    if galley.elided {
        response.on_hover_text(whole);
    }
    ui.painter().galley(
        pos2(place.left(), place.center().y - galley.size().y / 2.0),
        galley,
        c.text,
    );
    action
}

fn tail(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    if text_width(ui.painter(), text, font.clone()) <= width {
        return text.to_owned();
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let fits = |from: usize| {
        let cut = format!("\u{2026} {}", words[from..].join(" "));
        (text_width(ui.painter(), &cut, font.clone()) <= width).then_some(cut)
    };
    let (mut low, mut high) = (0, words.len().saturating_sub(1));
    let mut best = None;
    while low < high {
        let middle = (low + high) / 2;
        match fits(middle) {
            Some(cut) => {
                best = Some(cut);
                high = middle;
            }
            None => low = middle + 1,
        }
    }
    best.or_else(|| fits(low))
        .unwrap_or_else(|| text.to_owned())
}
