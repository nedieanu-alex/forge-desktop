use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{CallRefusal, RunId, VerifyCall, VerifyReply};
use forge_core::ipc_term::{TermId, TermKind, TermSize, TermSpec};
use forge_core::settings::VERIFY_COMMANDS;
use forge_core::surface::ansi::plain_lines;
use forge_core::surface::verify::{TAIL_LINE_CHARS, TAIL_LINES, VERIFY_FINISHED};
use forge_core::views_m8::VerifyRunRow;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, UnixMs, now_ms};
use forge_store::{StoreError, VerifyRunRecord};
use serde_json::json;

use crate::hub::{EventHub, blocking};
use crate::server::{Shared, terminal_blocking};
use crate::terminals::Terminals;

const RUNS_KEPT: usize = 50;
const STALE_RUN_MS: i64 = 2 * 60 * 60 * 1_000;
const COMMAND_LIMIT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(50);
const QUIET_POLLS: u32 = 4;
const LAST_OUTPUT: Duration = Duration::from_secs(2);
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";
const TASK_SIZE: TermSize = TermSize {
    cols: 120,
    rows: 40,
};

static START_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

enum Refusal {
    Call(CallRefusal),
    Ipc(IpcError),
}

impl From<StoreError> for Refusal {
    fn from(err: StoreError) -> Self {
        Refusal::Ipc(IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })
    }
}

struct Job {
    run: i64,
    session: SessionId,
    project: ProjectId,
    root: PathBuf,
    commands: Vec<String>,
    started_ms: UnixMs,
    shell: Option<String>,
    terminals: Terminals,
    store: Arc<dyn forge_store::Store>,
    hub: Arc<EventHub>,
}

struct Step {
    passed: bool,
    tail: Vec<String>,
}

impl Step {
    fn failed(line: String) -> Self {
        Step {
            passed: false,
            tail: vec![line],
        }
    }
}

#[derive(Default)]
struct Outcome {
    passed: u32,
    failed: u32,
    failed_command: Option<String>,
    tail: Vec<String>,
}

fn call_reply(refusal: CallRefusal) -> Reply {
    Reply::Verify {
        reply: VerifyReply::Refused(refusal),
    }
}

