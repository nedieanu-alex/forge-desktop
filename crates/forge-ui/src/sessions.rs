//! The sessions panel: header with New, filter box, Pinned/Active/Earlier groups and the ⋯ menu.

use crate::kit::PopupSolid;
use std::collections::HashMap;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use forge_core::agent::{ModelChoice, ModelId, SessionRow, SessionStatus};
use forge_core::ipc::EngineInfo;
use forge_core::ui_drive::UiRegion;
use forge_core::{SessionId, now_ms};

use crate::agent::state::{
    SessionUi, filter_sessions, relative_time, split_active_earlier, status_label,
};
use crate::drive::{AgentControl, agent_list, agent_region};
use crate::kit::StateDot;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

enum ListEntry<'a> {
    Header(&'static str),
    Row(&'a SessionRow),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameResolution {
    Editing,
    Commit(String),
    Cancel,
}

/// `enter` is the edit ending by Enter or by focus moving elsewhere: it commits a non-empty
/// trimmed title. Escape or an empty commit cancels.
pub fn resolve_rename(draft: &str, enter: bool, escape: bool) -> RenameResolution {
    if escape {
        return RenameResolution::Cancel;
    }
    if !enter {
        return RenameResolution::Editing;
    }
    let title = draft.trim();
    if title.is_empty() {
        RenameResolution::Cancel
    } else {
        RenameResolution::Commit(title.to_owned())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionMenuOutput {
    pub rename: Option<SessionId>,
    pub delete: Option<SessionId>,
    pub pin: Option<(SessionId, bool)>,
    pub idle_timeout: Option<(SessionId, u32)>,
    /// Set or clear the Ask-model override. The inner `None` means the engine default.
    pub ask_model: Option<(SessionId, Option<ModelId>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionsOutput {
    pub new_session: bool,
    pub select: Option<SessionId>,
    pub menu: SessionMenuOutput,
    pub rename_commit: Option<(SessionId, String)>,
    pub rename_cancel: Option<SessionId>,
}

#[allow(clippy::too_many_arguments)]
pub fn show_sessions(
    ui: &mut Ui,
    theme: &Theme,
    rows: &[SessionRow],
    selected: Option<SessionId>,
    filter: &mut String,
    has_project: bool,
    session_ui: &mut HashMap<SessionId, SessionUi>,
    engines: &[EngineInfo],
) -> SessionsOutput {
    let c = theme.colors;
    let mut output = SessionsOutput::default();
    let inner = ui.max_rect().shrink2(vec2(theme.space.s8, theme.space.s10));
    let mut panel = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    panel.set_clip_rect(inner.intersect(ui.clip_rect()));
    let ui = &mut panel;
    agent_region(ui, UiRegion::Sessions);

    let header_h = theme.sizes.button - theme.space.s2;
    let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), header_h), Sense::hover());
    ui.painter().text(
        egui::pos2(header.left() + theme.space.s8, header.center().y),
        egui::Align2::LEFT_CENTER,
        "Sessions",
        font_semibold(theme.text.base),
        c.text,
    );
    let new_label = "New";
    let new_font = font_semibold(theme.text.dense);
    let label_w = ui
        .painter()
        .layout_no_wrap(new_label.to_owned(), new_font.clone(), c.primary_text)
        .size()
        .x;
    let new_w = theme.space.s10 * 2.0 + theme.sizes.icon_inline - 1.0 + theme.space.s6 + label_w;
    let new_rect = egui::Rect::from_center_size(
        egui::pos2(
            header.right() - theme.space.s6 - new_w / 2.0,
            header.center().y,
        ),
        vec2(new_w, theme.sizes.pill),
    );
    let plus = ui.interact(new_rect, ui.scope_id().with("sessions-new"), Sense::click());
    ui.painter().rect_filled(
        new_rect,
        CornerRadius::same(theme.radii.r8),
        if plus.hovered() {
            c.accent.lerp_to_gamma(crate::theme::IMAGE_UNTINTED, 0.12)
        } else {
            c.accent
        },
    );
    let glyph = theme.sizes.icon_inline - 1.0;
    crate::icons::PLUS.paint(
        ui,
        egui::Rect::from_center_size(
            egui::pos2(
                new_rect.left() + theme.space.s10 + glyph / 2.0,
                new_rect.center().y,
            ),
            vec2(glyph, glyph),
        ),
        c.primary_text,
    );
    ui.painter().text(
        egui::pos2(new_rect.right() - theme.space.s10, new_rect.center().y),
        egui::Align2::RIGHT_CENTER,
        new_label,
        new_font,
        c.primary_text,
    );
    if plus.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    AgentControl::button("sessions.new", "New session")
        .action("session.create")
        .attach(ui, &plus);
    if plus.clicked() {
        output.new_session = true;
    }
    ui.add_space(theme.space.s8);

    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.button),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r9),
        c.surface,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let edit_rect = rect.shrink2(vec2(theme.space.s10, theme.space.s4));
    let mut edit_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(edit_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let edit = egui::TextEdit::singleline(filter)
        .hint_text(RichText::new("Filter sessions").color(c.text_muted))
        .frame(egui::Frame::NONE)
        .font(font_regular(theme.text.button))
        .desired_width(f32::INFINITY);
    let edit_response = edit_ui.add(edit);
    AgentControl::text_input("sessions.filter", "Filter sessions").attach(&edit_ui, &edit_response);
    ui.add_space(theme.space.s2);

    if !has_project {
        ui.add_space(theme.space.s22 + theme.space.s8);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Open a folder to start.")
                    .size(theme.text.dense)
                    .color(c.text_muted),
            );
            ui.label(
                RichText::new("Sessions live in a project.")
                    .size(theme.text.small)
                    .color(c.text_disabled),
            );
            ui.add_space(theme.space.s10);
            let open = ui
                .add(crate::shell::primary_button(
                    theme,
                    crate::copy::MENU_OPEN_FOLDER,
                ))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            AgentControl::button("sessions.open_folder", crate::copy::MENU_OPEN_FOLDER)
                .attach(ui, &open);
            if open.clicked() {
                // No project: the shell turns this into the folder picker.
                output.new_session = true;
            }
        });
        return output;
    }

    let filtered = filter_sessions(rows, filter);
    let list_id = ui.unique_id();
    let list_height = ui.available_height().max(40.0);
    if filtered.is_empty() {
        agent_list(ui, list_id, 0, 1, 0);
    }
    egui::ScrollArea::vertical()
        .max_height(list_height)
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            if filtered.is_empty() {
                ui.add_space(theme.space.s22 + theme.space.s2);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(if rows.is_empty() {
                            "No sessions yet"
                        } else {
                            "No matches"
                        })
                        .size(theme.text.dense)
                        .color(c.text_muted),
                    );
                });
                return;
            }
            let (pinned, rest) = split_pinned(&filtered);
            let (active, earlier) = split_active_earlier(&rest);
            let mut entries: Vec<ListEntry> = Vec::with_capacity(filtered.len() + 3);
            if !pinned.is_empty() {
                entries.push(ListEntry::Header("Pinned"));
                entries.extend(pinned.iter().map(ListEntry::Row));
            }
            if !active.is_empty() {
                entries.push(ListEntry::Header("Active"));
                entries.extend(active.iter().map(ListEntry::Row));
            }
            if !earlier.is_empty() {
                entries.push(ListEntry::Header("Earlier"));
                entries.extend(earlier.iter().map(ListEntry::Row));
            }
            let gap = ui.spacing().item_spacing.y;
            let header_text = group_header_height(ui, theme);
            let height_of = |entry: &ListEntry| match entry {
                ListEntry::Header(_) => theme.space.s10 + header_text + gap + theme.space.s4,
                ListEntry::Row(_) => theme.sizes.row + gap,
            };
            // Only the rows in view are built; the rest is one spacer each side.
            let total: f32 = entries.iter().map(height_of).sum();
            let mut y = 0.0;
            let mut built_from = None;
            let mut built_to = 0.0;
            let (mut first_row, mut last_row, mut row_index) = (0usize, 0usize, 0usize);
            for entry in &entries {
                let height = height_of(entry);
                let in_view = y + height >= viewport.min.y - theme.sizes.row
                    && y <= viewport.max.y + theme.sizes.row;
                if matches!(entry, ListEntry::Row(_)) {
                    row_index += 1;
                }
                if in_view {
                    if built_from.is_none() {
                        built_from = Some(y);
                        ui.add_space(y);
                    }
                    match entry {
                        ListEntry::Header(label) => group_header(ui, theme, label),
                        ListEntry::Row(row) => {
                            if first_row == 0 {
                                first_row = row_index;
                            }
                            last_row = row_index;
                            session_row_wrapped(
                                ui,
                                theme,
                                row,
                                selected,
                                session_ui,
                                engines,
                                &mut output,
                            );
                        }
                    }
                    built_to = y + height;
                }
                y += height;
            }
            ui.add_space((total - built_to).max(0.0));
            agent_list(ui, list_id, filtered.len(), first_row, last_row);
        });

    let pass = ui.ctx().cumulative_pass_nr();
    for (id, state) in session_ui.iter_mut() {
        let seen = ui
            .ctx()
            .data(|data| data.get_temp::<u64>(rename_seen_id(*id)));
        if state.rename.is_some() && seen != Some(pass) {
            state.rename = None;
        }
    }
    output
}

