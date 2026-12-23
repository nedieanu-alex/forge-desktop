use egui::{
    Align, Align2, CornerRadius, Frame, Id, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    Ui, vec2,
};
use forge_core::ipc_workflow::{TriggerKind, WorkflowView};
use forge_core::surface::workflows::{
    WORKFLOW_DELETE, WORKFLOW_ENABLE, WORKFLOW_SAVE, WORKFLOW_START, WORKFLOW_STOP,
};

use super::{
    AutomationsState, Dialog, Do, ERROR_CAP, HookTokenBox, InputField, LogView, NAME_CAP,
    class_label, clean,
};
use crate::settings::kit::{self, Btn, Chip, TextBox};
use crate::theme::{Theme, font_regular, font_semibold};

pub const TURN_ON_BODY: &str = "Turning it on approves exactly the file you see here. Any later change, by you, an agent or a file edit, turns it off until you turn it on again.";
pub const TOKEN_ROTATE_BODY: &str =
    "The old webhook token stops working. The new one is shown once.";
pub const TOKEN_ON_NOTE: &str = "A local webhook token is shown once after you turn it on.";
pub const TOKEN_TITLE: &str = "Webhook token";
pub const TOKEN_BODY: &str =
    "Shown once. Copy it now: it is kept only as a hash and cannot be shown again.";
pub const DELETE_TITLE: &str = "Delete this automation?";
pub const DELETE_BODY: &str = "The file and its run history are removed. This cannot be undone.";
pub const STOP_BODY: &str = "The run's processes are stopped. If the rollback rule covers the step it reached, the rollback runs.";
pub const DISCARD_TITLE: &str = "Discard changes?";
pub const DISCARD_BODY: &str = "Your edits to this automation will be lost.";
pub const LOST_TITLE: &str = "Save and drop part of the file?";
pub const LOST_BODY: &str = "Saving from the form writes the file again and leaves this out:";
pub const TOUCHES_NOTE: &str = "Forge refuses a step that reaches anything not listed here.";
const VAULT_NOTE: &str = "Vault names also need the consumer workflow:<project>/<name> allowed in Settings \u{203a} Vault.";

pub fn show(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    if state.dialog.is_none() {
        return todo;
    }
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let busy = state.busy();
    let protected_run = state.run_now_protected();
    let name = state
        .current()
        .map(|entry| clean(&entry.row.name, NAME_CAP))
        .unwrap_or_default();
    let view = state.view.clone();
    let touches = super::editor::touches_text(state);
    let lost = state.form.lost.words();
    let inputs_name = match &state.dialog {
        Some(Dialog::Inputs { of, .. }) => state
            .entries
            .iter()
            .find(|entry| entry.project == of.0 && entry.row.slug == of.1)
            .map_or_else(|| name.clone(), |entry| clean(&entry.row.name, NAME_CAP)),
        _ => String::new(),
    };
    match &mut state.dialog {
        Some(Dialog::TurnOn { rotate, error }) => {
            turn_on(
                ui,
                theme,
                &name,
                view.as_ref(),
                *rotate,
                error.as_deref(),
                busy,
                &mut todo,
            );
        }
        Some(Dialog::Token(token)) => token_sheet(ui, theme, token, &mut todo),
        Some(Dialog::Inputs {
            fields,
            error,
            focused,
            ..
        }) => inputs(
            ui,
            theme,
            &inputs_name,
            fields,
            error.as_deref(),
            focused,
            busy,
            protected_run,
            &mut todo,
        ),
        Some(Dialog::Stop { run, .. }) => stop(ui, theme, run.0, busy, &mut todo),
        Some(Dialog::Delete) => delete(ui, theme, &name, busy, &mut todo),
        Some(Dialog::Lost) => lost_sheet(ui, theme, &lost, &mut todo),
        Some(Dialog::Touches) => touches_sheet(ui, theme, &touches, &mut todo),
        Some(Dialog::Log(log)) => log_sheet(ui, theme, log, &mut todo),
        Some(Dialog::Discard { .. }) => discard(ui, theme, &mut todo),
        None => return todo,
    }
    if escape && !matches!(state.dialog, Some(Dialog::Token(_))) {
        todo.push(Do::DialogCancel);
    }
    todo
}

#[allow(deprecated)]
fn modal(ui: &Ui, theme: &Theme, id: &'static str, width: f32, add: impl FnOnce(&mut Ui)) {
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
                    ui.set_width(width);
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
        RichText::new(clean(text, ERROR_CAP))
            .font(font_regular(theme.text.meta))
            .color(theme.colors.error),
    );
}

fn label(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.meta))
            .color(theme.colors.text_muted),
    );
}

fn width(theme: &Theme) -> f32 {
    theme.sizes.palette_width - 120.0
}

