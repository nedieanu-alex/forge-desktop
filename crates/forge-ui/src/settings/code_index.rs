use std::path::{Path, PathBuf};

use egui::{Color32, RichText, Ui};
use forge_core::index::{
    BenchRow, IndexCall, IndexKind, IndexPhase, IndexReply, IndexView, InstallPlan,
};
use forge_core::ipc_settings::SettingsView;
use forge_core::views_m8::InstallRow;
use forge_core::{Event, Project, ProjectId};
use serde::Deserialize;
use serde_json::json;

use super::kit::{self, Btn, Tone};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::AgentControl;
use crate::index_install::{dest_needs_c_confirm, size_mb};
use crate::shell::Goto;
use crate::theme::{Theme, font_regular, font_semibold};

const TOOL: &str = "codegraph";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Light {
    Ok,
    Warn,
    Error,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProjectRow {
    id: ProjectId,
    name: String,
    backend: &'static str,
    light: Light,
    status: String,
    files: String,
    lives: String,
    action: Option<&'static str>,
}

#[derive(Clone, Debug, Default)]
struct Form {
    dest: String,
    plan: Option<InstallPlan>,
    c_confirmed: bool,
    failed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    Status,
    Projects,
    Installs,
    Plan(String),
    Install,
    Refresh,
    SetAuto,
    Remove,
    Settings,
    SetBackend,
    Bench,
}

const BACKEND_KEY: &str = "index.backend";
const BACKEND_CHOICES: [&str; 3] = ["index3d", "codegraph", "none"];

#[derive(Deserialize)]
struct BenchData {
    rows: Vec<BenchRow>,
}

#[derive(Debug, Default)]
pub struct State {
    backend_setting: Option<usize>,
    bench_rows: Vec<BenchRow>,
    bench_text: String,
    report_open: bool,
    view: Option<IndexView>,
    projects: Vec<Project>,
    codegraph: Option<InstallRow>,
    rows: Vec<ProjectRow>,
    form: Form,
    installing: bool,
    removing: bool,
    error: Option<String>,
    pending: Vec<(PortCommandId, Op)>,
    seen: u64,
    loaded: bool,
    outdated: bool,
}

#[derive(Deserialize)]
struct InstallsData {
    rows: Vec<InstallRow>,
}

fn backend_name(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::None => "None",
        IndexKind::CodeGraph => "CodeGraph",
        IndexKind::Index3d => "3D index",
    }
}

fn row_for(
    id: ProjectId,
    name: String,
    root: Option<&Path>,
    phase: &IndexPhase,
    backend: IndexKind,
    auto: bool,
) -> ProjectRow {
    let (light, status, files, action) = match phase {
        IndexPhase::Ready { files, .. } => (
            Light::Ok,
            if auto { "synced · auto" } else { "synced" }.to_owned(),
            kit::thousands(u64::from(*files)),
            Some("Reindex"),
        ),
        IndexPhase::Building {
            files: Some((done, total)),
            ..
        } => (
            Light::Warn,
            format!("indexing · {done} of {total}"),
            "—".to_owned(),
            None,
        ),
        IndexPhase::Building { pct: Some(pct), .. } => (
            Light::Warn,
            format!("indexing · {pct}%"),
            "—".to_owned(),
            None,
        ),
        IndexPhase::Building { pct: None, .. } => {
            (Light::Warn, "indexing".to_owned(), "—".to_owned(), None)
        }
        IndexPhase::Queued => (Light::Warn, "queued".to_owned(), "—".to_owned(), None),
        IndexPhase::Syncing { files } => (
            Light::Warn,
            "syncing".to_owned(),
            kit::thousands(u64::from(*files)),
            None,
        ),
        IndexPhase::Stale { .. } => (
            Light::Warn,
            "stale · files changed".to_owned(),
            "—".to_owned(),
            Some("Reindex"),
        ),
        IndexPhase::Failed { message } => (
            Light::Error,
            format!("error · {message}"),
            "—".to_owned(),
            Some("Retry"),
        ),
        IndexPhase::Off => (Light::Idle, "off".to_owned(), "—".to_owned(), None),
        IndexPhase::NotInstalled => (Light::Idle, "not indexed".to_owned(), "—".to_owned(), None),
    };
    let lives = match (backend, root) {
        (IndexKind::CodeGraph, Some(root)) => format!(
            "{}{}",
            root.join(".codegraph").display(),
            std::path::MAIN_SEPARATOR
        ),
        (IndexKind::Index3d, Some(root)) => format!(
            "{}{}",
            root.join(".forge").join("index").display(),
            std::path::MAIN_SEPARATOR
        ),
        _ => "—".to_owned(),
    };
    ProjectRow {
        id,
        name,
        backend: backend_name(backend),
        light,
        status,
        files,
        lives,
        action,
    }
}

