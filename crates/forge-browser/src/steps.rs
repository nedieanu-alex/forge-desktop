//! Bounded browser step log. Steps are small durable facts; frames and network payloads never
//! enter this log.

use std::collections::VecDeque;

use forge_core::browser::{BrowserStep, StepOutcome, TabId};
use forge_core::{SessionId, now_ms};

const STEP_CAP: usize = 1_000;

#[derive(Debug, Default)]
pub(crate) struct StepLog {
    entries: VecDeque<BrowserStep>,
    next_seq: u64,
}

impl StepLog {
    pub(crate) fn record(
        &mut self,
        session: SessionId,
        tab: TabId,
        tool: impl Into<String>,
        what: impl Into<String>,
        outcome: StepOutcome,
    ) -> BrowserStep {
        self.next_seq = self.next_seq.saturating_add(1);
        let step = BrowserStep {
            seq: self.next_seq,
            at_ms: now_ms(),
            session,
            tab,
            tool: tool.into(),
            what: what.into(),
            outcome,
        };
        self.entries.push_back(step.clone());
        while self.entries.len() > STEP_CAP {
            self.entries.pop_front();
        }
        step
    }

    /// The last `count` steps, oldest first.
    pub(crate) fn tail(&self, count: usize) -> Vec<BrowserStep> {
        self.entries
            .iter()
            .rev()
            .take(count)
            .rev()
            .cloned()
            .collect()
    }
}
