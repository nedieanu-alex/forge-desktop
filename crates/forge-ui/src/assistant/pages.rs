use egui::epaint::text::LayoutJob;
use egui::{
    Align, Align2, CursorIcon, Frame, Label, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};
use forge_core::alone::{Alone, AloneEnd, AloneReport};
use forge_core::ipc_session::AssistantDay;
use forge_core::{SessionId, UnixMs};

use super::view::WorkState;
use crate::copy::plural;
use crate::drive::AgentControl;
use crate::kit::{Btn, StateDot, soft_fade};
use crate::settings::vault::day_month;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const COLUMN: f32 = 560.0;
const TITLE_ROWS: usize = 4;
const MINUTE_MS: UnixMs = 60_000;
const DAY_MS: UnixMs = 24 * 60 * MINUTE_MS;
const WEEK: [&str; 7] = [
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
];
pub const NOTES_TITLE: &str = "What he remembers";
const NOTES_BODY: &str = "He reads these notes at the start of each day, and adds what you tell him to remember. Change them as you like.";
const NOTES_NEWER: &str = "He changed these notes in the meantime. Your text is still here: save it over his, or use his version.";
const NOTES_CHANGED: &str = "You have changes that are not saved.";
pub const DAYS_TITLE: &str = "Earlier days";
const DAYS_BODY: &str = "He starts a new chat every day. The old ones stay here to read.";
const NO_DAYS: &str = "There is no earlier day yet.";
const UNDO: &str = "Work inside a project can be undone: open the chat and go back to the point before a message. Files outside a project, and what was pushed or sent, cannot be undone by Forge.";

#[derive(Debug, Default)]
pub struct NotesPage {
    pub text: String,
    pub saved: Option<String>,
    pub problem: Option<String>,
    pub saving: bool,
    pub newer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesAction {
    Save,
    UseHis,
}

impl NotesPage {
    pub fn arrived(&mut self, text: &str) {
        let saved = std::mem::take(&mut self.saving);
        let same = self.saved.as_deref() == Some(text);
        if self.saved.is_none() || !self.changed() {
            text.clone_into(&mut self.text);
        }
        if !saved && same {
            return;
        }
        self.newer = !saved && self.text != text;
        self.problem = None;
        self.saved = Some(text.to_owned());
    }

    pub fn use_his(&mut self) {
        if let Some(saved) = &self.saved {
            self.text.clone_from(saved);
        }
        self.newer = false;
    }

    pub fn changed(&self) -> bool {
        self.saved.as_ref().is_some_and(|saved| *saved != self.text)
    }
}

pub fn clock_text(at: UnixMs, offset: i64) -> String {
    let minutes = (at + offset).rem_euclid(DAY_MS) / MINUTE_MS;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

pub fn day_text(at: UnixMs, now: UnixMs, offset: i64) -> String {
    let day = |at: UnixMs| (at + offset).div_euclid(DAY_MS);
    match day(now) - day(at) {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            let name = usize::try_from(day(at).rem_euclid(7)).unwrap_or_default();
            format!("{}, {}", WEEK[name], day_month(at + offset))
        }
    }
}

pub fn long_text(ms: UnixMs) -> String {
    let minutes = (ms.max(0) / MINUTE_MS).max(1);
    let words = |count: i64, one, many| {
        plural(usize::try_from(count).unwrap_or(usize::MAX), one, many).to_string()
    };
    match (minutes / 60, minutes % 60) {
        (0, minutes) => words(minutes, "minute", "minutes"),
        (hours, 0) => words(hours, "hour", "hours"),
        (hours, minutes) => format!(
            "{} and {}",
            words(hours, "hour", "hours"),
            words(minutes, "minute", "minutes")
        ),
    }
}

pub fn alone_text(alone: &Alone, offset: i64) -> String {
    let mut line = match alone.held_until_ms {
        Some(until) => format!(
            "Paused at your usage limit until {}",
            clock_text(until, offset)
        ),
        None => format!("Working alone since {}", clock_text(alone.since_ms, offset)),
    };
    if !alone.aside.is_empty() {
        line.push_str(&format!(
            " \u{b7} {} for you",
            alone.aside.len() + alone.more as usize
        ));
    }
    line
}

fn end_text(end: AloneEnd) -> &'static str {
    match end {
        AloneEnd::Finished => "He finished.",
        AloneEnd::PersonBack => "You came back.",
        AloneEnd::Stopped => "Everything was stopped.",
        AloneEnd::NothingLeft => "He had nothing left to do.",
        AloneEnd::GaveUp => "He stopped himself, because he got no further.",
    }
}