impl State {
    fn picked(&self) -> usize {
        self.backend_setting.unwrap_or(0)
    }

    fn picked_kind(&self) -> IndexKind {
        IndexKind::from_setting(BACKEND_CHOICES.get(self.picked()).copied())
    }

    fn rebuild(&mut self) {
        let Some(view) = &self.view else {
            self.rows.clear();
            return;
        };
        let mut rows = Vec::new();
        for (id, phase) in &view.projects {
            let project = self.projects.iter().find(|project| project.id == *id);
            let name = project.map_or_else(|| format!("Project {}", id.0), |p| p.name.clone());
            let backend = view
                .backends
                .iter()
                .find(|(project, _)| project == id)
                .map_or(view.backend, |(_, kind)| *kind);
            rows.push(row_for(
                *id,
                name,
                project.map(|p| p.root.as_path()),
                phase,
                backend,
                view.auto,
            ));
        }
        let picked = self.picked_kind();
        for project in &self.projects {
            if view.projects.iter().any(|(id, _)| *id == project.id) {
                continue;
            }
            let mut row = row_for(
                project.id,
                project.name.clone(),
                Some(project.root.as_path()),
                &IndexPhase::NotInstalled,
                picked,
                view.auto,
            );
            if picked != IndexKind::None {
                "indexed when opened".clone_into(&mut row.status);
            }
            rows.push(row);
        }
        self.rows = rows;
    }

    fn load(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        self.loaded = true;
        self.pending
            .push((port.index_call(IndexCall::Status), Op::Status));
        self.pending.push((port.list_projects(), Op::Projects));
        self.pending
            .push((port.read("installs", json!({}), cx.person), Op::Installs));
        self.pending
            .push((port.read("settings", json!({}), cx.person), Op::Settings));
        self.pending
            .push((port.read("bench.reports", json!({}), cx.person), Op::Bench));
    }

    fn take(&mut self, id: PortCommandId) -> Option<Op> {
        let at = self
            .pending
            .iter()
            .position(|(pending, _)| *pending == id)?;
        Some(self.pending.remove(at).1)
    }
}

fn light_color(theme: &Theme, light: Light) -> Color32 {
    match light {
        Light::Ok => theme.colors.ok,
        Light::Warn => theme.colors.warn,
        Light::Error => theme.colors.error,
        Light::Idle => theme.colors.dot_idle,
    }
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if kit::revisited(ui, &mut state.seen) {
        state.loaded = false;
    }
    if !state.loaded {
        state.load(port, cx);
    } else if state.outdated {
        state
            .pending
            .push((port.index_call(IndexCall::Status), Op::Status));
    }
    state.outdated = false;
    kit::page_header(
        ui,
        &theme,
        Page::CodeIndex.title(),
        "Agents find code through one index tool instead of opening file after file. Nothing is installed until you ask.",
    );
    ui.add_space(theme.space.s22);
    if let Some(error) = &state.error {
        kit::card(ui, &theme, Some(theme.colors.error), 11, |ui| {
            ui.label(
                RichText::new(error.as_str())
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.error),
            );
        });
        ui.add_space(theme.space.s12);
    }
    backend_section(ui, state, port, cx);
    ui.add_space(theme.space.s22);
    match state.picked_kind() {
        IndexKind::CodeGraph => {
            install_section(ui, state, port, cx);
            ui.add_space(theme.space.s22);
        }
        IndexKind::Index3d => {
            project_section(ui, state, port, cx);
            ui.add_space(theme.space.s22);
        }
        IndexKind::None => {}
    }
    sync_section(ui, state, port, cx);
    ui.add_space(theme.space.s22);
    projects_section(ui, state, port, cx);
}

