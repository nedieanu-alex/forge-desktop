//! Settings › Agents and pairs (canvas `agents/B`): the pair as a team, and beside it the
//! chosen agent, the lead, or the agents to add.

mod left;
mod lists;
mod model;
mod panel;
mod picker;
mod widgets;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egui::{Rect, Ui, pos2};
use forge_core::hydra::ROLES;
use forge_core::ipc::{EngineInfo, PersonTarget};
use forge_core::ipc_settings::SettingsView;
use forge_core::surface::library::{PAIR_CHANGED, ROLE_CHANGED, SKILL_CHANGED};
use forge_core::surface::settings::SETTINGS_CHANGED;
use forge_core::{Event, ProjectId};
use serde::Deserialize;
use serde_json::{Value, json};

use self::model::{
    Agent, BUILT_IN, MAX_AGENTS, PACK, PROJECT, PackInfo, PackSkill, Pair, Skill, Spec, YOURS,
};
use super::Cx;
use super::kit::{self, Btn};
use super::skills::is_stale;
use crate::agent::pairs::{DEFAULT_KEY, PairList};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::popups::{self, DialogChoice};
use crate::shell::{Toast, ToastTone, ToastUndo};
use crate::theme::{Theme, font_regular, font_semibold};
use crate::transcript::missing::{Gap, Why, off_in, turn_on_calls};

#[derive(Debug, Deserialize)]
struct Roles {
    roles: Vec<Agent>,
}

#[derive(Debug, Deserialize)]
struct Skills {
    skills: Vec<Skill>,
}

#[derive(Debug, Deserialize)]
struct Packs {
    packs: Vec<PackInfo>,
}

#[derive(Debug, Deserialize)]
struct PackInside {
    skills: Vec<PackSkill>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Read {
    Pairs,
    Settings,
    Agents,
    Skills,
    Packs,
}

impl Read {
    const ALL: [Read; 5] = [
        Read::Pairs,
        Read::Settings,
        Read::Agents,
        Read::Skills,
        Read::Packs,
    ];

    fn resource(self) -> &'static str {
        match self {
            Read::Pairs => "pairs",
            Read::Settings => "settings",
            Read::Agents => "roles",
            Read::Skills => "skills",
            Read::Packs => "packs",
        }
    }

    /// What needs an open project to be read.
    fn needs_project(self) -> bool {
        matches!(self, Read::Agents | Read::Skills | Read::Packs)
    }
}

/// Where an agent that was just saved goes in a pair. An empty `pair` is the one being made.
#[derive(Clone, Debug)]
struct Place {
    pair: String,
    instead_of: Option<String>,
    spec: Spec,
}

#[derive(Clone, Debug)]
struct AgentSaved {
    id: String,
    agent: Agent,
    place: Option<Place>,
    /// The scope it was saved in before, to take it out of after the move.
    moved_from: Option<String>,
    /// Open the saved agent, as after making a copy.
    open: bool,
    /// The agent that was open when this copy was asked for.
    source: String,
    /// The project it was opened in, and that project's name.
    project: Option<ProjectId>,
    project_name: String,
    /// Listed skills the save had to drop because they are nowhere to be found.
    left_out: Vec<String>,
}

/// A place in a saved pair that is on its way to the daemon. It counts as saved, and is
/// said to be, only once the pair is.
#[derive(Clone, Debug)]
struct Placing {
    pair: String,
    /// The agent whose place it is; `None` for the lead.
    agent: Option<String>,
    spec: Spec,
    said: Option<(String, String)>,
}

#[derive(Clone, Debug)]
enum Pending {
    PairSave {
        id: String,
    },
    NewPair {
        id: String,
        label: String,
    },
    PairRemove {
        id: String,
        label: String,
    },
    Restore,
    Default {
        id: String,
    },
    AgentSave(Box<AgentSaved>),
    AgentRemove {
        id: String,
        at: String,
        name: String,
        project: Option<ProjectId>,
    },
    Moved,
    TurnOn,
}

#[derive(Clone, Debug, PartialEq)]
enum Adding {
    Put,
    InsteadOf(String),
}

#[derive(Debug)]
struct Editor {
    id: String,
    /// `None` while the daemon has not sent it.
    draft: Option<Agent>,
    base: Option<Agent>,
    /// Its place in the shown pair.
    spec: Option<Spec>,
    base_spec: Option<Spec>,
    /// Where it will go in the shown pair once it is saved for the first time.
    adding: Option<Adding>,
    project: Option<ProjectId>,
    project_name: Option<String>,
    renaming: bool,
    clash: Clash,
}

/// Whether a new agent's name is in use, kept until the name or the lists change.
#[derive(Debug, Default)]
struct Clash {
    checked: Option<(u64, String)>,
    why: Option<&'static str>,
}

impl Editor {
    fn is_new(&self) -> bool {
        self.draft.as_ref().is_some_and(|agent| agent.rev.is_none())
    }

    fn agent_dirty(&self) -> bool {
        self.draft != self.base
    }

    fn spec_dirty(&self) -> bool {
        self.spec != self.base_spec
    }

