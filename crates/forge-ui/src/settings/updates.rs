use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Align, Color32, Label, Layout, OpenUrl, RichText, ScrollArea, Ui, vec2};
use forge_core::ipc_health::{DoctorReport, EngineState, VaultState};
use forge_core::release::RELEASES_PAGE;
use forge_core::settings::{CRASH_KEEP, UPDATES_AUTO_CHECK};
use forge_core::surface::health::{UPDATES_CHECK, clock, size};
use forge_core::views_m8::VersionView;
use forge_core::{Event, UnixMs, now_ms};
use serde::Deserialize;
use serde_json::{Value, json};

use super::general::open_folder;
use super::kit::{self, Btn, Switch, TextBox, Tone};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::copy::plural;
use crate::drive::mark::scroll_bars;
use crate::shell::{Toast, ToastTone};
use crate::theme::{Theme, font_regular, font_semibold};

const SETTINGS_SET: &str = "settings.set";
const SETTINGS_CHANGED: &str = "settings.changed";
const NOT_AVAILABLE: &str = "not available";
const VIEW_ROWS: f32 = 14.0;
const NOTES_LINES: usize = 200;
const REPORT_LINES: usize = 400;
const KEEP_MIN: u64 = 1;
const KEEP_MAX: u64 = 50;
const KEEP_DEFAULT: u64 = 10;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const HOW_TO_UPDATE: [&str; 4] = [
    "Open the releases page and download the new setup.",
    "Close Forge.",
    "Run the setup; it keeps your folder, settings and sessions.",
    "Installed tools are left alone.",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Version,
    Updates,
    Doctor,
    Crashes,
    Body,
    Settings,
    Check,
    Switch,
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tint {
    Ok,
    Idle,
    Warn,
    Bad,
}

#[derive(Clone, Debug, Deserialize)]
struct UpdatesView {
    switch_on: bool,
    install_dir: PathBuf,
    #[serde(default)]
    last_check_ms: Option<UnixMs>,
    result: ResultView,
    #[serde(default)]
    checking: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ResultView {
    Never,
    UpToDate {
        #[serde(default)]
        latest: String,
    },
    Available {
        version: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        notes: String,
        #[serde(default)]
        notes_untrusted: String,
        #[serde(default)]
        page: String,
        #[serde(default)]
        published_ms: Option<UnixMs>,
    },
    NoPublicRelease,
    Limited {
        until_ms: UnixMs,
    },
    Failed {
        why: String,
    },
}

#[derive(Clone, Debug)]
struct Notes {
    title: String,
    published: Option<UnixMs>,
    lines: Vec<String>,
}

#[derive(Clone, Debug)]
struct CheckRow {
    key: &'static str,
    name: &'static str,
    tint: Tint,
    text: String,
}

#[derive(Clone, Debug)]
struct DoctorView {
    summary: String,
    tint: Tint,
    rows: Vec<CheckRow>,
    lines: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct CrashRowView {
    name: String,
    at_ms: UnixMs,
    process: String,
    first_line: String,
}

#[derive(Debug, Deserialize)]
struct CrashList {
    #[serde(default)]
    rows: Vec<CrashRowView>,
}

#[derive(Debug, Deserialize)]
struct CrashBody {
    name: String,
    text: String,
}

#[derive(Debug, Deserialize)]
struct SettingRows {
    #[serde(default)]
    rows: Vec<SettingRow>,
}

#[derive(Debug, Deserialize)]
struct SettingRow {
    key: String,
    value: Value,
}

#[derive(Debug, Default)]
pub struct State {
    asked: bool,
    stale: bool,
    sample: bool,
    waiting: HashMap<PortCommandId, Wait>,
    version: Option<VersionView>,
    version_error: Option<String>,
    updates: Option<UpdatesView>,
    updates_error: Option<String>,
    notes: Option<Notes>,
    checking: bool,
    check_error: Option<String>,
    doctor: Option<DoctorView>,
    doctor_error: Option<String>,
    doctor_running: bool,
    report_open: bool,
    crashes: Vec<CrashRowView>,
    crashes_error: Option<String>,
    crash_open: Option<(String, Vec<String>)>,
    want_report: Option<String>,
    keep: u64,
    keep_text: String,
    keep_error: Option<String>,
}

#[derive(Debug, Default)]
struct Todo {
    flip_switch: bool,
    check_now: bool,
    open_releases: Option<String>,
    copy_version: bool,
    run_doctor: bool,
    copy_doctor: bool,
    toggle_report: bool,
    open_folder: bool,
    open_crash: Option<String>,
    close_crash: bool,
    keep: Option<String>,
}

pub fn releases_url(page: &str) -> String {
    let inside = page == RELEASES_PAGE
        || page
            .strip_prefix(RELEASES_PAGE)
            .is_some_and(|rest| rest.starts_with('/'));
    let clean = !page.contains("..") && !page.chars().any(|c| c.is_control() || c.is_whitespace());
    if inside && clean {
        page.to_owned()
    } else {
        RELEASES_PAGE.to_owned()
    }
}

fn civil(days: i64) -> (usize, i64) {
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (usize::try_from(month - 1).unwrap_or(0), day)
}

fn stamp(ms: UnixMs) -> String {
    let secs = ms.div_euclid(1000);
    let (month, day) = civil(secs.div_euclid(86_400));
    let in_day = secs.rem_euclid(86_400);
    format!(
        "{day} {} · {:02}:{:02} UTC",
        MONTHS[month.min(11)],
        in_day / 3_600,
        in_day % 3_600 / 60
    )
}

fn clean_line(line: &str) -> String {
    line.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn unfence(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| {
            !line.starts_with("--- BEGIN untrusted content")
                && !line.starts_with("--- END untrusted content")
        })
        .map(|line| clean_line(line.strip_prefix("| ").unwrap_or(line)))
        .collect()
}

fn build_notes(result: &ResultView) -> Option<Notes> {
    let ResultView::Available {
        version,
        name,
        notes,
        notes_untrusted,
        published_ms,
        ..
    } = result
    else {
        return None;
    };
    let mut lines = if notes_untrusted.is_empty() {
        let mut lines = vec![clean_line(name)];
        lines.extend(notes.lines().map(clean_line));
        lines
    } else {
        unfence(notes_untrusted)
    };
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let title = if lines.is_empty() {
        String::new()
    } else {
        lines.remove(0)
    };
    lines.truncate(NOTES_LINES);
    Some(Notes {
        title: if title.trim().is_empty() {
            format!("Forge {version}")
        } else {
            title
        },
        published: *published_ms,
        lines,
    })
}

fn tint_color(theme: &Theme, tint: Tint) -> Color32 {
    match tint {
        Tint::Ok => theme.colors.ok,
        Tint::Idle => theme.colors.text_muted,
        Tint::Warn => theme.colors.warn,
        Tint::Bad => theme.colors.error,
    }
}

struct Status {
    tint: Tint,
    text: String,
    when: String,
}

fn status_of(view: &UpdatesView, checking: bool) -> Status {
    let found = view
        .last_check_ms
        .map(stamp)
        .map(|at| format!("found {at}"))
        .unwrap_or_default();
    let last = view.last_check_ms.map(stamp).map(|at| {
        if view.switch_on {
            format!("last check {at}")
        } else {
            format!("checked by hand {at}")
        }
    });
    let (tint, text, when) = if checking || view.checking {
        (
            Tint::Idle,
            "Checking…".to_owned(),
            "asking GitHub once".to_owned(),
        )
    } else {
        match &view.result {
            ResultView::Never => (
                Tint::Idle,
                "Never checked".to_owned(),
                "press Check now to look".to_owned(),
            ),
            ResultView::UpToDate { latest } => (
                Tint::Ok,
                "You have the latest version".to_owned(),
                match last {
                    Some(last) if !latest.is_empty() => format!("{last} · latest {latest}"),
                    Some(last) => last,
                    None => String::new(),
                },
            ),
            ResultView::Available { version, .. } => {
                (Tint::Ok, format!("Forge {version} is available"), found)
            }
            ResultView::NoPublicRelease => (
                Tint::Idle,
                "No public release found".to_owned(),
                "the repository may be private or has no release yet; Forge keeps working"
                    .to_owned(),
            ),
            ResultView::Limited { until_ms } => (
                Tint::Warn,
                format!("GitHub is limiting checks until {}", clock(*until_ms)),
                "Forge keeps working; try again then".to_owned(),
            ),
            ResultView::Failed { .. } => (
                Tint::Bad,
                "Could not reach the release feed".to_owned(),
                "Forge keeps working; try again later".to_owned(),
            ),
        }
    };
    Status { tint, text, when }
}

fn row(key: &'static str, name: &'static str, tint: Tint, text: String) -> CheckRow {
    CheckRow {
        key,
        name,
        tint,
        text,
    }
}

fn engine_row(report: &DoctorReport) -> CheckRow {
    let Some(engines) = &report.engines else {
        return row(
            "engines",
            "Engines",
            Tint::Idle,
            "daemon not running".to_owned(),
        );
    };
    if engines.is_empty() {
        return row(
            "engines",
            "Engines",
            Tint::Warn,
            "no engine found on PATH".to_owned(),
        );
    }
    let mut tint = Tint::Ok;
    let mut parts = Vec::new();
    for engine in engines {
        let version = engine.version.as_deref().unwrap_or("?");
        if engine.installed {
            parts.push(format!(
                "{} {version} {}",
                engine.kind,
                engine.state.as_str()
            ));
        } else {
            parts.push(format!("{} not installed", engine.kind));
        }
        tint = tint.max(match engine.state {
            EngineState::Ready => Tint::Ok,
            EngineState::NotInstalled => Tint::Idle,
            EngineState::NotSignedIn | EngineState::Unknown => Tint::Warn,
            EngineState::Failed => Tint::Bad,
        });
    }
    row("engines", "Engines", tint, parts.join(", "))
}

fn doctor_rows(report: &DoctorReport) -> Vec<CheckRow> {
    let forge = &report.forge;
    let build = forge
        .build
        .as_deref()
        .map(|build| format!(" · build {build}"))
        .unwrap_or_default();
    let (forge_tint, release) = if forge.dev_ui_drive {
        (Tint::Warn, " · built with dev-ui-drive")
    } else {
        (Tint::Ok, "")
    };
    let paths = &report.paths;
    let free = paths
        .free_data_bytes
        .map(|bytes| format!(" · {} free", size(bytes)))
        .unwrap_or_default();
    let capped = if paths.walk_capped { "+" } else { "" };
    let system = if paths.on_system_drive {
        " · on the system drive"
    } else {
        ""
    };
    let ipc = &report.ipc;
    let (daemon_tint, daemon) = if ipc.state == "running" {
        let pid = ipc
            .pid
            .map(|pid| format!(" · pid {pid}"))
            .unwrap_or_default();
        let clients = ipc
            .clients
            .map(|count| format!(" · {}", plural(count as usize, "client", "clients")))
            .unwrap_or_default();
        (Tint::Ok, format!("answering{pid}{clients}"))
    } else {
        (Tint::Warn, format!("daemon not running ({})", ipc.state))
    };
    let store = &report.store;
    let (store_tint, store_text) = match (&store.error, store.exists, store.quick_check_ok) {
        (Some(error), _, _) => (Tint::Bad, clean_line(error)),
        (None, false, _) => (Tint::Idle, "no database yet".to_owned()),
        (None, true, false) => (Tint::Bad, "the quick check found errors".to_owned()),
        (None, true, true) => (
            Tint::Ok,
            format!(
                "schema {} of {} · {} · no errors",
                store.schema_version, store.supported, store.journal_mode
            ),
        ),
    };
    let (vault_tint, vault) = match report.vault.state {
        VaultState::Opens => (
            Tint::Ok,
            format!(
                "opens · {}",
                plural(report.vault.entries as usize, "entry", "entries")
            ),
        ),
        VaultState::Absent => (Tint::Idle, "none yet".to_owned()),
        VaultState::Unreadable => (Tint::Bad, "unreadable".to_owned()),
    };
    let tools = if report.tools.is_empty() {
        "no tools installed (optional)".to_owned()
    } else {
        report
            .tools
            .iter()
            .map(|tool| match (&tool.installed, &tool.pinned) {
                (Some(have), Some(pin)) if have != pin => {
                    format!("{} {have} (pinned {pin})", tool.name)
                }
                (Some(have), _) => format!("{} {have}", tool.name),
                (None, _) => format!("{} not installed", tool.name),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (web_tint, web) = match &report.web.webview {
        Some(version) => (Tint::Ok, version.clone()),
        None => (Tint::Warn, "web view not found".to_owned()),
    };
    let remote = match &report.remote {
        Some(remote) => row(
            "remote",
            "Remote",
            Tint::Ok,
            format!(
                "{} · {} · {}",
                remote.mode,
                if remote.listening {
                    "listening"
                } else {
                    "not listening"
                },
                plural(usize::from(remote.phones), "phone", "phones")
            ),
        ),
        None => row(
            "remote",
            "Remote",
            Tint::Idle,
            "daemon not running".to_owned(),
        ),
    };
    let (crash_tint, crashes) = if report.crashes.closed_unexpectedly {
        (Tint::Warn, "Forge closed unexpectedly last time".to_owned())
    } else if report.crashes.count == 0 {
        (Tint::Ok, "none".to_owned())
    } else {
        (
            Tint::Ok,
            plural(report.crashes.count as usize, "report", "reports"),
        )
    };
    vec![
        row(
            "forge",
            "Forge",
            forge_tint,
            format!(
                "{}{build} · protocol {} · schema {} · {} {}{release}",
                forge.version, forge.protocol, forge.schema, forge.os, forge.arch
            ),
        ),
        row(
            "paths",
            "Data folder",
            Tint::Ok,
            format!(
                "{} · {}{capped}{free}{system}",
                paths.data_dir,
                size(paths.data_bytes)
            ),
        ),
        row(
            "paths",
            "Installed in",
            Tint::Ok,
            format!(
                "{} · {}",
                paths.install_dir,
                if paths.installed {
                    "installed by the setup"
                } else {
                    "not installed by the setup"
                }
            ),
        ),
        row("ipc", "Daemon", daemon_tint, daemon),
        row("store", "Store", store_tint, store_text),
        engine_row(report),
        row("vault", "Vault", vault_tint, vault),
        row("tools", "Tools", Tint::Ok, tools),
        row("web", "Web view", web_tint, web),
        remote,
        row("crashes", "Crashes", crash_tint, crashes),
    ]
}

fn doctor_view(report: &DoctorReport, at: UnixMs) -> DoctorView {
    let mut rows = doctor_rows(report);
    for problem in &report.problems {
        if let Some(found) = rows.iter_mut().find(|found| found.key == problem.section) {
            found.tint = found.tint.max(Tint::Warn);
            if !problem.next.is_empty() {
                found
                    .text
                    .push_str(&format!(" · {}", clean_line(&problem.next)));
            }
        }
    }
    let failed = rows.iter().filter(|row| row.tint == Tint::Bad).count();
    let warned = rows.iter().filter(|row| row.tint == Tint::Warn).count();
    let passed = rows.len() - failed - warned;
    let summary = format!(
        "{} · {passed} passed · {} · {failed} failed",
        stamp(at),
        plural(warned, "warning", "warnings")
    );
    let tint = rows.iter().fold(Tint::Ok, |worst, row| worst.max(row.tint));
    let tint = if tint == Tint::Idle { Tint::Ok } else { tint };
    let mut lines = vec![format!("forge doctor · {summary}")];
    lines.extend(rows.iter().map(|row| format!("{}: {}", row.name, row.text)));
    lines.extend(report.problems.iter().map(|problem| {
        format!(
            "problem · {}: {} · next: {}",
            problem.section,
            clean_line(&problem.text),
            clean_line(&problem.next)
        )
    }));
    DoctorView {
        summary,
        tint,
        rows,
        lines,
    }
}

pub(super) fn diagnostics_text(report: &DoctorReport) -> String {
    doctor_view(report, now_ms()).lines.join("\n")
}

fn crash_text(row: &CrashRowView) -> String {
    let who = match row.process.as_str() {
        "window" => "Window",
        "daemon" => "Daemon",
        "mcp-serve" => "MCP server",
        "mcp-proxy" => "MCP proxy",
        other => other,
    };
    format!("{who} stopped: {}", clean_line(&row.first_line))
}

fn report_lines(text: &str) -> Vec<String> {
    text.lines().take(REPORT_LINES).map(clean_line).collect()
}

fn ask(
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &Cx<'_>,
    resource: &str,
    params: Value,
    wait: Wait,
) {
    let id = port.read(resource, params, cx.person);
    state.waiting.insert(id, wait);
}

fn start_reads(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    state.asked = true;
    state.stale = false;
    state.doctor_running = true;
    ask(state, port, cx, "app.version", json!({}), Wait::Version);
    ask(state, port, cx, "updates", json!({}), Wait::Updates);
    ask(state, port, cx, "doctor", json!({}), Wait::Doctor);
    ask(state, port, cx, "crash.reports", json!({}), Wait::Crashes);
    ask(state, port, cx, "settings", json!({}), Wait::Settings);
}

fn refresh_reads(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    state.stale = false;
    ask(state, port, cx, "updates", json!({}), Wait::Updates);
    ask(state, port, cx, "settings", json!({}), Wait::Settings);
}

fn agent_note_text() -> String {
    format!(
        "Agents read updates, doctor and crash.reports with forge_read. {} asks you first, with a card. The update switch is for people only.",
        crate::reach::sentence(crate::reach::UPDATES.asks)
    )
}

fn agent_note(ui: &Ui) {
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(egui::accesskit::Role::Group);
        node.set_author_id("settings.updates");
        node.set_label("Updates");
        node.set_description(agent_note_text());
    });
}

fn viewer(ui: &mut Ui, theme: &Theme, id: &str, lines: &[String]) {
    let row = theme.text.meta * theme.text.line;
    kit::card(ui, theme, None, 10, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let out = ScrollArea::vertical()
            .id_salt(id)
            .max_height(row * VIEW_ROWS)
            .auto_shrink([false, true])
            .show_rows(ui, row, lines.len(), |ui, range| {
                for line in &lines[range] {
                    ui.add(
                        Label::new(
                            RichText::new(line)
                                .monospace()
                                .size(theme.text.meta)
                                .color(theme.colors.text_2),
                        )
                        .truncate(),
                    );
                }
            });
        scroll_bars(ui, out.id);
    });
}

fn version_line(view: &VersionView) -> String {
    let build = view
        .build
        .as_deref()
        .map(|build| format!("build {build} · "))
        .unwrap_or_default();
    format!("{build}protocol {} · schema {}", view.protocol, view.schema)
}

fn copy_text(view: &VersionView) -> String {
    format!(
        "Forge {} · {} · data {}",
        view.version,
        version_line(view),
        view.data_dir.display()
    )
}

fn version_section(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Todo) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        kit::heading(ui, theme, "This version");
        if state.sample {
            kit::chip(ui, theme, "sample data", c.text_muted);
        }
    });
    ui.add_space(theme.space.s10);
    kit::card(ui, theme, None, 12, |ui| {
        match (&state.version, &state.version_error) {
            (Some(view), _) => {
                ui.horizontal(|ui| {
                    ui.set_min_height(theme.sizes.button);
                    ui.label(
                        RichText::new(format!("Forge {}", view.version))
                            .font(font_semibold(theme.text.dense))
                            .color(c.text),
                    );
                    kit::mono(ui, theme, &version_line(view), c.text_muted);
                    kit::right(ui, |ui| {
                        if Btn::new("updates.copy_version", "Copy")
                            .show(ui, theme)
                            .clicked()
                        {
                            todo.copy_version = true;
                        }
                    });
                });
                if let Some(updates) = &state.updates {
                    kit::row_line(ui, theme);
                    ui.horizontal(|ui| {
                        ui.set_min_height(theme.sizes.button);
                        kit::body(ui, theme, "Installed in");
                        kit::mono(
                            ui,
                            theme,
                            &updates.install_dir.display().to_string(),
                            c.text_muted,
                        );
                    });
                }
                kit::row_line(ui, theme);
                ui.horizontal(|ui| {
                    ui.set_min_height(theme.sizes.button);
                    kit::body(ui, theme, "Data folder");
                    kit::mono(
                        ui,
                        theme,
                        &view.data_dir.display().to_string(),
                        c.text_muted,
                    );
                });
            }
            (None, Some(error)) => {
                ui.label(
                    RichText::new(format!("Could not read the version: {error}"))
                        .font(font_regular(theme.text.dense))
                        .color(c.error),
                );
            }
            (None, None) => kit::muted(ui, theme, "Reading the version…"),
        };
    });
}

