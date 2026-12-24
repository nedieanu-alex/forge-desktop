use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use forge_auto::model::Workflow;
use forge_auto::redact::{Redactor, cap_head};
use forge_auto::runner::{LogSink, RunObserver, RunSignals, StepCtx, TailSink, drive};
use forge_core::ipc_workflow::{
    Phase, RUNS_KEPT, RunNo, RunState, StepId, StepState, TriggerKind, WfBy, WorkflowId,
    WorkflowRefusal,
};
use forge_core::surface::workflows::{
    WORKFLOW_GATE_WAITING, WORKFLOW_RUN_FINISHED, WORKFLOW_RUN_STARTED, WORKFLOW_RUN_STEP,
};
use forge_core::{NewEvent, SessionId, Topic, UnixMs, now_ms};
use forge_store::{
    NewRun, NewStep, RunRowId, RunUpdate, StepRowId, StepUpdate, Store, StoreError, WorkflowRecord,
};
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};

use crate::hub::blocking;
use crate::server::Shared;

pub const RESTART_REASON: &str = "Forge stopped during the run; nothing was rolled back";

const SLOTS: usize = 4;
const NOTE_MAX: usize = 600;
const PAYLOAD_MAX: usize = 64 * 1024;
const CANCEL_WAIT: Duration = Duration::from_secs(30);
const LOG_FLUSH_MS: i64 = 1_000;

pub(crate) struct GateDecision {
    pub(crate) pass: bool,
    pub(crate) by: WfBy,
}

pub(crate) struct GateSlot {
    pub(crate) step: StepId,
    pub(crate) decide: oneshot::Sender<GateDecision>,
}

pub(crate) struct ActiveRun {
    pub(crate) cancel: watch::Sender<bool>,
    halt: watch::Sender<bool>,
    run: RunNo,
    pub(crate) gate: Option<GateSlot>,
    done: watch::Receiver<bool>,
}

pub(crate) struct WorkflowRuns {
    pub(crate) active: Mutex<HashMap<WorkflowId, ActiveRun>>,
    pub(crate) slots: Arc<Semaphore>,
    stopping: AtomicBool,
}

impl WorkflowRuns {
    pub(crate) fn running_count(&self) -> usize {
        lock(&self.active).len()
    }
}