    fn dirty(&self) -> bool {
        self.agent_dirty() || self.spec_dirty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListFor {
    Add,
    Swap,
    All,
}

#[derive(Debug, Default)]
enum Panel {
    #[default]
    Closed,
    Lead {
        spec: Spec,
        base: Spec,
    },
    Agent(Box<Editor>),
    List {
        what: ListFor,
        /// The agent being swapped out.
        swapping: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    PickPair(String),
    NewPair,
    CancelNew,
    SaveNew,
    Rename,
    RenameDone,
    RenameCancel,
    CopyPair,
    /// Copy the built-in pair and go on to what was asked for.
    CopyToAdd,
    CopyToSwap,
    MakeDefault,
    AskRemovePair,
    RestorePairs,
    AtMost(u8),
    OpenLead,
    OpenAgent(String),
    OpenAdd,
    OpenAll,
    Close,
    Add(String),
    Swap,
    TakeOut,
    NewAgent,
    CopyAgent,
    SaveAgent,
    SaveLead,
    AskRemoveAgent,
    RenameAgent,
    Reload,
    ChooseSkills,
    SkillsChosen(Option<Vec<String>>),
    TurnOn(Vec<Gap>),
    Retry,
}

impl Act {
    /// Whether doing it throws the open panel away.
    fn leaves_panel(&self) -> bool {
        matches!(
            self,
            Act::PickPair(_)
                | Act::NewPair
                | Act::CancelNew
                | Act::CopyPair
                | Act::CopyToAdd
                | Act::CopyToSwap
                | Act::OpenLead
                | Act::OpenAgent(_)
                | Act::OpenAdd
                | Act::OpenAll
                | Act::Close
                | Act::Swap
                | Act::TakeOut
                | Act::NewAgent
        )
    }
}

#[derive(Clone, Debug)]
enum Confirm {
    RemovePair {
        id: String,
        label: String,
    },
    RemoveAgent {
        id: String,
        at: String,
        name: String,
        body: String,
        project: Option<ProjectId>,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Notice {
    text: String,
    stale: bool,
}

#[derive(Debug, Default)]
pub struct State {
    /// The open project's name, for "off in acmeweb-v2" and "Only in acmeweb-v2".
    pub project_name: Option<String>,
    pairs: Vec<Pair>,
    listed: bool,
    agents: Vec<Agent>,
    agents_listed: bool,
    /// Agents a pair names that the list does not hold; `None` when there is no such agent.
    found: BTreeMap<String, Option<Agent>>,
    looking: Vec<(PortCommandId, String)>,
    skills: Vec<Skill>,
    skills_listed: bool,
    skills_off: Vec<String>,
    packs: Vec<PackInfo>,
    packs_listed: bool,
    inside: BTreeMap<String, Vec<PackSkill>>,
    opening_packs: Vec<(PortCommandId, String)>,
    default: Option<String>,
    /// The first `settings` answer is in, so the default pair has had its chance to be shown.
    default_known: bool,
    reads: BTreeMap<Read, PortCommandId>,
    read_errors: BTreeMap<Read, String>,
    open_read: Option<(PortCommandId, String)>,
    acts: Vec<(PortCommandId, Pending)>,
    outbox: Vec<(&'static str, Value, Pending)>,
    /// Pairs changed here that still have to be sent.
    unsaved: BTreeSet<String>,
    person: PersonTarget,
    loaded_for: Option<Option<ProjectId>>,
    reload: bool,
    /// The last frame the page was drawn in, so that coming back to it reads again.
    last_pass: Option<u64>,
    /// The open agent may have changed under the panel.
    reread: bool,
    current: Option<String>,
    fresh: Option<Pair>,
    rename: Option<String>,
    panel: Panel,
    lists: lists::Lists,
    picker: Option<picker::Picker>,
    ask: Option<Act>,
    confirm: Option<Confirm>,
    /// What the daemon said no to about a pair, as the whole line to show.
    pair_error: Option<String>,
    placing: Option<Placing>,
    notice: Option<Notice>,
    toast: Option<Toast>,
    auto_opened: bool,
    /// Counts every change to what the lists show, so they are only rebuilt then.
    revision: u64,
    gap_cache: RefCell<GapCache>,
}

/// What each agent on screen is missing, worked out once per revision.
#[derive(Debug, Default)]
struct GapCache {
    revision: u64,
    /// By agent id, and whether it is the one being edited.
    of: BTreeMap<(String, bool), Arc<[Gap]>>,
}

impl State {
    fn project(&self) -> Option<ProjectId> {
        self.person.project
    }

    fn project_word(&self) -> &str {
        self.project_name.as_deref().unwrap_or("this project")
    }

    fn shown(&self) -> Option<&Pair> {
        if let Some(fresh) = &self.fresh {
            return Some(fresh);
        }
        let current = self.current.as_deref()?;
        self.pairs.iter().find(|pair| pair.id == current)
    }

    /// The id a change of the shown pair is filed under.
    fn shown_id(&self) -> Option<String> {
        self.shown().map(|pair| pair.id.clone())
    }

    fn pair_mut(&mut self, id: &str) -> Option<&mut Pair> {
        if id.is_empty() {
            self.fresh.as_mut()
        } else {
            self.pairs.iter_mut().find(|pair| pair.id == id)
        }
    }

    /// Change a pair on screen; a saved one is also sent.
    fn change_pair(&mut self, id: &str, change: impl FnOnce(&mut Pair)) {
        let Some(pair) = self.pair_mut(id) else {
            return;
        };
        change(pair);
        if !id.is_empty() {
            self.unsaved.insert(id.to_owned());
        }
        self.revision += 1;
    }

    fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents
            .iter()
            .find(|agent| agent.id == id)
            .or_else(|| self.found.get(id).and_then(Option::as_ref))
    }

    fn agent_name(&self, id: &str) -> String {
        self.agent(id)
            .map_or_else(|| id.to_owned(), |agent| agent.name.clone())
    }

    /// A pair's agents as the team shows them: the person's own first, then by name.
    fn ordered(&self, pair: &Pair) -> Vec<(String, Spec)> {
        let mut agents = pair.agents.clone();
        agents.sort_by_cached_key(|(id, _)| match self.agent(id) {
            Some(agent) => (rank(&agent.at), agent.name.to_lowercase()),
            None => (u8::MAX, id.clone()),
        });
        agents
    }

    fn pairs_with(&self, agent: &str) -> impl Iterator<Item = &Pair> {
        self.pairs.iter().filter(move |pair| pair.holds(agent))
    }

    fn pack_label(&self, id: &str) -> String {
        self.packs
            .iter()
            .find(|pack| pack.id == id)
            .map_or_else(|| id.to_owned(), |pack| pack.label.clone())
    }

    fn skill_pack(&self, name: &str) -> Option<&str> {
        self.skills
            .iter()
            .find(|skill| skill.name == name)
            .and_then(|skill| skill.pack.as_deref())
            .or_else(|| {
                self.inside
                    .iter()
                    .find(|(_, skills)| skills.iter().any(|skill| skill.name == name))
                    .map(|(pack, _)| pack.as_str())
            })
    }

    /// Why `name` is not usable here, if it is not.
    fn gap(&self, agent: &Agent, name: &str) -> Option<Gap> {
        let told = agent.missing.iter().find(|gap| gap.name == name);
        if !self.skills_listed {
            return told.cloned();
        }
        let gap = |why, pack: Option<&str>| {
            Some(Gap {
                name: name.to_owned(),
                why,
                pack: pack.map(str::to_owned),
                also_off: why == Why::PackOff && self.skills_off.iter().any(|off| off == name),
            })
        };
        if let Some(skill) = self.skills.iter().find(|skill| skill.name == name) {
            return if skill.off {
                gap(Why::Off, skill.pack.as_deref())
            } else {
                None
            };
        }
        if !self.packs_listed {
            return told.cloned();
        }
        let shipped = forge_packs::packs()
            .iter()
            .find(|pack| pack.skills.iter().any(|file| file.name == name))
            .map(|pack| pack.id);
        let off_pack = [
            self.skill_pack(name),
            shipped,
            told.and_then(|gap| gap.pack.as_deref()),
        ]
        .into_iter()
        .flatten()
        .find(|id| self.pack_off(id));
        match off_pack {
            Some(pack) => gap(Why::PackOff, Some(pack)),
            None => gap(Why::Gone, None),
        }
    }

    fn pack_off(&self, id: &str) -> bool {
        self.packs.iter().any(|pack| pack.id == id && !pack.on)
    }

    fn gaps(&self, agent: &Agent) -> Vec<Gap> {
        agent
            .skills
            .iter()
            .flatten()
            .filter_map(|name| self.gap(agent, name))
            .collect()
    }

    /// [`State::gaps`] for drawing: worked out again only when the revision moves.
    fn gaps_of(&self, id: &str, editing: bool, agent: &Agent) -> Arc<[Gap]> {
        let mut cache = self.gap_cache.borrow_mut();
        if cache.revision != self.revision {
            cache.revision = self.revision;
            cache.of.clear();
        }
        cache
            .of
            .entry((id.to_owned(), editing))
            .or_insert_with(|| self.gaps(agent).into())
            .clone()
    }

    /// The listed skills that are nowhere to be found.
    fn gone(&self, agent: &Agent) -> Vec<String> {
        self.gaps(agent)
            .into_iter()
            .filter(|gap| gap.why == Why::Gone)
            .map(|gap| gap.name)
            .collect()
    }

    fn built_in_missing(&self) -> bool {
        self.listed
            && forge_core::hydra::builtin_recipes()
                .iter()
                .any(|pair| !self.pairs.iter().any(|row| row.id == pair.id.as_str()))
    }

    /// The engine a place starts on: the one the agent has in another pair, else the lead's.
    fn new_place(&self, agent: &str) -> Spec {
        if let Some(spec) = self.pairs_with(agent).find_map(|pair| pair.spec(agent)) {
            return spec.clone();
        }
        let lead = self.shown().map(|pair| pair.lead.engine.clone());
        Spec::of(lead.as_deref().unwrap_or("claude"))
    }

    fn fresh_lead(&self) -> Spec {
        let default = self.default.as_deref();
        self.pairs
            .iter()
            .find(|pair| Some(pair.id.as_str()) == default)
            .or_else(|| self.shown())
            .map_or_else(|| Spec::of("claude"), |pair| pair.lead.clone())
    }

    fn panel_dirty(&self) -> bool {
        match &self.panel {
            Panel::Lead { spec, base } => spec != base,
            Panel::Agent(editor) => editor.dirty(),
            Panel::Closed | Panel::List { .. } => false,
        }
    }

    fn fresh_started(&self) -> bool {
        self.fresh
            .as_ref()
            .is_some_and(|pair| !pair.label.is_empty() || !pair.agents.is_empty())
    }

    fn saving_agent(&self) -> bool {
        self.acts
            .iter()
            .any(|(_, pending)| matches!(pending, Pending::AgentSave(_)))
    }

    fn saving_new_pair(&self) -> bool {
        self.acts
            .iter()
            .any(|(_, pending)| matches!(pending, Pending::NewPair { .. }))
    }

    fn fail(&mut self, why: String) {
        self.notice = Some(Notice {
            stale: is_stale(&why),
            text: why,
        });
    }

    fn say(&mut self, title: String, sub: String) {
        self.toast = Some(Toast {
            tone: ToastTone::Changed,
            title,
            sub,
            undo: None,
        });
    }

    /// The name of the project `editor` was opened in, which may no longer be the open one.
    fn word_of<'a>(&'a self, editor: &'a Editor) -> &'a str {
        if editor.project.is_none() || editor.project == self.project() {
            return self.project_word();
        }
        editor.project_name.as_deref().unwrap_or("its project")
    }

    /// Why a new agent cannot be called `name`.
    fn name_clash(&self, name: &str) -> Option<&'static str> {
        let wanted = name.trim().to_lowercase();
        if wanted.is_empty() {
            return None;
        }
        let listed = self
            .agents
            .iter()
            .chain(self.found.values().flatten())
            .find(|agent| agent.name.trim().to_lowercase() == wanted);
        let forge = "Forge already has an agent with this name. Pick another.";
        match listed.map(|agent| agent.at.as_str()) {
            Some(BUILT_IN) => Some(forge),
            Some(PACK) => Some("A pack already has an agent with this name. Pick another."),
            Some(_) => Some("You already have an agent with this name. Pick another."),
            None => reserved(&wanted).then_some(forge),
        }
    }

    fn sync(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, pass: u64) {
        if self.last_pass.is_some_and(|last| pass > last + 1) {
            self.reload = true;
            self.reread = true;
        }
        self.last_pass = Some(pass);
        self.person = cx.person;
        if self.loaded_for != Some(cx.project) {
            let switched = self.loaded_for.is_some();
            self.loaded_for = Some(cx.project);
            self.reload = true;
            if switched {
                self.agents.clear();
                self.agents_listed = false;
                self.skills.clear();
                self.skills_listed = false;
                self.packs.clear();
                self.packs_listed = false;
                self.found.clear();
                self.picker = None;
                if !self.panel_dirty() {
                    self.panel = Panel::Closed;
                    self.auto_opened = false;
                }
                self.revision += 1;
            }
        }
        if self.reload {
            self.reload = false;
            self.read_errors.clear();
            self.found.clear();
            for read in Read::ALL {
                let params = match (read.needs_project(), cx.project) {
                    (true, None) => continue,
                    (true, Some(project)) => json!({"project": project.0}),
                    (false, _) => json!({}),
                };
                let id = port.read(read.resource(), params, cx.person);
                self.reads.insert(read, id);
            }
        }
        if self.reread {
            self.reread = false;
            if let Panel::Agent(editor) = &self.panel
                && !editor.dirty()
                && !editor.is_new()
            {
                let id = editor.id.clone();
                self.read_agent(port, &id);
            }
        }
        self.look_up(port);
        self.flush(port);
    }

    fn read_agent(&mut self, port: &mut dyn AgentPort, id: &str) {
        let opened_in = match &self.panel {
            Panel::Agent(editor) if editor.id == id => editor.project,
            _ => None,
        };
        let Some(project) = opened_in.or(self.project()) else {
            return;
        };
        let params = json!({"id": id, "project": project.0});
        let command = port.read("role", params, self.person);
        self.open_read = Some((command, id.to_owned()));
    }

    /// Ask about the agents of the shown pair that the list does not hold.
    fn look_up(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.project().filter(|_| self.agents_listed) else {
            return;
        };
        let unknown: Vec<String> = self
            .shown()
            .into_iter()
            .flat_map(|pair| pair.agents.iter().map(|(id, _)| id))
            .filter(|id| {
                self.agent(id).is_none()
                    && !self.found.contains_key(*id)
                    && !self.looking.iter().any(|(_, asked)| asked == *id)
            })
            .cloned()
            .collect();
        for id in unknown {
            let params = json!({"id": id, "project": project.0});
            let command = port.read("role", params, self.person);
            self.looking.push((command, id));
        }
    }

    /// Send what is waiting. Also called after answers come in, so that a save of an agent
    /// is followed by the save of its pair even when the page is not on screen.
    pub fn flush(&mut self, port: &mut dyn AgentPort) {
        for (action, input, pending) in std::mem::take(&mut self.outbox) {
            let command = port.act(action, input, self.person);
            self.acts.push((command, pending));
        }
        let ready: Vec<String> = self
            .unsaved
            .iter()
            .filter(|id| {
                !self.acts.iter().any(
                    |(_, pending)| matches!(pending, Pending::PairSave { id: sent } if sent == *id),
                )
            })
            .cloned()
            .collect();
        for id in ready {
            self.unsaved.remove(&id);
            let Some(pair) = self.pairs.iter().find(|pair| pair.id == id) else {
                // Gone meanwhile: nothing will answer for a place that waits on it.
                self.placing.take_if(|placing| placing.pair == id);
                continue;
            };
            let mut input = json!({"doc": pair.doc()});
            if let Some(rev) = pair.rev {
                input["rev"] = json!(rev);
            }
            let command = port.act("pair.save", input, self.person);
            self.acts.push((command, Pending::PairSave { id }));
        }
    }

    /// The pair is being saved, so what a list says about it is older than the screen.
    fn holds_back(&self, id: &str) -> bool {
        self.unsaved.contains(id)
            || self
                .acts
                .iter()
                .any(|(_, pending)| matches!(pending, Pending::PairSave { id: sent } if sent == id))
    }

    fn take_pairs(&mut self, list: PairList) {
        let mut pairs: Vec<Pair> = list.pairs.iter().map(Pair::of).collect();
        for pair in &mut pairs {
            if self.holds_back(&pair.id)
                && let Some(local) = self.pairs.iter().find(|local| local.id == pair.id)
            {
                pair.clone_from(local);
            }
        }
        self.pairs = pairs;
        self.listed = true;
        let still = self
            .current
            .as_deref()
            .is_some_and(|id| self.pairs.iter().any(|pair| pair.id == id));
        if !still {
            let default = self.default.as_deref();
            self.current = self
                .pairs
                .iter()
                .find(|pair| Some(pair.id.as_str()) == default)
                .or_else(|| self.pairs.first())
                .map(|pair| pair.id.clone());
            if self.fresh.is_none() && !self.panel_dirty() {
                self.panel = Panel::Closed;
                self.auto_opened = false;
            }
        }
        self.follow_places();
    }

    /// The pairs may come in before the setting that names the default one; show it then,
    /// unless the person has something of their own on the page already.
    fn show_default_once(&mut self) {
        if std::mem::replace(&mut self.default_known, true) {
            return;
        }
        let Some(default) = self
            .pairs
            .iter()
            .find(|pair| Some(pair.id.as_str()) == self.default.as_deref())
        else {
            return;
        };
        let untouched = self.fresh.is_none()
            && !self.panel_dirty()
            && matches!(self.panel, Panel::Closed | Panel::Agent(_));
        if untouched && self.current.as_ref() != Some(&default.id) {
            self.current = Some(default.id.clone());
            self.panel = Panel::Closed;
            self.auto_opened = false;
        }
    }

    /// Take the shown pair's engines into a panel that has no change of its own.
    fn follow_places(&mut self) {
        let Some(pair) = self.shown().cloned() else {
            return;
        };
        match &mut self.panel {
            Panel::Lead { spec, base } if spec == base => {
                spec.clone_from(&pair.lead);
                base.clone_from(&pair.lead);
            }
            Panel::Agent(editor) if !editor.spec_dirty() && editor.adding.is_none() => {
                editor.spec = pair.spec(&editor.id).cloned();
                editor.base_spec.clone_from(&editor.spec);
            }
            _ => {}
        }
    }

    fn take_agents(&mut self, mut agents: Vec<Agent>) {
        agents.sort_by_key(|agent| rank(&agent.at));
        let mut seen = BTreeSet::new();
        agents.retain(|agent| seen.insert(agent.id.clone()));
        self.agents = agents;
        self.agents_listed = true;
    }

    fn opened(&mut self, asked: &str, agent: Agent) {
        let Panel::Agent(editor) = &mut self.panel else {
            return;
        };
        if editor.id != asked || (editor.draft.is_some() && editor.dirty()) {
            return;
        }
        editor.draft = Some(agent.clone());
        editor.base = Some(agent);
        self.notice = None;
    }

    fn open_editor(&mut self, port: &mut dyn AgentPort, id: &str) {
        let spec = self.shown().and_then(|pair| pair.spec(id)).cloned();
        self.panel = Panel::Agent(Box::new(Editor {
            id: id.to_owned(),
            draft: None,
            base: None,
            base_spec: spec.clone(),
            spec,
            adding: None,
            project: self.project(),
            project_name: self.project_name.clone(),
            renaming: false,
            clash: Clash::default(),
        }));
        self.notice = None;
        self.picker = None;
        self.read_agent(port, id);
    }

    fn open_lead(&mut self) {
        if let Some(lead) = self.shown().map(|pair| pair.lead.clone()) {
            self.panel = Panel::Lead {
                spec: lead.clone(),
                base: lead,
            };
            self.notice = None;
        }
    }

    fn open_list(&mut self, what: ListFor, swapping: Option<String>) {
        self.panel = Panel::List { what, swapping };
        self.lists.clear_query();
        self.notice = None;
    }

    fn close_panel(&mut self) {
        self.panel = Panel::Closed;
        self.notice = None;
        self.picker = None;
    }

    /// Do it, or ask first when it would throw unsaved text away.
    fn request(&mut self, port: &mut dyn AgentPort, act: Act) {
        let same = matches!(
            (&act, &self.panel),
            (Act::OpenAgent(id), Panel::Agent(editor)) if *id == editor.id
        ) || matches!((&act, &self.panel), (Act::OpenLead, Panel::Lead { .. }));
        if same {
            return;
        }
        let drops_fresh = matches!(
            act,
            Act::PickPair(_) | Act::NewPair | Act::CopyPair | Act::CancelNew
        ) && self.fresh_started();
        if (act.leaves_panel() && self.panel_dirty()) || drops_fresh {
            self.ask = Some(act);
        } else {
            self.perform(port, act);
        }
    }

    fn perform(&mut self, port: &mut dyn AgentPort, act: Act) {
        self.revision += 1;
        match act {
            Act::PickPair(id) => {
                self.current = Some(id);
                self.fresh = None;
                self.rename = None;
                self.pair_error = None;
                self.close_panel();
                self.auto_opened = false;
            }
            Act::NewPair => {
                self.fresh = Some(Pair::fresh(self.fresh_lead()));
                self.rename = None;
                self.pair_error = None;
                self.open_list(ListFor::Add, None);
            }
            Act::CopyPair => {
                self.fresh = self.shown().map(Pair::copy);
                self.rename = None;
                self.close_panel();
            }
            Act::CopyToAdd => {
                self.perform(port, Act::CopyPair);
                self.open_list(ListFor::Add, None);
            }
            Act::CopyToSwap => {
                if let Panel::Agent(editor) = &self.panel {
                    let old = editor.id.clone();
                    self.perform(port, Act::CopyPair);
                    self.open_list(ListFor::Swap, Some(old));
                }
            }
            Act::CancelNew => {
                self.fresh = None;
                self.pair_error = None;
                self.close_panel();
                self.auto_opened = false;
            }
            Act::SaveNew => self.save_new(port),
            Act::Rename => self.rename = self.shown().map(|pair| pair.label.clone()),
            Act::RenameCancel => self.rename = None,
            Act::RenameDone => {
                let Some(label) = self.rename.take() else {
                    return;
                };
                let label = label.trim().to_owned();
                if let Some(id) = self.shown_id()
                    && !label.is_empty()
                    && self.shown().is_some_and(|pair| pair.label != label)
                {
                    self.change_pair(&id, |pair| pair.label = label);
                }
            }
            Act::MakeDefault => {
                if let Some(id) = self.shown_id() {
                    let input = json!({"key": DEFAULT_KEY, "text": id, "layer": "app"});
                    let command = port.act("settings.set", input, self.person);
                    self.acts.push((command, Pending::Default { id }));
                }
            }
            Act::AskRemovePair => {
                if let Some(pair) = self.shown() {
                    self.confirm = Some(Confirm::RemovePair {
                        id: pair.id.clone(),
                        label: pair.label.clone(),
                    });
                }
            }
            Act::RestorePairs => {
                let command = port.act("pair.restore", json!({}), self.person);
                self.acts.push((command, Pending::Restore));
            }
            Act::AtMost(at_most) => {
                if let Some(id) = self.shown_id() {
                    self.change_pair(&id, |pair| pair.max = at_most);
                }
            }
            Act::OpenLead => self.open_lead(),
            Act::OpenAgent(id) => self.open_editor(port, &id),
            Act::OpenAdd => self.open_list(ListFor::Add, None),
            Act::OpenAll => self.open_list(ListFor::All, None),
            Act::Close => self.close_panel(),
            Act::Add(id) => self.add(port, &id),
            Act::Swap => {
                if let Panel::Agent(editor) = &self.panel {
                    let old = editor.id.clone();
                    self.open_list(ListFor::Swap, Some(old));
                }
            }
            Act::TakeOut => {
                if let Panel::Agent(editor) = &self.panel {
                    let agent = editor.id.clone();
                    if let Some(id) = self.shown_id() {
                        self.change_pair(&id, |pair| {
                            pair.agents.retain(|(held, _)| *held != agent);
                        });
                    }
                    self.close_panel();
                }
            }
            Act::NewAgent => self.new_agent(),
            Act::CopyAgent => self.copy_agent(port),
            Act::SaveAgent => self.save_agent(port),
            Act::SaveLead => self.save_lead(),
            Act::AskRemoveAgent => self.ask_remove_agent(),
            Act::RenameAgent => {
                if let Panel::Agent(editor) = &mut self.panel {
                    editor.renaming = true;
                }
            }
            Act::Reload => {
                if let Panel::Agent(editor) = &mut self.panel {
                    editor.draft = None;
                    editor.base = None;
                    let id = editor.id.clone();
                    self.notice = None;
                    self.read_agent(port, &id);
                }
                self.reload = true;
            }
            Act::ChooseSkills => {
                if let Panel::Agent(editor) = &self.panel
                    && let Some(agent) = &editor.draft
                {
                    self.picker = Some(picker::Picker::open(agent));
                }
            }
            Act::SkillsChosen(chosen) => {
                if let Panel::Agent(editor) = &mut self.panel
                    && let Some(agent) = &mut editor.draft
                {
                    // The same names in another order are not a change to save.
                    let names = |list: &Option<Vec<String>>| {
                        list.as_ref()
                            .map(|list| list.iter().cloned().collect::<BTreeSet<_>>())
                    };
                    if names(&agent.skills) != names(&chosen) {
                        agent.skills = chosen;
                    }
                }
                self.picker = None;
            }
            Act::TurnOn(gaps) => {
                if let Some(project) = self.project() {
                    for (action, input) in turn_on_calls(&gaps, &self.skills_off, project) {
                        self.outbox.push((action, input, Pending::TurnOn));
                    }
                }
            }
            Act::Retry => self.reload = true,
        }
        self.flush(port);
    }

    fn add(&mut self, port: &mut dyn AgentPort, agent: &str) {
        let Some(id) = self.shown_id() else {
            return;
        };
        let swapping = match &self.panel {
            Panel::List { swapping, .. } => swapping.clone(),
            _ => None,
        };
        match swapping {
            Some(old) => {
                let spec = self.shown().and_then(|pair| pair.spec(&old)).cloned();
                let spec = spec.unwrap_or_else(|| self.new_place(agent));
                self.change_pair(&id, |pair| pair.swap(&old, agent, spec));
                self.open_editor(port, agent);
            }
            None => {
                let full = self
                    .shown()
                    .is_none_or(|pair| pair.holds(agent) || pair.agents.len() >= MAX_AGENTS);
                if !full {
                    let spec = self.new_place(agent);
                    self.change_pair(&id, |pair| pair.put(agent, spec));
                }
            }
        }
    }

    fn new_agent(&mut self) {
        let adding = match &self.panel {
            Panel::List {
                what: ListFor::Add, ..
            } => self
                .shown()
                .filter(|pair| !pair.built_in && pair.agents.len() < MAX_AGENTS)
                .map(|_| Adding::Put),
            Panel::List {
                swapping: Some(old),
                ..
            } => Some(Adding::InsteadOf(old.clone())),
            _ => None,
        };
        let spec = adding.as_ref().map(|adding| match adding {
            Adding::Put => self.new_place(""),
            Adding::InsteadOf(old) => self
                .shown()
                .and_then(|pair| pair.spec(old))
                .cloned()
                .unwrap_or_else(|| self.new_place("")),
        });
        self.panel = Panel::Agent(Box::new(Editor {
            id: String::new(),
            draft: Some(Agent::blank()),
            base: Some(Agent::blank()),
            base_spec: spec.clone(),
            spec,
            adding,
            project: self.project(),
            project_name: self.project_name.clone(),
            renaming: true,
            clash: Clash::default(),
        }));
        self.notice = None;
    }

    fn taken(&self, id: &str) -> bool {
        reserved(id)
            || self.agents.iter().any(|agent| agent.id == id)
            || self.found.contains_key(id)
    }

    fn save_lead(&mut self) {
        let Panel::Lead { spec, .. } = &self.panel else {
            return;
        };
        let lead = spec.clone();
        let Some(id) = self.shown_id() else {
            return;
        };
        if id.is_empty() {
            if let Panel::Lead { base, .. } = &mut self.panel {
                base.clone_from(&lead);
            }
        } else {
            self.placing = Some(Placing {
                pair: id.clone(),
                agent: None,
                spec: lead.clone(),
                said: None,
            });
        }
        self.change_pair(&id, |pair| pair.lead = lead);
    }

    /// Make a copy of the open agent. A copy of one that cannot be changed takes its place
    /// in the shown pair.
    fn copy_agent(&mut self, port: &mut dyn AgentPort) {
        let Panel::Agent(editor) = &self.panel else {
            return;
        };
        let Some(source) = &editor.draft else {
            return;
        };
        let mut copy = source.copy(|id| self.taken(id));
        let gone = self.gone(source);
        let project = editor.project.or(self.project());
        let input = copy.save_input(&copy.id, project, None, &gone);
        copy.skills = copy.without(&gone);
        let place = self
            .shown()
            .filter(|pair| source.read_only() && !pair.built_in && pair.holds(&editor.id))
            .zip(editor.spec.clone())
            .map(|(pair, spec)| Place {
                pair: pair.id.clone(),
                instead_of: Some(editor.id.clone()),
                spec,
            });
        let saved = AgentSaved {
            id: copy.id.clone(),
            agent: copy,
            place,
            moved_from: None,
            open: true,
            source: editor.id.clone(),
            project,
            project_name: self.word_of(editor).to_owned(),
            left_out: gone,
        };
        let command = port.act("role.save", input, self.person);
        self.acts
            .push((command, Pending::AgentSave(Box::new(saved))));
    }

    fn save_agent(&mut self, port: &mut dyn AgentPort) {
        let pair = self.shown().map(|pair| (pair.id.clone(), pair.built_in));
        let gone = match &self.panel {
            Panel::Agent(editor) => editor.draft.as_ref().map(|draft| self.gone(draft)),
            _ => None,
        }
        .unwrap_or_default();
        let Panel::Agent(editor) = &self.panel else {
            return;
        };
        let Some(draft) = &editor.draft else {
            return;
        };
        let new = draft.rev.is_none();
        if new && self.name_clash(&draft.name).is_some() {
            return;
        }
        // A new agent never takes the id of another one, which long names can cut to.
        let id = if new {
            model::free_id(&draft.id_or_slug(), |id| self.taken(id))
        } else {
            draft.id_or_slug()
        };
        let project_name = self.word_of(editor).to_owned();
        let Panel::Agent(editor) = &mut self.panel else {
            return;
        };
        let (Some(draft), Some(base)) = (&editor.draft, &editor.base) else {
            return;
        };
        let pair = pair.filter(|(_, built_in)| !built_in).map(|(id, _)| id);
        let placed = new && editor.adding.is_some() || editor.spec_dirty();
        let place = pair
            .filter(|_| placed)
            .zip(editor.spec.clone())
            .map(|(pair, spec)| Place {
                pair,
                instead_of: match &editor.adding {
                    Some(Adding::InsteadOf(old)) => Some(old.clone()),
                    Some(Adding::Put) | None => None,
                },
                spec,
            });
        if !new && !editor.agent_dirty() {
            if let Some(place) = place {
                if place.pair.is_empty() {
                    editor.base_spec.clone_from(&editor.spec);
                } else {
                    let name = draft.name.clone();
                    self.placing = Some(Placing {
                        pair: place.pair.clone(),
                        agent: Some(id.clone()),
                        spec: place.spec.clone(),
                        said: Some((format!("Saved {name}"), "its place in the pair".to_owned())),
                    });
                }
                self.put(&place, &id);
            }
            return;
        }
        if draft.read_only() || draft.why_not().is_some() {
            return;
        }
        let moved_from = (!new && draft.at != base.at).then(|| base.at.clone());
        let mut agent = draft.clone();
        if moved_from.is_some() {
            agent.rev = None;
        }
        let project = editor.project.or(self.person.project);
        let written = (!new && moved_from.is_none()).then_some(&base.skills);
        let input = agent.save_input(&id, project, written, &gone);
        let left_out = if written == Some(&draft.skills) {
            Vec::new()
        } else {
            gone
        };
        let saved = AgentSaved {
            id,
            agent: draft.clone(),
            place,
            moved_from,
            open: false,
            source: editor.id.clone(),
            project,
            project_name,
            left_out,
        };
        self.notice = None;
        let command = port.act("role.save", input, self.person);
        self.acts
            .push((command, Pending::AgentSave(Box::new(saved))));
    }

    fn put(&mut self, place: &Place, agent: &str) {
        let pair = place.pair.clone();
        self.change_pair(&pair, |pair| match &place.instead_of {
            Some(old) => pair.swap(old, agent, place.spec.clone()),
            None => pair.put(agent, place.spec.clone()),
        });
    }

    fn save_new(&mut self, port: &mut dyn AgentPort) {
        let Some(pair) = self
            .fresh
            .as_ref()
            .filter(|pair| pair.why_not().is_none() && !self.saving_new_pair())
        else {
            return;
        };
        let input = json!({"doc": pair.doc()});
        let pending = Pending::NewPair {
            id: model::slug(&pair.label),
            label: pair.label.trim().to_owned(),
        };
        self.pair_error = None;
        let command = port.act("pair.save", input, self.person);
        self.acts.push((command, pending));
    }

    fn ask_remove_agent(&mut self) {
        let Panel::Agent(editor) = &self.panel else {
            return;
        };
        let Some(agent) = &editor.draft else {
            return;
        };
        let held: Vec<&str> = self
            .pairs_with(&agent.id)
            .map(|pair| pair.label.as_str())
            .collect();
        let body = match held.split_last() {
            None => "It is in no pair. You can undo this.".to_owned(),
            Some((last, [])) => format!(
                "It is in {last}, whose lead cannot start it until it is back. You can undo this."
            ),
            Some((last, rest)) => format!(
                "It is in {} and {last}, whose leads cannot start it until it is back. You can undo this.",
                rest.join(", ")
            ),
        };
        self.confirm = Some(Confirm::RemoveAgent {
            id: agent.id.clone(),
            at: agent.at.clone(),
            name: agent.name.clone(),
            body,
            project: editor.project.or(self.project()),
        });
    }

    fn confirmed(&mut self, port: &mut dyn AgentPort, confirm: Confirm) {
        match confirm {
            Confirm::RemovePair { id, label } => {
                let command = port.act("pair.remove", json!({"id": id}), self.person);
                self.acts.push((command, Pending::PairRemove { id, label }));
            }
            Confirm::RemoveAgent {
                id,
                at,
                name,
                project,
                ..
            } => {
                let mut input = json!({"id": id, "at": at});
                if let Some(project) = project {
                    input["project"] = json!(project.0);
                }
                let command = port.act("role.remove", input, self.person);
                let pending = Pending::AgentRemove {
                    id,
                    at,
                    name,
                    project,
                };
                self.acts.push((command, pending));
            }
        }
    }

    fn finish(&mut self, pending: Pending, result: &Result<PortOutcome, String>) {
        let outcome = match result {
            Ok(PortOutcome::Acted { outcome, .. }) => outcome,
            Ok(_) => return,
            Err(why) => {
                self.refused(&pending, why.clone());
                return;
            }
        };
        let rev = outcome.data.get("rev").and_then(Value::as_u64);
        match pending {
            Pending::PairSave { id } => {
                if let Some(pair) = self.pairs.iter_mut().find(|pair| pair.id == id) {
                    pair.rev = rev.or(pair.rev);
                }
                self.pair_error = None;
                if let Some(placing) = self
                    .placing
                    .take_if(|placing| placing.pair == id && !self.unsaved.contains(&id))
                {
                    self.placed(placing);
                }
            }
            Pending::NewPair { id, label } => {
                if let Some(mut pair) = self.fresh.take() {
                    pair.id.clone_from(&id);
                    pair.rev = rev;
                    self.pairs.retain(|held| held.id != id);
                    self.pairs.push(pair);
                }
                self.current = Some(id);
                if !self.panel_dirty() {
                    self.close_panel();
                    self.auto_opened = false;
                }
                self.say(format!("Saved {label}"), "a pair of yours".to_owned());
            }
            Pending::PairRemove { id, label } => {
                self.pairs.retain(|pair| pair.id != id);
                self.placing.take_if(|placing| placing.pair == id);
                let was_default = self.default.as_deref() == Some(id.as_str());
                self.default.take_if(|_| was_default);
                self.current = self.pairs.first().map(|pair| pair.id.clone());
                self.leave_the_place();
                self.auto_opened = false;
                let sub = if was_default {
                    "It was the default. New teams start without a pair."
                } else {
                    "Agents and pairs"
                };
                self.say(format!("Removed {label}"), sub.to_owned());
            }
            Pending::Restore => self.say(
                "Restored the built-in pairs".to_owned(),
                "Agents and pairs".to_owned(),
            ),
            Pending::Default { id } => self.default = Some(id),
            Pending::AgentSave(saved) => self.agent_saved(*saved, rev),
            Pending::AgentRemove {
                id,
                at,
                name,
                project,
            } => {
                self.agents.retain(|agent| agent.id != id);
                self.close_panel();
                let project = project.map(|project| project.0);
                self.toast = Some(Toast {
                    tone: ToastTone::Changed,
                    title: format!("Moved {name} to trash"),
                    sub: "Undo puts it back".to_owned(),
                    undo: Some(ToastUndo {
                        action: "role.restore".to_owned(),
                        input: json!({"id": id, "at": at, "project": project}),
                    }),
                });
            }
            Pending::Moved | Pending::TurnOn => {}
        }
        self.reload = true;
        self.revision += 1;
    }

    fn placed(&mut self, placing: Placing) {
        match (&mut self.panel, &placing.agent) {
            (Panel::Agent(editor), Some(agent)) if editor.id == *agent => {
                editor.base_spec = Some(placing.spec);
                editor.adding = None;
            }
            (Panel::Lead { base, .. }, None) => *base = placing.spec,
            _ => {}
        }
        if let Some((title, sub)) = placing.said {
            self.say(title, sub);
        }
    }

    /// The shown pair is gone: the panel goes with it, unless an agent's text is not saved.
    fn leave_the_place(&mut self) {
        match &mut self.panel {
            Panel::Agent(editor) if editor.agent_dirty() => {
                editor.spec = None;
                editor.base_spec = None;
                editor.adding = None;
            }
            _ => self.close_panel(),
        }
    }

    /// Put the panel back to what is saved, once the person lets its changes go.
    fn revert_panel(&mut self) {
        match &mut self.panel {
            Panel::Lead { spec, base } => spec.clone_from(base),
            Panel::Agent(editor) => {
                editor.draft.clone_from(&editor.base);
                editor.spec.clone_from(&editor.base_spec);
                editor.renaming = editor.is_new();
            }
            Panel::Closed | Panel::List { .. } => {}
        }
    }

    fn agent_saved(&mut self, saved: AgentSaved, rev: Option<u64>) {
        let AgentSaved {
            id,
            mut agent,
            place,
            moved_from,
            open,
            source,
            project,
            project_name,
            left_out,
        } = saved;
        let sent = agent.skills.clone();
        if !open {
            agent.skills = agent.without(&left_out);
        }
        if let Some(from) = moved_from {
            let mut input = json!({"id": id, "at": from});
            if let Some(project) = project {
                input["project"] = json!(project.0);
            }
            self.outbox.push(("role.remove", input, Pending::Moved));
        }
        let before = std::mem::replace(&mut agent.rev, rev.or(Some(0)));
        agent.id.clone_from(&id);
        match self.agents.iter_mut().find(|held| held.id == id) {
            Some(held) => held.clone_from(&agent),
            None => self.agents.insert(0, agent.clone()),
        }
        if let Some(place) = &place {
            self.put(place, &id);
        }
        let spec = self.shown().and_then(|pair| pair.spec(&id)).cloned();
        // A saved pair has the last word on whether the place is saved.
        let waits = place
            .as_ref()
            .filter(|place| !open && !place.pair.is_empty())
            .cloned();
        if let Panel::Agent(editor) = &mut self.panel {
            if open && editor.id == source {
                editor.id.clone_from(&id);
                editor.draft = Some(agent.clone());
                editor.base = Some(agent.clone());
                editor.spec.clone_from(&spec);
                editor.base_spec = spec;
                editor.renaming = false;
                editor.adding = None;
            } else if !open
                && editor.draft.as_ref().is_some_and(|draft| {
                    draft.rev == before && (draft.id == id || draft.id.is_empty())
                })
            {
                if let Some(draft) = &mut editor.draft {
                    draft.rev = agent.rev;
                    draft.id.clone_from(&id);
                    if draft.skills == sent {
                        draft.skills.clone_from(&agent.skills);
                    }
                }
                editor.id.clone_from(&id);
                editor.base = Some(agent.clone());
                editor.renaming = false;
                if waits.is_none() {
                    editor.adding = None;
                    if place.is_some() {
                        editor.base_spec.clone_from(&editor.spec);
                    }
                } else if editor.adding.is_some() {
                    // Not in the pair until the pair is saved, so Save stays on.
                    editor.base_spec = None;
                }
            }
        }
        self.notice = None;
        let title = if open {
            format!("Made {}", agent.name)
        } else {
            format!("Saved {}", agent.name)
        };
        let mut sub = match agent.at.as_str() {
            PROJECT => format!("only in {project_name}"),
            _ => "yours, in every project".to_owned(),
        };
        if !left_out.is_empty() {
            sub.push_str(&format!(
                ". Left out, not installed: {}",
                left_out.join(", ")
            ));
        }
        match waits {
            Some(place) => {
                self.placing = Some(Placing {
                    pair: place.pair,
                    agent: Some(id),
                    spec: place.spec,
                    said: Some((title, sub)),
                });
            }
            None => self.say(title, sub),
        }
    }

    fn refused(&mut self, pending: &Pending, why: String) {
        match pending {
            Pending::PairSave { id } => {
                self.unsaved.remove(id);
                self.placing.take_if(|placing| placing.pair == *id);
                self.pair_error = Some(format!("The pair was not saved: {why}"));
            }
            Pending::NewPair { .. } => {
                self.pair_error = Some(format!("The pair was not saved: {why}"));
            }
            Pending::PairRemove { .. } => {
                self.pair_error = Some(format!("The pair was not removed: {why}"));
            }
            Pending::Restore => {
                self.pair_error = Some(format!("The built-in pairs were not restored: {why}"));
            }
            Pending::Default { .. } => {
                self.pair_error = Some(format!("The default pair was not changed: {why}"));
            }
            Pending::AgentSave(_)
            | Pending::AgentRemove { .. }
            | Pending::Moved
            | Pending::TurnOn => self.fail(why),
        }
        self.reload = true;
    }

    fn answered(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        if let Some(read) = self
            .reads
            .iter()
            .find_map(|(read, asked)| (*asked == id).then_some(*read))
        {
            self.reads.remove(&read);
            self.took(read, result);
        } else if self
            .open_read
            .as_ref()
            .is_some_and(|(asked, _)| *asked == id)
        {
            let Some((_, asked)) = self.open_read.take() else {
                return;
            };
            match data_of::<Agent>(result) {
                Some(Ok(agent)) => self.opened(&asked, agent),
                Some(Err(why)) => self.fail(why),
                None => {}
            }
        } else if let Some(at) = self.looking.iter().position(|(asked, _)| *asked == id) {
            let (_, agent) = self.looking.remove(at);
            let found = data_of::<Agent>(result).and_then(Result::ok);
            self.found.insert(agent, found);
        } else if let Some(at) = self
            .opening_packs
            .iter()
            .position(|(asked, _)| *asked == id)
        {
            let (_, pack) = self.opening_packs.remove(at);
            if let Some(Ok(inside)) = data_of::<PackInside>(result) {
                self.inside.insert(pack, inside.skills);
            }
        } else if let Some(at) = self.acts.iter().position(|(sent, _)| *sent == id) {
            let (_, pending) = self.acts.remove(at);
            self.finish(pending, result);
        } else if let Ok(PortOutcome::Acted { action, .. }) = result
            && action == "role.restore"
        {
            self.reload = true;
            return;
        } else {
            return;
        }
        self.revision += 1;
    }

    fn took(&mut self, read: Read, result: &Result<PortOutcome, String>) {
        let problem = match read {
            Read::Pairs => data_of::<PairList>(result).map(|list| list.map(|l| self.take_pairs(l))),
            Read::Settings => data_of::<SettingsView>(result).map(|view| {
                view.map(|view| {
                    self.default = view
                        .rows
                        .iter()
                        .find(|row| row.key == DEFAULT_KEY)
                        .and_then(|row| row.value.as_str())
                        .filter(|name| *name != "none")
                        .map(str::to_owned);
                    self.skills_off = off_in(&view);
                    self.show_default_once();
                })
            }),
            Read::Agents => {
                data_of::<Roles>(result).map(|list| list.map(|list| self.take_agents(list.roles)))
            }
            Read::Skills => data_of::<Skills>(result).map(|list| {
                list.map(|list| {
                    self.skills = list.skills;
                    self.skills_listed = true;
                })
            }),
            Read::Packs => data_of::<Packs>(result).map(|list| {
                list.map(|list| {
                    self.packs = list.packs;
                    self.packs_listed = true;
                })
            }),
        };
        if let Some(Err(why)) = problem {
            self.read_errors.insert(read, why);
        }
    }
}

/// Ids and names Forge keeps for its own.
fn reserved(word: &str) -> bool {
    word == "lead"
        || ROLES
            .iter()
            .any(|role| role.id.as_str() == word || role.label.to_lowercase() == word)
}

/// The order agents are offered in: the person's own first.
fn rank(at: &str) -> u8 {
    match at {
        YOURS => 0,
        PROJECT => 1,
        PACK => 2,
        _ => 3,
    }
}

/// The data of a read's answer; `None` for an answer that is not a read.
fn data_of<T: serde::de::DeserializeOwned>(
    result: &Result<PortOutcome, String>,
) -> Option<Result<T, String>> {
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => Some(decode_view::<T>(outcome)),
        Ok(_) => None,
        Err(why) => Some(Err(why.clone())),
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    state.answered(id, result);
}

pub fn event(state: &mut State, event: &Event) {
    let setting = event
        .payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|_| event.kind == SETTINGS_CHANGED)
        .is_some_and(|key| {
            key.starts_with("skills.") || key.starts_with("packs.") || key == DEFAULT_KEY
        });
    let role = event.kind == ROLE_CHANGED;
    if setting || role || matches!(event.kind.as_str(), PAIR_CHANGED | SKILL_CHANGED) {
        state.reload = true;
    }
    state.reread |= role;
}

pub fn reconnected(state: &mut State) {
    state.reads.clear();
    state.open_read = None;
    state.looking.clear();
    state.opening_packs.clear();
    state.acts.clear();
    state.placing = None;
    state.reload = true;
    state.reread = true;
}

/// Room the team needs before the panel can stand beside it.
fn team_least(theme: &Theme) -> f32 {
    theme.sizes.pair_picker + theme.space.s22 * 4.0
}

fn gap_x(theme: &Theme) -> f32 {
    theme.space.s18 + theme.space.s2
}

fn pad_x(theme: &Theme) -> f32 {
    theme.space.s22 + theme.space.s4
}

fn beside(theme: &Theme, width: f32) -> bool {
    width - 2.0 * pad_x(theme) - gap_x(theme) - theme.sizes.agent_panel >= team_least(theme)
}

/// Whether the panel takes the whole window but the rail, the settings list included.
pub fn covers(state: &State, theme: &Theme, page_width: f32) -> bool {
    !matches!(state.panel, Panel::Closed) && !beside(theme, page_width)
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    if let Some(toast) = state.toast.take() {
        *cx.toast = Some(toast);
    }
    state.sync(port, cx, ui.ctx().cumulative_pass_nr());
    // Escape on an open menu closes the menu only.
    let menu_open = egui::Popup::is_any_open(ui.ctx());
    let area = ui.available_rect_before_wrap();
    let inner = Rect::from_min_max(
        pos2(area.left() + pad_x(&theme), area.top() + theme.space.s22),
        pos2(
            area.right() - pad_x(&theme),
            area.bottom() - theme.space.s18,
        ),
    );
    let side = beside(&theme, area.width());
    auto_open(state, port, side);
    let engines: &[EngineInfo] = cx.engines;
    let mut acts = Vec::new();
    let mut open_packs = Vec::new();
    if !side && !matches!(state.panel, Panel::Closed) {
        panel::show(ui, &theme, engines, state, inner, true, &mut acts);
    } else {
        let body = header(ui, &theme, state, inner, &mut acts);
        if side {
            let split = body.right() - theme.sizes.agent_panel;
            let team = Rect::from_min_max(body.min, pos2(split - gap_x(&theme), body.bottom()));
            let beside = Rect::from_min_max(pos2(split, body.top()), body.max);
            left::show(ui, &theme, engines, state, team, &mut acts);
            panel::show(ui, &theme, engines, state, beside, false, &mut acts);
        } else {
            left::show(ui, &theme, engines, state, body, &mut acts);
        }
    }
    if state.picker.is_some() {
        picker::show(ui, &theme, state, &mut acts, &mut open_packs);
    } else if state.ask.is_none() && state.confirm.is_none() {
        let open = !matches!(state.panel, Panel::Closed);
        if menu_open {
            kit::holds_escape(ui.ctx());
        } else if state.rename.is_some() {
            if kit::form_escape(ui) {
                acts.push(Act::RenameCancel);
            }
        } else if (open || state.fresh.is_some()) && kit::form_escape(ui) {
            // Used up, or the question it brings up would take it as a no.
            ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            acts.push(if open { Act::Close } else { Act::CancelNew });
        }
    }
    if let Some(project) = state.project() {
        for pack in open_packs {
            let params = json!({"id": pack, "project": project.0});
            let command = port.read("pack", params, state.person);
            state.opening_packs.push((command, pack));
        }
    }
    for act in acts {
        state.request(port, act);
    }
    dialogs(ui, &theme, state, port);
    ui.advance_cursor_after_rect(area);
}

/// Open the first agent of the shown pair once, where there is room beside the team.
fn auto_open(state: &mut State, port: &mut dyn AgentPort, side: bool) {
    if !side || state.auto_opened || state.fresh.is_some() || !state.agents_listed {
        return;
    }
    let Some(first) = state
        .shown()
        .and_then(|pair| state.ordered(pair).into_iter().next())
        .map(|(id, _)| id)
    else {
        return;
    };
    state.auto_opened = true;
    if matches!(state.panel, Panel::Closed) {
        state.open_editor(port, &first);
    }
}

/// The title, its line and the two page buttons: beside each other, or the buttons under the
/// line where there is no room. Returns what is left under them.
fn header(ui: &mut Ui, theme: &Theme, state: &State, inner: Rect, acts: &mut Vec<Act>) -> Rect {
    let c = theme.colors;
    let title = ui.painter().layout_no_wrap(
        "Agents and pairs".to_owned(),
        font_semibold(theme.text.page_title),
        c.text,
    );
    let line = "A pair is a lead and the agents it may start. It works in every project.";
    let button = theme.sizes.input;
    let new = Btn::new("pairs.new", "New pair");
    let new = if state.fresh.is_some() {
        new
    } else {
        new.primary()
    };
    let all = Btn::new("agents.all", "All agents");
    let buttons = new.natural_width(ui, theme) + all.natural_width(ui, theme) + theme.space.s8;
    let under = title.size().x + theme.space.s12 + buttons > inner.width();
    let beside = if under {
        0.0
    } else {
        buttons + theme.space.s12
    };
    let summary = ui.painter().layout(
        line.to_owned(),
        font_regular(theme.text.card_title),
        c.text_2,
        (inner.width() - beside).max(0.0),
    );
    let mut height = title.size().y + theme.space.s4 + summary.size().y;
    ui.painter().galley(inner.min, title.clone(), c.text);
    ui.painter().galley(
        pos2(inner.left(), inner.top() + title.size().y + theme.space.s4),
        summary,
        c.text_2,
    );
    let (at, layout) = if under {
        let at = pos2(inner.left(), inner.top() + height + theme.space.s10);
        height += theme.space.s10 + button;
        (at, egui::Layout::left_to_right(egui::Align::Min))
    } else {
        let at = pos2(inner.right() - buttons, inner.top());
        (at, egui::Layout::right_to_left(egui::Align::Min))
    };
    let row = Rect::from_min_size(at, egui::vec2(buttons, button));
    let mut side = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
    side.spacing_mut().item_spacing.x = theme.space.s8;
    let mut order = [(all, Act::OpenAll), (new, Act::NewPair)];
    if !under {
        // Laid out from the right, so the one on the right goes first.
        order.reverse();
    }
    for (btn, act) in order {
        if btn.height(button).clicked(&mut side, theme) {
            acts.push(act);
        }
    }
    Rect::from_min_max(
        pos2(inner.left(), inner.top() + height + theme.space.s14),
        inner.max,
    )
}

fn dialogs(ui: &mut Ui, theme: &Theme, state: &mut State, port: &mut dyn AgentPort) {
    if state.ask.is_some() {
        match popups::discard_dialog(ui, theme) {
            DialogChoice::Confirmed => {
                if let Some(act) = state.ask.take() {
                    state.revert_panel();
                    state.perform(port, act);
                }
            }
            DialogChoice::Cancelled => state.ask = None,
            DialogChoice::Pending => {}
        }
        return;
    }
    let Some(confirm) = state.confirm.clone() else {
        return;
    };
    let (title, body, verb) = match &confirm {
        Confirm::RemovePair { label, .. } => (
            format!("Remove {label}?"),
            "The pair goes. Its agents stay.".to_owned(),
            "Remove pair",
        ),
        Confirm::RemoveAgent { name, body, .. } => {
            (format!("Remove {name}?"), body.clone(), "Remove agent")
        }
    };
    kit::holds_escape(ui.ctx());
    match popups::team_dialog(ui, theme, &title, &body, verb) {
        DialogChoice::Confirmed => {
            state.confirm = None;
            state.confirmed(port, confirm);
        }
        DialogChoice::Cancelled => state.confirm = None,
        DialogChoice::Pending => {}
    }
}

/// Whether an agent can be changed here at all.
fn read_only_words(agent: &Agent) -> Option<&'static str> {
    match agent.at.as_str() {
        BUILT_IN => Some("Built into Forge. Make a copy to change it."),
        PACK => Some("It comes with a pack. Make a copy to change it."),
        _ => None,
    }
}
