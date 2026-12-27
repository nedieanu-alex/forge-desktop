//! The two quiet rows the brain adds to a chat: what a turn started with, and what was
//! learned for next time (canvas `brain/Chat`).

use egui::{Align, Frame, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use forge_core::brain::{BrainScope, LessonId, LessonState, TEXT_BYTES};
use forge_core::ipc_brain::{BrainCall, BrainReply, LessonCard, LessonView};
use forge_core::surface::brain::{BRAIN_CORRECT, BRAIN_DELETE, BRAIN_KEEP, BRAIN_REFUSE};

use crate::brain::words;
use crate::drive::AgentControl;
use crate::icons;
use crate::kit::{Btn, TextBox, card_frame};
use crate::theme::{Theme, font_medium, font_regular};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    Undone,
    Removed,
    Refused,
    Off,
}

impl Gone {
    pub fn word(self) -> &'static str {
        match self {
            Gone::Undone => "undone",
            Gone::Removed => "removed",
            Gone::Refused => "not kept",
            Gone::Off => "switched off",
        }
    }
}

/// One lesson a chat learned, as it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedRow {
    pub lesson: LessonCard,
    pub why: String,
    pub waiting: bool,
    /// The lesson this one takes the place of, and what that one says.
    pub replaces: Option<LessonId>,
    pub replaced: Option<String>,
    pub gone: Option<Gone>,
    pub edit: Option<String>,
    pub problem: Option<String>,
}

impl LearnedRow {
    pub fn new(lesson: LessonCard, waiting: bool) -> Self {
        LearnedRow {
            lesson,
            why: String::new(),
            replaces: None,
            replaced: None,
            waiting,
            gone: None,
            edit: None,
            problem: None,
        }
    }

    /// Take over what the daemon says about this lesson today; `None` means it is deleted.
    pub(crate) fn refresh(&mut self, found: Option<&LessonView>) {
        let Some(view) = found else {
            self.gone = self.gone.or(Some(Gone::Removed));
            self.edit = None;
            return;
        };
        let lesson = &view.lesson;
        self.lesson.text.clone_from(&lesson.text);
        self.why.clone_from(&lesson.why);
        self.replaces = lesson.replaces;
        match lesson.state {
            LessonState::Off => {
                // Only a lesson that was never kept still says why it waited.
                let how = if lesson.waits.is_some() {
                    Gone::Refused
                } else {
                    Gone::Off
                };
                self.gone = self.gone.or(Some(how));
                self.edit = None;
            }
            LessonState::Waiting => {
                self.waiting = true;
                self.gone = None;
            }
            LessonState::Active | LessonState::Asleep => {
                self.waiting = false;
                self.gone = None;
            }
        }
    }

    /// Take over the answer to a call about this lesson.
    pub(crate) fn answered(&mut self, call: &BrainCall, reply: &BrainReply) {
        if let BrainReply::Refused(refusal) = reply {
            self.problem = Some(words::refusal(refusal));
            return;
        }
        self.problem = None;
        match call {
            BrainCall::Delete { .. } => self.gone = Some(Gone::Undone),
            BrainCall::Refuse { .. } => self.gone = Some(Gone::Refused),
            BrainCall::Keep { .. } => self.waiting = false,
            BrainCall::Correct { text, .. } => {
                self.lesson.text.clone_from(text);
                self.edit = None;
            }
            _ => {}
        }
    }
}

/// The lesson a chat row's call is about.
pub(crate) fn lesson_of(call: &BrainCall) -> Option<LessonId> {
    match call {
        BrainCall::Delete { id }
        | BrainCall::Keep { id }
        | BrainCall::Refuse { id }
        | BrainCall::Correct { id, .. } => Some(*id),
        _ => None,
    }
}

pub fn started_with(count: usize) -> String {
    match count {
        1 => "Started with 1 lesson".to_owned(),
        n => format!("Started with {n} lessons"),
    }
}

