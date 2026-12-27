use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::{AgentMode, TurnId};
use crate::hydra::{EngineSpec, HeadId, McpCap, RecipeId, RoleId};
use crate::ipc_workflow::WorkflowSlug;
use crate::views_m8::{
    AgentToolsView, CardDetail, CardsPage, GrantValue, GrantsView, IconSetRow, IconSetView,
    ImportEntry, InstallRow, McpCatalogRow, McpServerRow, PackRow, PackView, PairRow,
    PlanLimitsView, PlanUsageRow, RoleRow, RoleView, RuleRow, SkillGap, SkillRow, SkillView,
    StoreRow, TestResult, ThemeRow, ThemeView, UsageView, UsageWindow, VaultRow, VerifyRunRow,
    VersionView,
};
use crate::{ProjectId, SessionId};

pub const RESERVED_MCP_NAMES: &[&str] = &["forge", "subagent", "browser", "codegraph", "mcp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidName {
    #[error("name is empty")]
    Empty,
    #[error("name is longer than {max} characters")]
    TooLong { max: usize },
    #[error("name must start with {first}")]
    BadStart { first: &'static str },
    #[error("name may contain only {allowed}")]
    BadCharacter { allowed: &'static str },
    #[error("that name is reserved for Forge")]
    Reserved,
}

struct NameRule {
    max: usize,
    digit_first: bool,
    first: &'static str,
    extra: &'static [u8],
    allowed: &'static str,
}

const VAULT_RULE: NameRule = NameRule {
    max: 64,
    digit_first: true,
    first: "a lowercase ASCII letter or digit",
    extra: b"._-",
    allowed: "lowercase ASCII letters, digits, dots, underscores and hyphens",
};

const MCP_RULE: NameRule = NameRule {
    max: 32,
    digit_first: false,
    first: "a lowercase ASCII letter",
    extra: b"-",
    allowed: "lowercase ASCII letters, digits and hyphens",
};

const SKILL_RULE: NameRule = NameRule {
    max: 48,
    ..MCP_RULE
};

fn check_name(value: &str, rule: &NameRule) -> Result<(), InvalidName> {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return Err(InvalidName::Empty);
    };
    if value.len() > rule.max {
        return Err(InvalidName::TooLong { max: rule.max });
    }
    if !(first.is_ascii_lowercase() || rule.digit_first && first.is_ascii_digit()) {
        return Err(InvalidName::BadStart { first: rule.first });
    }
    if !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || rule.extra.contains(&b)) {
        return Err(InvalidName::BadCharacter {
            allowed: rule.allowed,
        });
    }
    Ok(())
}

macro_rules! checked_name {
    ($name:ident, $check:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidName;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                let check: fn(&str) -> Result<(), InvalidName> = $check;
                check(&value)?;
                Ok($name(value))
            }
        }

        impl TryFrom<&str> for $name {
            type Error = InvalidName;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::try_from(value.to_owned())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                Self::try_from(value).map_err(serde::de::Error::custom)
            }
        }
    };
}

checked_name!(VaultName, |value| check_name(value, &VAULT_RULE));
checked_name!(McpName, |value| {
    check_name(value, &MCP_RULE)?;
    if RESERVED_MCP_NAMES.contains(&value) {
        return Err(InvalidName::Reserved);
    }
    Ok(())
});
checked_name!(SkillName, |value| check_name(value, &SKILL_RULE));

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretText(String);