fn check_section(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Todo) {
    let c = theme.colors;
    kit::heading(ui, theme, "Check for updates");
    ui.add_space(theme.space.s10);
    kit::card(ui, theme, None, 12, |ui| {
        let on = state.updates.as_ref().is_some_and(|view| view.switch_on);
        let off = state.updates.is_none().then_some(NOT_AVAILABLE);
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::body(ui, theme, "Check for updates");
            kit::note(
                ui,
                theme,
                if on {
                    "once a day; only GitHub's release page for Forge is asked"
                } else {
                    "off · Forge never checks on its own"
                },
            );
            kit::right(ui, |ui| {
                let response = Switch::new("updates.check_switch", "Check for updates", on)
                    .off(off)
                    .protected()
                    .action(SETTINGS_SET)
                    .show(ui, theme);
                if response.clicked() {
                    todo.flip_switch = true;
                }
            });
        });
        kit::row_line(ui, theme);
        ui.add_space(theme.space.s10);
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            match &state.updates {
                None => {
                    kit::dot(ui, theme, tint_color(theme, Tint::Idle));
                    kit::muted(ui, theme, "Update status is not available");
                    if let Some(why) = &state.updates_error {
                        kit::note(ui, theme, &clean_line(why));
                    }
                    kit::right(ui, |ui| {
                        Btn::new("updates.check_now", "Check now")
                            .protected()
                            .action(UPDATES_CHECK)
                            .off(Some(NOT_AVAILABLE))
                            .show(ui, theme);
                    });
                }
                Some(view) => {
                    let status = status_of(view, state.checking);
                    kit::dot(ui, theme, tint_color(theme, status.tint));
                    let ink = if status.tint == Tint::Bad {
                        c.error
                    } else {
                        c.text
                    };
                    ui.label(
                        RichText::new(&status.text)
                            .font(font_regular(theme.text.dense))
                            .color(ink),
                    );
                    kit::note(ui, theme, &status.when);
                    kit::right(ui, |ui| match &view.result {
                        ResultView::Available { page, .. } if !state.checking => {
                            if Btn::new("updates.open_releases", "Open releases page")
                                .tone(Tone::Primary)
                                .protected()
                                .show(ui, theme)
                                .clicked()
                            {
                                todo.open_releases = Some(releases_url(page));
                            }
                        }
                        _ => {
                            let busy = (state.checking || view.checking).then_some("checking now");
                            if Btn::new("updates.check_now", "Check now")
                                .protected()
                                .action(UPDATES_CHECK)
                                .off(busy)
                                .show(ui, theme)
                                .clicked()
                            {
                                todo.check_now = true;
                            }
                        }
                    });
                }
            }
        });
        if let Some(ResultView::Failed { why }) = state.updates.as_ref().map(|view| &view.result) {
            kit::note(ui, theme, &clean_line(why));
        }
    });
    if let Some(error) = &state.check_error {
        ui.add_space(theme.space.s6);
        ui.label(
            RichText::new(clean_line(error))
                .font(font_regular(theme.text.small))
                .color(c.error),
        );
    }
}