impl Default for WorkflowRuns {
    fn default() -> Self {
        WorkflowRuns {
            active: Mutex::new(HashMap::new()),
            slots: Arc::new(Semaphore::new(SLOTS)),
            stopping: AtomicBool::new(false),
        }
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct RunStart {
    pub row: WorkflowRecord,
    pub wf: forge_auto::model::Workflow,
    pub trigger: TriggerKind,
    pub note: String,
    pub by: WfBy,
    pub inputs: BTreeMap<String, String>,
    pub payload: Option<Vec<u8>>,
}

pub(crate) enum Write {
    Step(StepRowId, StepUpdate),
    Log(StepRowId, String),
    Run(RunUpdate),
    Event(&'static str, serde_json::Value),
    Flush(oneshot::Sender<()>),
}

pub(crate) struct RunSink {
    row: Option<StepRowId>,
    tail: TailSink,
    redact: Arc<Mutex<Redactor>>,
    writes: mpsc::UnboundedSender<Write>,
    flushed: Mutex<UnixMs>,
}

impl RunSink {
    pub(crate) fn text(&self) -> String {
        self.tail.text()
    }

    fn flush(&self) {
        if let Some(row) = self.row {
            *lock(&self.flushed) = now_ms();
            let _ = self.writes.send(Write::Log(row, self.tail.text()));
        }
    }
}

impl LogSink for RunSink {
    fn append(&self, text: &str) {
        let clean = lock(&self.redact).apply(text);
        self.tail.append(&clean);
        let due = now_ms().saturating_sub(*lock(&self.flushed)) >= LOG_FLUSH_MS;
        if due {
            self.flush();
        }
    }
}

pub(crate) struct RunCore {
    pub(crate) shared: Arc<Shared>,
    pub(crate) row: WorkflowRecord,
    pub(crate) wf: Workflow,
    pub(crate) run: RunNo,
    pub(crate) root: PathBuf,
    pub(crate) steps: HashMap<(Phase, usize), StepRowId>,
    pub(crate) sinks: Mutex<HashMap<(Phase, usize), Arc<RunSink>>>,
    pub(crate) writes: mpsc::UnboundedSender<Write>,
    pub(crate) redact: Arc<Mutex<Redactor>>,
    pub(crate) session: tokio::sync::Mutex<Option<SessionId>>,
    pub(crate) gate_passed: AtomicBool,
    pub(crate) left: Mutex<Option<String>>,
    pub(crate) payload: Option<String>,
    pub(crate) permit: Mutex<Option<OwnedSemaphorePermit>>,
}

impl RunCore {
    pub(crate) fn redacted(&self, text: &str) -> String {
        lock(&self.redact).apply(text)
    }

    pub(crate) fn position(&self, id: &StepId) -> Option<(Phase, usize)> {
        if let Some(idx) = self.wf.steps.iter().position(|step| step.id == *id) {
            return Some((Phase::Main, idx));
        }
        self.wf
            .rollback
            .as_ref()
            .and_then(|rollback| rollback.steps.iter().position(|step| step.id == *id))
            .map(|idx| (Phase::Rollback, idx))
    }

    pub(crate) fn write(&self, write: Write) {
        let _ = self.writes.send(write);
    }

    pub(crate) fn event(&self, kind: &'static str, mut payload: serde_json::Value) {
        if let Some(map) = payload.as_object_mut() {
            map.insert("project".into(), json!(self.row.project.0));
            map.insert("workflow".into(), json!(self.row.slug.as_str()));
            map.insert("run".into(), json!(self.run.0));
        }
        self.write(Write::Event(kind, payload));
    }

    pub(crate) fn step_row(&self, id: &StepId) -> Option<StepRowId> {
        self.position(id)
            .and_then(|at| self.steps.get(&at).copied())
    }

    pub(crate) fn tails_before(&self, id: &StepId) -> Vec<(StepId, String)> {
        let Some((Phase::Main, upto)) = self.position(id) else {
            return Vec::new();
        };
        let sinks = lock(&self.sinks);
        self.wf
            .steps
            .iter()
            .enumerate()
            .take(upto)
            .filter_map(|(idx, step)| {
                let text = sinks.get(&(Phase::Main, idx))?.text();
                (!text.trim().is_empty()).then(|| (step.id.clone(), text))
            })
            .collect()
    }
}

impl RunObserver for RunCore {
    fn step(&self, phase: Phase, idx: usize, id: &StepId, state: StepState, note: &str) {
        let finished = !matches!(
            state,
            StepState::Pending | StepState::Running | StepState::Waiting
        );
        let now = now_ms();
        let clean = cap_head(&self.redacted(note), NOTE_MAX).to_owned();
        if let Some(row) = self.steps.get(&(phase, idx)).copied() {
            self.write(Write::Step(
                row,
                StepUpdate {
                    state: Some(state),
                    note: (!clean.is_empty() || finished).then_some(clean),
                    decided_by: None,
                    started_ms: (state == StepState::Running).then_some(now),
                    finished_ms: finished.then_some(now),
                },
            ));
        }
        if finished && let Some(sink) = lock(&self.sinks).get(&(phase, idx)) {
            sink.flush();
        }
        self.event(
            WORKFLOW_RUN_STEP,
            json!({"phase": phase.as_str(), "step": id.as_str(), "state": state.as_str()}),
        );
    }

    fn sink(&self, phase: Phase, idx: usize) -> Arc<dyn LogSink> {
        let mut sinks = lock(&self.sinks);
        let sink = sinks.entry((phase, idx)).or_insert_with(|| {
            Arc::new(RunSink {
                row: self.steps.get(&(phase, idx)).copied(),
                tail: TailSink::default(),
                redact: Arc::clone(&self.redact),
                writes: self.writes.clone(),
                flushed: Mutex::new(0),
            })
        });
        Arc::clone(sink) as Arc<dyn LogSink>
    }
}

fn safe_input(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn unavailable(reason: impl Into<String>) -> WorkflowRefusal {
    WorkflowRefusal::Unavailable {
        reason: reason.into(),
    }
}

async fn writer(
    shared: Arc<Shared>,
    run_row: RunRowId,
    topic: Topic,
    mut rx: mpsc::UnboundedReceiver<Write>,
) {
    while let Some(write) = rx.recv().await {
        let saved = match write {
            Write::Step(row, update) => {
                blocking(&shared.store, move |s| {
                    s.update_step(row, &update).map(|_| ())
                })
                .await
            }
            Write::Log(row, text) => {
                blocking(&shared.store, move |s| {
                    s.set_step_log(row, &text).map(|_| ())
                })
                .await
            }
            Write::Run(update) => {
                blocking(&shared.store, move |s| {
                    s.update_run(run_row, &update).map(|_| ())
                })
                .await
            }
            Write::Event(kind, payload) => shared
                .hub
                .publish(NewEvent {
                    topic: topic.clone(),
                    kind: kind.to_owned(),
                    payload,
                })
                .await
                .map(|_| ()),
            Write::Flush(done) => {
                let _ = done.send(());
                Ok(())
            }
        };
        if let Err(err) = saved {
            tracing::warn!(%err, run = run_row.0, "a workflow run row could not be saved");
        }
    }
}

struct Created {
    run: RunNo,
    run_row: RunRowId,
    root: PathBuf,
    steps: HashMap<(Phase, usize), StepRowId>,
}

fn create_rows(
    s: &dyn Store,
    row: &WorkflowRecord,
    wf: &Workflow,
    trigger: TriggerKind,
    note: &str,
    by: WfBy,
    inputs: &BTreeMap<String, String>,
) -> Result<Created, StoreError> {
    let root = s
        .projects()?
        .into_iter()
        .find(|project| project.id == row.project)
        .map(|project| project.root)
        .ok_or(StoreError::NotFound("project"))?;
    let record = s.put_workflow_run(&NewRun {
        workflow: row.id,
        trigger,
        note: note.to_owned(),
        by,
        state: RunState::Running,
        hash: row.hash.clone(),
        inputs: inputs.clone(),
        started_ms: now_ms(),
    })?;
    let mut planned: Vec<((Phase, usize), NewStep)> = Vec::new();
    let rollback = wf
        .rollback
        .as_ref()
        .map_or(&[][..], |rb| rb.steps.as_slice());
    for (phase, steps) in [
        (Phase::Main, wf.steps.as_slice()),
        (Phase::Rollback, rollback),
    ] {
        for (idx, step) in steps.iter().enumerate() {
            planned.push((
                (phase, idx),
                NewStep {
                    idx: u32::try_from(idx).unwrap_or(u32::MAX),
                    phase,
                    step: step.id.clone(),
                    kind: step.kind(),
                    state: StepState::Pending,
                },
            ));
        }
    }
    let news: Vec<NewStep> = planned.iter().map(|(_, step)| step.clone()).collect();
    let ids = s.put_steps(record.id, &news)?;
    let steps = planned.into_iter().map(|(at, _)| at).zip(ids).collect();
    Ok(Created {
        run: record.n,
        run_row: record.id,
        root,
        steps,
    })
}

async fn record_skipped(
    shared: &Shared,
    row: &WorkflowRecord,
    trigger: TriggerKind,
    by: WfBy,
    inputs: BTreeMap<String, String>,
    busy: RunNo,
) {
    let note = format!("run #{} was still running", busy.0);
    record_unstarted(shared, row, trigger, by, inputs, note, None).await;
}

pub(crate) async fn record_refused(
    shared: &Shared,
    row: &WorkflowRecord,
    trigger: TriggerKind,
    note: String,
    reason: String,
) {
    let reason = cap_head(&reason, NOTE_MAX).to_owned();
    let inputs = BTreeMap::new();
    record_unstarted(shared, row, trigger, WfBy::You, inputs, note, Some(reason)).await;
}

async fn record_unstarted(
    shared: &Shared,
    row: &WorkflowRecord,
    trigger: TriggerKind,
    by: WfBy,
    inputs: BTreeMap<String, String>,
    note: String,
    refused: Option<String>,
) {
    let new = NewRun {
        workflow: row.id,
        trigger,
        note,
        by,
        state: if refused.is_some() {
            RunState::Failed
        } else {
            RunState::Skipped
        },
        hash: row.hash.clone(),
        inputs,
        started_ms: now_ms(),
    };
    let workflow = row.id;
    let saved = blocking(&shared.store, move |s| {
        let record = s.put_workflow_run(&new)?;
        s.update_run(
            record.id,
            &RunUpdate {
                error: refused,
                finished_ms: Some(now_ms()),
                ..RunUpdate::default()
            },
        )?;
        s.prune_runs(workflow, RUNS_KEPT)?;
        Ok(())
    })
    .await;
    if let Err(err) = saved {
        tracing::warn!(%err, workflow = row.id.0, "a skipped workflow run could not be saved");
    }
}

fn payload_file(
    root: &std::path::Path,
    row: &WorkflowRecord,
    run: RunNo,
    body: &[u8],
) -> Option<PathBuf> {
    let dir = forge_paths::project::ProjectDirs::open(root).ok()?.tmp();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("workflow-{}-run-{}.body", row.id.0, run.0));
    std::fs::write(&path, body).ok()?;
    Some(path)
}

pub(crate) async fn start(shared: &Arc<Shared>, start: RunStart) -> Result<RunNo, WorkflowRefusal> {
    let RunStart {
        row,
        wf,
        trigger,
        note,
        by,
        inputs,
        payload,
    } = start;
    let runs = &shared.workflow_runs;
    if runs.stopping.load(Ordering::SeqCst) {
        return Err(unavailable(
            "Forge is stopping; start the run again after it restarts",
        ));
    }
    if let Some((name, _)) = inputs.iter().find(|(_, value)| !safe_input(value)) {
        return Err(WorkflowRefusal::Invalid {
            problems: vec![forge_core::ipc_workflow::ProblemRow {
                path: format!("inputs.{name}"),
                why: format!(
                    "inputs.{name} {}",
                    forge_auto::interp::unsafe_why(inputs.get(name).map_or("", String::as_str))
                ),
            }],
        });
    }
    if payload
        .as_ref()
        .is_some_and(|body| body.len() > PAYLOAD_MAX)
    {
        return Err(unavailable("the trigger body is larger than 64 KiB"));
    }
    let (cancel, stop_rx) = watch::channel(false);
    let (halt, halt_rx) = watch::channel(false);
    let (done_tx, done) = watch::channel(false);
    let busy = {
        let mut active = lock(&runs.active);
        match active.get(&row.id) {
            Some(existing) => Some(existing.run),
            None => {
                active.insert(
                    row.id,
                    ActiveRun {
                        cancel,
                        halt,
                        run: RunNo(0),
                        gate: None,
                        done,
                    },
                );
                None
            }
        }
    };
    if let Some(busy) = busy {
        if trigger != TriggerKind::Manual {
            record_skipped(shared, &row, trigger, by, inputs, busy).await;
        }
        return Err(WorkflowRefusal::Busy { run: busy });
    }
    let made = {
        let (row, wf, note, inputs) = (row.clone(), wf.clone(), note.clone(), inputs.clone());
        blocking(&shared.store, move |s| {
            create_rows(s, &row, &wf, trigger, &note, by, &inputs)
        })
        .await
    };
    let created = match made {
        Ok(created) => created,
        Err(err) => {
            lock(&runs.active).remove(&row.id);
            return Err(unavailable(format!("the run could not be saved: {err}")));
        }
    };
    if let Some(active) = lock(&runs.active).get_mut(&row.id) {
        active.run = created.run;
    }
    crate::workflow_triggers::ran(shared, row.id);
    let trigger_file = payload
        .as_deref()
        .and_then(|body| payload_file(&created.root, &row, created.run, body));
    let (writes, rx) = mpsc::unbounded_channel();
    let topic = Topic::project(row.project);
    let writer_task = tokio::spawn(writer(Arc::clone(shared), created.run_row, topic, rx));
    let ctx = StepCtx {
        project: row.project,
        root: created.root.clone(),
        run: created.run,
        trigger,
        trigger_file: trigger_file.clone(),
        inputs,
    };
    let core = Arc::new(RunCore {
        shared: Arc::clone(shared),
        row,
        wf,
        run: created.run,
        root: created.root,
        steps: created.steps,
        sinks: Mutex::new(HashMap::new()),
        writes,
        redact: Arc::new(Mutex::new(Redactor::default())),
        session: tokio::sync::Mutex::new(None),
        gate_passed: AtomicBool::new(false),
        left: Mutex::new(None),
        payload: payload.map(|body| String::from_utf8_lossy(&body).into_owned()),
        permit: Mutex::new(None),
    });
    core.event(WORKFLOW_RUN_STARTED, json!({"trigger": trigger.as_str()}));
    let run = created.run;
    let signals = RunSignals {
        stop: stop_rx,
        halt: halt_rx,
    };
    tokio::spawn(execute(
        core,
        ctx,
        signals,
        done_tx,
        writer_task,
        trigger_file,
    ));
    Ok(run)
}

async fn execute(
    core: Arc<RunCore>,
    ctx: StepCtx,
    signals: RunSignals,
    done: watch::Sender<bool>,
    writer_task: tokio::task::JoinHandle<()>,
    trigger_file: Option<PathBuf>,
) {
    let shared = Arc::clone(&core.shared);
    let mut stop = signals.stop.clone();
    *lock(&core.permit) = tokio::select! {
        permit = Arc::clone(&shared.workflow_runs.slots).acquire_owned() => permit.ok(),
        _ = stop.wait_for(|stop| *stop) => None,
    };
    let busy = shared.busy.guard();
    let outcome = drive(&core.wf, &ctx, core.as_ref(), core.as_ref(), signals).await;
    drop(lock(&core.permit).take());
    let error = outcome
        .error
        .as_deref()
        .map(|error| cap_head(&core.redacted(error), NOTE_MAX).to_owned());
    core.write(Write::Run(RunUpdate {
        state: Some(outcome.state),
        failed_step: outcome.failed_step.clone(),
        error,
        finished_ms: Some(now_ms()),
        ..RunUpdate::default()
    }));
    let (flushed, wait) = oneshot::channel();
    core.write(Write::Flush(flushed));
    let _ = wait.await;
    let workflow = core.row.id;
    let pruned = blocking(&shared.store, move |s| s.prune_runs(workflow, RUNS_KEPT)).await;
    if let Err(err) = pruned {
        tracing::warn!(%err, workflow = workflow.0, "old workflow runs could not be pruned");
    }
    if let Some(path) = trigger_file {
        let _ = std::fs::remove_file(path);
    }
    lock(&shared.workflow_runs.active).remove(&workflow);
    let mut payload = json!({"state": outcome.state.as_str()});
    if let (Some(step), Some(map)) = (&outcome.failed_step, payload.as_object_mut()) {
        map.insert("failed_step".into(), json!(step.as_str()));
    }
    core.event(WORKFLOW_RUN_FINISHED, payload);
    let (flushed, wait) = oneshot::channel();
    core.write(Write::Flush(flushed));
    let _ = wait.await;
    drop(core);
    drop(writer_task);
    drop(busy);
    done.send_replace(true);
}

pub(crate) fn publish_gate_waiting(core: &RunCore, step: &StepId) {
    core.write(Write::Run(RunUpdate {
        state: Some(RunState::Waiting),
        ..RunUpdate::default()
    }));
    core.event(WORKFLOW_GATE_WAITING, json!({"step": step.as_str()}));
}

pub(crate) async fn stop(
    shared: &Shared,
    workflow: WorkflowId,
    run: RunNo,
) -> Result<(), WorkflowRefusal> {
    let active = lock(&shared.workflow_runs.active);
    match active.get(&workflow) {
        Some(found) if found.run == run => {
            found.cancel.send_replace(true);
            Ok(())
        }
        _ => Err(WorkflowRefusal::NotFound {
            what: format!("run #{} is not running", run.0),
            valid: active
                .get(&workflow)
                .map(|found| vec![format!("#{}", found.run.0)])
                .unwrap_or_default(),
        }),
    }
}

pub(crate) async fn decide_gate(
    shared: &Shared,
    workflow: WorkflowId,
    run: RunNo,
    step: &StepId,
    pass: bool,
    by: WfBy,
) -> Result<(), WorkflowRefusal> {
    if !matches!(by, WfBy::You | WfBy::Device(_)) {
        return Err(unavailable(
            "only people pass gates (Automations › gate › Pass / Fail)",
        ));
    }
    let mut active = lock(&shared.workflow_runs.active);
    let Some(found) = active.get_mut(&workflow).filter(|found| found.run == run) else {
        return Err(WorkflowRefusal::NoGate { run, waiting: None });
    };
    let waiting = found.gate.as_ref().map(|gate| gate.step.clone());
    if waiting.as_ref() != Some(step) {
        return Err(WorkflowRefusal::NoGate { run, waiting });
    }
    let Some(gate) = found.gate.take() else {
        return Err(WorkflowRefusal::NoGate { run, waiting: None });
    };
    gate.decide
        .send(GateDecision { pass, by })
        .map_err(|_| WorkflowRefusal::NoGate { run, waiting: None })
}

pub(crate) fn stop_running(shared: &Shared) -> u32 {
    let active = lock(&shared.workflow_runs.active);
    for run in active.values() {
        run.cancel.send_replace(true);
    }
    u32::try_from(active.len()).unwrap_or(u32::MAX)
}

async fn wait_done(mut done: watch::Receiver<bool>) {
    let _ = tokio::time::timeout(CANCEL_WAIT, done.wait_for(|done| *done)).await;
}

fn halt(active: &ActiveRun) -> watch::Receiver<bool> {
    active.halt.send_replace(true);
    active.cancel.send_replace(true);
    active.done.clone()
}

pub(crate) async fn cancel_workflow(shared: &Shared, workflow: WorkflowId) -> u32 {
    let waiting = lock(&shared.workflow_runs.active).get(&workflow).map(halt);
    match waiting {
        Some(done) => {
            wait_done(done).await;
            1
        }
        None => 0,
    }
}

pub(crate) async fn cancel_all(shared: &Shared) {
    shared.workflow_runs.stopping.store(true, Ordering::SeqCst);
    let waiting: Vec<watch::Receiver<bool>> = lock(&shared.workflow_runs.active)
        .values()
        .map(halt)
        .collect();
    for done in waiting {
        wait_done(done).await;
    }
}

pub(crate) fn fail_unfinished_at_start(store: &dyn Store) {
    match store.fail_unfinished_runs(RESTART_REASON, forge_core::now_ms()) {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "workflow runs left unfinished were failed"),
        Err(err) => tracing::warn!(%err, "could not fail workflow runs left unfinished"),
    }
}
