use std::sync::Arc;

use egui::epaint::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CursorIcon, Galley, Layout, Pos2, Rect, RichText, ScrollArea, Sense,
    Ui, UiBuilder, pos2, vec2,
};
use forge_core::SessionId;
use forge_core::engine::TurnEnd;
use forge_core::ipc_session::AssistantWork;
use forge_voice::VoiceInfo;

use super::shape::{Place, REACH};
use super::{SHOW_CHAT, SUGGESTIONS, TITLE, VoicePrefs, WORK_TITLE};
use crate::agent::state::{SessionUi, TIMED_OUT, TURN_FAILED};
use crate::drive::AgentControl;
use crate::icons;
use crate::kit::{Btn, PopupSolid, Seg, StateDot, soft_fade};
use crate::theme::{Theme, font_medium, font_regular};
use crate::transcript::blocks::{block_gap, show_block, transcript_column_width};
use crate::transcript::{Block, HeadsEnv, TranscriptAction, VirtualList};

const WIDE: f32 = 1000.0;
const COLUMN: f32 = 720.0;
const WORK_WIDTH: f32 = 236.0;
const CHIP_WIDTH: f32 = 180.0;
const MORE_WIDTH: f32 = 32.0;
const SUGGESTION_WIDTH: f32 = 340.0;
const VOICE_MENU: f32 = 268.0;
const VOICE_ROWS: f32 = 7.0;
const NOTE_ROWS: usize = 3;
const QUESTION_ROWS: usize = 2;
const SMALLEST: f32 = 22.0;
const SMALL_BALL: f32 = 34.0;
const RAISED: f32 = 0.42;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorkPlace {
    None,
    Side(Rect),
    Strip(Rect),
}

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub header: Rect,
    pub column: Rect,
    pub shape: Place,
    pub status: Rect,
    pub reason: Rect,
    pub middle: Rect,
    pub work: WorkPlace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Empty,
    Talk,
}

pub fn row_height(theme: &Theme) -> f32 {
    theme.sizes.row
}

#[derive(Clone, Copy, Debug)]
pub struct Needs {
    pub composer: f32,
    pub stage: Stage,
    pub has_work: bool,
    pub status: f32,
    pub reason: f32,
    pub exchange: f32,
}

impl Needs {
    pub fn empty(theme: &Theme) -> Self {
        Needs {
            composer: 0.0,
            stage: Stage::Empty,
            has_work: false,
            status: status_height(theme),
            reason: 0.0,
            exchange: 0.0,
        }
    }
}

fn least_exchange(theme: &Theme) -> f32 {
    exchange_head(theme) + readable(theme)
}

fn exchange_head(theme: &Theme) -> f32 {
    theme.space.s6 + theme.sizes.small_btn + theme.space.s10
}

fn readable(theme: &Theme) -> f32 {
    2.0 * theme.text.base * theme.text.line
}

pub fn status_height(theme: &Theme) -> f32 {
    theme.text.base * theme.text.line + theme.space.s8
}

fn suggestions_height(theme: &Theme) -> f32 {
    theme.text.page_title * theme.text.line
        + theme.space.s14
        + SUGGESTIONS.len() as f32 * row_height(theme)
}

impl Plan {
    pub fn room_for_cards(theme: &Theme, area: Rect, needs: &Needs) -> f32 {
        let plan = Plan::new(theme, area, needs);
        let strip = match plan.work {
            WorkPlace::Strip(_) => row_height(theme) + theme.space.s8,
            _ => 0.0,
        };
        let middle = match needs.stage {
            Stage::Empty => suggestions_height(theme) + theme.space.s14,
            Stage::Talk => least_exchange(theme),
        };
        let above = plan.header.bottom() - area.top() + theme.space.s8;
        let ball = 2.0 * REACH * SMALL_BALL;
        area.height() - above - ball - needs.status - needs.reason - strip - middle
    }

