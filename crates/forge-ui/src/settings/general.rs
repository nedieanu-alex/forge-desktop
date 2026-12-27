use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use egui::{Align, Layout, RichText, Ui};
use forge_core::Event;
use forge_core::ipc_health::DoctorReport;
use forge_core::ipc_settings::SettingsView;
use forge_core::settings::START_AT_SIGN_IN;
use forge_core::views_m8::VersionView;

use super::kit::{self, TextBox};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::shell::{Toast, ToastTone};
use crate::theme::{Theme, font_regular};

const DATA_MOVE: &str = forge_core::surface::health::DATA_MOVE;
const NO_DATA_DIR: &str = "the daemon has not said where the data folder is";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

fn move_id(what: &'static str) -> egui::Id {
    egui::Id::unique(what)
}

pub fn take_data_move_pick(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| data.remove_temp::<bool>(move_id("forge-data-move-pick")))
        .unwrap_or(false)
}

pub fn set_data_move_dest(ctx: &egui::Context, to: PathBuf) {
    ctx.data_mut(|data| data.insert_temp(move_id("forge-data-move-dest"), to));
}

pub fn take_data_move_start(ctx: &egui::Context) -> Option<DataMove> {
    ctx.data_mut(|data| data.remove_temp::<DataMove>(move_id("forge-data-move-start")))
}

pub fn refuse_data_move(ctx: &egui::Context, why: String) {
    ctx.data_mut(|data| data.insert_temp(move_id("forge-data-move-refused"), why));
}
const SETTINGS_SET: &str = forge_core::surface::settings::SETTINGS_SET;
#[cfg(windows)]
const SIGN_IN_ENTRY: &str = "one entry for your account only in the Windows list of start-up apps";
#[cfg(not(windows))]
const SIGN_IN_ENTRY: &str = "one login item for your account only";
const ENGLISH_ONLY: &str = "English only";
const WORK_KEY: &str = "paths.work_dir";
const LOG_KEY: &str = "log.level";
const NOTIFY_FINISHED: &str = forge_core::settings::NOTIFY_FINISHED;
const NOTIFY_NEEDS_YOU: &str = forge_core::settings::NOTIFY_NEEDS_YOU;
const SETTINGS_CHANGED: &str = "settings.changed";
const WAITING: &str = "waiting for the daemon's answer";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Version,
    Settings,
    SetWork,
    SetLog,
    SetNotify,
    SetStart,
    Doctor,
    Move,
}

#[derive(Debug, Default)]
pub struct State {
    asked: bool,
    stale: bool,
    waiting: HashMap<PortCommandId, Wait>,
    data_dir: Option<PathBuf>,
    sizes: Option<Receiver<(u64, u64)>>,
    data_bytes: Option<u64>,
    log_bytes: Option<u64>,
    work_dir: Option<String>,
    log_level: usize,
    /// Both notification switches are on until the daemon says otherwise.
    notify_finished_off: bool,
    notify_needs_you_off: bool,
    notify_error: Option<String>,
    edit: Option<String>,
    work_error: Option<String>,
    log_error: Option<String>,
    read_error: Option<String>,
    start_at_sign_in: bool,
    start_error: Option<String>,
    copying: bool,
    copy_text: Option<String>,
    diag_error: Option<String>,
    last_frame: u64,
    move_to: Option<PathBuf>,
    moving: Option<PathBuf>,
    move_ready: bool,
    move_error: Option<String>,
    notes_for: Option<PathBuf>,
    moved_from: Option<PathBuf>,
    move_failed: Option<String>,
}

fn folder_bytes(path: &Path, depth: u8) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if depth < 8 {
                total += folder_bytes(&entry.path(), depth + 1);
            }
        } else {
            total += meta.len();
        }
    }
    total
}

fn bytes_text(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KIB {
        format!("{bytes} B")
    } else if value < KIB * KIB {
        format!("{:.0} KB", value / KIB)
    } else if value < KIB * KIB * KIB {
        format!("{:.1} MB", value / (KIB * KIB))
    } else {
        format!("{:.1} GB", value / (KIB * KIB * KIB))
    }
}

