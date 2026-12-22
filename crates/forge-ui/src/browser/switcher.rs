use egui::{
    Align2, CornerRadius, CursorIcon, Frame, Margin, Rect, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use forge_core::browser::{BrowserTabView, Control, TabOwner};

use super::toolbar::display_url;
use super::{BrowserAction, BrowserOutput, BrowserPane};
use crate::drive::AgentControl;
use crate::icons;
use crate::kit::surface::PopupSolid;
use crate::theme::{Theme, font_medium, font_regular, text_width};

pub fn tab_label<'a>(title: &'a str, url: &'a str) -> &'a str {
    if !title.is_empty() && !title.starts_with("about:blank") {
        return title;
    }
    match display_url(url) {
        "" => "New tab",
        shown => shown,
    }
}

pub fn chip_name(tab: &BrowserTabView) -> &str {
    let label = tab_label(&tab.title, &tab.url);
    label.split(" · ").next().unwrap_or(label)
}

pub fn tabs_detail(count: usize) -> String {
    match count {
        1 => "· 1 tab".to_owned(),
        n => format!("· {n} tabs"),
    }
}

pub fn dot_color(theme: &Theme, control: Control) -> egui::Color32 {
    let c = theme.colors;
    match control {
        Control::Agent => c.error,
        Control::Paused => c.warn,
        Control::User => c.text_muted,
        Control::Stopped => c.dot_idle,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipFit {
    Full,
    Short,
    Tiny,
    Dot,
}

pub fn chip_label(pane: &mut BrowserPane) -> (String, String) {
    let count = pane.view.tabs.len();
    match pane.selected_tab() {
        Some(tab) => (chip_name(&tab).to_owned(), tabs_detail(count)),
        None if pane.new_tab_pending() => ("New tab".to_owned(), tabs_detail(count + 1)),
        None => ("No tabs".to_owned(), String::new()),
    }
}

pub fn chip_width(
    painter: &egui::Painter,
    theme: &Theme,
    name: &str,
    detail: &str,
    fit: ChipFit,
) -> f32 {
    if fit == ChipFit::Tiny {
        return theme.space.s22 * 3.0;
    }
    if fit == ChipFit::Dot {
        return theme.space.s8 * 2.0
            + theme.sizes.chip_dot
            + theme.space.s6
            + theme.sizes.icon_small;
    }
    let font = font_medium(theme.text.dense);
    let name_w = text_width(painter, name, font.clone()).min(theme.sizes.sidebar * 0.7);
    let detail_w = match fit {
        ChipFit::Full if !detail.is_empty() => {
            theme.space.s6 + text_width(painter, detail, font_regular(theme.text.dense))
        }
        _ => 0.0,
    };
    theme.space.s8 * 2.0
        + theme.sizes.chip_dot
        + theme.space.s6
        + name_w
        + detail_w
        + theme.space.s6
        + theme.sizes.icon_small
}

#[allow(clippy::too_many_arguments)]
pub fn show_chip(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    pane: &mut BrowserPane,
    name: &str,
    detail: &str,
    fit: ChipFit,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let selected = pane.selected_tab();
    let response = ui.interact(
        rect,
        ui.make_persistent_id("browser_tab_switcher"),
        Sense::click(),
    );
    AgentControl::button("browser.tabs", format!("{name} {detail}").trim()).attach(ui, &response);
    let fill = if response.hovered() {
        c.hover
    } else {
        c.surface
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let dot = selected
        .as_ref()
        .map_or(c.dot_idle, |tab| dot_color(theme, tab.control));
    let mut x = rect.left() + theme.space.s8;
    ui.painter().circle_filled(
        pos2(x + theme.sizes.chip_dot / 2.0, rect.center().y),
        theme.sizes.chip_dot / 2.0,
        dot,
    );
    x += theme.sizes.chip_dot + theme.space.s6;
    let tail = theme.space.s6 + theme.sizes.icon_small + theme.space.s8;
    let detail_w = match fit {
        ChipFit::Full if !detail.is_empty() => {
            theme.space.s6 + text_width(ui.painter(), detail, font_regular(theme.text.dense))
        }
        _ => 0.0,
    };
    let name_room = (rect.right() - tail - detail_w - x).max(0.0);
    let ink = if selected.is_some() {
        c.text
    } else {
        c.text_muted
    };
    let mut name_w = 0.0;
    if fit == ChipFit::Dot {
        response.clone().on_hover_text(name);
    } else {
        let galley = crate::elide::one_line(
            ui.painter(),
            name,
            font_medium(theme.text.dense),
            ink,
            name_room,
        );
        name_w = galley.size().x;
        ui.painter().galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
    }
    if detail_w > 0.0 {
        ui.painter().text(
            pos2(x + name_w + theme.space.s6, rect.center().y),
            Align2::LEFT_CENTER,
            detail,
            font_regular(theme.text.dense),
            c.text_muted,
        );
    }
    icons::CHEVRON_DOWN.paint(
        ui,
        Rect::from_center_size(
            pos2(
                rect.right() - theme.space.s8 - theme.sizes.icon_small / 2.0,
                rect.center().y,
            ),
            vec2(theme.sizes.icon_small, theme.sizes.icon_small),
        ),
        c.text_muted,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let tabs = pane.view.tabs.clone();
    let selected_id = selected.map(|tab| tab.id);
    let frame = Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .shadow(ui.visuals().popup_shadow)
        .inner_margin(Margin::same(theme.space.s4 as i8));
    let menu_w = theme.sizes.sidebar + theme.space.s22 * 2.0;
    egui::Popup::menu(&response)
        .gap(theme.space.s4)
        .frame(frame)
        .width(menu_w)
        .show_solid(ui.ctx(), |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(menu_w - 2.0 * (theme.space.s4 + 1.0));
            for (section, label) in [(true, "Agent tabs"), (false, "My tabs")] {
                let rows: Vec<&BrowserTabView> = tabs
                    .iter()
                    .filter(|tab| matches!(tab.owner, TabOwner::Agent { .. }) == section)
                    .collect();
                if rows.is_empty() {
                    continue;
                }
                section_label(ui, theme, label);
                for tab in rows {
                    tab_row(ui, theme, pane, tab, selected_id == Some(tab.id), out);
                }
            }
            new_row(ui, theme, pane, out);
        });
}

fn section_label(ui: &mut Ui, theme: &Theme, label: &str) {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            theme.sizes.sidebar_action + theme.space.s6,
        ),
        Sense::hover(),
    );
    ui.painter().text(
        pos2(rect.left() + theme.space.s8, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        crate::theme::font_semibold(theme.text.micro),
        c.text_muted,
    );
}

fn tab_row(
    ui: &mut Ui,
    theme: &Theme,
    pane: &mut BrowserPane,
    tab: &BrowserTabView,
    active: bool,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let row_h = theme.text.dense * theme.text.line + theme.space.s8;
    let (cell, item) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
    let round = CornerRadius::same(theme.radii.r7);
    if active {
        ui.painter().rect_filled(cell, round, c.selected);
    } else if item.hovered() {
        ui.painter().rect_filled(cell, round, c.hover);
    }
    let label = tab_label(&tab.title, &tab.url);
    AgentControl::menu_item(format!("browser.tab:{}", tab.id.0), label)
        .selected(active)
        .attach(ui, &item);
    ui.painter().circle_filled(
        pos2(
            cell.left() + theme.space.s8 + theme.sizes.chip_dot / 2.0,
            cell.center().y,
        ),
        theme.sizes.chip_dot / 2.0,
        dot_color(theme, tab.control),
    );
    let close_size = theme.sizes.sidebar_action;
    let close_rect = Rect::from_center_size(
        pos2(
            cell.right() - theme.space.s8 - close_size / 2.0,
            cell.center().y,
        ),
        vec2(close_size, close_size),
    );
    let text_x = cell.left() + theme.space.s8 + theme.sizes.chip_dot + theme.space.s8;
    let ink = if active || item.hovered() {
        c.text_strong
    } else {
        c.text_2
    };
    let galley = crate::elide::one_line(
        ui.painter(),
        label,
        font_regular(theme.text.dense),
        ink,
        (close_rect.left() - theme.space.s6 - text_x).max(0.0),
    );
    ui.painter().galley(
        pos2(text_x, cell.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    let close = ui.interact(
        close_rect,
        ui.scope_id().with(("browser_close_tab", tab.id)),
        Sense::click(),
    );
    AgentControl::button(format!("browser.tab.close:{}", tab.id.0), "Close tab")
        .protected()
        .attach(ui, &close);
    if close.hovered() {
        ui.painter().rect_filled(
            close_rect,
            CornerRadius::same(theme.radii.r7),
            c.hover_strong,
        );
    }
    icons::CLOSE.paint(
        ui,
        Rect::from_center_size(close_rect.center(), vec2(theme.space.s10, theme.space.s10)),
        if close.hovered() {
            c.text
        } else {
            c.text_muted
        },
    );
    if close.clicked() {
        out.actions.push(BrowserAction::CloseTab { tab: tab.id });
    } else if item.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        pane.selected = Some(tab.id);
    }
}

fn new_row(ui: &mut Ui, theme: &Theme, pane: &mut BrowserPane, out: &mut BrowserOutput) {
    let c = theme.colors;
    let row_h = theme.text.dense * theme.text.line + theme.space.s8;
    let (cell, item) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
    if item.hovered() {
        ui.painter()
            .rect_filled(cell, CornerRadius::same(theme.radii.r7), c.hover);
    }
    AgentControl::menu_item("browser.tab.new", "New tab").attach(ui, &item);
    let ink = if item.hovered() {
        c.text_strong
    } else {
        c.text_2
    };
    icons::PLUS.paint(
        ui,
        Rect::from_center_size(
            pos2(
                cell.left() + theme.space.s8 + theme.sizes.chip_dot / 2.0,
                cell.center().y,
            ),
            vec2(theme.space.s12, theme.space.s12),
        ),
        ink,
    );
    ui.painter().text(
        pos2(
            cell.left() + theme.space.s8 + theme.sizes.chip_dot + theme.space.s8,
            cell.center().y,
        ),
        Align2::LEFT_CENTER,
        "New tab",
        font_regular(theme.text.dense),
        ink,
    );
    if item.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        pane.selected = None;
        pane.opening_tab = true;
        out.actions.push(BrowserAction::OpenUserTab { url: None });
    }
}
