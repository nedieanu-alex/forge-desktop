use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use forge_core::ProjectId;
use forge_core::ipc_workflow::{LOG_TAIL, Phase, RunNo, RunState, StepId, StepState, TriggerKind};
use futures_util::future::BoxFuture;
use tokio::sync::watch;

use crate::model::{Step, Workflow};
use crate::redact::cap_tail;

pub const HALTED: &str = "Forge stopped during the run; nothing was rolled back";
pub const STOPPED: &str = "stopped by a person";

pub trait LogSink: Send + Sync {
    fn append(&self, text: &str);
}

#[derive(Debug)]
pub struct TailSink {
    max: usize,
    text: Mutex<String>,
}

impl Default for TailSink {
    fn default() -> Self {
        TailSink::new(LOG_TAIL)
    }
}

impl TailSink {
    pub fn new(max: usize) -> Self {
        TailSink {
            max,
            text: Mutex::new(String::new()),
        }
    }

    pub fn text(&self) -> String {
        let text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        cap_tail(&text, self.max).to_owned()
    }
}

impl LogSink for TailSink {
    fn append(&self, text: &str) {
        let mut held = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        held.push_str(text);
        if held.len() > self.max.saturating_mul(2) {
            *held = cap_tail(&held, self.max).to_owned();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCtx {
    pub project: ProjectId,
    pub root: PathBuf,
    pub run: RunNo,
    pub trigger: TriggerKind,
    pub trigger_file: Option<PathBuf>,
    pub inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepResult {
    Passed { note: String },
    Failed { note: String },
    Stopped,
}

pub trait StepExec: Send + Sync {
    fn run<'a>(
        &'a self,
        step: &'a Step,
        ctx: &'a StepCtx,
        log: &'a dyn LogSink,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, StepResult>;
}

pub trait RunObserver: Send + Sync {
    fn step(&self, phase: Phase, idx: usize, id: &StepId, state: StepState, note: &str);
    fn sink(&self, phase: Phase, idx: usize) -> Arc<dyn LogSink>;
}

#[derive(Debug, Clone)]
pub struct RunSignals {
    pub stop: watch::Receiver<bool>,
    pub halt: watch::Receiver<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub state: RunState,
    pub failed_step: Option<StepId>,
    pub error: Option<String>,
}

enum Ended {
    Failed(String),
    Stopped,
}

fn flag(rx: &watch::Receiver<bool>) -> bool {
    *rx.borrow()
}

fn skip_all(obs: &dyn RunObserver, phase: Phase, steps: &[Step], from: usize) {
    for (idx, step) in steps.iter().enumerate().skip(from) {
        obs.step(phase, idx, &step.id, StepState::Skipped, "");
    }
}

pub async fn drive(
    wf: &Workflow,
    ctx: &StepCtx,
    exec: &dyn StepExec,
    obs: &dyn RunObserver,
    signals: RunSignals,
) -> RunOutcome {
    let mark = wf
        .rollback
        .as_ref()
        .and_then(|rollback| wf.steps.iter().position(|step| step.id == rollback.after));
    let mut last_started: Option<usize> = None;
    let mut ended: Option<(usize, Ended)> = None;
    for (idx, step) in wf.steps.iter().enumerate() {
        if flag(&signals.stop) || flag(&signals.halt) {
            skip_all(obs, Phase::Main, &wf.steps, idx);
            ended = Some((last_started.unwrap_or(idx), Ended::Stopped));
            break;
        }
        last_started = Some(idx);
        obs.step(Phase::Main, idx, &step.id, StepState::Running, "");
        let sink = obs.sink(Phase::Main, idx);
        let result = exec
            .run(step, ctx, sink.as_ref(), signals.stop.clone())
            .await;
        match result {
            StepResult::Passed { note } => {
                obs.step(Phase::Main, idx, &step.id, StepState::Passed, &note);
            }
            StepResult::Failed { note } => {
                obs.step(Phase::Main, idx, &step.id, StepState::Failed, &note);
                skip_all(obs, Phase::Main, &wf.steps, idx + 1);
                ended = Some((idx, Ended::Failed(note)));
                break;
            }
            StepResult::Stopped => {
                obs.step(Phase::Main, idx, &step.id, StepState::Stopped, "");
                skip_all(obs, Phase::Main, &wf.steps, idx + 1);
                ended = Some((idx, Ended::Stopped));
                break;
            }
        }
    }
    let rollback_steps = wf
        .rollback
        .as_ref()
        .map_or(&[][..], |rollback| rollback.steps.as_slice());
    let Some((at, why)) = ended else {
        skip_all(obs, Phase::Rollback, rollback_steps, 0);
        return RunOutcome {
            state: RunState::Passed,
            failed_step: None,
            error: None,
        };
    };
    let failed_step = wf.steps.get(at).map(|step| step.id.clone());
    let halted = flag(&signals.halt);
    let reached = matches!(why, Ended::Failed(_)) || last_started.is_some();
    let rolls_back = !halted && reached && mark.is_some_and(|mark| at >= mark);
    let main_error = match &why {
        Ended::Failed(note) => note.clone(),
        Ended::Stopped if halted => HALTED.to_owned(),
        Ended::Stopped => STOPPED.to_owned(),
    };
    let main_state = match why {
        Ended::Failed(_) => RunState::Failed,
        Ended::Stopped => RunState::Stopped,
    };
    if !rolls_back {
        skip_all(obs, Phase::Rollback, rollback_steps, 0);
        return RunOutcome {
            state: main_state,
            failed_step,
            error: Some(main_error),
        };
    }
    for (idx, step) in rollback_steps.iter().enumerate() {
        if flag(&signals.halt) {
            skip_all(obs, Phase::Rollback, rollback_steps, idx);
            return RunOutcome {
                state: RunState::Stopped,
                failed_step,
                error: Some(HALTED.to_owned()),
            };
        }
        obs.step(Phase::Rollback, idx, &step.id, StepState::Running, "");
        let sink = obs.sink(Phase::Rollback, idx);
        match exec
            .run(step, ctx, sink.as_ref(), signals.halt.clone())
            .await
        {
            StepResult::Passed { note } => {
                obs.step(Phase::Rollback, idx, &step.id, StepState::Passed, &note);
            }
            StepResult::Failed { note } => {
                obs.step(Phase::Rollback, idx, &step.id, StepState::Failed, &note);
                skip_all(obs, Phase::Rollback, rollback_steps, idx + 1);
                return RunOutcome {
                    state: RunState::Failed,
                    failed_step: Some(step.id.clone()),
                    error: Some(format!("rollback failed at {}: {note}", step.id)),
                };
            }
            StepResult::Stopped => {
                obs.step(Phase::Rollback, idx, &step.id, StepState::Stopped, "");
                skip_all(obs, Phase::Rollback, rollback_steps, idx + 1);
                return RunOutcome {
                    state: RunState::Stopped,
                    failed_step,
                    error: Some(HALTED.to_owned()),
                };
            }
        }
    }
    RunOutcome {
        state: RunState::RolledBack,
        failed_step,
        error: Some(main_error),
    }
}