fn notes_section(ui: &mut Ui, theme: &Theme, state: &State) {
    let c = theme.colors;
    let gap = ui.spacing().item_spacing.x;
    kit::columns(ui, 2, gap, |column, index| {
        if index == 0 {
            kit::card(column, theme, None, 11, |ui| {
                kit::heading(ui, theme, "How to update");
                ui.add_space(theme.space.s8);
                for (number, line) in HOW_TO_UPDATE.iter().enumerate() {
                    ui.label(
                        RichText::new(format!("{}. {line}", number + 1))
                            .font(font_regular(theme.text.dense))
                            .color(c.text_2),
                    );
                    ui.add_space(theme.space.s4);
                }
            });
        } else {
            kit::card(column, theme, None, 11, |ui| {
                kit::heading(ui, theme, "Release notes");
                ui.add_space(theme.space.s8);
                match &state.notes {
                    None => kit::muted(
                        ui,
                        theme,
                        "Release notes appear here when a check finds an update.",
                    ),
                    Some(notes) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&notes.title)
                                    .font(font_semibold(theme.text.dense))
                                    .color(c.text),
                            );
                            if let Some(at) = notes.published {
                                kit::note(ui, theme, &format!("published {}", stamp(at)));
                            }
                        });
                        ui.add_space(theme.space.s6);
                        let out = ScrollArea::vertical()
                            .id_salt("updates.notes")
                            .max_height(theme.text.meta * theme.text.line * VIEW_ROWS)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for line in &notes.lines {
                                    ui.label(
                                        RichText::new(line)
                                            .font(font_regular(theme.text.dense))
                                            .color(c.text_2),
                                    );
                                }
                            });
                        scroll_bars(ui, out.id);
                    }
                }
            });
        }
    });
}