fn folder_url(path: &Path) -> String {
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace('%', "%25")
        .replace(' ', "%20");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// The path [`open_folder`] wrote as an address.
pub fn path_of(url: &str) -> Option<PathBuf> {
    let text = url.strip_prefix("file://")?;
    let text = if cfg!(windows) {
        // Explorer reads `/` as the start of a switch.
        text.strip_prefix('/')?.replace('/', "\\")
    } else {
        text.to_owned()
    };
    Some(PathBuf::from(text.replace("%20", " ").replace("%25", "%")))
}

fn start_reads(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    state.asked = true;
    state.stale = false;
    let version = port.read("app.version", serde_json::json!({}), cx.person);
    state.waiting.insert(version, Wait::Version);
    let settings = port.read("settings", serde_json::json!({}), cx.person);
    state.waiting.insert(settings, Wait::Settings);
}

pub(crate) fn measuring(state: &State) -> bool {
    state.sizes.is_some()
}

fn poll_sizes(state: &mut State) {
    if let Some(receiver) = &state.sizes
        && let Ok((data, logs)) = receiver.try_recv()
    {
        state.data_bytes = Some(data);
        state.log_bytes = Some(logs);
        state.sizes = None;
    }
}

fn measure(state: &mut State, ctx: &egui::Context, dir: PathBuf) {
    let (sender, receiver) = channel();
    let repaint = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("forge-folder-size".to_owned())
        .spawn(move || {
            let data = folder_bytes(&dir, 0);
            let logs = folder_bytes(&dir.join("logs"), 0);
            let _ = sender.send((data, logs));
            repaint.request_repaint();
        });
    if spawned.is_ok() {
        state.sizes = Some(receiver);
    }
}

pub fn open_folder(ctx: &egui::Context, path: &Path) {
    ctx.open_url(egui::OpenUrl::same_tab(folder_url(path)));
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let frame = ui.ctx().cumulative_frame_nr();
    if state.asked && frame > state.last_frame + 1 {
        state.stale = true;
    }
    state.last_frame = frame;
    if !state.asked || state.stale {
        start_reads(state, port, cx);
    }
    poll_sizes(state);
    start_measure(state, ui.ctx());
    agent_note(ui);
    kit::page_header(
        ui,
        &theme,
        Page::General.title(),
        "How Forge opens, where it keeps its files, and what it writes to its log.",
    );
    ui.add_space(theme.space.s22);
    if let Some(error) = &state.read_error {
        ui.label(
            RichText::new(format!("Could not read the settings: {error}"))
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
        ui.add_space(theme.space.s8);
    }
    show_startup(ui, state, port, cx, &theme);
    ui.add_space(theme.space.s22);
    show_notifications(ui, state, port, cx, &theme);
    ui.add_space(theme.space.s22);
    show_files(ui, state, port, cx, &theme);
    ui.add_space(theme.space.s22);
    show_logging(ui, state, port, cx, &theme);
}

fn agent_note(ui: &Ui) {
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(egui::accesskit::Role::Group);
        node.set_author_id("settings.general");
        node.set_label("General");
        node.set_description(format!(
            "Agents read doctor with forge_read, the same report Copy diagnostics copies. {}",
            crate::reach::GENERAL.never_line()
        ));
    });
}

fn show_startup(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    theme: &Theme,
) {
    kit::heading(ui, theme, "Start-up");
    ui.add_space(theme.space.s10);
    let button = kit::Btn::new("general.language", "English").disabled(ENGLISH_ONLY);
    let width = button.natural_width(ui, theme)
        + kit::text_width(ui, ENGLISH_ONLY, font_regular(theme.text.meta))
        + theme.space.s10;
    kit::row(
        ui,
        theme,
        width,
        |ui| {
            kit::title_desc(
                ui,
                theme,
                "Language",
                "Menus, buttons and messages. Agents answer in the language you write to them.",
            );
        },
        |ui| {
            button.clicked(ui, theme);
            ui.add_space(theme.space.s10);
            kit::muted_sized(ui, theme, ENGLISH_ONLY, theme.text.meta);
        },
    );
    let description = format!(
        "Opens minimized with your last project. Off by default. Switching it on adds {SIGN_IN_ENTRY}; switching it off removes it."
    );
    let mut flip = None;
    kit::row(
        ui,
        theme,
        kit::Switch::size(theme).x,
        |ui| {
            kit::title_desc(ui, theme, "Start Forge when I sign in", &description);
        },
        |ui| {
            let clicked = kit::Switch::new(
                "general.start_at_sign_in",
                "Start Forge when I sign in",
                state.start_at_sign_in,
            )
            .protected()
            .action(SETTINGS_SET)
            .show(ui, theme)
            .clicked();
            if clicked {
                flip = Some(!state.start_at_sign_in);
            }
        },
    );
    if let Some(error) = &state.start_error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    if let Some(on) = flip {
        state.start_at_sign_in = on;
        state.start_error = None;
        let input = serde_json::json!({"key": START_AT_SIGN_IN, "flag": on, "layer": "app"});
        let id = port.act(SETTINGS_SET, input, cx.person);
        state.waiting.insert(id, Wait::SetStart);
    }
}

