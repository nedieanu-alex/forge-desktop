//! Centred confirmation dialogs (rewind, delete session) in canvas style.

use egui::{Align2, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui, vec2};
use forge_core::SessionId;

use crate::drive::AgentControl;
use crate::settings::kit::{Push, Tone};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogChoice {
    Pending,
    Confirmed,
    Cancelled,
}

pub fn rewind_dialog(ui: &mut Ui, theme: &Theme, checkpoint: u32) -> DialogChoice {
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "rewind_dialog",
            agent_id: "dialog.rewind.confirm",
            cancel_agent_id: "dialog.rewind.cancel",
            title: &format!("Rewind files to checkpoint {checkpoint}?"),
            body: "Changes from later turns will be reverted. A snapshot is kept so you can undo.",
            confirm_label: "Rewind",
        },
    )
}

pub fn delete_dialog(ui: &mut Ui, theme: &Theme, title: &str) -> DialogChoice {
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "delete_session_dialog",
            agent_id: "dialog.delete_session.confirm",
            cancel_agent_id: "dialog.delete_session.cancel",
            title: &format!("Delete “{title}”?"),
            body: "The session and its transcript are removed. Files in the project are untouched.",
            confirm_label: "Delete",
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalChoice {
    Pending,
    Set,
    Cancelled,
}

pub const GOAL_EMPTY_REASON: &str = "write what the session should reach first";

pub fn goal_blocker(text: &str) -> Option<&'static str> {
    text.trim().is_empty().then_some(GOAL_EMPTY_REASON)
}

#[allow(deprecated)]
pub fn goal_dialog(ui: &mut Ui, theme: &Theme, text: &mut String, changing: bool) -> GoalChoice {
    crate::settings::kit::holds_escape(ui.ctx());
    let ctx = ui.ctx().clone();
    let opened_id = egui::Id::new(("goal_dialog", "opened"));
    let now = ctx.cumulative_frame_nr();
    let fresh = ctx
        .data(|data| data.get_temp::<u64>(opened_id))
        .is_none_or(|last| last + 1 < now);
    ctx.data_mut(|data| data.insert_temp(opened_id, now));
    let verb = if changing { "Change goal" } else { "Set goal" };
    let blocker = goal_blocker(text);
    let screen = ctx.input(|i| i.viewport_rect());
    let width = GOAL_DIALOG_WIDTH
        .min(screen.width() - 2.0 * theme.space.s22)
        .max(240.0);
    let mut choice = GoalChoice::Pending;
    let mut entered = false;
    dialog_card(
        ui,
        theme,
        "goal_dialog",
        width,
        verb,
        |ui| {
            let c = theme.colors;
            ui.label(
                RichText::new(format!(
                    "After each turn Forge asks the agent whether this is met, up to {} times.",
                    forge_core::goal::GOAL_CAP
                ))
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
            );
            ui.add_space(theme.space.s8);
            let field = ui.add(
                egui::TextEdit::multiline(text)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text(
                        RichText::new("What should this session reach?").color(c.text_disabled),
                    )
                    .font(font_regular(theme.text.base))
                    .return_key(egui::KeyboardShortcut::new(
                        egui::Modifiers::SHIFT,
                        egui::Key::Enter,
                    ))
                    .char_limit(forge_core::goal::GOAL_TEXT_CHARS),
            );
            AgentControl::text_input("dialog.goal.input", "What should this session reach?")
                .attach(ui, &field);
            if fresh {
                field.request_focus();
            }
            entered = field.has_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            ui.add_space(theme.space.s8);
            ui.label(
                RichText::new(crate::reach::GOAL.asks_line())
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
        },
        |ui| {
            let set = ui.add_enabled(blocker.is_none(), primary_button(theme, verb));
            let set = match blocker {
                Some(reason) => set.on_disabled_hover_text(reason),
                None => set,
            };
            AgentControl::button("dialog.goal.set", verb)
                .enabled(blocker.is_none(), GOAL_EMPTY_REASON)
                .action("session.goal.set")
                .attach(ui, &set);
            if set.clicked() {
                choice = GoalChoice::Set;
            }
            let cancel = ui.add(plain_button(theme, "Cancel"));
            AgentControl::button("dialog.goal.cancel", "Cancel").attach(ui, &cancel);
            if cancel.clicked() {
                choice = GoalChoice::Cancelled;
            }
        },
    );
    if entered {
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        if goal_blocker(text).is_none() {
            choice = GoalChoice::Set;
        }
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        choice = GoalChoice::Cancelled;
    }
    if choice != GoalChoice::Pending {
        ctx.data_mut(|data| data.remove_temp::<u64>(opened_id));
    }
    choice
}

const GOAL_DIALOG_WIDTH: f32 = 420.0;

/// Asked before an editor's next click would replace edits that were never saved.
pub fn discard_dialog(ui: &mut Ui, theme: &Theme) -> DialogChoice {
    crate::settings::kit::holds_escape(ui.ctx());
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "discard_changes_dialog",
            agent_id: "dialog.discard.confirm",
            cancel_agent_id: "dialog.discard.cancel",
            title: "Discard changes?",
            body: "You have edits that are not saved. They are lost if you go on.",
            confirm_label: "Discard",
        },
    )
}