    pub fn new(theme: &Theme, area: Rect, needs: &Needs) -> Self {
        let Needs {
            composer,
            stage,
            has_work,
            status,
            reason,
            exchange,
        } = *needs;
        let pad = theme.space.s14;
        let header = Rect::from_min_size(
            area.min + vec2(pad, theme.space.s10),
            vec2(area.width() - 2.0 * pad, theme.sizes.button),
        );
        let wide = area.width() >= WIDE;
        let side = has_work && wide;
        let mut column = Rect::from_center_size(
            area.center(),
            vec2(
                COLUMN.min(area.width() - 2.0 * theme.space.s4),
                area.height(),
            ),
        );
        let side_left = area.right() - pad - WORK_WIDTH;
        if side && column.right() + pad > side_left {
            let left = (side_left - pad - column.width()).max(area.left() + theme.space.s4);
            column = Rect::from_min_max(
                pos2(left, area.top()),
                pos2((left + column.width()).min(side_left - pad), area.bottom()),
            );
        }
        let strip = has_work && !wide;
        let strip_height = if strip {
            row_height(theme) + theme.space.s8
        } else {
            0.0
        };
        let top = header.bottom() + theme.space.s8;
        let bottom = (area.bottom() - composer).max(top);
        let room = (bottom - top - strip_height - status - reason).max(0.0);
        let (share, most) = match stage {
            Stage::Empty => (1.0, 96.0),
            Stage::Talk => (0.42, 88.0),
        };
        let free = match stage {
            Stage::Empty => (room - suggestions_height(theme) - theme.space.s14).max(0.0),
            Stage::Talk => (room * share).min(room - least_exchange(theme)),
        };
        let radius = (free / (2.0 * REACH)).clamp(SMALLEST, most);
        let tall = 2.0 * REACH * radius;
        let slack = match stage {
            Stage::Empty => ((free - tall) * RAISED).max(0.0),
            Stage::Talk => ((room - tall - exchange.max(least_exchange(theme))) * RAISED).max(0.0),
        };
        let shape = Place {
            centre: pos2(column.center().x, top + slack + tall / 2.0),
            radius,
        };
        let status = Rect::from_min_size(
            pos2(column.left(), top + slack + tall),
            vec2(column.width(), status),
        );
        let reason = Rect::from_min_size(status.left_bottom(), vec2(column.width(), reason));
        let mut middle_top = reason.bottom();
        let work = if side {
            WorkPlace::Side(Rect::from_min_max(
                pos2(side_left, top + theme.space.s14),
                pos2(side_left + WORK_WIDTH, bottom),
            ))
        } else if strip {
            let place = Rect::from_min_size(
                pos2(column.left() + theme.space.s12, middle_top + theme.space.s4),
                vec2(column.width() - 2.0 * theme.space.s12, row_height(theme)),
            );
            middle_top = place.bottom() + theme.space.s4;
            WorkPlace::Strip(place)
        } else {
            WorkPlace::None
        };
        Plan {
            header,
            column,
            shape,
            status,
            reason,
            middle: Rect::from_min_max(
                pos2(column.left(), middle_top),
                pos2(column.right(), bottom.max(middle_top)),
            ),
            work,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum HeaderAction {
    Back,
    StopTalking,
    Voice(VoicePrefs),
}

const RATES: [(&str, &str, u16); 4] = [
    ("80", "Slow", 80),
    ("100", "Normal", 100),
    ("125", "Fast", 125),
    ("150", "Faster", 150),
];

fn rate_index(rate: u16) -> Option<usize> {
    RATES
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, _, pct))| pct.abs_diff(rate))
        .map(|(index, _)| index)
}

pub fn header(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    prefs: &VoicePrefs,
    voices: impl FnOnce() -> Vec<VoiceInfo>,
    speaking: bool,
) -> Option<HeaderAction> {
    let mut action = None;
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .id_salt("assistant-header")
            .layout(Layout::left_to_right(Align::Center)),
    );
    bar.spacing_mut().item_spacing = vec2(theme.space.s2, 0.0);
    if Btn::new("assistant.back", "Back")
        .quiet()
        .icon(icons::BACK)
        .clicked(&mut bar, theme)
    {
        action = Some(HeaderAction::Back);
    }
    bar.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let menu = Btn::new("assistant.voice.menu", "Voice and speed")
            .quiet()
            .icon(icons::CHEVRON_DOWN)
            .show(ui, theme);
        if let Some(prefs) = voice_menu(theme, &menu, prefs, voices) {
            action = Some(HeaderAction::Voice(prefs));
        }
        let label = if prefs.on { "Voice on" } else { "Voice off" };
        if Btn::new("assistant.voice", label)
            .quiet()
            .selected(prefs.on)
            .clicked(ui, theme)
        {
            action = Some(HeaderAction::Voice(VoicePrefs {
                on: !prefs.on,
                ..prefs.clone()
            }));
        }
        if speaking
            && Btn::new("assistant.stop_talking", "Stop talking")
                .quiet()
                .clicked(ui, theme)
        {
            action = Some(HeaderAction::StopTalking);
        }
    });
    action
}

