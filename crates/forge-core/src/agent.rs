//! Agentic-mode domain types: composer modes, turns, session rows and the events
//! the daemon publishes for them. These types are the IPC boundary, so model and
//! effort strings are validated before they can exist.

use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::acp::{AcpSelection, AgentId};
use crate::engine::{EngineKind, ResumeToken, TokenUsage, TurnEnd};
use crate::hydra::{EngineSpec, RecipeId, builtin_recipe};
use crate::{NewEvent, Session, SessionId, Topic, UnixMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    Build,
    Plan,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TurnId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidId {
    #[error("value is empty")]
    Empty,
    #[error("value is longer than 128 characters")]
    TooLong,
    /// The value starts with `-`, which could become an option downstream.
    #[error("value must not start with '-'")]
    LeadingDash,
    #[error("value contains a control character")]
    ControlCharacter,
}

fn validate_id(value: &str) -> Result<(), InvalidId> {
    if value.is_empty() {
        return Err(InvalidId::Empty);
    }
    if value.chars().count() > 128 {
        return Err(InvalidId::TooLong);
    }
    if value.starts_with('-') {
        return Err(InvalidId::LeadingDash);
    }
    if value.chars().any(char::is_control) {
        return Err(InvalidId::ControlCharacter);
    }
    Ok(())
}

/// A validated engine model name or alias. It is non-empty, at most 128 Unicode
/// scalar values, never starts with `-` and contains no control characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct ModelId(String);

impl ModelId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl TryFrom<String> for ModelId {
    type Error = InvalidId;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        validate_id(&value)?;
        Ok(ModelId(value))
    }
}

impl TryFrom<&str> for ModelId {
    type Error = InvalidId;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl FromStr for ModelId {
    type Err = InvalidId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

impl<'de> Deserialize<'de> for ModelId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::try_from(value).map_err(serde::de::Error::custom)
    }
}

/// A validated free-form effort level. Engines disagree about which levels exist,
/// so the value is constrained for argv safety rather than constrained to one list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct EffortLevel(String);

impl EffortLevel {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl TryFrom<String> for EffortLevel {
    type Error = InvalidId;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        validate_id(&value)?;
        Ok(EffortLevel(value))
    }
}

impl TryFrom<&str> for EffortLevel {
    type Error = InvalidId;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl FromStr for EffortLevel {
    type Err = InvalidId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

impl<'de> Deserialize<'de> for EffortLevel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::try_from(value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartTurn {
    pub session: SessionId,
    pub prompt: String,
    pub mode: AgentMode,
    pub engine: EngineKind,
    /// Model override; the mode policy or engine default applies when absent.
    pub model: Option<ModelId>,
    pub effort: Option<EffortLevel>,
    /// Files the user attached. Paths are validated against the project at the daemon edge.
    pub attachments: Vec<PathBuf>,
    /// The plan turn number this Build turn approves.
    pub approves_plan: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpSelection>,
}

impl StartTurn {
    pub fn agent(&self) -> Option<&AgentId> {
        self.acp.as_ref().map(|acp| &acp.agent)
    }

    pub fn from_settings(session: SessionId, prompt: String, settings: &SessionSettings) -> Self {
        let spec = settings.effective_engine_spec();
        let acp = spec.agent.map(|agent| {
            settings
                .acp
                .clone()
                .filter(|acp| acp.agent == agent)
                .unwrap_or_else(|| AcpSelection::new(agent))
        });
        StartTurn {
            session,
            prompt,
            mode: settings.mode,
            engine: spec.engine,
            model: spec.model,
            effort: spec.effort,
            attachments: Vec::new(),
            approves_plan: None,
            acp,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    PlanWaiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    pub engine: EngineKind,
    pub model: Option<ModelId>,
    pub effort: Option<EffortLevel>,
    pub mode: AgentMode,
    pub ask_model: Option<ModelId>,
    pub idle_timeout_s: Option<u32>,
    pub pair: Option<RecipeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpSelection>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for SessionSettings {
    fn default() -> Self {
        SessionSettings {
            engine: EngineKind::Claude,
            model: None,
            effort: None,
            mode: AgentMode::Build,
            ask_model: None,
            idle_timeout_s: None,
            pair: None,
            acp: None,
            pinned: false,
        }
    }
}

impl SessionSettings {
    pub fn agent(&self) -> Option<&AgentId> {
        self.acp.as_ref().map(|acp| &acp.agent)
    }

    /// The engine configuration a turn in this session uses before mode-specific policy.
    /// A valid pair binding replaces the session's own engine, model and effort with the
    /// recipe lead's binding; without a pair the session's own choices apply.
    pub fn effective_engine_spec(&self) -> EngineSpec {
        if let Some(pair) = self.pair.as_ref().and_then(builtin_recipe) {
            return pair.lead.clone();
        }
        EngineSpec {
            engine: self.engine,
            model: self.model.clone(),
            effort: self.effort.clone(),
            agent: self.agent().cloned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    pub session: Session,
    pub status: SessionStatus,
    pub last_active_ms: UnixMs,
    pub checkpoint: Option<u32>,
    pub settings: SessionSettings,
}

/// A partial session update. `None` leaves that part unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPatch {
    pub title: Option<String>,
    pub settings: Option<SessionSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub id: TurnId,
    pub session: SessionId,
    pub n: u32,
    pub mode: AgentMode,
    pub engine: EngineKind,
    pub model: Option<ModelId>,
    pub effort: Option<EffortLevel>,
    pub agent: Option<AgentId>,
    pub started_ms: UnixMs,
    pub ended_ms: Option<UnixMs>,
    pub outcome: Option<TurnEnd>,
    pub resume_token: Option<ResumeToken>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd_micros: Option<u64>,
    pub checkpoint_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCompletion {
    pub outcome: TurnEnd,
    pub usage: TokenUsage,
    pub resume_token: Option<ResumeToken>,
    pub checkpoint_ref: Option<String>,
    pub ended_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "choice", rename_all = "snake_case")]
pub enum ModelChoice {
    Default,
    Model { model: ModelId },
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStarted {
        turn: TurnId,
        n: u32,
        mode: AgentMode,
        engine: EngineKind,
        model: Option<ModelId>,
        effort: Option<EffortLevel>,
        prompt: String,
        attachments: Vec<PathBuf>,
        approves_plan: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentId>,
    },
    TurnEnded {
        turn: TurnId,
        end: TurnEnd,
        usage: TokenUsage,
    },
    CheckpointCreated {
        n: u32,
        tracked: bool,
    },
    SessionRewound {
        to: u32,
        restored: u32,
    },
    SessionUpdated(SessionRow),
}

impl AgentEvent {
    pub fn store_kind(&self) -> &'static str {
        match self {
            AgentEvent::TurnStarted { .. } => "turn.started",
            AgentEvent::TurnEnded { .. } => "turn.ended",
            AgentEvent::CheckpointCreated { .. } => "checkpoint.created",
            AgentEvent::SessionRewound { .. } => "session.rewound",
            AgentEvent::SessionUpdated(_) => "session.updated",
        }
    }

    /// Map this event to a store [`NewEvent`]. Turn and checkpoint events belong to
    /// the session transcript topic; session rows belong to their project topic, where
    /// sidebar clients subscribe.
    pub fn to_new_event(&self, session: SessionId) -> NewEvent {
        let topic = match self {
            AgentEvent::SessionUpdated(row) => Topic::project(row.session.project),
            _ => Topic::session(session),
        };
        NewEvent {
            topic,
            kind: self.store_kind().to_string(),
            payload: serde_json::to_value(self).unwrap_or(serde_json::Value::Null),
        }
    }
}
