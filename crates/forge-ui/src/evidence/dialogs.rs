use std::path::Path;

use egui::{Align, Align2, CornerRadius, Frame, Id, Layout, Margin, RichText, Stroke, Ui, vec2};
use forge_core::ipc_evidence::InstallTool;
use forge_core::surface::evidence::{EVIDENCE_INVESTIGATION_DELETE, EVIDENCE_REA_INSTALL};

use super::run::{TOOL_KEYS, tool_name};
use super::{Do, EvidenceState, cap};
use crate::settings::kit::{self, Btn, Check, Seg, TextBox};
use crate::theme::{Theme, font_regular, font_semibold};

pub const DELETE_TITLE: &str = "Delete this investigation?";
pub const DELETE_BODY: &str = "Its captures, REA results, notes and findings are removed from Forge's evidence folder. Findings you exported to docs stay where they are. This cannot be undone.";
pub const INSTALL_BLURB: &str = "Forge downloads one pinned release, only because you asked, into the folder you choose. Nothing is installed anywhere else.";
pub const SYSTEM_DRIVE_WARN: &str =
    "This folder is on the system drive (C:). Forge keeps tools out of C: unless you choose it.";
pub const SYSTEM_DRIVE_CHECK: &str = "I choose to install on the system drive";
pub const LOCATE_TITLE: &str = "Locate tools";
pub const LOCATE_BODY: &str = "Point Forge at a tool you already have. Forge only runs it when an investigation needs it; it never downloads these.";

pub fn needs_c(dest: &str) -> bool {
    let text = dest.trim();
    !text.is_empty() && forge_paths::resolve::is_on_system_drive(Path::new(text))
}

pub fn show(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    if state.confirm_delete.is_some() {
        delete(ui, state, theme, &mut todo);
        if escape {
            todo.push(Do::DeleteCancel);
        }
    } else if state.install.is_some() {
        install(ui, state, theme, &mut todo);
        if escape {
            todo.push(Do::InstallCancel);
        }
    } else if state.locate.open {
        locate(ui, state, theme, &mut todo);
        if escape {
            todo.push(Do::LocateClose);
        }
    }
    todo
}

#[allow(deprecated)]
fn modal(ui: &Ui, theme: &Theme, id: &'static str, add: impl FnOnce(&mut Ui)) {
    let c = theme.colors;
    crate::backdrop::dim(ui.ctx(), theme, Id::new((id, "dim")), ui.max_rect());
    crate::kit::popup_area(Id::new(id))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r12))
                .shadow(ui.visuals().popup_shadow)
                .inner_margin(Margin::same(theme.space.s18 as i8))
                .show(ui, |ui| {
                    ui.set_width(theme.sizes.palette_width);
                    ui.spacing_mut().item_spacing.y = theme.space.s8;
                    add(ui);
                });
        });
}

fn title(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_semibold(theme.text.base))
            .color(theme.colors.text),
    );
}

fn error_line(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.meta))
            .color(theme.colors.error),
    );
}

fn delete(ui: &mut Ui, state: &EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let name = state
        .confirm_delete
        .and_then(|id| state.investigations.iter().find(|row| row.id == id))
        .map(|row| cap(&row.name, 80))
        .unwrap_or_default();
    let error = state.beside.get("delete").cloned();
    let busy = state.pending_delete();
    modal(ui, theme, "evidence.delete", |ui| {
        title(ui, theme, DELETE_TITLE);
        if !name.is_empty() {
            kit::body(ui, theme, &name);
        }
        kit::muted_sized(ui, theme, DELETE_BODY, theme.text.dense);
        if let Some(message) = &error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("evidence.delete.confirm", "Delete")
                .danger()
                .protected()
                .action(EVIDENCE_INVESTIGATION_DELETE)
                .off(busy.then_some("deleting"))
                .clicked(ui, theme)
            {
                todo.push(Do::DeleteConfirm);
            }
            if Btn::new("evidence.delete.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DeleteCancel);
            }
        });
    });
}

