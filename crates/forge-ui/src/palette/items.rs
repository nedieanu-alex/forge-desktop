use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use forge_core::agent::SessionRow;
use forge_core::ipc::{EngineInfo, PersonTarget};
use forge_core::ipc_plugins::PluginId;
use forge_core::surface::plugins::PLUGIN_COMMAND;
use forge_core::surface::{ActionSpec, Class, Scope, Undo, catalogue};
use forge_core::{Project, ProjectId, SessionId};
use serde_json::{Map, Value};

use crate::agent::state::status_label;
use crate::copy;
use crate::icons::{self, Icon};
use crate::ide::agent_id::path_hex;
use crate::ide::explorer::badges::GitBadge;

use super::plugins::PluginCommand;

const MAX_FILES: usize = 5000;
const BOOKKEEPING: [&str; 2] = ["session.ledger.patch", "settings.open"];
const EDITOR_OPEN: &str = "editor.open";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Action,
    Window,
    File,
    Symbol,
    Session,
    Project,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCommand {
    ToggleLeft,
    ToggleBottom,
    ToggleRight,
    SwitchAgentic,
    SwitchIde,
    ToggleBrowser,
    OpenFolder,
    OpenSourceControl,
    OpenPlanner,
    OpenSettings,
    RunDev,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    Act {
        id: &'static str,
        input: Value,
        person: PersonTarget,
    },
    Plugin {
        plugin: PluginId,
        command: String,
        project: ProjectId,
    },
    Window(WindowCommand),
    GoTo {
        line: u32,
        column: u32,
    },
    Session(SessionId),
    Project(PathBuf),
    File(PathBuf),
    Symbol {
        path: PathBuf,
        line: u32,
    },
    Nothing,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowFacts {
    pub ide: bool,
    pub editor_open: bool,
    pub browser_open: bool,
    pub right_off: Option<&'static str>,
    pub can_run_dev: bool,
}

pub struct Facts<'a> {
    pub project: Option<ProjectId>,
    pub selected: Option<SessionId>,
    pub sessions: &'a [SessionRow],
    pub engines: &'a [EngineInfo],
    pub pairs: &'a crate::agent::pairs::PairBook,
    pub projects: &'a [Project],
    pub file_root: Option<&'a Path>,
    pub files: Vec<(PathBuf, Option<GitBadge>)>,
    pub window: WindowFacts,
    pub plugin_commands: &'a [PluginCommand],
}

#[derive(Clone)]
pub struct Item {
    pub kind: Kind,
    pub key: String,
    pub agent_id: String,
    pub label: String,
    pub label_lc: String,
    pub sub: String,
    pub icon: Icon,
    pub class: Option<Class>,
    pub action: Option<&'static str>,
    pub off: Option<String>,
    pub run: Run,
    pub hay: String,
    pub id_line: String,
    pub sig: Option<String>,
}

impl Item {
    pub fn enabled(&self) -> bool {
        self.off.is_none()
    }

    pub fn asks_first(&self) -> bool {
        matches!(
            self.class,
            Some(Class::External | Class::Destructive | Class::Admin)
        )
    }
}

struct ActionBase {
    spec: &'static ActionSpec,
    label: String,
    sig: String,
    undo: &'static str,
}

fn base_of(spec: &'static ActionSpec) -> ActionBase {
    ActionBase {
        spec,
        label: spec.label.to_owned(),
        sig: format!("{}({}) → {}", spec.id, spec.input.signature(), spec.output),
        undo: undo_note(spec),
    }
}

static BASES: LazyLock<Vec<ActionBase>> = LazyLock::new(|| {
    catalogue()
        .actions
        .iter()
        .copied()
        .filter(|spec| !BOOKKEEPING.contains(&spec.id))
        .map(base_of)
        .collect()
});

fn undo_note(spec: &ActionSpec) -> &'static str {
    match (spec.undo, spec.class) {
        (Undo::Token, _) => "undo: token",
        (Undo::Checkpoint, _) => "undo: checkpoint",
        (Undo::None, Class::Destructive) => "no undo",
        (Undo::None, _) => "",
    }
}