fn voice_menu(
    theme: &Theme,
    button: &egui::Response,
    prefs: &VoicePrefs,
    voices: impl FnOnce() -> Vec<VoiceInfo>,
) -> Option<VoicePrefs> {
    let c = theme.colors;
    let mut picked = None;
    let frame = egui::Frame::new()
        .fill(c.surface_2)
        .stroke(egui::Stroke::new(1.0, c.border))
        .corner_radius(theme.radii.r10)
        .shadow(button.ctx.global_style().visuals.popup_shadow)
        .inner_margin(theme.space.s14);
    egui::Popup::menu(button)
        .gap(theme.space.s4)
        .frame(frame)
        .width(VOICE_MENU)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_solid(&button.ctx, |ui| {
            ui.set_width(VOICE_MENU - 2.0 * theme.space.s14);
            ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s6);
            let caption = |ui: &mut Ui, text: &str| {
                ui.label(
                    RichText::new(text)
                        .font(font_regular(theme.text.small))
                        .color(c.text_muted),
                );
            };
            caption(ui, "Voice");
            let voices = voices();
            let row = theme.text.dense * theme.text.line + theme.space.s8;
            soft_fade(ui, theme);
            let spacing = std::mem::take(&mut ui.spacing_mut().item_spacing);
            ScrollArea::vertical()
                .id_salt("assistant-voices")
                .max_height(row * VOICE_ROWS)
                .auto_shrink([false, true])
                .show_rows(ui, row, voices.len() + 1, |ui, range| {
                    for index in range {
                        let voice = index.checked_sub(1).and_then(|index| voices.get(index));
                        let id = voice.map(|voice| voice.id.clone());
                        let known = |name: &String| voices.iter().any(|voice| voice.id == *name);
                        let on = prefs.name.clone().filter(known) == id;
                        if voice_row(ui, theme, voice, on, row) {
                            picked = Some(VoicePrefs {
                                name: id,
                                ..prefs.clone()
                            });
                        }
                    }
                });
            ui.spacing_mut().item_spacing = spacing;
            ui.add_space(theme.space.s10);
            caption(ui, "Speed");
            let items = RATES.map(|(key, label, _)| (key, label));
            if let Some(index) =
                Seg::new("assistant.voice.rate", &items, rate_index(prefs.rate_pct)).show(ui, theme)
            {
                picked = Some(VoicePrefs {
                    rate_pct: RATES[index].2,
                    ..prefs.clone()
                });
            }
        });
    picked
}

