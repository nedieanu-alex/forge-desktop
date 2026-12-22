use egui::{CornerRadius, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium};

pub const COPIED_FOR_S: f64 = 1.5;
pub const COPY_LABEL: &str = "Copy";
pub const COPIED_LABEL: &str = "Copied";
pub const COPY_MESSAGE_TIP: &str = "Copy message";

const ICON: f32 = 12.0;
const ICON_ONLY_ICON: f32 = 13.0;

fn copied_key(ui: &Ui, control: &str) -> Id {
    ui.scope_id().with(("transcript.copied", control))
}

pub fn is_copied(ui: &Ui, control: &str) -> bool {
    let now = ui.input(|i| i.time);
    ui.data(|d| d.get_temp::<f64>(copied_key(ui, control)))
        .is_some_and(|at| now - at < COPIED_FOR_S)
}

fn mark_copied(ui: &Ui, control: &str) {
    let now = ui.input(|i| i.time);
    ui.data_mut(|d| d.insert_temp(copied_key(ui, control), now));
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(COPIED_FOR_S));
}

fn p(rect: Rect, size: f32, x: f32, y: f32) -> Pos2 {
    pos2(rect.left() + x / 24.0 * size, rect.top() + y / 24.0 * size)
}

pub fn paint_copy_icon(ui: &Ui, rect: Rect, colour: egui::Color32) {
    let size = rect.width().min(rect.height());
    let stroke = Stroke::new((size / 12.0).max(1.0), colour);
    let painter = ui.painter();
    painter.rect_stroke(
        Rect::from_min_max(p(rect, size, 9.0, 9.0), p(rect, size, 19.0, 19.0)),
        CornerRadius::ZERO,
        stroke,
        StrokeKind::Middle,
    );
    painter.line(
        vec![
            p(rect, size, 5.0, 15.0),
            p(rect, size, 5.0, 5.0),
            p(rect, size, 15.0, 5.0),
        ],
        stroke,
    );
}

pub fn paint_check_icon(ui: &Ui, rect: Rect, colour: egui::Color32) {
    let size = rect.width().min(rect.height());
    let stroke = Stroke::new((size / 12.0).max(1.0), colour);
    ui.painter().line(
        vec![
            p(rect, size, 5.0, 12.0),
            p(rect, size, 10.0, 17.0),
            p(rect, size, 19.0, 7.0),
        ],
        stroke,
    );
}

pub fn copy_labelled(
    ui: &mut Ui,
    theme: &Theme,
    control: &str,
    accessible: &str,
    source: &str,
) -> bool {
    let copied = is_copied(ui, control);
    let label = if copied { COPIED_LABEL } else { COPY_LABEL };
    let font = font_medium(theme.text.small);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, theme.colors.text_muted);
    let pad = theme.space.s8 + 1.0;
    let gap = theme.space.s6;
    let size = vec2(pad * 2.0 + ICON + gap + galley.size().x, 24.0);
    let (_, rect) = ui.allocate_space(size);
    let response = ui.interact(rect, ui.scope_id().with(control), Sense::click());
    AgentControl::button(control.to_owned(), accessible.to_owned()).attach(ui, &response);
    let colour = chrome(ui, theme, &response, rect, copied);
    let icon = Rect::from_center_size(
        pos2(rect.left() + pad + ICON / 2.0, rect.center().y),
        vec2(ICON, ICON),
    );
    if copied {
        paint_check_icon(ui, icon, colour);
    } else {
        paint_copy_icon(ui, icon, colour);
    }
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), font_medium(theme.text.small), colour);
    ui.painter().galley(
        pos2(icon.right() + gap, rect.center().y - galley.size().y / 2.0),
        galley,
        colour,
    );
    finish(ui, control, &response, source)
}

pub fn copy_icon(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    control: &str,
    accessible: &str,
    source: &str,
    block_hovered: bool,
) -> bool {
    let copied = is_copied(ui, control);
    let response = ui.interact(rect, ui.scope_id().with(control), Sense::click());
    AgentControl::button(control.to_owned(), accessible.to_owned()).attach(ui, &response);
    if block_hovered || response.has_focus() || response.hovered() || copied {
        let colour = chrome(ui, theme, &response, rect, copied);
        let icon = Rect::from_center_size(rect.center(), vec2(ICON_ONLY_ICON, ICON_ONLY_ICON));
        if copied {
            paint_check_icon(ui, icon, colour);
        } else {
            paint_copy_icon(ui, icon, colour);
        }
        let tip_text = if copied {
            COPIED_LABEL
        } else {
            COPY_MESSAGE_TIP
        };
        if response.hovered() || copied {
            show_tip(ui, theme, &response, tip_text, copied);
        }
    }
    finish(ui, control, &response, source)
}

fn chrome(ui: &Ui, theme: &Theme, response: &Response, rect: Rect, copied: bool) -> egui::Color32 {
    let c = theme.colors;
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover_strong);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme.radii.r7),
            Stroke::new(1.0, c.border_focus),
            StrokeKind::Inside,
        );
    }
    if copied {
        c.ok
    } else if response.hovered() || response.has_focus() {
        c.text_strong
    } else {
        c.text_muted
    }
}

fn show_tip(ui: &Ui, theme: &Theme, response: &Response, text: &str, copied: bool) {
    let c = theme.colors;
    let rect = response.rect;
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        font_medium(theme.text.meta),
        if copied { c.ok } else { c.text_2 },
    );
    let pad = vec2(theme.space.s8, theme.space.s2);
    let size = galley.size() + 2.0 * pad;
    let tip = Rect::from_min_size(
        pos2(
            rect.right() + theme.space.s4,
            rect.center().y - size.y / 2.0,
        ),
        size,
    );
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        response.id.with("tip"),
    ));
    painter.rect(
        tip,
        CornerRadius::same(theme.radii.r6),
        c.surface_2,
        Stroke::new(1.0, c.border_focus),
        StrokeKind::Inside,
    );
    let text_colour = if copied { c.ok } else { c.text_2 };
    painter.galley(tip.min + pad, galley, text_colour);
}

fn finish(ui: &mut Ui, control: &str, response: &Response, source: &str) -> bool {
    if response.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        ui.ctx().copy_text(source.to_owned());
        mark_copied(ui, control);
        return true;
    }
    false
}
