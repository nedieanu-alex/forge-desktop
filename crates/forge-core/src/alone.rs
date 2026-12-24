use serde::{Deserialize, Serialize};

use crate::engine::PlanUsage;
use crate::ipc_session::AssistantWork;
use crate::{SessionId, UnixMs};

pub const ALONE_CHANGED: &str = "assistant.alone";
pub const WAKE_PREFIX: &str = "[working alone]";
pub const CHECKS_MAX: u8 = 3;
pub const WAKES_MAX: u16 = 60;
pub const ASIDE_MAX: usize = 40;
pub const REPORT_CHARS: usize = 900;
pub const HERE_MS: UnixMs = 10 * 60_000;
pub const BACK_MS: UnixMs = 60 * 60_000;
pub const CARD_WAIT_MS: UnixMs = 2 * 60_000;
pub const RETRY_MS: UnixMs = 5 * 60_000;
pub const LIMIT_RETRY_MS: UnixMs = 30 * 60_000;
const RETRY_GROWS: UnixMs = 4;
const FAILED_START: u16 = 10;
const NO_LIMIT: u8 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAside {
    pub session: SessionId,
    pub title: String,
    pub what: String,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alone {
    pub since_ms: UnixMs,
    pub person_ms: UnixMs,
    pub stop_at: u8,
    pub held_until_ms: Option<UnixMs>,
    pub not_before_ms: UnixMs,
    pub restarted_ms: UnixMs,
    pub stopped: Vec<SessionId>,
    pub pauses: u16,
    pub checks: u8,
    pub wakes: u16,
    pub aside: Vec<SetAside>,
    pub more: u32,
    pub usage_from: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AloneEnd {
    Finished,
    PersonBack,
    Stopped,
    NothingLeft,
    GaveUp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AloneReport {
    pub since_ms: UnixMs,
    pub ended_ms: UnixMs,
    pub end: AloneEnd,
    pub words: String,
    pub work: Vec<AssistantWork>,
    pub aside: Vec<SetAside>,
    #[serde(default)]
    pub more: u32,
    pub usage_from: Option<u8>,
    pub usage_to: Option<u8>,
    pub pauses: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    pub percent: u8,
    pub resets_at_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AloneFacts {
    pub now: UnixMs,
    pub he_runs: bool,
    pub others_run: bool,
    pub news: bool,
    pub failed: bool,
    pub limit_hit: bool,
    pub used: Option<Used>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    News,
    Check,
    Resume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AloneStep {
    Wait,
    Hold { until_ms: UnixMs },
    Later { until_ms: UnixMs },
    Wake(Wake),
    End(AloneEnd),
}

impl Alone {
    pub fn new(now: UnixMs, stop_at: u8, usage_from: Option<u8>) -> Self {
        Alone {
            since_ms: now,
            person_ms: now,
            stop_at,
            usage_from,
            ..Alone::default()
        }
    }

    pub fn person_is_here(&self, now: UnixMs) -> bool {
        now - self.person_ms < HERE_MS
    }

    pub fn person_came_back(&self, now: UnixMs) -> bool {
        now - self.person_ms >= BACK_MS
    }

    pub fn put_aside(&mut self, one: SetAside) -> bool {
        let known = self
            .aside
            .iter()
            .any(|old| old.session == one.session && old.what == one.what);
        if known {
            return false;
        }
        if self.aside.len() >= ASIDE_MAX {
            self.more = self.more.saturating_add(1);
            return false;
        }
        self.aside.push(one);
        true
    }

    fn over(&self, facts: &AloneFacts) -> Option<AloneStep> {
        let now = facts.now;
        let used = facts.used.filter(|used| {
            self.stop_at < NO_LIMIT
                && used.percent >= self.stop_at
                && used.resets_at_ms.is_none_or(|at| at > now)
        })?;
        Some(AloneStep::Hold {
            until_ms: used.resets_at_ms.unwrap_or(now + LIMIT_RETRY_MS),
        })
    }

    pub fn next(&self, facts: &AloneFacts) -> AloneStep {
        let now = facts.now;
        let worn_out = self.wakes >= WAKES_MAX;
        if let Some(until) = self.held_until_ms {
            if now < until.max(self.not_before_ms) {
                return AloneStep::Wait;
            }
            if worn_out {
                return AloneStep::End(AloneEnd::GaveUp);
            }
            return self.over(facts).unwrap_or(AloneStep::Wake(Wake::Resume));
        }
        if let Some(hold) = self.over(facts) {
            return hold;
        }
        if facts.he_runs || now < self.not_before_ms {
            return AloneStep::Wait;
        }
        if worn_out {
            return AloneStep::End(AloneEnd::GaveUp);
        }
        if facts.limit_hit && self.not_before_ms == 0 {
            let reset = facts.used.and_then(|used| used.resets_at_ms);
            return AloneStep::Hold {
                until_ms: reset.filter(|at| *at > now).unwrap_or(now + LIMIT_RETRY_MS),
            };
        }
        if facts.failed {
            if self.checks >= CHECKS_MAX {
                return AloneStep::End(AloneEnd::GaveUp);
            }
            if self.not_before_ms == 0 {
                return AloneStep::Later {
                    until_ms: now + RETRY_MS * RETRY_GROWS.pow(u32::from(self.checks)),
                };
            }
        }
        if facts.news {
            return AloneStep::Wake(Wake::News);
        }
        if facts.others_run {
            return AloneStep::Wait;
        }
        if self.checks >= CHECKS_MAX {
            return AloneStep::End(AloneEnd::NothingLeft);
        }
        AloneStep::Wake(Wake::Check)
    }

    pub fn could_not_start(&mut self, now: UnixMs) {
        self.wakes = self.wakes.saturating_add(FAILED_START);
        self.not_before_ms = now + RETRY_MS;
    }

    pub fn woke(&mut self, wake: Wake, after_failure: bool) {
        self.wakes = self.wakes.saturating_add(1);
        self.not_before_ms = 0;
        match wake {
            Wake::News if !after_failure => self.checks = 0,
            Wake::News | Wake::Check => self.checks = self.checks.saturating_add(1),
            Wake::Resume => {
                self.held_until_ms = None;
                self.stopped.clear();
            }
        }
    }
}

pub fn wake_text(prompt: &str) -> Option<&str> {
    prompt.strip_prefix(WAKE_PREFIX).map(str::trim_start)
}

pub fn five_hours(usage: &PlanUsage, now: UnixMs) -> Option<Used> {
    usage
        .windows
        .iter()
        .filter(|window| matches!(window.name.as_str(), "five_hour" | "5h"))
        .filter(|window| window.resets_at_ms.is_none_or(|at| at > now))
        .filter_map(|window| {
            Some(Used {
                percent: window.used_percent?,
                resets_at_ms: window.resets_at_ms,
            })
        })
        .max_by_key(|used| used.percent)
}
