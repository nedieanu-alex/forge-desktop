//! What the page holds: pairs, agents and skills as they are read, and what is sent back.

use forge_core::ProjectId;
use forge_core::acp::AgentId;
use forge_core::agent::ModelId;
use forge_core::engine::EngineKind;
use forge_core::hydra::EngineSpec;
use forge_core::ipc::EngineInfo;
use forge_core::ipc_m8::ROLE_SKILLS_MAX;
use forge_core::surface::library::ROLE_PROMPT_MAX_BYTES;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::pairs::PairListRow;
use crate::composer::agent_picker::{model_efforts, model_name};
use crate::transcript::missing::Gap;

pub(super) const MAX_AGENTS: usize = 6;
pub(super) const MIN_HEADS: u8 = 1;
pub(super) const MAX_HEADS: u8 = 8;
pub(super) const LABEL_MAX: usize = 60;
pub(super) const NAME_MAX: usize = 60;
pub(super) const PURPOSE_MAX: usize = 200;
pub(super) const ID_MAX: usize = 24;
pub(super) const SKILLS_MAX: usize = ROLE_SKILLS_MAX;
/// What `role.save` takes to drop a saved skill list, so every skill that is on counts.
pub(super) const EVERY_SKILL: &str = "*";

pub(super) const BUILT_IN: &str = "built-in";
pub(super) const PACK: &str = "pack";
pub(super) const YOURS: &str = "yours";
pub(super) const PROJECT: &str = "project";

pub(super) const ENGINES: [(&str, &str); 3] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
];
pub(super) const EFFORTS: [&str; 4] = ["low", "medium", "high", "max"];

/// The engine, model and effort one place of a pair runs on.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Spec {
    pub engine: String,
    pub agent: String,
    pub model: String,
    pub effort: String,
}

impl Spec {
    pub fn of(engine: &str) -> Self {
        Spec {
            engine: engine.to_owned(),
            ..Spec::default()
        }
    }

    pub fn from_spec(spec: &EngineSpec) -> Self {
        let engine = serde_json::to_value(spec.engine)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        Spec {
            engine,
            agent: spec
                .agent
                .as_ref()
                .map(|agent| agent.as_str().to_owned())
                .unwrap_or_default(),
            model: spec
                .model
                .as_ref()
                .map(|model| model.as_str().to_owned())
                .unwrap_or_default(),
            effort: spec
                .effort
                .as_ref()
                .map(|effort| effort.as_str().to_owned())
                .unwrap_or_default(),
        }
    }

    pub fn json(&self) -> Value {
        let text = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        let mut out = json!({
            "engine": self.engine,
            "model": text(&self.model),
            "effort": text(&self.effort),
        });
        if let Some(agent) = text(&self.agent) {
            out["agent"] = json!(agent);
        }
        out
    }

    pub fn engine_kind(&self) -> Option<EngineKind> {
        serde_json::from_value(json!(self.engine)).ok()
    }