fn benchmark_line(rows: &[BenchRow]) -> String {
    rows.iter()
        .max_by(|a, b| a.date.cmp(&b.date).then_with(|| b.name.cmp(&a.name)))
        .map_or_else(
            || "none yet".to_owned(),
            |row| format!("{} · {} · {}", row.date, row.name, row.headline),
        )
}

fn backend_section(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "Backend");
        kit::note(
            ui,
            &theme,
            "for every project, unless a project picks its own",
        );
    });
    ui.add_space(theme.space.s10);
    let selected = state.picked();
    let items = [
        ("3d", "3D index"),
        ("codegraph", "CodeGraph"),
        ("none", "None"),
    ];
    let picked = kit::Seg::new("code_index.backend", &items, Some(selected))
        .action("settings.set")
        .protected()
        .show(ui, &theme);
    ui.add_space(theme.space.s10);
    let line = benchmark_line(&state.bench_rows);
    let has_report = !state.bench_rows.is_empty();
    let mut toggle_report = false;
    kit::card(ui, &theme, None, 11, |ui| {
        let (title, desc) = match selected {
            1 => (
                "CodeGraph (MIT)",
                "Builds a symbol graph per repo and keeps it in sync as files change. Agents get codegraph_explore.",
            ),
            0 => (
                "3D index (built into Forge)",
                "Reads the code in each project and keeps a map of its files and symbols up to date as you work. An agent asks one question and gets the matching code with file names and line numbers. It is built in, so nothing is downloaded. Agents get index_explore. It reads Rust, TypeScript, JavaScript, Python, Vue, Svelte, Go, Java, Kotlin, C, C++, C#, Ruby, PHP, Swift, SQL, shell, PowerShell, protobuf, GraphQL, Markdown and SCSS.",
            ),
            _ => (
                "No index",
                "Agents read files with their own tools. Simplest, and the most tokens per question.",
            ),
        };
        ui.label(
            RichText::new(title)
                .font(font_semibold(theme.text.dense))
                .color(c.text),
        );
        kit::muted(ui, &theme, desc);
        ui.add_space(theme.space.s6);
        kit::row_line(ui, &theme);
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::muted(ui, &theme, "Last benchmark");
            kit::body(ui, &theme, &line);
            kit::right(ui, |ui| {
                let label = if state.report_open {
                    "Close report"
                } else {
                    "Open report"
                };
                if Btn::new("code_index.benchmark.open", label)
                    .off((!has_report).then_some("no benchmark report yet"))
                    .show(ui, &theme)
                    .clicked()
                {
                    toggle_report = true;
                }
            });
        });
        if state.report_open {
            ui.add_space(theme.space.s6);
            kit::row_line(ui, &theme);
            kit::mono(ui, &theme, &state.bench_text, c.text_muted);
        }
    });
    if toggle_report {
        state.report_open = !state.report_open;
    }
    if let Some(index) = picked
        && Some(index) != state.backend_setting
        && let Some(choice) = BACKEND_CHOICES.get(index)
    {
        let input = json!({"key": BACKEND_KEY, "text": choice, "layer": "app"});
        let id = port.act("settings.set", input, cx.person);
        state.pending.push((id, Op::SetBackend));
        state.backend_setting = Some(index);
        state.rebuild();
    }
}

fn ago_text(synced_ms: i64) -> String {
    if synced_ms <= 0 {
        return "—".to_owned();
    }
    let minutes = (forge_core::now_ms() - synced_ms).max(0) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..=59 => format!("{minutes}m ago"),
        _ => format!("{}h ago", minutes / 60),
    }
}

