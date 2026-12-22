//! The CodeGraph install dialog: version, source, size, destination picker, system-drive
//! warning with explicit confirm, progress and error. Nothing here downloads: the dialog only collects
//! confirmation, and the daemon installs only when Install is clicked.

use std::path::{Path, PathBuf};

use egui::{Align2, CornerRadius, Frame, Margin, RichText, Stroke, Ui, vec2};

use forge_core::index::InstallPlan;

use crate::drive::AgentControl;
use crate::settings::kit::{Push, Tone};
use crate::theme::{Theme, font_regular, font_semibold};

/// Local surface state of the install dialog. The daemon stays the truth for the install
/// itself; this is only what the user has typed or confirmed so far.
#[derive(Clone, Debug, Default)]
pub struct InstallDialog {
    pub dest: Option<PathBuf>,
    pub plan: Option<InstallPlan>,
    pub c_confirmed: bool,
    pub installing: bool,
    pub error: Option<String>,
}

pub fn dest_needs_c_confirm(dest: &Path) -> bool {
    forge_paths::resolve::is_on_system_drive(dest)
}

/// The Install button's enabled state: a folder is chosen, its plan arrived, and a
/// system-drive destination is explicitly confirmed. Pure so the rule is testable.
pub fn install_ready(dialog: &InstallDialog) -> bool {
    if dialog.installing {
        return false;
    }
    let Some(dest) = &dialog.dest else {
        return false;
    };
    if dialog.plan.is_none() {
        return false;
    }
    if dest_needs_c_confirm(dest) && !dialog.c_confirmed {
        return false;
    }
    true
}

fn install_blocked(dialog: &InstallDialog) -> &'static str {
    if dialog.installing {
        "installing"
    } else if dialog.dest.is_none() {
        "choose a folder first"
    } else if dialog.plan.is_none() {
        "waiting for the download plan"
    } else {
        "confirm the system drive first"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallAction {
    Pending,
    PickFolder,
    /// The user confirmed; the shell sends `IndexCall::Install` with these values.
    Install {
        dest: PathBuf,
        /// Version the user was shown; the daemon rejects a mismatch with its pin.
        version: String,
        c_confirmed: bool,
    },
    Cancel,
}

fn row(ui: &mut Ui, theme: &Theme, label: &str, value: &str) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .font(font_regular(theme.text.meta))
                .color(c.text_muted),
        );
        ui.label(
            RichText::new(value)
                .font(font_regular(theme.text.dense))
                .color(c.text_2),
        );
    });
}

pub fn size_mb(size: u64) -> String {
    format!("{} MB", size.div_ceil(1024 * 1024))
}

