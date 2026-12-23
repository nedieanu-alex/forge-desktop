use egui::{Frame, Margin, RichText, ScrollArea, Ui};
use forge_core::ipc_workflow::YAML_MAX;
use forge_core::surface::workflows::{WORKFLOW_SAVE, WORKFLOW_VALIDATE};

use super::{
    AutomationsState, Do, ERROR_CAP, NAME_CAP, NEEDS_PROJECT, Pending, class_label, clean,
};
use crate::drive::mark::scroll_bars;
use crate::settings::kit::{self, Btn, TextBox};
use crate::theme::{Theme, font_regular, font_semibold};

pub const SLUG_HINT: &str = "file name, for example release";
pub const SLUG_LABEL: &str = "File name";
pub const FILE_NOTE: &str = "Saved in the project's .forge-workflows folder. A saved automation stays off until you turn it on.";
pub const TOO_LONG: &str = "The file is longer than 64 KiB";
const EDITOR_ROOM: f32 = 190.0;

pub fn body(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let rows = ((ui.available_height() - EDITOR_ROOM) / (theme.text.meta * theme.text.line))
        .clamp(8.0, 80.0) as usize;
    let checking = state.waiting(|kind| matches!(kind, Pending::Validate));
    let saving = state.waiting(|kind| matches!(kind, Pending::Save { .. }));
    let area = ScrollArea::vertical()
        .id_salt("automations.yaml")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::symmetric(
                    theme.space.s18 as i8,
                    theme.space.s14 as i8,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = theme.space.s8;
                    if state.yaml.stale
                        && kit::banner(
                            ui,
                            theme,
                            "The file changed since you read it.",
                            Some(("automations.yaml.reload", "Reload")),
                        )
                    {
                        todo.push(Do::YamlReload);
                    }
                    if state.yaml.new {
                        ui.label(
                            RichText::new(SLUG_LABEL)
                                .font(font_regular(theme.text.meta))
                                .color(c.text_muted),
                        );
                        TextBox::new("automations.yaml.slug", SLUG_LABEL)
                            .hint(SLUG_HINT)
                            .mono(true)
                            .show(ui, theme, &mut state.yaml.slug);
                    }
                    let room = rows as f32 * theme.text.meta * theme.text.line;
                    let text = ScrollArea::vertical()
                        .id_salt("automations.yaml.text")
                        .max_height(room + theme.space.s16)
                        .show(ui, |ui| {
                            TextBox::new("automations.yaml.text", "Automation file")
                                .rows(rows)
                                .show(ui, theme, &mut state.yaml.text)
                        });
                    scroll_bars(ui, text.id);
                    let response = text.inner;
                    if response.changed() {
                        state.yaml.validation = None;
                        state.yaml.error = None;
                    }
                    let too_long = state.yaml.text.len() > YAML_MAX;
                    let off_check = if checking {
                        Some("checking")
                    } else if too_long {
                        Some(TOO_LONG)
                    } else {
                        None
                    };
                    let off_save = if saving {
                        Some("saving")
                    } else if too_long {
                        Some(TOO_LONG)
                    } else if !state.yaml.dirty() {
                        Some("nothing to save")
                    } else if state.target_project().is_none() {
                        Some(NEEDS_PROJECT)
                    } else {
                        None
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme.space.s8;
                        if Btn::new("automations.yaml.validate", "Validate")
                            .action(WORKFLOW_VALIDATE)
                            .off(off_check)
                            .clicked(ui, theme)
                        {
                            todo.push(Do::YamlValidate);
                        }
                        if Btn::new("automations.yaml.save", "Save")
                            .primary()
                            .action(WORKFLOW_SAVE)
                            .off(off_save)
                            .clicked(ui, theme)
                        {
                            todo.push(Do::YamlSave);
                        }
                        let note = if state.yaml.dirty() {
                            "unsaved changes"
                        } else {
                            "saved"
                        };
                        kit::note(ui, theme, note);
                    });
                    kit::note(ui, theme, FILE_NOTE);
                    if let Some(message) = &state.yaml.error {
                        ui.label(
                            RichText::new(clean(message, ERROR_CAP))
                                .font(font_regular(theme.text.meta))
                                .color(c.error),
                        );
                    }
                    validation(ui, state, theme);
                });
        });
    scroll_bars(ui, area.id);
}

fn validation(ui: &mut Ui, state: &AutomationsState, theme: &Theme) {
    let c = theme.colors;
    let Some(check) = &state.yaml.validation else {
        return;
    };
    let class = check
        .class
        .map(|class| format!(" \u{b7} class {}", class_label(class)))
        .unwrap_or_default();
    let (text, ink) = if check.ok {
        (format!("valid{class}"), c.ok)
    } else {
        (
            format!(
                "{} problem{}",
                check.problems.len(),
                if check.problems.len() == 1 { "" } else { "s" }
            ),
            c.error,
        )
    };
    ui.label(
        RichText::new(text)
            .font(font_semibold(theme.text.dense))
            .color(ink),
    );
    for problem in &check.problems {
        ui.horizontal_wrapped(|ui| {
            kit::mono(ui, theme, &clean(&problem.path, NAME_CAP), c.text_2);
            ui.label(
                RichText::new(clean(&problem.why, ERROR_CAP))
                    .font(font_regular(theme.text.small))
                    .color(c.text),
            );
        });
    }
    for warning in &check.warnings {
        ui.label(
            RichText::new(clean(warning, ERROR_CAP))
                .font(font_regular(theme.text.small))
                .color(c.warn),
        );
    }
}
