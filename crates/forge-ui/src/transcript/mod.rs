pub mod blocks;
pub mod copy;
pub mod heads_block;
pub mod highlight;
pub mod lessons;
pub mod markdown;
pub mod missing;
pub mod model;
pub mod paths;
pub mod retry;
pub mod tool_kind;
pub mod tool_label;
pub mod virtual_list;

use egui::{
    Color32, CornerRadius, Key, Modifiers, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};

use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium};
use crate::transcript::blocks::{block_gap, content_padding, show_block, transcript_column_width};
use crate::transcript::retry::retry_row;
pub use blocks::TranscriptAction;

pub use blocks::{Block, NoticeKind, PlanStep, ToolCallRow, ToolGroup};
pub use heads_block::HeadsEnv;
pub use highlight::{HighlightSpan, HighlightedCode, HighlightedLine, SyntaxToken, highlight};
pub use lessons::{Gone, LearnedRow, started_with};
pub use markdown::{MdBlock, MdDoc, MdInline, is_clickable_link, render_markdown};
pub use model::{RetryOffer, TranscriptEventError, TranscriptModel, split_plan_steps};
pub use paths::{FileRef, FileState, PathChecker};
pub use tool_kind::ToolKind;
pub use virtual_list::{ScrollAnchor, Unseen, VirtualList, VisibleRange};

const BOTTOM_TOLERANCE: f32 = 4.0;

#[derive(Debug, Clone, Default)]
pub struct TranscriptOutput {
    pub actions: Vec<TranscriptAction>,
    pub laid_out_blocks: usize,
    pub at_bottom: bool,
    pub unseen: Option<Unseen>,
}

pub const JUMP_LABEL: &str = "New output";
pub const JUMP_CONTROL: &str = "transcript.jump_latest";

fn paint_down_arrow(painter: &egui::Painter, rect: Rect, colour: Color32, width: f32) {
    let at = |x: f32, y: f32| {
        pos2(
            rect.left() + x / 24.0 * rect.width(),
            rect.top() + y / 24.0 * rect.height(),
        )
    };
    let stroke = Stroke::new(width, colour);
    painter.line(vec![at(12.0, 5.0), at(12.0, 19.0)], stroke);
    painter.line(vec![at(6.0, 13.0), at(12.0, 19.0), at(18.0, 13.0)], stroke);
}