pub fn usage_text(report: &AloneReport) -> String {
    let mut line = match (report.usage_from, report.usage_to) {
        (Some(from), Some(to)) if to >= from => {
            format!("5-hour limit: {from}% used before, {to}% after.")
        }
        (_, Some(to)) => format!("5-hour limit: {to}% used at the end."),
        _ => "The usage could not be read, so your limit for the night did not count.".to_owned(),
    };
    if report.pauses > 0 {
        let times = match report.pauses {
            1 => "once".to_owned(),
            many => format!("{many} times"),
        };
        line.push_str(&format!(" He paused {times} to wait for the reset."));
    }
    line
}

fn words(ui: &mut Ui, text: &str, font: egui::FontId, ink: egui::Color32) {
    ui.add(Label::new(RichText::new(text).font(font).color(ink)).wrap());
}

fn frame(theme: &Theme, area: Rect, foot: f32) -> (Rect, Rect) {
    let width = COLUMN.min(area.width() - 2.0 * theme.space.s22);
    let top = area.top() + theme.space.s10 + theme.sizes.button + theme.space.s16;
    let bottom = area.bottom() - theme.space.s18;
    let left = area.center().x - width / 2.0;
    let body = Rect::from_min_max(
        pos2(left, top),
        pos2(left + width, (bottom - foot).max(top)),
    );
    let foot = Rect::from_min_max(
        pos2(left, bottom - theme.sizes.button),
        pos2(left + width, bottom),
    );
    (body, foot)
}

fn column(ui: &mut Ui, rect: Rect, salt: &str) -> Ui {
    let mut column = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .id_salt(salt)
            .layout(Layout::top_down(Align::Min)),
    );
    column.spacing_mut().item_spacing = vec2(0.0, 0.0);
    column
}

fn head(ui: &mut Ui, theme: &Theme, title: &str, body: &str) {
    let c = theme.colors;
    words(ui, title, font_semibold(theme.text.page_title), c.text);
    ui.add_space(theme.space.s6);
    words(ui, body, font_regular(theme.text.base), c.text_muted);
    ui.add_space(theme.space.s16);
}

pub fn days(
    ui: &mut Ui,
    theme: &Theme,
    area: Rect,
    days: &[AssistantDay],
    now: UnixMs,
    offset: i64,
) -> Option<SessionId> {
    let c = theme.colors;
    let mut picked = None;
    let (body, _) = frame(theme, area, 0.0);
    let mut ui = column(ui, body, "assistant-days");
    head(&mut ui, theme, DAYS_TITLE, DAYS_BODY);
    if days.is_empty() {
        words(&mut ui, NO_DAYS, font_regular(theme.text.base), c.text_2);
        return None;
    }
    soft_fade(&mut ui, theme);
    let height = theme.sizes.row + theme.space.s6;
    ScrollArea::vertical().auto_shrink([false, true]).show_rows(
        &mut ui,
        height,
        days.len(),
        |ui, range| {
            for day in &days[range] {
                let size = vec2(ui.available_width(), height);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let name = day_text(day.started_ms, now, offset);
                AgentControl::button(format!("assistant.day:{}", day.session.0), name.as_str())
                    .attach(ui, &response);
                if response.hovered() || response.has_focus() {
                    ui.painter().rect_filled(rect, theme.radii.r9, c.hover);
                }
                let inner = rect.shrink2(vec2(theme.space.s12, 0.0));
                ui.painter().text(
                    inner.left_center(),
                    Align2::LEFT_CENTER,
                    name,
                    font_medium(theme.text.base),
                    c.text,
                );
                ui.painter().text(
                    inner.right_center(),
                    Align2::RIGHT_CENTER,
                    format!("from {}", clock_text(day.started_ms, offset)),
                    font_regular(theme.text.dense),
                    c.text_muted,
                );
                if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    picked = Some(day.session);
                }
            }
        },
    );
    picked
}

