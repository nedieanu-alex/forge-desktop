use serde::{Deserialize, Serialize};

use crate::ProjectId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsLayer {
    App,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingSource {
    Default,
    App,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingValue {
    pub key: String,
    pub value: serde_json::Value,
    pub source: SettingSource,
    pub security: bool,
    pub live: bool,
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsView {
    pub project: ProjectId,
    pub rev: u64,
    pub rows: Vec<SettingValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingSet {
    pub project: ProjectId,
    pub layer: SettingsLayer,
    pub key: String,
    pub value: Option<serde_json::Value>,
    pub rev: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "settings_error", content = "detail", rename_all = "snake_case")]
pub enum SettingsError {
    #[error("unknown setting `{key}`")]
    UnknownKey { key: String, known: Vec<String> },
    #[error("`{key}` takes {expected}")]
    WrongKind { key: String, expected: String },
    #[error("`{key}` is people-only: {why}")]
    PeopleOnly { key: String, why: String },
    #[error("stale: the current revision is {current}")]
    Stale { current: u64 },
    #[error("`{key}` cannot be set on this layer")]
    LayerNotAllowed { key: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "settings_op", rename_all = "snake_case")]
pub enum SettingsCall {
    Read { project: ProjectId },
    Set(SettingSet),
    Search { query: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "settings_r", content = "value", rename_all = "snake_case")]
pub enum SettingsReply {
    View(SettingsView),
    Set {
        key: String,
        old: Option<serde_json::Value>,
        new: Option<serde_json::Value>,
        rev: u64,
    },
    Hits(Vec<crate::settings_pages::SettingHit>),
    Refused(SettingsError),
}