fn project_facts(view: &IndexView, project: ProjectId) -> Vec<(&'static str, String)> {
    let phase = view
        .projects
        .iter()
        .find(|(id, _)| *id == project)
        .map(|(_, phase)| phase);
    let detail = view
        .details
        .iter()
        .find(|(id, _)| *id == project)
        .map(|(_, line)| line.as_str());
    let status = match phase {
        Some(IndexPhase::Ready { .. }) => "ready".to_owned(),
        Some(IndexPhase::Queued) => "waiting to start".to_owned(),
        Some(IndexPhase::Building { .. }) => match detail {
            Some(files) => format!("building · {files}"),
            None => "building".to_owned(),
        },
        Some(IndexPhase::Syncing { .. }) => "syncing".to_owned(),
        Some(IndexPhase::Stale { .. }) => "files changed, not synced yet".to_owned(),
        Some(IndexPhase::Failed { message }) => format!("failed: {message}"),
        Some(IndexPhase::Off) => "automatic sync is off".to_owned(),
        Some(IndexPhase::NotInstalled) | None => "not built yet".to_owned(),
    };
    let mut facts = vec![("Status", status)];
    if let Some(IndexPhase::Ready {
        files,
        symbols,
        synced_ms,
    }) = phase
    {
        facts.push(("Files", kit::thousands(u64::from(*files))));
        facts.push(("Symbols", kit::thousands(u64::from(*symbols))));
        facts.push(("Last sync", ago_text(*synced_ms)));
    }
    let size = detail.and_then(|line| {
        line.split(" · ")
            .find_map(|part| part.strip_suffix(" on disk"))
    });
    if let Some(size) = size {
        facts.push(("Size on disk", size.to_owned()));
    }
    facts
}

fn project_section(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    kit::heading(ui, &theme, "This project");
    ui.add_space(theme.space.s10);
    let Some(view) = &state.view else {
        kit::muted(ui, &theme, "Reading the index status…");
        return;
    };
    let Some(project) = cx.project else {
        kit::muted(ui, &theme, "Open a folder and its index builds by itself.");
        return;
    };
    let facts = project_facts(view, project);
    let mut rebuild = false;
    kit::card(ui, &theme, None, 11, |ui| {
        for (label, value) in &facts {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(96.0, theme.text.small * theme.text.line),
                    egui::Sense::hover(),
                );
                kit::cell(
                    ui,
                    rect,
                    label,
                    font_regular(theme.text.small),
                    c.text_muted,
                );
                kit::cell_wrapped(ui, &theme, value);
            });
        }
        ui.add_space(theme.space.s6);
        kit::row_line(ui, &theme);
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::note(ui, &theme, "Kept in .forge\\index\\, ignored by git.");
            kit::right(ui, |ui| {
                if Btn::new("code_index.rebuild", "Rebuild")
                    .action("index.refresh")
                    .show(ui, &theme)
                    .clicked()
                {
                    rebuild = true;
                }
            });
        });
    });
    if rebuild {
        let id = port.index_call(IndexCall::Refresh {
            project,
            full: true,
        });
        state.pending.push((id, Op::Refresh));
    }
}