fn jump_pill(ui: &mut Ui, theme: &Theme, area: Rect, unseen: Unseen) -> bool {
    let c = theme.colors;
    let label = if unseen.blocks > 0 {
        format!("{JUMP_LABEL} \u{b7} {}", unseen.blocks)
    } else {
        JUMP_LABEL.to_owned()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.clone(), font_medium(theme.text.small), c.text);
    let icon = 13.0;
    let pad = theme.space.s10 + 1.0;
    let gap = theme.space.s6;
    let size = vec2(pad * 2.0 + icon + gap + galley.size().x, 28.0);
    let rect = Rect::from_min_size(
        pos2(
            area.right() - theme.space.s22 - size.x,
            area.bottom() - theme.space.s12 - size.y,
        ),
        size,
    );
    let response = ui.interact(rect, ui.scope_id().with(JUMP_CONTROL), Sense::click());
    AgentControl::button(JUMP_CONTROL, label).attach(ui, &response);
    let painter = ui.painter();
    let shadow = Rect::from_min_max(rect.min + vec2(0.0, 6.0), rect.max + vec2(0.0, 6.0));
    painter.rect_filled(
        shadow.expand(theme.space.s4),
        CornerRadius::same(18),
        c.shadow.gamma_multiply(0.5),
    );
    painter.rect(
        rect,
        CornerRadius::same(14),
        if response.hovered() {
            c.hover_strong
        } else {
            c.surface_2
        },
        Stroke::new(1.0, c.border_focus),
        StrokeKind::Inside,
    );
    paint_down_arrow(
        painter,
        Rect::from_center_size(
            pos2(rect.left() + pad + icon / 2.0, rect.center().y),
            vec2(icon, icon),
        ),
        c.text,
        1.4,
    );
    painter.galley(
        pos2(
            rect.left() + pad + icon + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        c.text,
    );
    if response.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

fn transcript_keys(ui: &mut Ui, list: &mut VirtualList, area: Rect, line: f32, page: f32) {
    let (pressed_inside, pressed_outside, over) = ui.input(|i| {
        let at = i.pointer.interact_pos();
        let over = at.is_some_and(|p| area.contains(p));
        (
            i.pointer.any_pressed() && over,
            i.pointer.any_pressed() && !over,
            i.pointer.hover_pos().is_some_and(|p| area.contains(p)),
        )
    });
    if pressed_inside {
        list.set_focused(true);
    } else if pressed_outside {
        list.set_focused(false);
    }
    if ui.ctx().egui_wants_keyboard_input() || !(list.is_focused() || over) {
        return;
    }
    let jump = |key: Key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
    if jump(Key::Home) {
        list.jump_to_first();
    } else if jump(Key::End) {
        list.jump_to_latest();
    } else if jump(Key::PageUp) {
        list.scroll_by(-page);
    } else if jump(Key::PageDown) {
        list.scroll_by(page);
    } else if jump(Key::ArrowUp) {
        list.scroll_by(-line);
    } else if jump(Key::ArrowDown) {
        list.scroll_by(line);
    }
}

pub fn show_transcript(
    ui: &mut Ui,
    model: &mut TranscriptModel,
    list: &mut VirtualList,
    theme: &Theme,
) -> TranscriptOutput {
    show_transcript_with(ui, model, list, theme, None)
}

pub fn content_width(theme: &Theme, available: f32) -> f32 {
    (available - 2.0 * content_padding(theme).x)
        .max(1.0)
        .min(transcript_column_width(theme))
}

pub fn show_transcript_with(
    ui: &mut Ui,
    model: &mut TranscriptModel,
    list: &mut VirtualList,
    theme: &Theme,
    heads: Option<&HeadsEnv<'_>>,
) -> TranscriptOutput {
    // Streaming deltas only mark their block dirty; this is the one parse per frame.
    model.sync_dirty();
    list.set_len(model.len());
    let viewport_height = ui.available_height();
    let area = ui.max_rect();
    transcript_keys(
        ui,
        list,
        area,
        theme.text.base * theme.text.line,
        viewport_height * 0.9,
    );
    let width = content_width(theme, ui.available_width());
    let gap = block_gap(theme);
    let wheel_up =
        ui.rect_contains_pointer(ui.max_rect()) && ui.input(|i| i.smooth_scroll_delta.y > 0.0);
    let sticky = list.stick_to_bottom() && !wheel_up;
    let previous_scroll = if sticky {
        list.max_scroll(width, viewport_height)
    } else {
        list.scroll_offset()
    };
    let anchor = (!sticky).then(|| list.anchor_at(width, previous_scroll));
    let unseen_below = anchor
        .filter(|anchor| !list.is_measured(width, anchor.index))
        .map(|anchor| list.height_at(width, anchor.index) - anchor.offset_in_block);
    let mut output = TranscriptOutput::default();
    let offer = model.retry_offer().cloned();
    let fade = ui.spacing().scroll.fade;
    crate::settings::kit::soft_fade(ui, theme);
    let scroll = ScrollArea::vertical()
        .vertical_scroll_offset(previous_scroll)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().scroll.fade = fade;
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let range = list.visible_range(width, previous_scroll, viewport_height);
            let mut virtual_bottom = range.start_y;
            for index in range.start..range.end {
                virtual_bottom += list.height_at(width, index);
            }
            ui.add_space(range.start_y);
            let blocks = model.len();
            let mut measurements = Vec::with_capacity(range.end - range.start);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    let (all, files) = model.blocks_and_files();
                    let offer = offer.as_ref();
                    for index in range.start..range.end {
                        if let Some(block) = all.get_mut(index) {
                            let trailing =
                                if index + 1 < blocks || matches!(block, Block::Assistant { .. }) {
                                    gap
                                } else {
                                    0.0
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
                            let height = height
                                + offer
                                    .filter(|offer| offer.block == index)
                                    .map_or(0.0, |offer| {
                                        retry_row(ui, theme, offer, &mut output.actions)
                                    })
                                + trailing;
                            measurements.push((index, height));
                            output.laid_out_blocks += 1;
                            if trailing > 0.0 {
                                ui.add_space(trailing);
                            }
                        }
                    }
                });
            });
            ui.add_space((range.total_height - virtual_bottom).max(0.0));
            list.measure_many(width, &measurements);
        });
    let reported_scroll = scroll.state.clamped_offset().y;
    let drawn_max = (scroll.content_size.y - scroll.inner_rect.height()).max(0.0);
    let measured_max = list.max_scroll(width, viewport_height);
    let (final_scroll, pinned) = match anchor {
        Some(mut anchor) => {
            if let Some(below) = unseen_below {
                let real = list.height_at(width, anchor.index);
                let offset = (real - below).max(0.0);
                if (offset - anchor.offset_in_block).abs() > 0.5 {
                    anchor.offset_in_block = offset;
                    if ui.ctx().current_pass_index() == 0 {
                        ui.ctx().request_discard("earlier message measured");
                    }
                    ui.ctx().request_repaint();
                }
            }
            // Correct for measured height changes above the viewport while preserving any
            // scrolling the user did during this frame.
            let anchored_scroll = list.scroll_for_anchor(width, anchor);
            let user_delta = reported_scroll - previous_scroll;
            let offset = (anchored_scroll + user_delta).clamp(0.0, measured_max);
            (offset, offset >= drawn_max - BOTTOM_TOLERANCE)
        }
        None if reported_scroll + BOTTOM_TOLERANCE < previous_scroll.min(drawn_max) => {
            (reported_scroll, false)
        }
        None => {
            if (measured_max - previous_scroll).abs() > 0.5 {
                if ui.ctx().current_pass_index() == 0 {
                    ui.ctx().request_discard("transcript block measured");
                }
                ui.ctx().request_repaint();
            }
            (measured_max, true)
        }
    };
    list.set_scroll_offset(final_scroll);
    list.set_stick_to_bottom(pinned);
    list.track_away(model.len(), model.revision());
    output.at_bottom = list.is_at_bottom();
    output.unseen = list.unseen(model.len(), model.revision());
    if let Some(unseen) = output.unseen
        && jump_pill(ui, theme, area, unseen)
    {
        list.jump_to_latest();
        ui.ctx().request_repaint();
    }
    output
}
