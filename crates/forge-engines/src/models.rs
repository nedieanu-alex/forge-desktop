//! Model picker data and context-window facts. Unknown values stay `None`; Forge
//! does not invent them.

use forge_core::agent::{ModelChoice, ModelId};
use forge_core::engine::EngineKind;

fn model_id(text: &str) -> Option<ModelId> {
    ModelId::try_from(text).ok()
}

/// Model rows for one engine's picker. `Custom` means the picker offers validated
/// free text, not that a model named "custom" exists.
pub fn model_choices(engine: EngineKind) -> Vec<ModelChoice> {
    let mut choices = vec![ModelChoice::Default];
    if engine == EngineKind::Claude {
        choices.extend(
            ["opus", "sonnet", "haiku"]
                .into_iter()
                .filter_map(model_id)
                .map(|model| ModelChoice::Model { model }),
        );
    }
    choices.push(ModelChoice::Custom);
    choices
}

/// The known context-window size in tokens. Only values Forge has evidence for are
/// returned; unknown engines and models return `None` so the UI can leave the ring empty.
pub fn context_window(engine: EngineKind, model: Option<&ModelId>) -> Option<u32> {
    if !matches!(engine, EngineKind::Claude | EngineKind::AnthropicApi) {
        return None;
    }
    let model = model?.as_str();
    let is_known_claude = matches!(model, "opus" | "sonnet" | "haiku")
        || model.starts_with("claude-opus-")
        || model.starts_with("claude-sonnet-")
        || model.starts_with("claude-haiku-");
    is_known_claude.then_some(200_000)
}
