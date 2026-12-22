use serde::{Deserialize, Serialize};

use crate::ipc_session::TranscriptTurn;
use crate::{SessionId, UnixMs};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Done,
    Now,
    #[default]
    Next,
}

impl StepState {
    pub fn word(self) -> &'static str {
        match self {
            StepState::Done => "done",
            StepState::Now => "now",
            StepState::Next => "next",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    #[serde(default)]
    pub state: StepState,
}

impl Step {
    pub fn parse(line: &str) -> Step {
        let trimmed = line.trim();
        for state in [StepState::Done, StepState::Now, StepState::Next] {
            let word = state.word();
            if let Some(head) = trimmed.get(..word.len())
                && head.eq_ignore_ascii_case(word)
                && let Some(text) = trimmed[word.len()..].strip_prefix(':')
            {
                return Step {
                    text: text.trim().to_owned(),
                    state,
                };
            }
        }
        Step {
            text: trimmed.to_owned(),
            state: StepState::Next,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    pub goal: String,
    pub phase: String,
    #[serde(default)]
    pub phase_reason: Option<String>,
    pub next: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub questions: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub tried: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerView {
    pub session: SessionId,
    pub rev: u64,
    pub updated_ms: UnixMs,
    pub ledger: Ledger,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerPatch {
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub add_decisions: Vec<String>,
    #[serde(default)]
    pub add_questions: Vec<String>,
    #[serde(default)]
    pub resolve_questions: Vec<u32>,
    #[serde(default)]
    pub files: Option<Vec<String>>,
    #[serde(default)]
    pub add_tried: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Step>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub step_done: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerLimits;

impl LedgerLimits {
    pub const GOAL: usize = 300;
    pub const PHASE: usize = 40;
    pub const REASON: usize = 200;
    pub const NEXT: usize = 300;
    pub const ITEM: usize = 200;
    pub const DECISIONS: usize = 30;
    pub const QUESTIONS: usize = 20;
    pub const FILES: usize = 30;
    pub const TRIED: usize = 20;
    pub const STEPS: usize = 12;
    pub const STEP: usize = 120;
    pub const NOTE: usize = 300;
    pub const RESULT: usize = 160;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LedgerError {
    #[error("a phase change needs a reason")]
    PhaseNeedsReason,
    #[error("no open question #{0}")]
    QuestionNotFound(u32),
    #[error("{field} is at most {max} characters")]
    TooLong { field: &'static str, max: usize },
    #[error("at most {max} steps")]
    TooManySteps { max: usize },
    #[error("only one step can be now")]
    TwoNow,
    #[error("no step #{0}")]
    StepNotFound(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "seed", rename_all = "snake_case")]
pub enum SeedKind {
    Handoff { from: SessionId, title: String },
    Fork { from: SessionId },
    Compact { epoch_turn: u32 },
}

const SEED_MAX_BYTES: usize = 6_000;
const LINE_MAX_BYTES: usize = 160;
const SEED_TURNS: usize = 3;
const SEED_BRIEF_BYTES: usize = 1_500;
const SEED_FILES_BYTES: usize = 600;
const SEED_TITLE_CHARS: usize = 80;
const SEED_PROMPT_CHARS: usize = 200;
const SEED_ANSWER_CHARS: usize = 300;
const NOT_SET: &str = "(not set)";

fn one_line(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut_chars(text: &str, max: usize) -> String {
    let line = one_line(text);
    if line.chars().count() <= max {
        return line;
    }
    let keep: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}\u{2026}", keep.trim_end())
}

fn cut_marked(text: &str, max: usize) -> String {
    let line = one_line(text);
    if line.chars().count() <= max {
        return line;
    }
    let keep: String = line.chars().take(max).collect();
    format!("{}\u{2026} (cut)", keep.trim_end())
}

fn cut_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max.saturating_sub('\u{2026}'.len_utf8());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", &text[..end])
}

fn checked(text: &str, field: &'static str, max: usize) -> Result<String, LedgerError> {
    let line = one_line(text);
    if line.chars().count() > max {
        return Err(LedgerError::TooLong { field, max });
    }
    Ok(line)
}

fn clamp_list(list: &mut Vec<String>, cap: usize) -> u32 {
    for item in list.iter_mut() {
        *item = cut_chars(item, LedgerLimits::ITEM);
    }
    list.retain(|item| !item.is_empty());
    let extra = list.len().saturating_sub(cap);
    list.drain(..extra);
    u32::try_from(extra).unwrap_or(u32::MAX)
}

fn add_bounded(
    list: &mut Vec<String>,
    items: &[String],
    field: &'static str,
    cap: usize,
) -> Result<u32, LedgerError> {
    for item in items {
        let line = checked(item, field, LedgerLimits::ITEM)?;
        if !line.is_empty() {
            list.push(line);
        }
    }
    Ok(clamp_list(list, cap))
}

impl Ledger {
    pub fn apply(&mut self, patch: &LedgerPatch) -> Result<u32, LedgerError> {
        let mut next = self.clone();
        let dropped = next.apply_in_place(patch)?;
        *self = next;
        Ok(dropped)
    }

    fn apply_in_place(&mut self, patch: &LedgerPatch) -> Result<u32, LedgerError> {
        let mut dropped = 0;
        if let Some(goal) = &patch.goal {
            self.goal = checked(goal, "goal", LedgerLimits::GOAL)?;
        }
        if let Some(next) = &patch.next {
            self.next = checked(next, "next", LedgerLimits::NEXT)?;
        }
        let reason = match &patch.reason {
            Some(reason) => Some(checked(reason, "reason", LedgerLimits::REASON)?),
            None => None,
        }
        .filter(|reason| !reason.is_empty());
        match &patch.phase {
            Some(phase) => {
                let phase = checked(phase, "phase", LedgerLimits::PHASE)?;
                if phase != self.phase {
                    if !self.phase.is_empty() && reason.is_none() {
                        return Err(LedgerError::PhaseNeedsReason);
                    }
                    self.phase = phase;
                    self.phase_reason = reason;
                } else if reason.is_some() {
                    self.phase_reason = reason;
                }
            }
            None => {
                if reason.is_some() {
                    self.phase_reason = reason;
                }
            }
        }
        let mut resolved = patch.resolve_questions.clone();
        resolved.sort_unstable();
        resolved.dedup();
        for number in &resolved {
            let found = usize::try_from(*number)
                .ok()
                .is_some_and(|n| n >= 1 && n <= self.questions.len());
            if !found {
                return Err(LedgerError::QuestionNotFound(*number));
            }
        }
        for number in resolved.iter().rev() {
            if let Ok(index) = usize::try_from(*number) {
                self.questions.remove(index - 1);
            }
        }
        dropped += add_bounded(
            &mut self.decisions,
            &patch.add_decisions,
            "decision",
            LedgerLimits::DECISIONS,
        )?;
        dropped += add_bounded(
            &mut self.questions,
            &patch.add_questions,
            "question",
            LedgerLimits::QUESTIONS,
        )?;
        if let Some(files) = &patch.files {
            let mut list = Vec::new();
            dropped += add_bounded(&mut list, files, "file", LedgerLimits::FILES)?;
            self.files = list;
        }
        dropped += add_bounded(
            &mut self.tried,
            &patch.add_tried,
            "tried",
            LedgerLimits::TRIED,
        )?;
        if let Some(steps) = &patch.steps {
            self.steps = checked_steps(steps)?;
        }
        self.finish_steps(&patch.step_done)?;
        if let Some(note) = &patch.note {
            self.note = checked(note, "note", LedgerLimits::NOTE)?;
        }
        if let Some(result) = &patch.result {
            self.result = checked(result, "result", LedgerLimits::RESULT)?;
        }
        Ok(dropped)
    }

    fn finish_steps(&mut self, numbers: &[u32]) -> Result<(), LedgerError> {
        if numbers.is_empty() {
            return Ok(());
        }
        for number in numbers {
            let step = usize::try_from(*number)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|index| self.steps.get_mut(index))
                .ok_or(LedgerError::StepNotFound(*number))?;
            step.state = StepState::Done;
        }
        if self.steps.iter().all(|step| step.state != StepState::Now)
            && let Some(open) = self
                .steps
                .iter_mut()
                .find(|step| step.state == StepState::Next)
        {
            open.state = StepState::Now;
        }
        Ok(())
    }

    pub fn progress(&self) -> (u8, u8) {
        let count = |n: usize| u8::try_from(n).unwrap_or(u8::MAX);
        let done = self
            .steps
            .iter()
            .filter(|step| step.state == StepState::Done)
            .count();
        (count(done), count(self.steps.len()))
    }

    pub fn current_step(&self) -> Option<&str> {
        self.steps
            .iter()
            .find(|step| step.state == StepState::Now)
            .map(|step| step.text.as_str())
            .or_else(|| Some(self.next.as_str()).filter(|next| !next.is_empty()))
    }

    pub fn clamp(&mut self) {
        self.goal = cut_chars(&self.goal, LedgerLimits::GOAL);
        self.phase = cut_chars(&self.phase, LedgerLimits::PHASE);
        self.next = cut_chars(&self.next, LedgerLimits::NEXT);
        self.phase_reason = self
            .phase_reason
            .as_deref()
            .map(|r| cut_chars(r, LedgerLimits::REASON))
            .filter(|r| !r.is_empty());
        clamp_list(&mut self.decisions, LedgerLimits::DECISIONS);
        clamp_list(&mut self.questions, LedgerLimits::QUESTIONS);
        clamp_list(&mut self.files, LedgerLimits::FILES);
        clamp_list(&mut self.tried, LedgerLimits::TRIED);
        let mut now = false;
        for step in &mut self.steps {
            step.text = cut_chars(&step.text, LedgerLimits::STEP);
            if step.state == StepState::Now && std::mem::replace(&mut now, true) {
                step.state = StepState::Next;
            }
        }
        self.steps.retain(|step| !step.text.is_empty());
        self.steps.truncate(LedgerLimits::STEPS);
        self.note = cut_chars(&self.note, LedgerLimits::NOTE);
        self.result = cut_chars(&self.result, LedgerLimits::RESULT);
    }
}

fn checked_steps(steps: &[Step]) -> Result<Vec<Step>, LedgerError> {
    let mut out = Vec::new();
    for step in steps {
        let text = checked(&step.text, "step", LedgerLimits::STEP)?;
        if !text.is_empty() {
            out.push(Step {
                text,
                state: step.state,
            });
        }
    }
    if out.len() > LedgerLimits::STEPS {
        return Err(LedgerError::TooManySteps {
            max: LedgerLimits::STEPS,
        });
    }
    if out
        .iter()
        .filter(|step| step.state == StepState::Now)
        .count()
        > 1
    {
        return Err(LedgerError::TwoNow);
    }
    Ok(out)
}

fn step_line(number: usize, step: &Step) -> String {
    format!("  {number}. {} \u{b7} {}", step.state.word(), step.text)
}

fn or_not_set(text: &str) -> &str {
    if text.is_empty() { NOT_SET } else { text }
}

fn ago(now_ms: UnixMs, then_ms: UnixMs) -> String {
    let seconds = now_ms.saturating_sub(then_ms).max(0) / 1_000;
    match seconds {
        0..=59 => "just now".to_string(),
        60..=3_599 => format!("{}m ago", seconds / 60),
        3_600..=86_399 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

fn clamped(view: &LedgerView) -> Ledger {
    let mut ledger = view.ledger.clone();
    ledger.clamp();
    ledger
}

pub fn render_ledger(view: &LedgerView, now_ms: UnixMs) -> String {
    let ledger = clamped(view);
    let mut out = format!(
        "ledger \u{b7} session #{} \u{b7} rev {} \u{b7} updated {}\ngoal: {}\n",
        view.session.0,
        view.rev,
        ago(now_ms, view.updated_ms),
        or_not_set(&ledger.goal),
    );
    out.push_str(&format!("phase: {}", or_not_set(&ledger.phase)));
    if let Some(reason) = &ledger.phase_reason {
        out.push_str(&format!(" (\"{reason}\")"));
    }
    out.push_str(&format!("\nnext: {}\n", or_not_set(&ledger.next)));
    if !ledger.steps.is_empty() {
        out.push_str("steps:\n");
        for (index, step) in ledger.steps.iter().enumerate() {
            out.push_str(&step_line(index + 1, step));
            out.push('\n');
        }
    }
    for (title, text) in [("note", &ledger.note), ("result", &ledger.result)] {
        if !text.is_empty() {
            out.push_str(&format!("{title}: {text}\n"));
        }
    }
    for (title, items) in [
        ("decisions", &ledger.decisions),
        ("questions", &ledger.questions),
    ] {
        if !items.is_empty() {
            out.push_str(&format!("{title}:\n"));
            for (index, item) in items.iter().enumerate() {
                out.push_str(&format!("  {}. {item}\n", index + 1));
            }
        }
    }
    if !ledger.files.is_empty() {
        out.push_str(&format!("files: {}\n", ledger.files.join(", ")));
    }
    if !ledger.tried.is_empty() {
        out.push_str("tried:\n");
        for (index, item) in ledger.tried.iter().enumerate() {
            out.push_str(&format!("  {}. {item}\n", index + 1));
        }
    }
    out.truncate(out.trim_end().len());
    out
}

pub fn ledger_line(view: &LedgerView) -> String {
    let ledger = clamped(view);
    let line = format!(
        "ledger rev {} \u{b7} {} \u{b7} next: {}",
        view.rev,
        or_not_set(&ledger.phase),
        or_not_set(&ledger.next),
    );
    cut_bytes(&line, LINE_MAX_BYTES)
}

fn seed_header(kind: &SeedKind) -> String {
    match kind {
        SeedKind::Handoff { from, title } => format!(
            "[forge] hand-off from session #{} \"{}\". You start fresh; this is what it knew.",
            from.0,
            cut_chars(title, SEED_TITLE_CHARS),
        ),
        SeedKind::Fork { from } => format!(
            "[forge] this session is a fork of session #{}. You start fresh; this is what it knew.",
            from.0,
        ),
        SeedKind::Compact { epoch_turn } => format!(
            "[forge] this session was compacted: the engine conversation restarted at turn {epoch_turn}.",
        ),
    }
}

fn seed_footer(kind: &SeedKind) -> String {
    let keep = "Keep this ledger current with session.ledger.patch.";
    match kind {
        SeedKind::Handoff { from, .. } | SeedKind::Fork { from } => format!(
            "{keep} Read session #{0} only if this is not enough: forge_read(\"session.transcript\", {{\"session\": {0}}}).",
            from.0,
        ),
        SeedKind::Compact { .. } => keep.to_string(),
    }
}

struct Budget(usize);

impl Budget {
    fn take(&mut self, line: &str) -> bool {
        let cost = line.len() + 1;
        if cost > self.0 {
            return false;
        }
        self.0 -= cost;
        true
    }
}

fn fit_section(budget: &mut Budget, out: &mut Vec<String>, title: &str, items: Vec<String>) {
    if items.is_empty() || !budget.take(title) {
        return;
    }
    out.push(title.to_string());
    let total = items.len();
    let mut shown = 0;
    for item in items {
        if !budget.take(&item) {
            break;
        }
        out.push(item);
        shown += 1;
    }
    if shown < total {
        out.push(format!("- ({} more cut)", total - shown));
    }
}

pub fn seed_text(
    kind: &SeedKind,
    ledger: Option<&LedgerView>,
    last_turns: &[TranscriptTurn],
    brief: Option<&str>,
) -> String {
    let header = seed_header(kind);
    let footer = seed_footer(kind);
    let brief_line = brief
        .map(|b| cut_bytes(&one_line(b), SEED_BRIEF_BYTES))
        .filter(|b| !b.is_empty())
        .map(|b| format!("brief: {b}"));
    let mut core = Vec::new();
    let mut decisions = Vec::new();
    let mut questions = Vec::new();
    let mut files = Vec::new();
    let mut steps = Vec::new();
    match ledger {
        Some(view) => {
            let ledger = clamped(view);
            core.push(format!("ledger rev {}", view.rev));
            core.push(format!("goal: {}", or_not_set(&ledger.goal)));
            core.push(format!("phase: {}", or_not_set(&ledger.phase)));
            core.push(format!("next: {}", or_not_set(&ledger.next)));
            if !ledger.note.is_empty() {
                core.push(format!("note: {}", ledger.note));
            }
            steps = ledger
                .steps
                .iter()
                .enumerate()
                .map(|(index, step)| step_line(index + 1, step))
                .collect();
            decisions = ledger.decisions.iter().map(|d| format!("- {d}")).collect();
            questions = ledger.questions.iter().map(|q| format!("- {q}")).collect();
            if !ledger.files.is_empty() {
                let line = format!("files: {}", ledger.files.join(", "));
                files.push(cut_bytes(&line, SEED_FILES_BYTES));
            }
        }
        None => core
            .push("no ledger was kept; the brief and the last turns are all there is".to_string()),
    }
    let turns: Vec<String> = last_turns
        .iter()
        .skip(last_turns.len().saturating_sub(SEED_TURNS))
        .map(|turn| {
            format!(
                "- turn {} \u{b7} you: {} \u{b7} answer: {}",
                turn.n,
                cut_marked(&turn.prompt, SEED_PROMPT_CHARS),
                cut_marked(&turn.answer, SEED_ANSWER_CHARS),
            )
        })
        .collect();
    let mut budget = Budget(SEED_MAX_BYTES);
    budget.take(&header);
    for line in core.iter().chain(brief_line.iter()).chain([&footer]) {
        budget.take(line);
    }
    let mut lines = vec![header];
    lines.extend(core);
    fit_section(&mut budget, &mut lines, "steps:", steps);
    fit_section(&mut budget, &mut lines, "decisions:", decisions);
    fit_section(&mut budget, &mut lines, "questions:", questions);
    lines.extend(files.into_iter().filter(|f| budget.take(f)));
    fit_section(&mut budget, &mut lines, "last turns:", turns);
    lines.extend(brief_line);
    lines.push(footer);
    cut_bytes(&lines.join("\n"), SEED_MAX_BYTES)
}