fn rename_seen_id(session: SessionId) -> egui::Id {
    egui::Id::unique("forge.sessions.rename_seen").with(session.0)
}

pub fn split_pinned(rows: &[SessionRow]) -> (Vec<SessionRow>, Vec<SessionRow>) {
    let (mut pinned, rest): (Vec<SessionRow>, Vec<SessionRow>) =
        rows.iter().cloned().partition(|row| row.settings.pinned);
    pinned.sort_by_key(|row| std::cmp::Reverse(row.last_active_ms));
    (pinned, rest)
}

fn group_header_height(ui: &Ui, theme: &Theme) -> f32 {
    ui.painter()
        .layout_no_wrap(
            "Active".to_owned(),
            font_medium(theme.text.meta),
            theme.colors.text_muted,
        )
        .size()
        .y
}

fn group_header(ui: &mut Ui, theme: &Theme, label: &str) {
    ui.add_space(theme.space.s10);
    ui.horizontal(|ui| {
        ui.add_space(theme.space.s8);
        ui.label(
            RichText::new(label)
                .font(font_medium(theme.text.meta))
                .color(theme.colors.text_muted),
        );
    });
    ui.add_space(theme.space.s4);
}

#[allow(clippy::too_many_arguments)]
fn session_row_wrapped(
    ui: &mut Ui,
    theme: &Theme,
    row: &SessionRow,
    selected: Option<SessionId>,
    session_ui: &mut HashMap<SessionId, SessionUi>,
    engines: &[EngineInfo],
    output: &mut SessionsOutput,
) {
    ui.horizontal(|ui| {
        let width = ui.available_width().max(80.0);
        session_row(
            ui,
            theme,
            row,
            selected,
            width,
            session_ui.get_mut(&row.session.id),
            engines,
            output,
        );
    });
}

