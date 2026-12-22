use serde::{Deserialize, Serialize};

use crate::acp::AgentId;
use crate::agent::{AgentMode, EffortLevel, ModelId, SessionRow, TurnId};
use crate::engine::{EngineKind, TurnEnd};
use crate::hydra::RecipeId;
use crate::ledger::{LedgerPatch, LedgerView};
use crate::{SessionId, UnixMs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "session_op", rename_all = "snake_case")]
pub enum SessionCall {
    Transcript {
        session: SessionId,
        before: Option<u32>,
        turns: u8,
        full_turn: Option<u32>,
    },
    Context {
        session: SessionId,
    },
    Ledger {
        session: SessionId,
    },
    PatchLedger {
        session: SessionId,
        rev: Option<u64>,
        patch: Box<LedgerPatch>,
    },
    Handoff(HandoffSpec),
    Compact {
        session: SessionId,
        keep_turns: u8,
        then: Option<String>,
    },
    Fork {
        session: SessionId,
        title: Option<String>,
        brief: Option<String>,
    },
    Configure {
        session: SessionId,
        change: SessionConfig,
    },
    Pin {
        session: SessionId,
        pinned: bool,
    },
    GoalGet {
        session: SessionId,
    },
    GoalSet {
        session: SessionId,
        text: String,
    },
    GoalClear {
        session: SessionId,
    },
    GoalResume {
        session: SessionId,
    },
    QuestionGet {
        session: SessionId,
    },
    QuestionAsk {
        session: SessionId,
        asker: String,
        text: String,
        options: Vec<crate::question::QuestionOption>,
        free_text: bool,
    },
    QuestionAnswer {
        session: SessionId,
        question_id: u64,
        answer: String,
    },
    QuestionSkip {
        session: SessionId,
        question_id: u64,
    },
    Retry {
        session: SessionId,
    },
}

/// What `session.configure` changes; `None` keeps the session's current value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfig {
    pub engine: Option<EngineKind>,
    pub agent: Option<AgentId>,
    pub model: Option<Choice<ModelId>>,
    pub effort: Option<Choice<EffortLevel>>,
    pub mode: Option<AgentMode>,
    pub pair: Option<Choice<RecipeId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "choice", content = "value", rename_all = "snake_case")]
pub enum Choice<T> {
    Clear,
    Set(T),
}

impl<T: Clone> Choice<T> {
    pub fn apply(&self) -> Option<T> {
        match self {
            Choice::Clear => None,
            Choice::Set(value) => Some(value.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffSpec {
    pub from: SessionId,
    pub to: Option<SessionId>,
    pub brief: Option<String>,
    pub engine: Option<EngineKind>,
    pub agent: Option<AgentId>,
    pub model: Option<ModelId>,
    pub mode: Option<AgentMode>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTally {
    pub name: String,
    pub calls: u32,
    pub failed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptTurn {
    pub n: u32,
    pub mode: AgentMode,
    pub engine: String,
    pub prompt: String,
    pub answer: String,
    pub tools: Vec<ToolTally>,
    pub outcome: Option<TurnEnd>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub started_ms: UnixMs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Handoff,
    Fork,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLink {
    pub from: SessionId,
    pub to: SessionId,
    pub kind: LinkKind,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptPage {
    pub session: SessionId,
    pub title: String,
    pub total_turns: u32,
    pub links: Vec<SessionLink>,
    pub turns: Vec<TranscriptTurn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextTurn {
    pub n: u32,
    pub context: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextView {
    pub session: SessionId,
    pub engine: String,
    pub window: Option<u64>,
    pub used: Option<u64>,
    pub epoch: u32,
    pub turns: Vec<ContextTurn>,
    pub ledger_rev: Option<u64>,
    pub compact_at_pct: u8,
    pub compact_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "session_error", content = "detail", rename_all = "snake_case")]
pub enum SessionError {
    #[error("no such session")]
    NotFound,
    #[error("busy: {0}")]
    Busy(String),
    #[error("stale: the current revision is {current}")]
    Stale { current: u64 },
    #[error("refused: {0}")]
    Refused(String),
    #[error("bad input: {0}")]
    BadInput(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "session_r", content = "value", rename_all = "snake_case")]
pub enum SessionReply {
    Transcript(TranscriptPage),
    Context(ContextView),
    Ledger(Option<LedgerView>),
    LedgerPatched {
        view: LedgerView,
        dropped: u32,
    },
    HandedOff {
        to: SessionId,
        created: bool,
        turn: Option<TurnId>,
    },
    CompactQueued {
        session: SessionId,
        followup: bool,
    },
    Forked {
        to: SessionId,
        turn: Option<TurnId>,
    },
    Configured(Box<SessionRow>),
    Goal(Option<crate::goal::Goal>),
    Question(Option<crate::question::Question>),
    QuestionAsked {
        question: crate::question::Question,
        replaced: bool,
    },
    QuestionAnswered {
        skipped: bool,
        turn: Option<TurnId>,
    },
    Retried {
        turn: TurnId,
    },
    Refused(SessionError),
}
