//! Incremental fold from engine/agent events into transcript display blocks.
//!
//! The model is append-only at the event boundary: a new event mutates the current
//! turn's blocks and never re-folds earlier history.

use std::collections::{HashMap, HashSet};

use forge_core::agent::{AgentEvent, AgentMode, TurnId};
use forge_core::brain::LessonId;
use forge_core::engine::{
    EngineErrorKind, EngineEvent, EngineKind, TimeoutKind, TokenUsage, TurnEnd,
};
use forge_core::ipc_brain::{
    BrainCall, BrainReply, GIVEN_KIND, GivenEvent, LEARNED_KIND, LearnedEvent, LessonView,
};
use forge_core::ipc_m8::SKILLS_MISSING_KIND;
use forge_core::{Event, UnixMs};

use crate::transcript::blocks::{Block, NoticeKind, PlanStep, ToolCallRow, ToolGroup};
use crate::transcript::lessons::{self, LearnedRow};
use crate::transcript::markdown::MdDoc;
use crate::transcript::missing::MissingNote;
use crate::transcript::paths::PathChecker;
use crate::transcript::tool_kind::{ToolKind, delegate_summary};

#[derive(Debug, thiserror::Error)]
pub enum TranscriptEventError {
    #[error("invalid {kind} payload: {message}")]
    InvalidPayload { kind: String, message: String },
}

fn payload<T: serde::de::DeserializeOwned>(event: &Event) -> Result<T, TranscriptEventError> {
    serde_json::from_value(event.payload.clone()).map_err(|err| {
        TranscriptEventError::InvalidPayload {
            kind: event.kind.clone(),
            message: err.to_string(),
        }
    })
}