fn voice_row(ui: &mut Ui, theme: &Theme, voice: Option<&VoiceInfo>, on: bool, height: f32) -> bool {
    let c = theme.colors;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let (key, name, language) = voice.map_or(("auto", "Chosen for you", ""), |voice| {
        (&voice.id, &voice.name, &voice.language)
    });
    AgentControl::menu_item(format!("assistant.voice.name:{key}"), name)
        .selected(on)
        .attach(ui, &response);
    if on || response.hovered() {
        let fill = if on { c.selected } else { c.hover };
        ui.painter().rect_filled(rect, theme.radii.r7, fill);
    }
    let inner = rect.shrink2(vec2(theme.space.s8, 0.0));
    let language = ui.painter().text(
        inner.right_center(),
        Align2::RIGHT_CENTER,
        language,
        font_regular(theme.text.small),
        c.text_muted,
    );
    let ink = if on { c.text_strong } else { c.text_2 };
    let name = crate::elide::one_line(
        ui.painter(),
        name,
        font_regular(theme.text.dense),
        ink,
        language.left() - theme.space.s8 - inner.left(),
    );
    let at = pos2(inner.left(), inner.center().y - name.size().y / 2.0);
    ui.painter().galley(at, name, ink);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

pub struct Status {
    line: Arc<Galley>,
    dismiss: bool,
}

pub fn status(
    ui: &Ui,
    theme: &Theme,
    column: Rect,
    text: &str,
    ink: Color32,
    failed: bool,
) -> Option<Status> {
    if text.is_empty() {
        return None;
    }
    let rows = if failed { NOTE_ROWS } else { 1 };
    let font = font_regular(theme.text.base);
    Some(Status {
        line: note(ui, theme, column, text, font, ink, rows),
        dismiss: failed,
    })
}

impl Status {
    pub fn height(&self, theme: &Theme) -> f32 {
        let button = if self.dismiss {
            theme.sizes.small_btn + theme.space.s6 + theme.space.s8
        } else {
            0.0
        };
        (self.line.size().y + theme.space.s8).max(status_height(theme)) + button
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme, rect: Rect) -> bool {
        let mut words = rect;
        let mut dismissed = false;
        if self.dismiss {
            let button = Btn::new("composer.error.dismiss", "Dismiss").small();
            let size = vec2(button.natural_width(ui, theme), theme.sizes.small_btn);
            words.max.y -= theme.space.s8;
            let place = Align2::CENTER_BOTTOM.align_size_within_rect(size, words);
            let mut below = ui.new_child(UiBuilder::new().max_rect(place).id_salt("dismiss"));
            dismissed = button.clicked(&mut below, theme);
            words.max.y = place.top() - theme.space.s6;
        }
        let place = Align2::CENTER_CENTER.align_size_within_rect(self.line.size(), words);
        ui.put(place, egui::Label::new(self.line).selectable(false));
        dismissed
    }
}

pub fn reason(ui: &Ui, theme: &Theme, column: Rect, text: &str) -> Arc<Galley> {
    let font = font_regular(theme.text.small);
    let ink = theme.colors.text_muted;
    note(ui, theme, column, text, font, ink, NOTE_ROWS)
}

fn note(
    ui: &Ui,
    theme: &Theme,
    column: Rect,
    text: &str,
    font: egui::FontId,
    ink: Color32,
    rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(
        text.to_owned(),
        font,
        ink,
        column.width() - 2.0 * theme.space.s22,
    );
    job.wrap.overflow_character = Some('\u{2026}');
    job.halign = Align::Center;
    job.wrap.max_rows = rows;
    ui.painter().layout_job(job)
}

pub fn suggestions(ui: &mut Ui, theme: &Theme, rect: Rect) -> Option<&'static str> {
    let c = theme.colors;
    let mut picked = None;
    let mut list = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .id_salt("assistant-suggestions")
            .layout(Layout::top_down(Align::Center)),
    );
    list.spacing_mut().item_spacing = vec2(0.0, 0.0);
    list.add(
        egui::Label::new(
            RichText::new(TITLE)
                .font(font_medium(theme.text.page_title))
                .color(c.text),
        )
        .selectable(false),
    );
    list.add_space(theme.space.s14);
    for (index, words) in SUGGESTIONS.into_iter().enumerate() {
        let width = SUGGESTION_WIDTH.min(list.available_width());
        let (row, response) =
            list.allocate_exact_size(vec2(width, row_height(theme)), Sense::click());
        AgentControl::button(format!("assistant.suggest:{}", index + 1), words)
            .attach(&list, &response);
        let lit = response.hovered() || response.has_focus();
        if lit {
            list.painter().rect_filled(row, theme.radii.r9, c.hover);
        }
        list.painter().text(
            row.center(),
            Align2::CENTER_CENTER,
            words,
            font_regular(theme.text.base),
            if lit { c.text } else { c.text_muted },
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            picked = Some(words);
        }
    }
    picked
}

fn clamped(ui: &Ui, text: &str, theme: &Theme, ink: Color32, width: f32) -> Arc<Galley> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut job = LayoutJob::simple(flat, font_regular(theme.text.base), ink, width);
    job.wrap.max_rows = QUESTION_ROWS;
    job.wrap.overflow_character = Some('\u{2026}');
    ui.painter().layout_job(job)
}

#[derive(Debug, Default)]
pub struct ExchangeOutput {
    pub show_chat: bool,
    pub actions: Vec<TranscriptAction>,
    pub laid_out: usize,
    pub height: f32,
}

fn failure_block(chat: &SessionUi) -> Option<usize> {
    let offer = chat.model.retry_offer()?;
    (!offer.stopped).then_some(offer.block)
}

