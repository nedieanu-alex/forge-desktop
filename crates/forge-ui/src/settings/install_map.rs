use egui::{Align, Layout, RichText, Ui};
use forge_core::Event;
use forge_core::views_m8::InstallRow;
use serde::Deserialize;
use serde_json::json;

use super::kit::{self, Btn, Tone};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::theme::font_regular;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Tool {
    row: InstallRow,
    system: bool,
}

#[derive(Clone, Debug)]
struct Mover {
    tool: String,
    dest: String,
    busy: bool,
}

#[derive(Clone, Debug)]
struct Note {
    ok: bool,
    text: String,
}

#[derive(Clone, Debug)]
enum Op {
    Installs,
    Settings,
    Remove(String),
    Move(String),
    SetDir(String),
}

#[derive(Debug, Default)]
pub struct State {
    tools: Option<Vec<Tool>>,
    filter: Filter,
    mover: Option<Mover>,
    removing: Option<String>,
    note: Option<Note>,
    tools_dir: Option<String>,
    dir_edit: Option<String>,
    error: Option<String>,
    pending: Vec<(PortCommandId, Op)>,
    seen: u64,
    loaded: bool,
}

#[derive(Deserialize)]
struct InstallsData {
    rows: Vec<InstallRow>,
}

impl State {
    fn load(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        self.loaded = true;
        self.pending
            .push((port.read("installs", json!({}), cx.person), Op::Installs));
        if let Some(project) = cx.project {
            let id = port.read("settings", json!({"project": project.0}), cx.person);
            self.pending.push((id, Op::Settings));
        }
    }

    fn visible(&self) -> Vec<&Tool> {
        self.tools
            .iter()
            .flatten()
            .filter(|tool| self.filter == Filter::All || tool.system)
            .collect()
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if kit::revisited(ui, &mut state.seen) {
        state.loaded = false;
    }
    if !state.loaded {
        state.load(port, cx);
    }
    kit::page_header(
        ui,
        &theme,
        Page::InstallMap.title(),
        "Every tool Forge or its agents installed, and where. Nothing is downloaded until you ask; each install shows its source, size and folder first.",
    );
    ui.add_space(theme.space.s22);
    if let Some(note) = &state.note {
        let border = if note.ok {
            theme.colors.border_strong
        } else {
            theme.colors.error
        };
        let ink = if note.ok {
            theme.colors.text
        } else {
            theme.colors.error
        };
        kit::card(ui, &theme, Some(border), 11, |ui| {
            ui.label(
                RichText::new(&note.text)
                    .font(font_regular(theme.text.dense))
                    .color(ink),
            );
        });
        ui.add_space(theme.space.s12);
    }
    if let Some(error) = &state.error {
        kit::card(ui, &theme, Some(theme.colors.error), 11, |ui| {
            ui.label(
                RichText::new(format!("Could not read the install map: {error}"))
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.error),
            );
        });
        ui.add_space(theme.space.s12);
    }
    let mut start_move: Option<String> = None;
    if let Some(tool) = state
        .tools
        .iter()
        .flatten()
        .find(|tool| tool.system && tool.row.removable)
    {
        banner(ui, &theme, tool, &mut start_move);
        ui.add_space(theme.space.s12);
    }
    mover_form(ui, state, port, cx);
    tools_section(ui, state, port, cx, &mut start_move);
    if let Some(tool) = start_move {
        let dest = state
            .tools
            .iter()
            .flatten()
            .find(|candidate| candidate.row.tool == tool)
            .map(|candidate| candidate.row.path.display().to_string())
            .unwrap_or_default();
        state.mover = Some(Mover {
            tool,
            dest,
            busy: false,
        });
        state.removing = None;
    }
    ui.add_space(theme.space.s22);
    where_section(ui, state, port, cx);
}

fn banner(ui: &mut Ui, theme: &crate::theme::Theme, tool: &Tool, start_move: &mut Option<String>) {
    let c = theme.colors;
    kit::card(ui, theme, Some(c.warn), 11, |ui| {
        ui.horizontal(|ui| {
            kit::dot(ui, theme, c.warn);
            ui.vertical(|ui| {
                kit::body(
                    ui,
                    theme,
                    &format!(
                        "{} is on the system drive · {}",
                        tool.row.tool,
                        kit::bytes_text(tool.row.bytes)
                    ),
                );
                kit::mono(
                    ui,
                    theme,
                    &tool.row.path.display().to_string(),
                    c.text_muted,
                );
            });
            kit::right(ui, |ui| {
                let id = format!("install_map.banner.move:{}", tool.row.tool);
                if Btn::new(&id, "Move…")
                    .tone(Tone::Primary)
                    .action("install.move")
                    .protected()
                    .show(ui, theme)
                    .clicked()
                {
                    *start_move = Some(tool.row.tool.clone());
                }
            });
        });
    });
}