pub fn notes(ui: &mut Ui, theme: &Theme, area: Rect, page: &mut NotesPage) -> Option<NotesAction> {
    let c = theme.colors;
    let changed = page.changed();
    let foot = theme.sizes.button + theme.space.s14;
    let (body, foot) = frame(theme, area, foot);
    let mut top = column(ui, body, "assistant-notes");
    head(&mut top, theme, NOTES_TITLE, NOTES_BODY);
    if let Some(problem) = &page.problem {
        words(&mut top, problem, font_regular(theme.text.dense), c.error);
        top.add_space(theme.space.s10);
    }
    if page.newer {
        words(
            &mut top,
            NOTES_NEWER,
            font_regular(theme.text.dense),
            c.warn,
        );
        top.add_space(theme.space.s10);
    }
    if page.saved.is_some() {
        let room = top.available_height() - 2.0 * theme.space.s12;
        Frame::new()
            .fill(c.bg)
            .stroke(Stroke::new(1.0, c.border_strong))
            .corner_radius(theme.radii.r9)
            .inner_margin(Margin::same(theme.space.s12 as i8))
            .show(&mut top, |ui| {
                soft_fade(ui, theme);
                ScrollArea::vertical()
                    .id_salt("assistant-notes-text")
                    .auto_shrink([false, false])
                    .max_height(room)
                    .show(ui, |ui| {
                        let edit = TextEdit::multiline(&mut page.text)
                            .id(egui::Id::unique("assistant.notes.text"))
                            .font(font_regular(theme.text.base))
                            .text_color(c.text)
                            .desired_width(ui.available_width())
                            .min_size(vec2(0.0, room))
                            .frame(Frame::NONE);
                        let response = ui.add(edit);
                        AgentControl::text_input("assistant.notes.text", NOTES_TITLE)
                            .attach(ui, &response);
                    });
            });
    }
    let mut foot = ui.new_child(
        UiBuilder::new()
            .max_rect(foot)
            .id_salt("assistant-notes-foot")
            .layout(Layout::right_to_left(Align::Center)),
    );
    let off = if page.saving {
        Some("Saving\u{2026}")
    } else {
        (!changed).then_some("Nothing changed")
    };
    let save = Btn::new("assistant.notes.save", "Save")
        .primary()
        .off(off)
        .clicked(&mut foot, theme);
    let use_his = page.newer
        && Btn::new("assistant.notes.his", "Use his version")
            .off(page.saving.then_some("Saving\u{2026}"))
            .clicked(&mut foot, theme);
    if changed && !page.newer {
        foot.add_space(theme.space.s12);
        foot.label(
            RichText::new(NOTES_CHANGED)
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
    }
    if save {
        Some(NotesAction::Save)
    } else {
        use_his.then_some(NotesAction::UseHis)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportAction {
    Seen,
    Open(SessionId),
}

pub fn report(
    ui: &mut Ui,
    theme: &Theme,
    area: Rect,
    report: &AloneReport,
    offset: i64,
) -> Option<ReportAction> {
    let c = theme.colors;
    let mut action = None;
    let foot = theme.sizes.button + theme.space.s14;
    let (body, foot) = frame(theme, area, foot);
    let mut ui_body = column(ui, body, "assistant-report");
    head(
        &mut ui_body,
        theme,
        "While you were away",
        &format!(
            "{} to {}, {}. {}",
            clock_text(report.since_ms, offset),
            clock_text(report.ended_ms, offset),
            long_text(report.ended_ms - report.since_ms),
            end_text(report.end)
        ),
    );
    soft_fade(&mut ui_body, theme);
    ScrollArea::vertical()
        .id_salt("assistant-report-body")
        .auto_shrink([false, false])
        .show(&mut ui_body, |ui| {
            let base = || font_regular(theme.text.base);
            if !report.words.trim().is_empty() {
                words(ui, report.words.trim(), base(), c.text);
                ui.add_space(theme.space.s18);
            }
            if !report.aside.is_empty() {
                section(ui, theme, "Left for you to decide");
                for one in &report.aside {
                    let line = (one.what.as_str(), one.title.as_str(), StateDot::Waiting);
                    let id = format!("assistant.report.aside:{}:{}", one.session.0, one.at_ms);
                    if row(ui, theme, &id, line) {
                        action = Some(ReportAction::Open(one.session));
                    }
                }
                if report.more > 0 {
                    let more = format!("and {} more", report.more);
                    words(ui, &more, font_regular(theme.text.dense), c.text_muted);
                }
                ui.add_space(theme.space.s14);
            }
            if !report.work.is_empty() {
                section(ui, theme, "What he worked on");
                for work in &report.work {
                    let state = WorkState::of(work, false);
                    let line = (work.title.as_str(), state.word(), state.dot());
                    let id = format!("assistant.report.work:{}", work.session.0);
                    if row(ui, theme, &id, line) {
                        action = Some(ReportAction::Open(work.session));
                    }
                }
                ui.add_space(theme.space.s14);
            }
            section(ui, theme, "Usage");
            words(ui, &usage_text(report), base(), c.text_2);
            ui.add_space(theme.space.s18);
            section(ui, theme, "If something is wrong");
            words(ui, UNDO, base(), c.text_2);
            ui.add_space(theme.space.s14);
        });
    let mut foot = ui.new_child(
        UiBuilder::new()
            .max_rect(foot)
            .id_salt("assistant-report-foot")
            .layout(Layout::right_to_left(Align::Center)),
    );
    if Btn::new("assistant.report.ok", "OK, thanks")
        .primary()
        .clicked(&mut foot, theme)
    {
        action = Some(ReportAction::Seen);
    }
    action
}

fn section(ui: &mut Ui, theme: &Theme, title: &str) {
    words(
        ui,
        title,
        font_medium(theme.text.dense),
        theme.colors.text_muted,
    );
    ui.add_space(theme.space.s6);
}

fn row(ui: &mut Ui, theme: &Theme, id: &str, (title, detail, dot): (&str, &str, StateDot)) -> bool {
    let c = theme.colors;
    let line = theme.text.base * theme.text.line;
    let small = theme.text.dense * theme.text.line;
    let side = StateDot::size(theme);
    let indent = side + theme.space.s10;
    let room = ui.available_width() - indent;
    let mut job = LayoutJob::simple(
        title.split_whitespace().collect::<Vec<_>>().join(" "),
        font_medium(theme.text.base),
        c.text,
        room,
    );
    job.wrap.max_rows = TITLE_ROWS;
    job.wrap.overflow_character = Some('\u{2026}');
    let words = ui.painter().layout_job(job);
    let height = words.size().y + small + 2.0 * theme.space.s6;
    let size = vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    AgentControl::button(id, format!("{title}, {detail}")).attach(ui, &response);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect.expand2(vec2(theme.space.s8, 0.0)),
            theme.radii.r9,
            c.hover,
        );
    }
    let top = rect.top() + theme.space.s6;
    let left = rect.left() + indent;
    let dot_at = pos2(rect.left() + side / 2.0, top + line / 2.0);
    dot.paint(ui.painter(), dot_at, theme);
    let below = top + words.size().y + small / 2.0;
    ui.painter().galley(pos2(left, top), words, c.text);
    crate::elide::paint_left(
        ui.painter(),
        pos2(left, below),
        detail,
        font_regular(theme.text.dense),
        c.text_muted,
        room,
    );
    response
        .on_hover_text(title)
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

pub fn strip(ui: &mut Ui, theme: &Theme, room: Rect, text: &str) -> bool {
    let back = Btn::new("assistant.alone.back", "I\u{2019}m back").small();
    let button = back.natural_width(ui, theme);
    let left = room.left() + button + theme.space.s10;
    if left > room.right() {
        return false;
    }
    let place =
        Align2::LEFT_CENTER.align_size_within_rect(vec2(button, theme.sizes.small_btn), room);
    let mut bar = ui.new_child(UiBuilder::new().max_rect(place).id_salt("assistant-alone"));
    let clicked = back.clicked(&mut bar, theme);
    let width = room.right() - left;
    if width > 60.0 {
        let font = font_regular(theme.text.dense);
        crate::elide::paint_left(
            ui.painter(),
            pos2(left, room.center().y),
            text,
            font,
            theme.colors.text_2,
            width,
        );
        let words = Rect::from_min_max(pos2(left, room.top()), room.max);
        let response = ui.interact(words, egui::Id::unique("assistant.alone"), Sense::hover());
        AgentControl::info("assistant.alone", text).attach(ui, &response);
        response.on_hover_text(text);
    }
    clicked
}
