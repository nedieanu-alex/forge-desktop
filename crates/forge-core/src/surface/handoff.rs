use serde_json::{Value, json};

use super::catalogue::{echo, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{SESSION_CONFIGURE, SESSION_TURN_ENDED, session_refused};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, RenderCtx, ResourceSpec, Scope, Undo,
};
use crate::acp::AgentId;
use crate::agent::{AgentMode, ModelId, TurnId};
use crate::engine::EngineKind;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{HandoffSpec, SessionCall, SessionReply};
use crate::{Event, SessionId};

pub const FEATURE: &str = super::sessions::FEATURE;
pub const SESSION_HANDOFF: &str = "session.handoff";
pub const SESSION_FORK: &str = "session.fork";
pub const SESSION_HANDED_OFF: &str = "session.handed.off";
pub const HANDED_OFF_KIND: &str = "session.handed_off";
pub const HANDED_OVER_PHASE: &str = "handed over";
pub const DEFAULT_BRIEF: &str = "continue the task you were handed";

pub const EXPOSE_HANDOFF: Exposure = Exposure::Action(SESSION_HANDOFF);
pub const EXPOSE_FORK: Exposure = Exposure::Action(SESSION_FORK);

pub const LATER: &[&str] = &[];

const BRIEF_MAX: u32 = 4_000;
const TITLE_MAX: u32 = 120;
const TITLE_CHARS: usize = 60;

const SESSION_OWN: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "session to fork; default your own",
};

const BRIEF: Prop = Prop {
    name: "brief",
    ty: Ty::Str { max_len: BRIEF_MAX },
    required: false,
    help: "what the new session should do next",
};

const TITLE: Prop = Prop {
    name: "title",
    ty: Ty::Str { max_len: TITLE_MAX },
    required: false,
    help: "title of the new session; default the source's title",
};

const ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::Unavailable,
];

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: SESSION_HANDOFF,
        feature: FEATURE,
        help: "hand this task to a new or named session with your ledger",
        label: "Hand off task…",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                Prop {
                    name: "to",
                    ty: Ty::Int {
                        min: 1,
                        max: i64::MAX,
                    },
                    required: false,
                    help: "an idle session in this project; default a new session",
                },
                BRIEF,
                Prop {
                    name: "engine",
                    ty: Ty::Enum(&["claude", "codex", "acp"]),
                    required: false,
                    help: "engine of the receiving session; default yours",
                },
                Prop {
                    name: "agent",
                    ty: Ty::Str { max_len: 64 },
                    required: false,
                    help: "ACP agent id (engine acp)",
                },
                Prop {
                    name: "model",
                    ty: Ty::Str { max_len: 128 },
                    required: false,
                    help: "model of the receiving session",
                },
                Prop {
                    name: "mode",
                    ty: Ty::Enum(&["build", "plan", "ask"]),
                    required: false,
                    help: "turn mode; never above your own",
                },
                TITLE,
            ],
        },
        output: "session id",
        example: r#"{"brief": "finish: write the tests"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_handoff,
        render: render_handoff,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SESSION_FORK,
        feature: FEATURE,
        help: "start a sibling session with a copy of the ledger",
        label: "Fork session",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[SESSION_OWN, TITLE, BRIEF],
        },
        output: "session id",
        example: r#"{"brief": "try the other approach"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_fork,
        render: render_fork,
        self_service: false,
        person: None,
    },
];

pub static RESOURCES: [ResourceSpec; 0] = [];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: SESSION_HANDED_OFF,
    feature: FEATURE,
    help: "a session in this project handed its task to another",
    hub_kind: HANDED_OFF_KIND,
    render: render_handed_off,
}];

pub fn handoff_prompt(from: SessionId, brief: Option<&str>) -> String {
    format!(
        "[hand-off from session #{}] {}",
        from.0,
        brief.unwrap_or(DEFAULT_BRIEF)
    )
}

pub fn fork_prompt(from: SessionId, brief: &str) -> String {
    format!("[fork of session #{}] {brief}", from.0)
}

fn bad(message: impl Into<String>, next: Option<String>) -> SurfaceError {
    refusal(SurfaceErrorCode::BadInput, message.into(), next)
}

fn text_param(input: &Value, name: &str) -> Option<String> {
    input
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn parsed<T: serde::de::DeserializeOwned>(input: &Value, name: &str) -> Option<T> {
    input
        .get(name)
        .and_then(|value| serde_json::from_value::<T>(value.clone()).ok())
}

fn engines_next() -> Option<String> {
    Some("forge_read(\"engines\") lists the engines and agents on this PC".to_owned())
}

fn bind_handoff(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let from = ctx
        .caller
        .or_else(|| ctx.session.as_ref().map(|found| found.row.session.id))
        .ok_or_else(|| {
            bad(
                "session.handoff hands off the calling agent's own session",
                Some(format!(
                    "people start a session and send it work: forge_do(\"{SESSION_FORK}\", {{\"session\": 42}})"
                )),
            )
        })?;
    let to = int_param(input, "to").map(SessionId);
    if to == Some(from) {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            format!(
                "session #{} is the session you are handing off; name another one or leave out `to` for a new session",
                from.0
            ),
            None,
        ));
    }
    let agent = match text_param(input, "agent") {
        Some(agent) => Some(
            AgentId::try_from(agent).map_err(|err| bad(format!("agent: {err}"), engines_next()))?,
        ),
        None => None,
    };
    let model = match text_param(input, "model") {
        Some(model) => {
            Some(ModelId::try_from(model).map_err(|err| bad(format!("model: {err}"), None))?)
        }
        None => None,
    };
    let engine = parsed::<EngineKind>(input, "engine");
    match (engine, &agent) {
        (Some(engine), Some(_)) if engine != EngineKind::Acp => {
            return Err(bad(
                "an ACP agent runs on engine acp; leave out engine or set it to acp",
                engines_next(),
            ));
        }
        (Some(EngineKind::Acp), None) => {
            return Err(bad(
                "engine acp needs an agent: {\"engine\": \"acp\", \"agent\": \"opencode\"}",
                engines_next(),
            ));
        }
        _ => {}
    }
    let engine = engine.or_else(|| agent.as_ref().map(|_| EngineKind::Acp));
    Ok(Request::Session {
        call: SessionCall::Handoff(HandoffSpec {
            from,
            to,
            brief: text_param(input, "brief"),
            engine,
            agent,
            model,
            mode: parsed::<AgentMode>(input, "mode"),
            title: text_param(input, "title"),
        }),
    })
}

