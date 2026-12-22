use serde_json::{Value, json};

use super::catalogue::{echo, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{session_refused, target_id};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, RenderCtx, ResourceSpec, Scope, Undo,
};
use crate::Event;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{SessionCall, SessionError, SessionReply};

pub const FEATURE: &str = super::sessions::FEATURE;
pub const SESSION_COMPACT: &str = "session.compact";
pub const SESSION_COMPACTED: &str = "session.compacted";
pub const COMPACTED_KIND: &str = "session.compacted";
pub const MAX_KEEP_TURNS: u8 = 5;
pub const DEFAULT_KEEP_TURNS: u8 = 2;
pub const THEN_MAX_CHARS: usize = 4_000;
pub const FOLLOW_UP_PREFIX: &str = "[after compaction]";

const THEN_ECHO_CHARS: usize = 80;

pub const EXPOSE_COMPACT: Exposure = Exposure::Action(SESSION_COMPACT);

pub const LATER: &[&str] = &[];

const COMPACT_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
];

pub static ACTIONS: [ActionSpec; 1] = [ActionSpec {
    id: SESSION_COMPACT,
    feature: FEATURE,
    help: "restart the engine conversation at the next turn from your ledger",
    label: "Compact session",
    class: Class::Write,
    scope: Scope::Session,
    input: Schema {
        props: &[
            Prop {
                name: "session",
                ty: Ty::Int {
                    min: 1,
                    max: i64::MAX,
                },
                required: false,
                help: "session id; default your own",
            },
            Prop {
                name: "keep_turns",
                ty: Ty::Int {
                    min: 0,
                    max: MAX_KEEP_TURNS as i64,
                },
                required: false,
                help: "last turns to carry over in short form; default 2",
            },
            Prop {
                name: "then",
                ty: Ty::Str {
                    max_len: THEN_MAX_CHARS as u32,
                },
                required: false,
                help: "your next prompt; starts the fresh turn when this one ends",
            },
        ],
    },
    output: "queued",
    example: r#"{"then": "run the terminal tests"}"#,
    errors: COMPACT_ERRORS,
    undo: Undo::None,
    bind: bind_compact,
    render: render_compact,
    self_service: true,
    person: None,
}];

pub static RESOURCES: [ResourceSpec; 0] = [];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: SESSION_COMPACTED,
    feature: FEATURE,
    help: "a session started a fresh engine conversation after a compaction",
    hub_kind: COMPACTED_KIND,
    render: render_compacted,
}];

pub fn then_text(input: &Value) -> Option<String> {
    input
        .get("then")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn keep_turns(input: &Value) -> u8 {
    int_param(input, "keep_turns")
        .and_then(|n| u8::try_from(n).ok())
        .map_or(DEFAULT_KEEP_TURNS, |n| n.min(MAX_KEEP_TURNS))
}

fn bind_compact(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let session = target_id(ctx)?;
    if ctx.caller.is_some_and(|me| me != session) {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            format!(
                "session #{} is not yours; you can compact only your own session",
                session.0
            ),
            Some(format!(
                "forge_do(\"{SESSION_COMPACT}\", {{\"then\": \"…\"}}) compacts yours"
            )),
        ));
    }
    Ok(Request::Session {
        call: SessionCall::Compact {
            session,
            keep_turns: keep_turns(input),
            then: then_text(input),
        },
    })
}

fn compact_refused(err: SessionError) -> SurfaceError {
    match err {
        SessionError::Busy(why) => refusal(
            SurfaceErrorCode::Busy,
            why,
            Some("forge_read(\"session.context\") shows what is queued; end your turn".to_owned()),
        ),
        SessionError::Refused(why) => refusal(
            SurfaceErrorCode::NotAllowed,
            why,
            Some(format!(
                "forge_do(\"{SESSION_COMPACT}\", {{}}) compacts without a follow-up; the user's next message starts the fresh turn"
            )),
        ),
        other => session_refused(other),
    }
}

fn render_compact(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let (session, followup) = match reply {
        Reply::Session {
            reply: SessionReply::CompactQueued { session, followup },
        } => (session, followup),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(compact_refused(err)),
        _ => return Err(unexpected_reply(SESSION_COMPACT)),
    };
    let keep = keep_turns(input);
    let from = match keep {
        0 => "from its ledger".to_owned(),
        1 => "from its ledger and the last turn".to_owned(),
        n => format!("from its ledger and the last {n} turns"),
    };
    let mut text = format!(
        "session #{} starts a fresh engine conversation at its next turn, {from}",
        session.0
    );
    match echo(input, "then", THEN_ECHO_CHARS).filter(|_| followup) {
        Some(then) => {
            text.push_str(&format!(
                "; \"{then}\" starts that turn when this one ends.\nend your turn now; the transcript and checkpoints stay"
            ));
        }
        None => text.push_str(
            ".\nend your turn now; the next message starts it, and the transcript and checkpoints stay",
        ),
    }
    Ok(ActOutcome {
        text,
        data: json!({
            "session": session.0,
            "keep_turns": keep,
            "followup": followup,
        }),
        undo: None,
    })
}

fn render_compacted(event: &Event) -> Option<String> {
    let session = event.topic.as_str().strip_prefix("session:")?;
    let turn = event.payload.get("turn").and_then(Value::as_u64)?;
    Some(format!(
        "session #{session} started a fresh conversation at turn {turn}"
    ))
}