fn show_notifications(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    theme: &Theme,
) {
    kit::heading(ui, theme, "Notifications");
    ui.add_space(theme.space.s10);
    let mut flip = None;
    let rows = [
        (
            NOTIFY_FINISHED,
            "general.notify.finished",
            "Tell me when work finishes",
            "In another project, or here while this window is in the background. Waits a few seconds so a follow-up turn does not count as finished.",
            !state.notify_finished_off,
        ),
        (
            NOTIFY_NEEDS_YOU,
            "general.notify.needs_you",
            "Tell me when something needs me",
            "An approval or an answer is waiting, or an automation failed, in any project.",
            !state.notify_needs_you_off,
        ),
    ];
    for (key, id, title, description, on) in rows {
        kit::row(
            ui,
            theme,
            kit::Switch::size(theme).x,
            |ui| kit::title_desc(ui, theme, title, description),
            |ui| {
                if kit::switch(ui, theme, id, title, on, None).clicked() {
                    flip = Some((key, !on));
                }
            },
        );
    }
    if let Some(error) = &state.notify_error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    if let Some((key, value)) = flip {
        match key {
            NOTIFY_FINISHED => state.notify_finished_off = !value,
            _ => state.notify_needs_you_off = !value,
        }
        state.notify_error = None;
        let input = serde_json::json!({"key": key, "flag": value, "layer": "app"});
        let id = port.act("settings.set", input, cx.person);
        state.waiting.insert(id, Wait::SetNotify);
    }
}

fn path_block(ui: &mut Ui, theme: &Theme, title: &str, description: &str, path: &str) {
    kit::title_desc(ui, theme, title, description);
    ui.add_space(theme.space.s4);
    kit::mono(ui, theme, path, theme.colors.text_2);
}

fn show_files(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    theme: &Theme,
) {
    kit::heading(ui, theme, "Where Forge keeps files");
    ui.add_space(theme.space.s10);
    let data_path = state
        .data_dir
        .as_ref()
        .map_or_else(|| "—".to_owned(), |dir| dir.display().to_string());
    let size = state.data_bytes.map_or_else(|| "…".to_owned(), bytes_text);
    let open = kit::Btn::new("general.data.open", "Open");
    let open = if state.data_dir.is_some() {
        open
    } else {
        open.disabled(NO_DATA_DIR)
    };
    let move_why = if state.data_dir.is_none() {
        Some(NO_DATA_DIR)
    } else if state.moving.is_some() {
        Some(WAITING)
    } else {
        None
    };
    let move_btn = kit::Btn::new("general.data.move", "Move…")
        .protected()
        .off(move_why);
    let mut pick_move = false;
    let width = kit::chip_width(ui, theme, &size)
        + open.natural_width(ui, theme)
        + move_btn.natural_width(ui, theme)
        + theme.space.s6 * 2.0;
    let mut open_data = false;
    kit::row(
        ui,
        theme,
        width,
        |ui| {
            path_block(
                ui,
                theme,
                "Data folder",
                "Settings, the session store and capped logs only. Small, so it may stay on C:.",
                &data_path,
            );
        },
        |ui| {
            pick_move = move_btn.clicked(ui, theme);
            ui.add_space(theme.space.s6);
            open_data = open.clicked(ui, theme);
            ui.add_space(theme.space.s6);
            kit::chip(ui, theme, &size, theme.colors.text_2);
        },
    );
    if open_data && let Some(dir) = &state.data_dir {
        open_folder(ui.ctx(), dir);
    }
    show_move(ui, state, port, cx, theme, pick_move);

    kit::row(
        ui,
        theme,
        0.0,
        |ui| {
            path_block(
                ui,
                theme,
                "Project files",
                "Tools, caches, temp, browser profiles, the code index and evidence go in each project's git-ignored folder.",
                "<project>\\.forge\\",
            );
        },
        |_| {},
    );

    show_work_dir(ui, state, port, cx, theme);
    ui.add_space(theme.space.s8);
    kit::muted_sized(
        ui,
        theme,
        "A folder on C: is refused for growing data. Everything Forge installs is listed in Installed tools.",
        theme.text.meta,
    );
}

