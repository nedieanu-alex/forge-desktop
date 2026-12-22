use crate::kit::PopupSolid;
use egui::{
    Align2, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Margin, Modifiers, Pos2, Rect,
    RectAlign, Sense, Shadow, Stroke, StrokeKind, Ui, vec2,
};
use forge_core::SessionId;
use forge_core::agent::{SessionRow, SessionStatus};
use forge_core::ipc::EngineInfo;

use crate::agent::state::{AgentState, status_label};
use crate::agent::switcher::{Relation, STRIP_MAX, SwitcherState};
use crate::drive::AgentControl;
use crate::icons;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const MENU_SHORTCUT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::O);

const MENU_SHORTCUT_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘⇧O"
} else {
    "Ctrl+Shift+O"
};
const TAB_MIN_WIDTH: f32 = 56.0;
const MENU_LIST_ROWS: f32 = 7.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwitcherOutput {
    pub new_session: bool,
}

fn status_color(theme: &Theme, status: SessionStatus) -> Color32 {
    match status {
        SessionStatus::Running => theme.colors.ok,
        SessionStatus::PlanWaiting => theme.colors.warn,
        SessionStatus::Idle => theme.colors.text_muted,
    }
}

fn paint_status_dot(
    ui: &Ui,
    theme: &Theme,
    center: Pos2,
    diameter: f32,
    status: SessionStatus,
    fade: f32,
) {
    let colour = status_color(theme, status).gamma_multiply(fade);
    if status == SessionStatus::Idle {
        ui.painter()
            .circle_stroke(center, diameter / 2.0 - 0.75, Stroke::new(1.5, colour));
    } else {
        ui.painter().circle_filled(center, diameter / 2.0, colour);
    }
}

fn tab_title(row: &SessionRow) -> &str {
    crate::sessions::shown_title(&row.session.title)
}

fn tab_job(
    font: &egui::FontId,
    session: SessionId,
    title: &str,
    gap: f32,
    muted: Color32,
    ink: Color32,
    wrap: Option<f32>,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &format!("#{}", session.0),
        0.0,
        egui::text::TextFormat::simple(font.clone(), muted),
    );
    job.append(
        title,
        gap,
        egui::text::TextFormat::simple(font.clone(), ink),
    );
    if let Some(max_width) = wrap {
        job.wrap = egui::text::TextWrapping {
            max_width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
    }
    job
}

pub fn consume_menu_shortcut(ui: &Ui) -> bool {
    ui.input_mut(|input| input.consume_shortcut(&MENU_SHORTCUT))
}