fn install(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let Some(form) = state.install.as_mut() else {
        return;
    };
    let tools = [("rea", "REA"), ("node", "Node")];
    let selected = match form.tool {
        InstallTool::Rea => 0,
        InstallTool::Node => 1,
    };
    let system = needs_c(&form.dest) || form.plan.is_some();
    modal(ui, theme, "evidence.install", |ui| {
        title(ui, theme, &format!("Install {}", tool_name(form.tool)));
        kit::muted_sized(ui, theme, INSTALL_BLURB, theme.text.dense);
        let off = form.installing.then_some("installing");
        if let Some(index) = Seg::new("evidence.install.tool", &tools, Some(selected))
            .off(off)
            .protected()
            .show(ui, theme)
        {
            todo.push(Do::InstallTool(if index == 0 {
                InstallTool::Rea
            } else {
                InstallTool::Node
            }));
        }
        ui.label(
            RichText::new("Install into")
                .font(font_regular(theme.text.meta))
                .color(c.text_muted),
        );
        let before = form.dest.clone();
        let dest = TextBox::new("evidence.install.dest", "Install into")
            .hint("A folder, for example D:\\Tools\\forge")
            .mono(true)
            .off(off)
            .protected()
            .show(ui, theme, &mut form.dest);
        if !form.focused {
            form.focused = true;
            dest.request_focus();
        }
        if form.dest != before {
            form.plan = None;
            form.c_confirmed = false;
            form.error = None;
        }
        if let Some(plan) = &form.plan {
            plan_rows(ui, theme, plan);
        }
        if system {
            ui.label(
                RichText::new(SYSTEM_DRIVE_WARN)
                    .font(font_regular(theme.text.dense))
                    .color(c.warn),
            );
            if Check::new(
                "evidence.install.c_confirm",
                SYSTEM_DRIVE_CHECK,
                form.c_confirmed,
            )
            .protected()
            .off(off)
            .show(ui, theme)
            {
                form.c_confirmed = !form.c_confirmed;
            }
        }
        if form.installing {
            kit::muted_sized(
                ui,
                theme,
                "Downloading and installing\u{2026}",
                theme.text.meta,
            );
        }
        if let Some(message) = &form.error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        let reason = if form.installing {
            Some("installing")
        } else if form.dest.trim().is_empty() {
            Some("choose a folder first")
        } else if system && form.plan.is_some() && !form.c_confirmed {
            Some("confirm the system drive first")
        } else {
            None
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("evidence.install.go", "Install")
                .primary()
                .protected()
                .action(EVIDENCE_REA_INSTALL)
                .off(reason)
                .clicked(ui, theme)
            {
                todo.push(Do::InstallGo);
            }
            if Btn::new("evidence.install.cancel", "Cancel")
                .off(form.installing.then_some("installing"))
                .clicked(ui, theme)
            {
                todo.push(Do::InstallCancel);
            }
        });
    });
}

fn plan_rows(ui: &mut Ui, theme: &Theme, plan: &super::PlanView) {
    let rows = [
        ("Version", plan.version.clone()),
        ("Download", kit::bytes_text(plan.size)),
        ("Source", cap(&plan.url, 120)),
        ("Into", plan.dest.display().to_string()),
    ];
    for (label, value) in rows {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .font(font_regular(theme.text.meta))
                    .color(theme.colors.text_muted),
            );
            ui.label(
                RichText::new(value)
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text_2),
            );
        });
    }
}

fn locate(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let error = state.beside.get("locate").cloned();
    let busy = state.pending_locate();
    let paths = &mut state.locate.paths;
    let focused = &mut state.locate.focused;
    modal(ui, theme, "evidence.locate", |ui| {
        title(ui, theme, LOCATE_TITLE);
        kit::muted_sized(ui, theme, LOCATE_BODY, theme.text.dense);
        for (at, (key, buffer)) in paths.iter_mut().enumerate() {
            let name = TOOL_KEYS
                .iter()
                .find(|(have, _)| *have == *key)
                .map_or("", |(_, name)| *name);
            let slug = key.rsplit('.').next().unwrap_or(key);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s8;
                ui.label(
                    RichText::new(name)
                        .font(font_regular(theme.text.small))
                        .color(theme.colors.text),
                );
                kit::right(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s8;
                    let id = format!("evidence.locate.save:{slug}");
                    let empty = buffer.trim().is_empty();
                    if Btn::new(&id, "Save")
                        .protected()
                        .off(if busy {
                            Some("saving")
                        } else if empty {
                            Some("type a path first")
                        } else {
                            None
                        })
                        .clicked(ui, theme)
                    {
                        todo.push(Do::LocateSave(key));
                    }
                    let path = TextBox::new(&format!("evidence.locate.path:{slug}"), name)
                        .hint("Path to the tool")
                        .mono(true)
                        .width(ui.available_width())
                        .protected()
                        .show(ui, theme, buffer);
                    if at == 0 && !*focused {
                        *focused = true;
                        path.request_focus();
                    }
                });
            });
        }
        if let Some(message) = &error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if Btn::new("evidence.locate.close", "Close").clicked(ui, theme) {
                todo.push(Do::LocateClose);
            }
        });
    });
}