fn status_dot(status: SessionStatus) -> StateDot {
    match status {
        SessionStatus::Running => StateDot::Running,
        SessionStatus::PlanWaiting => StateDot::Waiting,
        SessionStatus::Idle => StateDot::Idle,
    }
}

#[allow(clippy::too_many_arguments)]
fn session_row(
    ui: &mut Ui,
    theme: &Theme,
    row: &SessionRow,
    selected: Option<SessionId>,
    width: f32,
    session_ui: Option<&mut SessionUi>,
    engines: &[EngineInfo],
    output: &mut SessionsOutput,
) {
    let c = theme.colors;
    let is_selected = selected == Some(row.session.id);
    let height = theme.sizes.row;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if is_selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.selected);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
    }

    let menu_rect =
        egui::Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), vec2(20.0, 22.0));
    let menu_response = ui.interact(
        menu_rect,
        ui.scope_id().with(("session-menu", row.session.id)),
        Sense::click(),
    );
    let pin_rect = menu_rect.translate(vec2(-22.0, 0.0));
    let pin_response = ui.interact(
        pin_rect,
        ui.scope_id().with(("session-pin", row.session.id)),
        Sense::click(),
    );
    let show_menu_button = response.hovered() || menu_response.hovered() || pin_response.hovered();
    let pinned = row.settings.pinned;
    let id_tail = row.session.id.0;
    let pin_label = if pinned { "Unpin" } else { "Pin to top" };
    AgentControl::button(format!("session.pin:{id_tail}"), pin_label)
        .action("session.pin")
        .attach(ui, &pin_response);
    if pin_response.clicked() {
        output.menu.pin = Some((row.session.id, !pinned));
    }
    if response.has_focus()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::P))
    {
        output.menu.pin = Some((row.session.id, !pinned));
    }
    AgentControl::row(format!("session.row:{id_tail}"), row.session.title.as_str())
        .selected(is_selected)
        .attach(ui, &response);
    AgentControl::button(format!("session.menu:{id_tail}"), "Session menu")
        .attach(ui, &menu_response);

    let mut editing = false;
    if let Some(ui_state) = session_ui
        && let Some(draft) = ui_state.rename.as_mut()
    {
        editing = true;
        let pass = ui.ctx().cumulative_pass_nr();
        ui.ctx()
            .data_mut(|data| data.insert_temp(rename_seen_id(row.session.id), pass));
        let edit_rect = rect.shrink2(vec2(theme.space.s8, 3.0));
        let mut edit_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(edit_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let edit = egui::TextEdit::singleline(draft)
            .frame(egui::Frame::NONE)
            .font(font_regular(theme.text.dense))
            .text_color(c.text)
            .desired_width(f32::INFINITY);
        let edit_response = edit_ui.add(edit);
        AgentControl::text_input(format!("session.rename:{id_tail}"), "Rename session")
            .attach(&edit_ui, &edit_response);
        let focus_id = edit_response.id;
        let first_frame = !ui.data(|d| d.get_temp::<bool>(focus_id).unwrap_or(false));
        if first_frame {
            edit_response.request_focus();
            ui.data_mut(|d| d.insert_temp(focus_id, true));
        }
        // Enter, Tab or a click anywhere else ends the edit by taking focus away: all save.
        let done = edit_response.lost_focus();
        let escape =
            (edit_response.has_focus() || done) && ui.input(|i| i.key_pressed(egui::Key::Escape));
        match resolve_rename(draft, done, escape) {
            RenameResolution::Editing => {}
            resolution => {
                ui.data_mut(|d| d.remove::<bool>(focus_id));
                match resolution {
                    RenameResolution::Commit(title) if title != row.session.title => {
                        output.rename_commit = Some((row.session.id, title));
                    }
                    _ => output.rename_cancel = Some(row.session.id),
                }
            }
        }
    }

    if !editing {
        status_dot(row.status).paint(
            ui.painter(),
            rect.left_center() + vec2(theme.space.s8 + theme.sizes.chip_dot_large / 2.0, 0.0),
            theme,
        );
        let right = match row.status {
            SessionStatus::Running | SessionStatus::PlanWaiting => status_label(row).to_owned(),
            SessionStatus::Idle => {
                relative_time(row.last_active_ms.max(0) as u64, now_ms().max(0) as u64)
            }
        };
        let meta_font = font_regular(theme.text.meta);
        let right_inset = if show_menu_button {
            54.0
        } else if pinned {
            28.0
        } else {
            8.0
        };
        let meta_right = rect.right() - right_inset;
        let meta_width = ui
            .painter()
            .layout_no_wrap(right.clone(), meta_font.clone(), c.text_muted)
            .size()
            .x;
        let title_left = rect.left() + theme.space.s8 * 2.0 + theme.sizes.chip_dot_large;
        let title_width = meta_right - meta_width - theme.space.s8 - title_left;
        let elided = crate::elide::paint_left(
            ui.painter(),
            egui::pos2(title_left, rect.center().y),
            shown_title(&row.session.title),
            if is_selected {
                font_medium(theme.text.card_title)
            } else {
                font_regular(theme.text.card_title)
            },
            if is_selected { c.text } else { c.text_2 },
            title_width,
        );
        if elided {
            response.clone().on_hover_text(&row.session.title);
        }
        ui.painter().text(
            egui::pos2(meta_right, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            right,
            meta_font,
            if row.status == SessionStatus::PlanWaiting {
                c.warn
            } else if row.status == SessionStatus::Running {
                c.text_2
            } else {
                c.text_muted
            },
        );
        if show_menu_button || pinned {
            let at = if show_menu_button {
                pin_rect.center()
            } else {
                menu_rect.center()
            };
            let ink = if pin_response.hovered() {
                c.text
            } else if pinned && !show_menu_button {
                c.text_2
            } else {
                c.text_muted
            };
            if show_menu_button && pin_response.hovered() {
                ui.painter().rect_filled(
                    pin_rect.shrink2(vec2(0.0, 1.0)),
                    CornerRadius::same(theme.radii.r7),
                    c.hover_strong,
                );
            }
            crate::icons::PIN.paint(ui, egui::Rect::from_center_size(at, vec2(12.0, 12.0)), ink);
        }
        if show_menu_button {
            ui.painter().text(
                menu_rect.center(),
                egui::Align2::CENTER_CENTER,
                "\u{22ef}",
                egui::FontId::monospace(theme.text.base),
                if menu_response.hovered() {
                    c.text
                } else {
                    c.text_muted
                },
            );
        }
    }

    if show_menu_button {
        pin_response.clone().on_hover_text(pin_label);
    }
    if response.clicked() && !menu_response.clicked() && !pin_response.clicked() {
        output.select = Some(row.session.id);
    }

    let frame = popup_frame(theme);
    egui::Popup::menu(&menu_response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(4.0)
        .frame(frame)
        .style(menu_rows(theme))
        .width(190.0)
        .show_solid(&menu_response.ctx, |ui| {
            session_menu_contents(ui, theme, row, engines, &mut output.menu)
        });
    egui::Popup::context_menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(popup_frame(theme))
        .style(menu_rows(theme))
        .width(190.0)
        .show_solid(&response.ctx, |ui| {
            session_menu_contents(ui, theme, row, engines, &mut output.menu)
        });
}

pub(crate) fn popup_frame(theme: &Theme) -> Frame {
    Frame::new()
        .fill(theme.colors.surface_2)
        .stroke(Stroke::new(1.0, theme.colors.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::same(theme.space.s6 as i8))
        .shadow(egui::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: theme.colors.shadow,
        })
}

pub(crate) fn menu_rows(theme: &Theme) -> impl Fn(&mut egui::Style) + Send + Sync + 'static {
    let row = theme.sizes.seg_item + theme.space.s2;
    let pad = vec2(theme.space.s8, theme.space.s4);
    let gap = theme.space.s2;
    move |style: &mut egui::Style| {
        egui::containers::menu::menu_style(style);
        style.spacing.button_padding = pad;
        style.spacing.interact_size.y = row;
        style.spacing.item_spacing.y = gap;
    }
}

fn menu_label(text: &str, theme: &Theme, color: Color32) -> RichText {
    RichText::new(text)
        .font(font_regular(theme.text.dense))
        .color(color)
}

pub(crate) fn shown_title(title: &str) -> &str {
    if title.trim().is_empty() {
        "Untitled session"
    } else {
        title
    }
}

/// Contents of the session menu, shared by the sidebar row and the composer button.
pub fn session_menu_contents(
    ui: &mut Ui,
    theme: &Theme,
    row: &SessionRow,
    engines: &[EngineInfo],
    output: &mut SessionMenuOutput,
) {
    let c = theme.colors;
    let id_tail = row.session.id.0;
    let rename = ui.button(menu_label("Rename\u{2026}", theme, c.text_2));
    AgentControl::menu_item(format!("session.menu.rename:{id_tail}"), "Rename\u{2026}")
        .attach(ui, &rename);
    if rename.clicked() {
        output.rename = Some(row.session.id);
        egui::Popup::close_all(ui.ctx());
    }

    let pin_text = if row.settings.pinned {
        "Unpin"
    } else {
        "Pin to top"
    };
    let pin = ui.button(menu_label(pin_text, theme, c.text_2));
    AgentControl::menu_item(format!("session.menu.pin:{id_tail}"), pin_text)
        .action("session.pin")
        .attach(ui, &pin);
    if pin.clicked() {
        output.pin = Some((row.session.id, !row.settings.pinned));
        egui::Popup::close_all(ui.ctx());
    }

    let engine = engines.iter().find(|info| info.kind == row.settings.engine);
    let menu_ctx = ui.ctx().clone();
    let ask = crate::kit::without_fade(&menu_ctx, || {
        ui.menu_button(menu_label("Ask model", theme, c.text_2), |ui| {
            let default = ui.button(menu_label("Default", theme, c.text_2));
            AgentControl::menu_item(format!("session.menu.ask_default:{id_tail}"), "Default")
                .attach(ui, &default);
            if default.clicked() {
                output.ask_model = Some((row.session.id, None));
                egui::Popup::close_all(ui.ctx());
            }
            if let Some(engine) = engine {
                let models = engine
                    .model_choices
                    .iter()
                    .filter_map(|choice| match choice {
                        ModelChoice::Model { model } => Some(model),
                        _ => None,
                    })
                    .enumerate();
                for (index, model) in models {
                    let item = ui.button(menu_label(model.as_str(), theme, c.text_2));
                    AgentControl::menu_item(
                        format!("session.menu.ask_model_{index}:{id_tail}"),
                        model.as_str(),
                    )
                    .attach(ui, &item);
                    if item.clicked() {
                        output.ask_model = Some((row.session.id, Some(model.clone())));
                        egui::Popup::close_all(ui.ctx());
                    }
                }
            }
        })
    });
    AgentControl::menu_item(format!("session.menu.ask_model:{id_tail}"), "Ask model")
        .attach(ui, &ask.response);

    let idle = crate::kit::without_fade(&menu_ctx, || {
        ui.menu_button(menu_label("Idle timeout", theme, c.text_2), |ui| {
            for (label, seconds) in [("10 min", 600u32), ("30 min", 1800), ("1 h", 3600)] {
                let item = ui.button(menu_label(label, theme, c.text_2));
                AgentControl::menu_item(format!("session.menu.idle_{seconds}:{id_tail}"), label)
                    .attach(ui, &item);
                if item.clicked() {
                    output.idle_timeout = Some((row.session.id, seconds));
                    egui::Popup::close_all(ui.ctx());
                }
            }
        })
    });
    AgentControl::menu_item(format!("session.menu.idle:{id_tail}"), "Idle timeout")
        .attach(ui, &idle.response);

    let delete = ui.button(menu_label("Delete session\u{2026}", theme, c.text_2));
    AgentControl::menu_item(
        format!("session.menu.delete:{id_tail}"),
        "Delete session\u{2026}",
    )
    .action("session.delete")
    .protected()
    .attach(ui, &delete);
    if delete.clicked() {
        output.delete = Some(row.session.id);
        egui::Popup::close_all(ui.ctx());
    }
}
