use crate::kit::PopupSolid;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Popup, PopupCloseBehavior, Rect, Response, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use forge_core::ipc_seo::{AuditState, ConnState, SiteId, SiteRow};
use forge_core::surface::seo::{SEO_SITE_ADD, SEO_SITE_LINK, SEO_SITE_REMOVE};

use super::{
    ADD_WEBSITE, CONNECTIONS, Do, FOOTER, LINK_PROJECT, LINKED_GROUP, MONITOR_GROUP, NAME_CAP,
    NO_SITES, NO_SITES_BODY, SeoState, View, WEBSITES, clean, host_of,
};
use crate::artifacts::left::ellipsis;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::icons;
use crate::settings::kit::{Btn, Interaction, group_font, interaction, section_font, state_fill};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const ROW_HEIGHT: f32 = 46.0;
pub const GROUP_HEIGHT: f32 = 24.0;
const CONN_ROW: f32 = 28.0;
const MENU_WIDTH: f32 = 240.0;

#[derive(Clone, Copy)]
enum Entry<'a> {
    Group(&'static str, bool),
    Site(&'a SiteRow),
}

impl Entry<'_> {
    fn height(&self) -> f32 {
        match self {
            Entry::Group(..) => GROUP_HEIGHT,
            Entry::Site(_) => ROW_HEIGHT,
        }
    }
}

fn entries(sites: &[SiteRow]) -> Vec<Entry<'_>> {
    let mut out = Vec::with_capacity(sites.len() + 2);
    let linked: Vec<&SiteRow> = sites.iter().filter(|row| row.project.is_some()).collect();
    let monitor: Vec<&SiteRow> = sites.iter().filter(|row| row.project.is_none()).collect();
    if !linked.is_empty() {
        out.push(Entry::Group(LINKED_GROUP, true));
        out.extend(linked.into_iter().map(Entry::Site));
    }
    if !monitor.is_empty() {
        out.push(Entry::Group(MONITOR_GROUP, false));
        out.extend(monitor.into_iter().map(Entry::Site));
    }
    out
}

pub fn summary_line(row: &SiteRow) -> String {
    match &row.last_audit {
        None => "not audited yet".to_owned(),
        Some(audit) if audit.state == AuditState::Running => "audit running".to_owned(),
        Some(audit) => format!("{} pages \u{b7} {} errors", audit.pages, audit.errors),
    }
}

pub fn meta_line(row: &SiteRow) -> String {
    let place = match &row.project_name {
        Some(name) => format!("project: {}", clean(name, NAME_CAP)),
        None if row.project.is_some() => "project".to_owned(),
        None => "monitor only".to_owned(),
    };
    format!("{place} \u{b7} {}", summary_line(row))
}

