use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::SessionId;
use forge_core::hydra::HeadPhase;

use crate::drive::AgentControl;
use crate::elide::one_line;
use crate::heads::model::{HeadUi, HeadsModel, age_label, head_display_name};
use crate::icons::CHEVRON_RIGHT;
use crate::kit::StateDot;
use crate::team_panel::{head_dot, paint_counts_right, paint_role_chip, role_chip_width};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::transcript::blocks::TranscriptAction;

const MAX_ROWS: usize = 12;
const WIDE_FROM: f32 = 440.0;

pub struct HeadsEnv<'a> {
    pub lead: SessionId,
    pub heads: &'a HeadsModel,
    pub now: i64,
}

fn line_height(theme: &Theme, size: f32) -> f32 {
    (size * theme.text.line).ceil()
}

fn wide(width: f32) -> bool {
    width >= WIDE_FROM
}

fn row_height(theme: &Theme, width: f32) -> f32 {
    if wide(width) {
        theme.space.s6 * 2.0
            + line_height(theme, theme.text.button)
            + 1.0
            + line_height(theme, theme.text.small)
    } else {
        theme.sizes.row
    }
}

pub fn rows_shown(floor: usize, frozen: Option<usize>) -> usize {
    frozen.unwrap_or(0).max(floor).clamp(1, MAX_ROWS)
}

pub fn height(theme: &Theme, rows: usize, width: f32) -> f32 {
    theme.sizes.row + rows.clamp(1, MAX_ROWS) as f32 * row_height(theme, width)
}

pub fn freeze(env: Option<&HeadsEnv<'_>>, floor: usize, frozen: &mut Option<usize>) {
    if frozen.is_some() {
        return;
    }
    if let Some(env) = env {
        let live = env.heads.rows().count();
        if live > 0 && live >= floor {
            *frozen = Some(live);
        }
    }
}

pub fn header_counts(rows: &[&HeadUi]) -> String {
    let count = |phase: HeadPhase| rows.iter().filter(|head| head.row.phase == phase).count();
    let mut parts = Vec::new();
    for (phase, word) in [
        (HeadPhase::Running, "running"),
        (HeadPhase::Paused, "waiting"),
        (HeadPhase::Failed, "failed"),
        (HeadPhase::Escaped, "escaped"),
    ] {
        let n = count(phase);
        if n > 0 {
            parts.push(format!("{n} {word}"));
        }
    }
    if parts.is_empty() {
        let done = rows.iter().filter(|head| is_done(head)).count();
        if done > 0 {
            parts.push("all done".to_owned());
        }
    }
    parts.join(" \u{b7} ")
}

pub fn is_done(head: &HeadUi) -> bool {
    head.row.merged || head.row.phase == HeadPhase::Done
}

pub fn done_text(rows: &[&HeadUi]) -> String {
    let done = rows.iter().filter(|head| is_done(head)).count();
    format!("{done} of {} done", rows.len())
}

pub fn detail_line(head: &HeadUi, now: i64) -> String {
    let name = head_display_name(&head.row);
    let activity = head.row.now.as_deref().filter(|text| !text.is_empty());
    match head.row.phase {
        HeadPhase::Running => {
            let mut parts = vec![name, activity.unwrap_or("starting").to_owned()];
            if head.row.created_ms > 0 {
                parts.push(age_label(head.age_ms(now)));
            }
            parts.join(" \u{b7} ")
        }
        HeadPhase::Paused => match activity {
            Some(why) => format!("{name} \u{b7} waiting, {why}"),
            None => format!("{name} \u{b7} waiting"),
        },
        _ => format!("{name} \u{b7} {}", head.state_word()),
    }
}