fn doctor_section(ui: &mut Ui, theme: &Theme, state: &State, todo: &mut Todo) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        kit::heading(ui, theme, "forge doctor");
        kit::note(
            ui,
            theme,
            "checks paths, the daemon, the store, engines, tools and C:",
        );
        kit::right(ui, |ui| {
            let busy = state.doctor_running.then_some("running");
            if Btn::new("updates.doctor.run", "Run doctor")
                .tone(Tone::Primary)
                .off(busy)
                .show(ui, theme)
                .clicked()
            {
                todo.run_doctor = true;
            }
        });
    });
    ui.add_space(theme.space.s10);
    kit::card(ui, theme, None, 12, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            let ready = state.doctor.as_ref();
            match (ready, state.doctor_running, &state.doctor_error) {
                (_, true, _) => {
                    kit::dot(ui, theme, c.text_muted);
                    kit::muted(ui, theme, "Running…");
                }
                (Some(doctor), false, _) => {
                    kit::dot(ui, theme, tint_color(theme, doctor.tint));
                    kit::body(ui, theme, &doctor.summary);
                }
                (None, false, Some(error)) => {
                    kit::dot(ui, theme, c.text_muted);
                    kit::muted(ui, theme, "The doctor is not available");
                    kit::note(ui, theme, &clean_line(error));
                }
                (None, false, None) => {
                    kit::dot(ui, theme, c.text_muted);
                    kit::muted(ui, theme, "The doctor has not run yet");
                }
            }
            let none = ready.is_none().then_some("run the doctor first");
            kit::right(ui, |ui| {
                let label = if state.report_open {
                    "Close report"
                } else {
                    "Open report"
                };
                if Btn::new("updates.doctor.open", label)
                    .off(none)
                    .show(ui, theme)
                    .clicked()
                {
                    todo.toggle_report = true;
                }
                if Btn::new("updates.doctor.copy", "Copy as text")
                    .off(none)
                    .show(ui, theme)
                    .clicked()
                {
                    todo.copy_doctor = true;
                }
            });
        });
        if let Some(doctor) = &state.doctor {
            let name_width = theme.space.s22 * 6.0;
            for check in &doctor.rows {
                kit::row_line(ui, theme);
                ui.horizontal(|ui| {
                    ui.set_min_height(theme.sizes.button);
                    kit::dot(ui, theme, tint_color(theme, check.tint));
                    ui.allocate_ui_with_layout(
                        vec2(name_width, theme.sizes.button),
                        Layout::left_to_right(Align::Center),
                        |ui| kit::body(ui, theme, check.name),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(&check.text)
                                .font(font_regular(theme.text.small))
                                .color(c.text_muted),
                        )
                        .truncate(),
                    );
                });
            }
        }
    });
    if state.report_open
        && let Some(doctor) = &state.doctor
    {
        ui.add_space(theme.space.s8);
        viewer(ui, theme, "updates.doctor.report", &doctor.lines);
    }
}