pub fn class_chip(class: Class) -> &'static str {
    match class {
        Class::Read => "read",
        Class::Write => "write",
        Class::External => copy::PALETTE_CHIP_EXTERNAL,
        Class::Destructive => copy::PALETTE_CHIP_DESTRUCTIVE,
        Class::Admin => copy::PALETTE_CHIP_ADMIN,
    }
}

pub fn class_name(class: Class) -> &'static str {
    match class {
        Class::Read => "read",
        Class::Write => "write",
        Class::External => "external",
        Class::Destructive => "destructive",
        Class::Admin => "admin",
    }
}

pub enum Plan {
    Run(Value),
    Goto(WindowCommand, String),
    Off(String),
}

fn names(spec: &ActionSpec, skip: &[&str]) -> Vec<&'static str> {
    spec.input
        .props
        .iter()
        .filter(|prop| prop.required && !skip.contains(&prop.name))
        .map(|prop| prop.name)
        .collect()
}

pub fn plan(spec: &'static ActionSpec, facts: &Facts<'_>) -> Plan {
    let has = |name: &str| spec.input.props.iter().any(|prop| prop.name == name);
    if spec.scope != Scope::App && facts.project.is_none() {
        return Plan::Off("open a project first".to_owned());
    }
    if spec.scope == Scope::Session && !has("session") {
        return Plan::Off(
            "works on the calling agent's own session, so only an agent can call it from inside its turn"
                .to_owned(),
        );
    }
    if spec.scope == Scope::Session && facts.selected.is_none() {
        return Plan::Off("select a session first".to_owned());
    }
    let missing = names(spec, &["project", "session"]);
    if !missing.is_empty() {
        let needs = format!("needs {}", missing.join(", "));
        if let Some(goto) = goto_for(spec) {
            return Plan::Goto(goto.0, format!("{needs}: {}", goto.1));
        }
        return Plan::Off(match spec.person {
            Some(person) => format!("{needs}; {person}"),
            None => needs,
        });
    }
    let mut input = Map::new();
    if has("project")
        && let Some(project) = facts.project
    {
        input.insert("project".to_owned(), Value::from(project.0));
    }
    if has("session")
        && let Some(session) = facts.selected
    {
        input.insert("session".to_owned(), Value::from(session.0));
    }
    Plan::Run(Value::Object(input))
}

fn goto_for(spec: &ActionSpec) -> Option<(WindowCommand, &'static str)> {
    match (spec.feature, spec.id) {
        ("repo", _) => Some((WindowCommand::OpenSourceControl, "opens Source control")),
        (_, "project.open") => Some((WindowCommand::OpenFolder, "opens the folder picker")),
        _ => None,
    }
}

fn hay_of(parts: &[&str]) -> String {
    let mut hay = String::new();
    for part in parts {
        if !hay.is_empty() {
            hay.push(' ');
        }
        hay.push_str(part);
    }
    hay.to_lowercase()
}

fn action_item(base: &ActionBase, facts: &Facts<'_>) -> Item {
    let spec = base.spec;
    let (run, off, sub) = match plan(spec, facts) {
        Plan::Run(input) => {
            let person = PersonTarget {
                project: facts.project,
                session: facts.selected,
            };
            let run = Run::Act {
                id: spec.id,
                input,
                person,
            };
            (run, None, spec.id.to_owned())
        }
        Plan::Goto(command, why) => (Run::Window(command), None, format!("{} · {why}", spec.id)),
        Plan::Off(reason) => (
            Run::Nothing,
            Some(reason.clone()),
            format!("Unavailable: {reason}"),
        ),
    };
    let mut id_line = spec.id.to_owned();
    match &off {
        Some(reason) => id_line.push_str(&format!(" · unavailable: {reason}")),
        None => {
            id_line.push_str(&format!("  [{}]", class_name(spec.class)));
            if !base.undo.is_empty() {
                id_line.push_str(" · ");
                id_line.push_str(base.undo);
            }
        }
    }
    Item {
        kind: Kind::Action,
        key: format!("act:{}", spec.id),
        agent_id: format!("palette.row:{}", spec.id),
        hay: hay_of(&[&base.label, spec.id, spec.help]),
        label_lc: base.label.to_lowercase(),
        label: base.label.clone(),
        sub,
        icon: icons::ACTION,
        class: Some(spec.class),
        action: Some(spec.id),
        off,
        run,
        id_line,
        sig: Some(base.sig.clone()),
    }
}