fn mover_form(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let Some(mover) = &mut state.mover else {
        return;
    };
    let mut cancel = kit::form_escape(ui) && !mover.busy;
    let mut submit = false;
    let mut entered = false;
    kit::card(ui, &theme, None, 11, |ui| {
        ui.horizontal(|ui| {
            kit::body(ui, &theme, &format!("Move {} to", mover.tool));
            let width = ui.available_width();
            let response = kit::TextBox::new("install_map.move.dest", "New folder")
                .protected()
                .mono(true)
                .width(width)
                .off(mover.busy.then_some("the tool is moving"))
                .show(ui, &theme, &mut mover.dest);
            entered = kit::entered(&response);
        });
        ui.add_space(theme.space.s8);
        ui.horizontal(|ui| {
            kit::note(
                ui,
                &theme,
                "Agent processes get the new folder · the old folder is removed after the copy checks out",
            );
            kit::right(ui, |ui| {
                let ready = !mover.busy && !mover.dest.trim().is_empty();
                submit |= entered && ready;
                let reason = if mover.busy {
                    Some("moving")
                } else if mover.dest.trim().is_empty() {
                    Some("type the new folder first")
                } else {
                    None
                };
                if Btn::new("install_map.move.submit", "Move")
                    .tone(Tone::Primary)
                    .off(reason.filter(|_| !ready))
                    .action("install.move")
                    .protected()
                    .show(ui, &theme)
                    .clicked()
                {
                    submit = true;
                }
                if Btn::new("install_map.move.cancel", "Cancel")
                    .off(mover.busy.then_some("moving"))
                    .show(ui, &theme)
                    .clicked()
                {
                    cancel = true;
                }
            });
        });
    });
    ui.add_space(theme.space.s12);
    if submit {
        mover.busy = true;
        let tool = mover.tool.clone();
        let id = port.act(
            "install.move",
            json!({"tool": tool, "to": mover.dest.trim()}),
            cx.person,
        );
        state.pending.push((id, Op::Move(tool)));
    }
    if cancel {
        state.mover = None;
    }
}

