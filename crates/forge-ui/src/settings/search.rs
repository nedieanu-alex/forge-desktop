use egui::epaint::StrokeKind;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Frame, Key, Layout, Rect, Response, RichText, Sense,
    Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};
use forge_core::settings_pages::{self, SETTINGS_SECTIONS, SettingsSection};

use super::{Cx, Page, SettingsState, kit};
use crate::drive::mark::{AgentControl, scroll_bars};
use crate::icons;
use crate::theme::{Theme, font_regular, font_semibold};

const SEARCH_HINT: &str = "Search settings";
const NO_MATCH: &str = "No setting matches";
const ESC_HINT: &str = "Esc";

pub fn matching_pages(query: &str) -> Vec<Page> {
    if query.trim().is_empty() {
        return Page::ALL.to_vec();
    }
    let hits = settings_pages::search(query);
    Page::ALL
        .into_iter()
        .filter(|page| hits.iter().any(|hit| hit.page == page.slug()))
        .collect()
}

pub fn first_hit(query: &str) -> Option<Page> {
    settings_pages::search(query)
        .first()
        .and_then(|hit| Page::from_slug(&hit.page))
}

pub fn shown_sections(pages: &[Page]) -> Vec<&'static SettingsSection> {
    SETTINGS_SECTIONS
        .iter()
        .filter(|section| {
            pages
                .iter()
                .any(|page| section.parts.contains(&page.slug()))
        })
        .collect()
}

pub fn show_nav(ui: &mut Ui, theme: &Theme, state: &mut SettingsState, cx: &mut Cx<'_>) {
    let label = match state.back.as_ref().and_then(|back| back.title.as_deref()) {
        Some(title) => format!("Back to {title}"),
        None => "Back".to_owned(),
    };
    if back_button(ui, theme, &label) {
        *cx.goto = Some(crate::shell::Goto::Back);
    }
    ui.add_space(theme.space.s6);
    let entered = search_field(ui, theme, &mut state.search);
    let pages = matching_pages(&state.search);
    if entered && let Some(page) = first_hit(&state.search) {
        state.page = page;
    }
    ui.add_space(theme.space.s8);
    if pages.is_empty() {
        no_match(ui, theme, &mut state.search);
        return;
    }
    let scroll = egui::ScrollArea::vertical()
        .id_salt("settings_nav")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s2;
            for section in shown_sections(&pages) {
                let badge = state.counts.badge(section.title, cx);
                section_row(ui, theme, section, &pages, badge, &mut state.page);
            }
        });
    scroll_bars(ui, scroll.id);
}

fn back_button(ui: &mut Ui, theme: &Theme, label: &str) -> bool {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.settings_back),
        Sense::click(),
    );
    let fill = if response.hovered() {
        c.hover
    } else {
        c.surface_2
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r9),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let side = theme.sizes.icon_inline;
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + theme.space.s10 + side / 2.0, rect.center().y),
        vec2(side, side),
    );
    icons::BACK.paint(ui, icon_rect, c.text);
    let hint = ui.painter().layout_no_wrap(
        ESC_HINT.to_owned(),
        font_regular(theme.text.meta),
        c.text_muted,
    );
    let hint_x = rect.right() - theme.space.s10 - hint.size().x;
    ui.painter().galley(
        pos2(hint_x, rect.center().y - hint.size().y / 2.0),
        hint,
        c.text_muted,
    );
    let text_left = icon_rect.right() + theme.space.s8;
    let room = hint_x - theme.space.s8 - text_left;
    let galley = kit::elided(ui, label, font_semibold(theme.text.button), c.text, room);
    ui.painter().galley(
        pos2(text_left, rect.center().y - galley.size().y / 2.0),
        galley,
        c.text,
    );
    AgentControl::button("settings.back", label).attach(ui, &response);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn search_field(ui: &mut Ui, theme: &Theme, search: &mut String) -> bool {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.settings_search),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r9), c.bg);
    let side = theme.sizes.icon_small;
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + theme.space.s10 + side / 2.0, rect.center().y),
        vec2(side, side),
    );
    icons::SEARCH.paint(ui, icon_rect, c.text_muted);
    let edit_rect = Rect::from_min_max(
        pos2(icon_rect.right() + theme.space.s8, rect.top()),
        pos2(rect.right() - theme.space.s8, rect.bottom()),
    );
    let edit_id = ui.make_persistent_id("settings.search.edit");
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(edit_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let edit = TextEdit::singleline(search)
        .id(edit_id)
        .font(font_regular(theme.text.button))
        .text_color(c.text)
        .hint_text(RichText::new(SEARCH_HINT).color(c.text_muted))
        .desired_width(edit_rect.width())
        .frame(Frame::NONE);
    let response: Response = child.add(edit);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme.radii.r9),
            Stroke::new(1.0, c.accent),
            StrokeKind::Inside,
        );
    }
    AgentControl::text_input("settings.search", SEARCH_HINT).attach(ui, &response);
    if response.lost_focus() && ui.input(|input| input.key_pressed(Key::Escape)) {
        search.clear();
    }
    kit::entered(&response)
}

