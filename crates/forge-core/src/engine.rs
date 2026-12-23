//! Engine domain types: the stable event schema every backend produces and the store,
//! IPC and UI consume. Process and HTTP machinery lives in `forge-engines`; these types
//! are the boundary.

use serde::{Deserialize, Serialize};

use crate::acp::AgentId;
use crate::{NewEvent, SessionId, Topic, UnixMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    Claude,
    Codex,
    CursorAgent,
    Opencode,
    AnthropicApi,
    OpenAiApi,
    Ollama,
    Acp,
}

/// What an engine backend can report or do. CLI capabilities come from the registry;
/// API backends set their own honestly (no resume without conversation reconstruction,
/// no invented cost).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub streaming_text: bool,
    pub thinking: bool,
    pub tool_calls: bool,
    pub usage: bool,
    pub exact_cost: bool,
    pub resume: bool,
    pub plan_usage: bool,
    pub effort: bool,
}

/// An engine's own session id, opaque to Forge. Distinct from a Forge [`SessionId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EngineSessionId(String);

impl EngineSessionId {
    pub fn new(id: impl Into<String>) -> Self {
        EngineSessionId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResumeToken(String);

impl ResumeToken {
    pub fn new(token: impl Into<String>) -> Self {
        ResumeToken(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A bounded summary of tool input or output. Never the full payload, so secrets and
/// large files stay out of the event log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolSummary(String);

impl ToolSummary {
    /// Maximum length in Unicode scalar values.
    pub const MAX_CHARS: usize = 500;

    /// Truncate `input` to at most [`ToolSummary::MAX_CHARS`] scalars without splitting one.
    pub fn truncate(input: &str) -> Self {
        ToolSummary(input.chars().take(Self::MAX_CHARS).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One fact in an engine turn. Serde-tagged with snake_case variant names; a store event
/// uses kind `engine.<variant>` and the serialized event as payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum EngineEvent {
    SessionStarted {
        engine: EngineKind,
        session_id: EngineSessionId,
        resume: Option<ResumeToken>,
        model: Option<String>,
    },
    TextDelta {
        text: String,
    },
    /// The complete assistant text for one message; replaces the assembled deltas.
    TextFinal {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ThinkingFinal {
        text: String,
    },
    ToolCallStarted {
        id: String,
        name: String,
        input_summary: ToolSummary,
    },
    ToolCallEnded {
        id: String,
        is_error: bool,
        output_summary: Option<ToolSummary>,
    },
    Usage {
        usage: TokenUsage,
    },
    PlanUsage {
        usage: PlanUsage,
    },
    ContextUsed {
        tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<u64>,
    },
    /// Something went wrong. Recoverable errors let the stream continue.
    Error {
        kind: EngineErrorKind,
        /// Human-readable detail, sanitized.
        message: String,
        recoverable: bool,
    },
    /// Terminal event. Exactly one per started turn.
    Exited {
        outcome: TurnEnd,
    },
}

impl EngineEvent {
    pub fn store_kind(&self) -> &'static str {
        match self {
            EngineEvent::SessionStarted { .. } => "engine.session_started",
            EngineEvent::TextDelta { .. } => "engine.text_delta",
            EngineEvent::TextFinal { .. } => "engine.text_final",
            EngineEvent::ThinkingDelta { .. } => "engine.thinking_delta",
            EngineEvent::ThinkingFinal { .. } => "engine.thinking_final",
            EngineEvent::ToolCallStarted { .. } => "engine.tool_call_started",
            EngineEvent::ToolCallEnded { .. } => "engine.tool_call_ended",
            EngineEvent::Usage { .. } => "engine.usage",
            EngineEvent::PlanUsage { .. } => "engine.plan_usage",
            EngineEvent::ContextUsed { .. } => "engine.context_used",
            EngineEvent::Error { .. } => "engine.error",
            EngineEvent::Exited { .. } => "engine.exited",
        }
    }

    pub fn to_new_event(&self, session: SessionId) -> NewEvent {
        NewEvent {
            topic: Topic::session(session),
            kind: self.store_kind().to_string(),
            payload: serde_json::to_value(self).unwrap_or(serde_json::Value::Null),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TurnAnswer {
    said: String,
    pieces: String,
}

impl TurnAnswer {
    pub fn feed(&mut self, event: &EngineEvent) {
        match event {
            EngineEvent::TextDelta { text } => self.pieces.push_str(text),
            EngineEvent::TextFinal { text } => {
                if !text.trim().is_empty() {
                    self.said.clone_from(text);
                }
                self.pieces.clear();
            }
            EngineEvent::ToolCallStarted { .. } => {
                if !self.pieces.trim().is_empty() {
                    self.said = std::mem::take(&mut self.pieces);
                }
                self.pieces.clear();
            }
            _ => {}
        }
    }

    pub fn text(&self) -> &str {
        if self.pieces.trim().is_empty() {
            &self.said
        } else {
            &self.pieces
        }
    }
}

/// Cumulative token usage. Fields are optional only because a source may omit them.
/// Cost is integer microdollars; no backend estimates a cost it does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TokenUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub cost_usd_micros: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanUsage {
    pub engine: EngineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub captured_at_ms: UnixMs,
    pub windows: Vec<PlanWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWindow {
    pub name: String,
    /// Percentage used, 0-100.
    pub used_percent: Option<u8>,
    pub used_units: Option<u64>,
    pub limit_units: Option<u64>,
    pub unit: Option<String>,
    pub resets_at_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeoutKind {
    /// No output bytes for the idle duration.
    Idle,
    /// Total wall time hit the ceiling.
    Ceiling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineErrorKind {
    Spawn,
    Io,
    StreamMalformed,
    StreamTooLarge,
    Process,
    Timeout,
    Interrupted,
    Auth,
    RateLimited,
    BackendUnavailable,
    Unsupported,
    Internal,
}

/// How a turn ended. `Completed` means the engine ended by itself, including with a
/// nonzero exit code. `Failed` means Forge could not complete the exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum TurnEnd {
    Completed { exit_code: Option<i32> },
    Interrupted,
    TimedOut { kind: TimeoutKind },
    Failed { kind: EngineErrorKind },
}