#[derive(Debug)]
struct TurnFold {
    n: u32,
    mode: AgentMode,
    engine: EngineKind,
    agent: Option<String>,
    model: Option<String>,
    block_indices: Vec<usize>,
    current_text: Option<usize>,
    current_thinking: Option<usize>,
    active_tool_group: Option<usize>,
    error_block: Option<usize>,
    usage: TokenUsage,
    checkpoint: Option<u32>,
    plan_card_made: bool,
    ended: bool,
    /// Lessons learned while the turn ran; their rows close the turn.
    learned: Vec<LearnedRow>,
    prompt: String,
    attachments: Vec<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryOffer {
    pub block: usize,
    pub prompt: String,
    pub attachments: Vec<std::path::PathBuf>,
    pub stopped: bool,
}

impl TurnFold {
    fn new(
        n: u32,
        mode: AgentMode,
        engine: EngineKind,
        model: Option<String>,
        user_index: usize,
    ) -> Self {
        Self {
            n,
            mode,
            engine,
            agent: None,
            model,
            block_indices: vec![user_index],
            current_text: None,
            current_thinking: None,
            active_tool_group: None,
            error_block: None,
            usage: TokenUsage::default(),
            checkpoint: None,
            plan_card_made: false,
            ended: false,
            learned: Vec::new(),
            prompt: String::new(),
            attachments: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct TranscriptModel {
    blocks: Vec<Block>,
    turns: HashMap<TurnId, TurnFold>,
    current_turn: Option<TurnId>,
    approving_turns: HashMap<TurnId, u32>,
    revision: u64,
    live_thinking: Option<usize>,
    files: PathChecker,
    retry: Option<RetryOffer>,
    heads_started: usize,
    /// The learned rows may no longer say what the brain holds.
    lessons_stale: bool,
    /// The notes about missing skills may be answered by now.
    skills_stale: bool,
}

impl TranscriptModel {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn retry_offer(&self) -> Option<&RetryOffer> {
        self.retry.as_ref()
    }

    pub fn set_project_root(&mut self, root: Option<&std::path::Path>) {
        self.files.set_root(root);
    }

    pub fn files_mut(&mut self) -> &mut PathChecker {
        &mut self.files
    }

    pub fn blocks_and_files(&mut self) -> (&mut [Block], &mut PathChecker) {
        (&mut self.blocks, &mut self.files)
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn blocks_mut(&mut self) -> &mut [Block] {
        &mut self.blocks
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Reparse every dirty markdown block. The render path calls this once per frame,
    /// so streaming deltas cost at most one parse per frame no matter how many arrived.
    /// Returns the number of blocks reparsed.
    pub fn sync_dirty(&mut self) -> usize {
        let mut parsed = 0;
        for block in &mut self.blocks {
            if let Block::Assistant { doc, .. } = block
                && doc.sync()
            {
                parsed += 1;
            }
        }
        parsed
    }

    /// Apply one stored event. Returns `Ok(false)` for events the transcript does not display.
    pub fn apply(&mut self, event: &Event) -> Result<bool, TranscriptEventError> {
        if event.kind == "turn.notice" {
            self.revision += 1;
            let message = event
                .payload
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("turn notice");
            self.push_notice(NoticeKind::Info, message.to_owned());
            return Ok(true);
        }
        if event.kind == GIVEN_KIND {
            let given: GivenEvent = payload(event)?;
            self.revision += 1;
            self.show_given(given);
            return Ok(true);
        }
        if event.kind == LEARNED_KIND {
            let learned: LearnedEvent = payload(event)?;
            self.revision += 1;
            self.show_learned(learned);
            return Ok(true);
        }
        if event.kind == SKILLS_MISSING_KIND {
            let note: MissingNote = payload(event)?;
            self.revision += 1;
            self.skills_stale = true;
            self.push_block(Block::SkillsMissing(Box::new(note)));
            return Ok(true);
        }
        if event.kind.starts_with("engine.") {
            let engine_event: EngineEvent =
                serde_json::from_value(event.payload.clone()).map_err(|err| {
                    TranscriptEventError::InvalidPayload {
                        kind: event.kind.clone(),
                        message: err.to_string(),
                    }
                })?;
            return Ok(self.apply_engine_at(&engine_event, event.at_ms));
        }
        if matches!(
            event.kind.as_str(),
            "turn.started"
                | "turn.ended"
                | "checkpoint.created"
                | "session.rewound"
                | "session.updated"
        ) {
            let agent_event: AgentEvent =
                serde_json::from_value(event.payload.clone()).map_err(|err| {
                    TranscriptEventError::InvalidPayload {
                        kind: event.kind.clone(),
                        message: err.to_string(),
                    }
                })?;
            return Ok(self.apply_agent(&agent_event));
        }
        Ok(false)
    }

    pub fn apply_agent(&mut self, event: &AgentEvent) -> bool {
        self.revision += 1;
        match event {
            AgentEvent::TurnStarted {
                turn,
                n,
                mode,
                engine,
                model,
                prompt,
                approves_plan,
                agent,
                attachments,
                ..
            } => {
                let woken = forge_core::alone::wake_text(prompt);
                let index = match forge_core::goal::check_text(prompt) {
                    _ if let Some(why) = woken => self.push_block(Block::Notice {
                        kind: NoticeKind::Info,
                        text: format!(
                            "Working alone \u{b7} {}",
                            why.split_inclusive('.').next().unwrap_or(why)
                        ),
                    }),
                    Some(goal) => self.push_block(Block::GoalCheck {
                        text: goal.to_owned(),
                        rewound: false,
                    }),
                    None => self.push_block(Block::User {
                        text: prompt.clone(),
                        images: attachments
                            .iter()
                            .filter(|path| forge_core::attach::is_image_path(path))
                            .cloned()
                            .collect(),
                        rewound: false,
                    }),
                };
                let mut fold = TurnFold::new(
                    *n,
                    *mode,
                    *engine,
                    model.as_ref().map(|m| m.as_str().to_owned()),
                    index,
                );
                fold.agent = agent.as_ref().map(|agent| agent.as_str().to_owned());
                fold.prompt = prompt.clone();
                fold.attachments = attachments.clone();
                self.retry = None;
                self.turns.insert(*turn, fold);
                self.close_open_lessons(*turn);
                self.current_turn = Some(*turn);
                if let Some(plan_n) = approves_plan {
                    self.approving_turns.insert(*turn, *plan_n);
                    self.mark_plan_approved(*plan_n);
                }
                true
            }
            AgentEvent::TurnEnded { turn, end, usage } => {
                self.finish_turn(*turn, end, usage);
                true
            }
            AgentEvent::CheckpointCreated { n, tracked } => {
                if let Some(turn) = self.current_turn
                    && let Some(state) = self.turns.get_mut(&turn)
                {
                    state.checkpoint = Some(*n);
                }
                if *n > 0 {
                    self.push_block(Block::CheckpointRow {
                        n: *n,
                        tracked: *tracked,
                    });
                }
                true
            }
            AgentEvent::SessionRewound { to, restored } => {
                self.retry = None;
                self.mark_rewound_after(*to);
                self.push_notice(
                    NoticeKind::Info,
                    format!("Rewound to checkpoint {to} · {} paths restored", restored),
                );
                true
            }
            AgentEvent::SessionUpdated(_) => false,
        }
    }

    pub fn apply_engine(&mut self, event: &EngineEvent) -> bool {
        self.apply_engine_at(event, 0)
    }

    pub fn apply_engine_at(&mut self, event: &EngineEvent, at_ms: UnixMs) -> bool {
        self.revision += 1;
        match event {
            EngineEvent::SessionStarted { model, .. } => {
                if let Some(turn) = self.current_turn
                    && let Some(state) = self.turns.get_mut(&turn)
                    && state.model.is_none()
                {
                    state.model = model.clone();
                }
                true
            }
            EngineEvent::TextDelta { text } => self.append_text(text, false),
            EngineEvent::TextFinal { text } => self.replace_text(text),
            EngineEvent::ThinkingDelta { text } => self.append_thinking(text),
            EngineEvent::ThinkingFinal { text } => self.replace_thinking(text),
            EngineEvent::ToolCallStarted {
                id,
                name,
                input_summary,
            } => self.start_tool(id, name, input_summary.as_str(), at_ms),
            EngineEvent::ToolCallEnded {
                id,
                is_error,
                output_summary,
            } => self.end_tool(
                id,
                *is_error,
                output_summary.as_ref().map(|s| s.as_str().to_owned()),
                at_ms,
            ),
            EngineEvent::Usage { usage } => {
                if let Some(turn) = self.current_turn
                    && let Some(state) = self.turns.get_mut(&turn)
                {
                    state.usage = *usage;
                }
                true
            }
            EngineEvent::PlanUsage { .. } | EngineEvent::ContextUsed { .. } => false,
            EngineEvent::Error { message, .. } => {
                let text = format!("Engine error · {message}");
                if !self.replace_repeated_text(message, &text) {
                    self.push_notice(NoticeKind::Error, text);
                }
                let last = self.blocks.len().checked_sub(1);
                if let Some(turn) = self.current_turn
                    && let Some(state) = self.turns.get_mut(&turn)
                {
                    state.error_block = last;
                }
                true
            }
            EngineEvent::Exited { .. } => false,
        }
    }

    pub fn plan_card_of(&self, turn: TurnId) -> Option<u32> {
        self.turns
            .get(&turn)
            .filter(|state| state.plan_card_made)
            .map(|state| state.n)
    }

    fn settle_thinking(&mut self) {
        if let Some(index) = self.live_thinking.take()
            && let Some(Block::Thinking { live, .. }) = self.blocks.get_mut(index)
        {
            *live = false;
        }
    }

    fn push_block(&mut self, block: Block) -> usize {
        self.settle_thinking();
        self.blocks.push(block);
        self.blocks.len() - 1
    }

    fn push_turn_block(&mut self, turn: TurnId, block: Block) -> usize {
        let index = self.push_block(block);
        if let Some(state) = self.turns.get_mut(&turn) {
            state.block_indices.push(index);
        }
        index
    }

    fn replace_repeated_text(&mut self, message: &str, notice: &str) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let Some(index) = self.turns.get(&turn).and_then(|state| state.current_text) else {
            return false;
        };
        if index + 1 != self.blocks.len() {
            return false;
        }
        let repeated = matches!(
            self.blocks.get(index),
            Some(Block::Assistant { doc, .. }) if is_repeat_of(&doc.source, message)
        );
        if repeated {
            self.blocks[index] = Block::Notice {
                kind: NoticeKind::Error,
                text: notice.to_owned(),
            };
            if let Some(state) = self.turns.get_mut(&turn) {
                state.current_text = None;
            }
        }
        repeated
    }

    fn push_notice(&mut self, kind: NoticeKind, text: String) {
        self.push_block(Block::Notice { kind, text });
    }

    fn append_text(&mut self, delta: &str, _final: bool) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let index = {
            let Some(state) = self.turns.get(&turn) else {
                return false;
            };
            state.current_text
        };
        let index = if let Some(index) = index {
            index
        } else {
            let index = self.push_turn_block(
                turn,
                Block::Assistant {
                    doc: MdDoc::parse(""),
                    rewound: false,
                },
            );
            if let Some(state) = self.turns.get_mut(&turn) {
                state.current_text = Some(index);
                state.active_tool_group = None;
            }
            index
        };
        if let Some(state) = self.turns.get_mut(&turn) {
            state.active_tool_group = None;
        }
        if let Some(Block::Assistant { doc, .. }) = self.blocks.get_mut(index) {
            doc.append_str(delta);
        }
        true
    }

    fn replace_text(&mut self, text: &str) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let index = self.turns.get(&turn).and_then(|state| state.current_text);
        let index = if let Some(index) = index {
            index
        } else {
            let index = self.push_turn_block(
                turn,
                Block::Assistant {
                    doc: MdDoc::parse(""),
                    rewound: false,
                },
            );
            if let Some(state) = self.turns.get_mut(&turn) {
                state.current_text = Some(index);
            }
            index
        };
        if let Some(Block::Assistant { doc, .. }) = self.blocks.get_mut(index) {
            doc.replace_source(text);
        }
        true
    }

    fn append_thinking(&mut self, delta: &str) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let index = self
            .turns
            .get(&turn)
            .and_then(|state| state.current_thinking);
        let index = if let Some(index) = index {
            index
        } else {
            let index = self.push_turn_block(
                turn,
                Block::Thinking {
                    text: String::new(),
                    rewound: false,
                    expanded: false,
                    live: true,
                },
            );
            self.live_thinking = Some(index);
            if let Some(state) = self.turns.get_mut(&turn) {
                state.current_thinking = Some(index);
                state.current_text = None;
                state.active_tool_group = None;
            }
            index
        };
        if let Some(Block::Thinking { text, .. }) = self.blocks.get_mut(index) {
            text.push_str(delta);
        }
        true
    }

    fn replace_thinking(&mut self, value: &str) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let index = self
            .turns
            .get(&turn)
            .and_then(|state| state.current_thinking);
        let index = if let Some(index) = index {
            index
        } else {
            let index = self.push_turn_block(
                turn,
                Block::Thinking {
                    text: String::new(),
                    rewound: false,
                    expanded: false,
                    live: true,
                },
            );
            self.live_thinking = Some(index);
            if let Some(state) = self.turns.get_mut(&turn) {
                state.current_thinking = Some(index);
            }
            index
        };
        if let Some(Block::Thinking { text, .. }) = self.blocks.get_mut(index) {
            *text = value.to_owned();
        }
        true
    }

