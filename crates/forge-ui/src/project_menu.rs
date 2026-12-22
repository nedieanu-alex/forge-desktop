use crate::kit::PopupSolid;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::epaint::Shadow;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    CornerRadius, CursorIcon, Frame, Galley, Margin, Popup, PopupCloseBehavior, Rect, Response,
    Role, Sense, Stroke, Ui, WidgetInfo, vec2,
};

use crate::copy;
use crate::drive::AgentControl;
use crate::project_activity::ProjectBadge;
use crate::theme::{Theme, font_regular, font_semibold};

/// Total popup width: the card is 340 px minus 16 px of page padding on each side.
const MENU_WIDTH: f32 = 308.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemState {
    Active,
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Header(&'static str),
    Item {
        label: &'static str,
        hint: Option<&'static str>,
        state: ItemState,
    },
    Divider,
}

pub const ENTRIES: &[Entry] = &[
    Entry::Header(copy::MENU_HEADER),
    Entry::Item {
        label: copy::PROJECT_NONE,
        hint: Some(copy::PROJECT_NONE_HINT),
        state: ItemState::Active,
    },
    Entry::Divider,
    Entry::Item {
        label: copy::MENU_OPEN_FOLDER,
        hint: None,
        state: ItemState::Enabled,
    },
    Entry::Item {
        label: copy::MENU_CLONE,
        hint: None,
        state: ItemState::Disabled,
    },
    Entry::Item {
        label: copy::MENU_NEW_PROJECT,
        hint: Some(copy::MENU_NEW_PROJECT_HINT),
        state: ItemState::Disabled,
    },
    Entry::Divider,
    Entry::Item {
        label: copy::MENU_LINK_SEO,
        hint: None,
        state: ItemState::Enabled,
    },
];

static OPEN_FOLDER_CLICKED: AtomicBool = AtomicBool::new(false);
static LINK_SEO_CLICKED: AtomicBool = AtomicBool::new(false);

pub const MAX_RECENT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentProject {
    pub name: String,
    pub root: std::path::PathBuf,
    pub active: bool,
    pub badge: ProjectBadge,
}

fn pick_id() -> egui::Id {
    egui::Id::unique("forge-project-menu-pick")
}

pub fn take_project_pick(ctx: &egui::Context) -> Option<std::path::PathBuf> {
    ctx.data_mut(|data| data.remove_temp::<std::path::PathBuf>(pick_id()))
}

pub fn root_hint(root: &std::path::Path) -> String {
    const MAX: usize = 28;
    let full = root.display().to_string();
    let count = full.chars().count();
    if count <= MAX {
        return full;
    }
    let tail: String = full.chars().skip(count - (MAX - 1)).collect();
    format!("\u{2026}{tail}")
}

pub fn take_open_folder_click(_ctx: &egui::Context) -> bool {
    OPEN_FOLDER_CLICKED.swap(false, Ordering::SeqCst)
}

pub fn take_link_seo_click(_ctx: &egui::Context) -> bool {
    LINK_SEO_CLICKED.swap(false, Ordering::SeqCst)
}

pub fn is_open(button: &Response) -> bool {
    Popup::is_id_open(&button.ctx, Popup::default_response_id(button))
}

pub fn show(button: &Response, theme: &Theme, recent: &[RecentProject]) {
    let c = theme.colors;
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
    let mut close = false;
    Popup::menu(button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(frame)
        .width(MENU_WIDTH)
        .show_solid(&button.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(MENU_WIDTH - 2.0 * (theme.space.s6 + 1.0));
            let any_active = recent.iter().any(|project| project.active);
            let any_badge = recent
                .iter()
                .take(MAX_RECENT)
                .any(|project| project.badge.is_some());
            for (index, entry) in ENTRIES.iter().enumerate() {
                match *entry {
                    Entry::Header(text) => {
                        header(ui, theme, text);
                        for (slot, project) in recent.iter().take(MAX_RECENT).enumerate() {
                            let hint = root_hint(&project.root);
                            let state = if project.active {
                                ItemState::Active
                            } else {
                                ItemState::Enabled
                            };
                            let id = format!("project.menu.recent:{slot}");
                            let response = item(
                                ui,
                                theme,
                                &id,
                                &project.name,
                                Some(&hint),
                                state,
                                RowDot {
                                    badge: project.badge,
                                    slot: any_badge,
                                },
                            );
                            let response = response.on_hover_text(format!(
                                "{}\n{}",
                                project.name,
                                project.root.display()
                            ));
                            if response.clicked() {
                                if !project.active {
                                    let root = project.root.clone();
                                    ui.ctx().data_mut(|data| data.insert_temp(pick_id(), root));
                                }
                                close = true;
                            }
                        }
                    }
                    Entry::Divider => divider(ui, theme),
                    Entry::Item { label, hint, .. } if index == 1 && any_active => {
                        item(
                            ui,
                            theme,
                            entry_id(label),
                            label,
                            hint,
                            ItemState::Disabled,
                            RowDot::default(),
                        );
                    }
                    Entry::Item { label, hint, state } => {
                        let row = item(
                            ui,
                            theme,
                            entry_id(label),
                            label,
                            hint,
                            state,
                            RowDot::default(),
                        );
                        if row.clicked() {
                            if label == copy::MENU_OPEN_FOLDER && state == ItemState::Enabled {
                                OPEN_FOLDER_CLICKED.store(true, Ordering::SeqCst);
                            }
                            if label == copy::MENU_LINK_SEO && state == ItemState::Enabled {
                                LINK_SEO_CLICKED.store(true, Ordering::SeqCst);
                            }
                            close = true;
                        }
                    }
                }
            }
        });
    if close {
        Popup::close_id(&button.ctx, Popup::default_response_id(button));
    }
}

fn galley(ui: &Ui, text: &str, font: egui::FontId, color: egui::Color32) -> Arc<Galley> {
    ui.painter().layout_no_wrap(text.to_owned(), font, color)
}

fn header(ui: &mut Ui, theme: &Theme, text: &str) {
    let c = theme.colors;
    let size = theme.text.micro;
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font_semibold(size),
            color: c.text_muted,
            extra_letter_spacing: size * 0.07,
            ..Default::default()
        },
    );
    let g = ui.painter().layout_job(job);
    let height = 6.0 + (size * theme.text.line).round() + 4.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left() + 10.0, rect.top() + 6.0);
        ui.painter().galley(pos, g, c.text_muted);
    }
}

