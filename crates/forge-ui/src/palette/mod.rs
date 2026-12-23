mod items;
mod plugins;
mod symbols;
mod view;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Key, KeyboardShortcut, Modifiers, Rect};
use forge_core::ipc::PersonTarget;
use forge_core::ipc_plugins::{PluginId, PluginReply};
use forge_core::surface::{ActionSpec, Undo, catalogue};
use forge_core::{ProjectId, SessionId};
use serde_json::Value;

use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};

pub use items::{Facts, Item, Kind, Run, WindowCommand, WindowFacts, class_chip};
pub use plugins::{PluginCommand, commands_of};
pub use symbols::SymbolSource;

pub const SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);

pub const SHORTCUT_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘K"
} else {
    "Ctrl+K"
};

const RECENT_MAX: usize = 5;
const SUGGESTED_MAX: usize = 3;
const MIXED_CAP: usize = 6;
const PREFIXED_CAP: usize = 200;
const NOTICE_FOR: Duration = Duration::from_secs(4);
const SUGGESTED: [&str; 5] = [
    "act:session.create",
    "act:session.fork",
    "act:session.compact",
    "win:browser",
    "win:open_folder",
];

#[derive(Clone, Copy, Debug)]
enum Line {
    Header {
        name: &'static str,
        count: Option<usize>,
    },
    Row {
        item: usize,
        pos: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaletteRun {
    Act {
        id: &'static str,
        input: Value,
        person: PersonTarget,
        label: String,
    },
    Plugin {
        plugin: PluginId,
        command: String,
        project: ProjectId,
        label: String,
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
    Ask {
        session: SessionId,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Acted {
    pub action: String,
    pub data: Value,
}

enum PendingRun {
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
}

struct Pending {
    run: PendingRun,
    label: String,
    title: String,
    body: String,
    verb: String,
}

struct Notice {
    text: String,
    error: bool,
    until: Instant,
}

#[derive(Default)]
pub struct Palette {
    open: bool,
    query: String,
    items: Vec<Item>,
    base_len: usize,
    editor_open: bool,
    lines: Vec<Line>,
    line_y: Vec<f32>,
    flat: Vec<usize>,
    cursor: usize,
    scroll_to_cursor: bool,
    selected_session: Option<SessionId>,
    selected_label: Option<String>,
    recent: VecDeque<String>,
    confirm: Option<Pending>,
    notice: Option<Notice>,
    tracking: HashMap<PortCommandId, String>,
    plugins: plugins::PluginCommands,
    symbols: symbols::Search,
    title_search: Option<Rect>,
    drop: f32,
}

fn goto_target(query: &str) -> Option<Option<(u32, u32)>> {
    let rest = query.strip_prefix(':')?;
    let mut parts = rest.splitn(2, ':');
    let line = parts.next().unwrap_or_default().trim();
    let column = parts.next().map(str::trim);
    let number = |text: &str| text.parse::<u32>().ok().filter(|n| *n >= 1);
    let target = number(line).and_then(|line| match column {
        None | Some("") => Some((line, 1)),
        Some(text) => number(text).map(|column| (line, column)),
    });
    Some(target)
}

fn split_prefix(raw: &str) -> (Option<Kind>, &str) {
    match raw.chars().next() {
        Some('>') => (Some(Kind::Action), &raw[1..]),
        Some('#') => (Some(Kind::Session), &raw[1..]),
        Some('@') => (Some(Kind::Symbol), &raw[1..]),
        Some(_) | None => (None, raw),
    }
}

fn symbol_query(query: &str) -> String {
    let (only, rest) = split_prefix(query.trim());
    let rest = rest.trim();
    let names = matches!(only, None | Some(Kind::Symbol))
        && !rest.contains(char::is_whitespace)
        && goto_target(rest).is_none()
        && (only.is_some() || rest.chars().count() >= 2);
    if names {
        rest.to_owned()
    } else {
        String::new()
    }
}

fn in_group(group: Kind, kind: Kind) -> bool {
    match group {
        Kind::Action => matches!(kind, Kind::Action | Kind::Window),
        other => other == kind,
    }
}

fn verb_of(id: &str) -> String {
    let last = id.rsplit('.').next().unwrap_or(id);
    let mut chars = last.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn undo_sentence(spec: &ActionSpec) -> &'static str {
    match spec.undo {
        Undo::Token => "An undo token comes back with the result.",
        Undo::Checkpoint => "A checkpoint is kept so you can undo.",
        Undo::None => "This cannot be undone.",
    }
}

impl Palette {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The title-bar search box: a press there is not "outside", so it cannot close the palette
    /// on press and let the release reopen it empty.
    pub fn set_title_search(&mut self, rect: Rect) {
        self.title_search = Some(rect);
    }

    pub fn set_drop(&mut self, drop: f32) {
        self.drop = drop;
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn confirm_pending(&self) -> bool {
        self.confirm.is_some()
    }

    pub fn open(&mut self, facts: &Facts<'_>) {
        self.open_with(facts, None);
    }

    #[doc(hidden)]
    pub fn open_with(&mut self, facts: &Facts<'_>, specs: Option<&[&'static ActionSpec]>) {
        if self.open {
            return;
        }
        self.items = items::build(facts, specs);
        self.base_len = self.items.len();
        self.editor_open = facts.window.editor_open;
        self.selected_session = facts.selected;
        self.selected_label = facts.selected.and_then(|id| {
            facts
                .sessions
                .iter()
                .find(|row| row.session.id == id)
                .map(|row| format!("#{} {}", id.0, row.session.title))
        });
        self.query.clear();
        self.symbols.reset();
        self.open = true;
        self.refilter();
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle(&mut self, facts: &Facts<'_>) {
        if self.open {
            self.close();
        } else {
            self.open(facts);
        }
    }

    pub fn recent_keys(&self) -> impl Iterator<Item = &str> {
        self.recent.iter().map(String::as_str)
    }

    pub fn restore_recent(&mut self, keys: Vec<String>) {
        self.recent = keys.into_iter().take(RECENT_MAX).collect();
    }

    fn remember(&mut self, key: &str) {
        self.recent.retain(|known| known != key);
        self.recent.push_front(key.to_owned());
        self.recent.truncate(RECENT_MAX);
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|item| item.key == key)
    }

    fn push_group(&mut self, name: &'static str, rows: &[usize], count: bool) {
        if rows.is_empty() {
            return;
        }
        self.lines.push(Line::Header {
            name,
            count: count.then_some(rows.len()),
        });
        for &item in rows {
            let pos = self.flat.len();
            self.flat.push(item);
            self.lines.push(Line::Row { item, pos });
        }
    }

    fn refilter(&mut self) {
        self.items.truncate(self.base_len);
        self.lines.clear();
        self.line_y.clear();
        self.flat.clear();
        let query = self.query.trim().to_owned();
        if query.is_empty() {
            let recent: Vec<usize> = self
                .recent
                .iter()
                .filter_map(|key| self.find(key))
                .collect();
            let suggested: Vec<usize> = SUGGESTED
                .iter()
                .filter_map(|key| self.find(key))
                .filter(|&at| self.items[at].enabled() && !recent.contains(&at))
                .take(SUGGESTED_MAX)
                .collect();
            self.push_group("Recent", &recent, false);
            self.push_group("Suggested", &suggested, false);
        } else {
            if let Some(target) = goto_target(&query) {
                let at = self.items.len();
                self.items.push(items::goto_item(target, self.editor_open));
                self.push_group("Go to", &[at], false);
            }
            let (only, rest) = split_prefix(&query);
            let terms: Vec<String> = rest.split_whitespace().map(str::to_lowercase).collect();
            let cap = if only.is_some() {
                PREFIXED_CAP
            } else {
                MIXED_CAP
            };
            for (name, group) in [
                ("Actions", Kind::Action),
                ("Files", Kind::File),
                ("Symbols", Kind::Symbol),
                ("Sessions", Kind::Session),
                ("Projects", Kind::Project),
            ] {
                if only.is_some_and(|only| only != group) {
                    continue;
                }
                if group == Kind::Symbol {
                    let explain = only.is_some();
                    let mut found = self.symbols.items(&symbol_query(&query), explain);
                    found.truncate(cap);
                    let rows: Vec<usize> = (self.items.len()..).take(found.len()).collect();
                    self.items.append(&mut found);
                    self.push_group(name, &rows, true);
                    continue;
                }
                let mut tiers: [Vec<usize>; 4] = Default::default();
                for (at, item) in self.items.iter().enumerate() {
                    if !in_group(group, item.kind) || !terms.iter().all(|t| item.hay.contains(t)) {
                        continue;
                    }
                    let on_label = terms.iter().all(|t| item.label_lc.contains(t));
                    tiers[usize::from(!item.enabled()) * 2 + usize::from(!on_label)].push(at);
                }
                let mut first: Vec<usize> = tiers.into_iter().flatten().collect();
                first.truncate(cap);
                self.push_group(name, &first, true);
            }
        }
        self.cursor = self
            .flat
            .iter()
            .position(|&at| self.items[at].enabled())
            .unwrap_or(0);
        self.scroll_to_cursor = true;
    }

    fn activate(&mut self, at: usize) -> Option<PaletteRun> {
        let item = self.items.get(at)?;
        if !item.enabled() {
            return None;
        }
        let key = item.key.clone();
        let goes_to = matches!(item.run, Run::GoTo { .. });
        let asks_first = item.asks_first();
        let label = item.label.clone();
        let run = item.run.clone();
        if !goes_to {
            self.remember(&key);
        }
        self.close();
        match run {
            Run::Act { id, input, person } if asks_first => {
                self.ask_first(id, input, person, label);
                None
            }
            Run::Act { id, input, person } => Some(PaletteRun::Act {
                id,
                input,
                person,
                label,
            }),
            Run::Plugin {
                plugin,
                command,
                project,
            } if asks_first => {
                self.ask_plugin_first(plugin, command, project, label);
                None
            }
            Run::Plugin {
                plugin,
                command,
                project,
            } => Some(PaletteRun::Plugin {
                plugin,
                command,
                project,
                label,
            }),
            Run::Window(command) => Some(PaletteRun::Window(command)),
            Run::GoTo { line, column } => Some(PaletteRun::GoTo { line, column }),
            Run::Session(session) => Some(PaletteRun::Session(session)),
            Run::Project(root) => Some(PaletteRun::Project(root)),
            Run::File(path) => Some(PaletteRun::File(path)),
            Run::Symbol { path, line } => Some(PaletteRun::Symbol { path, line }),
            Run::Nothing => None,
        }
    }

    fn ask_first(&mut self, id: &'static str, input: Value, person: PersonTarget, label: String) {
        let undo = catalogue().action(id).map_or("", undo_sentence);
        let target = self
            .selected_label
            .as_deref()
            .filter(|_| input.get("session").is_some())
            .map(|session| format!("Session {session}. "))
            .unwrap_or_default();
        self.confirm = Some(Pending {
            run: PendingRun::Act { id, input, person },
            title: format!("{label}?"),
            body: format!("{target}{undo}"),
            verb: verb_of(id),
            label,
        });
    }

    fn ask_plugin_first(
        &mut self,
        plugin: PluginId,
        command: String,
        project: ProjectId,
        label: String,
    ) {
        self.confirm = Some(Pending {
            run: PendingRun::Plugin {
                plugin,
                command,
                project,
            },
            title: format!("{label}?"),
            body:
                "A plugin command runs with the access you gave the plugin. Forge cannot undo it."
                    .to_owned(),
            verb: "Run".to_owned(),
            label,
        });
    }

    pub fn sync_plugins(&mut self, port: &mut dyn AgentPort) {
        self.plugins.sync(port);
    }

    pub fn sync_symbols(
        &mut self,
        source: SymbolSource,
        port: &mut dyn AgentPort,
    ) -> Option<Duration> {
        if !self.open {
            return None;
        }
        if self.symbols.set_source(source) {
            self.keep_cursor_and_refilter();
        }
        let now = Instant::now();
        self.symbols.want(&symbol_query(&self.query), now);
        self.symbols.send(port, now)
    }

    fn keep_cursor_and_refilter(&mut self) {
        let key = self
            .flat
            .get(self.cursor)
            .and_then(|&at| self.items.get(at))
            .map(|item| item.key.clone());
        let moved = self.cursor > 0;
        self.refilter();
        if moved
            && let Some(pos) =
                key.and_then(|key| self.flat.iter().position(|&at| self.items[at].key == key))
        {
            self.cursor = pos;
        }
    }

    pub fn plugin_commands(&self) -> &[PluginCommand] {
        self.plugins.commands()
    }

    fn ask_agent(&mut self) -> Option<PaletteRun> {
        let session = self.selected_session?;
        let text = self.query.trim().to_owned();
        if text.is_empty() || text.starts_with('@') || self.symbols.waiting() {
            return None;
        }
        self.close();
        Some(PaletteRun::Ask { session, text })
    }

    pub fn track(&mut self, command: PortCommandId, label: String) {
        self.tracking.insert(command, label);
    }

    pub fn on_event(&mut self, event: &PortEvent) -> Option<Acted> {
        self.plugins.on_event(event);
        if self.symbols.on_event(event) {
            self.keep_cursor_and_refilter();
            return None;
        }
        let PortEvent::Command { id, result, .. } = event else {
            return None;
        };
        let label = self.tracking.remove(id)?;
        let until = Instant::now() + NOTICE_FOR;
        match result {
            Ok(PortOutcome::Plugins { reply, .. }) => {
                let (text, error) = match reply {
                    PluginReply::Refused(refusal) => (format!("{label} failed: {refusal}"), true),
                    _ => (format!("{label}: sent"), false),
                };
                self.notice = Some(Notice { text, error, until });
                None
            }
            Ok(PortOutcome::Acted { action, outcome }) => {
                let first = outcome.text.lines().next().unwrap_or_default();
                self.notice = Some(Notice {
                    text: format!("{label}: {first}"),
                    error: false,
                    until,
                });
                Some(Acted {
                    action: action.clone(),
                    data: outcome.data.clone(),
                })
            }
            Ok(_) => {
                self.notice = Some(Notice {
                    text: format!("{label}: sent"),
                    error: false,
                    until,
                });
                None
            }
            Err(message) => {
                self.notice = Some(Notice {
                    text: format!("{label} failed: {message}"),
                    error: true,
                    until,
                });
                None
            }
        }
    }

    pub fn notify(&mut self, text: String, error: bool) {
        self.notice = Some(Notice {
            text,
            error,
            until: Instant::now() + NOTICE_FOR,
        });
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.symbols
            .want(&symbol_query(&self.query), Instant::now());
        self.refilter();
    }

    pub fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| notice.text.as_str())
    }
}