pub(crate) fn given_block(
    ui: &mut Ui,
    theme: &Theme,
    cards: &[LessonCard],
    expanded: &mut bool,
    rewound: bool,
    index: usize,
) {
    let c = theme.colors;
    let ink = if rewound { c.text_disabled } else { c.text_2 };
    let pad = theme.space.s12;
    let icon = theme.sizes.icon_inline;
    let gap = theme.space.s8;
    Frame::new()
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(theme.radii.r10)
        .inner_margin(Margin::symmetric(pad as i8, 0))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            let (row, response) =
                ui.allocate_exact_size(vec2(width, theme.sizes.row), Sense::click());
            let label = started_with(cards.len());
            let ink = if (response.hovered() || response.has_focus()) && !rewound {
                c.text
            } else {
                ink
            };
            let glyph = |x: f32| {
                Rect::from_center_size(pos2(x + icon / 2.0, row.center().y), vec2(icon, icon))
            };
            icons::BRAIN.paint(ui, glyph(row.left()), ink);
            ui.painter().text(
                pos2(row.left() + icon + gap, row.center().y),
                egui::Align2::LEFT_CENTER,
                &label,
                font_regular(theme.text.button),
                ink,
            );
            let chevron = if *expanded {
                icons::CHEVRON_DOWN
            } else {
                icons::CHEVRON_RIGHT
            };
            chevron.paint(ui, glyph(row.right() - icon), c.text_muted);
            AgentControl::button(format!("transcript.lessons:{index}"), label)
                .selected(*expanded)
                .attach(ui, &response);
            if response.clicked() {
                *expanded = !*expanded;
            }
            if !*expanded {
                return;
            }
            for card in cards {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(icon + gap);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&card.text)
                                .font(font_regular(theme.text.button))
                                .color(if rewound { c.text_disabled } else { c.text }),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(theme.space.s8);
            }
            ui.add_space(theme.space.s2);
        });
}

enum Press {
    Edit,
    Cancel,
    Call(BrainCall),
}

fn learned_title(row: &LearnedRow) -> String {
    let mut title = "Learned for next time".to_owned();
    if row.lesson.scope == BrainScope::Forge {
        title.push_str(" \u{b7} all of Forge");
    }
    if let Some(gone) = row.gone {
        title.push_str(" \u{b7} ");
        title.push_str(gone.word());
    } else if row.waiting {
        title.push_str(" \u{b7} waiting for your OK");
    }
    title
}

fn buttons(ui: &mut Ui, theme: &Theme, row: &LearnedRow, press: &mut Option<Press>) {
    if row.gone.is_some() || row.edit.is_some() {
        return;
    }
    let id = row.lesson.id;
    let height = theme.sizes.pill;
    let named = |label: &str| format!("{label}: {}", row.lesson.text);
    let mut shown = |ui: &mut Ui, button: Btn<'_>, then: Press| {
        if button.height(height).clicked(ui, theme) {
            *press = Some(then);
        }
    };
    if row.waiting {
        let keep = format!("transcript.lesson.keep:{}", id.0);
        let refuse = format!("transcript.lesson.refuse:{}", id.0);
        shown(
            ui,
            Btn::new(&refuse, "Not this")
                .named(&named("Not this"))
                .protected()
                .action(BRAIN_REFUSE),
            Press::Call(BrainCall::Refuse { id }),
        );
        shown(
            ui,
            Btn::new(&keep, "Keep")
                .named(&named("Keep"))
                .primary()
                .protected()
                .action(BRAIN_KEEP),
            Press::Call(BrainCall::Keep { id }),
        );
    } else {
        let edit_id = format!("transcript.lesson.edit:{}", id.0);
        let undo = format!("transcript.lesson.undo:{}", id.0);
        shown(ui, Btn::new(&edit_id, "Edit"), Press::Edit);
        shown(
            ui,
            Btn::new(&undo, "Undo")
                .named(&named("Undo"))
                .protected()
                .action(BRAIN_DELETE),
            Press::Call(BrainCall::Delete { id }),
        );
    }
}

/// Room the text of a learned card keeps before its buttons move under it.
fn narrowest_text(theme: &Theme) -> f32 {
    theme.sizes.sessions_panel
}

