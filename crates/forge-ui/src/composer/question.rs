use egui::{CornerRadius, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, vec2};
use forge_core::question::{Question, QuestionOption};

use crate::agent::state::SessionUi;
use crate::drive::AgentControl;
use crate::settings::kit::{Tone, face, interaction, paint_face, well_fill};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const PAD_Y: f32 = 10.0;
const PAD_X: f32 = 14.0;
const BUTTON_W: f32 = 68.0;
const BUTTON_H: f32 = 26.0;
const CARD_SHARE: f32 = 0.5;
const CARD_MIN: f32 = 170.0;

#[derive(Clone, Debug, PartialEq)]
pub struct QuestionUi {
    pub question: Question,
    pub selected: usize,
    pub other: String,
    pub on_other: bool,
    reveal: bool,
    pub(crate) room: f32,
}

pub(super) fn message_box_focus() -> egui::Id {
    egui::Id::unique("forge-message-box-focus")
}

impl QuestionUi {
    pub fn new(question: Question) -> Self {
        Self {
            question,
            selected: 0,
            other: String::new(),
            on_other: false,
            reveal: false,
            room: f32::INFINITY,
        }
    }

    fn rows(&self) -> usize {
        self.question.options.len() + usize::from(self.question.free_text)
    }

    fn answer(&self) -> Option<String> {
        if self.on_other || self.selected >= self.question.options.len() {
            let text = self.other.trim();
            return (!text.is_empty()).then(|| text.to_owned());
        }
        self.question
            .options
            .get(self.selected)
            .map(|option| option.label.clone())
    }
}

fn line(size: f32, theme: &Theme) -> f32 {
    size * theme.text.line
}

fn wrapped(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    ink: egui::Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    ui.painter()
        .layout(text.to_owned(), font, ink, width.max(1.0))
}

fn question_text(
    ui: &Ui,
    theme: &Theme,
    question: &Question,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    wrapped(
        ui,
        &question.text,
        font_medium(theme.text.base),
        theme.colors.text,
        width - 2.0 * PAD_X,
    )
}

fn hint_text(ui: &Ui, theme: &Theme, hint: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    wrapped(
        ui,
        hint,
        font_regular(theme.text.meta),
        theme.colors.text_muted,
        width - 2.0 * theme.space.s4 - 30.0 - PAD_X,
    )
}

fn label_text(ui: &Ui, theme: &Theme, label: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    wrapped(
        ui,
        label,
        font_medium(theme.text.dense),
        theme.colors.text,
        width - 2.0 * theme.space.s4 - 30.0 - PAD_X,
    )
}

fn label_height(ui: &Ui, theme: &Theme, label: &str, width: f32) -> f32 {
    label_text(ui, theme, label, width)
        .size()
        .y
        .max(line(theme.text.dense, theme))
}

fn option_height(ui: &Ui, theme: &Theme, option: &QuestionOption, width: f32) -> f32 {
    let lines = label_height(ui, theme, &option.label, width)
        + if option.hint.is_empty() {
            0.0
        } else {
            hint_text(ui, theme, &option.hint, width)
                .size()
                .y
                .max(line(theme.text.meta, theme))
        };
    lines + theme.space.s10
}

fn other_height(theme: &Theme) -> f32 {
    line(theme.text.small, theme) + theme.space.s12
}

fn body_height(ui: &Ui, theme: &Theme, question: &Question, width: f32) -> f32 {
    let options: f32 = question
        .options
        .iter()
        .map(|option| option_height(ui, theme, option, width))
        .sum();
    let other = if question.free_text {
        other_height(theme)
    } else {
        0.0
    };
    question_text(ui, theme, question, width)
        .size()
        .y
        .max(line(theme.text.base, theme))
        + theme.space.s4
        + options
        + other
}

pub fn card_height(ui: &Ui, theme: &Theme, state: &QuestionUi, width: f32) -> f32 {
    let around = 2.0 * PAD_Y + line(theme.text.base, theme) + 2.0 * theme.space.s6 + BUTTON_H;
    let most = (ui.ctx().content_rect().height() * CARD_SHARE)
        .min(state.room)
        .max(CARD_MIN);
    (around + body_height(ui, theme, &state.question, width)).min(most)
}