fn paint_glyph(ui: &Ui, view: View, rect: Rect, color: Color32) {
    let p = ui.painter();
    let stroke = Stroke::new(1.4, color);
    let r = rect.shrink(rect.width() * 0.08);
    let at = |x: f32, y: f32| pos2(r.left() + r.width() * x, r.top() + r.height() * y);
    match view {
        View::Overview => {
            for (x, y) in [(0.0, 0.0), (0.55, 0.0), (0.0, 0.55), (0.55, 0.55)] {
                p.rect_stroke(
                    Rect::from_min_max(at(x, y), at(x + 0.45, y + 0.45)),
                    CornerRadius::same(1),
                    stroke,
                    StrokeKind::Inside,
                );
            }
        }
        View::Deep => {
            p.circle_stroke(at(0.45, 0.45), r.width() * 0.34, stroke);
            p.line_segment([at(0.7, 0.7), at(1.0, 1.0)], stroke);
        }
        View::Keywords => {
            p.circle_stroke(at(0.3, 0.5), r.width() * 0.22, stroke);
            p.line_segment([at(0.52, 0.5), at(1.0, 0.5)], stroke);
            p.line_segment([at(0.82, 0.5), at(0.82, 0.78)], stroke);
        }
        View::Pages => {
            p.rect_stroke(
                Rect::from_min_max(at(0.2, 0.0), at(0.8, 1.0)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
            p.line_segment([at(0.55, 0.0), at(0.55, 0.3)], stroke);
            p.line_segment([at(0.55, 0.3), at(0.8, 0.3)], stroke);
        }
        View::Audit => {
            for y in [0.15, 0.5, 0.85] {
                p.line_segment([at(0.4, y), at(1.0, y)], stroke);
                p.line_segment([at(0.0, y), at(0.2, y + 0.08)], stroke);
            }
        }
        View::Reports => {
            for (x, top) in [(0.1, 0.5), (0.45, 0.0), (0.8, 0.35)] {
                p.line_segment([at(x, top), at(x, 1.0)], stroke);
            }
            p.line_segment([at(0.0, 1.0), at(1.0, 1.0)], stroke);
        }
    }
}

enum Glyph {
    View(View),
    Automations,
    Settings,
}

fn activity_item(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    label: &str,
    glyph: Glyph,
    on: bool,
    off: Option<&str>,
) -> bool {
    let c = theme.colors;
    let side = theme.sizes.icon_button;
    let (rect, response) = ui.allocate_exact_size(
        vec2(side, side),
        if off.is_none() {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let state = off.is_none().then(|| interaction(&response));
    let round = CornerRadius::same(theme.radii.r8);
    if on {
        ui.painter()
            .rect_filled(rect, round, theme.accent_tint(c.panel));
    } else {
        ui.painter()
            .rect_filled(rect, round, state_fill(theme, state, Color32::TRANSPARENT));
    }
    let ink = if off.is_some() {
        c.text_disabled
    } else if on {
        c.accent_ink
    } else if state == Some(Interaction::Hovered) {
        c.text
    } else {
        c.text_muted
    };
    let side = theme.sizes.rail_icon;
    let icon = Rect::from_center_size(rect.center(), vec2(side, side));
    match glyph {
        Glyph::View(view) => paint_glyph(ui, view, icon, ink),
        Glyph::Automations => icons::AUTOMATIONS.paint(ui, icon, ink),
        Glyph::Settings => icons::SETTINGS.paint(ui, icon, ink),
    }
    let mut control = AgentControl::button(id, label).selected(on);
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    if off.is_none() && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.clone().on_hover_text(match off {
        Some(reason) => format!("{label} \u{b7} {reason}"),
        None => label.to_owned(),
    });
    off.is_none() && response.clicked()
}

pub fn activity(ui: &mut Ui, state: &SeoState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    ui.add_space(theme.space.s8);
    ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s4 - 1.0);
    let pad = (theme.sizes.activity_bar - theme.sizes.icon_button) / 2.0;
    ui.horizontal_top(|ui| {
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s4 - 1.0;
            for view in [View::Overview, View::Keywords, View::Pages, View::Audit] {
                let id = format!("seo.nav.{}", view.slug());
                if activity_item(
                    ui,
                    theme,
                    &id,
                    view.title(),
                    Glyph::View(view),
                    state.screen == view,
                    None,
                ) {
                    todo.push(Do::SetView(view));
                }
            }
            if activity_item(
                ui,
                theme,
                "seo.nav.automations",
                super::AUTOMATIONS_HEAD,
                Glyph::Automations,
                false,
                None,
            ) {
                todo.push(Do::OpenAutomations);
            }
            if activity_item(
                ui,
                theme,
                "seo.nav.reports",
                View::Reports.title(),
                Glyph::View(View::Reports),
                state.screen == View::Reports,
                None,
            ) {
                todo.push(Do::SetView(View::Reports));
            }
        });
    });
    let bottom = ui.max_rect().bottom() - theme.space.s8 - theme.sizes.icon_button;
    let at = Rect::from_min_size(
        pos2(ui.max_rect().left() + pad, bottom),
        vec2(theme.sizes.icon_button, theme.sizes.icon_button),
    );
    let mut settings = ui.new_child(UiBuilder::new().max_rect(at));
    if activity_item(
        &mut settings,
        theme,
        "seo.nav.settings",
        "Settings",
        Glyph::Settings,
        false,
        None,
    ) {
        todo.push(Do::OpenSettings);
    }
    todo
}

pub fn show(ui: &mut Ui, state: &SeoState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let c = theme.colors;
    let rect = ui.max_rect();
    let conn_rows = state.view.as_ref().map_or(1, |view| view.connections.len());
    let conn_h = 36.0 + conn_rows as f32 * CONN_ROW + 64.0;
    let add_h = theme.sizes.button + theme.space.s18;
    let head = Rect::from_min_size(
        rect.min,
        vec2(rect.width(), theme.sizes.row + theme.space.s8),
    );
    let list = Rect::from_min_max(
        pos2(rect.left() + theme.space.s6, head.bottom()),
        pos2(
            rect.right() - theme.space.s6,
            (rect.bottom() - conn_h - add_h).max(head.bottom() + 40.0),
        ),
    );
    let add = Rect::from_min_size(
        pos2(
            rect.left() + theme.space.s10,
            list.bottom() + theme.space.s6,
        ),
        vec2(rect.width() - theme.space.s10 * 2.0, theme.sizes.button),
    );
    ui.painter().text(
        pos2(rect.left() + theme.space.s16, head.center().y),
        Align2::LEFT_CENTER,
        WEBSITES,
        section_font(theme),
        c.text,
    );
    let mut list_ui = ui.new_child(UiBuilder::new().max_rect(list));
    list_ui.shrink_clip_rect(list);
    site_list(&mut list_ui, state, theme, &mut todo);
    let mut add_ui = ui.new_child(UiBuilder::new().max_rect(add));
    if Btn::new("seo.site.add", ADD_WEBSITE)
        .action(SEO_SITE_ADD)
        .protected()
        .width(add.width())
        .clicked(&mut add_ui, theme)
    {
        todo.push(Do::AddOpen);
    }

    let conn = Rect::from_min_max(pos2(rect.left(), add.bottom() + theme.space.s6), rect.max);
    let mut conn_ui = ui.new_child(UiBuilder::new().max_rect(conn));
    conn_ui.shrink_clip_rect(conn);
    connections(&mut conn_ui, state, theme);
    todo
}

fn site_list(ui: &mut Ui, state: &SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    if state.sites.is_empty() {
        let text = if state.loaded {
            NO_SITES
        } else {
            "Loading\u{2026}"
        };
        ui.add_space(theme.space.s8);
        ui.label(
            RichText::new(text)
                .font(font_semibold(theme.text.dense))
                .color(c.text_2),
        );
        if state.loaded {
            ui.label(
                RichText::new(NO_SITES_BODY)
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
        }
        if let Some(message) = state.beside.get("list") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        return;
    }
    let all = entries(&state.sites);
    let total = state.sites.len();
    let height: f32 = all.iter().map(Entry::height).sum();
    let area = ScrollArea::vertical()
        .id_salt("seo.sites")
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            agent_list(ui, ui.unique_id(), total, 1, total);
            let origin = ui.cursor().min;
            let width = ui.available_width();
            ui.allocate_exact_size(vec2(width, height), Sense::hover());
            let mut y = 0.0;
            for entry in &all {
                let h = entry.height();
                if y + h >= viewport.top() && y <= viewport.bottom() {
                    let slot = Rect::from_min_size(origin + vec2(0.0, y), vec2(width, h));
                    match entry {
                        Entry::Group(label, linked) => group_row(ui, theme, slot, label, *linked),
                        Entry::Site(row) => site_row(ui, state, theme, slot, row, todo),
                    }
                }
                y += h;
            }
        });
    scroll_bars(ui, area.id);
}