fn divider(ui: &mut Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), 1.0 + 2.0 * theme.space.s6),
        Sense::hover(),
    );
    if ui.is_rect_visible(rect) {
        let line = Rect::from_min_max(
            egui::pos2(rect.left() + theme.space.s4, rect.top() + theme.space.s6),
            egui::pos2(
                rect.right() - theme.space.s4,
                rect.top() + theme.space.s6 + 1.0,
            ),
        );
        ui.painter()
            .rect_filled(line, 0.0, theme.colors.border_strong);
    }
}

fn entry_id(label: &str) -> &'static str {
    match label {
        copy::PROJECT_NONE => "project.menu.none",
        copy::MENU_OPEN_FOLDER => "project.menu.open_folder",
        copy::MENU_CLONE => "project.menu.clone",
        copy::MENU_NEW_PROJECT => "project.menu.new",
        copy::MENU_LINK_SEO => "project.menu.link_seo",
        _ => "project.menu.item",
    }
}

/// The dot of a project row. `slot` keeps the names of all rows aligned while any row has one.
#[derive(Clone, Copy, Default)]
struct RowDot {
    badge: ProjectBadge,
    slot: bool,
}

fn dot_slot(theme: &Theme) -> f32 {
    theme.sizes.chip_dot + 6.0
}

fn elided(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width.max(0.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

fn item(
    ui: &mut Ui,
    theme: &Theme,
    agent_id: &str,
    label: &str,
    hint: Option<&str>,
    state: ItemState,
    dot: RowDot,
) -> Response {
    let c = theme.colors;
    let t = theme.text;
    let height = (t.dense * t.line + 2.0 * 7.0).round();
    let enabled = state != ItemState::Disabled;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    let described = dot.badge.label(label);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, described.as_str()));
    let reason = if label == copy::PROJECT_NONE {
        "a project is open"
    } else {
        "not built yet"
    };
    AgentControl::menu_item(agent_id, &described)
        .enabled(enabled, reason)
        .selected(state == ItemState::Active)
        .protected()
        .attach(ui, &response);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let (bg, fg, hint_color) = item_colors(&c, state, response.hovered());
    let painter = ui.painter();
    if let Some(bg) = bg {
        painter.rect_filled(rect, CornerRadius::same(theme.radii.r8), bg);
    }
    let hint_galley = hint.map(|hint| galley(ui, hint, font_regular(t.micro), hint_color));
    let lead = if dot.slot { dot_slot(theme) } else { 0.0 };
    let hint_room = hint_galley.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let label_room = rect.width() - 20.0 - lead - hint_room;
    let label_galley = elided(ui, label, font_regular(t.dense), fg, label_room);
    let pos = egui::pos2(
        rect.left() + 10.0 + lead,
        rect.center().y - label_galley.size().y / 2.0,
    );
    ui.painter().galley(pos, label_galley, fg);
    if let Some(color) = dot.badge.color(&c) {
        let center = egui::pos2(
            rect.left() + 10.0 + theme.sizes.chip_dot / 2.0,
            rect.center().y,
        );
        ui.painter()
            .circle_filled(center, theme.sizes.chip_dot / 2.0, color);
    }
    if let Some(g) = hint_galley {
        let pos = egui::pos2(
            rect.right() - 10.0 - g.size().x,
            rect.center().y - g.size().y / 2.0,
        );
        ui.painter().galley(pos, g, hint_color);
    }

    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Row colours as (background, label, hint). The hint is `text_muted` in every live
/// state.
fn item_colors(
    c: &crate::theme::Colors,
    state: ItemState,
    hovered: bool,
) -> (Option<egui::Color32>, egui::Color32, egui::Color32) {
    match state {
        ItemState::Active => (Some(c.border_strong), c.text_strong, c.text_muted),
        ItemState::Enabled if hovered => (Some(c.hover_strong), c.text_strong, c.text_muted),
        ItemState::Enabled => (None, c.text_2, c.text_muted),
        ItemState::Disabled => (None, c.text_disabled, c.text_disabled),
    }
}
