use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use forge_plugin_api::{Block, InvokeResult, PanelView};

use crate::ipc_m8::{CallRefusal, McpName, RESERVED_MCP_NAMES};
use crate::surface::plugins::RESERVED_SECOND_PARTS;
use crate::surface::spec::Class;
use crate::{ProjectId, UnixMs};

pub const PLUGIN_NAME_MIN: usize = 2;
pub const PLUGIN_NAME_MAX: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidPluginId {
    #[error("plugin name is shorter than {PLUGIN_NAME_MIN} characters")]
    TooShort,
    #[error("plugin name is longer than {PLUGIN_NAME_MAX} characters")]
    TooLong,
    #[error("plugin name must start with a lowercase ASCII letter")]
    BadStart,
    #[error("plugin name may contain only lowercase ASCII letters, digits and hyphens")]
    BadCharacter,
    #[error("that plugin name is reserved for Forge")]
    Reserved,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct PluginId(String);

impl PluginId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn check(name: &str) -> Result<(), InvalidPluginId> {
        let mut bytes = name.bytes();
        if name.len() < PLUGIN_NAME_MIN {
            return Err(InvalidPluginId::TooShort);
        }
        if name.len() > PLUGIN_NAME_MAX {
            return Err(InvalidPluginId::TooLong);
        }
        if !bytes.next().is_some_and(|b| b.is_ascii_lowercase()) {
            return Err(InvalidPluginId::BadStart);
        }
        if !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return Err(InvalidPluginId::BadCharacter);
        }
        if RESERVED_MCP_NAMES.contains(&name)
            || RESERVED_SECOND_PARTS.contains(&name)
            || forge_plugin_api::validate::DEVICE_NAMES
                .contains(&name.to_ascii_lowercase().as_str())
        {
            return Err(InvalidPluginId::Reserved);
        }
        Ok(())
    }
}

impl std::fmt::Display for PluginId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for PluginId {
    type Error = InvalidPluginId;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::check(&value)?;
        Ok(PluginId(value))
    }
}

impl TryFrom<&str> for PluginId {
    type Error = InvalidPluginId;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl<'de> Deserialize<'de> for PluginId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::try_from(value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "plugin_op", rename_all = "snake_case")]
pub enum PluginCall {
    List,
    Panel {
        plugin: PluginId,
        panel: String,
        project: ProjectId,
        #[serde(default)]
        refresh: bool,
    },
    Command {
        plugin: PluginId,
        command: String,
        project: ProjectId,
    },
    Invoke {
        plugin: PluginId,
        panel: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
        project: ProjectId,
    },
    CallTool {
        plugin: PluginId,
        tool: String,
        project: ProjectId,
        input: serde_json::Value,
    },
    Install {
        path: PathBuf,
    },
    Update {
        plugin: PluginId,
        path: PathBuf,
    },
    Enable {
        plugin: PluginId,
        on: bool,
        #[serde(default)]
        accept: Vec<String>,
    },
    Grant {
        plugin: PluginId,
        keys: Vec<String>,
        on: bool,
    },
    Restart {
        plugin: PluginId,
    },
    Remove {
        plugin: PluginId,
        #[serde(default)]
        keep_data: bool,
    },
    Signers,
    Signer {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        on: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "plugin_r", content = "value", rename_all = "snake_case")]
pub enum PluginReply {
    Plugins {
        rows: Vec<PluginRow>,
        dir: Option<PathBuf>,
        logs: PathBuf,
    },
    Panel(PanelShown),
    Invoked(InvokeResult),
    Tool {
        text: String,
        cut: bool,
    },
    Changed(Box<PluginRow>),
    Removed {
        plugin: PluginId,
        left: Vec<String>,
    },
    Signers(Vec<SignerRow>),
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRow {
    pub id: PluginId,
    pub version: String,
    pub display_name: String,
    pub description: String,
    pub publisher: Option<String>,
    pub trust: Trust,
    pub source: PathBuf,
    pub enabled: bool,
    pub state: PluginState,
    pub tools: Vec<EntryRow>,
    pub commands: Vec<EntryRow>,
    pub panels: Vec<PanelRow>,
    pub mcp_servers: Vec<McpName>,
    pub shown_only: Vec<String>,
    pub grants: Vec<GrantRow>,
    pub held: Option<Held>,
    pub data_bytes: u64,
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRow {
    pub id: String,
    pub title: String,
    pub class: Class,
    pub key: String,
    pub grant: GrantState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelRow {
    pub id: String,
    pub title: String,
    pub actions: Vec<EntryRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRow {
    pub key: String,
    pub what: String,
    pub grant: GrantState,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantState {
    Granted,
    Pending,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub from: String,
    pub to: String,
    pub pending: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "trust", rename_all = "snake_case")]
pub enum Trust {
    Unsigned,
    Signed { name: String, key: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginState {
    Off,
    Ready,
    Starting,
    Running,
    Hung,
    Crashed { message: String, restarts: u32 },
    Blocked { reason: String },
    Unavailable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelShown {
    pub plugin: PluginId,
    pub panel: String,
    pub view: PanelView,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignerRow {
    pub key: String,
    pub name: String,
    pub added_ms: UnixMs,
}
