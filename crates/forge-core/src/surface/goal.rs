use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{cut, echo, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{session_refused, target_id};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::goal::{
    GOAL_CAP, GOAL_CHECKED, GOAL_CLEARED, GOAL_MET, GOAL_PAUSED, GOAL_SET, GOAL_TEXT_CHARS, Goal,
    GoalError,
};
use crate::ipc::{Reply, Request};
use crate::ipc_session::{SessionCall, SessionError, SessionReply};
use crate::{Event, SessionId};

pub const FEATURE: &str = super::sessions::FEATURE;
pub const SESSION_GOAL: &str = "session.goal";
pub const SESSION_GOAL_SET: &str = "session.goal.set";
pub const SESSION_GOAL_CLEAR: &str = "session.goal.clear";
pub const SESSION_GOAL_RESUME: &str = "session.goal.resume";

pub const EXPOSE_GET: Exposure = Exposure::Resource(SESSION_GOAL);
pub const EXPOSE_SET: Exposure = Exposure::Action(SESSION_GOAL_SET);
pub const EXPOSE_CLEAR: Exposure = Exposure::Action(SESSION_GOAL_CLEAR);
pub const EXPOSE_RESUME: Exposure = Exposure::Action(SESSION_GOAL_RESUME);

pub const LATER: &[&str] = &[];

const PERSON: &str = "the user can do this in the composer: the + menu's Set goal…, and Clear or Resume on the goal line";
const ECHO_CHARS: usize = 80;
const TEXT_ROOM: usize = 200;

const SESSION_OWN: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "session id; default your own",
};

const ASK_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NotFound,
];

const CLEAR_ERRORS: &[SurfaceErrorCode] = &[SurfaceErrorCode::NotFound, SurfaceErrorCode::BadInput];

pub static ACTIONS: [ActionSpec; 3] = [
    ActionSpec {
        id: SESSION_GOAL_SET,
        feature: FEATURE,
        help: "give a session a goal it is sent back to after each turn; asks the user",
        label: "Set goal…",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_OWN,
                Prop {
                    name: "text",
                    ty: Ty::Str {
                        max_len: GOAL_TEXT_CHARS as u32,
                    },
                    required: true,
                    help: "what the session should reach",
                },
            ],
        },
        output: "goal",
        example: r#"{"text": "all tests in forge-core pass"}"#,
        errors: ASK_ERRORS,
        undo: Undo::None,
        bind: bind_set,
        render: render_action,
        self_service: false,
        person: Some(PERSON),
    },
    ActionSpec {
        id: SESSION_GOAL_CLEAR,
        feature: FEATURE,
        help: "remove a session's goal; its loop stops at once",
        label: "Clear goal",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[SESSION_OWN],
        },
        output: "goal",
        example: r#"{}"#,
        errors: CLEAR_ERRORS,
        undo: Undo::None,
        bind: bind_clear,
        render: render_action,
        self_service: true,
        person: Some(PERSON),
    },
    ActionSpec {
        id: SESSION_GOAL_RESUME,
        feature: FEATURE,
        help: "send a paused goal back to work with fresh checks; asks the user",
        label: "Resume goal",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[SESSION_OWN],
        },
        output: "goal",
        example: r#"{}"#,
        errors: ASK_ERRORS,
        undo: Undo::None,
        bind: bind_resume,
        render: render_action,
        self_service: false,
        person: Some(PERSON),
    },
];

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: SESSION_GOAL,
    feature: FEATURE,
    help: "a session's goal, its state and how many checks it has had",
    label: "Session goal",
    scope: Scope::Session,
    params: Schema {
        props: &[SESSION_OWN],
    },
    fields: &["session", "goal", "state", "checks", "cap", "reason"],
    bind: bind_get,
    render: render_get,
}];

pub static EVENTS: [EventSpec; 5] = [
    EventSpec {
        topic: "session.goal.given",
        feature: FEATURE,
        help: "a session was given a goal",
        hub_kind: GOAL_SET,
        render: render_event,
    },
    EventSpec {
        topic: "session.goal.checked",
        feature: FEATURE,
        help: "a goal sent its follow-up after a turn (check n of the cap)",
        hub_kind: GOAL_CHECKED,
        render: render_event,
    },
    EventSpec {
        topic: "session.goal.met",
        feature: FEATURE,
        help: "the agent replied GOAL MET: and the goal ended",
        hub_kind: GOAL_MET,
        render: render_event,
    },
    EventSpec {
        topic: "session.goal.paused",
        feature: FEATURE,
        help: "a goal paused; the state says why",
        hub_kind: GOAL_PAUSED,
        render: render_event,
    },
    EventSpec {
        topic: "session.goal.cleared",
        feature: FEATURE,
        help: "a session's goal was removed",
        hub_kind: GOAL_CLEARED,
        render: render_event,
    },
];

fn bind_get(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::GoalGet {
            session: target_id(ctx)?,
        },
    })
}

