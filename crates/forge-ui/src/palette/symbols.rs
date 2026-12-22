use std::path::PathBuf;
use std::time::{Duration, Instant};

use forge_core::ProjectId;
use forge_core::ipc::PersonTarget;
use forge_core::surface::index::{INDEX_SYMBOLS, SYMBOLS_MAX};
use serde_json::{Value, json};

use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};
use crate::icons;

use super::items::{Item, Kind, Run};

pub const DEBOUNCE: Duration = Duration::from_millis(120);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum SymbolSource {
    #[default]
    NoProject,
    Ready {
        project: ProjectId,
        root: PathBuf,
    },
    Building,
    Off(&'static str),
}

#[derive(Default)]
pub(super) struct Search {
    source: SymbolSource,
    wanted: String,
    typed: Option<Instant>,
    pending: Option<(PortCommandId, String)>,
    answered: String,
    hits: Vec<Value>,
}

impl Search {
    pub fn reset(&mut self) {
        *self = Search {
            source: std::mem::take(&mut self.source),
            ..Search::default()
        };
    }

    pub fn set_source(&mut self, source: SymbolSource) -> bool {
        if self.source == source {
            return false;
        }
        self.source = source;
        self.pending = None;
        self.answered.clear();
        self.hits.clear();
        true
    }

    pub fn want(&mut self, query: &str, now: Instant) {
        if self.wanted != query {
            self.wanted = query.to_owned();
            self.typed = Some(now);
        }
    }

    pub fn waiting(&self) -> bool {
        matches!(self.source, SymbolSource::Ready { .. })
            && !self.wanted.is_empty()
            && self.answered != self.wanted
    }

    pub fn send(&mut self, port: &mut dyn AgentPort, now: Instant) -> Option<Duration> {
        let SymbolSource::Ready { project, .. } = &self.source else {
            return None;
        };
        let asked = self
            .pending
            .as_ref()
            .is_some_and(|(_, query)| *query == self.wanted);
        if !self.waiting() || asked {
            return None;
        }
        let quiet = self.typed.map_or(DEBOUNCE, |at| now.duration_since(at));
        if quiet < DEBOUNCE {
            return Some(DEBOUNCE - quiet);
        }
        let person = PersonTarget {
            project: Some(*project),
            session: None,
        };
        let params = json!({"query": self.wanted, "limit": SYMBOLS_MAX});
        let id = port.read(INDEX_SYMBOLS, params, person);
        self.pending = Some((id, self.wanted.clone()));
        None
    }

    pub fn on_event(&mut self, event: &PortEvent) -> bool {
        let PortEvent::Command { id, result, .. } = event else {
            return false;
        };
        let Some((_, query)) = self.pending.take_if(|(pending, _)| pending == id) else {
            return false;
        };
        if query != self.wanted {
            return false;
        }
        self.hits = match result {
            Ok(PortOutcome::Read { outcome, .. }) => outcome
                .data
                .get("rows")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        self.answered = query;
        true
    }

    pub fn items(&self, query: &str, explain: bool) -> Vec<Item> {
        let root = match &self.source {
            SymbolSource::Ready { root, .. } => root,
            SymbolSource::Off(why) if explain => return vec![note(why)],
            SymbolSource::NoProject if explain => return vec![note("open a project first")],
            _ => return Vec::new(),
        };
        if self.answered != query {
            return Vec::new();
        }
        self.hits
            .iter()
            .filter_map(|hit| {
                let text = |key: &str| hit.get(key).and_then(Value::as_str);
                let (name, kind, path) = (text("name")?, text("kind")?, text("path")?);
                let line = u32::try_from(hit.get("line")?.as_u64()?).ok()?;
                Some(item(name, kind, path, line, root.join(path)))
            })
            .collect()
    }
}

fn item(name: &str, kind: &str, path: &str, line: u32, file: PathBuf) -> Item {
    let at = format!("{path}:{line}");
    Item {
        kind: Kind::Symbol,
        key: format!("symbol:{at}:{name}"),
        agent_id: format!("palette.row:symbol.{name}.{at}"),
        label: name.to_owned(),
        label_lc: name.to_lowercase(),
        sub: format!("{kind} · {at}"),
        icon: icons::FILES,
        class: None,
        action: None,
        off: None,
        run: Run::Symbol { path: file, line },
        hay: String::new(),
        id_line: format!("editor.open · opens {at}"),
        sig: None,
    }
}

fn note(why: &str) -> Item {
    Item {
        kind: Kind::Symbol,
        key: "symbol:off".to_owned(),
        agent_id: "palette.row:symbol.off".to_owned(),
        label: "Go to symbol".to_owned(),
        label_lc: "go to symbol".to_owned(),
        sub: why.to_owned(),
        icon: icons::FILES,
        class: None,
        action: None,
        off: Some(why.to_owned()),
        run: Run::Nothing,
        hay: String::new(),
        id_line: format!("index.symbols · unavailable: {why}"),
        sig: None,
    }
}