fn fitting_meta(ui: &Ui, row: &SiteRow, font: &egui::FontId, width: f32) -> String {
    let full = meta_line(row);
    let summary = summary_line(row);
    let named = match &row.project_name {
        Some(name) => format!("{} \u{b7} {summary}", clean(name, NAME_CAP)),
        None => full.clone(),
    };
    [full, named]
        .into_iter()
        .find(|text| crate::theme::text_width(ui.painter(), text, font.clone()) <= width)
        .unwrap_or(summary)
}

fn group_row(ui: &mut Ui, theme: &Theme, slot: Rect, label: &str, linked: bool) {
    let c = theme.colors;
    let icon = Rect::from_min_size(
        pos2(slot.left() + theme.space.s8, slot.center().y - 6.0),
        vec2(12.0, 12.0),
    );
    if linked {
        icons::GIT.paint(ui, icon, c.text_muted);
    } else {
        ui.painter()
            .circle_stroke(icon.center(), 5.0, Stroke::new(1.2, c.text_muted));
        ui.painter().circle_filled(icon.center(), 1.8, c.text_muted);
    }
    ui.painter().text(
        pos2(icon.right() + theme.space.s6, slot.center().y),
        Align2::LEFT_CENTER,
        label,
        group_font(theme),
        c.text_muted,
    );
}

