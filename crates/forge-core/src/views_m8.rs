use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::AgentMode;
use crate::hydra::{EngineSpec, RecipeId, RoleId};
use crate::ipc_m8::{
    Column, Consumer, McpName, McpServerDoc, RuleId, RunId, SecretKind, SkillName, ThemeKind,
    VaultName, Where,
};
use crate::surface::approval::ApprovalId;
use crate::{ProjectId, SessionId, UnixMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgb {
    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Rgb { r, g, b, a: 0xff }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
        let nibble = |at: usize| {
            u8::from_str_radix(hex.get(at..=at)?, 16)
                .ok()
                .map(|n| n * 17)
        };
        match hex.len() {
            3 => Some(Rgb::opaque(nibble(0)?, nibble(1)?, nibble(2)?)),
            4 => Some(Rgb {
                a: nibble(3)?,
                ..Rgb::opaque(nibble(0)?, nibble(1)?, nibble(2)?)
            }),
            6 => Some(Rgb::opaque(byte(0)?, byte(2)?, byte(4)?)),
            8 => Some(Rgb {
                a: byte(6)?,
                ..Rgb::opaque(byte(0)?, byte(2)?, byte(4)?)
            }),
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        if self.a == 0xff {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

impl TryFrom<String> for Rgb {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Rgb::parse(&value)
            .ok_or_else(|| format!("`{value}` is not a #rgb, #rrggbb or #rrggbbaa colour"))
    }
}

impl From<Rgb> for String {
    fn from(value: Rgb) -> Self {
        value.to_hex()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    BuiltIn,
    Person,
    Store,
    List,
    Agent { session: SessionId },
    Plugin { id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeRow {
    pub name: String,
    pub family: String,
    pub appearance: Appearance,
    pub author: Option<String>,
    pub strip: [Rgb; 6],
    pub origin: Origin,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeTokens {
    pub colors: BTreeMap<String, Rgb>,
    pub syntax: BTreeMap<String, Rgb>,
    pub ansi: BTreeMap<String, Rgb>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeView {
    pub row: ThemeRow,
    pub tokens: ThemeTokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconSetRow {
    pub name: String,
    pub author: Option<String>,
    pub icons: u32,
    pub bytes: u64,
    pub origin: Origin,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconSetView {
    pub name: String,
    pub files: BTreeMap<String, PathBuf>,
    pub suffixes: BTreeMap<String, String>,
    pub stems: BTreeMap<String, String>,
    pub folder: Option<PathBuf>,
    pub folder_open: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreRow {
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub author: Option<String>,
    pub description: String,
    pub downloads: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub at_ms: UnixMs,
    pub ok: bool,
    pub tools: u32,
    pub read_only: u32,
    pub tokens: u32,
    pub error: Option<String>,
    pub log: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerRow {
    pub name: McpName,
    pub doc: McpServerDoc,
    pub origin: Origin,
    pub enabled: bool,
    pub tools: u32,
    pub tokens: u32,
    pub last_test: Option<TestResult>,
    pub reason: Option<String>,
    pub rev: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogKind {
    Binary,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCatalogRow {
    pub entry: String,
    pub name: McpName,
    pub description: String,
    pub kind: CatalogKind,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultRow {
    pub name: VaultName,
    pub kind: SecretKind,
    pub consumers: Vec<Consumer>,
    pub set_ms: UnixMs,
    pub last_used_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRow {
    pub name: SkillName,
    pub description: String,
    pub at: Option<Where>,
    pub off: bool,
    pub tokens: u32,
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillView {
    pub row: SkillRow,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRow {
    pub id: RoleId,
    pub name: String,
    pub purpose: String,
    pub at: Option<Where>,
    pub edit: bool,
    pub index: bool,
    pub mcp: bool,
    pub mode: AgentMode,
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// `None`: every skill that is on in the project. A list: only those.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// Listed skills this agent cannot use in the project that was asked about.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<SkillGap>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillGapWhy {
    Off,
    PackOff,
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillGap {
    /// As the role file has it: it may not be a possible skill name.
    pub name: String,
    pub why: SkillGapWhy,
    /// The pack to turn on, when `why` is `PackOff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// With `PackOff`: the skill is also switched off, so both have to be turned on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub also_off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackRow {
    pub id: String,
    pub label: String,
    pub description: String,
    pub source: String,
    pub url: String,
    pub licence: String,
    pub version: String,
    pub icon: String,
    pub on: bool,
    pub skills: u32,
    pub roles: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackItem {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackView {
    pub row: PackRow,
    pub note: String,
    pub licence_text: String,
    pub skills: Vec<PackItem>,
    pub roles: Vec<PackItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportEntry {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleView {
    pub row: RoleRow,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRow {
    pub id: RecipeId,
    pub label: String,
    pub built_in: bool,
    pub lead: EngineSpec,
    pub roles: Vec<(RoleId, EngineSpec)>,
    pub max_heads: u8,
    pub rev: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantValue {
    None,
    Read,
    Write,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRow {
    pub id: RuleId,
    pub action: String,
    pub project: ProjectId,
    pub role: Option<RoleId>,
    pub session: Option<SessionId>,
    pub expires_ms: Option<UnixMs>,
    pub created_ms: UnixMs,
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantsView {
    pub project: ProjectId,
    pub project_value: GrantValue,
    pub roles: Vec<(RoleId, GrantValue)>,
    pub leads: bool,
    pub effective: GrantValue,
    pub why: String,
    pub rules: Vec<RuleRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub approval: ApprovalId,
    pub what: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub at_ms: UnixMs,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecksLine {
    pub run: RunId,
    pub passed: u32,
    pub failed: u32,
    pub total: u32,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardRow {
    pub session: SessionId,
    pub project: ProjectId,
    pub title: String,
    pub column: Column,
    pub rank: i64,
    pub agent: String,
    pub worktree: Option<String>,
    pub heads: (u8, u8),
    pub meta: String,
    pub tokens: u64,
    pub ask: Option<Ask>,
    pub claim: Option<Claim>,
    pub checks: Option<ChecksLine>,
    pub days_left: Option<u8>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub brief: bool,
    #[serde(default, skip_serializing_if = "no_steps")]
    pub steps: (u8, u8),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

fn no_steps(steps: &(u8, u8)) -> bool {
    steps.1 == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardsPage {
    pub cards: Vec<CardRow>,
    pub hidden_done: u32,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    pub depth: u8,
    pub label: String,
    pub phase: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineItem {
    pub at_ms: UnixMs,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardDetail {
    pub card: CardRow,
    pub tree: Vec<TreeNode>,
    pub timeline: Vec<TimelineItem>,
    pub log: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<crate::ledger::Step>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyRunRow {
    pub run: RunId,
    pub project: ProjectId,
    pub session: Option<SessionId>,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
    pub passed: u32,
    pub failed: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanUsageRow {
    pub engine: String,
    pub session: Option<SessionId>,
    pub title: Option<String>,
    pub turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageWindow {
    Session,
    Today,
    Week,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "who", rename_all = "snake_case")]
pub enum UsageWho {
    Lead,
    Head {
        id: crate::hydra::HeadId,
        role: String,
        slug: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRow {
    pub who: UsageWho,
    pub label: String,
    pub engine_line: String,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub reported: bool,
    #[serde(default)]
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitRow {
    pub label: String,
    pub used_percent: u8,
    pub resets_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageView {
    pub rows: Vec<UsageRow>,
    pub total_in: u64,
    pub total_out: u64,
    #[serde(default)]
    pub limits: Vec<LimitRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimitsView {
    pub engines: Vec<EngineLimits>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineLimits {
    pub engine: String,
    pub name: String,
    pub shares: bool,
    pub askable: bool,
    pub captured_ms: Option<UnixMs>,
    pub windows: Vec<LimitWindow>,
    pub tokens_today: Option<u64>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitWindow {
    pub label: String,
    pub used_percent: Option<u8>,
    pub resets_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRow {
    pub tool: String,
    pub version: Option<String>,
    pub path: PathBuf,
    pub bytes: u64,
    pub removable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnKind {
    Build,
    Plan,
    Ask,
    Head,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentToolsView {
    pub kinds: Vec<(TurnKind, Vec<(String, u32)>)>,
    pub features: Vec<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionView {
    pub version: String,
    pub build: Option<String>,
    pub protocol: u32,
    pub schema: u32,
    pub data_dir: PathBuf,
}