fn tools_section(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    start_move: &mut Option<String>,
) {
    let theme = *cx.theme;
    let c = theme.colors;
    let total_bytes: u64 = state
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.row.bytes)
        .sum();
    let count = state.tools.as_ref().map_or(0, Vec::len);
    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "Tools");
        kit::note(
            ui,
            &theme,
            &format!("{count} installed · {}", kit::bytes_text(total_bytes)),
        );
        kit::right(ui, |ui| {
            let selected = usize::from(state.filter == Filter::System);
            let items = [("all", "All"), ("system", "On the system drive")];
            if let Some(picked) = kit::seg(ui, &theme, "install_map.filter", &items, selected, None)
            {
                state.filter = if picked == 0 {
                    Filter::All
                } else {
                    Filter::System
                };
            }
        });
    });
    ui.add_space(theme.space.s10);
    let visible: Vec<Tool> = state.visible().into_iter().cloned().collect();
    let mut remove: Option<String> = None;
    let mut confirm_remove: Option<String> = None;
    let removing = state.removing.clone();
    let fr = [1.1, 0.7, 2.0, 0.55];
    let tail = 150.0;
    let row_height = theme.sizes.button + theme.space.s14;
    kit::card(ui, &theme, None, 12, |ui| {
        kit::header_row(
            ui,
            &theme,
            &fr,
            tail,
            &["Tool", "Version", "Folder", "Size", ""],
        );
        if visible.is_empty() {
            ui.add_space(theme.space.s8);
            let text = if state.tools.is_none() {
                "Reading the install map…"
            } else if state.filter == Filter::System {
                "Nothing on the system drive."
            } else {
                "Nothing installed yet. Tools appear here when you or an agent install one."
            };
            ui.label(
                RichText::new(text)
                    .font(font_regular(theme.text.dense))
                    .color(c.text_muted),
            );
            ui.add_space(theme.space.s8);
            return;
        }
        kit::rows(ui, &theme, visible.len(), row_height, |ui, index, rect| {
            let tool = &visible[index];
            let cells = kit::split(rect, &fr, tail, theme.space.s10);
            kit::cell(
                ui,
                cells[0],
                &tool.row.tool,
                font_regular(theme.text.dense),
                c.text,
            );
            kit::cell(
                ui,
                cells[1],
                tool.row.version.as_deref().unwrap_or("—"),
                font_regular(theme.text.small),
                c.text_muted,
            );
            let path_ink = if tool.system { c.warn } else { c.text_2 };
            let path = crate::elide::middle(
                ui.painter(),
                &tool.row.path.display().to_string(),
                egui::FontId::monospace(theme.text.micro),
                path_ink,
                cells[2].width(),
            );
            let top = cells[2].center().y - path.size().y / 2.0;
            ui.painter()
                .galley(egui::pos2(cells[2].left(), top), path, path_ink);
            kit::cell(
                ui,
                cells[3],
                &kit::bytes_text(tool.row.bytes),
                font_regular(theme.text.small),
                c.text_muted,
            );
            let name = tool.row.tool.as_str();
            let asking = removing.as_deref() == Some(name);
            kit::in_cell(
                ui,
                cells[4],
                ("tool_actions", name),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if asking {
                        if kit::form_escape(ui) {
                            confirm_remove = Some(String::new());
                        }
                        let id = format!("install_map.remove.confirm:{name}");
                        if Btn::new(&id, "Remove")
                            .tone(Tone::Danger)
                            .small()
                            .action("install.remove")
                            .protected()
                            .show(ui, &theme)
                            .clicked()
                        {
                            remove = Some(name.to_owned());
                        }
                        let id = format!("install_map.remove.cancel:{name}");
                        if Btn::new(&id, "Cancel").small().show(ui, &theme).clicked() {
                            confirm_remove = Some(String::new());
                        }
                        return;
                    }
                    let id = format!("install_map.remove:{name}");
                    let reason = (!tool.row.removable).then_some("Forge did not install this");
                    if Btn::new(&id, "Remove")
                        .tone(Tone::Danger)
                        .small()
                        .off(reason)
                        .action("install.remove")
                        .protected()
                        .show(ui, &theme)
                        .clicked()
                    {
                        confirm_remove = Some(name.to_owned());
                    }
                    let id = format!("install_map.move:{name}");
                    if Btn::new(&id, "Move…")
                        .small()
                        .action("install.move")
                        .protected()
                        .show(ui, &theme)
                        .clicked()
                    {
                        *start_move = Some(name.to_owned());
                    }
                },
            );
        });
    });
    if let Some(name) = confirm_remove {
        state.removing = (!name.is_empty()).then_some(name);
    }
    if let Some(tool) = removing.as_deref() {
        ui.add_space(theme.space.s6);
        kit::note(
            ui,
            &theme,
            &format!("Remove deletes {tool}'s files from disk. It cannot be undone."),
        );
    }
    if let Some(name) = remove {
        let id = port.act("install.remove", json!({"tool": name}), cx.person);
        state.pending.push((id, Op::Remove(name)));
        state.removing = None;
    }
}