    pub fn info<'a>(&self, engines: &'a [EngineInfo]) -> Option<&'a EngineInfo> {
        let kind = self.engine_kind()?;
        let agent = AgentId::try_from(self.agent.as_str()).ok();
        engines.iter().find(|info| info.is(kind, agent.as_ref()))
    }

    pub fn engine_name(&self, engines: &[EngineInfo]) -> String {
        if !self.agent.is_empty()
            && let Some(acp) = self.info(engines).and_then(|info| info.acp.as_ref())
        {
            return acp.name.clone();
        }
        ENGINES
            .iter()
            .find(|(slug, _)| *slug == self.engine)
            .map_or_else(|| self.engine.clone(), |(_, name)| (*name).to_owned())
    }

    /// `Claude Code · Sonnet 5.6 · high`
    pub fn words(&self, engines: &[EngineInfo]) -> String {
        let model = match ModelId::try_from(self.model.as_str()) {
            Ok(id) => model_name(self.info(engines), &id),
            Err(_) => "default".to_owned(),
        };
        let mut out = format!("{} \u{b7} {model}", self.engine_name(engines));
        if !self.effort.is_empty() {
            out.push_str(" \u{b7} ");
            out.push_str(&self.effort);
        }
        out
    }

    pub fn change_engine(&mut self, engine: &str) {
        if self.engine != engine {
            self.engine = engine.to_owned();
            self.agent.clear();
            self.model.clear();
            self.effort.clear();
        }
    }

    pub fn change_model(&mut self, model: &str, info: Option<&EngineInfo>) {
        self.model = model.to_owned();
        let efforts = info
            .zip(ModelId::try_from(model).ok())
            .map_or_else(Vec::new, |(info, id)| model_efforts(info, Some(&id)));
        if !self.effort.is_empty()
            && !efforts.is_empty()
            && !efforts.iter().any(|level| level.as_str() == self.effort)
        {
            self.effort.clear();
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pair {
    pub id: String,
    pub label: String,
    pub built_in: bool,
    pub lead: Spec,
    pub agents: Vec<(String, Spec)>,
    pub max: u8,
    pub rev: Option<u64>,
}

impl Pair {
    pub fn of(row: &PairListRow) -> Self {
        Pair {
            id: row.id.clone(),
            label: row.label.clone(),
            built_in: row.built_in,
            lead: Spec::from_spec(&row.lead_spec),
            agents: row
                .role_specs
                .iter()
                .map(|(id, spec)| (id.clone(), Spec::from_spec(spec)))
                .collect(),
            max: row.max_heads.clamp(MIN_HEADS, MAX_HEADS),
            rev: row.rev,
        }
    }

    pub fn fresh(lead: Spec) -> Self {
        Pair {
            id: String::new(),
            label: String::new(),
            built_in: false,
            lead,
            agents: Vec::new(),
            max: 2,
            rev: None,
        }
    }

    pub fn copy(&self) -> Self {
        Pair {
            id: String::new(),
            label: capped(&format!("{} copy", self.label), LABEL_MAX),
            built_in: false,
            rev: None,
            ..self.clone()
        }
    }

    pub fn spec(&self, agent: &str) -> Option<&Spec> {
        self.agents
            .iter()
            .find(|(id, _)| id == agent)
            .map(|(_, spec)| spec)
    }

    pub fn holds(&self, agent: &str) -> bool {
        self.spec(agent).is_some()
    }

    pub fn put(&mut self, agent: &str, spec: Spec) {
        match self.agents.iter_mut().find(|(id, _)| id == agent) {
            Some((_, held)) => *held = spec,
            None => self.agents.push((agent.to_owned(), spec)),
        }
    }

    pub fn swap(&mut self, old: &str, new: &str, spec: Spec) {
        self.agents.retain(|(id, _)| id != new);
        match self.agents.iter_mut().find(|(id, _)| id == old) {
            Some(held) => *held = (new.to_owned(), spec),
            None => self.agents.push((new.to_owned(), spec)),
        }
    }

    /// Why this pair cannot be saved, in words.
    pub fn why_not(&self) -> Option<&'static str> {
        if self.agents.is_empty() {
            Some("Add at least one agent. The lead can start only the agents you put here.")
        } else if self.label.trim().is_empty() {
            Some("Name the pair first.")
        } else if self.label.trim().chars().count() > LABEL_MAX {
            Some("Keep the name to 60 characters.")
        } else if self.id.is_empty() && slug(&self.label).is_empty() {
            Some("The name needs a letter or a digit.")
        } else {
            None
        }
    }

    pub fn doc(&self) -> String {
        let id = if self.id.is_empty() {
            slug(&self.label)
        } else {
            self.id.clone()
        };
        let agents: serde_json::Map<String, Value> = self
            .agents
            .iter()
            .map(|(id, spec)| (id.clone(), spec.json()))
            .collect();
        json!({
            "id": id,
            "label": self.label.trim(),
            "lead": self.lead.json(),
            "roles": agents,
            "max_heads": self.max.clamp(MIN_HEADS, MAX_HEADS),
        })
        .to_string()
    }
}

/// An agent: a row of the `roles` read, or all of one from the `role` read.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(super) struct Agent {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub at: String,
    pub edit: bool,
    pub index: bool,
    pub mcp: bool,
    pub mode: String,
    #[serde(default)]
    pub rev: Option<u64>,
    #[serde(default)]
    pub pack: Option<String>,
    /// `None`: every skill that is on in the project.
    #[serde(default)]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub missing: Vec<Gap>,
    #[serde(default)]
    pub prompt: String,
}