pub(crate) fn learned_block(ui: &mut Ui, theme: &Theme, row: &mut LearnedRow) -> Option<BrainCall> {
    let c = theme.colors;
    let icon = theme.sizes.icon_inline + theme.space.s2;
    let gap = theme.space.s12;
    let mut press = None;
    card_frame(theme, None)
        .inner_margin(Margin::symmetric(
            theme.space.s12 as i8,
            theme.space.s10 as i8,
        ))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(theme.space.s6, theme.space.s2);
            let labels: &[&str] = match (row.gone.is_some() || row.edit.is_some(), row.waiting) {
                (true, _) => &[],
                (false, true) => &["Not this", "Keep"],
                (false, false) => &["Edit", "Undo"],
            };
            let wanted: f32 = labels
                .iter()
                .map(|label| Btn::new(label, label).natural_width(ui, theme) + theme.space.s8)
                .sum::<f32>()
                + gap;
            let below = width - icon - gap - wanted < narrowest_text(theme);
            let text_width = width - icon - gap - if below { 0.0 } else { wanted };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let height = (theme.text.small + theme.text.card_title) * theme.text.line;
                let (cell, _) = ui.allocate_exact_size(vec2(icon, height), Sense::hover());
                let ink = if row.gone.is_some() {
                    c.text_muted
                } else {
                    c.accent_ink
                };
                icons::BRAIN.paint(
                    ui,
                    Rect::from_center_size(cell.center(), vec2(icon, icon)),
                    ink,
                );
                ui.vertical(|ui| {
                    ui.set_width(text_width);
                    ui.label(
                        RichText::new(learned_title(row))
                            .font(font_regular(theme.text.small))
                            .color(c.text_muted),
                    );
                    match row.edit.as_mut() {
                        Some(draft) => editor(ui, theme, row.lesson.id, draft, &mut press),
                        None => {
                            let ink = if row.gone.is_some() {
                                c.text_muted
                            } else {
                                c.text
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&row.lesson.text)
                                        .font(font_medium(theme.text.card_title))
                                        .color(ink),
                                )
                                .wrap(),
                            );
                        }
                    }
                    // Keep answers for all of it, so all of it is on the card.
                    if row.waiting && row.gone.is_none() {
                        let why = Some(row.why.trim()).filter(|why| !why.is_empty());
                        let old = row.replaced.as_deref().map(words::replaces_line);
                        for line in why.map(str::to_owned).into_iter().chain(old) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(line)
                                        .font(font_regular(theme.text.dense))
                                        .color(c.text_2),
                                )
                                .wrap(),
                            );
                        }
                    }
                    if let Some(problem) = &row.problem {
                        ui.label(
                            RichText::new(problem)
                                .font(font_regular(theme.text.small))
                                .color(c.error),
                        );
                    }
                });
                if !below && !labels.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = theme.space.s8;
                            buttons(ui, theme, row, &mut press);
                        });
                    });
                }
            });
            if below && !labels.is_empty() {
                ui.add_space(theme.space.s6);
                ui.horizontal(|ui| {
                    ui.add_space(icon + gap);
                    buttons(ui, theme, row, &mut press);
                });
            }
        });
    match press? {
        Press::Edit => {
            row.edit = Some(row.lesson.text.clone());
            row.problem = None;
            None
        }
        Press::Cancel => {
            row.edit = None;
            row.problem = None;
            None
        }
        Press::Call(call) => Some(call),
    }
}

fn editor(ui: &mut Ui, theme: &Theme, id: LessonId, draft: &mut String, press: &mut Option<Press>) {
    let field = format!("transcript.lesson.text:{}", id.0);
    TextBox::new(&field, "Lesson text")
        .rows(2)
        .prose()
        .show(ui, theme, draft);
    ui.add_space(theme.space.s4);
    ui.horizontal(|ui| {
        let save = format!("transcript.lesson.save:{}", id.0);
        let cancel = format!("transcript.lesson.cancel:{}", id.0);
        let off = text_problem(draft);
        if Btn::new(&save, "Save")
            .primary()
            .protected()
            .action(BRAIN_CORRECT)
            .off(off)
            .height(theme.sizes.pill)
            .clicked(ui, theme)
        {
            *press = Some(Press::Call(BrainCall::Correct {
                session: None,
                id,
                text: draft.trim().to_owned(),
                why: None,
            }));
        }
        if Btn::new(&cancel, "Cancel")
            .quiet()
            .height(theme.sizes.pill)
            .clicked(ui, theme)
        {
            *press = Some(Press::Cancel);
        }
        if let Some(off) = off {
            ui.label(
                RichText::new(off)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.text_muted),
            );
        }
    });
}

/// Why a lesson's text cannot be saved as it is.
pub(crate) fn text_problem(text: &str) -> Option<&'static str> {
    match text.trim().len() {
        0 => Some("Write the lesson first."),
        n if n > TEXT_BYTES => Some("Too long. Keep it to one or two short sentences."),
        _ => None,
    }
}

pub(crate) fn estimate_given(cards: usize, expanded: bool, theme: &Theme) -> f32 {
    let line = theme.text.button * theme.text.line + theme.space.s8;
    theme.sizes.row + if expanded { cards as f32 * line } else { 0.0 }
}

pub(crate) fn estimate_learned(theme: &Theme) -> f32 {
    (theme.text.small + theme.text.card_title) * theme.text.line + 2.0 * theme.space.s10 + 2.0
}