    fn start_tool(&mut self, id: &str, name: &str, input: &str, at_ms: UnixMs) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let kind = ToolKind::from_call(name, input);
        let row = ToolCallRow {
            id: id.to_owned(),
            name: name.to_owned(),
            kind,
            starts_head: kind == ToolKind::Delegate && ToolKind::starts_head(name, input),
            input: if kind == ToolKind::Delegate {
                delegate_summary(input).unwrap_or_else(|| input.to_owned())
            } else {
                input.to_owned()
            },
            output: None,
            is_error: false,
            started_ms: at_ms,
            ended_ms: None,
        };
        let group_index = self
            .turns
            .get(&turn)
            .and_then(|state| state.active_tool_group)
            .filter(|index| {
                matches!(
                    self.blocks.get(*index),
                    Some(Block::ToolGroup { group, .. })
                        if group
                            .calls
                            .first()
                            .is_none_or(|first| (first.kind == ToolKind::Delegate) == (kind == ToolKind::Delegate))
                )
            });
        let group_index = if let Some(index) = group_index {
            index
        } else {
            let index = self.push_turn_block(
                turn,
                Block::ToolGroup {
                    group: ToolGroup {
                        calls: Vec::new(),
                        expanded: false,
                    },
                    rewound: false,
                },
            );
            if kind == ToolKind::Delegate {
                let floor = self.heads_started;
                self.push_turn_block(turn, Block::Heads { floor, shown: None });
            }
            if let Some(state) = self.turns.get_mut(&turn) {
                state.active_tool_group = Some(index);
            }
            index
        };
        if row.starts_head {
            self.heads_started += 1;
            let started = self.heads_started;
            if let Some(Block::Heads { floor, .. }) = self.blocks.get_mut(group_index + 1) {
                *floor = started;
            }
        }
        if let Some(Block::ToolGroup { group, .. }) = self.blocks.get_mut(group_index) {
            group.calls.push(row);
        }
        if let Some(state) = self.turns.get_mut(&turn) {
            state.current_text = None;
            state.current_thinking = None;
        }
        true
    }