fn bind_set(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let text = input
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            refusal(
                SurfaceErrorCode::BadInput,
                "a goal needs text".to_owned(),
                Some(format!(
                    "forge_do(\"{SESSION_GOAL_SET}\", {{\"text\": \"what to reach\"}})"
                )),
            )
        })?;
    Ok(Request::Session {
        call: SessionCall::GoalSet {
            session: target_id(ctx)?,
            text: text.to_owned(),
        },
    })
}

fn bind_clear(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::GoalClear {
            session: target_id(ctx)?,
        },
    })
}

fn bind_resume(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::GoalResume {
            session: target_id(ctx)?,
        },
    })
}

pub fn set_intent(input: &Value, ctx: &BindCtx) -> Intent {
    let who = ctx.session.as_ref().map_or_else(
        || "the session".to_owned(),
        |found| format!("session #{}", found.row.session.id.0),
    );
    let text = echo(input, "text", TEXT_ROOM).unwrap_or_default();
    Intent {
        what: format!("Give {who} a goal: \"{text}\""),
        targets: vec![format!(
            "after every turn the agent is sent back to work, up to {GOAL_CAP} times, until it says GOAL MET: or you stop it; this spends engine usage on its own"
        )],
        undo: Some(format!("Undo: {SESSION_GOAL_CLEAR}")),
    }
}

pub fn resume_intent(ctx: &BindCtx) -> Intent {
    let who = ctx.session.as_ref().map_or_else(
        || "the session".to_owned(),
        |found| format!("session #{}", found.row.session.id.0),
    );
    Intent {
        what: format!("Send {who} back to work on its goal"),
        targets: vec![format!(
            "up to {GOAL_CAP} more checks; this spends engine usage on its own"
        )],
        undo: Some(format!("Undo: {SESSION_GOAL_CLEAR}")),
    }
}

fn goal_refused(err: SessionError) -> SurfaceError {
    match err {
        SessionError::BadInput(why) => refusal(
            SurfaceErrorCode::BadInput,
            why,
            Some(format!(
                "forge_do(\"{SESSION_GOAL_SET}\", {{\"text\": \"…\"}}) sets one; forge_read(\"{SESSION_GOAL}\") shows it"
            )),
        ),
        SessionError::Refused(why) => refusal(
            SurfaceErrorCode::NotAllowed,
            why,
            Some(format!(
                "forge_read(\"{SESSION_GOAL}\") shows the goal's state"
            )),
        ),
        other => session_refused(other),
    }
}

pub fn error_text(err: &GoalError) -> String {
    match err {
        GoalError::NoGoal => format!("{err}; {SESSION_GOAL_SET} sets one"),
        GoalError::NotPaused => format!("{err}; {SESSION_GOAL} shows its state"),
        other => other.to_string(),
    }
}

fn goal_data(session: SessionId, goal: Option<&Goal>) -> Value {
    match goal {
        None => json!({ "session": session.0, "goal": null }),
        Some(goal) => json!({
            "session": session.0,
            "goal": goal.text,
            "state": goal.state,
            "checks": goal.checks,
            "cap": GOAL_CAP,
            "reason": goal.reason,
        }),
    }
}

fn goal_line(goal: Option<&Goal>) -> String {
    match goal {
        None => "no goal".to_owned(),
        Some(goal) => format!(
            "goal \"{}\": {}",
            cut(&goal.text, ECHO_CHARS),
            goal.status_text()
        ),
    }
}

fn goal_of(reply: Reply, id: &str) -> Result<Option<Goal>, SurfaceError> {
    match reply {
        Reply::Session {
            reply: SessionReply::Goal(goal),
        } => Ok(goal),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => Err(goal_refused(err)),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_action(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let goal = goal_of(reply, SESSION_GOAL)?;
    let session = input
        .get("session")
        .and_then(Value::as_i64)
        .map(SessionId)
        .or(ctx.caller)
        .unwrap_or(SessionId(0));
    let undo = goal
        .as_ref()
        .map(|_| format!("{SESSION_GOAL_CLEAR} removes it"));
    Ok(ActOutcome {
        text: goal_line(goal.as_ref()),
        data: goal_data(session, goal.as_ref()),
        undo,
    })
}

fn render_get(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let goal = goal_of(reply, SESSION_GOAL)?;
    let session = input
        .get("session")
        .and_then(Value::as_i64)
        .map(SessionId)
        .or(ctx.caller)
        .unwrap_or(SessionId(0));
    Ok(ReadOutcome {
        text: goal_line(goal.as_ref()),
        data: goal_data(session, goal.as_ref()),
        rev: ctx.rev,
        more: None,
    })
}

fn render_event(event: &Event) -> Option<String> {
    let session = event.topic.as_str().strip_prefix("session:")?;
    let goal: Option<Goal> = event
        .payload
        .get("goal")
        .and_then(|goal| serde_json::from_value(goal.clone()).ok());
    Some(format!("session #{session} {}", goal_line(goal.as_ref())))
}