pub fn show_strip(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    state: &mut AgentState,
) -> SwitcherOutput {
    let c = theme.colors;
    let mut output = SwitcherOutput::default();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, c.border),
    );
    let selected = state.selected;
    state.switcher.sync_strip(selected, &state.sessions);

    let tab_h = theme.sizes.small_btn - theme.space.s2;
    let centre_y = rect.center().y;
    let button_rect = Rect::from_center_size(
        Pos2::new(rect.right() - theme.space.s6 - tab_h / 2.0, centre_y),
        vec2(tab_h, tab_h),
    );
    let mut picked = None;
    {
        let switcher = &state.switcher;
        let sessions = &state.sessions;
        let tabs = switcher.strip_tabs();
        let count = tabs.len().min(STRIP_MAX);
        let pad = theme.space.s6;
        let gap = theme.space.s4;
        let dot = theme.sizes.chip_dot;
        let icon = theme.sizes.icon_small;
        let connector_w = theme.space.s12;
        let font = font_regular(theme.text.chip);
        let badge_font = font_semibold(theme.text.chip_small);

        let mut natural = [0.0_f32; STRIP_MAX];
        let mut shown = [false; STRIP_MAX];
        for (slot, tab) in tabs.iter().take(count).enumerate() {
            let Some(row) = sessions.get(tab.index) else {
                continue;
            };
            shown[slot] = true;
            let label_w = ui
                .painter()
                .layout_job(tab_job(
                    &font,
                    tab.session,
                    tab_title(row),
                    gap,
                    c.text_muted,
                    c.text,
                    None,
                ))
                .size()
                .x;
            let unread = switcher.unread(tab.session);
            let badge_w = if unread > 0 && Some(tab.session) != selected {
                gap + (ui
                    .painter()
                    .layout_no_wrap(unread.to_string(), badge_font.clone(), c.primary_text)
                    .size()
                    .x
                    + gap * 2.0)
                    .max(theme.space.s14)
            } else {
                0.0
            };
            let fork_w = if switcher
                .relation(tab.session)
                .is_some_and(|relation| matches!(relation, Relation::ForkedFrom(_)))
            {
                icon + gap
            } else {
                0.0
            };
            natural[slot] = 2.0 + pad * 2.0 + fork_w + dot + gap + label_w + badge_w;
        }
        let available = button_rect.left() - theme.space.s4 - (rect.left() + pad);
        let widest = natural.iter().copied().fold(0.0_f32, f32::max);
        let mut cap = widest;
        let fitted = |slot: usize, cap: f32| {
            if Some(tabs[slot].session) == selected {
                natural[slot].min(available.max(TAB_MIN_WIDTH))
            } else {
                natural[slot].min(cap)
            }
        };
        let width_of = |cap: f32, shown: &[bool; STRIP_MAX]| {
            let mut total = 0.0;
            let mut previous = false;
            for (slot, tab) in tabs.iter().take(count).enumerate() {
                if !shown[slot] {
                    previous = false;
                    continue;
                }
                total += fitted(slot, cap);
                if previous {
                    total += theme.space.s2;
                }
                if previous && tab.follows.is_some() {
                    total += connector_w;
                }
                previous = true;
            }
            total
        };
        while width_of(cap, &shown) > available {
            if cap > TAB_MIN_WIDTH {
                cap = (cap - theme.space.s4).max(TAB_MIN_WIDTH);
                continue;
            }
            let victim = (0..count)
                .rev()
                .find(|slot| shown[*slot] && Some(tabs[*slot].session) != selected);
            match victim {
                Some(slot) => {
                    shown[slot] = false;
                    cap = widest;
                }
                None => break,
            }
        }

        let mut x = rect.left() + pad;
        let mut previous: Option<SessionId> = None;
        for (slot, tab) in tabs.iter().take(count).enumerate() {
            if !shown[slot] {
                previous = None;
                continue;
            }
            let Some(row) = sessions.get(tab.index) else {
                continue;
            };
            if previous.is_some() {
                x += theme.space.s2;
            }
            if previous.is_some() && previous == tab.follows {
                ui.painter().text(
                    Pos2::new(x + connector_w / 2.0, centre_y),
                    Align2::CENTER_CENTER,
                    "→",
                    font_regular(theme.text.micro),
                    c.text_muted,
                );
                x += connector_w;
            }
            let width = fitted(slot, cap);
            let tab_rect =
                Rect::from_min_size(Pos2::new(x, centre_y - tab_h / 2.0), vec2(width, tab_h));
            x += width;
            previous = Some(tab.session);

            let is_selected = Some(tab.session) == selected;
            let response = ui.interact(
                tab_rect,
                ui.scope_id().with(("ide-session-tab", tab.session)),
                Sense::click(),
            );
            AgentControl::tab(format!("ide.session.tab:{}", tab.session.0), tab_title(row))
                .selected(is_selected)
                .attach(ui, &response);
            if is_selected {
                ui.painter().rect(
                    tab_rect,
                    CornerRadius::same(theme.radii.r6),
                    c.selected,
                    Stroke::new(1.0, c.border_focus),
                    StrokeKind::Inside,
                );
            } else if response.hovered() {
                ui.painter()
                    .rect_filled(tab_rect, CornerRadius::same(theme.radii.r6), c.hover);
            }
            let fade = if row.status == SessionStatus::Idle {
                0.75
            } else {
                1.0
            };
            let ink = if is_selected { c.text_strong } else { c.text_2 }.gamma_multiply(fade);
            let mut cursor = tab_rect.left() + 1.0 + pad;
            if switcher
                .relation(tab.session)
                .is_some_and(|relation| matches!(relation, Relation::ForkedFrom(_)))
            {
                icons::FORK.paint(
                    ui,
                    Rect::from_center_size(
                        Pos2::new(cursor + icon / 2.0, centre_y),
                        vec2(icon, icon),
                    ),
                    c.text_muted.gamma_multiply(fade),
                );
                cursor += icon + gap;
            }
            paint_status_dot(
                ui,
                theme,
                Pos2::new(cursor + dot / 2.0, centre_y),
                dot,
                row.status,
                fade,
            );
            cursor += dot + gap;
            let unread = switcher.unread(tab.session);
            let mut right = tab_rect.right() - 1.0 - pad;
            if unread > 0 && !is_selected {
                let label = unread.to_string();
                let galley = ui
                    .painter()
                    .layout_no_wrap(label, badge_font.clone(), c.primary_text);
                let badge_w = (galley.size().x + gap * 2.0).max(theme.space.s14);
                let badge = Rect::from_center_size(
                    Pos2::new(right - badge_w / 2.0, centre_y),
                    vec2(badge_w, theme.text.chip_small + gap),
                );
                ui.painter()
                    .rect_filled(badge, CornerRadius::same(theme.radii.r7), c.primary_bg);
                ui.painter()
                    .galley(badge.center() - galley.size() / 2.0, galley, c.primary_text);
                right = badge.left() - gap;
            }
            let galley = ui.painter().layout_job(tab_job(
                &font,
                tab.session,
                tab_title(row),
                gap,
                c.text_muted.gamma_multiply(fade),
                ink,
                Some((right - cursor).max(0.0)),
            ));
            ui.painter().galley(
                Pos2::new(cursor, centre_y - galley.size().y / 2.0),
                galley,
                ink,
            );
            if response.clicked() {
                picked = Some(tab.session);
            }
            response.on_hover_ui(|ui| {
                ui.label(format!(
                    "#{} {} · {} · {}",
                    tab.session.0,
                    tab_title(row),
                    status_label(row),
                    crate::composer::engine_chip_label(&row.settings, &state.engines, &state.pairs)
                ));
            });
        }
    }
    if let Some(session) = picked {
        state.selected = Some(session);
        state.switcher.menu_open = false;
    }

    let response = ui.interact(
        button_rect,
        ui.scope_id().with("ide-session-menu-button"),
        Sense::click(),
    );
    AgentControl::button("ide.session.menu", "Sessions").attach(ui, &response);
    if response.hovered() || state.switcher.menu_open {
        ui.painter()
            .rect_filled(button_rect, CornerRadius::same(theme.radii.r7), c.hover);
    }
    ui.painter().text(
        button_rect.center(),
        Align2::CENTER_CENTER,
        "⌄",
        font_regular(theme.text.dense),
        if response.hovered() || state.switcher.menu_open {
            c.text
        } else {
            c.text_muted
        },
    );
    let mut open = state.switcher.menu_open;
    if response.clicked() && !open {
        open = true;
        state.switcher.focus_filter = true;
    }
    let menu_width = (rect.width() - theme.space.s16 * 2.0).max(theme.sizes.browser_steer);
    let frame = Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::same(theme.space.s6 as i8))
        .shadow(Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: c.shadow,
        });
    let max_list = theme.sizes.bottom_panel * 1.8;
    let selected_now = state.selected;
    let mut chosen = None;
    let mut created = false;
    {
        let AgentState {
            switcher,
            sessions,
            engines,
            pairs,
            ..
        } = &mut *state;
        egui::Popup::from_response(&response)
            .open_bool(&mut open)
            .align(RectAlign::BOTTOM_END)
            .gap(theme.space.s6)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(frame)
            .width(menu_width)
            .show_solid(&response.ctx, |ui| {
                ui.set_width(menu_width - theme.space.s6 * 2.0);
                let result = menu_contents(
                    ui,
                    theme,
                    switcher,
                    sessions,
                    engines,
                    pairs,
                    selected_now,
                    max_list,
                );
                chosen = result.0;
                created = result.1;
            });
    }
    if chosen.is_some() || created {
        open = false;
    }
    if let Some(session) = chosen {
        state.selected = Some(session);
    }
    state.switcher.menu_open = open;
    output.new_session = created;
    output
}