    fn end_tool(
        &mut self,
        id: &str,
        is_error: bool,
        output: Option<String>,
        at_ms: UnixMs,
    ) -> bool {
        let Some(turn) = self.current_turn else {
            return false;
        };
        let Some(group_index) = self
            .turns
            .get(&turn)
            .and_then(|state| state.active_tool_group)
        else {
            return false;
        };
        if let Some(Block::ToolGroup { group, .. }) = self.blocks.get_mut(group_index)
            && let Some(call) = group.calls.iter_mut().find(|call| call.id == id)
        {
            call.is_error = is_error;
            call.output = output;
            call.ended_ms = Some(at_ms);
            return true;
        }
        false
    }

    fn finish_turn(&mut self, turn: TurnId, end: &TurnEnd, usage: &TokenUsage) {
        self.settle_thinking();
        let Some(state) = self.turns.get_mut(&turn) else {
            return;
        };
        state.usage = *usage;
        state.ended = true;
        let mode = state.mode;
        let engine = state.engine;
        let agent = state.agent.clone();
        let model = state.model.clone();
        let said = state
            .error_block
            .filter(|index| index + 1 == self.blocks.len());
        if mode == AgentMode::Plan && matches!(end, TurnEnd::Completed { .. }) {
            self.make_plan_card(turn);
        }
        if mode == AgentMode::Ask && matches!(end, TurnEnd::Completed { .. }) {
            self.push_turn_block(
                turn,
                Block::AskFooter {
                    engine,
                    agent,
                    model,
                    usage: *usage,
                    rewound: false,
                },
            );
        }
        let notice = match end {
            TurnEnd::Completed { .. } => None,
            TurnEnd::Interrupted => Some(self.push_turn_block(
                turn,
                Block::Notice {
                    kind: NoticeKind::Info,
                    text: "Interrupted".to_owned(),
                },
            )),
            TurnEnd::TimedOut { kind } => {
                let which = match kind {
                    TimeoutKind::Idle => "idle timeout",
                    TimeoutKind::Ceiling => "time limit",
                };
                Some(self.push_turn_block(
                    turn,
                    Block::Notice {
                        kind: NoticeKind::Info,
                        text: format!("Timed out · {which}"),
                    },
                ))
            }
            TurnEnd::Failed { kind } => said.or_else(|| {
                Some(self.push_turn_block(
                    turn,
                    Block::Notice {
                        kind: NoticeKind::Error,
                        text: format!("Engine failed · {}", error_kind_name(*kind)),
                    },
                ))
            }),
        };
        if let (Some(block), Some(state)) = (notice, self.turns.get(&turn)) {
            self.retry = Some(RetryOffer {
                block,
                prompt: state.prompt.clone(),
                attachments: state.attachments.clone(),
                stopped: matches!(end, TurnEnd::Interrupted),
            });
        }
        if let Some(plan_n) = self.approving_turns.get(&turn).copied()
            && matches!(end, TurnEnd::Completed { .. })
        {
            self.complete_plan(plan_n);
        }
        self.push_learned(turn);
    }

