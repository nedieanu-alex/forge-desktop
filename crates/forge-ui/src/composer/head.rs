use crate::kit::PopupSolid;
use egui::{
    Color32, CornerRadius, CursorIcon, Frame, Key, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2,
};

use forge_core::SessionId;
use forge_core::hydra::HeadId;

use crate::agent::state::SessionUi;
use crate::drive::AgentControl;
use crate::elide::one_line;
use crate::icons::{ARROW_UP, CHEVRON_DOWN};
use crate::theme::{Theme, font_regular};

pub const HELPER: &str = "The lead still decides what is merged.";
pub const SIDE_MARGIN: f32 = 12.0;
pub const TOP_MARGIN: f32 = 10.0;
pub const BOTTOM_MARGIN: f32 = 12.0;
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 10.0;
const GAP: f32 = 10.0;
const TARGET_HEIGHT: f32 = 28.0;
const MAX_ROWS: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerTarget {
    Lead,
    Head(HeadId),
}

#[derive(Clone, Debug)]
pub struct TargetChoice {
    pub target: ComposerTarget,
    pub label: String,
}

pub struct HeadComposer<'a> {
    pub lead: SessionId,
    pub head: HeadId,
    pub name: &'a str,
    pub choices: &'a [TargetChoice],
    pub off: Option<&'a str>,
    pub error: Option<&'a str>,
    pub engine: Option<&'a str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeadComposerOutput {
    pub send: Option<String>,
    pub retarget: Option<ComposerTarget>,
}

pub fn hint_for(name: &str) -> String {
    format!("Message {name}…")
}

pub fn composer_height(theme: &Theme, session_ui: &SessionUi) -> f32 {
    TOP_MARGIN
        + PAD_Y * 2.0
        + 2.0
        + row_height(theme)
        + session_ui.input_extra
        + GAP
        + theme.sizes.send_btn.max(32.0)
        + BOTTOM_MARGIN
}

fn row_height(theme: &Theme) -> f32 {
    (theme.text.base * theme.text.line).ceil()
}

fn target_menu(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    current: &str,
    choices: &[TargetChoice],
    off: Option<&str>,
) -> (f32, Option<ComposerTarget>) {
    let c = theme.colors;
    let font = font_regular(theme.text.dense);
    let label = format!("To: {current}");
    let galley = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), c.text);
    let chevron = theme.sizes.icon_small + 1.0;
    let width = galley.size().x + theme.space.s10 * 2.0 + chevron + theme.space.s4;
    let sense = if off.is_some() {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, TARGET_HEIGHT), sense);
    let hot = off.is_none() && response.hovered();
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        if hot { c.hover } else { c.panel },
        Stroke::NONE,
        StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(
            rect.left() + theme.space.s10,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        c.text,
    );
    CHEVRON_DOWN.paint(
        ui,
        Rect::from_center_size(
            pos2(
                rect.right() - theme.space.s10 - chevron / 2.0,
                rect.center().y,
            ),
            vec2(chevron, chevron),
        ),
        c.text_muted,
    );
    let mut control = AgentControl::button(id, label);
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    let mut picked = None;
    if off.is_none() {
        let frame = Frame::new()
            .fill(c.surface_2)
            .stroke(Stroke::new(1.0, c.border_strong))
            .corner_radius(CornerRadius::same(theme.radii.r8))
            .inner_margin(Margin::same(6));
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .gap(theme.space.s4)
            .frame(frame)
            .show_solid(&response.ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                for choice in choices {
                    let item = ui.add(
                        egui::Button::new(
                            RichText::new(&choice.label)
                                .font(font_regular(theme.text.dense))
                                .color(c.text_2),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .min_size(vec2(120.0, 26.0)),
                    );
                    let key = match choice.target {
                        ComposerTarget::Lead => "lead".to_owned(),
                        ComposerTarget::Head(head) => head.0.to_string(),
                    };
                    AgentControl::menu_item(format!("head.to:{key}"), choice.label.as_str())
                        .attach(ui, &item);
                    if item.clicked() {
                        picked = Some(choice.target);
                    }
                }
            });
    }
    (width, picked)
}

fn engine_line(ui: &mut Ui, theme: &Theme, engine: &str, problem: Option<&str>) {
    let c = theme.colors;
    let area = ui.available_rect_before_wrap();
    let engine = one_line(
        ui.painter(),
        engine,
        font_regular(theme.text.dense),
        c.text_2,
        area.width(),
    );
    let width = engine.size().x;
    ui.painter().galley(
        pos2(area.left(), area.center().y - engine.size().y / 2.0),
        engine,
        c.text_2,
    );
    let Some(problem) = problem else {
        return;
    };
    let left = area.left() + width + theme.space.s10;
    let galley = one_line(
        ui.painter(),
        problem,
        font_regular(theme.text.small),
        c.warn,
        (area.right() - left).max(0.0),
    );
    let at = Rect::from_min_size(
        pos2(left, area.center().y - galley.size().y / 2.0),
        galley.size(),
    );
    ui.painter().galley(at.min, galley, c.warn);
    let response = ui.interact(at, ui.scope_id().with("head-problem"), Sense::hover());
    AgentControl::info("head.message.problem", problem).attach(ui, &response);
    response.on_hover_text(problem);
}

