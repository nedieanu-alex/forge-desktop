use serde_json::{Value, json};

use super::catalogue::unexpected_reply;
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{session_refused, target_id};
use super::spec::{ActOutcome, ActionSpec, BindCtx, Class, RenderCtx, Scope, Undo};
use crate::SessionId;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{SessionCall, SessionError, SessionReply};

pub const FEATURE: &str = super::sessions::FEATURE;
pub const SESSION_RETRY: &str = "session.retry";
pub const EXPOSE_RETRY: Exposure = Exposure::Action(SESSION_RETRY);
pub const LATER: &[&str] = &[];

const PERSON: &str = "the Retry button under a failed, timed out or stopped turn";

pub static ACTIONS: [ActionSpec; 1] = [ActionSpec {
    id: SESSION_RETRY,
    feature: FEATURE,
    help: "send the last message again after a failed, timed out or stopped turn",
    label: "Retry last turn",
    class: Class::Write,
    scope: Scope::Session,
    input: Schema {
        props: &[Prop {
            name: "session",
            ty: Ty::Int {
                min: 1,
                max: i64::MAX,
            },
            required: false,
            help: "session id; default your own",
        }],
    },
    output: "turn id",
    example: r#"{"session": 2}"#,
    errors: &[
        SurfaceErrorCode::BadInput,
        SurfaceErrorCode::NotAllowed,
        SurfaceErrorCode::NotFound,
        SurfaceErrorCode::Busy,
    ],
    undo: Undo::None,
    bind: bind_retry,
    render: render_retry,
    self_service: false,
    person: Some(PERSON),
}];

fn bind_retry(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let session = target_id(ctx)?;
    if ctx.caller == Some(session) {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            "this is your own session and its turn is running; retry only works on a session whose turn ended".to_owned(),
            Some("end your turn, or name another session".to_owned()),
        ));
    }
    Ok(Request::Session {
        call: SessionCall::Retry { session },
    })
}

fn render_retry(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Session {
            reply: SessionReply::Retried { turn },
        } => Ok(ActOutcome {
            text: format!("sent the last message again as turn #{}", turn.0),
            data: json!({
                "session": input.get("session").and_then(Value::as_i64).map(SessionId),
                "turn": turn,
            }),
            undo: None,
        }),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => Err(match err {
            SessionError::Refused(why) => refusal(
                SurfaceErrorCode::NotAllowed,
                why,
                Some("forge_read(\"session.transcript\") shows how the last turn ended".to_owned()),
            ),
            other => session_refused(other),
        }),
        _ => Err(unexpected_reply(SESSION_RETRY)),
    }
}
