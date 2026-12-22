use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SEAM: u32 = 1;
pub const MANIFEST_FILE: &str = "forge-plugin.toml";
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const INITIALIZED: &str = "notifications/initialized";
    pub const TOOLS_LIST: &str = "tools/list";
    pub const TOOLS_CALL: &str = "tools/call";
    pub const FORGE_INITIALIZE: &str = "forge/initialize";
    pub const PANEL_RENDER: &str = "forge/panel.render";
    pub const INVOKE: &str = "forge/invoke";
    pub const PERMISSIONS_CHANGED: &str = "forge/permissions.changed";
    pub const SHUTDOWN: &str = "forge/shutdown";
    pub const HOST_LOG: &str = "host/log";
    pub const HOST_NOTIFY: &str = "host/notify";
    pub const HOST_PANEL_INVALIDATE: &str = "host/panel.invalidate";
}

pub mod codes {
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const NOT_GRANTED: i64 = -32001;
    pub const PENDING_APPROVAL: i64 = -32002;
    pub const RATE_LIMITED: i64 = -32003;
    pub const TOO_LARGE: i64 = -32004;
    pub const UNAVAILABLE: i64 = -32005;
}

pub fn target_triple() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x86_64")
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        Some("windows-aarch64")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-aarch64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("macos-x86_64")
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub seam: u32,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    pub run: RunDecl,
    #[serde(default)]
    pub permissions: PermissionsDecl,
    #[serde(default)]
    pub tools: Vec<ToolDecl>,
    #[serde(default)]
    pub panels: Vec<PanelDecl>,
    #[serde(default)]
    pub commands: Vec<CommandDecl>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerDecl>,
    #[serde(default)]
    pub skills: Vec<PathDecl>,
    #[serde(default)]
    pub agents: Vec<PathDecl>,
    #[serde(default)]
    pub jobs: Vec<JobDecl>,
    #[serde(default)]
    pub seo_sources: Vec<SeoSourceDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureDecl>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lifecycle {
    #[default]
    OnDemand,
    Always,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDecl {
    #[serde(default)]
    pub lifecycle: Lifecycle,
    pub targets: BTreeMap<String, TargetDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetDecl {
    pub exec: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectAccess {
    #[default]
    None,
    Read,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PermissionsDecl {
    #[serde(default)]
    pub project: ProjectAccess,
    #[serde(default)]
    pub network: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub prompts: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclaredClass {
    Read,
    Write,
    External,
    Destructive,
    Admin,
}

fn write_class() -> DeclaredClass {
    DeclaredClass::Write
}

fn default_timeout_s() -> u32 {
    30
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    Str,
    Enum,
    Int,
    Num,
    Bool,
    StrList,
    IntList,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputProp {
    #[serde(rename = "type")]
    pub ty: InputType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u32>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub help: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDecl {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub help: String,
    pub class: DeclaredClass,
    #[serde(default = "default_timeout_s")]
    pub timeout_s: u32,
    #[serde(default)]
    pub input: BTreeMap<String, InputProp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelPlace {
    #[default]
    Activity,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelActionDecl {
    pub id: String,
    pub title: String,
    #[serde(default = "write_class")]
    pub class: DeclaredClass,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelDecl {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub place: PanelPlace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub refresh_s: u32,
    #[serde(default)]
    pub actions: Vec<PanelActionDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDecl {
    pub id: String,
    pub title: String,
    #[serde(default = "write_class")]
    pub class: DeclaredClass,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerDecl {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathDecl {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDecl {
    pub id: String,
    pub title: String,
    pub schedule: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeoSourceDecl {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub metrics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureDecl {
    pub signer: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PanelView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    Metrics {
        items: Vec<Metric>,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    List {
        items: Vec<ListItem>,
    },
    Actions {
        actions: Vec<ActionButton>,
    },
    Status {
        level: StatusLevel,
        text: String,
    },
    Text {
        text: String,
    },
    Form {
        #[serde(flatten)]
        fields: BTreeMap<String, Value>,
    },
    WebPage {
        #[serde(flatten)]
        fields: BTreeMap<String, Value>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metric {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionButton {
    pub action: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusLevel {
    Ok,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InvokeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toast: Option<String>,
    #[serde(default)]
    pub refresh: Vec<String>,
}