fn no_commands() -> CallRefusal {
    CallRefusal::Invalid {
        field: VERIFY_COMMANDS.to_owned(),
        why: format!(
            "no check commands are set; set them with forge_do(\"settings.set\", {{\"key\": \"{VERIFY_COMMANDS}\", \"list\": [\"cargo test\"]}})"
        ),
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    _actor: Option<SessionId>,
    call: VerifyCall,
) -> Result<Reply, IpcError> {
    match call {
        VerifyCall::Run { session } => match start(shared, session).await {
            Ok(run) => Ok(Reply::Verify {
                reply: VerifyReply::Started { run },
            }),
            Err(err) => match err.code {
                IpcErrorCode::SessionBusy => {
                    Ok(call_reply(CallRefusal::Busy { what: err.message }))
                }
                IpcErrorCode::NoSuchSession => {
                    Ok(call_reply(CallRefusal::NotFound { what: err.message }))
                }
                IpcErrorCode::BadInput => Ok(call_reply(CallRefusal::Invalid {
                    field: VERIFY_COMMANDS.to_owned(),
                    why: err.message,
                })),
                _ => Err(err),
            },
        },
        VerifyCall::Runs { project, session } => {
            let records = blocking(&shared.store, move |s| s.verify_runs(project, RUNS_KEPT))
                .await
                .map_err(|err| Refusal::from(err).into_ipc())?;
            let rows = records
                .into_iter()
                .filter(|record| session.is_none() || record.session == session)
                .map(row_of)
                .collect();
            Ok(Reply::Verify {
                reply: VerifyReply::Runs(rows),
            })
        }
    }
}

impl Refusal {
    fn into_ipc(self) -> IpcError {
        match self {
            Refusal::Ipc(err) => err,
            Refusal::Call(CallRefusal::Busy { what }) => IpcError {
                code: IpcErrorCode::SessionBusy,
                message: what,
            },
            Refusal::Call(CallRefusal::NotFound { what }) => IpcError {
                code: IpcErrorCode::NoSuchSession,
                message: what,
            },
            Refusal::Call(CallRefusal::Invalid { why, .. }) => IpcError {
                code: IpcErrorCode::BadInput,
                message: why,
            },
            Refusal::Call(other) => IpcError {
                code: IpcErrorCode::Internal,
                message: other.to_string(),
            },
        }
    }
}

pub(crate) async fn start(shared: &Shared, session: SessionId) -> Result<RunId, IpcError> {
    begin(shared, session).await.map_err(Refusal::into_ipc)
}

fn row_of(record: VerifyRunRecord) -> VerifyRunRow {
    VerifyRunRow {
        run: RunId(record.id),
        project: record.project,
        session: record.session,
        started_ms: record.started_ms,
        finished_ms: record.finished_ms,
        passed: record.passed.unwrap_or(0),
        failed: record.failed.unwrap_or(0),
        total: record.total.unwrap_or(0),
    }
}

fn commands_of(value: Option<serde_json::Value>) -> Vec<String> {
    value
        .as_ref()
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|command| !command.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

async fn begin(shared: &Shared, session: SessionId) -> Result<RunId, Refusal> {
    let row = match blocking(&shared.store, move |s| s.session_row(session)).await {
        Ok(row) => row,
        Err(StoreError::NotFound(_)) => {
            return Err(Refusal::Call(CallRefusal::NotFound {
                what: format!("session {}", session.0),
            }));
        }
        Err(err) => return Err(err.into()),
    };
    let project = row.session.project;
    let root = blocking(&shared.store, |s| s.projects())
        .await?
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.root)
        .ok_or_else(|| {
            Refusal::Call(CallRefusal::NotFound {
                what: format!("project {}", project.0),
            })
        })?;
    let commands =
        commands_of(crate::settings_wire::value(shared, project, VERIFY_COMMANDS).await?);
    if commands.is_empty() {
        return Err(Refusal::Call(no_commands()));
    }
    let shell = blocking(&shared.store, |s| s.kv_get("terminal.shell")).await?;
    let _gate = START_GATE.lock().await;
    let started_ms = now_ms();
    let recent = blocking(&shared.store, move |s| s.verify_runs(project, RUNS_KEPT)).await?;
    if recent
        .iter()
        .any(|r| r.finished_ms.is_none() && started_ms.saturating_sub(r.started_ms) < STALE_RUN_MS)
    {
        return Err(Refusal::Call(CallRefusal::Busy {
            what: "a check run is already running in this project".to_owned(),
        }));
    }
    let total = u32::try_from(commands.len()).unwrap_or(u32::MAX);
    let record = VerifyRunRecord {
        id: 0,
        session: Some(session),
        project,
        started_ms,
        finished_ms: None,
        passed: Some(0),
        failed: Some(0),
        total: Some(total),
    };
    let run = blocking(&shared.store, move |s| s.put_verify_run(&record)).await?;
    let job = Job {
        run,
        session,
        project,
        root,
        commands,
        started_ms,
        shell,
        terminals: shared.terminals.clone(),
        store: Arc::clone(&shared.store),
        hub: Arc::clone(&shared.hub),
    };
    tokio::spawn(execute(job));
    Ok(RunId(run))
}

async fn execute(job: Job) {
    let outcome = run_all(&job).await;
    let total = u32::try_from(job.commands.len()).unwrap_or(u32::MAX);
    let record = VerifyRunRecord {
        id: job.run,
        session: Some(job.session),
        project: job.project,
        started_ms: job.started_ms,
        finished_ms: Some(now_ms()),
        passed: Some(outcome.passed),
        failed: Some(outcome.failed),
        total: Some(total),
    };
    if let Err(err) = blocking(&job.store, move |s| s.put_verify_run(&record)).await {
        tracing::warn!(%err, "verify run could not be recorded");
    }
    let mut payload = json!({
        "run": job.run,
        "session": job.session.0,
        "passed": outcome.passed,
        "failed": outcome.failed,
        "total": total,
    });
    if let (Some(command), Some(map)) = (&outcome.failed_command, payload.as_object_mut()) {
        map.insert("failed_command".to_owned(), json!(command));
        map.insert("tail".to_owned(), json!(outcome.tail));
    }
    let event = NewEvent {
        topic: Topic::project(job.project),
        kind: VERIFY_FINISHED.to_owned(),
        payload,
    };
    if let Err(err) = job.hub.publish(event).await {
        tracing::warn!(%err, "verify.finished could not be published");
    }
}

async fn run_all(job: &Job) -> Outcome {
    let mut outcome = Outcome::default();
    for command in &job.commands {
        let step = run_one(job, command).await;
        if step.passed {
            outcome.passed += 1;
        } else {
            outcome.failed += 1;
            if outcome.failed_command.is_none() {
                outcome.failed_command = Some(command.clone());
                outcome.tail = step.tail;
            }
        }
    }
    outcome
}

fn tail_of(bytes: &[u8]) -> Vec<String> {
    let lines: Vec<String> = plain_lines(bytes)
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let skip = lines.len().saturating_sub(TAIL_LINES);
    lines
        .into_iter()
        .skip(skip)
        .map(|line| line.chars().take(TAIL_LINE_CHARS).collect())
        .collect()
}

async fn last_output(job: &Job, id: TermId) -> Vec<String> {
    let deadline = Instant::now() + LAST_OUTPUT;
    let mut seen = Vec::new();
    let mut quiet = 0;
    while let Ok(snapshot) = job.terminals.snapshot(id) {
        quiet = if snapshot.data == seen { quiet + 1 } else { 0 };
        seen = snapshot.data;
        if quiet >= QUIET_POLLS || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    tail_of(&seen)
}

async fn run_one(job: &Job, command: &str) -> Step {
    let spec = TermSpec {
        project: job.project,
        cwd: job.root.clone(),
        kind: TermKind::Task,
        size: TASK_SIZE,
        command: Some(command.to_owned()),
        opened_by: None,
    };
    let terminals = job.terminals.clone();
    let shell = job.shell.clone();
    let id = match terminal_blocking(move || terminals.open(spec, shell.as_deref())).await {
        Ok(info) => info.id,
        Err(err) => return Step::failed(format!("could not start the command: {err}")),
    };
    let deadline = Instant::now() + COMMAND_LIMIT;
    let mut answered = false;
    let passed = loop {
        match job.terminals.state(id) {
            Ok(state) => {
                if let Some(exit) = state.exit {
                    break exit.code == Some(0);
                }
            }
            Err(_) => break false,
        }
        if !answered
            && let Ok(snapshot) = job.terminals.snapshot(id)
            && snapshot
                .data
                .windows(CURSOR_QUERY.len())
                .any(|w| w == CURSOR_QUERY)
        {
            answered = true;
            let terminals = job.terminals.clone();
            let _ = terminal_blocking(move || terminals.input(id, CURSOR_REPLY)).await;
        }
        if Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(POLL).await;
    };
    let tail = if passed {
        Vec::new()
    } else {
        last_output(job, id).await
    };
    let _ = job.terminals.close(id);
    Step { passed, tail }
}