fn no_match(ui: &mut Ui, theme: &Theme, search: &mut String) {
    ui.add_space(theme.space.s12);
    ui.horizontal(|ui| {
        ui.add_space(theme.space.s10);
        ui.label(
            RichText::new(NO_MATCH)
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_muted),
        );
    });
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        ui.add_space(theme.space.s10);
        if kit::Btn::new("settings.search.clear", "Clear search")
            .small()
            .clicked(ui, theme)
        {
            search.clear();
        }
    });
}

fn section_icon(title: &str) -> icons::Icon {
    match title {
        "General" => icons::GENERAL,
        "Appearance" => icons::APPEARANCE,
        "Engines" => icons::ENGINES,
        "Agents and pairs" => icons::AGENTS,
        "Skills" => icons::SKILLS,
        "Tools" => icons::TOOLS,
        "Permissions" => icons::SHIELD,
        "Project" => icons::FOLDER,
        "Privacy" => icons::LOCK,
        _ => icons::STORAGE,
    }
}

fn section_row(
    ui: &mut Ui,
    theme: &Theme,
    section: &SettingsSection,
    matching: &[Page],
    badge: Option<usize>,
    selected: &mut Page,
) {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.settings_item),
        Sense::click(),
    );
    let on = section.parts.contains(&selected.slug());
    let fill = if on {
        c.selected
    } else {
        kit::state_fill(
            theme,
            Some(kit::interaction(&response)),
            Color32::TRANSPARENT,
        )
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r10), fill);
    let (tile_fill, ink) = if on {
        (theme.accent_tint(c.selected), c.accent_ink)
    } else {
        (c.surface_2, c.text_2)
    };
    let side = theme.sizes.settings_tile;
    let tile = Rect::from_min_size(
        pos2(rect.left() + theme.space.s10, rect.center().y - side / 2.0),
        vec2(side, side),
    );
    ui.painter()
        .rect_filled(tile, CornerRadius::same(theme.radii.r9), tile_fill);
    let glyph = theme.sizes.settings_glyph;
    section_icon(section.title).paint(
        ui,
        Rect::from_center_size(tile.center(), vec2(glyph, glyph)),
        ink,
    );
    let mut right = rect.right() - theme.space.s10;
    if let Some(count) = badge {
        let galley = ui.painter().layout_no_wrap(
            count.to_string(),
            font_regular(theme.text.meta),
            if on { c.accent_ink } else { c.text_muted },
        );
        let width = (galley.size().x + theme.space.s14).max(theme.space.s22);
        let height = galley.size().y + theme.space.s2;
        let pill = Rect::from_min_size(
            pos2(right - width, rect.center().y - height / 2.0),
            vec2(width, height),
        );
        ui.painter()
            .rect_filled(pill, CornerRadius::same(theme.radii.r9), tile_fill);
        ui.painter()
            .galley(pill.center() - galley.size() / 2.0, galley, c.text_muted);
        right = pill.left() - theme.space.s8;
    }
    let left = tile.right() + theme.space.s12;
    let name = kit::elided(
        ui,
        section.title,
        font_semibold(theme.text.base),
        c.text,
        right - left,
    );
    let about = kit::elided(
        ui,
        section.summary,
        font_regular(theme.text.small),
        c.text_muted,
        right - left,
    );
    let top = rect.center().y - (name.size().y + about.size().y) / 2.0;
    let below = top + name.size().y;
    ui.painter().galley(pos2(left, top), name, c.text);
    ui.painter().galley(pos2(left, below), about, c.text_muted);
    let first = section.parts.first().copied().unwrap_or_default();
    AgentControl::tab(format!("settings.nav.{first}"), section.title)
        .selected(on)
        .attach(ui, &response);
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked()
        && let Some(page) = section
            .parts
            .iter()
            .filter_map(|part| Page::from_slug(part))
            .find(|page| matching.contains(page))
    {
        *selected = page;
    }
}