fn bind_fork(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let session = ctx
        .session
        .as_ref()
        .map(|found| found.row.session.id)
        .or(ctx.caller)
        .ok_or_else(|| {
            bad(
                "name the session: {\"session\": 42}",
                Some("forge_read(\"sessions\") lists this project's sessions".to_owned()),
            )
        })?;
    Ok(Request::Session {
        call: SessionCall::Fork {
            session,
            title: text_param(input, "title"),
            brief: text_param(input, "brief"),
        },
    })
}

fn watch_line(session: i64) -> String {
    format!("watch: forge_wait([\"{SESSION_TURN_ENDED}\"], 55, session={session})")
}

fn title_part(input: &Value) -> String {
    echo(input, "title", TITLE_CHARS)
        .filter(|title| !title.is_empty())
        .map_or_else(String::new, |title| format!(" \"{title}\""))
}

fn turn_part(turn: Option<TurnId>) -> String {
    turn.map_or_else(
        || "no turn started".to_owned(),
        |turn| format!("turn #{} started", turn.0),
    )
}

fn render_handoff(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let (to, created, turn) = match reply {
        Reply::Session {
            reply: SessionReply::HandedOff { to, created, turn },
        } => (to, created, turn),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => {
            let mut err = session_refused(err);
            let target = input.get("to").and_then(Value::as_i64);
            let switches = ["engine", "agent", "model"]
                .iter()
                .any(|field| input.get(*field).is_some());
            if let (Some(target), true, SurfaceErrorCode::NotAllowed) = (target, switches, err.code)
            {
                err.next = Some(format!(
                    "forge_do(\"{SESSION_CONFIGURE}\", {{\"session\": {target}, …}}) asks the user to change it; then hand off without engine, agent or model"
                ));
            }
            return Err(err);
        }
        _ => return Err(unexpected_reply(SESSION_HANDOFF)),
    };
    let engine = echo(input, "agent", 64).or_else(|| echo(input, "engine", 8));
    let engine = match (engine, echo(input, "model", 64)) {
        (Some(engine), Some(model)) => Some(format!("{engine} {model}")),
        (engine, model) => engine.or(model),
    };
    let choices: Vec<String> = engine.into_iter().chain(echo(input, "mode", 8)).collect();
    let choices = if choices.is_empty() {
        String::new()
    } else {
        format!(" ({})", choices.join(", "))
    };
    let source = ctx.caller.map_or_else(
        || "the source session is marked handed off.".to_owned(),
        |me| format!("session #{} is marked handed off; end your turn now.", me.0),
    );
    let mut lines = vec![
        format!(
            "handed off to {}session #{}{}{choices} · {}",
            if created { "new " } else { "" },
            to.0,
            title_part(input),
            turn_part(turn),
        ),
        source,
    ];
    if turn.is_some() {
        lines.push(watch_line(to.0));
    }
    Ok(ActOutcome {
        text: lines.join("\n"),
        data: json!({
            "session": to.0,
            "created": created,
            "turn": turn.map(|turn| turn.0),
        }),
        undo: None,
    })
}

fn render_fork(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let (to, turn) = match reply {
        Reply::Session {
            reply: SessionReply::Forked { to, turn },
        } => (to, turn),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(session_refused(err)),
        _ => return Err(unexpected_reply(SESSION_FORK)),
    };
    let source = int_param(input, "session")
        .or(ctx.caller.map(|me| me.0))
        .map_or_else(|| "the session".to_owned(), |id| format!("session #{id}"));
    let next = match turn {
        Some(_) => watch_line(to.0),
        None => format!(
            "send it work: forge_do(\"session.send\", {{\"session\": {}, \"text\": \"…\"}})",
            to.0
        ),
    };
    Ok(ActOutcome {
        text: format!(
            "forked {source} into new session #{}{} · {}\n{next}",
            to.0,
            title_part(input),
            turn_part(turn),
        ),
        data: json!({
            "session": to.0,
            "turn": turn.map(|turn| turn.0),
        }),
        undo: None,
    })
}

fn render_handed_off(event: &Event) -> Option<String> {
    let session = event.topic.as_str().strip_prefix("session:")?;
    let to = event.payload.get("to").and_then(Value::as_i64)?;
    Some(format!("session #{session} handed off to #{to}"))
}
