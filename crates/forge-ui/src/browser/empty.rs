use egui::{Align2, CornerRadius, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::browser::HttpUrl;

use super::{BrowserAction, BrowserOutput, BrowserPane};
use crate::drive::AgentControl;
use crate::icons;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const HELP: &str = "Type an address above, pick one below, or ask the agent. Pages an agent opens show up here on their own.";
pub const ASK_AGENT: &str = "Ask the agent to open a page";
pub const ASK_AGENT_STARTER: &str = "Open a page in the browser: ";

pub fn shown_address(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}

/// Linux names the packages a person has to install, which the one-line strip above cuts off, so
/// the empty pane repeats the whole message.
fn help_text(notice: Option<&str>, whole_notice: bool) -> &str {
    notice.filter(|_| whole_notice).unwrap_or(HELP)
}

pub fn show_empty(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    pane: &mut BrowserPane,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let list_w =
        (theme.sizes.sidebar + theme.sizes.browser_panel - theme.space.s22 - theme.space.s2)
            .min(rect.width() - theme.space.s22 * 2.0)
            .max(0.0);
    let row_h = theme.sizes.input + theme.space.s4;
    let rows = pane.recent.len();
    let help_font = font_regular(theme.text.dense);
    let mut help = egui::text::LayoutJob::simple(
        help_text(pane.blocked_notice.as_deref(), cfg!(target_os = "linux")).to_owned(),
        help_font,
        c.text_muted,
        list_w.max(theme.sizes.sidebar),
    );
    help.halign = egui::Align::Center;
    let help = ui.painter().layout_job(help);
    let button_h = theme.sizes.button;
    let gap = theme.space.s10;
    let list_h = row_h * rows as f32;
    let ask = pane.ask_agent;
    let total = theme.sizes.rail_icon * 1.5
        + gap
        + theme.text.session_title * theme.text.line
        + gap
        + help.size().y
        + if rows > 0 {
            theme.space.s6 + gap + list_h
        } else {
            0.0
        }
        + if ask { gap + button_h } else { 0.0 };
    let mut y = rect.center().y - total / 2.0;
    let cx = rect.center().x;

    let icon = theme.sizes.rail_icon * 1.5;
    icons::BROWSER.paint(
        ui,
        Rect::from_center_size(pos2(cx, y + icon / 2.0), vec2(icon, icon)),
        c.text_disabled,
    );
    y += icon + gap;
    let title = ui.painter().layout_no_wrap(
        "No page open".to_owned(),
        font_semibold(theme.text.session_title),
        c.text,
    );
    ui.painter()
        .galley(pos2(cx - title.size().x / 2.0, y), title.clone(), c.text);
    y += title.size().y + gap;
    ui.painter().galley(pos2(cx, y), help.clone(), c.text_muted);
    y += help.size().y;

    if rows > 0 {
        y += theme.space.s6 + gap;
        let list = Rect::from_min_size(pos2(cx - list_w / 2.0, y), vec2(list_w, list_h));
        ui.painter().rect(
            list,
            CornerRadius::same(theme.radii.r10),
            c.surface,
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        for (index, url) in pane.recent.clone().iter().enumerate() {
            let row = Rect::from_min_size(
                pos2(list.left(), list.top() + row_h * index as f32),
                vec2(list_w, row_h),
            );
            let response = ui.interact(
                row,
                ui.scope_id().with(("browser_recent", index)),
                Sense::click(),
            );
            AgentControl::button(format!("browser.recent:{index}"), shown_address(url))
                .attach(ui, &response);
            if index > 0 {
                ui.painter()
                    .hline(row.x_range(), row.top(), Stroke::new(1.0, c.border));
            }
            if response.hovered() {
                ui.painter().rect_filled(
                    row.shrink(1.0),
                    CornerRadius::same(theme.radii.r8),
                    c.hover,
                );
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let dot = theme.sizes.chip_dot;
            let mut x = row.left() + theme.space.s12;
            ui.painter().circle_stroke(
                pos2(x + dot / 2.0, row.center().y),
                dot / 2.0 - 0.75,
                Stroke::new(1.5, c.text_disabled),
            );
            x += dot + theme.space.s10;
            let open = ui.painter().layout_no_wrap(
                "Open".to_owned(),
                font_medium(theme.text.dense),
                c.accent_ink,
            );
            let open_x = row.right() - theme.space.s12 - open.size().x;
            let address = crate::elide::one_line(
                ui.painter(),
                shown_address(url),
                egui::FontId::monospace(theme.text.dense),
                c.text,
                (open_x - theme.space.s10 - x).max(0.0),
            );
            ui.painter().galley(
                pos2(x, row.center().y - address.size().y / 2.0),
                address,
                c.text,
            );
            ui.painter().galley(
                pos2(open_x, row.center().y - open.size().y / 2.0),
                open,
                c.accent_ink,
            );
            if response.clicked()
                && let Ok(url) = HttpUrl::new(url.clone())
            {
                pane.opening_tab = true;
                out.actions
                    .push(BrowserAction::OpenUserTab { url: Some(url) });
            }
        }
        y = list.bottom();
    }

    if ask {
        y += gap;
        let width =
            crate::theme::text_width(ui.painter(), ASK_AGENT, font_regular(theme.text.small))
                + theme.space.s14 * 2.0;
        let button = Rect::from_min_size(pos2(cx - width / 2.0, y), vec2(width, button_h));
        let response = ui.interact(
            button,
            ui.scope_id().with("browser_ask_agent"),
            Sense::click(),
        );
        AgentControl::button("browser.ask_agent", ASK_AGENT).attach(ui, &response);
        ui.painter().rect(
            button,
            CornerRadius::same(theme.radii.r8),
            if response.hovered() {
                c.hover
            } else {
                egui::Color32::TRANSPARENT
            },
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        ui.painter().text(
            button.center(),
            Align2::CENTER_CENTER,
            ASK_AGENT,
            font_regular(theme.text.small),
            c.text_2,
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.clicked() {
            out.actions.push(BrowserAction::AskAgent);
        }
    }
}
