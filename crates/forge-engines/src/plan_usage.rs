use forge_core::acp::AgentId;
use forge_core::engine::{EngineKind, PlanUsage};
use forge_paths::fence::ProcessFence;

use crate::agent_limits::AgentCli;
use crate::backend::BoxFuture;
use crate::codex_limits::CodexLimits;
use crate::detect::DetectedCli;
use crate::error::EngineError;
use crate::registry::{CliRegistry, PlanUsageMode};

/// A documented headless plan/quota reader for one engine.
pub trait PlanUsageReader: Send + Sync {
    /// Which engine account this reader describes.
    fn engine(&self) -> EngineKind;
    /// Read one current usage snapshot.
    fn read<'a>(&'a self) -> BoxFuture<'a, Result<PlanUsage, EngineError>>;
}

pub fn has_reader(engine: EngineKind, agent: Option<&AgentId>) -> bool {
    match engine {
        EngineKind::Claude | EngineKind::Codex => true,
        EngineKind::Acp => agent.and_then(AgentCli::of).is_some(),
        _ => false,
    }
}

pub fn askable(engine: EngineKind, agent: Option<&AgentId>) -> bool {
    engine != EngineKind::Claude && has_reader(engine, agent)
}

pub fn reader_for(
    detected: &DetectedCli,
    fence: &ProcessFence,
) -> Option<Box<dyn PlanUsageReader>> {
    let registry = CliRegistry::builtin();
    match (detected.kind, &registry.spec(detected.kind)?.plan_usage) {
        (EngineKind::Codex, PlanUsageMode::EngineCommand(args)) => Some(Box::new(
            CodexLimits::new(detected.program.clone(), args, fence.clone()),
        )),
        _ => None,
    }
}
