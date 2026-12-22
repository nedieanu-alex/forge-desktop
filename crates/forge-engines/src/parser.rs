//! Parser factory dispatching to the per-engine stream parsers.

use forge_core::engine::EngineKind;

use crate::stream_parser::ParserFactory;

/// The parser factory for one engine, or `None` for engines with no CLI stream parser
/// (the API backends parse HTTP streams instead).
pub fn parser_for(kind: EngineKind) -> Option<ParserFactory> {
    match kind {
        EngineKind::Claude => Some(|| Box::new(crate::parse_claude::ClaudeParser::new())),
        EngineKind::Codex => Some(|| Box::new(crate::parse_codex::CodexParser::new())),
        EngineKind::CursorAgent
        | EngineKind::Opencode
        | EngineKind::AnthropicApi
        | EngineKind::OpenAiApi
        | EngineKind::Ollama
        | EngineKind::Acp => None,
    }
}
