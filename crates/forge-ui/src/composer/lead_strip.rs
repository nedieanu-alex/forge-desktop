use egui::{CornerRadius, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use forge_core::SessionId;

use crate::agent::state::AgentState;
use crate::drive::AgentControl;
use crate::elide::one_line;
use crate::heads::model::{HeadUi, HeadsModel, age_label};
use crate::icons::CHEVRON_RIGHT;
use crate::kit::{Btn, StateDot};
use crate::team_panel::{HeadsAction, head_dot};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::transcript::heads_block::{done_text, is_done};

pub fn is_shown(model: Option<&HeadsModel>) -> bool {
    model.is_some_and(|model| {
        let open: Vec<&HeadUi> = model.rows().filter(|head| head.is_open()).collect();
        !open.is_empty() && open.iter().any(|head| !is_done(head))
    })
}

fn strip_height(theme: &Theme, compact: bool) -> f32 {
    if compact {
        theme.sizes.row
    } else {
        theme.sizes.row + theme.space.s2
    }
}

fn margin_top(theme: &Theme, compact: bool) -> f32 {
    if compact {
        theme.space.s8
    } else {
        theme.space.s10
    }
}

pub fn height(theme: &Theme, model: Option<&HeadsModel>, compact: bool) -> f32 {
    if is_shown(model) {
        strip_height(theme, compact) + margin_top(theme, compact) + theme.space.s6 + theme.space.s4
    } else {
        0.0
    }
}

fn waiting_text(open: &[&HeadUi], since_ms: Option<u64>, now: i64, compact: bool) -> String {
    if compact {
        let waiting = open.iter().filter(|head| !is_done(head)).count();
        return format!(
            "waiting on {waiting} head{} \u{b7} {}",
            if waiting == 1 { "" } else { "s" },
            done_text(open)
        );
    }
    match since_ms {
        Some(since) => format!(
            "waiting on heads \u{b7} {}",
            age_label((now - since as i64).max(0))
        ),
        None => "waiting on heads".to_owned(),
    }
}

pub fn show_lead_strip(
    ui: &mut Ui,
    theme: &Theme,
    state: &AgentState,
    lead: SessionId,
    compact: bool,
) -> Vec<HeadsAction> {
    let mut actions = Vec::new();
    let model = state.heads.get(&lead);
    if !is_shown(model) {
        return actions;
    }
    let Some(model) = model else {
        return actions;
    };
    let c = theme.colors;
    let open: Vec<&HeadUi> = model.rows().filter(|head| head.is_open()).collect();
    let width = theme
        .sizes
        .composer_max_width
        .min(ui.available_width())
        .max(240.0);
    let height = strip_height(theme, compact);
    ui.add_space(margin_top(theme, compact));
    let left = ui.max_rect().center().x - width / 2.0;
    let rect = Rect::from_min_size(pos2(left, ui.cursor().top()), vec2(width, height));
    ui.advance_cursor_after_rect(rect);
    let painter = ui.painter().clone();
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.bg,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let pad = if compact {
        theme.space.s10
    } else {
        theme.space.s12
    };
    let centre_y = rect.center().y;
    let square = theme.sizes.chip_dot_large;
    painter.rect_filled(
        Rect::from_center_size(
            pos2(rect.left() + pad + square / 2.0, centre_y),
            vec2(square, square),
        ),
        CornerRadius::same(2),
        c.accent,
    );
    let mut x = rect.left() + pad + square + theme.space.s8;
    let name = painter.layout_no_wrap("Lead".to_owned(), font_semibold(theme.text.dense), c.text);
    painter.galley(
        pos2(x, centre_y - name.size().y / 2.0),
        name.clone(),
        c.text,
    );
    x += name.size().x + theme.space.s8;

    let stoppable = state.stop_all_off(lead).is_none();
    let stop = Btn::new("lead.strip.stop_all", "Stop all")
        .danger()
        .small()
        .protected();
    let stop_width = stop.natural_width(ui, theme);
    let pad_right = if compact {
        theme.space.s6 - 1.0
    } else {
        theme.space.s6
    };
    let stop_rect = Rect::from_min_size(
        pos2(
            rect.right() - pad_right - stop_width,
            centre_y - theme.sizes.small_btn / 2.0,
        ),
        vec2(stop_width, theme.sizes.small_btn),
    );
    let mut right = if stoppable {
        stop_rect.left() - theme.space.s8
    } else {
        stop_rect.right()
    };
    if !compact {
        let done = painter.layout_no_wrap(
            done_text(&open),
            font_regular(theme.text.dense),
            c.text_muted,
        );
        right -= done.size().x;
        painter.galley(
            pos2(right, centre_y - done.size().y / 2.0),
            done,
            c.text_muted,
        );
        right -= theme.space.s8;
    }

    let now = forge_core::now_ms();
    let since = state
        .session_ui
        .get(&lead)
        .and_then(|session| session.running_since_ms);
    let text = waiting_text(&open, since, now, compact);
    let text_galley =
        painter.layout_no_wrap(text.clone(), font_regular(theme.text.dense), c.text_muted);
    let text_room = (right - x).max(0.0);
    let text_fit = if compact {
        text_room
    } else {
        text_galley.size().x.min(text_room)
    };
    let shown = one_line(
        &painter,
        &text,
        font_regular(theme.text.dense),
        c.text_muted,
        text_fit,
    );
    painter.galley(
        pos2(x, centre_y - shown.size().y / 2.0),
        shown.clone(),
        c.text_muted,
    );
    x += shown.size().x + theme.space.s8;

    if !compact {
        let side = theme.sizes.icon_inline;
        if right - x >= side {
            CHEVRON_RIGHT.paint(
                ui,
                Rect::from_center_size(pos2(x + side / 2.0, centre_y), vec2(side, side)),
                c.text_muted,
            );
            x += side + theme.space.s8;
        }
        let chip_height = theme.sizes.seg_item - theme.space.s2;
        for head in &open {
            let role = head.row.role.as_str();
            let label =
                painter.layout_no_wrap(role.to_owned(), font_medium(theme.text.dense), c.text_2);
            let dot = StateDot::size(theme) - theme.space.s2;
            let chip_width = theme.space.s8 * 2.0 + dot + theme.space.s6 + label.size().x;
            if x + chip_width > right {
                break;
            }
            let chip = Rect::from_min_size(
                pos2(x, centre_y - chip_height / 2.0),
                vec2(chip_width, chip_height),
            );
            let response = ui.interact(
                chip,
                ui.scope_id().with(("lead-strip-head", head.row.id)),
                Sense::click(),
            );
            painter.rect_filled(
                chip,
                CornerRadius::same(theme.radii.r7),
                if response.hovered() { c.hover } else { c.panel },
            );
            head_dot(head).paint(
                &painter,
                pos2(chip.left() + theme.space.s8 + dot / 2.0, centre_y),
                theme,
            );
            painter.galley(
                pos2(
                    chip.left() + theme.space.s8 + dot + theme.space.s6,
                    centre_y - label.size().y / 2.0,
                ),
                label,
                c.text_2,
            );
            AgentControl::button(
                format!("lead.strip.head:{}", head.row.id.0),
                format!("{}, {}", role, head.state_word()),
            )
            .attach(ui, &response);
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if response.clicked() {
                actions.push(HeadsAction::Focus {
                    lead,
                    head: Some(head.row.id),
                });
            }
            x += chip_width + theme.space.s6;
        }
    }

    let mut stop_ui = ui.new_child(UiBuilder::new().max_rect(stop_rect));
    if stoppable && stop.show(&mut stop_ui, theme).clicked() {
        actions.push(HeadsAction::StopAll { lead });
    }
    ui.add_space(theme.space.s6);
    actions
}