fn crash_section(ui: &mut Ui, theme: &Theme, state: &mut State, todo: &mut Todo) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        kit::heading(ui, theme, "Crash reports");
        kit::note(
            ui,
            theme,
            &format!(
                "{} · keeps the last",
                plural(state.crashes.len(), "report", "reports")
            ),
        );
        let response = TextBox::new("updates.crash.keep", "Crash reports to keep")
            .width(theme.space.s22 * 2.0)
            .mono(true)
            .show(ui, theme, &mut state.keep_text);
        if response.lost_focus() && state.keep_text.trim() != state.keep.to_string() {
            todo.keep = Some(state.keep_text.clone());
        }
        kit::right(ui, |ui| {
            let off = state.version.is_none().then_some(NOT_AVAILABLE);
            if Btn::new("updates.crash.open_folder", "Open folder")
                .protected()
                .off(off)
                .show(ui, theme)
                .clicked()
            {
                todo.open_folder = true;
            }
        });
    });
    if let Some(error) = &state.keep_error {
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(c.error),
        );
    }
    ui.add_space(theme.space.s10);
    kit::card(ui, theme, None, 12, |ui| {
        if let Some(version) = &state.version {
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                kit::body(ui, theme, "Folder");
                kit::mono(
                    ui,
                    theme,
                    &version.data_dir.join("crashes").display().to_string(),
                    c.text_muted,
                );
            });
        }
        if state.crashes.is_empty() {
            if state.version.is_some() {
                kit::row_line(ui, theme);
            }
            ui.set_min_height(theme.sizes.button);
            match &state.crashes_error {
                Some(error) => kit::muted(
                    ui,
                    theme,
                    &format!("Crash reports are not available: {}", clean_line(error)),
                ),
                None => kit::muted(ui, theme, "No crash reports."),
            }
        }
        let time_width = theme.space.s22 * 6.0;
        for crash in &state.crashes {
            kit::row_line(ui, theme);
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                ui.allocate_ui_with_layout(
                    vec2(time_width, theme.sizes.button),
                    Layout::left_to_right(Align::Center),
                    |ui| kit::muted(ui, theme, &stamp(crash.at_ms)),
                );
                let id = format!("updates.crash.open:{}", crash.name);
                let button = Btn::new(&id, "Open").small();
                let room =
                    (ui.available_width() - button.natural_width(ui, theme) - theme.space.s10)
                        .max(0.0);
                ui.allocate_ui_with_layout(
                    vec2(room, theme.sizes.button),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(crash_text(crash))
                                    .font(font_regular(theme.text.dense))
                                    .color(c.text),
                            )
                            .truncate(),
                        );
                    },
                );
                kit::right(ui, |ui| {
                    if button.show(ui, theme).clicked() {
                        todo.open_crash = Some(crash.name.clone());
                    }
                });
            });
        }
    });
    if let Some((name, lines)) = &state.crash_open {
        ui.add_space(theme.space.s8);
        ui.horizontal(|ui| {
            kit::note(ui, theme, name);
            kit::right(ui, |ui| {
                if Btn::new("updates.crash.close", "Close")
                    .small()
                    .show(ui, theme)
                    .clicked()
                {
                    todo.close_crash = true;
                }
            });
        });
        ui.add_space(theme.space.s4);
        viewer(ui, theme, "updates.crash.report", lines);
    }
    ui.add_space(theme.space.s8);
    kit::note(
        ui,
        theme,
        "Reports stay on this computer. Nothing is sent; attach one to a bug report yourself if you want to.",
    );
}

