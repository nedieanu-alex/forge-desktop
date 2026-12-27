//! The 26 px status bar on the window colour: branch, running count and daemon link state; Terminal and version.

use egui::{CursorIcon, RichText, Sense, Ui};

use crate::agent::port::PortConnection;
use crate::agent::state::{AgentState, running_count_including_heads};
use crate::drive::AgentControl;
use crate::index_chip::{IndexAction, show_index_chip};
use crate::theme::{Theme, font_regular};

#[derive(Default)]
pub struct StatusOutput {
    pub index: Option<IndexAction>,
    pub terminal_clicked: bool,
}

pub fn show_status_bar(
    ui: &mut Ui,
    theme: &Theme,
    state: Option<&AgentState>,
    sample: bool,
    remote: Option<&str>,
    force_index_popup: bool,
    terminal: Option<bool>,
) -> StatusOutput {
    let c = theme.colors;
    let mut output = StatusOutput::default();
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(theme.space.s16, 0.0);
        ui.add_space(theme.space.s14);
        if let Some(state) = state {
            if let Some(branch) = &state.branch {
                ui.label(
                    RichText::new(branch)
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
            }
            let running = running_count_including_heads(state);
            if running > 0 {
                ui.label(
                    RichText::new(format!("{running} running"))
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
            }
            let elsewhere = state
                .activity
                .running_elsewhere(state.project.as_ref().map(|project| project.id));
            if elsewhere > 0 {
                ui.label(
                    RichText::new(format!("{elsewhere} running in other projects"))
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
            }
            if matches!(state.connection, PortConnection::Failed { .. }) && !sample {
                ui.label(
                    RichText::new("Daemon failed")
                        .font(font_regular(theme.text.meta))
                        .color(c.error),
                );
            } else {
                output.index = show_index_chip(
                    ui,
                    theme,
                    &state.index,
                    state.project.as_ref().map(|project| project.id),
                    force_index_popup,
                );
            }
        } else if sample {
            ui.label(
                RichText::new("main")
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(theme.space.s14);
            ui.label(
                RichText::new(concat!("Forge ", env!("CARGO_PKG_VERSION")))
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
            if let Some(text) = remote {
                ui.label(
                    RichText::new(text)
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
            }
            match terminal {
                Some(visible) => {
                    let response = ui
                        .add(
                            egui::Label::new(
                                RichText::new("Terminal")
                                    .font(font_regular(theme.text.meta))
                                    .color(if visible { c.text } else { c.text_muted }),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    AgentControl::button("status.terminal", "Terminal")
                        .selected(visible)
                        .attach(ui, &response);
                    output.terminal_clicked = response.clicked();
                }
                None => {
                    ui.label(
                        RichText::new("Terminal")
                            .font(font_regular(theme.text.meta))
                            .color(c.text_disabled),
                    );
                }
            }
        });
    });
    output
}