fn plugin_item(command: &PluginCommand, facts: &Facts<'_>) -> Item {
    let label = format!("{}: {}", command.plugin_name, command.title);
    let id = format!("{}.{}", command.plugin, command.command);
    let class = class_name(command.class);
    let off = match (&command.off, facts.project) {
        (Some(reason), _) => Some(reason.clone()),
        (None, None) => Some("open a project first".to_owned()),
        (None, Some(_)) => None,
    };
    let run = match (&off, facts.project) {
        (None, Some(project)) => Run::Plugin {
            plugin: command.plugin.clone(),
            command: command.command.clone(),
            project,
        },
        _ => Run::Nothing,
    };
    let (sub, id_line) = match &off {
        Some(reason) => (
            format!("Unavailable: {reason}"),
            format!("{PLUGIN_COMMAND} {id} · unavailable: {reason}"),
        ),
        None => (
            format!("{PLUGIN_COMMAND} · {id}"),
            format!("{PLUGIN_COMMAND} {id}  [{class}]"),
        ),
    };
    Item {
        kind: Kind::Action,
        key: format!("plugin:{id}"),
        agent_id: format!("palette.row:plugin.{id}"),
        hay: hay_of(&[&label, &id, &command.title]),
        label_lc: label.to_lowercase(),
        label,
        sub,
        icon: icons::ACTION,
        class: Some(command.class),
        action: Some(PLUGIN_COMMAND),
        off,
        run,
        id_line,
        sig: Some(format!(
            "{PLUGIN_COMMAND}(plugin: \"{}\", command: \"{}\") → text",
            command.plugin, command.command
        )),
    }
}

fn window_item(name: &'static str, label: &str, command: WindowCommand, off: Option<&str>) -> Item {
    let mut id_line = "window only".to_owned();
    if let Some(reason) = off {
        id_line = format!("window only · unavailable: {reason}");
    }
    Item {
        kind: Kind::Window,
        key: format!("win:{name}"),
        agent_id: format!("palette.row:window.{name}"),
        hay: hay_of(&[label, "window"]),
        label_lc: label.to_lowercase(),
        label: label.to_owned(),
        sub: off.map_or_else(
            || "window only".to_owned(),
            |reason| format!("Unavailable: {reason}"),
        ),
        icon: icons::ACTION,
        class: None,
        action: None,
        off: off.map(str::to_owned),
        run: Run::Window(command),
        id_line,
        sig: None,
    }
}

pub fn goto_item(target: Option<(u32, u32)>, editor_open: bool) -> Item {
    let (label, run, off) = match (target, editor_open) {
        (Some((line, 1)), true) => (
            format!("Go to line {line}"),
            Run::GoTo { line, column: 1 },
            None,
        ),
        (Some((line, column)), true) => (
            format!("Go to line {line}, column {column}"),
            Run::GoTo { line, column },
            None,
        ),
        (Some((line, _)), false) => (
            format!("Go to line {line}"),
            Run::Nothing,
            Some("open a file in the editor first"),
        ),
        (None, _) => (
            "Go to line".to_owned(),
            Run::Nothing,
            Some("type a line number after the colon, like :42 or :42:7"),
        ),
    };
    let mut item = window_item("goto", &label, WindowCommand::OpenFolder, off);
    item.run = run;
    item.hay = String::new();
    item
}

fn window_items(facts: &Facts<'_>) -> Vec<Item> {
    let window = facts.window;
    let mut items = vec![
        window_item(
            "toggle_left",
            "Toggle left sidebar",
            WindowCommand::ToggleLeft,
            None,
        ),
        window_item(
            "toggle_bottom",
            "Toggle bottom panel",
            WindowCommand::ToggleBottom,
            None,
        ),
        window_item(
            "toggle_right",
            "Toggle right panel",
            WindowCommand::ToggleRight,
            window.right_off,
        ),
    ];
    items.push(if window.ide {
        window_item(
            "agentic",
            "Switch to Agentic mode",
            WindowCommand::SwitchAgentic,
            None,
        )
    } else {
        window_item("ide", "Switch to IDE mode", WindowCommand::SwitchIde, None)
    });
    items.push(window_item(
        "browser",
        if window.browser_open {
            "Close agent browser"
        } else {
            "Open agent browser"
        },
        WindowCommand::ToggleBrowser,
        None,
    ));
    items.push(window_item(
        "open_folder",
        "Open folder…",
        WindowCommand::OpenFolder,
        None,
    ));
    items.push(window_item(
        "planner",
        "Open Planner",
        WindowCommand::OpenPlanner,
        None,
    ));
    items.push(window_item(
        "settings",
        "Open Settings",
        WindowCommand::OpenSettings,
        None,
    ));
    items.push(window_item(
        "run_dev",
        "Run dev",
        WindowCommand::RunDev,
        (!window.can_run_dev).then_some("needs IDE mode and an open project"),
    ));
    items
}

