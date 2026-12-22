use std::time::Duration;

use forge_core::agent::{AgentMode, EffortLevel, ModelId};
use forge_core::engine::EngineKind;
use forge_core::ipc_m8::VaultName;
use forge_core::ipc_seo::SiteId;
use forge_core::ipc_workflow::{StepId, StepKind, Touches, TriggerKind, WorkflowSlug};
use forge_core::surface::Class;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    pub slug: WorkflowSlug,
    pub name: String,
    pub triggers: Vec<Trigger>,
    pub inputs: Vec<InputSpec>,
    pub touches: Touches,
    pub steps: Vec<Step>,
    pub rollback: Option<Rollback>,
    pub class: Class,
    pub warnings: Vec<String>,
}

impl Workflow {
    pub fn highest_class(steps: &[Step], rollback: Option<&Rollback>) -> Class {
        steps
            .iter()
            .chain(rollback.map_or(&[][..], |rollback| &rollback.steps))
            .map(|step| step.class)
            .max()
            .unwrap_or(Class::Read)
    }

    pub fn trigger_kinds(&self) -> Vec<TriggerKind> {
        let mut kinds: Vec<TriggerKind> = Vec::new();
        for kind in self.triggers.iter().map(Trigger::kind) {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    pub fn step(&self, id: &StepId) -> Option<&Step> {
        self.steps
            .iter()
            .chain(self.rollback.iter().flat_map(|rollback| &rollback.steps))
            .find(|step| step.id == *id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    Manual,
    Schedule(Schedule),
    GitBranch(String),
    GitTag(String),
    Seo { site: SiteId, min_errors: u32 },
    Webhook,
}

impl Trigger {
    pub fn kind(&self) -> TriggerKind {
        match self {
            Trigger::Manual => TriggerKind::Manual,
            Trigger::Schedule(_) => TriggerKind::Schedule,
            Trigger::GitBranch(_) | Trigger::GitTag(_) => TriggerKind::Git,
            Trigger::Seo { .. } => TriggerKind::Seo,
            Trigger::Webhook => TriggerKind::Webhook,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSpec {
    pub name: String,
    pub required: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: StepId,
    pub name: String,
    pub what: String,
    pub class: Class,
    pub timeout: Duration,
    pub env: Vec<(String, EnvSource)>,
    pub body: StepBody,
}

impl Step {
    pub fn kind(&self) -> StepKind {
        self.body.kind()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvSource {
    Plain(String),
    Vault(VaultName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepBody {
    Script {
        cmd: Cmd,
        cwd: Option<String>,
    },
    Do {
        action: String,
        input: serde_json::Value,
    },
    Agent {
        prompt: String,
        mode: AgentMode,
        engine: Option<EngineKind>,
        model: Option<ModelId>,
        effort: Option<EffortLevel>,
    },
    Gate {
        message: String,
    },
    Git(GitOp),
    Deploy {
        how: DeployHow,
        health: Option<Health>,
    },
    Browser {
        server: String,
        pages: Vec<String>,
        contains: Vec<(String, String)>,
        console_errors: u32,
    },
    SeoAudit {
        site: SiteId,
        max_errors: u32,
    },
}

impl StepBody {
    pub fn kind(&self) -> StepKind {
        match self {
            StepBody::Script { .. } => StepKind::Script,
            StepBody::Do { .. } => StepKind::Do,
            StepBody::Agent { .. } => StepKind::Agent,
            StepBody::Gate { .. } => StepKind::Gate,
            StepBody::Git(_) => StepKind::Git,
            StepBody::Deploy { .. } => StepKind::Deploy,
            StepBody::Browser { .. } => StepKind::Browser,
            StepBody::SeoAudit { .. } => StepKind::Seo,
        }
    }

    pub fn needs_earlier_gate(&self) -> bool {
        matches!(
            self,
            StepBody::Deploy { .. } | StepBody::Git(GitOp::Push { .. })
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    Argv(Vec<String>),
    Shell(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOp {
    Merge { from: String, into: String },
    Tag { name: String },
    Push { remote: String, refs: Vec<String> },
    Branch { name: String, from: String },
    Back,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeployHow {
    Command { cmd: Cmd, cwd: Option<String> },
    Ssh { server: String, command: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    pub server: String,
    pub path: String,
    pub status: u16,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rollback {
    pub after: StepId,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub every: Option<Duration>,
    pub at: Option<(u8, u8)>,
    pub days: u8,
}

impl Schedule {
    pub const EVERY_DAY: u8 = 0b0111_1111;

    pub fn on_day(&self, weekday_from_monday: u8) -> bool {
        weekday_from_monday < 7 && self.days & (1 << weekday_from_monday) != 0
    }
}
