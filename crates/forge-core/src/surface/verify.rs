use serde_json::{Value, json};

use super::catalogue::{ReadFormat, cut, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{CallRefusal, VerifyCall, VerifyReply};
use crate::{Event, SessionId};

pub const FEATURE: &str = super::planner::FEATURE;
pub const VERIFY_RUN: &str = "verify.run";
pub const VERIFY_RUNS: &str = "verify.runs";
pub const VERIFY_FINISHED: &str = "verify.finished";

pub const LATER: &[&str] = &[];

pub const TAIL_LINES: usize = 6;
pub const TAIL_LINE_CHARS: usize = 160;
const RUNS_SHOWN: usize = 20;

const SESSION: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "session id; default your own",
};

const PROJECT: Prop = Prop {
    name: "project",
    ty: Ty::Int {
        min: i64::MIN,
        max: i64::MAX,
    },
    required: false,
    help: "project id; default this project",
};

pub static ACTIONS: [ActionSpec; 1] = [ActionSpec {
    id: VERIFY_RUN,
    feature: FEATURE,
    help: "run the project's verify.commands in order and record pass or fail",
    label: "Run the checks",
    class: Class::Write,
    scope: Scope::Session,
    input: Schema { props: &[SESSION] },
    output: "run id at once",
    example: "{}",
    errors: &[
        SurfaceErrorCode::BadInput,
        SurfaceErrorCode::Busy,
        SurfaceErrorCode::NotFound,
        SurfaceErrorCode::NeedsGrant,
    ],
    undo: Undo::None,
    bind: bind_run,
    render: render_run,
    self_service: false,
    person: None,
}];

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: VERIFY_RUNS,
    feature: FEATURE,
    help: "recent check runs of this project with pass and fail counts",
    label: "Show check runs",
    scope: Scope::Project,
    params: Schema {
        props: &[PROJECT, SESSION],
    },
    fields: &[
        "run",
        "session",
        "started_ms",
        "finished_ms",
        "passed",
        "failed",
        "total",
    ],
    bind: bind_runs,
    render: render_runs,
}];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: VERIFY_FINISHED,
    feature: FEATURE,
    help: "a check run in this project finished",
    hub_kind: VERIFY_FINISHED,
    render: render_finished,
}];

pub(crate) fn refusal_error(refusal: &CallRefusal, next: Option<String>) -> SurfaceError {
    let code = match refusal {
        CallRefusal::NotFound { .. } => SurfaceErrorCode::NotFound,
        CallRefusal::Exists { .. } | CallRefusal::Invalid { .. } | CallRefusal::TooLarge { .. } => {
            SurfaceErrorCode::BadInput
        }
        CallRefusal::Stale { .. } => SurfaceErrorCode::Stale,
        CallRefusal::PeopleOnly { .. } => SurfaceErrorCode::NotAllowed,
        CallRefusal::Busy { .. } => SurfaceErrorCode::Busy,
        CallRefusal::Failed { .. } => SurfaceErrorCode::Unavailable,
    };
    SurfaceError {
        code,
        message: refusal.to_string(),
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn session_of(input: &Value, ctx: &BindCtx) -> Result<SessionId, SurfaceError> {
    int_param(input, "session")
        .map(SessionId)
        .or(ctx.session.as_ref().map(|found| found.row.session.id))
        .or(ctx.caller)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "name the session whose project to check".to_owned(),
            valid: Vec::new(),
            example: Some(format!("forge_do(\"{VERIFY_RUN}\", {{\"session\": 42}})")),
            next: None,
        })
}

fn bind_run(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Verify {
        call: VerifyCall::Run {
            session: session_of(input, ctx)?,
        },
    })
}

fn bind_runs(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Verify {
        call: VerifyCall::Runs {
            project: ctx.project,
            session: int_param(input, "session").map(SessionId),
        },
    })
}

fn render_run(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Verify {
            reply: VerifyReply::Started { run },
        } => Ok(ActOutcome {
            text: format!(
                "check run #{} started\nwhen it ends: forge_wait([\"{VERIFY_FINISHED}\"], 55) then forge_read(\"{VERIFY_RUNS}\")",
                run.0
            ),
            data: json!({"run": run.0}),
            undo: None,
        }),
        Reply::Verify {
            reply: VerifyReply::Refused(refusal),
        } => Err(refusal_error(
            &refusal,
            Some(format!(
                "forge_read(\"{VERIFY_RUNS}\") shows the runs so far"
            )),
        )),
        _ => Err(unexpected_reply(VERIFY_RUN)),
    }
}

fn render_runs(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let rows = match reply {
        Reply::Verify {
            reply: VerifyReply::Runs(rows),
        } => rows,
        Reply::Verify {
            reply: VerifyReply::Refused(refusal),
        } => return Err(refusal_error(&refusal, None)),
        _ => return Err(unexpected_reply(VERIFY_RUNS)),
    };
    let total = rows.len();
    let mut text = format!("{VERIFY_RUNS} · {total} runs · rev {}", ctx.rev);
    for row in rows.iter().take(RUNS_SHOWN) {
        let state = match row.finished_ms {
            Some(end) => format!("{} s", end.saturating_sub(row.started_ms) / 1_000),
            None => "running".to_owned(),
        };
        text.push_str(&format!(
            "\nrun #{} · {} passed, {} failed of {} · {state}",
            row.run.0, row.passed, row.failed, row.total
        ));
    }
    let more = (total > RUNS_SHOWN).then(|| format!("{} older runs not shown", total - RUNS_SHOWN));
    let data = json!({
        "total": total,
        "rows": rows.iter().take(RUNS_SHOWN).map(|row| json!({
            "run": row.run.0,
            "session": row.session.map(|s| s.0),
            "started_ms": row.started_ms,
            "finished_ms": row.finished_ms,
            "passed": row.passed,
            "failed": row.failed,
            "total": row.total,
        })).collect::<Vec<_>>(),
    });
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    })
}

fn render_finished(event: &Event) -> Option<String> {
    let run = event.payload.get("run")?.as_i64()?;
    let passed = event.payload.get("passed")?.as_u64()?;
    let failed = event.payload.get("failed")?.as_u64()?;
    let total = event.payload.get("total")?.as_u64()?;
    let mut text =
        format!("check run #{run} finished · {passed} passed, {failed} failed of {total}");
    if let Some(command) = event.payload.get("failed_command").and_then(Value::as_str) {
        text.push_str(&format!("\nfirst failure: {}", cut(command, 120)));
    }
    if let Some(tail) = event.payload.get("tail").and_then(Value::as_array) {
        for line in tail.iter().filter_map(Value::as_str).take(TAIL_LINES) {
            text.push_str("\n  ");
            text.push_str(&cut(line, TAIL_LINE_CHARS));
        }
    }
    Some(text)
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &VerifyCall) -> Exposure {
    match call {
        VerifyCall::Run { .. } => Exposure::Action(VERIFY_RUN),
        VerifyCall::Runs { .. } => Exposure::Resource(VERIFY_RUNS),
    }
}