#[allow(clippy::too_many_arguments)]
fn menu_contents(
    ui: &mut Ui,
    theme: &Theme,
    switcher: &mut SwitcherState,
    sessions: &[SessionRow],
    engines: &[EngineInfo],
    pairs: &crate::agent::pairs::PairBook,
    selected: Option<SessionId>,
    max_list: f32,
) -> (Option<SessionId>, bool) {
    let c = theme.colors;
    let width = ui.available_width();
    let mut chosen = None;
    let mut created = false;
    switcher.sync_menu(selected, sessions);
    let row_count = switcher.menu_view().rows.len();

    let (down, up, enter) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::Enter),
        )
    });
    let mut scroll_to = false;
    if row_count > 0 {
        if down {
            switcher.highlight = Some(
                switcher
                    .highlight
                    .map_or(0, |at| (at + 1).min(row_count - 1)),
            );
            scroll_to = true;
        }
        if up {
            switcher.highlight = Some(switcher.highlight.map_or(0, |at| at.saturating_sub(1)));
            scroll_to = true;
        }
        if enter {
            let at = switcher
                .highlight
                .or_else(|| (!switcher.filter.trim().is_empty()).then_some(0));
            if let Some(at) = at
                && let Some(row) = switcher.menu_view().rows.get(at)
                && let Some(session) = sessions.get(row.index)
            {
                chosen = Some(session.session.id);
            }
        }
    }

    let field_h = theme.sizes.small_btn;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s6;
        let new_font = font_medium(theme.text.small);
        let new_w = ui
            .painter()
            .layout_no_wrap("+ New".to_owned(), new_font.clone(), c.primary_text)
            .size()
            .x
            + theme.space.s10 * 2.0;
        let field_w = (width - new_w - theme.space.s6).max(theme.sizes.browser_steer / 2.0);
        let (field, _) = ui.allocate_exact_size(vec2(field_w, field_h), Sense::hover());
        ui.painter().rect(
            field,
            CornerRadius::same(theme.radii.r7),
            c.surface,
            Stroke::new(1.0, c.border_strong),
            StrokeKind::Inside,
        );
        let mut edit_ui = ui.new_child(
            egui::UiBuilder::new().max_rect(field.shrink2(vec2(theme.space.s8, theme.space.s4))),
        );
        let edit = egui::TextEdit::singleline(&mut switcher.filter)
            .hint_text(egui::RichText::new("Filter sessions").color(c.text_disabled))
            .frame(egui::Frame::NONE)
            .font(font_regular(theme.text.small))
            .desired_width(f32::INFINITY);
        let response = edit_ui.add(edit);
        AgentControl::text_input("ide.session.menu.filter", "Filter sessions")
            .attach(&edit_ui, &response);
        if switcher.focus_filter {
            response.request_focus();
            switcher.focus_filter = false;
        }
        let (button, _) = ui.allocate_exact_size(vec2(new_w, field_h), Sense::hover());
        let click = ui.interact(button, ui.scope_id().with("ide-menu-new"), Sense::click());
        AgentControl::button("ide.session.menu.new", "+ New")
            .action("session.create")
            .attach(ui, &click);
        ui.painter().rect(
            button,
            CornerRadius::same(theme.radii.r7),
            c.primary_bg,
            Stroke::new(1.0, c.primary_bg),
            StrokeKind::Inside,
        );
        ui.painter().text(
            button.center(),
            Align2::CENTER_CENTER,
            "+ New",
            new_font,
            c.primary_text,
        );
        if click.clicked() {
            created = true;
        }
    });
    ui.add_space(theme.space.s4);

    let line_1 = theme.text.dense * theme.text.line;
    let line_2 = theme.text.micro * theme.text.line;
    let row_pad = theme.space.s6;
    let base_h = row_pad * 2.0 + line_1 + theme.space.s2 / 2.0 + line_2;
    let relation_h = line_2;
    let total_h = {
        let view = switcher.menu_view();
        view.rows.len() as f32 * base_h + view.with_relation as f32 * relation_h
    };
    let list_h = total_h
        .min(max_list)
        .min(base_h * MENU_LIST_ROWS + relation_h);

    if row_count == 0 {
        ui.add_space(theme.space.s8);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("No matches")
                    .font(font_regular(theme.text.dense))
                    .color(c.text_muted),
            );
        });
        ui.add_space(theme.space.s8);
    } else {
        egui::ScrollArea::vertical()
            .max_height(list_h)
            .auto_shrink([false, true])
            .show_viewport(ui, |ui, viewport| {
                ui.set_height(total_h);
                let origin = ui.max_rect().min;
                let row_w = ui.available_width();
                let mut y = 0.0;
                for at in 0..row_count {
                    let menu_row = switcher.menu_view().rows[at];
                    let height = if menu_row.relation {
                        base_h + relation_h
                    } else {
                        base_h
                    };
                    let row_rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(row_w, height));
                    y += height;
                    let wanted = scroll_to && switcher.highlight == Some(at);
                    if wanted {
                        ui.scroll_to_rect(row_rect, None);
                    }
                    if row_rect.bottom() < origin.y + viewport.min.y
                        || row_rect.top() > origin.y + viewport.max.y
                    {
                        continue;
                    }
                    let Some(row) = sessions.get(menu_row.index) else {
                        continue;
                    };
                    let outcome = menu_row_ui(
                        ui,
                        theme,
                        row_rect,
                        row,
                        switcher,
                        engines,
                        pairs,
                        selected,
                        switcher.highlight == Some(at),
                    );
                    if outcome.is_some() {
                        chosen = outcome;
                    }
                }
            });
    }

    ui.add_space(theme.space.s4);
    let (footer, _) = ui.allocate_exact_size(vec2(width, line_2 + theme.space.s6), Sense::hover());
    ui.painter()
        .hline(footer.x_range(), footer.top(), Stroke::new(1.0, c.border));
    ui.painter().text(
        Pos2::new(
            footer.left() + theme.space.s8,
            footer.center().y + theme.space.s2,
        ),
        Align2::LEFT_CENTER,
        "↑↓ move · Enter open",
        font_regular(theme.text.micro),
        c.text_muted,
    );
    ui.painter().text(
        Pos2::new(
            footer.right() - theme.space.s8,
            footer.center().y + theme.space.s2,
        ),
        Align2::RIGHT_CENTER,
        MENU_SHORTCUT_LABEL,
        egui::FontId::monospace(theme.text.micro),
        c.text_muted,
    );
    (chosen, created)
}

