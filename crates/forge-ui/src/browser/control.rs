use egui::{CornerRadius, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::browser::{BrowserTabView, Control, ControlCmd, TabOwner};

use super::{BrowserAction, BrowserOutput, BrowserPane, current_agent_step};
use crate::drive::AgentControl;
use crate::icons;
use crate::settings::kit::{Push, Tone, face, interaction, paint_face};
use crate::theme::{Theme, font_medium, font_regular, font_semibold, text_width};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlButtons {
    pub pause_resume: Option<(&'static str, ControlCmd)>,
    pub takeover_handback: Option<(&'static str, ControlCmd)>,
    pub stop: bool,
    pub restart: bool,
}

pub fn control_buttons(control: Control) -> ControlButtons {
    match control {
        Control::Agent => ControlButtons {
            pause_resume: Some(("‖ Pause", ControlCmd::Pause)),
            takeover_handback: Some(("Take over", ControlCmd::TakeOver)),
            stop: true,
            restart: false,
        },
        Control::Paused => ControlButtons {
            pause_resume: Some(("▶ Resume", ControlCmd::Resume)),
            takeover_handback: Some(("Take over", ControlCmd::TakeOver)),
            stop: true,
            restart: false,
        },
        Control::User => ControlButtons {
            pause_resume: None,
            takeover_handback: Some(("Hand back", ControlCmd::HandBack)),
            stop: true,
            restart: false,
        },
        Control::Stopped => ControlButtons {
            pause_resume: None,
            takeover_handback: None,
            stop: false,
            restart: true,
        },
    }
}

pub fn control_label(control: Control) -> &'static str {
    match control {
        Control::Agent => "Agent is driving",
        Control::Paused => "Paused",
        Control::User => "You are driving",
        Control::Stopped => "Stopped",
    }
}

pub fn control_detail(control: Control) -> &'static str {
    match control {
        Control::Agent => "",
        Control::Paused => "the agent waits before its next browser step",
        Control::User => "the page is yours; the agent waits",
        Control::Stopped => "browser use is revoked for this session",
    }
}

pub(crate) fn button(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    primary: bool,
    danger: bool,
) -> egui::Response {
    let tone = match (primary, danger) {
        (true, _) => Tone::Primary,
        (false, true) => Tone::Danger,
        (false, false) => Tone::Plain,
    };
    ui.add(Push::new(theme, label, tone))
}

pub fn agent_tab(tab: Option<&BrowserTabView>) -> Option<&BrowserTabView> {
    tab.filter(|tab| matches!(tab.owner, TabOwner::Agent { .. }))
}

pub fn notice_shown(pane: &BrowserPane) -> bool {
    pane.blocked_notice.is_some()
}

fn control_agent_id(cmd: ControlCmd) -> &'static str {
    match cmd {
        ControlCmd::Pause => "browser.control.pause",
        ControlCmd::Resume => "browser.control.resume",
        ControlCmd::TakeOver => "browser.control.take_over",
        ControlCmd::HandBack => "browser.control.hand_back",
        ControlCmd::Stop => "browser.control.stop",
        ControlCmd::Restart => "browser.control.restart",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlStyle {
    Plain,
    Primary,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlItem {
    pub label: &'static str,
    pub cmd: ControlCmd,
    pub style: ControlStyle,
}

fn words(label: &'static str) -> &'static str {
    crate::icons::split_label_glyph(label).1
}

pub fn control_items(control: Control) -> Vec<ControlItem> {
    let buttons = control_buttons(control);
    let mut items = Vec::new();
    if let Some((label, cmd)) = buttons.pause_resume {
        items.push(ControlItem {
            label: words(label),
            cmd,
            style: ControlStyle::Plain,
        });
    }
    if let Some((label, cmd)) = buttons.takeover_handback {
        items.push(ControlItem {
            label: words(label),
            cmd,
            style: ControlStyle::Primary,
        });
    }
    if buttons.restart {
        items.push(ControlItem {
            label: "Resume",
            cmd: ControlCmd::Restart,
            style: ControlStyle::Primary,
        });
    }
    if buttons.stop {
        items.push(ControlItem {
            label: "Stop",
            cmd: ControlCmd::Stop,
            style: ControlStyle::Danger,
        });
    }
    items
}

fn control_button(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    tab: &BrowserTabView,
    item: ControlItem,
    out: &mut BrowserOutput,
) {
    let response = ui.interact(
        rect,
        ui.scope_id()
            .with(("browser_control", tab.id, item.cmd as u8)),
        Sense::click(),
    );
    AgentControl::button(control_agent_id(item.cmd), item.label)
        .protected()
        .attach(ui, &response);
    let tone = match item.style {
        ControlStyle::Plain => Tone::Plain,
        ControlStyle::Primary => Tone::Primary,
        ControlStyle::Danger => Tone::Danger,
    };
    let look = face(theme, tone, Some(interaction(&response)));
    paint_face(ui.painter(), theme, rect, look);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        item.label,
        font_medium(theme.text.dense),
        look.ink,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if response.clicked() {
        out.actions.push(BrowserAction::Control {
            tab: tab.id,
            cmd: item.cmd,
        });
    }
}

fn item_width(ui: &Ui, theme: &Theme, item: ControlItem) -> f32 {
    text_width(ui.painter(), item.label, font_medium(theme.text.dense)) + theme.space.s10 * 2.0
}

pub fn controls_in_header(
    ui: &mut Ui,
    theme: &Theme,
    row: Rect,
    tab: &BrowserTabView,
    out: &mut BrowserOutput,
) {
    let items = control_items(tab.control);
    if items.is_empty() {
        return;
    }
    let gap = theme.space.s6;
    let last_is_stop = items
        .last()
        .is_some_and(|item| item.cmd == ControlCmd::Stop);
    let fixed: f32 = items
        .iter()
        .filter(|item| item.cmd == ControlCmd::Stop)
        .map(|item| item_width(ui, theme, *item))
        .sum();
    let flex = items.len() - usize::from(last_is_stop);
    let share = if flex == 0 {
        0.0
    } else {
        ((row.width() - fixed - gap * (items.len() as f32 - 1.0)) / flex as f32).max(0.0)
    };
    let mut x = row.left();
    for item in items {
        let width = if item.cmd == ControlCmd::Stop {
            item_width(ui, theme, item)
        } else {
            share
        };
        let rect = Rect::from_min_size(pos2(x, row.top()), vec2(width, row.height()));
        control_button(ui, theme, rect, tab, item, out);
        x += width + gap;
    }
}

pub fn live_badge(ui: &Ui, theme: &Theme, origin: egui::Pos2, label: &str, live: bool) -> Rect {
    let c = theme.colors;
    let (fill, ink) = if live {
        (c.live_bg, c.live_text)
    } else {
        (c.surface, c.text_muted)
    };
    let font = font_semibold(theme.text.micro);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, ink);
    let dot = theme.sizes.chip_dot_small;
    let pad = theme.space.s8;
    let width = galley.size().x + pad * 2.0 + dot + theme.space.s4 + theme.space.s2;
    let rect = Rect::from_min_size(
        pos2(origin.x, origin.y - theme.sizes.browser_badge / 2.0),
        vec2(width, theme.sizes.browser_badge),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius::same((theme.sizes.browser_badge / 2.0) as u8),
        fill,
    );
    ui.painter().circle_filled(
        pos2(rect.left() + pad + dot / 2.0, rect.center().y),
        dot / 2.0,
        ink,
    );
    ui.painter().galley(
        pos2(
            rect.left() + pad + dot + theme.space.s4 + theme.space.s2,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        ink,
    );
    rect
}

pub fn badge_label(control: Control) -> &'static str {
    match control {
        Control::Agent => "LIVE",
        Control::Paused => "Paused",
        Control::User => "You are driving",
        Control::Stopped => "Stopped",
    }
}

pub fn pill_text(pane: &BrowserPane, tab: &BrowserTabView) -> String {
    match tab.control {
        Control::Agent => current_agent_step(&pane.view.steps, tab.id)
            .map(|step| format!("{} {}", step.tool, step.what))
            .unwrap_or_else(|| control_label(Control::Agent).to_owned()),
        control => control_detail(control).to_owned(),
    }
}

pub fn show_pill(
    ui: &mut Ui,
    theme: &Theme,
    strip: Rect,
    pane: &BrowserPane,
    tab: &BrowserTabView,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let items = control_items(tab.control);
    let height = theme.sizes.browser_pill;
    let gap = theme.space.s8;
    let live = tab.control == Control::Agent;
    let badge_font = font_semibold(theme.text.micro);
    let badge_w = text_width(ui.painter(), badge_label(tab.control), badge_font)
        + theme.space.s8 * 2.0
        + theme.sizes.chip_dot_small
        + theme.space.s6;
    let buttons_w: f32 = items
        .iter()
        .map(|item| item_width(ui, theme, *item))
        .sum::<f32>()
        + gap * items.len() as f32;
    let text = pill_text(pane, tab);
    let font = font_regular(theme.text.dense);
    let natural = text_width(ui.painter(), &text, font.clone());
    let chrome = theme.space.s8 + badge_w + gap + buttons_w + theme.space.s6;
    let room = (strip.width() - theme.space.s12 * 2.0 - chrome).max(0.0);
    let text_w = if text.is_empty() {
        0.0
    } else {
        natural.min(room)
    };
    let width = chrome + text_w + if text_w > 0.0 { gap } else { 0.0 };
    let pill = Rect::from_center_size(strip.center(), vec2(width.min(strip.width()), height));
    ui.painter().rect(
        pill,
        CornerRadius::same((height / 2.0) as u8),
        c.surface_2,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let mut x = pill.left() + theme.space.s8;
    let badge = live_badge(
        ui,
        theme,
        pos2(x, pill.center().y),
        badge_label(tab.control),
        live,
    );
    x = badge.right() + gap;
    if text_w > 0.0 {
        let galley = crate::elide::one_line(ui.painter(), &text, font, c.text, text_w);
        ui.painter().galley(
            pos2(x, pill.center().y - galley.size().y / 2.0),
            galley,
            c.text,
        );
        x += text_w + gap;
    }
    let button_h = height - theme.space.s12;
    for item in items {
        let width = item_width(ui, theme, item);
        let rect = Rect::from_min_size(
            pos2(x, pill.center().y - button_h / 2.0),
            vec2(width, button_h),
        );
        control_button(ui, theme, rect, tab, item, out);
        x += width + gap;
    }
}

pub fn show_notice(ui: &mut Ui, theme: &Theme, rect: Rect, pane: &mut BrowserPane) {
    let c = theme.colors;
    let Some(notice) = pane.blocked_notice.clone() else {
        return;
    };
    let close = theme.sizes.browser_control - theme.space.s4;
    let close_rect = Rect::from_center_size(
        pos2(rect.right() - theme.space.s8 - close / 2.0, rect.center().y),
        vec2(close, close),
    );
    let text_room = rect.width() - theme.space.s12 - close - theme.space.s8 * 2.0;
    let galley = crate::elide::one_line(
        ui.painter(),
        &notice,
        font_regular(theme.text.dense),
        c.error,
        text_room.max(0.0),
    );
    ui.painter().galley(
        pos2(
            rect.left() + theme.space.s12,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        c.error,
    );
    let response = ui.interact(
        close_rect,
        ui.scope_id().with("browser_notice_close"),
        Sense::click(),
    );
    AgentControl::button("browser.notice.close", "Dismiss message").attach(ui, &response);
    let tint = if response.hovered() {
        c.text
    } else {
        c.text_muted
    };
    icons::CLOSE.paint(
        ui,
        Rect::from_center_size(close_rect.center(), vec2(theme.space.s12, theme.space.s12)),
        tint,
    );
    if response.clicked() {
        pane.blocked_notice = None;
    }
}