    fn turn_numbered(&self, n: u32) -> Option<TurnId> {
        self.current_turn
            .filter(|turn| self.turns.get(turn).is_some_and(|fold| fold.n == n))
            .or_else(|| {
                self.turns
                    .iter()
                    .filter(|(_, fold)| fold.n == n)
                    .max_by_key(|(_, fold)| fold.block_indices.first().copied())
                    .map(|(turn, _)| *turn)
            })
    }

    fn show_given(&mut self, given: GivenEvent) {
        if given.lessons.is_empty() {
            return;
        }
        let block = Block::LessonsGiven {
            lessons: given.lessons,
            expanded: false,
            rewound: false,
        };
        match self.turn_numbered(given.turn) {
            Some(turn) => self.push_turn_block(turn, block),
            None => self.push_block(block),
        };
    }

    fn show_learned(&mut self, learned: LearnedEvent) {
        let mut row = LearnedRow::new(learned.lesson, learned.waiting);
        row.why = learned.why;
        self.lessons_stale = true;
        let open = self
            .turn_numbered(learned.turn)
            .filter(|turn| self.turns.get(turn).is_some_and(|fold| !fold.ended));
        match open.and_then(|turn| self.turns.get_mut(&turn)) {
            Some(fold) => fold.learned.push(row),
            None => {
                self.push_block(Block::Learned(Box::new(row)));
            }
        }
    }