pub fn failure_words(chat: &SessionUi) -> &str {
    let failure = chat.failure().unwrap_or_default();
    let bare = failure == TIMED_OUT
        || failure
            .strip_prefix(TURN_FAILED)
            .is_some_and(|reason| reason.matches(" \u{b7} ").count() == 1);
    let said = failure_block(chat).and_then(|index| chat.model.blocks().get(index));
    match said {
        Some(Block::Notice { text, .. }) if bare => text,
        _ => failure,
    }
}

fn shown(
    blocks: &[Block],
    question: usize,
    failure: Option<usize>,
) -> impl Iterator<Item = usize> + '_ {
    blocks
        .iter()
        .enumerate()
        .skip(question + 1)
        .filter(move |(index, _)| failure != Some(*index))
        .filter(|(_, block)| {
            matches!(
                block,
                Block::Assistant { .. } | Block::Notice { .. } | Block::PlanCard { .. }
            )
        })
        .map(|(index, _)| index)
}

pub fn last_question(blocks: &[Block]) -> Option<usize> {
    blocks
        .iter()
        .rposition(|block| matches!(block, Block::User { .. }))
}

pub fn exchange(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    chat: &mut SessionUi,
    list: &mut VirtualList,
    heads: Option<&HeadsEnv<'_>>,
) -> ExchangeOutput {
    let c = theme.colors;
    let mut output = ExchangeOutput::default();
    chat.model.sync_dirty();
    let blocks = chat.model.blocks();
    let question = last_question(blocks);
    let width = transcript_column_width(theme).min(rect.width() - 2.0 * theme.space.s22);
    let left = rect.center().x - width / 2.0;
    let mut top = rect.top() + theme.space.s6;

    let link = Btn::new("assistant.show_chat", SHOW_CHAT).quiet().small();
    let link_width = link.natural_width(ui, theme);
    let place = Rect::from_min_size(
        pos2(left + width - link_width, top),
        vec2(link_width, theme.sizes.small_btn),
    );
    let mut corner = ui.new_child(UiBuilder::new().max_rect(place).id_salt("assistant-chat"));
    output.show_chat = link.clicked(&mut corner, theme);

    let asked = question.and_then(|index| match &blocks[index] {
        Block::User { text, .. } => Some(text.as_str()),
        _ => None,
    });
    let mut used = theme.sizes.small_btn;
    if let Some(text) = asked {
        let room = width - link_width - theme.space.s16;
        let galley = clamped(ui, text, theme, c.text_muted, room);
        let at = pos2(
            left,
            top + ((theme.sizes.small_btn - theme.text.base * theme.text.line) / 2.0).max(0.0),
        );
        let size = galley.size();
        used = used.max(size.y);
        ui.put(
            Rect::from_min_size(at, size),
            egui::Label::new(galley).selectable(false),
        );
    }
    top += used + theme.space.s10;
    output.height = top - rect.top();

    let failure = failure_block(chat);
    let picks: Vec<usize> = shown(blocks, question.unwrap_or_default(), failure).collect();
    list.set_len(picks.len());
    if picks.is_empty() || top + readable(theme) > rect.bottom() {
        return output;
    }
    let body = Rect::from_min_max(pos2(rect.left(), top), rect.max);
    let mut body_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(body)
            .id_salt("assistant-answer")
            .ui_stack_info(crate::kit::stack_fill(c.panel)),
    );
    let fade = body_ui.spacing().scroll.fade;
    soft_fade(&mut body_ui, theme);
    let gap = block_gap(theme);
    let (all, files) = chat.model.blocks_and_files();
    ScrollArea::vertical()
        .id_salt(("assistant-answer", question))
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show_viewport(&mut body_ui, |ui, viewport| {
            ui.spacing_mut().scroll.fade = fade;
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let range = list.visible_range(width, viewport.top(), viewport.height());
            output.height += range.total_height;
            let mut below = range.start_y;
            for item in range.start..range.end {
                below += list.height_at(width, item);
            }
            ui.add_space(range.start_y);
            let mut measured = Vec::with_capacity(range.end - range.start);
            ui.horizontal(|ui| {
                ui.add_space((left - ui.max_rect().left()).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(width);
                    let shown = picks.iter().copied().enumerate();
                    for (item, index) in shown.take(range.end).skip(range.start) {
                        let Some(block) = all.get_mut(index) else {
                            continue;
                        };
                        let height = show_block(
                            ui,
                            block,
                            theme,
                            index,
                            Some(&mut *files),
                            heads,
                            &mut output.actions,
                        );
                        ui.add_space(gap);
                        measured.push((item, height + gap));
                        output.laid_out += 1;
                    }
                });
            });
            ui.add_space((range.total_height - below).max(0.0));
            list.measure_many(width, &measured);
        });
    output
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkState {
    NotStarted,
    Running,
    Waiting,
    Done,
    Stopped,
    Failed,
}