fn show_body(ui: &mut Ui, theme: &Theme, state: &mut QuestionUi, width: f32) -> bool {
    let c = theme.colors;
    let height = body_height(ui, theme, &state.question, width);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let left = rect.left() + PAD_X;
    let mut y = rect.top();
    let asked = question_text(ui, theme, &state.question, width);
    let asked_height = asked.size().y.max(line(theme.text.base, theme));
    ui.painter().galley(egui::pos2(left, y), asked, c.text);
    y += asked_height + theme.space.s4;
    let radio = |ui: &Ui, centre: egui::Pos2, on: bool| {
        ui.painter().circle_stroke(
            centre,
            theme.sizes.radio / 2.0,
            Stroke::new(1.5, if on { c.accent } else { c.text_disabled }),
        );
        if on {
            ui.painter()
                .circle_filled(centre, theme.sizes.radio_dot / 2.0, c.accent);
        }
    };
    let count = state.question.options.len();
    let moved = std::mem::take(&mut state.reveal);
    for index in 0..count {
        let option = state.question.options[index].clone();
        let row_h = option_height(ui, theme, &option, width);
        let row = Rect::from_min_size(
            egui::pos2(rect.left() + theme.space.s4, y),
            vec2(rect.width() - 2.0 * theme.space.s4, row_h),
        );
        let response = ui.interact(
            row,
            ui.scope_id().with(("question-option", index)),
            Sense::click(),
        );
        let active = !state.on_other && state.selected == index;
        if active && moved {
            ui.scroll_to_rect(row, None);
        }
        if active || response.hovered() {
            ui.painter().rect(
                row,
                CornerRadius::same(theme.radii.r8),
                if active {
                    c.surface.lerp_to_gamma(c.accent, 0.1)
                } else {
                    c.hover
                },
                Stroke::NONE,
                StrokeKind::Inside,
            );
        }
        radio(
            ui,
            egui::pos2(
                row.left() + 14.0,
                row.top() + line(theme.text.dense, theme) / 2.0 + 5.0,
            ),
            active,
        );
        ui.painter().galley(
            egui::pos2(row.left() + 30.0, row.top() + 5.0),
            label_text(ui, theme, &option.label, width),
            c.text,
        );
        if !option.hint.is_empty() {
            let hint = hint_text(ui, theme, &option.hint, width);
            ui.painter().galley(
                egui::pos2(
                    row.left() + 30.0,
                    row.top() + 5.0 + label_height(ui, theme, &option.label, width),
                ),
                hint,
                c.text_muted,
            );
        }
        AgentControl::button(
            format!("composer.question.option:{index}"),
            option.label.as_str(),
        )
        .selected(active)
        .protected()
        .attach(ui, &response);
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            state.selected = index;
            state.on_other = false;
        }
        y += row_h;
    }
    let mut other_focused = false;
    if state.question.free_text {
        let row_h = other_height(theme);
        let row = Rect::from_min_size(
            egui::pos2(rect.left() + theme.space.s4, y),
            vec2(rect.width() - 2.0 * theme.space.s4, row_h),
        );
        radio(
            ui,
            egui::pos2(row.left() + 14.0, row.center().y),
            state.on_other,
        );
        let field_rect = Rect::from_min_max(
            egui::pos2(row.left() + 30.0, row.top() + 2.0),
            egui::pos2(row.right() - 4.0, row.bottom() - 2.0),
        );
        ui.painter().rect(
            field_rect,
            CornerRadius::same(theme.radii.r8),
            well_fill(theme),
            Stroke::new(1.0, if state.on_other { c.accent } else { c.border }),
            StrokeKind::Inside,
        );
        let mut field_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(field_rect.shrink2(vec2(8.0, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let field = field_ui.add(
            egui::TextEdit::singleline(&mut state.other)
                .id_salt("composer-question-other")
                .hint_text("Other… type your answer")
                .font(font_regular(theme.text.small))
                .frame(egui::Frame::NONE)
                .desired_width(f32::INFINITY),
        );
        AgentControl::text_input("composer.question.other", "Other… type your answer")
            .attach(ui, &field);
        if moved && state.on_other {
            ui.scroll_to_rect(row, None);
            field.request_focus();
        } else if moved {
            field.surrender_focus();
        }
        other_focused = field.has_focus() || (field.lost_focus() && !moved);
        if field.gained_focus() || field.changed() {
            state.on_other = true;
        }
    }
    other_focused
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionRequest {
    Answer { id: u64, text: String },
    Skip { id: u64 },
}

pub fn show(ui: &mut Ui, theme: &Theme, session_ui: &mut SessionUi) -> Option<QuestionRequest> {
    let c = theme.colors;
    let draft_empty = session_ui.draft.is_empty();
    let state = session_ui.question.as_mut()?;
    let width = ui.available_width();
    let height = card_height(ui, theme, state, width);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.surface,
        Stroke::new(1.0, c.needs_border),
        StrokeKind::Inside,
    );
    let left = rect.left() + PAD_X;
    let right = rect.right() - PAD_X;
    let y = rect.top() + PAD_Y;
    let head = line(theme.text.base, theme);
    let who = if state.question.asker.is_empty() {
        "The agent".to_owned()
    } else {
        state.question.asker.clone()
    };
    let dot = theme.sizes.chip_dot_small;
    ui.painter().circle_filled(
        egui::pos2(left + dot / 2.0, y + head / 2.0),
        dot / 2.0,
        c.warn,
    );
    ui.painter().text(
        egui::pos2(left + dot + theme.space.s8, y + head / 2.0),
        egui::Align2::LEFT_CENTER,
        format!("{who} asks"),
        font_semibold(theme.text.small),
        c.needs_text,
    );
    ui.painter().text(
        egui::pos2(right, y + head / 2.0),
        egui::Align2::RIGHT_CENTER,
        "waiting for you",
        font_regular(theme.text.meta),
        c.text_muted,
    );
    let body = Rect::from_min_max(
        egui::pos2(rect.left(), y + head + theme.space.s6),
        egui::pos2(
            rect.right(),
            rect.bottom() - PAD_Y - BUTTON_H - theme.space.s6,
        ),
    );
    let mut body_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    let other_focused = egui::ScrollArea::vertical()
        .id_salt(("question-body", state.question.id))
        .max_height(body.height())
        .auto_shrink(false)
        .show(&mut body_ui, |ui| show_body(ui, theme, state, width))
        .inner;
    let count = state.question.options.len();
    let y = body.bottom() + theme.space.s6;
    let hint_room = right - left - 2.0 * BUTTON_W - 2.0 * theme.space.s6;
    let hint = keys_hint(hint_room, |text| {
        crate::theme::text_width(ui.painter(), text, font_regular(theme.text.micro))
    });
    if let Some(hint) = hint {
        ui.painter().text(
            egui::pos2(left, y + BUTTON_H / 2.0),
            egui::Align2::LEFT_CENTER,
            hint,
            font_regular(theme.text.micro),
            c.text_muted,
        );
    }
    let button = |ui: &mut Ui, label: &str, id: &str, right_edge: f32, primary: bool| {
        let button_rect = Rect::from_min_size(
            egui::pos2(right_edge - BUTTON_W, y),
            vec2(BUTTON_W, BUTTON_H),
        );
        let response = ui.interact(button_rect, ui.scope_id().with(id), Sense::click());
        let mut control = AgentControl::button(id.to_owned(), label.to_owned());
        if primary {
            control = control.protected();
        }
        control.attach(ui, &response);
        let tone = if primary { Tone::Primary } else { Tone::Plain };
        let look = face(theme, tone, Some(interaction(&response)));
        paint_face(ui.painter(), theme, button_rect, look);
        ui.painter().text(
            button_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font_medium(theme.text.small),
            look.ink,
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    };
    let answer_click = button(ui, "Answer", "composer.question.answer", right, true);
    let skip_click = button(
        ui,
        "Skip",
        "composer.question.skip",
        right - BUTTON_W - theme.space.s6,
        false,
    );
    let typing = ui.ctx().egui_wants_keyboard_input();
    let pressed = ui.input(|input| input.pointer.any_pressed()) && ui.rect_contains_pointer(rect);
    let elsewhere = ui.data_mut(|data| {
        let here = other_focused
            || pressed
            || data
                .get_temp::<bool>(message_box_focus())
                .unwrap_or_default();
        let last = data.get_temp_mut_or_default::<bool>(message_box_focus().with("elsewhere"));
        *last = !here && (typing || *last);
        *last
    });
    let keys_free = draft_empty && !other_focused && !elsewhere;
    let (down, up, enter, escape, digit) = ui.input_mut(|input| {
        let digit = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ]
        .iter()
        .position(|key| keys_free && input.consume_key(Modifiers::NONE, *key));
        let arrows = keys_free || other_focused;
        (
            arrows && input.consume_key(Modifiers::NONE, Key::ArrowDown),
            arrows && input.consume_key(Modifiers::NONE, Key::ArrowUp),
            (keys_free || other_focused) && input.consume_key(Modifiers::NONE, Key::Enter),
            !elsewhere && input.consume_key(Modifiers::NONE, Key::Escape),
            digit,
        )
    });
    state.reveal |= down || up || digit.is_some();
    let rows = state.rows();
    if down && rows > 0 {
        let now = if state.on_other {
            count
        } else {
            state.selected
        };
        let next = (now + 1) % rows;
        state.on_other = next >= count;
        state.selected = next.min(count.saturating_sub(1));
    }
    if up && rows > 0 {
        let now = if state.on_other {
            count
        } else {
            state.selected
        };
        let next = (now + rows - 1) % rows;
        state.on_other = next >= count;
        state.selected = next.min(count.saturating_sub(1));
    }
    if let Some(index) = digit
        && index < count
    {
        state.selected = index;
        state.on_other = false;
    }
    let id = state.question.id;
    if escape || skip_click {
        session_ui.question = None;
        return Some(QuestionRequest::Skip { id });
    }
    if answer_click || enter {
        let answer = state.answer();
        if answer.is_some() {
            session_ui.question = None;
        }
        return answer.map(|text| QuestionRequest::Answer { id, text });
    }
    None
}

pub(super) fn keys_hint(room: f32, width_of: impl Fn(&str) -> f32) -> Option<&'static str> {
    [
        "↑↓ choose · Enter answer · Esc skip",
        "Enter answer · Esc skip",
        "↑↓ choose",
    ]
    .into_iter()
    .find(|text| width_of(text) <= room)
}