fn site_row(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    slot: Rect,
    row: &SiteRow,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let on = state.open == Some(row.id);
    let rect = slot.shrink2(vec2(0.0, 1.0));
    let response = ui.interact(
        rect,
        ui.scope_id().with(("seo.site", row.id.0)),
        Sense::click(),
    );
    let fill = if on {
        c.selected
    } else {
        let state = interaction(&response);
        let state = if response.contains_pointer() && state == Interaction::Rest {
            Interaction::Hovered
        } else {
            state
        };
        state_fill(theme, Some(state), Color32::TRANSPARENT)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r9), fill);
    let left = rect.left() + theme.space.s10;
    let menu_w = 26.0;
    let width = rect.width() - theme.space.s10 - menu_w - theme.space.s4;
    let ink = if on { c.text_strong } else { c.text_2 };
    let name = ellipsis(
        ui,
        &clean(&row.name, NAME_CAP),
        if on {
            font_semibold(theme.text.base)
        } else {
            font_medium(theme.text.base)
        },
        ink,
        width,
    );
    ui.painter()
        .galley(pos2(left, rect.top() + theme.space.s6), name, ink);
    let full_width = rect.width() - 2.0 * theme.space.s10;
    let meta_font = font_regular(theme.text.meta);
    let text = fitting_meta(ui, row, &meta_font, full_width);
    let meta = ellipsis(ui, &text, meta_font, c.text_muted, full_width);
    ui.painter().galley(
        pos2(
            left,
            rect.top() + theme.space.s6 + theme.text.base + theme.space.s4,
        ),
        meta,
        c.text_muted,
    );
    AgentControl::row(format!("seo.site:{}", row.id.0), clean(&row.name, NAME_CAP))
        .selected(on)
        .attach(ui, &response);
    if response.clicked() {
        todo.push(Do::Select(row.id));
    }
    let menu = Rect::from_min_size(
        pos2(
            rect.right() - menu_w - theme.space.s4,
            rect.top() + theme.space.s6,
        ),
        vec2(menu_w, menu_w),
    );
    let button = ui.interact(
        menu,
        ui.scope_id().with(("seo.site.menu", row.id.0)),
        Sense::click(),
    );
    if button.hovered() || button.has_focus() || on {
        let state = interaction(&button);
        ui.painter().rect_filled(
            menu,
            CornerRadius::same(theme.radii.r7),
            state_fill(theme, Some(state), Color32::TRANSPARENT),
        );
        ui.painter().text(
            menu.center(),
            Align2::CENTER_CENTER,
            "\u{22ef}",
            font_medium(theme.text.base),
            if button.hovered() {
                c.text
            } else {
                c.text_muted
            },
        );
    }
    AgentControl::button(format!("seo.site.menu:{}", row.id.0), "Site menu").attach(ui, &button);
    if button.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    row_menu(&button, theme, row.id, todo);
}

fn menu_item(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    label: &str,
    hint: Option<&str>,
    active: bool,
    protected: Option<&'static str>,
) -> Response {
    let c = theme.colors;
    let height = theme.sizes.seg_item + theme.space.s2;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let fill = if active || response.is_pointer_button_down_on() {
        c.border_strong
    } else if response.hovered() {
        c.hover_strong
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r7), fill);
    let ink = if active || response.hovered() {
        c.text_strong
    } else {
        c.text_2
    };
    ui.painter().text(
        pos2(rect.left() + theme.space.s10, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font_regular(theme.text.dense),
        ink,
    );
    if let Some(hint) = hint {
        ui.painter().text(
            pos2(rect.right() - theme.space.s10, rect.center().y),
            Align2::RIGHT_CENTER,
            hint,
            font_regular(theme.text.micro),
            c.text_muted,
        );
    }
    let mut control = AgentControl::menu_item(id, label).selected(active);
    if let Some(action) = protected {
        control = control.action(action).protected();
    }
    control.attach(ui, &response);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn row_menu(button: &Response, theme: &Theme, site: SiteId, todo: &mut Vec<Do>) {
    let mut close = false;
    Popup::menu(button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .width(MENU_WIDTH)
        .show_solid(&button.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s2);
            ui.set_width(MENU_WIDTH - 2.0 * (theme.space.s6 + 1.0));
            let link = menu_item(
                ui,
                theme,
                &format!("seo.site.menu.link:{}", site.0),
                LINK_PROJECT,
                None,
                false,
                Some(SEO_SITE_LINK),
            );
            if link.clicked() {
                todo.push(Do::LinkOpen(Some(site)));
                close = true;
            }
            let remove = menu_item(
                ui,
                theme,
                &format!("seo.site.menu.remove:{}", site.0),
                "Remove website\u{2026}",
                None,
                false,
                Some(SEO_SITE_REMOVE),
            );
            if remove.clicked() {
                todo.push(Do::RemoveAsk(site));
                close = true;
            }
        });
    if close {
        Popup::close_id(&button.ctx, Popup::default_response_id(button));
    }
}