fn install_section(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    kit::heading(ui, &theme, "Install");
    ui.add_space(theme.space.s10);
    let installed = state
        .view
        .as_ref()
        .is_some_and(|view| view.codegraph_installed);
    if state.view.is_none() {
        kit::muted(ui, &theme, "Reading the index status…");
        return;
    }
    if installed {
        installed_card(ui, state, port, cx);
        return;
    }
    if let Some(message) = state.form.failed.clone() {
        kit::card(ui, &theme, Some(c.error), 11, |ui| {
            ui.horizontal(|ui| {
                kit::dot(ui, &theme, c.error);
                ui.vertical(|ui| {
                    kit::body(ui, &theme, &format!("Install failed: {message}"));
                    kit::note(
                        ui,
                        &theme,
                        "Check the folder and the connection, then try again.",
                    );
                });
                kit::right(ui, |ui| {
                    if Btn::new("code_index.install.retry", "Try again")
                        .tone(Tone::Primary)
                        .show(ui, &theme)
                        .clicked()
                    {
                        state.form.failed = None;
                    }
                    if Btn::new("code_index.install.copy", "Copy details")
                        .show(ui, &theme)
                        .clicked()
                    {
                        ui.ctx().copy_text(message.clone());
                    }
                });
            });
        });
        return;
    }
    let mut check = false;
    let mut install: Option<(PathBuf, String, bool)> = None;
    let installing = state.installing;
    kit::card(ui, &theme, None, 11, |ui| {
        kit::body(
            ui,
            &theme,
            "CodeGraph is not installed. Nothing is downloaded until you click Install.",
        );
        ui.add_space(theme.space.s8);
        let form = &mut state.form;
        let (version, source, download) = match &form.plan {
            Some(plan) => (plan.version.clone(), plan.url.clone(), size_mb(plan.size)),
            None => ("—".to_owned(), "—".to_owned(), "—".to_owned()),
        };
        for (label, value) in [
            (
                "Source",
                format!("CodeGraph's GitHub release, pinned {version} (MIT)"),
            ),
            ("Download", download),
            ("From", source),
        ] {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(80.0, theme.text.small * theme.text.line),
                    egui::Sense::hover(),
                );
                kit::cell(
                    ui,
                    rect,
                    label,
                    font_regular(theme.text.small),
                    c.text_muted,
                );
                kit::cell_wrapped(ui, &theme, &value);
            });
        }
        ui.add_space(theme.space.s6);
        ui.horizontal(|ui| {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(80.0, theme.sizes.button), egui::Sense::hover());
            kit::cell(
                ui,
                rect,
                "Folder",
                font_regular(theme.text.small),
                c.text_muted,
            );
            let width = (ui.available_width() - 120.0).max(120.0);
            let field = egui::TextEdit::singleline(&mut form.dest)
                .font(egui::FontId::monospace(theme.text.meta))
                .hint_text("a folder outside C:\\Users")
                .desired_width(width);
            let response = ui.add_enabled(!installing, field);
            AgentControl::text_input("code_index.install.dest", "Install folder")
                .attach(ui, &response);
            if response.changed() {
                form.plan = None;
                form.c_confirmed = false;
            }
            let empty = form.dest.trim().is_empty();
            if kit::entered(&response) && !empty && !installing {
                check = true;
            }
            if Btn::new("code_index.install.check", "Check folder")
                .off(if installing {
                    Some("installing")
                } else if empty {
                    Some("type a folder first")
                } else {
                    None
                })
                .show(ui, &theme)
                .clicked()
            {
                check = true;
            }
        });
        let dest = PathBuf::from(form.dest.trim());
        let system = form.plan.is_some() && dest_needs_c_confirm(&dest);
        if system {
            ui.add_space(theme.space.s6);
            if kit::Check::new(
                "code_index.install.c_confirm",
                "Install on the system drive anyway",
                form.c_confirmed,
            )
            .text("This folder is on the system drive. Install here anyway.")
            .protected()
            .show(ui, &theme)
            {
                form.c_confirmed = !form.c_confirmed;
            }
        }
        ui.add_space(theme.space.s8);
        ui.horizontal(|ui| {
            kit::note(
                ui,
                &theme,
                "Suggested on the drive your projects are on, never under C:\\Users.",
            );
            kit::right(ui, |ui| {
                let reason = if installing {
                    Some("installing")
                } else if form.plan.is_none() {
                    Some("check the folder first")
                } else if system && !form.c_confirmed {
                    Some("confirm the system drive first")
                } else {
                    None
                };
                if Btn::new(
                    "code_index.install",
                    if installing {
                        "Installing…"
                    } else {
                        "Install"
                    },
                )
                .tone(Tone::Primary)
                .off(reason)
                .protected()
                .show(ui, &theme)
                .clicked()
                    && let Some(plan) = &form.plan
                {
                    install = Some((dest.clone(), plan.version.clone(), form.c_confirmed));
                }
            });
        });
    });
    if check {
        let dest = state.form.dest.trim().to_owned();
        let id = port.index_call(IndexCall::InstallPlan {
            dest: PathBuf::from(&dest),
        });
        state.pending.push((id, Op::Plan(dest)));
    }
    if let Some((dest, version, c_confirmed)) = install {
        state.installing = true;
        let id = port.index_call(IndexCall::Install {
            dest,
            version,
            c_confirmed,
        });
        state.pending.push((id, Op::Install));
    }
}