impl WorkState {
    pub fn of(work: &AssistantWork, waiting: bool) -> Self {
        if waiting {
            return WorkState::Waiting;
        }
        if work.running {
            return WorkState::Running;
        }
        match &work.outcome {
            Some(TurnEnd::Completed { exit_code }) if exit_code.is_none_or(|code| code == 0) => {
                WorkState::Done
            }
            None => WorkState::NotStarted,
            Some(TurnEnd::Interrupted) => WorkState::Stopped,
            Some(_) => WorkState::Failed,
        }
    }

    fn dot(self) -> StateDot {
        match self {
            WorkState::Running => StateDot::Running,
            WorkState::Waiting => StateDot::Waiting,
            WorkState::Done => StateDot::Done,
            WorkState::NotStarted | WorkState::Stopped => StateDot::Idle,
            WorkState::Failed => StateDot::Failed,
        }
    }

    fn word(self) -> &'static str {
        match self {
            WorkState::NotStarted => "Not started",
            WorkState::Running => "Working",
            WorkState::Waiting => "Needs you",
            WorkState::Done => "Done",
            WorkState::Stopped => "Stopped",
            WorkState::Failed => "Failed",
        }
    }
}

#[derive(Clone, Copy)]
pub struct WorkLine<'a> {
    pub work: &'a AssistantWork,
    pub state: WorkState,
    pub heads: usize,
}

impl WorkLine<'_> {
    fn detail(&self, now: i64) -> String {
        match self.state {
            WorkState::Running if self.heads > 0 => format!(
                "{} working",
                crate::copy::plural(self.heads, "head", "heads")
            ),
            WorkState::Running | WorkState::Waiting => self.state.word().to_owned(),
            _ => match self.work.ended_ms {
                Some(at) => format!(
                    "{} \u{b7} {}",
                    self.state.word(),
                    crate::artifacts::ago_label(at, now)
                ),
                None => self.state.word().to_owned(),
            },
        }
    }
}

fn work_control(ui: &Ui, line: &WorkLine<'_>, response: &egui::Response) {
    AgentControl::button(
        format!("assistant.work:{}", line.work.session.0),
        format!("{}, {}", line.work.title, line.state.word()),
    )
    .attach(ui, response);
}

fn paint_work(
    ui: &Ui,
    theme: &Theme,
    rect: Rect,
    line: &WorkLine<'_>,
    response: &egui::Response,
    detail: &str,
    two_lines: bool,
) {
    let c = theme.colors;
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, theme.radii.r9, c.hover);
    }
    let inner = rect.shrink2(vec2(theme.space.s10, 0.0));
    let dot = StateDot::size(theme);
    let text_left = inner.left() + dot + theme.space.s10;
    let title_font = font_medium(theme.text.dense);
    let detail_font = font_regular(theme.text.small);
    let detail_ink = match line.state {
        WorkState::Waiting => c.warn,
        WorkState::Failed => c.error,
        _ => c.text_muted,
    };
    let middle = |galley: &Arc<Galley>, y: f32| y - galley.size().y / 2.0;
    let paint = |at: Pos2, galley: Arc<Galley>, ink: Color32| {
        ui.painter().galley(at, galley, ink);
    };
    if two_lines {
        let line_height = theme.text.dense * theme.text.line;
        let room = inner.right() - text_left;
        let title =
            crate::elide::one_line(ui.painter(), &line.work.title, title_font, c.text, room);
        let below = crate::elide::one_line(ui.painter(), detail, detail_font, detail_ink, room);
        let (up, down) = (
            rect.center().y - line_height / 2.0,
            rect.center().y + line_height / 2.0,
        );
        line.state
            .dot()
            .paint(ui.painter(), pos2(inner.left() + dot / 2.0, up), theme);
        paint(pos2(text_left, middle(&title, up)), title, c.text);
        paint(pos2(text_left, middle(&below, down)), below, detail_ink);
    } else {
        let y = rect.center().y;
        let word = crate::elide::one_line(
            ui.painter(),
            line.state.word(),
            detail_font,
            detail_ink,
            inner.width(),
        );
        let word_left = inner.right() - word.size().x;
        let title = crate::elide::one_line(
            ui.painter(),
            &line.work.title,
            title_font,
            c.text,
            word_left - theme.space.s8 - text_left,
        );
        line.state
            .dot()
            .paint(ui.painter(), pos2(inner.left() + dot / 2.0, y), theme);
        paint(pos2(text_left, middle(&title, y)), title, c.text);
        paint(pos2(word_left, middle(&word, y)), word, detail_ink);
    }
}