pub fn move_data_dialog(ui: &mut Ui, theme: &Theme, from: &str, to: &str) -> DialogChoice {
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "move_data_dialog",
            agent_id: "dialog.move_data.confirm",
            cancel_agent_id: "dialog.move_data.cancel",
            title: "Move the data folder?",
            body: &format!(
                "Forge will close, copy its data to {to}, check every file and open again from there. The old folder {from} is kept; Forge never deletes it."
            ),
            confirm_label: "Close and move",
        },
    )
}

pub fn delete_lesson_dialog(ui: &mut Ui, theme: &Theme, body: &str) -> DialogChoice {
    crate::settings::kit::holds_escape(ui.ctx());
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "brain_delete_dialog",
            agent_id: "brain.delete.confirm",
            cancel_agent_id: "brain.delete.cancel",
            title: "Delete this line?",
            body,
            confirm_label: "Delete",
        },
    )
}

pub fn forget_dialog(ui: &mut Ui, theme: &Theme, body: &str) -> DialogChoice {
    crate::settings::kit::holds_escape(ui.ctx());
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "brain_forget_dialog",
            agent_id: "brain.forget.confirm",
            cancel_agent_id: "brain.forget.cancel",
            title: "Forget everything?",
            body,
            confirm_label: "Forget everything",
        },
    )
}

/// Removing a pair or an agent from Settings.
pub fn team_dialog(
    ui: &mut Ui,
    theme: &Theme,
    title: &str,
    body: &str,
    verb: &str,
) -> DialogChoice {
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "team_dialog",
            agent_id: "team.confirm",
            cancel_agent_id: "team.confirm.cancel",
            title,
            body,
            confirm_label: verb,
        },
    )
}

pub fn action_dialog(
    ui: &mut Ui,
    theme: &Theme,
    title: &str,
    body: &str,
    verb: &str,
) -> DialogChoice {
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "palette_action_dialog",
            agent_id: "palette.confirm",
            cancel_agent_id: "palette.confirm.cancel",
            title,
            body,
            confirm_label: verb,
        },
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseLine {
    Section(String),
    Project(String),
    /// An unsaved file. `why` is set after a save was tried and refused.
    File {
        project: String,
        path: String,
        why: Option<String>,
    },
    Running {
        project: String,
        text: String,
    },
    Note(String),
}

pub struct CloseView<'a> {
    pub lines: &'a [CloseLine],
    pub has_unsaved: bool,
    pub can_stop: bool,
    pub busy: bool,
    pub error: Option<&'a str>,
    pub not_kept: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseChoice {
    Pending,
    SaveAll,
    /// Keep the unsaved edits in the workspace snapshots, write nothing to project files, close.
    KeepEdits,
    Discard,
    StopAll,
    Cancelled,
}

