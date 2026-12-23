use egui::{CornerRadius, CursorIcon, Rect, RichText, Sense, Ui, pos2, vec2};
use forge_core::ipc_repo::BranchList;

use crate::drive::AgentControl;
use crate::drive::mark::{agent_list, scroll_bars};
use crate::icons;
use crate::kit::{Btn, TextBox, interaction, state_fill};
use crate::theme::{Theme, font_medium, font_regular};

const ROWS_SHOWN: f32 = 8.0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchPopupState {
    pub open: bool,
    pub filter: String,
    pub create: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchAction {
    Switch(String),
    Create(String),
    Close,
}

/// Draw the inline branch picker. It is a panel section rather than a modal so the canvas
/// empty/refusal banner can stay visible underneath it.
pub fn show_branch_popup(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut BranchPopupState,
    branches: Option<&BranchList>,
) -> Vec<BranchAction> {
    let mut actions = Vec::new();
    egui::Frame::new()
        .fill(theme.colors.panel)
        .stroke(egui::Stroke::new(1.0, theme.colors.border_strong))
        .corner_radius(theme.radii.r8)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s6;
            ui.horizontal(|ui| {
                ui.set_height(theme.sizes.small_btn);
                ui.label(
                    RichText::new("Branches")
                        .font(font_medium(theme.text.dense))
                        .color(theme.colors.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if Btn::new("scm.branch.close", "Close branches")
                        .icon(icons::CLOSE)
                        .quiet()
                        .small()
                        .width(theme.sizes.small_btn)
                        .clicked(ui, theme)
                    {
                        actions.push(BranchAction::Close);
                    }
                });
            });
            TextBox::new("scm.branch.filter", "Filter branches")
                .hint("Filter branches")
                .show(ui, theme, &mut state.filter);
            if let Some(branches) = branches {
                let filter = state.filter.to_lowercase();
                let shown: Vec<(usize, &str)> = branches
                    .branches
                    .iter()
                    .map(String::as_str)
                    .enumerate()
                    .filter(|(_, name)| filter.is_empty() || name.to_lowercase().contains(&filter))
                    .collect();
                let row_h = theme.text.dense * theme.text.line + theme.space.s8;
                let area = ui
                    .scope(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        egui::ScrollArea::vertical()
                            .id_salt("scm.branch.list")
                            .max_height(row_h * ROWS_SHOWN)
                            .auto_shrink([false, true])
                            .show_rows(ui, row_h, shown.len(), |ui, range| {
                                agent_list(
                                    ui,
                                    ui.unique_id(),
                                    shown.len(),
                                    range.start + 1,
                                    range.end.min(shown.len()),
                                );
                                for (index, name) in &shown[range] {
                                    let current = branches.current.as_deref() == Some(*name);
                                    if branch_row(ui, theme, row_h, *index, name, current)
                                        && !current
                                    {
                                        actions.push(BranchAction::Switch((*name).to_owned()));
                                    }
                                }
                            })
                    })
                    .inner;
                scroll_bars(ui, area.id);
            } else {
                ui.label(
                    RichText::new("Loading branches…")
                        .font(font_regular(theme.text.dense))
                        .color(theme.colors.text_muted),
                );
            }
            ui.add_space(theme.space.s4);
            ui.label(
                RichText::new("Create branch from here")
                    .color(theme.colors.text_muted)
                    .size(theme.text.meta),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s6;
                let unnamed = state.create.trim().is_empty();
                let create = Btn::new("scm.branch.new", "Create")
                    .action("repo.branch.create")
                    .off(unnamed.then_some("type a branch name first"));
                let room = ui.available_width() - create.natural_width(ui, theme) - theme.space.s6;
                TextBox::new("scm.branch.name", "New branch name")
                    .hint("branch-name")
                    .width(room.max(0.0))
                    .show(ui, theme, &mut state.create);
                if create.clicked(ui, theme) {
                    actions.push(BranchAction::Create(state.create.trim().to_owned()));
                }
            });
        });
    actions
}

fn branch_row(
    ui: &mut Ui,
    theme: &Theme,
    row_h: f32,
    index: usize,
    name: &str,
    current: bool,
) -> bool {
    let c = theme.colors;
    let (cell, item) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
    let state = interaction(&item);
    let fill = if current {
        c.selected
    } else {
        state_fill(theme, Some(state), egui::Color32::TRANSPARENT)
    };
    ui.painter()
        .rect_filled(cell, CornerRadius::same(theme.radii.r7), fill);
    let ink = if current || item.hovered() {
        c.text_strong
    } else {
        c.text_2
    };
    let mut right = cell.right() - theme.space.s8;
    if current {
        let side = theme.sizes.icon_small;
        right -= side;
        icons::CHECK.paint(
            ui,
            Rect::from_min_size(pos2(right, cell.center().y - side / 2.0), vec2(side, side)),
            c.text_muted,
        );
        right -= theme.space.s6;
    }
    let left = cell.left() + theme.space.s8;
    crate::elide::paint_left(
        ui.painter(),
        pos2(left, cell.center().y),
        name,
        font_regular(theme.text.dense),
        ink,
        (right - left).max(0.0),
    );
    AgentControl::menu_item(format!("scm.branch:{index}"), name)
        .action("repo.branch.switch")
        .selected(current)
        .attach(ui, &item);
    item.on_hover_cursor(CursorIcon::PointingHand).clicked()
}