fn where_section(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    kit::heading(ui, &theme, "Where new tools go");
    ui.add_space(theme.space.s10);
    let mut save: Option<String> = None;
    let saving = state
        .pending
        .iter()
        .any(|(_, op)| matches!(op, Op::SetDir(_)));
    let mut cancel = state.dir_edit.is_some() && kit::form_escape(ui);
    let mut edit = false;
    kit::card(ui, &theme, None, 12, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::body(ui, &theme, "Shared tools");
            match &mut state.dir_edit {
                Some(text) => {
                    let width = (ui.available_width() - 150.0).max(120.0);
                    let response =
                        kit::TextBox::new("install_map.tools_dir.input", "Shared tools folder")
                            .mono(true)
                            .width(width)
                            .show(ui, &theme, text);
                    let entered = kit::entered(&response);
                    kit::right(ui, |ui| {
                        let empty = text.trim().is_empty();
                        let why_not = if empty {
                            Some("type a folder first")
                        } else if saving {
                            Some("waiting for the daemon's answer")
                        } else {
                            None
                        };
                        if entered && why_not.is_none() {
                            save = Some(text.trim().to_owned());
                        }
                        if Btn::new("install_map.tools_dir.save", "Save")
                            .tone(Tone::Primary)
                            .off(why_not)
                            .action("settings.set")
                            .show(ui, &theme)
                            .clicked()
                        {
                            save = Some(text.trim().to_owned());
                        }
                        if Btn::new("install_map.tools_dir.cancel", "Cancel")
                            .show(ui, &theme)
                            .clicked()
                        {
                            cancel = true;
                        }
                    });
                }
                None => {
                    let shown = state.tools_dir.as_deref().unwrap_or("not set");
                    kit::mono(ui, &theme, shown, c.text_muted);
                    kit::right(ui, |ui| {
                        if Btn::new("install_map.tools_dir.change", "Change…")
                            .show(ui, &theme)
                            .clicked()
                        {
                            edit = true;
                        }
                    });
                }
            }
        });
        kit::row_line(ui, &theme);
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::body(ui, &theme, "Project tools");
            kit::note(ui, &theme, "each project's .forge\\tools\\ (git-ignored)");
        });
    });
    ui.add_space(theme.space.s8);
    kit::note(
        ui,
        &theme,
        "Never suggested under C:\\Users\\…\\AppData. Allowed on C: and listed here: Forge's own small data folder (settings, store, logs), the system web view, and GPU shader caches Forge cannot move.",
    );
    if edit {
        state.dir_edit = Some(state.tools_dir.clone().unwrap_or_default());
    }
    if cancel {
        state.dir_edit = None;
    }
    if let Some(text) = save {
        let mut input = json!({"key": "tools.dir", "text": text, "layer": "app"});
        if let (Some(project), Some(object)) = (cx.project, input.as_object_mut()) {
            object.insert("project".to_owned(), json!(project.0));
        }
        let id = port.act("settings.set", input, cx.person);
        state.pending.push((id, Op::SetDir(text)));
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(at) = state.pending.iter().position(|(pending, _)| *pending == id) else {
        return;
    };
    let (_, op) = state.pending.remove(at);
    match (op, result) {
        (Op::Installs, Ok(PortOutcome::Read { outcome, .. })) => {
            match decode_view::<InstallsData>(outcome) {
                Ok(data) => {
                    state.error = None;
                    state.tools = Some(
                        data.rows
                            .into_iter()
                            .map(|row| Tool {
                                system: forge_paths::resolve::is_on_system_drive(&row.path),
                                row,
                            })
                            .collect(),
                    );
                }
                Err(message) => state.error = Some(message),
            }
        }
        (Op::Installs, Err(message)) => state.error = Some(message.clone()),
        (Op::Settings, Ok(PortOutcome::Read { outcome, .. })) => {
            if let Ok(view) = decode_view::<forge_core::ipc_settings::SettingsView>(outcome) {
                state.tools_dir = view
                    .rows
                    .iter()
                    .find(|row| row.key == forge_core::settings::TOOLS_DIR)
                    .and_then(|row| row.value.as_str().map(str::to_owned));
            }
        }
        (Op::Remove(tool), Ok(_)) => {
            state.note = Some(Note {
                ok: true,
                text: format!("Removed {tool}."),
            });
            state.loaded = false;
        }
        (Op::Move(tool), Ok(_)) => {
            state.note = Some(Note {
                ok: true,
                text: format!("Moved {tool}."),
            });
            state.mover = None;
            state.loaded = false;
        }
        (Op::SetDir(text), Ok(_)) => {
            state.tools_dir = Some(text);
            state.dir_edit = None;
            state.note = Some(Note {
                ok: true,
                text: "New tools now go to the shared folder.".to_owned(),
            });
        }
        (Op::Remove(tool), Err(message)) => {
            state.note = Some(Note {
                ok: false,
                text: format!("Could not remove {tool}: {message}"),
            });
        }
        (Op::Move(tool), Err(message)) => {
            if let Some(mover) = &mut state.mover {
                mover.busy = false;
            }
            state.note = Some(Note {
                ok: false,
                text: format!("Could not move {tool}: {message}"),
            });
        }
        (Op::SetDir(_), Err(message)) => {
            state.note = Some(Note {
                ok: false,
                text: format!("Could not change the tools folder: {message}"),
            });
        }
        (Op::Settings, _) | (Op::Installs, Ok(_)) => {}
    }
}

pub fn reconnected(state: &mut State) {
    state.loaded = false;
}

pub fn event(_state: &mut State, _event: &Event) {}
