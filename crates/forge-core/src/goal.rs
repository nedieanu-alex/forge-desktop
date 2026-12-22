use serde::{Deserialize, Serialize};

use crate::SessionId;
use crate::engine::{EngineErrorKind, TurnEnd};

pub const GOAL_CAP: u32 = 20;
pub const GOAL_TEXT_CHARS: usize = 2_000;
pub const GOAL_CHECK_PREFIX: &str = "[goal check]";
pub const MET_MARK: &str = "GOAL MET:";

pub const GOAL_SET: &str = "goal.set";
pub const GOAL_CHECKED: &str = "goal.checked";
pub const GOAL_MET: &str = "goal.met";
pub const GOAL_PAUSED: &str = "goal.paused";
pub const GOAL_CLEARED: &str = "goal.cleared";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalState {
    Running,
    Paused,
    Met,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub text: String,
    pub state: GoalState,
    pub checks: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GoalError {
    #[error("a goal needs some text")]
    Empty,
    #[error("a goal is at most {GOAL_TEXT_CHARS} characters")]
    TooLong,
    #[error("this session has no goal; set one first")]
    NoGoal,
    #[error("the goal is not paused")]
    NotPaused,
    #[error("the goal is already met; clear it or set a new one")]
    AlreadyMet,
}

pub fn goal_key(session: SessionId) -> String {
    format!("goal:{}", session.0)
}

impl Goal {
    pub fn new(text: &str) -> Result<Goal, GoalError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(GoalError::Empty);
        }
        if text.chars().count() > GOAL_TEXT_CHARS {
            return Err(GoalError::TooLong);
        }
        Ok(Goal {
            text: text.to_owned(),
            state: GoalState::Running,
            checks: 0,
            reason: None,
        })
    }

    pub fn pause(&mut self, reason: impl Into<String>) {
        self.state = GoalState::Paused;
        self.reason = Some(reason.into());
    }

    pub fn resume(&mut self) -> Result<(), GoalError> {
        match self.state {
            GoalState::Paused => {
                self.state = GoalState::Running;
                self.reason = None;
                if self.checks >= GOAL_CAP {
                    self.checks = 0;
                }
                Ok(())
            }
            GoalState::Running => Err(GoalError::NotPaused),
            GoalState::Met => Err(GoalError::AlreadyMet),
        }
    }

    pub fn status_text(&self) -> String {
        match self.state {
            GoalState::Running if self.reason.is_some() => {
                format!("waiting: {}", self.reason.as_deref().unwrap_or_default())
            }
            GoalState::Running if self.checks == 0 => "running".to_owned(),
            GoalState::Running => format!("check {} of {GOAL_CAP}", self.checks),
            GoalState::Paused => format!("paused: {}", self.reason.as_deref().unwrap_or("stopped")),
            GoalState::Met => "met".to_owned(),
        }
    }
}

pub fn check_prompt(goal: &str) -> String {
    format!(
        "{GOAL_CHECK_PREFIX} Goal: {goal}\nIf this goal is fully met, reply with a line that starts with {MET_MARK} and the evidence. If it is not, keep working on it."
    )
}

pub fn check_text(prompt: &str) -> Option<&str> {
    let rest = prompt.strip_prefix(GOAL_CHECK_PREFIX)?.trim_start();
    let rest = rest.strip_prefix("Goal:")?.trim_start();
    Some(
        rest.split("\nIf this goal is fully met")
            .next()
            .unwrap_or(rest),
    )
}

pub fn reply_meets_goal(reply: &str) -> bool {
    reply
        .lines()
        .any(|line| line.trim_start().starts_with(MET_MARK))
}

pub fn pause_reason(end: &TurnEnd) -> Option<&'static str> {
    match end {
        TurnEnd::Completed { .. } => None,
        TurnEnd::Interrupted => Some("you stopped the session"),
        TurnEnd::TimedOut { .. } => Some("the engine stopped answering"),
        TurnEnd::Failed { kind } => Some(match kind {
            EngineErrorKind::RateLimited => "the engine hit a usage limit",
            EngineErrorKind::Interrupted => "you stopped the session",
            EngineErrorKind::Auth => "the engine needs you to sign in",
            _ => "the engine reported an error",
        }),
    }
}

pub fn cap_reason() -> String {
    format!("paused after {GOAL_CAP} checks")
}