    fn push_learned(&mut self, turn: TurnId) {
        let Some(fold) = self.turns.get_mut(&turn) else {
            return;
        };
        for row in std::mem::take(&mut fold.learned) {
            self.push_turn_block(turn, Block::Learned(Box::new(row)));
        }
    }

    /// A turn that never reported its end still shows what it learned.
    fn close_open_lessons(&mut self, next: TurnId) {
        let mut open: Vec<(u32, TurnId)> = self
            .turns
            .iter()
            .filter(|(turn, fold)| **turn != next && !fold.learned.is_empty())
            .map(|(turn, fold)| (fold.n, *turn))
            .collect();
        open.sort_unstable_by_key(|(n, _)| *n);
        for (_, turn) in open {
            self.push_learned(turn);
        }
    }

    fn learned_rows(&mut self) -> impl Iterator<Item = &mut LearnedRow> {
        let waiting = self.turns.values_mut().flat_map(|fold| &mut fold.learned);
        self.blocks
            .iter_mut()
            .filter_map(|block| match block {
                Block::Learned(row) => Some(&mut **row),
                _ => None,
            })
            .chain(waiting)
    }

    fn skill_notes(&mut self) -> impl Iterator<Item = &mut MissingNote> {
        self.blocks.iter_mut().filter_map(|block| match block {
            Block::SkillsMissing(note) => Some(&mut **note),
            _ => None,
        })
    }

    pub fn mark_skills_stale(&mut self) {
        self.skills_stale = true;
    }

    /// Whether the skills have to be read again for a note that is still asking.
    pub fn take_stale_skills(&mut self) -> bool {
        std::mem::take(&mut self.skills_stale) && self.skill_notes().any(|note| !note.done)
    }

    pub fn refresh_skills(&mut self, usable: &std::collections::BTreeSet<String>) {
        for note in self.skill_notes() {
            note.refresh(usable);
        }
        self.revision += 1;
    }

    pub fn skills_refused(&mut self, why: &str) {
        for note in self.skill_notes().filter(|note| note.asked) {
            note.asked = false;
            note.problem = Some(why.to_owned());
        }
        self.revision += 1;
    }

    pub fn mark_lessons_stale(&mut self) {
        self.lessons_stale = true;
    }

    /// The lessons to ask the brain about, once each time the rows fall behind.
    pub fn take_stale_lessons(&mut self) -> Vec<LessonId> {
        if !std::mem::take(&mut self.lessons_stale) {
            return Vec::new();
        }
        self.learned_rows()
            .flat_map(|row| [Some(row.lesson.id), row.replaces])
            .flatten()
            .collect()
    }

    pub fn refresh_lessons(&mut self, asked: &[LessonId], found: &[LessonView]) {
        let mut more = false;
        let held = |id| found.iter().find(|view| view.lesson.id == id);
        for row in self.learned_rows() {
            let id = row.lesson.id;
            if asked.contains(&id) {
                row.refresh(held(id));
            }
            match row.replaces {
                Some(old) if asked.contains(&old) => {
                    row.replaced = held(old).map(|view| view.lesson.text.clone());
                }
                // Its text was not asked for yet: the next round asks for both.
                Some(_) => more |= row.replaced.is_none() && asked.contains(&id),
                None => {}
            }
        }
        self.lessons_stale |= more;
        self.revision += 1;
    }