fn session_item(row: &SessionRow, facts: &Facts<'_>) -> Item {
    let id = row.session.id;
    let label = format!("#{} {}", id.0, row.session.title);
    let sub = format!(
        "{} · {}",
        status_label(row),
        crate::composer::engine_chip_label(&row.settings, facts.engines, facts.pairs)
    );
    Item {
        kind: Kind::Session,
        key: format!("session:{}", id.0),
        agent_id: format!("palette.row:session.{}", id.0),
        hay: hay_of(&[&label, &sub]),
        label_lc: label.to_lowercase(),
        label,
        sub,
        icon: icons::SESSIONS,
        class: None,
        action: None,
        off: None,
        run: Run::Session(id),
        id_line: "sessions · shows it in the Agent panel".to_owned(),
        sig: None,
    }
}

fn project_item(project: &Project, current: Option<ProjectId>) -> Item {
    let sub = if Some(project.id) == current {
        "current".to_owned()
    } else {
        project.root.display().to_string()
    };
    Item {
        kind: Kind::Project,
        key: format!("project:{}", project.id.0),
        agent_id: format!("palette.row:project.{}", project.id.0),
        hay: hay_of(&[&project.name, &sub]),
        label_lc: project.name.to_lowercase(),
        label: project.name.clone(),
        sub,
        icon: icons::PROJECT,
        class: None,
        action: None,
        off: None,
        run: Run::Project(project.root.clone()),
        id_line: "project.open · switches project".to_owned(),
        sig: None,
    }
}

fn file_item(path: &Path, badge: Option<GitBadge>, root: Option<&Path>) -> Item {
    let relative = root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    let shown = relative.to_string_lossy().replace('\\', "/");
    let name = relative
        .file_name()
        .map_or_else(|| shown.clone(), |name| name.to_string_lossy().into_owned());
    let dir = relative
        .parent()
        .map(|dir| dir.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let mut sub = dir;
    if let Some(badge) = badge {
        sub.push_str("  ");
        sub.push_str(badge.label());
    }
    Item {
        kind: Kind::File,
        key: format!("file:{}", path_hex(path, root)),
        agent_id: format!("palette.row:file.{}", path_hex(path, root)),
        hay: hay_of(&[&name, &shown]),
        label_lc: name.to_lowercase(),
        label: name,
        sub,
        icon: icons::FILES,
        class: None,
        action: None,
        off: None,
        run: Run::File(path.to_path_buf()),
        id_line: format!("editor.open · opens {shown}"),
        sig: BASES
            .iter()
            .find(|base| base.spec.id == EDITOR_OPEN)
            .map(|base| base.sig.clone()),
    }
}

pub fn build(facts: &Facts<'_>, specs: Option<&[&'static ActionSpec]>) -> Vec<Item> {
    let own: Vec<ActionBase>;
    let bases: &[ActionBase] = match specs {
        Some(specs) => {
            own = specs.iter().copied().map(base_of).collect();
            &own
        }
        None => &BASES,
    };
    let mut items: Vec<Item> = bases.iter().map(|base| action_item(base, facts)).collect();
    items.extend(
        facts
            .plugin_commands
            .iter()
            .map(|command| plugin_item(command, facts)),
    );
    items.extend(window_items(facts));
    items.extend(
        facts
            .files
            .iter()
            .take(MAX_FILES)
            .map(|(path, badge)| file_item(path, *badge, facts.file_root)),
    );
    items.extend(facts.sessions.iter().map(|row| session_item(row, facts)));
    items.extend(
        facts
            .projects
            .iter()
            .map(|project| project_item(project, facts.project)),
    );
    items
}
