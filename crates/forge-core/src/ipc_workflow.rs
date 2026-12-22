use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ipc_m8::{SecretText, VaultName};
use crate::ipc_seo::SiteId;
use crate::surface::Class;
use crate::{ProjectId, SessionId, UnixMs};

pub const NOT_BUILT: &str = "not built yet";

pub const YAML_MAX: usize = 65_536;
pub const WORKFLOWS_PER_PROJECT: usize = 50;
pub const STEPS_MAX: usize = 30;
pub const RUNS_KEPT: u32 = 50;
pub const DRAFT_TEXT_MAX: usize = 2_000;
pub const LOG_TAIL: usize = 65_536;
pub const SLUG_MAX: usize = 48;
pub const STEP_ID_MAX: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkflowId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunNo(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{value}` is not a valid {what}: use {rule}")]
pub struct InvalidWorkflowName {
    pub what: &'static str,
    pub value: String,
    pub rule: &'static str,
}

fn check_text(
    value: &str,
    what: &'static str,
    rule: &'static str,
    max: usize,
    extra: &[u8],
) -> Result<(), InvalidWorkflowName> {
    let ok = !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || extra.contains(&b));
    if ok {
        Ok(())
    } else {
        Err(InvalidWorkflowName {
            what,
            value: value.to_owned(),
            rule,
        })
    }
}

macro_rules! workflow_name {
    ($name:ident, $what:literal, $rule:literal, $max:expr, $extra:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidWorkflowName;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                check_text(&value, $what, $rule, $max, $extra)?;
                Ok($name(value))
            }
        }

        impl TryFrom<&str> for $name {
            type Error = InvalidWorkflowName;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::try_from(value.to_owned())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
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

workflow_name!(
    WorkflowSlug,
    "workflow name",
    "[a-z0-9-]{1,48}",
    SLUG_MAX,
    b"-"
);
workflow_name!(StepId, "step id", "[a-z0-9_-]{1,48}", STEP_ID_MAX, b"_-");

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{value}` is not one of: {valid}")]
pub struct InvalidWorkflowValue {
    pub value: String,
    pub valid: &'static str,
}

macro_rules! text_enum {
    ($name:ident, $valid:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = InvalidWorkflowValue;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($text => Ok($name::$variant),)+
                    other => Err(InvalidWorkflowValue {
                        value: other.to_owned(),
                        valid: $valid,
                    }),
                }
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WfState {
    Off,
    On,
    Changed,
    Invalid,
}

text_enum!(WfState, "off, on, changed, invalid", {
    Off => "off",
    On => "on",
    Changed => "changed",
    Invalid => "invalid",
});

impl WfState {
    pub fn of(valid: bool, enabled: bool, hash: &str, approved_hash: Option<&str>) -> Self {
        match (valid, enabled, approved_hash) {
            (false, _, _) => WfState::Invalid,
            (true, true, Some(approved)) if approved == hash => WfState::On,
            (true, _, Some(approved)) if approved != hash => WfState::Changed,
            (true, _, _) => WfState::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WfBy {
    You,
    Session(SessionId),
    Workflow(WorkflowId),
    Device(crate::ipc_remote::DeviceId),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not one of: you, session:<id>, workflow:<id>, device:<id>")]
pub struct InvalidWfBy(pub String);

impl fmt::Display for WfBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WfBy::You => f.write_str("you"),
            WfBy::Session(id) => write!(f, "session:{}", id.0),
            WfBy::Workflow(id) => write!(f, "workflow:{}", id.0),
            WfBy::Device(id) => write!(f, "device:{}", id.0),
        }
    }
}

impl FromStr for WfBy {
    type Err = InvalidWfBy;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let id = |prefix: &str| {
            text.strip_prefix(prefix)
                .and_then(|id| id.parse::<i64>().ok())
        };
        match text {
            "you" => Ok(WfBy::You),
            _ => id("session:")
                .map(|id| WfBy::Session(SessionId(id)))
                .or_else(|| id("workflow:").map(|id| WfBy::Workflow(WorkflowId(id))))
                .or_else(|| id("device:").map(|id| WfBy::Device(crate::ipc_remote::DeviceId(id))))
                .ok_or_else(|| InvalidWfBy(text.to_owned())),
        }
    }
}

impl Serialize for WfBy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for WfBy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Manual,
    Schedule,
    Git,
    Seo,
    Webhook,
}

text_enum!(TriggerKind, "manual, schedule, git, seo, webhook", {
    Manual => "manual",
    Schedule => "schedule",
    Git => "git",
    Seo => "seo",
    Webhook => "webhook",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Main,
    Rollback,
}

text_enum!(Phase, "main, rollback", {
    Main => "main",
    Rollback => "rollback",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Script,
    Do,
    Agent,
    Gate,
    Git,
    Deploy,
    Browser,
    Seo,
}

text_enum!(StepKind, "script, do, agent, gate, git, deploy, browser, seo", {
    Script => "script",
    Do => "do",
    Agent => "agent",
    Gate => "gate",
    Git => "git",
    Deploy => "deploy",
    Browser => "browser",
    Seo => "seo",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Waiting,
    Passed,
    Failed,
    RolledBack,
    Stopped,
    Skipped,
}

text_enum!(RunState, "running, waiting, passed, failed, rolled_back, stopped, skipped", {
    Running => "running",
    Waiting => "waiting",
    Passed => "passed",
    Failed => "failed",
    RolledBack => "rolled_back",
    Stopped => "stopped",
    Skipped => "skipped",
});

impl RunState {
    pub fn is_finished(self) -> bool {
        !matches!(self, RunState::Running | RunState::Waiting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Running,
    Waiting,
    Passed,
    Failed,
    Skipped,
    Stopped,
}

text_enum!(StepState, "pending, running, waiting, passed, failed, skipped, stopped", {
    Pending => "pending",
    Running => "running",
    Waiting => "waiting",
    Passed => "passed",
    Failed => "failed",
    Skipped => "skipped",
    Stopped => "stopped",
});

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touches {
    #[serde(default)]
    pub projects: Vec<ProjectId>,
    #[serde(default)]
    pub sites: Vec<SiteId>,
    #[serde(default)]
    pub servers: Vec<ServerTouch>,
    #[serde(default)]
    pub vault: Vec<VaultName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerTouch {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "workflow_op", rename_all = "snake_case")]
pub enum WorkflowCall {
    Templates,
    FromTemplate {
        project: ProjectId,
        template: String,
        workflow: WorkflowSlug,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        values: BTreeMap<String, String>,
    },
    List {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site: Option<SiteId>,
    },
    Show {
        project: ProjectId,
        workflow: WorkflowSlug,
    },
    Schema,
    Runs {
        project: ProjectId,
        workflow: WorkflowSlug,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
    },
    Run {
        project: ProjectId,
        workflow: WorkflowSlug,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run: Option<RunNo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<StepId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
    },
    Validate {
        project: ProjectId,
        yaml: String,
    },
    Save {
        project: ProjectId,
        workflow: WorkflowSlug,
        yaml: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
    },
    Draft {
        project: ProjectId,
        text: String,
    },
    Enable {
        project: ProjectId,
        workflow: WorkflowSlug,
        hash: String,
        #[serde(default)]
        rotate_token: bool,
    },
    Disable {
        project: ProjectId,
        workflow: WorkflowSlug,
    },
    Start {
        project: ProjectId,
        workflow: WorkflowSlug,
        #[serde(default)]
        inputs: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
    },
    Stop {
        project: ProjectId,
        workflow: WorkflowSlug,
        run: RunNo,
    },
    GateDecide {
        project: ProjectId,
        workflow: WorkflowSlug,
        run: RunNo,
        step: StepId,
        pass: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Delete {
        project: ProjectId,
        workflow: WorkflowSlug,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "workflow_r", content = "value", rename_all = "snake_case")]
pub enum WorkflowReply {
    Templates {
        rows: Vec<TemplateRow>,
    },
    List {
        rows: Vec<WorkflowRow>,
    },
    Show(Box<WorkflowView>),
    Schema {
        text: String,
    },
    Runs(RunsPage),
    Run(Box<RunView>),
    Validated(ValidationView),
    Saved {
        row: Box<WorkflowRow>,
    },
    Drafted {
        card: SessionId,
    },
    Enabled {
        row: Box<WorkflowRow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hook_token: Option<HookToken>,
    },
    Disabled {
        row: Box<WorkflowRow>,
    },
    Started {
        run: RunNo,
    },
    Stopped {
        run: RunNo,
    },
    GateDecided {
        run: RunNo,
        step: StepId,
        pass: bool,
    },
    Deleted {
        runs: u32,
    },
    Refused(WorkflowRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateRow {
    pub id: String,
    pub title: String,
    pub blurb: String,
    pub needs: Vec<TemplateNeedRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateNeedRow {
    pub key: String,
    pub label: String,
    pub default: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRow {
    pub slug: WorkflowSlug,
    pub name: String,
    pub state: WfState,
    pub class: Class,
    pub triggers: Vec<TriggerKind>,
    pub touches: Touches,
    pub by: WfBy,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<RunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at: Option<UnixMs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub about: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<StepKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<ProblemRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<(String, bool)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitingGate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingGate {
    pub run: RunNo,
    pub step: StepId,
    pub message: String,
    pub since_ms: UnixMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<StepId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowView {
    pub row: WorkflowRow,
    pub steps: Vec<StepRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<(StepId, Vec<StepRow>)>,
    pub inputs: Vec<(String, bool)>,
    pub problems: Vec<ProblemRow>,
    pub warnings: Vec<String>,
    pub yaml: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRow {
    pub id: StepId,
    pub name: String,
    pub kind: StepKind,
    pub class: Class,
    pub what: String,
    pub details: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    pub n: RunNo,
    pub state: RunState,
    pub trigger: TriggerKind,
    pub by: WfBy,
    pub started_ms: UnixMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<UnixMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_step: Option<StepId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunView {
    pub summary: RunSummary,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    pub steps: Vec<RunStepRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<GateView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<LogPage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStepRow {
    pub phase: Phase,
    pub id: StepId,
    pub kind: StepKind,
    pub state: StepState,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<WfBy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateView {
    pub step: StepId,
    pub message: String,
    pub since_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogPage {
    pub step: StepId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunsPage {
    pub rows: Vec<RunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationView {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<Class>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touches: Option<Touches>,
    pub problems: Vec<ProblemRow>,
    pub warnings: Vec<String>,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProblemRow {
    pub path: String,
    pub why: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HookToken(SecretText);

impl HookToken {
    pub fn new(value: impl Into<String>) -> Self {
        HookToken(SecretText::new(value))
    }

    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for HookToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[token]")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum WorkflowRefusal {
    NotFound {
        what: String,
        valid: Vec<String>,
    },
    Invalid {
        problems: Vec<ProblemRow>,
    },
    Stale {
        hash: String,
    },
    NotOn {
        state: WfState,
    },
    Busy {
        run: RunNo,
    },
    NoGate {
        run: RunNo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting: Option<StepId>,
    },
    OutsideTouches {
        what: String,
    },
    Unavailable {
        reason: String,
    },
}

impl WorkflowRefusal {
    pub fn not_built() -> Self {
        WorkflowRefusal::Unavailable {
            reason: NOT_BUILT.into(),
        }
    }
}