    pub fn lesson_answered(&mut self, call: &BrainCall, reply: &BrainReply) {
        let Some(id) = lessons::lesson_of(call) else {
            return;
        };
        for row in self.learned_rows() {
            if row.lesson.id == id {
                row.answered(call, reply);
            }
        }
        self.revision += 1;
    }

    fn make_plan_card(&mut self, turn: TurnId) {
        let Some(state) = self.turns.get(&turn) else {
            return;
        };
        if state.plan_card_made {
            return;
        }
        let turn_n = state.n;
        let assistant_index = state
            .block_indices
            .iter()
            .rev()
            .copied()
            .find(|index| matches!(self.blocks.get(*index), Some(Block::Assistant { .. })));
        let Some(assistant_index) = assistant_index else {
            return;
        };
        let Some(Block::Assistant { doc, .. }) = self.blocks.get(assistant_index) else {
            return;
        };
        let source = doc.source.clone();
        let (prefix, steps) = split_plan_steps(&source);
        if steps.is_empty() {
            return;
        }
        let card = Block::PlanCard {
            turn_n,
            steps: steps
                .into_iter()
                .map(|text| PlanStep { text, done: false })
                .collect(),
            approved: false,
            rewound: false,
        };
        if prefix.trim().is_empty() {
            self.blocks[assistant_index] = card;
        } else {
            if let Some(Block::Assistant { doc, .. }) = self.blocks.get_mut(assistant_index) {
                *doc = MdDoc::parse(prefix.trim_end());
            }
            self.push_turn_block(turn, card);
        }
        if let Some(state) = self.turns.get_mut(&turn) {
            state.plan_card_made = true;
            if !state.block_indices.contains(&assistant_index) {
                state.block_indices.push(assistant_index);
            }
        }
    }

    fn mark_plan_approved(&mut self, plan_n: u32) {
        for block in &mut self.blocks {
            if let Block::PlanCard {
                turn_n, approved, ..
            } = block
                && *turn_n == plan_n
            {
                *approved = true;
            }
        }
    }

    fn complete_plan(&mut self, plan_n: u32) {
        for block in &mut self.blocks {
            if let Block::PlanCard { turn_n, steps, .. } = block
                && *turn_n == plan_n
            {
                for step in steps {
                    step.done = true;
                }
            }
        }
    }

    fn mark_rewound_after(&mut self, checkpoint: u32) {
        let mut indices = HashSet::new();
        for state in self.turns.values() {
            if state.checkpoint.is_some_and(|n| n > checkpoint) {
                indices.extend(state.block_indices.iter().copied());
            }
        }
        for index in indices {
            if let Some(block) = self.blocks.get_mut(index) {
                block.mark_rewound();
            }
        }
    }