pub fn picker_menu(
    button: &Response,
    theme: &Theme,
    sites: &[SiteRow],
    open: Option<SiteId>,
) -> Option<SiteId> {
    let mut picked = None;
    let mut close = false;
    Popup::menu(button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .width(MENU_WIDTH + 60.0)
        .show_solid(&button.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s2);
            ui.set_width(MENU_WIDTH + 60.0 - 2.0 * (theme.space.s6 + 1.0));
            if sites.is_empty() {
                ui.label(
                    RichText::new(NO_SITES)
                        .font(font_regular(theme.text.dense))
                        .color(theme.colors.text_muted),
                );
            }
            for row in sites {
                let hint = row
                    .project_name
                    .as_deref()
                    .map_or("monitor only".to_owned(), |name| clean(name, 28));
                let response = menu_item(
                    ui,
                    theme,
                    &format!("seo.picker.site:{}", row.id.0),
                    &clean(&row.name, NAME_CAP),
                    Some(&hint),
                    open == Some(row.id),
                    None,
                );
                if response.clicked() {
                    picked = Some(row.id);
                    close = true;
                }
            }
        });
    if close {
        Popup::close_id(&button.ctx, Popup::default_response_id(button));
    }
    picked
}

fn connections(ui: &mut Ui, state: &SeoState, theme: &Theme) {
    let c = theme.colors;
    let rect = ui.max_rect();
    ui.painter().text(
        pos2(rect.left() + theme.space.s16, rect.top() + theme.space.s12),
        Align2::LEFT_CENTER,
        CONNECTIONS,
        section_font(theme),
        c.text,
    );
    let mut y = rect.top() + 28.0;
    match &state.view {
        None => {
            ui.painter().text(
                pos2(rect.left() + theme.space.s18, y + CONN_ROW / 2.0),
                Align2::LEFT_CENTER,
                "\u{2014}",
                font_regular(theme.text.dense),
                c.text_muted,
            );
            y += CONN_ROW;
        }
        Some(view) => {
            for row in &view.connections {
                let mid = y + CONN_ROW / 2.0;
                let (dot, state_text) = match row.state {
                    ConnState::Ready => (c.ok, "ready".to_owned()),
                    ConnState::NotAvailable => (c.dot_idle, "not available yet".to_owned()),
                    ConnState::Declared => (c.dot_idle, clean(&row.note, 28)),
                };
                ui.painter().circle_filled(
                    pos2(rect.left() + theme.space.s18 + 4.0, mid),
                    theme.sizes.chip_dot / 2.0,
                    dot,
                );
                ui.painter().text(
                    pos2(rect.left() + theme.space.s18 + 16.0, mid),
                    Align2::LEFT_CENTER,
                    clean(&row.name, 28),
                    font_regular(theme.text.small),
                    c.text_2,
                );
                ui.painter().text(
                    pos2(rect.right() - theme.space.s12, mid),
                    Align2::RIGHT_CENTER,
                    state_text,
                    font_regular(theme.text.chip_small),
                    if row.state == ConnState::Ready {
                        c.ok
                    } else {
                        c.text_muted
                    },
                );
                y += CONN_ROW;
            }
        }
    }
    let note = ui.painter().layout(
        FOOTER.to_owned(),
        font_regular(theme.text.chip_small),
        c.text_muted,
        rect.width() - theme.space.s18 - theme.space.s8,
    );
    let note_height = note.size().y;
    ui.painter().galley(
        pos2(rect.left() + theme.space.s18, y + theme.space.s8),
        note,
        c.text_muted,
    );
    if let Some(site) = state.current() {
        ui.painter().text(
            pos2(
                rect.left() + theme.space.s18,
                y + theme.space.s8 + note_height + theme.space.s4,
            ),
            Align2::LEFT_TOP,
            clean(host_of(&site.origin), 36),
            font_regular(theme.text.chip_small),
            c.text_disabled,
        );
    }
}