pub fn show_head_composer(
    ui: &mut Ui,
    theme: &Theme,
    session_ui: &mut SessionUi,
    input: &HeadComposer<'_>,
) -> HeadComposerOutput {
    let c = theme.colors;
    let mut output = HeadComposerOutput::default();
    let hid = input.head.0;
    let area = ui.max_rect();
    let spare = (area.width() - 2.0 * SIDE_MARGIN - theme.sizes.composer_max_width).max(0.0);
    let side = SIDE_MARGIN + spare / 2.0;
    let frame_rect = Rect::from_min_max(
        pos2(area.left() + side, area.top() + TOP_MARGIN),
        pos2(area.right() - side, area.bottom() - BOTTOM_MARGIN),
    );
    ui.painter().rect(
        frame_rect,
        CornerRadius::same(theme.radii.r12),
        c.surface,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let inner = frame_rect.shrink2(vec2(PAD_X, PAD_Y));
    let base = row_height(theme);
    let input_room = base + session_ui.input_extra;
    let text_rect = Rect::from_min_size(inner.min, vec2(inner.width(), input_room));
    let hint = hint_for(input.name);
    let font = font_regular(theme.text.base);
    let mut text_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .id_salt(("head-msg", hid)),
    );
    text_ui.set_clip_rect(text_rect.intersect(ui.clip_rect()));
    let edit = TextEdit::multiline(&mut session_ui.draft)
        .desired_rows(1)
        .hint_text(RichText::new(&hint).color(c.text_muted))
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .return_key(egui::KeyboardShortcut::new(
            egui::Modifiers::SHIFT,
            Key::Enter,
        ))
        .font(font)
        .desired_width(f32::INFINITY);
    let enabled = input.off.is_none();
    let scrolled = ScrollArea::vertical()
        .id_salt(("head-msg-scroll", hid))
        .max_height(input_room)
        .auto_shrink([false, true])
        .show(&mut text_ui, |ui| ui.add_enabled(enabled, edit));
    let content = scrolled.content_size.y;
    let wanted = (content.min(MAX_ROWS * base) - base).max(0.0);
    if (wanted - session_ui.input_extra).abs() > 0.5 {
        session_ui.input_extra = wanted;
        ui.ctx().request_repaint();
    }
    let response = scrolled.inner;
    AgentControl::text_input(format!("head.message.text:{hid}"), hint.as_str())
        .enabled(enabled, input.off.unwrap_or_default())
        .attach(ui, &response);
    let has_text = !session_ui.draft.trim().is_empty();
    let enter =
        response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
    let row_top = text_rect.bottom() + GAP;
    let row_centre_y = row_top + theme.sizes.send_btn.max(32.0) / 2.0;
    let send_side = 32.0;
    let send_rect = Rect::from_center_size(
        pos2(inner.right() - send_side / 2.0, row_centre_y),
        vec2(send_side, send_side),
    );
    let can_send = enabled && has_text;
    let reason = input.off.unwrap_or("type a message first");
    let send = ui.interact(
        send_rect,
        ui.scope_id().with(("head-send", hid)),
        if can_send {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    ui.painter().circle_filled(
        send_rect.center(),
        send_side / 2.0,
        if can_send { c.primary_bg } else { c.border },
    );
    let glyph = theme.sizes.icon_button_glyph + 1.0;
    ARROW_UP.paint(
        ui,
        Rect::from_center_size(send_rect.center(), vec2(glyph, glyph)),
        theme.send_ink(can_send),
    );
    AgentControl::button(format!("head.send:{hid}"), "Send")
        .enabled(can_send, reason)
        .attach(ui, &send);
    if can_send {
        let _ = send.clone().on_hover_cursor(CursorIcon::PointingHand);
    }
    if (send.clicked() || enter) && can_send {
        output.send = Some(session_ui.draft.trim().to_owned());
        session_ui.draft.clear();
        session_ui.input_extra = 0.0;
        if enter {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        }
    }

    let mut row_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(inner.left(), row_top),
                pos2(send_rect.left() - theme.space.s8, row_top + send_side),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row_ui.spacing_mut().item_spacing.x = theme.space.s8;
    if let Some(engine) = input.engine {
        engine_line(&mut row_ui, theme, engine, input.off.or(input.error));
        return output;
    }
    let current = input
        .choices
        .iter()
        .find(|choice| choice.target == ComposerTarget::Head(input.head))
        .map_or(input.name, |choice| choice.label.as_str());
    let (width, picked) = target_menu(
        &mut row_ui,
        theme,
        &format!("head.to:{hid}"),
        current,
        input.choices,
        input.off.map(|_| "the head is closed"),
    );
    output.retarget = picked.filter(|target| *target != ComposerTarget::Head(input.head));
    let room = row_ui.available_width() - theme.space.s8;
    let (helper, ink) = match input.error {
        Some(error) => (error, c.error),
        None => (HELPER, c.text_muted),
    };
    if room > 48.0 {
        let galley = one_line(
            row_ui.painter(),
            helper,
            font_regular(theme.text.small),
            ink,
            room,
        );
        let at = pos2(
            inner.left() + width + theme.space.s8,
            row_centre_y - galley.size().y / 2.0,
        );
        row_ui.painter().galley(at, galley, ink);
    }
    output
}