pub fn close_dialog(ui: &mut Ui, theme: &Theme, view: &CloseView<'_>) -> CloseChoice {
    let mut choice = CloseChoice::Pending;
    let screen = ui.ctx().input(|i| i.viewport_rect());
    let width = (theme.sizes.palette_width + 2.0 * theme.space.s22)
        .min(screen.width() - 2.0 * theme.space.s22)
        .max(DIALOG_WIDTH);
    dialog_card(
        ui,
        theme,
        "close_dialog",
        width,
        if view.not_kept {
            "Your unsaved text could not be kept"
        } else if view.has_unsaved {
            "Close Forge with unsaved files?"
        } else {
            "Close Forge while agents are working?"
        },
        |ui| close_list(ui, theme, view),
        |ui| {
            if view.has_unsaved {
                let save = ui.add_enabled(!view.busy, primary_button(theme, "Save all and close"));
                AgentControl::button("dialog.close.save_all", "Save all and close")
                    .enabled(!view.busy, "stopping work")
                    .protected()
                    .attach(ui, &save);
                if save.clicked() {
                    choice = CloseChoice::SaveAll;
                }
                let keep = ui.add_enabled(
                    !view.busy,
                    plain_button(theme, "Close and keep my edits for next time"),
                );
                AgentControl::button("dialog.close.keep", "Close and keep my edits for next time")
                    .enabled(!view.busy, "stopping work")
                    .protected()
                    .attach(ui, &keep);
                if keep.clicked() {
                    choice = CloseChoice::KeepEdits;
                }
            } else {
                let label = if view.not_kept { "Try again" } else { "Close" };
                let close = ui.add_enabled(!view.busy, primary_button(theme, label));
                AgentControl::button("dialog.close.keep", label)
                    .enabled(!view.busy, "stopping work")
                    .protected()
                    .attach(ui, &close);
                if close.clicked() {
                    choice = CloseChoice::KeepEdits;
                }
            }
            let warning = |label: &str| Push::new(theme, label, Tone::Danger);
            if view.not_kept {
                let discard = ui.add_enabled(!view.busy, warning("Close and lose this text"));
                AgentControl::button("dialog.close.discard", "Close and lose this text")
                    .enabled(!view.busy, "stopping work")
                    .protected()
                    .attach(ui, &discard);
                if discard.clicked() {
                    choice = CloseChoice::Discard;
                }
            }
            if view.can_stop {
                let stop = ui.add_enabled(!view.busy, warning("Stop everything and close"));
                AgentControl::button("dialog.close.stop", "Stop everything and close")
                    .enabled(!view.busy, "stopping work")
                    .protected()
                    .attach(ui, &stop);
                if stop.clicked() {
                    choice = CloseChoice::StopAll;
                }
            }
            let cancel = ui.add(plain_button(theme, "Cancel"));
            AgentControl::button("dialog.close.cancel", "Cancel").attach(ui, &cancel);
            if cancel.clicked() {
                choice = CloseChoice::Cancelled;
            }
        },
    );
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) && !view.busy {
        choice = CloseChoice::Cancelled;
    }
    choice
}

pub fn remove_dialog(ui: &mut Ui, theme: &Theme, name: &str, lines: &[CloseLine]) -> DialogChoice {
    let mut choice = DialogChoice::Pending;
    let screen = ui.ctx().input(|i| i.viewport_rect());
    let width = theme
        .sizes
        .palette_width
        .min(screen.width() - 2.0 * theme.space.s22)
        .max(DIALOG_WIDTH);
    let view = CloseView {
        lines,
        has_unsaved: true,
        can_stop: false,
        busy: false,
        error: None,
        not_kept: false,
    };
    dialog_card(
        ui,
        theme,
        "remove_project_dialog",
        width,
        &format!("Remove {name} and its unsaved edits?"),
        |ui| close_list(ui, theme, &view),
        |ui| {
            let remove = ui.add(primary_button(theme, "Remove and discard these edits"));
            AgentControl::button("dialog.remove.confirm", "Remove and discard these edits")
                .protected()
                .attach(ui, &remove);
            if remove.clicked() {
                choice = DialogChoice::Confirmed;
            }
            let keep = ui.add(plain_button(theme, "Keep the project's edits"));
            AgentControl::button("dialog.remove.cancel", "Keep the project's edits")
                .attach(ui, &keep);
            if keep.clicked() {
                choice = DialogChoice::Cancelled;
            }
        },
    );
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        choice = DialogChoice::Cancelled;
    }
    choice
}