fn read_move_notes(state: &mut State) {
    if state.notes_for == state.data_dir {
        return;
    }
    state.notes_for.clone_from(&state.data_dir);
    let dir = state.data_dir.as_deref();
    state.moved_from = dir.and_then(forge_paths::relocate::read_moved_from);
    state.move_failed = dir.and_then(forge_paths::relocate::read_move_failure);
}

fn check_move(state: &State, from: &Path, to: &Path) -> Result<(), String> {
    match state.data_bytes {
        Some(need) => forge_paths::relocate::check_destination(
            from,
            to,
            need,
            &forge_paths::os::available_space,
        ),
        None => forge_paths::relocate::check_destination_now(from, to),
    }
    .map_err(|err| err.to_string())
}

fn show_move(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    theme: &Theme,
    pick: bool,
) {
    let ctx = ui.ctx().clone();
    if pick {
        state.move_error = None;
        ctx.data_mut(|data| data.insert_temp(move_id("forge-data-move-pick"), true));
    }
    if let Some(why) =
        ctx.data_mut(|data| data.remove_temp::<String>(move_id("forge-data-move-refused")))
    {
        state.move_error = Some(why);
    }
    if let Some(to) =
        ctx.data_mut(|data| data.remove_temp::<PathBuf>(move_id("forge-data-move-dest")))
        && let Some(from) = state.data_dir.clone()
    {
        match check_move(state, &from, &to) {
            Ok(()) => state.move_to = Some(to),
            Err(why) => state.move_error = Some(why),
        }
    }
    read_move_notes(state);
    if let Some(old) = &state.moved_from {
        kit::muted_sized(
            ui,
            theme,
            &format!(
                "The old copy is still at {}. Forge never deletes it; you can delete it when you are sure.",
                old.display()
            ),
            theme.text.meta,
        );
    }
    for error in [&state.move_failed, &state.move_error]
        .into_iter()
        .flatten()
    {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    if let (Some(to), Some(from)) = (state.move_to.clone(), state.data_dir.clone()) {
        let from_text = from.display().to_string();
        let to_text = to.display().to_string();
        match crate::popups::move_data_dialog(ui, theme, &from_text, &to_text) {
            crate::popups::DialogChoice::Confirmed => {
                state.move_to = None;
                let input = serde_json::json!({ "to": to_text });
                let id = port.act(DATA_MOVE, input, cx.person);
                state.waiting.insert(id, Wait::Move);
                state.moving = Some(to);
            }
            crate::popups::DialogChoice::Cancelled => state.move_to = None,
            crate::popups::DialogChoice::Pending => {}
        }
    }
    if state.move_ready {
        state.move_ready = false;
        if let (Some(to), Some(from)) = (state.moving.take(), state.data_dir.clone()) {
            ctx.data_mut(|data| {
                data.insert_temp(move_id("forge-data-move-start"), DataMove { from, to })
            });
        }
    }
}

fn show_work_dir(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    theme: &Theme,
) {
    let colors = theme.colors;
    let chosen = state.work_dir.clone().filter(|dir| !dir.is_empty());
    let label = if chosen.is_some() {
        "Change…"
    } else {
        "Choose…"
    };
    let button = kit::Btn::new("general.work_dir.choose", label).protected();
    let width = button.natural_width(ui, theme);
    let mut start_edit = false;
    kit::row(
        ui,
        theme,
        width,
        |ui| {
            kit::title_desc(
                ui,
                theme,
                "Folder for work with no project",
                "SEO sites with no linked project, exports and anything else that grows. Never the data folder, never C:.",
            );
            ui.add_space(theme.space.s4);
            match &chosen {
                Some(dir) => kit::mono(ui, theme, dir, theme.colors.text_2),
                None => {
                    ui.label(
                        RichText::new("Not chosen yet. Forge asks the first time it needs one.")
                            .font(font_regular(theme.text.meta))
                            .color(colors.warn),
                    );
                }
            }
        },
        |ui| {
            start_edit = button.clicked(ui, theme);
        },
    );
    if start_edit && state.edit.is_none() {
        state.edit = Some(chosen.clone().unwrap_or_default());
        state.work_error = None;
    }
    if let Some(error) = &state.work_error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(colors.error),
        );
    }
    let waiting = state.waiting.values().any(|wait| *wait == Wait::SetWork);
    let waiting_why = waiting.then_some(WAITING);
    let Some(text) = state.edit.as_mut() else {
        return;
    };
    let mut save = false;
    let mut clear = false;
    let mut cancel = false;
    ui.add_space(theme.space.s6);
    ui.horizontal(|ui| {
        let field = TextBox::new("general.work_dir.path", "Folder for work with no project")
            .width(360.0)
            .mono(true)
            .protected()
            .show(ui, theme, text);
        save |= kit::entered(&field);
        cancel |= kit::form_escape(ui);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if kit::Btn::new("general.work_dir.save", "Save")
                .primary()
                .protected()
                .off(waiting_why)
                .clicked(ui, theme)
            {
                save = true;
            }
            if chosen.is_some()
                && kit::Btn::new("general.work_dir.clear", "Clear")
                    .protected()
                    .off(waiting_why)
                    .clicked(ui, theme)
            {
                clear = true;
            }
            if kit::Btn::new("general.work_dir.cancel", "Cancel").clicked(ui, theme) {
                cancel = true;
            }
        });
    });
    if cancel {
        state.edit = None;
        state.work_error = None;
    } else if save && !waiting {
        let value = text.trim().to_owned();
        state.work_error = None;
        let input = serde_json::json!({"key": WORK_KEY, "text": value, "layer": "app"});
        let id = port.act("settings.set", input, cx.person);
        state.waiting.insert(id, Wait::SetWork);
    } else if clear && !waiting {
        state.work_error = None;
        let input = serde_json::json!({"key": WORK_KEY, "clear": true, "layer": "app"});
        let id = port.act("settings.set", input, cx.person);
        state.waiting.insert(id, Wait::SetWork);
    }
}

