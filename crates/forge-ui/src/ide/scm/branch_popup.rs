use egui::{RichText, Ui};
use forge_core::ipc_repo::BranchList;

use crate::drive::AgentControl;
use crate::theme::Theme;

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
        .fill(theme.colors.surface)
        .stroke(egui::Stroke::new(1.0, theme.colors.border_strong))
        .corner_radius(theme.radii.r8)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Branches")
                        .color(theme.colors.text)
                        .size(theme.text.small),
                );
                let close = ui.small_button("×");
                AgentControl::button("scm.branch.close", "Close branches").attach(ui, &close);
                if close.clicked() {
                    actions.push(BranchAction::Close);
                }
            });
            let filter_edit = ui.add(
                egui::TextEdit::singleline(&mut state.filter)
                    .hint_text("Filter branches")
                    .desired_width(f32::INFINITY),
            );
            AgentControl::text_input("scm.branch.filter", "Filter branches")
                .attach(ui, &filter_edit);
            if let Some(branches) = branches {
                let filter = state.filter.to_lowercase();
                for (index, name) in
                    branches.branches.iter().enumerate().filter(|(_, name)| {
                        filter.is_empty() || name.to_lowercase().contains(&filter)
                    })
                {
                    let current = branches.current.as_deref() == Some(name.as_str());
                    let label = if current {
                        format!("● {name}")
                    } else {
                        format!("  {name}")
                    };
                    let item = ui.selectable_label(current, label);
                    AgentControl::menu_item(format!("scm.branch:{index}"), name.as_str())
                        .action("repo.branch.switch")
                        .selected(current)
                        .attach(ui, &item);
                    if item.clicked() && !current {
                        actions.push(BranchAction::Switch(name.clone()));
                    }
                }
            } else {
                ui.label(
                    RichText::new("Loading branches…")
                        .color(theme.colors.text_muted)
                        .size(theme.text.small),
                );
            }
            ui.add_space(theme.space.s4);
            ui.label(
                RichText::new("Create branch from here")
                    .color(theme.colors.text_muted)
                    .size(theme.text.meta),
            );
            ui.horizontal(|ui| {
                let name_edit = ui.add(
                    egui::TextEdit::singleline(&mut state.create)
                        .hint_text("branch-name")
                        .desired_width(120.0),
                );
                AgentControl::text_input("scm.branch.name", "New branch name")
                    .attach(ui, &name_edit);
                let named = !state.create.trim().is_empty();
                let create = ui.add_enabled(named, egui::Button::new("Create"));
                AgentControl::button("scm.branch.new", "Create")
                    .action("repo.branch.create")
                    .enabled(named, "type a branch name first")
                    .attach(ui, &create);
                if create.clicked() {
                    actions.push(BranchAction::Create(state.create.trim().to_owned()));
                }
            });
        });
    actions
}
