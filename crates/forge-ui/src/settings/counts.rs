use forge_core::{Event, ProjectId};
use serde_json::{Value, json};

use super::Cx;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    Roles,
    Pairs,
    Skills,
    Servers,
    Plugins,
}

const SOURCES: [Source; 5] = [
    Source::Roles,
    Source::Pairs,
    Source::Skills,
    Source::Servers,
    Source::Plugins,
];

impl Source {
    fn resource(self) -> &'static str {
        match self {
            Source::Roles => "roles",
            Source::Pairs => "pairs",
            Source::Skills => "skills",
            Source::Servers => "mcp.servers",
            Source::Plugins => "plugins",
        }
    }

    fn rows(self) -> &'static str {
        match self {
            Source::Roles => "roles",
            Source::Pairs => "pairs",
            Source::Skills => "skills",
            Source::Servers => "servers",
            Source::Plugins => "rows",
        }
    }

    fn per_project(self) -> bool {
        matches!(self, Source::Roles | Source::Skills)
    }

    fn changed_by(self, event: &Event) -> bool {
        let kind = event.kind.as_str();
        match self {
            Source::Roles => kind == "role.changed",
            Source::Pairs => kind == "settings.changed" && key_of(event).starts_with("pair."),
            Source::Skills => {
                kind == "skill.changed"
                    || (kind == "settings.changed"
                        && (key_of(event).starts_with("skills.")
                            || key_of(event).starts_with("packs.")))
            }
            Source::Servers => kind == "mcp.servers.changed",
            Source::Plugins => kind == "plugin.changed",
        }
    }

    fn count(self, data: &Value) -> Option<usize> {
        let rows = data.get(self.rows())?.as_array()?;
        Some(match self {
            Source::Skills => rows
                .iter()
                .filter(|row| !row.get("off").and_then(Value::as_bool).unwrap_or(false))
                .count(),
            _ => rows.len(),
        })
    }
}

fn key_of(event: &Event) -> &str {
    event
        .payload
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

#[derive(Debug, Default)]
struct Slot {
    wanted: bool,
    pending: Option<PortCommandId>,
    count: Option<usize>,
}

#[derive(Debug, Default)]
pub struct State {
    slots: [Slot; 5],
    project: Option<ProjectId>,
    last_pass: Option<u64>,
}

impl State {
    pub fn sync(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, pass: u64) {
        let away = self.last_pass.is_none_or(|last| pass > last + 1);
        self.last_pass = Some(pass);
        if self.project != cx.project {
            self.project = cx.project;
            for (slot, source) in self.slots.iter_mut().zip(SOURCES) {
                if source.per_project() {
                    slot.count = None;
                    slot.pending = None;
                    slot.wanted = true;
                }
            }
        }
        for (slot, source) in self.slots.iter_mut().zip(SOURCES) {
            slot.wanted |= away;
            if !slot.wanted || slot.pending.is_some() {
                continue;
            }
            let params = match (source.per_project(), cx.project) {
                (false, _) => json!({}),
                (true, Some(project)) => json!({"project": project.0}),
                (true, None) => continue,
            };
            slot.wanted = false;
            slot.pending = Some(port.read(source.resource(), params, cx.person));
        }
    }

    pub fn reconnected(&mut self) {
        for slot in &mut self.slots {
            slot.pending = None;
            slot.wanted = true;
        }
    }

    pub fn event(&mut self, event: &Event) {
        for (slot, source) in self.slots.iter_mut().zip(SOURCES) {
            slot.wanted |= source.changed_by(event);
        }
    }

    pub fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        for (slot, source) in self.slots.iter_mut().zip(SOURCES) {
            if slot.pending == Some(id) {
                slot.pending = None;
                slot.count = match result {
                    Ok(PortOutcome::Read { outcome, .. }) => source.count(&outcome.data),
                    _ => None,
                };
            }
        }
    }

    fn of(&self, source: Source) -> Option<usize> {
        self.slots[source as usize].count
    }

    fn both(&self, one: Source, other: Source) -> Option<usize> {
        Some(self.of(one)? + self.of(other)?)
    }

    pub fn badge(&self, section: &str, cx: &Cx<'_>) -> Option<usize> {
        match section {
            "Engines" => (!cx.engines.is_empty())
                .then(|| cx.engines.iter().filter(|engine| engine.installed).count()),
            "Agents and pairs" => self.both(Source::Roles, Source::Pairs),
            "Skills" => self.of(Source::Skills),
            "Tools" => self.both(Source::Servers, Source::Plugins),
            _ => None,
        }
    }
}