fn show_logging(
    ui: &mut Ui,
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    theme: &Theme,
) {
    kit::heading(ui, theme, "Logging");
    ui.add_space(theme.space.s10);
    let options = [("normal", "Normal"), ("detailed", "Detailed")];
    let width = 2.0
        + options
            .iter()
            .map(|(_, label)| {
                kit::text_width(ui, label, crate::theme::font_medium(theme.text.small))
                    + theme.space.s10 * 2.0
            })
            .sum::<f32>();
    let mut picked = None;
    kit::row(
        ui,
        theme,
        width + 2.0,
        |ui| {
            kit::title_desc(
                ui,
                theme,
                "Log detail",
                "Detailed logs every engine message. Secrets from the Vault are never written.",
            );
        },
        |ui| {
            picked = kit::seg(
                ui,
                theme,
                "general.log_level",
                &options,
                state.log_level,
                None,
            );
        },
    );
    if let Some(error) = &state.log_error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    if let Some(index) = picked
        && index != state.log_level
    {
        state.log_level = index;
        state.log_error = None;
        let input = serde_json::json!({"key": LOG_KEY, "text": options[index].0, "layer": "app"});
        let id = port.act("settings.set", input, cx.person);
        state.waiting.insert(id, Wait::SetLog);
    }

    let logs_dir = state.data_dir.as_ref().map(|dir| dir.join("logs"));
    let logs_path = logs_dir
        .as_ref()
        .map_or_else(|| "—".to_owned(), |dir| dir.display().to_string());
    let size = state.log_bytes.map_or_else(|| "…".to_owned(), bytes_text);
    let open = kit::Btn::new("general.logs.open", "Open log folder");
    let open = if logs_dir.is_some() {
        open
    } else {
        open.disabled("the daemon has not said where the data folder is")
    };
    let copy = kit::Btn::new("general.logs.copy", "Copy diagnostics").protected();
    let copy = if state.copying {
        copy.disabled("reading the doctor report")
    } else {
        copy
    };
    let width = kit::chip_width(ui, theme, &size)
        + open.natural_width(ui, theme)
        + copy.natural_width(ui, theme)
        + theme.space.s6 * 2.0;
    let mut open_logs = false;
    let mut copy_diagnostics = false;
    kit::row(
        ui,
        theme,
        width,
        |ui| {
            path_block(
                ui,
                theme,
                "Log files",
                "Up to 5 files of 2 MiB per process, oldest removed first.",
                &logs_path,
            );
        },
        |ui| {
            copy_diagnostics = copy.clicked(ui, theme);
            ui.add_space(theme.space.s6);
            open_logs = open.clicked(ui, theme);
            ui.add_space(theme.space.s6);
            kit::chip(ui, theme, &size, theme.colors.text_2);
        },
    );
    if open_logs && let Some(dir) = &logs_dir {
        open_folder(ui.ctx(), dir);
    }
    if let Some(error) = &state.diag_error {
        ui.label(
            RichText::new(format!("Could not read the doctor report: {error}"))
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    if copy_diagnostics {
        state.copying = true;
        state.diag_error = None;
        let id = port.read("doctor", serde_json::json!({}), cx.person);
        state.waiting.insert(id, Wait::Doctor);
    }
    if let Some(text) = state.copy_text.take() {
        ui.ctx().copy_text(text);
        *cx.toast = Some(Toast {
            tone: ToastTone::Changed,
            title: "Copied".to_owned(),
            sub: "Diagnostics".to_owned(),
            undo: None,
        });
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(wait) = state.waiting.remove(&id) else {
        return;
    };
    match (wait, result) {
        (Wait::Version, Ok(PortOutcome::Read { outcome, .. })) => {
            if let Ok(view) = decode_view::<VersionView>(outcome)
                && state.data_dir.as_ref() != Some(&view.data_dir)
            {
                state.data_dir = Some(view.data_dir);
                state.data_bytes = None;
                state.log_bytes = None;
            }
        }
        (Wait::Settings, Ok(PortOutcome::Read { outcome, .. })) => {
            state.read_error = None;
            if let Ok(view) = decode_view::<SettingsView>(outcome) {
                for row in view.rows {
                    match row.key.as_str() {
                        WORK_KEY => {
                            state.work_dir = row.value.as_str().map(str::to_owned);
                        }
                        LOG_KEY => {
                            state.log_level = usize::from(row.value.as_str() == Some("detailed"));
                        }
                        START_AT_SIGN_IN => {
                            state.start_at_sign_in = row.value.as_bool() == Some(true);
                        }
                        NOTIFY_FINISHED => {
                            state.notify_finished_off = row.value.as_bool() == Some(false);
                        }
                        NOTIFY_NEEDS_YOU => {
                            state.notify_needs_you_off = row.value.as_bool() == Some(false);
                        }
                        _ => {}
                    }
                }
            }
        }
        (Wait::Settings, Err(why)) => state.read_error = Some(why.clone()),
        (Wait::SetWork, Ok(_)) => {
            state.edit = None;
            state.work_error = None;
            state.stale = true;
        }
        (Wait::SetWork, Err(why)) => state.work_error = Some(why.clone()),
        (Wait::SetLog, Ok(_)) => state.stale = true,
        (Wait::SetNotify, Ok(_)) => state.stale = true,
        (Wait::SetNotify, Err(why)) => {
            state.notify_error = Some(why.clone());
            state.stale = true;
        }
        (Wait::Move, Ok(_)) => state.move_ready = true,
        (Wait::Move, Err(why)) => {
            state.moving = None;
            state.move_error = Some(why.clone());
        }
        (Wait::SetStart, Ok(_)) => state.stale = true,
        (Wait::SetStart, Err(why)) => {
            state.start_error = Some(why.clone());
            state.stale = true;
        }
        (Wait::Doctor, outcome) => {
            state.copying = false;
            match outcome {
                Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<DoctorReport>(outcome)
                {
                    Ok(report) => state.copy_text = Some(super::updates::diagnostics_text(&report)),
                    Err(why) => state.diag_error = Some(why),
                },
                Ok(_) => {
                    state.diag_error = Some("the daemon answered with something else".to_owned())
                }
                Err(why) => state.diag_error = Some(why.clone()),
            }
        }
        (Wait::SetLog, Err(why)) => {
            state.log_error = Some(why.clone());
            state.stale = true;
        }
        _ => {}
    }
}

pub fn reconnected(state: &mut State) {
    state.asked = false;
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == SETTINGS_CHANGED {
        state.stale = true;
    }
}

fn start_measure(state: &mut State, ctx: &egui::Context) {
    if state.sizes.is_none()
        && state.data_bytes.is_none()
        && let Some(dir) = state.data_dir.clone()
    {
        measure(state, ctx, dir);
    }
}