#[allow(clippy::too_many_arguments)]
fn turn_on(
    ui: &mut Ui,
    theme: &Theme,
    name: &str,
    view: Option<&WorkflowView>,
    rotate: bool,
    error: Option<&str>,
    busy: bool,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    modal(ui, theme, "automations.turn_on", width(theme), |ui| {
        title(
            ui,
            theme,
            &if rotate {
                format!("New token for {name}")
            } else {
                format!("Turn on {name}?")
            },
        );
        kit::muted_sized(
            ui,
            theme,
            if rotate {
                TOKEN_ROTATE_BODY
            } else {
                TURN_ON_BODY
            },
            theme.text.dense,
        );
        match view {
            None => kit::muted(ui, theme, "Reading the automation\u{2026}"),
            Some(view) => {
                let touches = &view.row.touches;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s6;
                    label(ui, theme, "Class");
                    Chip::new(class_label(view.row.class)).show(ui, theme);
                    label(ui, theme, "Runs");
                    for kind in &view.row.triggers {
                        Chip::new(kind.as_str()).show(ui, theme);
                    }
                });
                for project in &touches.projects {
                    kit::body(ui, theme, &format!("Project {}", project.0));
                }
                for site in &touches.sites {
                    kit::body(ui, theme, &format!("Site {}", site.0));
                }
                for server in &touches.servers {
                    let how = match (&server.ssh, &server.url) {
                        (Some(ssh), _) => format!("ssh {}", clean(ssh, 40)),
                        (None, Some(url)) => clean(url, 40),
                        (None, None) => String::new(),
                    };
                    kit::body(
                        ui,
                        theme,
                        &format!("Server {} {how}", clean(&server.name, 28)),
                    );
                }
                for name in &touches.vault {
                    kit::body(ui, theme, &format!("Vault {}", clean(name.as_str(), 28)));
                }
                if !touches.vault.is_empty() {
                    kit::note(ui, theme, VAULT_NOTE);
                }
                if view.row.triggers.contains(&TriggerKind::Webhook) && !rotate {
                    kit::note(ui, theme, TOKEN_ON_NOTE);
                }
                ui.label(
                    RichText::new(format!("content {}", clean(&view.row.hash, 16)))
                        .font(egui::FontId::monospace(theme.text.chip))
                        .color(c.text_muted),
                );
            }
        }
        if let Some(message) = error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        let off = if busy {
            Some("turning on")
        } else if view.is_none() {
            Some("reading the automation")
        } else {
            None
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new(
                "automations.turn_on.confirm",
                if rotate {
                    "Make a new token"
                } else {
                    "Turn on"
                },
            )
            .primary()
            .protected()
            .action(WORKFLOW_ENABLE)
            .off(off)
            .clicked(ui, theme)
            {
                todo.push(Do::TurnOnConfirm);
            }
            if Btn::new("automations.turn_on.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn token_sheet(ui: &mut Ui, theme: &Theme, token: &HookTokenBox, todo: &mut Vec<Do>) {
    let c = theme.colors;
    modal(ui, theme, "automations.token", width(theme), |ui| {
        title(ui, theme, TOKEN_TITLE);
        kit::muted_sized(ui, theme, TOKEN_BODY, theme.text.dense);
        let font = egui::FontId::monospace(theme.text.meta);
        let galley = ui.painter().layout(
            token.0.expose().to_owned(),
            font,
            c.text,
            ui.available_width() - 20.0,
        );
        let (rect, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), galley.size().y + 16.0),
            Sense::hover(),
        );
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.bg);
        ui.painter()
            .galley(rect.min + vec2(10.0, 8.0), galley, c.text);
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("automations.token.done", "Done")
                .primary()
                .clicked(ui, theme)
            {
                todo.push(Do::DialogCancel);
            }
            if Btn::new("automations.token.copy", "Copy")
                .protected()
                .clicked(ui, theme)
            {
                todo.push(Do::TokenCopy);
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn inputs(
    ui: &mut Ui,
    theme: &Theme,
    name: &str,
    fields: &mut [InputField],
    error: Option<&str>,
    focused: &mut bool,
    busy: bool,
    protected: bool,
    todo: &mut Vec<Do>,
) {
    modal(ui, theme, "automations.inputs", width(theme), |ui| {
        title(ui, theme, &format!("Run {name}"));
        kit::muted_sized(
            ui,
            theme,
            "This automation asks for input.",
            theme.text.dense,
        );
        for (index, field) in fields.iter_mut().enumerate() {
            label(
                ui,
                theme,
                &if field.required {
                    format!("{} (required)", field.name)
                } else {
                    field.name.clone()
                },
            );
            let response = TextBox::new(&format!("automations.input:{index}"), &field.name)
                .mono(true)
                .off(busy.then_some("starting"))
                .show(ui, theme, &mut field.value);
            if index == 0 && !*focused {
                *focused = true;
                response.request_focus();
            }
        }
        if let Some(message) = error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        let missing = fields
            .iter()
            .find(|field| field.required && field.value.trim().is_empty())
            .map(|field| format!("fill in {}", field.name));
        let off = if busy {
            Some("starting")
        } else {
            missing.as_deref()
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            let mut run = Btn::new("automations.inputs.run", "Run")
                .primary()
                .action(WORKFLOW_START)
                .off(off);
            if protected {
                run = run.protected();
            }
            if run.clicked(ui, theme) {
                todo.push(Do::StartSubmit);
            }
            if Btn::new("automations.inputs.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn stop(ui: &mut Ui, theme: &Theme, run: u32, busy: bool, todo: &mut Vec<Do>) {
    modal(ui, theme, "automations.stop", width(theme), |ui| {
        title(ui, theme, &format!("Stop run #{run}?"));
        kit::muted_sized(ui, theme, STOP_BODY, theme.text.dense);
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("automations.stop.confirm", "Stop run")
                .danger()
                .action(WORKFLOW_STOP)
                .off(busy.then_some("stopping"))
                .clicked(ui, theme)
            {
                todo.push(Do::StopConfirm);
            }
            if Btn::new("automations.stop.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn delete(ui: &mut Ui, theme: &Theme, name: &str, busy: bool, todo: &mut Vec<Do>) {
    modal(ui, theme, "automations.delete", width(theme), |ui| {
        title(ui, theme, DELETE_TITLE);
        if !name.is_empty() {
            kit::body(ui, theme, name);
        }
        kit::muted_sized(ui, theme, DELETE_BODY, theme.text.dense);
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("automations.delete.confirm", "Delete")
                .danger()
                .protected()
                .action(WORKFLOW_DELETE)
                .off(busy.then_some("deleting"))
                .clicked(ui, theme)
            {
                todo.push(Do::DeleteConfirm);
            }
            if Btn::new("automations.delete.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn discard(ui: &mut Ui, theme: &Theme, todo: &mut Vec<Do>) {
    modal(ui, theme, "automations.discard", width(theme), |ui| {
        title(ui, theme, DISCARD_TITLE);
        kit::muted_sized(ui, theme, DISCARD_BODY, theme.text.dense);
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("automations.discard.confirm", "Discard")
                .danger()
                .protected()
                .clicked(ui, theme)
            {
                todo.push(Do::DiscardConfirm);
            }
            if Btn::new("automations.discard.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn lost_sheet(ui: &mut Ui, theme: &Theme, what: &str, todo: &mut Vec<Do>) {
    modal(ui, theme, "automations.lost", width(theme), |ui| {
        title(ui, theme, LOST_TITLE);
        kit::muted_sized(ui, theme, LOST_BODY, theme.text.dense);
        kit::body(ui, theme, &clean(what, ERROR_CAP));
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("automations.lost.save", "Save anyway")
                .danger()
                .protected()
                .action(WORKFLOW_SAVE)
                .clicked(ui, theme)
            {
                todo.push(Do::SaveAnyway);
            }
            if Btn::new("automations.lost.yaml", "Edit as YAML").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
                todo.push(Do::SetMode(super::Mode::Yaml));
            }
            if Btn::new("automations.lost.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn touches_sheet(ui: &mut Ui, theme: &Theme, lines: &[String], todo: &mut Vec<Do>) {
    modal(ui, theme, "automations.touches", width(theme), |ui| {
        title(ui, theme, super::TOUCH_HEAD);
        ScrollArea::vertical()
            .id_salt("automations.touches.scroll")
            .max_height(280.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for line in lines {
                    kit::body(ui, theme, line);
                }
            });
        kit::note(ui, theme, TOUCHES_NOTE);
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if Btn::new("automations.touches.close", "Close")
                .primary()
                .clicked(ui, theme)
            {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn log_sheet(ui: &mut Ui, theme: &Theme, log: &LogView, todo: &mut Vec<Do>) {
    let c = theme.colors;
    modal(ui, theme, "automations.log", width(theme) + 120.0, |ui| {
        title(
            ui,
            theme,
            &format!("Log \u{b7} {}", clean(&log.title, NAME_CAP)),
        );
        if log.loading && log.text.is_empty() {
            kit::muted(ui, theme, "Reading the log\u{2026}");
        }
        ScrollArea::vertical()
            .id_salt("automations.log.scroll")
            .max_height(320.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.label(
                    RichText::new(&log.text)
                        .font(egui::FontId::monospace(theme.text.chip))
                        .color(c.text_2),
                );
            });
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("automations.log.close", "Close")
                .primary()
                .clicked(ui, theme)
            {
                todo.push(Do::DialogCancel);
            }
            if log.more.is_some()
                && Btn::new("automations.log.more", "Load more")
                    .off(log.loading.then_some("loading"))
                    .clicked(ui, theme)
            {
                todo.push(Do::LogMore);
            }
        });
    });
}