fn installed_card(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    let version = state
        .view
        .as_ref()
        .and_then(|view| view.version.clone())
        .unwrap_or_else(|| "—".to_owned());
    let found = state.codegraph.clone();
    let mut remove = false;
    let mut ask = false;
    let mut cancel = false;
    let removing = state.removing;
    kit::card(ui, &theme, None, 12, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::body(ui, &theme, "CodeGraph");
            kit::chip(ui, &theme, &format!("{version} · MIT"), c.text_2);
            kit::dot(ui, &theme, c.ok);
            kit::muted(ui, &theme, "installed");
            kit::right(ui, |ui| {
                let removable = found.as_ref().is_some_and(|row| row.removable);
                if removing {
                    cancel |= kit::form_escape(ui);
                    if Btn::new("code_index.remove.confirm", "Remove")
                        .tone(Tone::Danger)
                        .action("install.remove")
                        .protected()
                        .show(ui, &theme)
                        .clicked()
                    {
                        remove = true;
                    }
                    if Btn::new("code_index.remove.cancel", "Cancel")
                        .show(ui, &theme)
                        .clicked()
                    {
                        cancel = true;
                    }
                } else if Btn::new("code_index.remove", "Remove")
                    .tone(Tone::Danger)
                    .off((!removable).then_some("Forge did not install this"))
                    .action("install.remove")
                    .protected()
                    .show(ui, &theme)
                    .clicked()
                {
                    ask = true;
                }
            });
        });
        if let Some(row) = &found {
            kit::row_line(ui, &theme);
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                kit::body(ui, &theme, "Folder");
                kit::mono(ui, &theme, &row.path.display().to_string(), c.text_muted);
                kit::muted(ui, &theme, &kit::bytes_text(row.bytes));
                kit::right(ui, |ui| {
                    if Btn::new("code_index.move", "Move…")
                        .action("install.move")
                        .protected()
                        .show(ui, &theme)
                        .clicked()
                    {
                        *cx.goto = Some(Goto::Settings(Page::InstallMap));
                    }
                });
            });
        }
        kit::row_line(ui, &theme);
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            kit::body(ui, &theme, "Telemetry");
            kit::note(
                ui,
                &theme,
                "Always off. Forge starts CodeGraph with CODEGRAPH_TELEMETRY=0.",
            );
        });
    });
    if ask {
        state.removing = true;
    }
    if cancel {
        state.removing = false;
    }
    if remove {
        state.removing = false;
        let id = port.act("install.remove", json!({"tool": TOOL}), cx.person);
        state.pending.push((id, Op::Remove));
    }
}

fn sync_section(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    kit::heading(ui, &theme, "Keeping in sync");
    ui.add_space(theme.space.s10);
    let auto = state.view.as_ref().is_none_or(|view| view.auto);
    let installed = match state.picked_kind() {
        IndexKind::Index3d => true,
        IndexKind::CodeGraph => state
            .view
            .as_ref()
            .is_some_and(|view| view.codegraph_installed),
        IndexKind::None => false,
    };
    let targets: Vec<ProjectId> = state.rows.iter().map(|row| row.id).collect();
    let mut set_auto: Option<bool> = None;
    let mut reindex = false;
    kit::card(ui, &theme, None, 11, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.button);
            if kit::Check::new(
                "code_index.auto",
                "Index new repos and keep every index in sync as files change",
                auto,
            )
            .protected()
            .show(ui, &theme)
            {
                set_auto = Some(!auto);
            }
            kit::right(ui, |ui| {
                let reason = if !installed {
                    Some("pick an index, and install CodeGraph if you pick it")
                } else if targets.is_empty() {
                    Some("no projects to index")
                } else {
                    None
                };
                if Btn::new("code_index.reindex_all", "Reindex all")
                    .off(reason)
                    .action("index.refresh")
                    .show(ui, &theme)
                    .clicked()
                {
                    reindex = true;
                }
            });
        });
    });
    ui.add_space(theme.space.s8);
    kit::note(
        ui,
        &theme,
        "A sync runs once file changes settle, one repo at a time.",
    );
    if let Some(auto) = set_auto {
        let id = port.index_call(IndexCall::SetAuto { auto });
        state.pending.push((id, Op::SetAuto));
    }
    if reindex {
        for project in targets {
            let id = port.index_call(IndexCall::Refresh {
                project,
                full: true,
            });
            state.pending.push((id, Op::Refresh));
        }
    }
}