fn close_list(ui: &mut Ui, theme: &Theme, view: &CloseView<'_>) {
    let c = theme.colors;
    let row_h = (theme.text.dense * theme.text.line).round() + theme.space.s4;
    let visible_rows = view.lines.len().clamp(1, 10);
    let height = (row_h + ui.spacing().item_spacing.y) * visible_rows as f32;
    let list_id = ui.scope_id().with("close_list");
    // The place of each file and running line among its own kind, for the control ids.
    let ordinals: Vec<usize> = view
        .lines
        .iter()
        .scan((0usize, 0usize), |(files, running), line| {
            Some(match line {
                CloseLine::File { .. } => {
                    *files += 1;
                    *files - 1
                }
                CloseLine::Running { .. } => {
                    *running += 1;
                    *running - 1
                }
                _ => 0,
            })
        })
        .collect();
    let total = view.lines.len();
    egui::ScrollArea::vertical()
        .id_salt(list_id)
        .max_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, row_h, total, |ui, range| {
            crate::drive::mark::agent_list(
                ui,
                list_id,
                total,
                range.start + 1,
                range.end.max(range.start + 1),
            );
            for index in range {
                let Some(line) = view.lines.get(index) else {
                    continue;
                };
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                let (text, color, indent, font, full) = match line {
                    CloseLine::Section(text) => (
                        text.clone(),
                        c.text_muted,
                        0.0,
                        font_semibold(theme.text.meta),
                        None,
                    ),
                    CloseLine::Project(name) => (
                        name.clone(),
                        c.text,
                        0.0,
                        font_medium(theme.text.dense),
                        Some(name.clone()),
                    ),
                    CloseLine::File { path, why, .. } => {
                        let text = match why {
                            Some(why) => format!("{path}  ({why})"),
                            None => path.clone(),
                        };
                        let color = if why.is_some() { c.warn } else { c.text_2 };
                        (
                            text.clone(),
                            color,
                            theme.space.s12,
                            font_regular(theme.text.dense),
                            Some(text),
                        )
                    }
                    CloseLine::Running { text, .. } => (
                        text.clone(),
                        c.text_2,
                        theme.space.s12,
                        font_regular(theme.text.dense),
                        Some(text.clone()),
                    ),
                    CloseLine::Note(text) => (
                        text.clone(),
                        c.text_muted,
                        0.0,
                        font_regular(theme.text.dense),
                        None,
                    ),
                };
                match line {
                    CloseLine::File { project, path, why } => {
                        let label = match why {
                            Some(why) => format!("{project}: {path}, {why}"),
                            None => format!("{project}: {path}, unsaved"),
                        };
                        let id = format!("dialog.close.file:{}", ordinals[index]);
                        AgentControl::info(id, label).attach(ui, &response);
                    }
                    CloseLine::Running { project, text } => {
                        let label = format!("{project}: {text}");
                        let id = format!("dialog.close.running:{}", ordinals[index]);
                        AgentControl::info(id, label).attach(ui, &response);
                    }
                    _ => {}
                }
                if ui.is_rect_visible(rect) {
                    let room = (rect.width() - indent).max(0.0);
                    let galley = if matches!(line, CloseLine::File { .. }) {
                        crate::elide::middle(ui.painter(), &text, font, color, room)
                    } else {
                        crate::elide::one_line(ui.painter(), &text, font, color, room)
                    };
                    let pos = egui::pos2(
                        rect.left() + indent,
                        rect.center().y - galley.size().y / 2.0,
                    );
                    ui.painter().galley(pos, galley, color);
                }
                if let Some(full) = full {
                    response.on_hover_text(full);
                }
            }
        });
    if let Some(error) = view.error {
        ui.add_space(theme.space.s8);
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(c.error),
        );
    }
}

fn primary_button<'a>(theme: &'a Theme, label: &str) -> Push<'a> {
    Push::new(theme, label, Tone::Primary)
}

fn plain_button<'a>(theme: &'a Theme, label: &str) -> Push<'a> {
    Push::new(theme, label, Tone::Plain)
}

pub(crate) fn merge_head_dialog(
    ui: &mut Ui,
    theme: &Theme,
    head: forge_core::hydra::HeadId,
) -> DialogChoice {
    let title = format!("Merge Head {} into the lead?", head.0);
    confirm_dialog(
        ui,
        theme,
        ConfirmCopy {
            id: "merge-head",
            agent_id: "head.merge.confirm",
            cancel_agent_id: "head.merge.cancel",
            title: &title,
            body: "Its changes go into your checkout as uncommitted changes. Nothing is committed.",
            confirm_label: "Merge",
        },
    )
}

struct ConfirmCopy<'a> {
    id: &'a str,
    agent_id: &'a str,
    cancel_agent_id: &'a str,
    title: &'a str,
    body: &'a str,
    confirm_label: &'a str,
}

