use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::UnixMs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidAgentId {
    #[error("agent id is empty")]
    Empty,
    #[error("agent id is longer than 64 characters")]
    TooLong,
    #[error("agent id must start with a lowercase letter or digit")]
    BadStart,
    #[error("agent id may contain only lowercase letters, digits, '.', '_' and '-'")]
    BadCharacter,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct AgentId(String);

impl AgentId {
    pub const MAX_LEN: usize = 64;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn validate_agent_id(value: &str) -> Result<(), InvalidAgentId> {
    let mut bytes = value.bytes();
    let first = bytes.next().ok_or(InvalidAgentId::Empty)?;
    if value.len() > AgentId::MAX_LEN {
        return Err(InvalidAgentId::TooLong);
    }
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(InvalidAgentId::BadStart);
    }
    if bytes.any(|b| !(b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))) {
        return Err(InvalidAgentId::BadCharacter);
    }
    Ok(())
}

impl TryFrom<String> for AgentId {
    type Error = InvalidAgentId;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        validate_agent_id(&value)?;
        Ok(AgentId(value))
    }
}

impl TryFrom<&str> for AgentId {
    type Error = InvalidAgentId;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        validate_agent_id(value)?;
        Ok(AgentId(value.to_owned()))
    }
}

impl<'de> Deserialize<'de> for AgentId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::try_from(value).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSelection {
    pub agent: AgentId,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
}

impl AcpSelection {
    pub fn new(agent: AgentId) -> Self {
        AcpSelection {
            agent,
            options: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAgentInfo {
    pub agent: AgentId,
    pub name: String,
    pub origin: AgentOrigin,
    pub state: AgentState,
    #[serde(default)]
    pub options: Vec<ConfigOption>,
    #[serde(default)]
    pub options_read_at_ms: Option<UnixMs>,
    #[serde(default)]
    pub website: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOrigin {
    Registry,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum AgentState {
    Unread,
    Ready,
    NotInstalled { runner: Option<String> },
    NotSignedIn { methods: Vec<String> },
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    pub current: String,
    pub values: Vec<ConfigValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigValue {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAgent {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}