#[allow(clippy::too_many_arguments)]
fn menu_row_ui(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    row: &SessionRow,
    switcher: &SwitcherState,
    engines: &[EngineInfo],
    pairs: &crate::agent::pairs::PairBook,
    selected: Option<SessionId>,
    highlighted: bool,
) -> Option<SessionId> {
    let c = theme.colors;
    let id = row.session.id;
    let is_selected = selected == Some(id);
    let mut chosen = None;
    let response = ui.interact(
        rect,
        ui.scope_id().with(("ide-menu-row", id)),
        Sense::click(),
    );
    AgentControl::row(
        format!("ide.session.menu.row:{}", id.0),
        row.session.title.as_str(),
    )
    .selected(is_selected)
    .attach(ui, &response);
    if is_selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.selected);
    } else if response.hovered() || highlighted {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover);
    }

    let relation = switcher.relation(id);
    let mut text_right = rect.right() - theme.space.s8;
    if let Some(Relation::HandedOffTo(to)) = relation {
        let label = format!("Follow #{} →", to.0);
        let font = font_medium(theme.text.chip);
        let galley = ui
            .painter()
            .layout_no_wrap(label.clone(), font.clone(), c.text);
        let button = Rect::from_center_size(
            Pos2::new(
                rect.right() - theme.space.s6 - (galley.size().x + theme.space.s10 * 2.0) / 2.0,
                rect.center().y,
            ),
            vec2(
                galley.size().x + theme.space.s10 * 2.0,
                theme.sizes.small_btn - theme.space.s2,
            ),
        );
        let follow = ui.interact(
            button,
            ui.scope_id().with(("ide-menu-follow", id)),
            Sense::click(),
        );
        AgentControl::button(format!("ide.session.menu.follow:{}", id.0), label.as_str())
            .attach(ui, &follow);
        ui.painter().rect(
            button,
            CornerRadius::same(theme.radii.r7),
            if follow.hovered() {
                c.hover_strong
            } else {
                c.surface_2
            },
            Stroke::new(1.0, c.border_strong),
            StrokeKind::Inside,
        );
        ui.painter()
            .text(button.center(), Align2::CENTER_CENTER, label, font, c.text);
        text_right = button.left() - theme.space.s8;
        if follow.clicked() {
            chosen = Some(to);
        }
    }
    if response.clicked() && chosen.is_none() {
        chosen = Some(id);
    }

    let pad_x = theme.space.s8;
    let line_1 = theme.text.dense * theme.text.line;
    let line_2 = theme.text.micro * theme.text.line;
    let first_y = rect.top() + theme.space.s6 + line_1 / 2.0;
    let dot = theme.sizes.chip_dot;
    paint_status_dot(
        ui,
        theme,
        Pos2::new(rect.left() + pad_x + dot / 2.0, first_y),
        dot,
        row.status,
        1.0,
    );
    let mut x = rect.left() + pad_x + dot + pad_x;
    let id_rect = ui.painter().text(
        Pos2::new(x, first_y),
        Align2::LEFT_CENTER,
        format!("#{}", id.0),
        font_regular(theme.text.dense),
        c.text_muted,
    );
    x = id_rect.right() + theme.space.s6;
    let unread = switcher.unread(id);
    let mut title_right = text_right;
    if unread > 0 {
        let galley = ui.painter().layout_no_wrap(
            unread.to_string(),
            font_semibold(theme.text.chip_small),
            c.primary_text,
        );
        let badge_w = galley.size().x.max(theme.space.s6) + theme.space.s10;
        let badge = Rect::from_center_size(
            Pos2::new(text_right - badge_w / 2.0, first_y),
            vec2(badge_w.max(theme.space.s16), theme.space.s16),
        );
        ui.painter()
            .rect_filled(badge, CornerRadius::same(theme.radii.r8), c.primary_bg);
        ui.painter()
            .galley(badge.center() - galley.size() / 2.0, galley, c.primary_text);
        title_right = badge.left() - theme.space.s6;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        row.session.title.clone(),
        font_regular(theme.text.dense),
        if is_selected { c.text_strong } else { c.text },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: (title_right - x).max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        Pos2::new(x, first_y - galley.size().y / 2.0),
        galley,
        c.text,
    );

    let second_y = rect.top() + theme.space.s6 + line_1 + theme.space.s2 / 2.0 + line_2 / 2.0;
    let mut x = rect.left() + pad_x + dot + pad_x;
    let state_rect = ui.painter().text(
        Pos2::new(x, second_y),
        Align2::LEFT_CENTER,
        status_label(row),
        font_regular(theme.text.micro),
        status_color(theme, row.status),
    );
    x = state_rect.right() + theme.space.s4;
    let sep = ui.painter().text(
        Pos2::new(x, second_y),
        Align2::LEFT_CENTER,
        "·",
        font_regular(theme.text.micro),
        c.text_muted,
    );
    x = sep.right() + theme.space.s4;
    let engine_dot = theme.sizes.chip_dot_small;
    ui.painter().circle_filled(
        Pos2::new(x + engine_dot / 2.0, second_y),
        engine_dot / 2.0,
        if row.settings.engine == forge_core::engine::EngineKind::Claude {
            c.engine_claude
        } else {
            c.text
        },
    );
    x += engine_dot + theme.space.s4;
    let engine_label = crate::composer::engine_chip_label(&row.settings, engines, pairs);
    let mut job = egui::text::LayoutJob::simple_singleline(
        engine_label,
        font_regular(theme.text.micro),
        c.text_muted,
    );
    job.wrap = egui::text::TextWrapping {
        max_width: (text_right - x).max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        Pos2::new(x, second_y - galley.size().y / 2.0),
        galley,
        c.text_muted,
    );

    if let Some(relation) = relation {
        let text = match relation {
            Relation::HandedOffTo(to) => format!("→ handed off to #{}", to.0),
            Relation::TookOverFrom(from) => format!("↳ took over from #{}", from.0),
            Relation::ForkedFrom(from) => format!("Forked from #{}", from.0),
        };
        ui.painter().text(
            Pos2::new(rect.left() + pad_x + dot + pad_x, second_y + line_2),
            Align2::LEFT_CENTER,
            text,
            font_regular(theme.text.micro),
            c.text_2,
        );
    }
    chosen
}