fn commit_keep(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>, text: &str) {
    let text = text.trim();
    match text.parse::<u64>() {
        Ok(number) if (KEEP_MIN..=KEEP_MAX).contains(&number) => {
            state.keep_error = None;
            state.keep_text = number.to_string();
            if number != state.keep {
                state.keep = number;
                let input = json!({"key": CRASH_KEEP, "number": number, "layer": "app"});
                let id = port.act(SETTINGS_SET, input, cx.person);
                state.waiting.insert(id, Wait::Keep);
            }
        }
        _ => {
            state.keep_error = Some(format!("Keep between {KEEP_MIN} and {KEEP_MAX} reports."));
            state.keep_text = state.keep.to_string();
        }
    }
}

fn run_todo(ui: &Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>, mut todo: Todo) {
    if todo.flip_switch
        && let Some(view) = &mut state.updates
    {
        view.switch_on = !view.switch_on;
        state.check_error = None;
        let input = json!({"key": UPDATES_AUTO_CHECK, "flag": view.switch_on, "layer": "app"});
        let id = port.act(SETTINGS_SET, input, cx.person);
        state.waiting.insert(id, Wait::Switch);
    }
    if todo.check_now {
        state.check_error = None;
        state.checking = true;
        let id = port.act(UPDATES_CHECK, json!({}), cx.person);
        state.waiting.insert(id, Wait::Check);
    }
    if let Some(url) = todo.open_releases.take() {
        ui.ctx().open_url(OpenUrl::new_tab(url));
    }
    if todo.copy_version
        && let Some(view) = &state.version
    {
        ui.ctx().copy_text(copy_text(view));
        *cx.toast = Some(Toast {
            tone: ToastTone::Changed,
            title: "Copied".to_owned(),
            sub: format!("Forge {}", view.version),
            undo: None,
        });
    }
    if todo.run_doctor {
        state.doctor_running = true;
        state.doctor_error = None;
        ask(state, port, cx, "doctor", json!({}), Wait::Doctor);
    }
    if todo.copy_doctor
        && let Some(doctor) = &state.doctor
    {
        ui.ctx().copy_text(doctor.lines.join("\n"));
        *cx.toast = Some(Toast {
            tone: ToastTone::Changed,
            title: "Copied".to_owned(),
            sub: "Doctor report".to_owned(),
            undo: None,
        });
    }
    if todo.toggle_report {
        state.report_open = !state.report_open;
    }
    if todo.open_folder
        && let Some(view) = &state.version
    {
        open_folder(ui.ctx(), &view.data_dir.join("crashes"));
    }
    if let Some(name) = todo.open_crash.take() {
        ask(
            state,
            port,
            cx,
            "crash.reports",
            json!({"name": name}),
            Wait::Body,
        );
    }
    if todo.close_crash {
        state.crash_open = None;
    }
    if let Some(text) = todo.keep.take() {
        commit_keep(state, port, cx, &text);
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if !state.asked {
        start_reads(state, port, cx);
    } else if state.stale {
        refresh_reads(state, port, cx);
    }
    if let Some(name) = state.want_report.take() {
        ask(
            state,
            port,
            cx,
            "crash.reports",
            json!({"name": name}),
            Wait::Body,
        );
    }
    if state.keep == 0 {
        state.keep = KEEP_DEFAULT;
        state.keep_text = KEEP_DEFAULT.to_string();
    }
    agent_note(ui);
    kit::page_header(
        ui,
        &theme,
        Page::Updates.title(),
        "Forge checks for updates only when you turn it on, and downloads nothing: you get the new version from the releases page.",
    );
    let mut todo = Todo::default();
    ui.add_space(theme.space.s22);
    version_section(ui, &theme, state, &mut todo);
    ui.add_space(theme.space.s22);
    check_section(ui, &theme, state, &mut todo);
    ui.add_space(theme.space.s12);
    notes_section(ui, &theme, state);
    ui.add_space(theme.space.s22);
    doctor_section(ui, &theme, state, &mut todo);
    ui.add_space(theme.space.s22);
    crash_section(ui, &theme, state, &mut todo);
    run_todo(ui, state, port, cx, todo);
}

fn read_of<T: serde::de::DeserializeOwned>(
    result: &Result<PortOutcome, String>,
) -> Result<T, String> {
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => decode_view::<T>(outcome),
        Ok(_) => Err("the daemon answered with something else".to_owned()),
        Err(message) => Err(message.clone()),
    }
}