#[allow(deprecated)]
fn confirm_dialog(ui: &mut Ui, theme: &Theme, copy: ConfirmCopy<'_>) -> DialogChoice {
    let ConfirmCopy {
        id,
        agent_id,
        cancel_agent_id,
        title,
        body,
        confirm_label,
    } = copy;
    let mut choice = DialogChoice::Pending;
    let ctx = ui.ctx().clone();
    let state_id = egui::Id::new((id, "opened-from"));
    let now = ctx.cumulative_frame_nr();
    let fresh = ctx
        .data(|data| data.get_temp::<(u64, Option<egui::Id>)>(state_id))
        .is_none_or(|(last, _)| last + 1 < now);
    if fresh {
        let opener = ctx.memory(|memory| memory.focused());
        ctx.data_mut(|data| data.insert_temp(state_id, (now, opener)));
    } else {
        ctx.data_mut(|data| {
            if let Some((_, opener)) = data.get_temp::<(u64, Option<egui::Id>)>(state_id) {
                data.insert_temp(state_id, (now, opener));
            }
        });
    }
    dialog_frame(ui, theme, id, title, body, |ui| {
        let confirm = ui.add(primary_button(theme, confirm_label));
        if fresh {
            confirm.request_focus();
        }
        AgentControl::button(agent_id, confirm_label)
            .protected()
            .attach(ui, &confirm);
        if confirm.clicked() {
            choice = DialogChoice::Confirmed;
        }
        let cancel = ui.add(plain_button(theme, "Cancel"));
        AgentControl::button(cancel_agent_id, "Cancel").attach(ui, &cancel);
        if cancel.clicked() {
            choice = DialogChoice::Cancelled;
        }
    });
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        choice = DialogChoice::Cancelled;
    }
    if choice != DialogChoice::Pending {
        let opener = ctx.data_mut(|data| data.remove_temp::<(u64, Option<egui::Id>)>(state_id));
        if let Some((_, Some(opener))) = opener {
            ctx.data_mut(|data| data.insert_temp(focus_restore_id(), (now, Some(opener))));
        }
    }
    choice
}

#[allow(deprecated)]
fn focus_restore_id() -> egui::Id {
    egui::Id::new("dialog-focus-restore")
}

pub fn restore_dialog_focus(ctx: &egui::Context) {
    let Some((closed, Some(opener))) =
        ctx.data(|data| data.get_temp::<(u64, Option<egui::Id>)>(focus_restore_id()))
    else {
        return;
    };
    if ctx.cumulative_frame_nr() >= closed + 2 {
        ctx.data_mut(|data| data.remove_temp::<(u64, Option<egui::Id>)>(focus_restore_id()));
        ctx.memory_mut(|memory| memory.request_focus(opener));
    }
}

/// The dimmed, centred card every confirmation shares. `buttons` adds them right to left.
/// The dimmed layer takes the pointer, so clicks on the window behind the dialog do nothing.
fn dialog_frame(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    title: &str,
    body: &str,
    buttons: impl FnOnce(&mut Ui),
) {
    dialog_card(
        ui,
        theme,
        id,
        DIALOG_WIDTH,
        title,
        |ui| {
            ui.label(
                RichText::new(body)
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text_muted),
            );
        },
        buttons,
    );
}

const DIALOG_WIDTH: f32 = 340.0;

/// The same card with a body the caller draws and its own width.
#[allow(deprecated)]
fn dialog_card(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    width: f32,
    title: &str,
    body: impl FnOnce(&mut Ui),
    buttons: impl FnOnce(&mut Ui),
) {
    let c = theme.colors;
    let margin = theme.space.s18 as i8;
    modal(ui, theme, id, width, margin, |ui| {
        ui.label(
            RichText::new(title)
                .font(font_semibold(theme.text.base))
                .color(c.text),
        );
        ui.add_space(theme.space.s8);
        body(ui);
        ui.add_space(theme.space.s16);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), buttons);
        });
    });
}

/// A card in the middle of the window over a dimmed one that takes no input.
#[allow(deprecated)]
pub fn modal(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    width: f32,
    margin: i8,
    add: impl FnOnce(&mut Ui),
) {
    let c = theme.colors;
    let screen = ui.ctx().input(|i| i.viewport_rect());
    crate::kit::popup_area(egui::Id::new((id, "dim")))
        .sense(Sense::hover())
        .show(ui.ctx(), |ui| {
            ui.painter().rect_filled(screen, 0, c.shadow);
            ui.interact(screen, ui.id().with("block-input"), Sense::click_and_drag());
        });
    crate::kit::popup_area(egui::Id::new(id))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            ui.ctx()
                .memory_mut(|memory| memory.set_modal_layer(ui.layer_id()));
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r12))
                .shadow(ui.visuals().popup_shadow)
                .inner_margin(Margin::same(margin))
                .show(ui, |ui| {
                    ui.set_width(width);
                    add(ui);
                });
        });
}

/// Pure logic for the rewind dialog so tests do not need egui input: confirm sends the
/// rewind command with the dialog's checkpoint; cancel and Escape drop it.
pub fn rewind_dialog_resolves(
    choice: DialogChoice,
    session: SessionId,
    checkpoint: u32,
) -> Option<(SessionId, u32)> {
    match choice {
        DialogChoice::Confirmed => Some((session, checkpoint)),
        _ => None,
    }
}