/// The centred install dialog. Draws every frame while open, like the rewind dialog.
#[allow(deprecated)]
pub fn show_install_dialog(
    ui: &mut Ui,
    theme: &Theme,
    dialog: &mut InstallDialog,
) -> InstallAction {
    let c = theme.colors;
    let mut action = InstallAction::Pending;
    let screen = ui.ctx().input(|i| i.viewport_rect());
    crate::kit::popup_area(egui::Id::new(("index_install_dialog", "dim")))
        .sense(egui::Sense::hover())
        .show(ui.ctx(), |ui| {
            ui.painter().rect_filled(screen, 0, c.shadow);
            // Takes the pointer, so the window behind the dialog does not react.
            ui.interact(
                screen,
                ui.id().with("block-input"),
                egui::Sense::click_and_drag(),
            );
        });
    crate::kit::popup_area(egui::Id::new("index_install_dialog"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r12))
                .inner_margin(Margin::same(theme.space.s18 as i8))
                .show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.label(
                        RichText::new("Install CodeGraph")
                            .font(font_semibold(theme.text.base))
                            .color(c.text),
                    );
                    ui.add_space(theme.space.s4);
                    ui.label(
                        RichText::new(
                            "CodeGraph builds the local code index. It is MIT-licensed and \
                             downloads once, from GitHub, only because you asked.",
                        )
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                    );
                    ui.add_space(theme.space.s8);

                    let version = dialog
                        .plan
                        .as_ref()
                        .map(|plan| plan.version.clone())
                        .unwrap_or_else(|| "1.6.7".to_owned());
                    row(ui, theme, "Version", &format!("{version} · MIT licence"));
                    if let Some(plan) = &dialog.plan {
                        row(ui, theme, "Download", &size_mb(plan.size));
                        row(ui, theme, "Source", &plan.url);
                    } else {
                        row(ui, theme, "Download", "…");
                    }
                    ui.add_space(theme.space.s4);

                    let dest_text = dialog
                        .dest
                        .as_ref()
                        .map(|dest| dest.display().to_string())
                        .unwrap_or_else(|| "No folder chosen".to_owned());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Install into")
                                .font(font_regular(theme.text.meta))
                                .color(c.text_muted),
                        );
                        ui.label(
                            RichText::new(dest_text)
                                .font(font_regular(theme.text.dense))
                                .color(if dialog.dest.is_some() {
                                    c.text_2
                                } else {
                                    c.text_disabled
                                }),
                        );
                    });
                    ui.add_space(theme.space.s2);
                    let pick = ui.add_enabled(
                        !dialog.installing,
                        egui::Button::new(
                            RichText::new("Choose folder…")
                                .font(font_regular(theme.text.dense))
                                .color(c.text_2),
                        )
                        .fill(c.surface)
                        .stroke(Stroke::new(1.0, c.border))
                        .corner_radius(CornerRadius::same(theme.radii.r8)),
                    );
                    AgentControl::button("index.install.pick_folder", "Choose folder…")
                        .enabled(!dialog.installing, "installing")
                        .protected()
                        .attach(ui, &pick);
                    if pick.clicked() {
                        action = InstallAction::PickFolder;
                    }

                    if let Some(dest) = &dialog.dest
                        && dest_needs_c_confirm(dest)
                    {
                        ui.add_space(theme.space.s8);
                        ui.label(
                            RichText::new(
                                "This folder is on the system drive (C:). Forge keeps tools \
                                 out of C: unless you choose it.",
                            )
                            .font(font_regular(theme.text.dense))
                            .color(c.warn),
                        );
                        ui.add_space(theme.space.s2);
                        let mut confirmed = dialog.c_confirmed;
                        let system_drive = ui.add_enabled(
                            !dialog.installing,
                            egui::Checkbox::new(
                                &mut confirmed,
                                RichText::new("I choose to install on the system drive")
                                    .font(font_regular(theme.text.dense))
                                    .color(c.text_2),
                            ),
                        );
                        AgentControl::checkbox(
                            "index.install.system_drive",
                            "I choose to install on the system drive",
                        )
                        .enabled(!dialog.installing, "installing")
                        .protected()
                        .attach(ui, &system_drive);
                        dialog.c_confirmed = confirmed;
                    }

                    if dialog.installing {
                        ui.add_space(theme.space.s8);
                        ui.add(
                            egui::ProgressBar::new(0.0).animate(true).text(
                                RichText::new("Downloading and installing…")
                                    .font(font_regular(theme.text.meta))
                                    .color(c.text_muted),
                            ),
                        );
                    }
                    if let Some(error) = &dialog.error {
                        ui.add_space(theme.space.s8);
                        ui.label(
                            RichText::new(error)
                                .font(font_regular(theme.text.dense))
                                .color(c.error),
                        );
                    }

                    ui.add_space(theme.space.s16);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let ready = install_ready(dialog);
                            let install =
                                ui.add_enabled(ready, Push::new(theme, "Install", Tone::Primary));
                            AgentControl::button("index.install.confirm", "Install")
                                .enabled(ready, install_blocked(dialog))
                                .protected()
                                .attach(ui, &install);
                            if install.clicked()
                                && let Some(dest) = &dialog.dest
                            {
                                action = InstallAction::Install {
                                    dest: dest.clone(),
                                    version,
                                    c_confirmed: dialog.c_confirmed,
                                };
                            }
                            let cancel = ui.add_enabled(
                                !dialog.installing,
                                Push::new(theme, "Cancel", Tone::Plain),
                            );
                            AgentControl::button("index.install.cancel", "Cancel")
                                .enabled(!dialog.installing, "installing")
                                .attach(ui, &cancel);
                            if cancel.clicked() {
                                action = InstallAction::Cancel;
                            }
                        });
                    });
                });
        });
    if !dialog.installing && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        action = InstallAction::Cancel;
    }
    action
}