fn projects_section(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let c = theme.colors;
    ui.horizontal(|ui| {
        kit::heading(ui, &theme, "Projects");
        kit::note(ui, &theme, &format!("{} known", state.rows.len()));
    });
    ui.add_space(theme.space.s10);
    let fr = [1.0, 0.8, 1.6, 0.6, 1.8];
    let tail = 96.0;
    let rows = state.rows.clone();
    let mut refresh: Option<ProjectId> = None;
    kit::card(ui, &theme, None, 12, |ui| {
        kit::header_row(
            ui,
            &theme,
            &fr,
            tail,
            &["Project", "Backend", "Status", "Files", "Lives in", ""],
        );
        if rows.is_empty() {
            ui.add_space(theme.space.s8);
            kit::muted(
                ui,
                &theme,
                "No projects yet. Open a folder and it shows up here.",
            );
            ui.add_space(theme.space.s8);
            return;
        }
        let height = theme.sizes.button + theme.space.s4;
        kit::rows(ui, &theme, rows.len(), height, |ui, index, rect| {
            let row = &rows[index];
            let cells = kit::split(rect, &fr, tail, theme.space.s10);
            kit::cell(
                ui,
                cells[0],
                &row.name,
                font_regular(theme.text.dense),
                c.text,
            );
            kit::cell(
                ui,
                cells[1],
                row.backend,
                font_regular(theme.text.dense),
                c.text_muted,
            );
            let dot = egui::Rect::from_center_size(
                egui::pos2(
                    cells[2].left() + theme.sizes.chip_dot_small / 2.0,
                    cells[2].center().y,
                ),
                egui::vec2(theme.sizes.chip_dot_small, theme.sizes.chip_dot_small),
            );
            ui.painter().circle_filled(
                dot.center(),
                theme.sizes.chip_dot_small / 2.0,
                light_color(&theme, row.light),
            );
            let mut text = cells[2];
            text.min.x += theme.sizes.chip_dot_small + theme.space.s6;
            kit::cell(
                ui,
                text,
                &row.status,
                font_regular(theme.text.dense),
                c.text,
            );
            kit::cell(
                ui,
                cells[3],
                &row.files,
                font_regular(theme.text.dense),
                c.text_muted,
            );
            kit::cell(
                ui,
                cells[4],
                &row.lives,
                egui::FontId::monospace(theme.text.micro),
                c.text_muted,
            );
            if let Some(label) = row.action {
                kit::in_cell(
                    ui,
                    cells[5],
                    ("project_action", row.id.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let id = format!("code_index.reindex:{}", row.id.0);
                        if Btn::new(&id, label)
                            .small()
                            .action("index.refresh")
                            .show(ui, &theme)
                            .clicked()
                        {
                            refresh = Some(row.id);
                        }
                    },
                );
            }
        });
    });
    ui.add_space(theme.space.s8);
    let installs = crate::reach::sentence(crate::reach::CODE_INDEX.asks).to_lowercase();
    let lives = match state.picked_kind() {
        IndexKind::CodeGraph => {
            "CodeGraph keeps its index in .codegraph\\ at each repo root (added to .gitignore)."
        }
        IndexKind::Index3d => {
            "The 3D index keeps its files in .forge\\index\\ at each repo root (ignored by git)."
        }
        IndexKind::None => "No index is built.",
    };
    kit::note(
        ui,
        &theme,
        &format!(
            "{lives} Never the Forge data folder. Agents can read this list and reindex their own project; to {installs} they ask you first, with a card. The app-wide default backend and auto-sync are yours."
        ),
    );
    if let Some(project) = refresh {
        let id = port.index_call(IndexCall::Refresh {
            project,
            full: true,
        });
        state.pending.push((id, Op::Refresh));
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let op = state.take(id);
    match result {
        Ok(PortOutcome::Index { call, reply }) => match &reply.result {
            Ok(IndexReply::View { view }) => {
                state.view = Some(view.clone());
                state.outdated = false;
                state.rebuild();
            }
            Ok(IndexReply::Installed { view }) => {
                state.view = Some(view.clone());
                state.installing = false;
                state.form = Form::default();
                state.loaded = false;
                state.rebuild();
            }
            Ok(IndexReply::Plan { plan }) => {
                if Path::new(state.form.dest.trim()) == plan.dest.as_path() {
                    state.form.plan = Some(plan.clone());
                    state.form.failed = None;
                }
            }
            Ok(IndexReply::Ok) => {
                if let (IndexCall::SetAuto { auto }, Some(view)) = (call, &mut state.view) {
                    view.auto = *auto;
                    state.rebuild();
                }
            }
            Ok(
                IndexReply::Explored { .. }
                | IndexReply::Viewed { .. }
                | IndexReply::Bench { .. }
                | IndexReply::Symbols { .. },
            ) => {}
            Err(error) => fail(state, op, error.to_string()),
        },
        Ok(PortOutcome::ProjectsListed { projects }) => {
            if op == Some(Op::Projects) {
                state.projects = projects.clone();
                state.rebuild();
            }
        }
        Ok(PortOutcome::Read { outcome, .. }) => match op {
            Some(Op::Installs) => {
                if let Ok(data) = decode_view::<InstallsData>(outcome) {
                    state.codegraph = data
                        .rows
                        .into_iter()
                        .find(|row| row.tool.to_lowercase().contains(TOOL));
                }
            }
            Some(Op::Settings) => {
                if let Ok(view) = decode_view::<SettingsView>(outcome) {
                    state.backend_setting = view
                        .rows
                        .iter()
                        .find(|row| row.key == BACKEND_KEY)
                        .and_then(|row| row.value.as_str())
                        .and_then(|value| BACKEND_CHOICES.iter().position(|name| *name == value));
                    state.rebuild();
                }
            }
            Some(Op::Bench) => {
                if let Ok(data) = decode_view::<BenchData>(outcome) {
                    state.bench_rows = data.rows;
                    state.bench_text = outcome.text.clone();
                }
            }
            _ => {}
        },
        Ok(PortOutcome::Acted { .. }) => match op {
            Some(Op::Remove) => {
                state.codegraph = None;
                state.loaded = false;
            }
            Some(Op::SetBackend) => state.loaded = false,
            _ => {}
        },
        Ok(_) => {}
        Err(message) => fail(state, op, message.clone()),
    }
}

fn fail(state: &mut State, op: Option<Op>, message: String) {
    match op {
        Some(Op::Install) => {
            state.installing = false;
            state.form.failed = Some(message);
        }
        Some(Op::Plan(_)) => state.form.failed = Some(message),
        Some(Op::Remove) => state.error = Some(format!("Could not remove CodeGraph: {message}")),
        Some(Op::Refresh) => state.error = Some(format!("Could not reindex: {message}")),
        Some(Op::SetAuto) => state.error = Some(format!("Could not change auto-sync: {message}")),
        Some(Op::Status | Op::Projects | Op::Installs) => {
            state.error = Some(format!("Could not read the index: {message}"));
        }
        Some(Op::Settings | Op::Bench) => {}
        Some(Op::SetBackend) => {
            state.error = Some(format!("Could not change the backend: {message}"));
            state.loaded = false;
        }
        None => {}
    }
}

pub fn reconnected(state: &mut State) {
    state.loaded = false;
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind != "index.phase" {
        return;
    }
    let project = event
        .payload
        .get("project")
        .and_then(|value| value.get("0"))
        .or_else(|| event.payload.get("project"))
        .and_then(serde_json::Value::as_i64)
        .map(ProjectId);
    let phase = event
        .payload
        .get("phase")
        .cloned()
        .and_then(|value| serde_json::from_value::<IndexPhase>(value).ok());
    if let (Some(project), Some(phase), Some(view)) = (project, phase, &mut state.view) {
        match view.projects.iter_mut().find(|(id, _)| *id == project) {
            Some(entry) => entry.1 = phase.clone(),
            None => view.projects.push((project, phase.clone())),
        }
        state.outdated |= matches!(phase, IndexPhase::Ready { .. });
        state.rebuild();
    }
}