fn row_label(head: &HeadUi) -> String {
    format!(
        "{}, {}, {}: {}",
        head_display_name(&head.row),
        head.row.role.as_str(),
        head.state_word(),
        head.task()
    )
}

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    env: Option<&HeadsEnv<'_>>,
    rows: usize,
    block: usize,
    actions: &mut Vec<TranscriptAction>,
) {
    let c = theme.colors;
    let width = ui.available_width();
    let total = height(theme, rows, width);
    let (rect, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.surface,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let heads: Vec<&HeadUi> = env
        .map(|env| env.heads.rows().take(rows).collect())
        .unwrap_or_default();
    let pad = theme.space.s12;
    let header = Rect::from_min_size(rect.min, vec2(width, theme.sizes.row));
    let title =
        painter.layout_no_wrap("Heads".to_owned(), font_semibold(theme.text.button), c.text);
    let title_width = title.size().x;
    painter.galley(
        pos2(
            header.left() + pad,
            header.center().y - title.size().y / 2.0,
        ),
        title,
        c.text,
    );
    let mut right_edge = header.right() - pad;
    if wide(width) && !heads.is_empty() {
        let done = painter.layout_no_wrap(
            done_text(&heads),
            font_regular(theme.text.small),
            c.text_muted,
        );
        right_edge -= done.size().x;
        painter.galley(
            pos2(right_edge, header.center().y - done.size().y / 2.0),
            done,
            c.text_muted,
        );
        right_edge -= theme.space.s8;
    }
    let counts_left = header.left() + pad + title_width + theme.space.s8;
    let counts = one_line(
        &painter,
        &header_counts(&heads),
        font_regular(theme.text.small),
        c.text_muted,
        right_edge - counts_left,
    );
    painter.galley(
        pos2(counts_left, header.center().y - counts.size().y / 2.0),
        counts,
        c.text_muted,
    );
    let row_h = row_height(theme, width);
    for index in 0..rows.clamp(1, MAX_ROWS) {
        let top = header.bottom() + index as f32 * row_h;
        let row = Rect::from_min_size(pos2(rect.left(), top), vec2(width, row_h));
        painter.hline(
            row.x_range().shrink(1.0),
            row.top(),
            Stroke::new(1.0, c.border),
        );
        let Some(head) = heads.get(index) else {
            let text = one_line(
                &painter,
                "Starting a head\u{2026}",
                font_regular(theme.text.small),
                c.text_muted,
                width - pad * 2.0,
            );
            painter.galley(
                pos2(row.left() + pad, row.center().y - text.size().y / 2.0),
                text,
                c.text_muted,
            );
            continue;
        };
        let id = ui.scope_id().with(("heads-row", block, head.row.id));
        let response = ui.interact(row, id, Sense::click());
        if response.hovered() {
            let last = index + 1 == rows.clamp(1, MAX_ROWS);
            let inner = f32::from(theme.radii.r12) - 1.0;
            let radius = if last {
                CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: inner as u8,
                    se: inner as u8,
                }
            } else {
                CornerRadius::ZERO
            };
            painter.rect_filled(
                Rect::from_min_max(
                    pos2(row.left() + 1.0, row.top() + 1.0),
                    pos2(
                        row.right() - 1.0,
                        row.bottom() - if last { 1.0 } else { 0.0 },
                    ),
                ),
                radius,
                c.hover,
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        paint_head_row(ui, theme, head, row, env.map_or(0, |env| env.now));
        AgentControl::row(
            format!("transcript.heads:{block}.open:{}", head.row.id.0),
            row_label(head),
        )
        .attach(ui, &response);
        if response.clicked() {
            actions.push(TranscriptAction::FocusHead { head: head.row.id });
        }
    }
}

fn paint_head_row(ui: &Ui, theme: &Theme, head: &HeadUi, row: Rect, now: i64) {
    let painter = ui.painter();
    let c = theme.colors;
    let pad = theme.space.s12;
    let wide_row = wide(row.width());
    let first = if wide_row {
        theme.space.s6 + line_height(theme, theme.text.button) / 2.0
    } else {
        row.height() / 2.0
    };
    let centre_y = row.top() + first;
    let side = StateDot::size(theme);
    head_dot(head).paint(
        painter,
        pos2(row.left() + pad + side / 2.0, centre_y),
        theme,
    );
    let dimmed = !head.is_open() || head.row.merged;
    let mut left = row.left() + pad + side + theme.space.s8;
    let role = head.row.role.as_str();
    let chip_width = role_chip_width(painter, theme, role);
    paint_role_chip(painter, theme, pos2(left, centre_y), role, c.panel);
    left += chip_width + theme.space.s8;
    let mut right = row.right() - pad;
    if wide_row {
        let side = theme.sizes.icon_inline;
        CHEVRON_RIGHT.paint(
            ui,
            Rect::from_center_size(pos2(right - side / 2.0, centre_y), vec2(side, side)),
            c.text_muted,
        );
        right -= side + theme.space.s8;
    }
    let changed = crate::team_panel::has_changes(head);
    if changed {
        right -= paint_counts_right(painter, theme, head, pos2(right, centre_y));
        right -= theme.space.s8;
    } else if !wide_row {
        let word = painter.layout_no_wrap(
            head.state_word().to_owned(),
            font_regular(theme.text.chip),
            c.text_muted,
        );
        right -= word.size().x;
        painter.galley(
            pos2(right, centre_y - word.size().y / 2.0),
            word,
            c.text_muted,
        );
        right -= theme.space.s8;
    }
    let ink = if dimmed { c.text_muted } else { c.text };
    let task = one_line(
        painter,
        &head.task(),
        font_medium(theme.text.button),
        ink,
        right - left,
    );
    painter.galley(pos2(left, centre_y - task.size().y / 2.0), task, ink);
    if wide_row {
        let line = one_line(
            painter,
            &detail_line(head, now),
            font_regular(theme.text.small),
            c.text_muted,
            row.right() - pad - (row.left() + pad + side + theme.space.s8),
        );
        painter.galley(
            pos2(
                row.left() + pad + side + theme.space.s8,
                row.top() + theme.space.s6 + line_height(theme, theme.text.button) + 1.0,
            ),
            line,
            c.text_muted,
        );
    }
}