impl SecretText {
    pub fn new(value: impl Into<String>) -> Self {
        SecretText(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(…)")
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.resize(bytes.capacity(), 0);
        bytes.iter_mut().for_each(|b| *b = 0);
        std::hint::black_box(&bytes);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    EngineKey,
    McpSecret,
    DeployKey,
    OAuth,
    SignIn,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Consumer {
    Mcp(McpName),
    Engine(VaultName),
    Plugin(VaultName),
    Workflow(ProjectId, WorkflowSlug),
    Remote,
}

impl TryFrom<String> for Consumer {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let bad = |why: &dyn std::fmt::Display| format!("consumer `{value}`: {why}");
        let parsed = match value.split_once(':') {
            Some(("mcp", name)) => McpName::try_from(name).map(Consumer::Mcp),
            Some(("engine", id)) => VaultName::try_from(id).map(Consumer::Engine),
            Some(("plugin", id)) => VaultName::try_from(id).map(Consumer::Plugin),
            Some(("workflow", path)) => {
                let (project, slug) = path
                    .split_once('/')
                    .and_then(|(project, slug)| Some((project.parse::<i64>().ok()?, slug)))
                    .ok_or_else(|| bad(&"use workflow:<project>/<workflow>"))?;
                return WorkflowSlug::try_from(slug)
                    .map(|slug| Consumer::Workflow(ProjectId(project), slug))
                    .map_err(|err| bad(&err));
            }
            Some(("remote", "tls")) => return Ok(Consumer::Remote),
            _ => {
                return Err(bad(
                    &"use mcp:<name>, engine:<id>, plugin:<id>, workflow:<project>/<workflow> or remote:tls",
                ));
            }
        };
        parsed.map_err(|err| bad(&err))
    }
}

impl From<Consumer> for String {
    fn from(value: Consumer) -> Self {
        match value {
            Consumer::Mcp(name) => format!("mcp:{}", name.as_str()),
            Consumer::Engine(id) => format!("engine:{}", id.as_str()),
            Consumer::Plugin(id) => format!("plugin:{}", id.as_str()),
            Consumer::Workflow(project, slug) => format!("workflow:{}/{}", project.0, slug),
            Consumer::Remote => "remote:tls".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvValue {
    Vault { vault: VaultName },
    Plain(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerDoc {
    pub name: McpName,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, EnvValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpLaunchSpec {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, SecretText>,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeKind {
    Theme,
    Icons,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    Project(ProjectId),
    Yours,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDoc {
    pub name: SkillName,
    pub description: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleDoc {
    pub id: RoleId,
    pub name: String,
    pub purpose: String,
    pub prompt: String,
    pub edit: bool,
    pub index: bool,
    pub mcp: bool,
    pub mode: AgentMode,
    /// `None` leaves the saved list as it is; `[EVERY_SKILL]` removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
}

pub const EVERY_SKILL: &str = "*";

pub const ROLE_SKILLS_MAX: usize = 64;

/// The transcript event "this agent started without a skill it lists" (the lead's session
/// topic, [`SkillsMissingEvent`]). Published once per project and agent.
pub const SKILLS_MISSING_KIND: &str = "agent.skills.missing";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsMissingEvent {
    pub session: SessionId,
    pub head: HeadId,
    pub agent: RoleId,
    pub name: String,
    /// How many skills the agent lists.
    pub listed: u32,
    pub missing: Vec<SkillGap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairDoc {
    pub id: RecipeId,
    pub label: String,
    pub lead: EngineSpec,
    pub roles: BTreeMap<RoleId, EngineSpec>,
    pub max_heads: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    NeedsYou,
    Running,
    Review,
    Queued,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuleId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    Session,
    Project,
    FullSession,
    FullProject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDraft {
    pub action: String,
    pub project: ProjectId,
    pub role: Option<RoleId>,
    pub session: Option<SessionId>,
    pub days: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "refusal", content = "detail", rename_all = "snake_case")]
pub enum CallRefusal {
    #[error("{what} was not found")]
    NotFound { what: String },
    #[error("{what} already exists")]
    Exists { what: String },
    #[error("stale: the current revision is {current}")]
    Stale { current: u64 },
    #[error("people only: {why}")]
    PeopleOnly { why: String },
    #[error("`{field}`: {why}")]
    Invalid { field: String, why: String },
    #[error("{what} is larger than {max_bytes} bytes")]
    TooLarge { what: String, max_bytes: u64 },
    #[error("busy: {what}")]
    Busy { what: String },
    #[error("{what} failed: {detail}")]
    Failed { what: String, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "vault_op", rename_all = "snake_case")]
pub enum VaultCall {
    List,
    Put {
        name: VaultName,
        kind: SecretKind,
        value: SecretText,
        consumers: Vec<Consumer>,
    },
    Replace {
        name: VaultName,
        value: SecretText,
    },
    SetConsumers {
        name: VaultName,
        consumers: Vec<Consumer>,
    },
    Remove {
        name: VaultName,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "vault_r", content = "value", rename_all = "snake_case")]
pub enum VaultReply {
    Names(Vec<VaultRow>),
    Saved { name: VaultName },
    Removed { name: VaultName },
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mcp_op", rename_all = "snake_case")]
pub enum McpCall {
    List,
    Catalog,
    Add {
        doc: McpServerDoc,
        reason: Option<String>,
    },
    Test {
        name: McpName,
        project: ProjectId,
    },
    Enable {
        name: McpName,
        on: bool,
    },
    Remove {
        name: McpName,
    },
    Install {
        entry: String,
        project: ProjectId,
    },
    Launch {
        name: McpName,
        cap: McpCap,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mcp_r", content = "value", rename_all = "snake_case")]
pub enum McpReply {
    Servers(Vec<McpServerRow>),
    Catalog(Vec<McpCatalogRow>),
    Added(McpServerRow),
    Tested { name: McpName, result: TestResult },
    Enabled { name: McpName, on: bool },
    Removed { name: McpName },
    Installed(McpServerRow),
    Launch(McpLaunchSpec),
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "theme_op", rename_all = "snake_case")]
pub enum ThemeCall {
    List,
    Get {
        name: String,
    },
    Icons,
    IconSet {
        name: String,
    },
    Import {
        project: Option<ProjectId>,
        path: String,
        kind: ThemeKind,
    },
    Search {
        query: String,
    },
    Install {
        id: String,
        kind: ThemeKind,
    },
    Remove {
        name: String,
        kind: ThemeKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "theme_r", content = "value", rename_all = "snake_case")]
pub enum ThemeReply {
    Themes(Vec<ThemeRow>),
    Theme(Box<ThemeView>),
    IconSets(Vec<IconSetRow>),
    IconSet(IconSetView),
    Imported { kind: ThemeKind, names: Vec<String> },
    Found(Vec<StoreRow>),
    Installed { kind: ThemeKind, names: Vec<String> },
    Removed { kind: ThemeKind, name: String },
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "library_op", rename_all = "snake_case")]
pub enum LibraryCall {
    Skills {
        project: ProjectId,
    },
    Skill {
        project: ProjectId,
        name: SkillName,
    },
    SkillSave {
        at: Where,
        doc: SkillDoc,
        rev: Option<u64>,
    },
    SkillRemove {
        at: Where,
        name: SkillName,
    },
    SkillRestore {
        at: Where,
        name: SkillName,
    },
    Roles {
        project: ProjectId,
    },
    Role {
        project: ProjectId,
        id: RoleId,
    },
    RoleSave {
        at: Where,
        doc: RoleDoc,
        rev: Option<u64>,
    },
    RoleRemove {
        at: Where,
        id: RoleId,
    },
    RoleRestore {
        at: Where,
        id: RoleId,
    },
    Packs {
        project: ProjectId,
    },
    Pack {
        project: ProjectId,
        id: String,
    },
    PackSet {
        project: ProjectId,
        id: String,
        on: bool,
    },
    SkillImportFind {
        at: Where,
        path: String,
    },
    SkillImport {
        at: Where,
        path: String,
        names: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "library_r", content = "value", rename_all = "snake_case")]
pub enum LibraryReply {
    Skills(Vec<SkillRow>),
    Skill(SkillView),
    Roles(Vec<RoleRow>),
    Role(RoleView),
    Saved {
        at: Where,
        name: String,
        rev: u64,
    },
    Removed {
        at: Where,
        name: String,
    },
    Restored {
        at: Where,
        name: String,
    },
    Refused(CallRefusal),
    Packs(Vec<PackRow>),
    Pack(PackView),
    Switched {
        id: String,
        on: bool,
    },
    Found {
        entries: Vec<ImportEntry>,
        left_out: u32,
    },
    Imported {
        at: Where,
        saved: Vec<String>,
        skipped: Vec<ImportEntry>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pair_op", rename_all = "snake_case")]
pub enum PairCall {
    List,
    Options { project: Option<ProjectId> },
    Save { doc: PairDoc, rev: Option<u64> },
    Remove { id: RecipeId },
    Restore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairOptions {
    pub roles: Vec<RoleRow>,
    pub engines: Vec<crate::ipc::EngineInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pair_r", content = "value", rename_all = "snake_case")]
pub enum PairReply {
    Pairs(Vec<PairRow>),
    Options(Box<PairOptions>),
    Saved {
        id: RecipeId,
        rev: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
    },
    Removed {
        id: RecipeId,
    },
    Restored {
        ids: Vec<RecipeId>,
    },
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "planner_op", rename_all = "snake_case")]
pub enum PlannerCall {
    Cards {
        project: ProjectId,
        all: bool,
        column: Option<Column>,
        older: bool,
        cursor: Option<String>,
    },
    Card {
        session: SessionId,
    },
    Create {
        project: ProjectId,
        title: String,
        brief: String,
        start: bool,
    },
    Move {
        session: SessionId,
        to: Option<Column>,
        before: Option<SessionId>,
        #[serde(default)]
        to_end: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<String>,
    },
    Brief {
        session: SessionId,
        brief: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<String>,
    },
    Start {
        session: SessionId,
    },
    Stop {
        session: SessionId,
    },
    Done {
        session: SessionId,
    },
    Remove {
        session: SessionId,
        restore: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "planner_r", content = "value", rename_all = "snake_case")]
pub enum PlannerReply {
    Cards(CardsPage),
    Card(Box<CardDetail>),
    Created {
        session: SessionId,
        turn: Option<TurnId>,
    },
    Moved {
        session: SessionId,
        column: Column,
        rank: i64,
    },
    Started {
        session: SessionId,
        turn: TurnId,
    },
    Stopped {
        session: SessionId,
    },
    Done {
        session: SessionId,
    },
    Removed {
        session: SessionId,
        restored: bool,
    },
    Briefed {
        session: SessionId,
    },
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verify_op", rename_all = "snake_case")]
pub enum VerifyCall {
    Run {
        session: SessionId,
    },
    Runs {
        project: ProjectId,
        session: Option<SessionId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verify_r", content = "value", rename_all = "snake_case")]
pub enum VerifyReply {
    Started { run: RunId },
    Runs(Vec<VerifyRunRow>),
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "grant_op", rename_all = "snake_case")]
pub enum GrantCall {
    Show {
        project: ProjectId,
    },
    Set {
        project: ProjectId,
        role: Option<RoleId>,
        value: GrantValue,
    },
    Leads {
        on: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "grant_r", content = "value", rename_all = "snake_case")]
pub enum GrantReply {
    View(GrantsView),
    Set {
        project: ProjectId,
        role: Option<RoleId>,
        old: GrantValue,
        new: GrantValue,
    },
    Leads {
        on: bool,
        was: bool,
    },
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule_op", rename_all = "snake_case")]
pub enum RuleCall {
    List { project: Option<ProjectId> },
    Add { draft: RuleDraft },
    Remove { id: RuleId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule_r", content = "value", rename_all = "snake_case")]
pub enum RuleReply {
    Rules(Vec<RuleRow>),
    Added(RuleRow),
    Removed { id: RuleId },
    Refused(CallRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "info_op", rename_all = "snake_case")]
pub enum InfoCall {
    PlanUsage,
    Installs,
    InstallRemove {
        tool: String,
    },
    InstallMove {
        tool: String,
        to: String,
    },
    AgentTools,
    Version,
    UsageByAgent {
        lead: SessionId,
        window: UsageWindow,
    },
    PlanLimits,
    PlanLimitsRefresh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "info_r", content = "value", rename_all = "snake_case")]
pub enum InfoReply {
    PlanUsage(Vec<PlanUsageRow>),
    PlanLimits(PlanLimitsView),
    Installs(Vec<InstallRow>),
    InstallRemoved { tool: String },
    InstallMoved { tool: String, to: PathBuf },
    AgentTools(AgentToolsView),
    Version(VersionView),
    UsageByAgent(UsageView),
    Refused(CallRefusal),
}