    /// Stable text description of the fold for snapshot tests and diagnostics.
    pub fn snapshot_lines(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            match block {
                Block::User {
                    text,
                    rewound,
                    images,
                } => {
                    out.push_str(&format!("user{}: {}\n", mark(*rewound), one_line(text)));
                    if !images.is_empty() {
                        out.push_str(&format!("  images: {}\n", images.len()));
                    }
                }
                Block::Assistant { doc, rewound } => {
                    out.push_str(&format!(
                        "assistant{}: {}\n",
                        mark(*rewound),
                        one_line(&doc.source)
                    ));
                }
                Block::Thinking { text, rewound, .. } => {
                    out.push_str(&format!("thinking{}: {}\n", mark(*rewound), one_line(text)));
                }
                Block::ToolGroup { group, rewound } => {
                    out.push_str(&format!("tools{}: {}\n", mark(*rewound), group.summary()));
                    for call in &group.calls {
                        out.push_str(&format!(
                            "  tool {} [{}] error={}\n",
                            call.name,
                            call.kind.noun(),
                            call.is_error
                        ));
                    }
                }
                Block::PlanCard {
                    turn_n,
                    steps,
                    approved,
                    rewound,
                } => {
                    out.push_str(&format!(
                        "plan{}: turn={} steps={} approved={}\n",
                        mark(*rewound),
                        turn_n,
                        steps.len(),
                        approved
                    ));
                    for step in steps {
                        out.push_str(&format!(
                            "  {} {}\n",
                            if step.done { "done" } else { "open" },
                            one_line(&step.text)
                        ));
                    }
                }
                Block::CheckpointRow { n, tracked } => {
                    out.push_str(&format!("checkpoint: n={} tracked={}\n", n, tracked));
                }
                Block::Heads { floor, .. } => {
                    out.push_str(&format!("heads: rows={floor}\n"));
                }
                Block::SkillsMissing(note) => {
                    out.push_str(&format!("skills: done={} {}\n", note.done, note.title()));
                }
                Block::LessonsGiven {
                    lessons, rewound, ..
                } => {
                    out.push_str(&format!("lessons{}: {}\n", mark(*rewound), lessons.len()));
                }
                Block::Learned(row) => {
                    out.push_str(&format!(
                        "learned: waiting={} gone={:?} {}\n",
                        row.waiting,
                        row.gone,
                        one_line(&row.lesson.text)
                    ));
                    if let Some(old) = &row.replaced {
                        out.push_str(&format!("learned replaces: {}\n", one_line(old)));
                    }
                    if let Some(problem) = &row.problem {
                        out.push_str(&format!("learned problem: {}\n", one_line(problem)));
                    }
                }
                Block::AskFooter {
                    engine,
                    model,
                    usage,
                    rewound,
                    ..
                } => {
                    out.push_str(&format!(
                        "ask-footer{}: engine={:?} model={:?} in={:?} out={:?} cost={:?}\n",
                        mark(*rewound),
                        engine,
                        model,
                        usage.input_tokens,
                        usage.output_tokens,
                        usage.cost_usd_micros
                    ));
                }
                Block::Notice { kind, text } => {
                    out.push_str(&format!("notice.{:?}: {}\n", kind, one_line(text)));
                }
                Block::GoalCheck { text, rewound } => {
                    out.push_str(&format!(
                        "goal-check{}: {}\n",
                        mark(*rewound),
                        one_line(text)
                    ));
                }
            }
        }
        out
    }
}

fn mark(rewound: bool) -> &'static str {
    if rewound { " (rewound)" } else { "" }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn is_repeat_of(text: &str, message: &str) -> bool {
    let flat = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
    let (text, message) = (flat(text), flat(message));
    !text.is_empty() && (text == message || (text.len() >= 8 && message.contains(&text)))
}

pub fn error_kind_name(kind: EngineErrorKind) -> &'static str {
    match kind {
        EngineErrorKind::Spawn => "spawn failed",
        EngineErrorKind::Io => "I/O failed",
        EngineErrorKind::StreamMalformed => "malformed output",
        EngineErrorKind::StreamTooLarge => "output too large",
        EngineErrorKind::Process => "process failed",
        EngineErrorKind::Timeout => "timeout",
        EngineErrorKind::Interrupted => "interrupted",
        EngineErrorKind::Auth => "authentication failed",
        EngineErrorKind::RateLimited => "rate limited",
        EngineErrorKind::BackendUnavailable => "backend unavailable",
        EngineErrorKind::Unsupported => "unsupported",
        EngineErrorKind::Internal => "internal error",
    }
}

pub fn split_plan_steps(text: &str) -> (&str, Vec<String>) {
    let mut first_offset = None;
    let mut offset = 0usize;
    for line in text.lines() {
        if parse_plan_line(line).is_some() {
            first_offset = Some(offset);
            break;
        }
        offset += line.len() + 1;
    }
    let Some(first_offset) = first_offset else {
        return (text, Vec::new());
    };
    let prefix = &text[..first_offset];
    let steps = text[first_offset..]
        .lines()
        .filter_map(parse_plan_line)
        .collect();
    (prefix, steps)
}

fn parse_plan_line(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let body = if let Some(rest) = trimmed.strip_prefix("- ") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("* ") {
        rest
    } else {
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let after_digits = &trimmed[digits..];
        after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))?
    };
    let body = body
        .strip_prefix("[ ] ")
        .or_else(|| body.strip_prefix("[x] "))
        .or_else(|| body.strip_prefix("[X] "))
        .unwrap_or(body)
        .trim();
    (!body.is_empty()).then(|| body.to_owned())
}
