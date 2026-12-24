//! Hydra pair helpers for the composer's agent picker (`agent_picker.rs`).

use forge_core::agent::SessionSettings;
use forge_core::engine::EngineKind;
use forge_core::hydra::{EngineSpec, RecipeId};

/// Cursor's CLI has no supported per-turn MCP mechanism, so it cannot lead a pair.
pub fn pair_lead_supported(engine: EngineKind) -> bool {
    engine != EngineKind::CursorAgent
}

/// Persistable pair selection. The recipe id is the only session state; the lead cannot
/// override any head engine, model or effort because those live only in the recipe.
pub fn select_pair_recipe(settings: &mut SessionSettings, recipe: Option<RecipeId>) {
    settings.pair = recipe;
}

pub(crate) fn engine_name(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::Claude => "Claude",
        EngineKind::Codex => "Codex",
        EngineKind::CursorAgent => "Cursor",
        EngineKind::Opencode => "OpenCode",
        EngineKind::AnthropicApi => "Anthropic API",
        EngineKind::OpenAiApi => "OpenAI API",
        EngineKind::Ollama => "Ollama",
        EngineKind::Acp => "Agent",
    }
}

pub(crate) fn spec_name(spec: &EngineSpec) -> String {
    if let Some(model) = &spec.model {
        match model.as_str() {
            "opus" => "Opus 5.5".to_owned(),
            "sonnet" => "Sonnet 4.5".to_owned(),
            "haiku" => "Haiku 4.5".to_owned(),
            other => other.to_owned(),
        }
    } else if let Some(agent) = &spec.agent {
        agent.as_str().to_owned()
    } else {
        engine_name(spec.engine).to_owned()
    }
}