impl Agent {
    pub fn blank() -> Self {
        Agent {
            at: YOURS.to_owned(),
            index: true,
            mode: "build".to_owned(),
            ..Agent::default()
        }
    }

    pub fn read_only(&self) -> bool {
        self.at == BUILT_IN || self.at == PACK
    }

    /// The id it has, or the one its name makes.
    pub fn id_or_slug(&self) -> String {
        if self.id.is_empty() {
            slug(&self.name)
        } else {
            self.id.clone()
        }
    }

    pub fn why_not(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            Some("Name the agent first")
        } else if !valid_id(&self.id_or_slug()) {
            Some("Name: start with a letter, and use at least 2 letters or digits")
        } else if self.name.trim().chars().count() > NAME_MAX {
            Some("Keep the name to 60 characters")
        } else if self.purpose.trim().is_empty() {
            Some("Say in one line what it is good for")
        } else if self.purpose.trim().chars().count() > PURPOSE_MAX {
            Some("Keep the first line to 200 characters")
        } else if self.prompt.trim().is_empty() {
            Some("Write its instructions first")
        } else if self.prompt.len() > ROLE_PROMPT_MAX_BYTES {
            Some("The instructions are too long")
        } else {
            None
        }
    }

    /// The `role.save` input. `saved` is the skill list of the file being written over, `None`
    /// for a new file. An input without `skills` keeps what is saved, so the list is sent only
    /// when it changed, without the names in `gone`: the daemon refuses those.
    pub fn save_input(
        &self,
        id: &str,
        project: Option<ProjectId>,
        saved: Option<&Option<Vec<String>>>,
        gone: &[String],
    ) -> Value {
        let mut input = json!({
            "id": id,
            "name": self.name.trim(),
            "purpose": self.purpose.trim(),
            "prompt": self.prompt,
            "edit": self.edit,
            "index": self.index,
            "mcp": self.mcp,
            "mode": self.mode,
            "at": self.at,
        });
        if let Some(project) = project {
            input["project"] = json!(project.0);
        }
        if let Some(rev) = self.rev {
            input["rev"] = json!(rev);
        }
        if saved != Some(&self.skills) {
            input["skills"] = match self.without(gone) {
                Some(skills) => json!(skills),
                None => json!([EVERY_SKILL]),
            };
        }
        input
    }

    /// The skill list without the names in `gone`.
    pub fn without(&self, gone: &[String]) -> Option<Vec<String>> {
        self.skills.as_ref().map(|skills| {
            skills
                .iter()
                .filter(|name| !gone.contains(name))
                .cloned()
                .collect()
        })
    }

    /// A copy that belongs to the person, in every project, under a free id.
    pub fn copy(&self, taken: impl Fn(&str) -> bool) -> Agent {
        Agent {
            id: copy_id(&self.id_or_slug(), taken),
            name: capped(&format!("{} copy", self.name), NAME_MAX),
            at: YOURS.to_owned(),
            pack: None,
            rev: None,
            missing: Vec::new(),
            ..self.clone()
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Skill {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub at: String,
    #[serde(default)]
    pub off: bool,
    #[serde(default)]
    pub pack: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct PackInfo {
    pub id: String,
    pub label: String,
    pub on: bool,
    #[serde(default)]
    pub skills: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct PackSkill {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

pub(super) fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(ID_MAX);
    out.trim_matches('-').to_owned()
}

pub(super) fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && (2..=ID_MAX).contains(&id.len())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && id != "lead"
}

/// `base`, or `base` with the first free number, kept within the id limit.
pub(super) fn free_id(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut id = base.to_owned();
    let mut number = 2;
    while taken(&id) {
        let suffix = format!("-{number}");
        let stem: String = base
            .chars()
            .take(ID_MAX.saturating_sub(suffix.len()))
            .collect();
        id = format!("{}{suffix}", stem.trim_end_matches('-'));
        number += 1;
    }
    id
}

fn copy_id(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let stem: String = base.chars().take(ID_MAX - 7).collect();
    let stem = stem.trim_end_matches('-');
    let mut candidate = format!("{stem}-copy");
    let mut n = 2;
    while taken(&candidate) {
        candidate = format!("{stem}-copy{n}");
        n += 1;
    }
    candidate
}

fn capped(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}