pub fn work(
    ui: &mut Ui,
    theme: &Theme,
    place: WorkPlace,
    count: usize,
    now: i64,
    line: impl Fn(usize) -> Option<WorkSnapshot>,
) -> Option<SessionId> {
    let mut picked = None;
    let mut row = |ui: &mut Ui, index: usize, size: egui::Vec2, two_lines: bool| {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let Some(snapshot) = line(index) else {
            return;
        };
        let line = WorkLine {
            work: &snapshot.work,
            state: snapshot.state,
            heads: snapshot.heads,
        };
        work_control(ui, &line, &response);
        paint_work(
            ui,
            theme,
            rect,
            &line,
            &response,
            &line.detail(now),
            two_lines,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            picked = Some(snapshot.work.session);
        }
    };
    match place {
        WorkPlace::None => {}
        WorkPlace::Side(rect) => {
            let mut list = ui.new_child(UiBuilder::new().max_rect(rect).id_salt("assistant-work"));
            list.spacing_mut().item_spacing = vec2(0.0, 0.0);
            list.horizontal(|ui| {
                ui.add_space(theme.space.s10);
                ui.add(
                    egui::Label::new(
                        RichText::new(WORK_TITLE)
                            .font(font_regular(theme.text.small))
                            .color(theme.colors.text_muted),
                    )
                    .selectable(false),
                );
            });
            list.add_space(theme.space.s6);
            let height = 2.0 * theme.text.dense * theme.text.line + theme.space.s14;
            soft_fade(&mut list, theme);
            ScrollArea::vertical()
                .id_salt("assistant-work-rows")
                .auto_shrink([false, true])
                .show_rows(&mut list, height, count, |ui, range| {
                    for index in range {
                        let size = vec2(ui.available_width(), height);
                        row(ui, index, size, true);
                    }
                });
        }
        WorkPlace::Strip(rect) => {
            let gap = theme.space.s4;
            let fit = |width: f32| (((width + gap) / (CHIP_WIDTH + gap)) as usize).max(1);
            let mut rect = rect;
            if count > fit(rect.width()) {
                let (cells, more) = rect.split_left_right_at_x(rect.right() - MORE_WIDTH);
                rect = cells;
                ui.painter().text(
                    more.right_center(),
                    Align2::RIGHT_CENTER,
                    format!("+{}", count - fit(rect.width())),
                    font_regular(theme.text.small),
                    theme.colors.text_muted,
                );
            }
            let shown = count.min(fit(rect.width())).max(1) as f32;
            let chip = ((rect.width() + gap) / shown - gap).min(WORK_WIDTH);
            let mut list = ui.new_child(UiBuilder::new().max_rect(rect).id_salt("assistant-strip"));
            let step = chip + gap;
            ScrollArea::horizontal()
                .id_salt("assistant-strip-rows")
                .auto_shrink([false, false])
                .show_viewport(&mut list, |ui, viewport| {
                    ui.set_width(step * count as f32 - gap);
                    let origin = ui.max_rect().min;
                    let first = (viewport.left().max(0.0) / step) as usize;
                    let last = ((viewport.right() / step).ceil().max(0.0) as usize).min(count);
                    for index in first..last {
                        let at = pos2(origin.x + index as f32 * step, origin.y);
                        let cell = Rect::from_min_size(at, vec2(chip, rect.height()));
                        let mut slot = ui.new_child(UiBuilder::new().max_rect(cell).id_salt(index));
                        row(&mut slot, index, cell.size(), false);
                    }
                });
        }
    }
    picked
}

#[derive(Clone, Debug)]
pub struct WorkSnapshot {
    pub work: AssistantWork,
    pub state: WorkState,
    pub heads: usize,
}