fn apply_updates(state: &mut State, result: &Result<PortOutcome, String>) {
    match read_of::<UpdatesView>(result) {
        Ok(view) => {
            state.notes = build_notes(&view.result);
            state.updates = Some(view);
            state.updates_error = None;
        }
        Err(message) => {
            state.updates = None;
            state.notes = None;
            state.updates_error = Some(message);
        }
    }
}

fn apply_keep(state: &mut State, result: &Result<PortOutcome, String>) {
    if let Ok(rows) = read_of::<SettingRows>(result) {
        let keep = rows
            .rows
            .iter()
            .find(|row| row.key == CRASH_KEEP)
            .and_then(|row| row.value.as_u64())
            .unwrap_or(KEEP_DEFAULT);
        state.keep = keep;
        state.keep_text = keep.to_string();
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(wait) = state.waiting.remove(&id) else {
        return;
    };
    match wait {
        Wait::Version => match read_of::<VersionView>(result) {
            Ok(view) => {
                state.version = Some(view);
                state.version_error = None;
            }
            Err(message) => state.version_error = Some(message),
        },
        Wait::Updates => apply_updates(state, result),
        Wait::Doctor => {
            state.doctor_running = false;
            match read_of::<DoctorReport>(result) {
                Ok(report) => {
                    state.doctor = Some(doctor_view(&report, now_ms()));
                    state.doctor_error = None;
                }
                Err(message) => state.doctor_error = Some(message),
            }
        }
        Wait::Crashes => match read_of::<CrashList>(result) {
            Ok(list) => {
                state.crashes = list.rows;
                state.crashes_error = None;
            }
            Err(message) => {
                state.crashes.clear();
                state.crashes_error = Some(message);
            }
        },
        Wait::Body => match read_of::<CrashBody>(result) {
            Ok(body) => state.crash_open = Some((body.name, report_lines(&body.text))),
            Err(message) => {
                state.crashes_error = Some(format!("Could not open the report: {message}"));
            }
        },
        Wait::Settings => apply_keep(state, result),
        Wait::Check => {
            state.checking = false;
            state.stale = true;
            if let Err(message) = result {
                state.check_error = Some(message.clone());
            }
        }
        Wait::Switch => match result {
            Ok(_) => state.stale = true,
            Err(message) => {
                if let Some(view) = &mut state.updates {
                    view.switch_on = !view.switch_on;
                }
                state.check_error = Some(message.clone());
            }
        },
        Wait::Keep => match result {
            Ok(_) => state.stale = true,
            Err(message) => {
                state.stale = true;
                state.keep_error = Some(message.clone());
            }
        },
    }
}

pub fn reconnected(state: &mut State) {
    state.asked = false;
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == SETTINGS_CHANGED
        && matches!(
            event.payload.get("key").and_then(Value::as_str),
            Some(UPDATES_AUTO_CHECK | CRASH_KEEP)
        )
    {
        state.stale = true;
    }
}

impl State {
    pub fn open_report(&mut self, name: Option<String>) {
        self.want_report = name;
        self.crash_open = None;
    }

    pub fn load_sample(&mut self) {
        let now = now_ms();
        let hour = 3_600_000;
        self.asked = true;
        self.sample = true;
        self.version = Some(VersionView {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            build: Some("1a2b3c4".to_owned()),
            protocol: forge_core::ipc::PROTOCOL_VERSION,
            schema: 13,
            data_dir: PathBuf::from("D:\\Forge\\data"),
        });
        let patch = env!("CARGO_PKG_VERSION_PATCH")
            .parse::<u32>()
            .unwrap_or_default();
        let next = format!(
            "{}.{}.{}",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            patch + 1
        );
        let result = ResultView::Available {
            name: format!("Forge {next}"),
            version: next,
            notes: "Planner cards follow a hand-off.\nCode index: faster first sync.\nFix: the terminal kept a closed tab's size.".to_owned(),
            notes_untrusted: String::new(),
            page: RELEASES_PAGE.to_owned(),
            published_ms: Some(now - 20 * hour),
        };
        self.notes = build_notes(&result);
        self.updates = Some(UpdatesView {
            switch_on: false,
            install_dir: PathBuf::from("D:\\Apps\\Forge"),
            last_check_ms: Some(now - hour),
            result,
            checking: false,
        });
        let check = |key, name, tint, text: &str| row(key, name, tint, text.to_owned());
        let rows = vec![
            check(
                "paths",
                "Data folder",
                Tint::Ok,
                "D:\\Forge\\data · 38 MB · 212 GB free",
            ),
            check(
                "ipc",
                "Daemon",
                Tint::Ok,
                "answering · pid 4120 · 2 clients",
            ),
            check(
                "store",
                "Store",
                Tint::Ok,
                "schema 13 of 13 · wal · no errors",
            ),
            check(
                "engines",
                "Engines",
                Tint::Ok,
                "claude 2.1 ready, codex 0.9 ready",
            ),
            check(
                "tools",
                "Tools",
                Tint::Warn,
                "codegraph not installed (optional) · Settings › Code index",
            ),
            check("web", "Web view", Tint::Ok, "131.0"),
        ];
        let mut lines = vec!["forge doctor · sample".to_owned()];
        lines.extend(rows.iter().map(|row| format!("{}: {}", row.name, row.text)));
        self.doctor = Some(DoctorView {
            summary: format!("{} · 5 passed · 1 warning · 0 failed", stamp(now)),
            tint: Tint::Warn,
            rows,
            lines,
        });
        self.crashes = vec![
            CrashRowView {
                name: "20261205-221400-window-4120.txt".to_owned(),
                at_ms: now - 72 * hour,
                process: "window".to_owned(),
                first_line: "index out of range in editor tabs".to_owned(),
            },
            CrashRowView {
                name: "20261201-090200-daemon-2210.txt".to_owned(),
                at_ms: now - 168 * hour,
                process: "daemon".to_owned(),
                first_line: "the store was locked by another process".to_owned(),
            },
        ];
        self.keep = KEEP_DEFAULT;
        self.keep_text = KEEP_DEFAULT.to_string();
    }
}
