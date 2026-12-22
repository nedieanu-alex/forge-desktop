//! Pure mapping from the composer's Build/Plan/Ask modes to engine turn policy.
//! Plan and Ask have no path to `TurnMode::Build`; the only `Build` arm is
//! `AgentMode::Build`.

use forge_core::agent::{AgentMode, ModelId};
use forge_core::engine::EngineKind;

use crate::backend::TurnMode;

/// How one agent turn must be launched and framed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModePolicy {
    pub turn_mode: TurnMode,
    /// Model override after mode-specific defaults.
    pub model: Option<ModelId>,
    /// Instruction prepended to the user's prompt.
    pub prompt_prefix: &'static str,
}

const PLAN_PREFIX: &str = "plan only: reply with a short numbered plan, change nothing";
const ASK_PREFIX: &str = "answer the question, read only";

fn cheap_default(engine: EngineKind) -> Option<ModelId> {
    match engine {
        EngineKind::Claude => ModelId::try_from("haiku").ok(),
        _ => None,
    }
}

/// Resolve a composer mode into the turn mode and model the daemon sends to an engine.
/// `chosen` is the composer model. `ask_model` is the session's Ask-model override.
pub fn resolve(
    mode: AgentMode,
    engine: EngineKind,
    chosen: Option<ModelId>,
    ask_model: Option<ModelId>,
) -> ModePolicy {
    match mode {
        AgentMode::Build => ModePolicy {
            turn_mode: TurnMode::Build,
            model: chosen,
            prompt_prefix: "",
        },
        AgentMode::Plan => ModePolicy {
            turn_mode: TurnMode::ReadOnly,
            model: chosen,
            prompt_prefix: PLAN_PREFIX,
        },
        AgentMode::Ask => ModePolicy {
            turn_mode: TurnMode::ReadOnly,
            model: ask_model.or_else(|| cheap_default(engine)),
            prompt_prefix: ASK_PREFIX,
        },
    }
}
