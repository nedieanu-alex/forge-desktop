use serde_json::{Value, json};

use super::catalogue::{cut, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{session_refused, target_id};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_session::{SessionCall, SessionError, SessionReply};
use crate::question::{
    HINT_CHARS, LABEL_CHARS, OPTIONS_MAX, QUESTION_ANSWERED, QUESTION_ASKED, Question,
    QuestionOption, TEXT_CHARS,
};
use crate::{Event, SessionId};

pub const FEATURE: &str = super::sessions::FEATURE;
pub const SESSION_QUESTION: &str = "session.question";
pub const SESSION_ASK_USER: &str = "session.ask.user";
pub const SESSION_ANSWER: &str = "session.answer";
pub const SESSION_QUESTION_SKIP: &str = "session.question.skip";
pub const SESSION_QUESTION_ASKED: &str = "session.question.asked";
pub const SESSION_QUESTION_ANSWERED: &str = "session.question.answered";

pub const EXPOSE_GET: Exposure = Exposure::Resource(SESSION_QUESTION);
pub const EXPOSE_ASK: Exposure = Exposure::Action(SESSION_ASK_USER);
pub const EXPOSE_ANSWER: Exposure = Exposure::Action(SESSION_ANSWER);
pub const EXPOSE_SKIP: Exposure = Exposure::Action(SESSION_QUESTION_SKIP);

pub const LATER: &[&str] = &[];

pub const PERSON: &str =
    "the question card above the composer: pick an option or type, then Answer or Skip";
const ECHO_CHARS: usize = 80;

const SESSION_OWN: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "session id; default your own",
};

const QUESTION_ID: Prop = Prop {
    name: "question_id",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "the id of the question being answered, from session.question",
};

const ASK_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NotFound,
];

const ANSWER_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Stale,
];

pub static ACTIONS: [ActionSpec; 3] = [
    ActionSpec {
        id: SESSION_ASK_USER,
        feature: FEATURE,
        help: "ask the person a question; end your turn, the answer is your next message",
        label: "Ask the user",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_OWN,
                Prop {
                    name: "text",
                    ty: Ty::Str {
                        max_len: TEXT_CHARS as u32,
                    },
                    required: true,
                    help: "the question",
                },
                Prop {
                    name: "options",
                    ty: Ty::StrList {
                        max_items: OPTIONS_MAX as u32,
                        max_len: (LABEL_CHARS + HINT_CHARS + 4) as u32,
                    },
                    required: false,
                    help: "choices as \"label\" or \"label | hint\"; at most 6",
                },
                Prop {
                    name: "free_text",
                    ty: Ty::Bool,
                    required: false,
                    help: "let the person type their own answer; default true",
                },
            ],
        },
        output: "the question as shown",
        example: r#"{"text": "Which database?", "options": ["SQLite | one file, no server", "Postgres"]}"#,
        errors: ASK_ERRORS,
        undo: Undo::None,
        bind: bind_ask,
        render: render_ask,
        self_service: true,
        person: Some(PERSON),
    },
    ActionSpec {
        id: SESSION_ANSWER,
        feature: FEATURE,
        help: "people only: answer a pending question; it becomes the next message",
        label: "Answer question",
        class: Class::Admin,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_OWN,
                QUESTION_ID,
                Prop {
                    name: "answer",
                    ty: Ty::Str {
                        max_len: crate::question::ANSWER_CHARS as u32,
                    },
                    required: true,
                    help: "the answer text",
                },
            ],
        },
        output: "answered",
        example: r#"{"question_id": 1, "answer": "SQLite"}"#,
        errors: ANSWER_ERRORS,
        undo: Undo::None,
        bind: bind_answer,
        render: render_done,
        self_service: false,
        person: Some(PERSON),
    },
    ActionSpec {
        id: SESSION_QUESTION_SKIP,
        feature: FEATURE,
        help: "people only: dismiss a pending question without answering",
        label: "Skip question",
        class: Class::Admin,
        scope: Scope::Session,
        input: Schema {
            props: &[SESSION_OWN, QUESTION_ID],
        },
        output: "skipped",
        example: r#"{"question_id": 1}"#,
        errors: ANSWER_ERRORS,
        undo: Undo::None,
        bind: bind_skip,
        render: render_done,
        self_service: false,
        person: Some(PERSON),
    },
];

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: SESSION_QUESTION,
    feature: FEATURE,
    help: "the question a session is waiting on the person to answer, if any",
    label: "Pending question",
    scope: Scope::Session,
    params: Schema {
        props: &[SESSION_OWN],
    },
    fields: &["session", "question"],
    bind: bind_get,
    render: render_get,
}];

pub static EVENTS: [EventSpec; 2] = [
    EventSpec {
        topic: SESSION_QUESTION_ASKED,
        feature: FEATURE,
        help: "a session asked the person a question",
        hub_kind: QUESTION_ASKED,
        render: render_event,
    },
    EventSpec {
        topic: SESSION_QUESTION_ANSWERED,
        feature: FEATURE,
        help: "the person answered or skipped a session's question",
        hub_kind: QUESTION_ANSWERED,
        render: render_event,
    },
];

fn agent_refused(id: &str) -> SurfaceError {
    refusal(
        SurfaceErrorCode::NotAllowed,
        "only people can do this; the person answers their own questions, never an agent"
            .to_owned(),
        Some(format!(
            "end your turn after {SESSION_ASK_USER}; the answer arrives as your next message ({id} is the person's)"
        )),
    )
}

fn bind_get(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::QuestionGet {
            session: target_id(ctx)?,
        },
    })
}

fn option_of(line: &str) -> QuestionOption {
    let (label, hint) = line.split_once('|').unwrap_or((line, ""));
    QuestionOption {
        label: label.trim().to_owned(),
        hint: hint.trim().to_owned(),
    }
}

fn bind_ask(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let session = target_id(ctx)?;
    if ctx.caller.is_some_and(|caller| caller != session) {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            "an agent asks the person in its own session only".to_owned(),
            Some(format!(
                "leave out `session`: forge_do(\"{SESSION_ASK_USER}\", {{\"text\": \"…\"}})"
            )),
        ));
    }
    let text = input
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let options: Vec<QuestionOption> = input
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(option_of)
        .collect();
    let free_text = input
        .get("free_text")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Question::new(1, String::new(), text, options.clone(), free_text).map_err(|err| {
        refusal(
            SurfaceErrorCode::BadInput,
            err.to_string(),
            Some(format!(
                "forge_do(\"{SESSION_ASK_USER}\", {{\"text\": \"Which database?\", \"options\": [\"SQLite | one file\", \"Postgres\"]}})"
            )),
        )
    })?;
    Ok(Request::Session {
        call: SessionCall::QuestionAsk {
            session,
            asker: format!("Session #{}", session.0),
            text: text.trim().to_owned(),
            options,
            free_text,
        },
    })
}

fn question_id(input: &Value) -> Result<u64, SurfaceError> {
    input
        .get("question_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            refusal(
                SurfaceErrorCode::BadInput,
                "name the question: {\"question_id\": 1}".to_owned(),
                Some(format!("forge_read(\"{SESSION_QUESTION}\") shows its id")),
            )
        })
}

fn bind_answer(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    if ctx.caller.is_some() {
        return Err(agent_refused(SESSION_ANSWER));
    }
    let answer = input
        .get("answer")
        .and_then(Value::as_str)
        .unwrap_or_default();
    crate::question::answer_text(answer)
        .map_err(|err| refusal(SurfaceErrorCode::BadInput, err.to_string(), None))?;
    Ok(Request::Session {
        call: SessionCall::QuestionAnswer {
            session: target_id(ctx)?,
            question_id: question_id(input)?,
            answer: answer.trim().to_owned(),
        },
    })
}

fn bind_skip(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    if ctx.caller.is_some() {
        return Err(agent_refused(SESSION_QUESTION_SKIP));
    }
    Ok(Request::Session {
        call: SessionCall::QuestionSkip {
            session: target_id(ctx)?,
            question_id: question_id(input)?,
        },
    })
}

fn question_refused(err: SessionError) -> SurfaceError {
    match err {
        SessionError::BadInput(why) => refusal(
            SurfaceErrorCode::BadInput,
            why,
            Some(format!(
                "forge_read(\"{SESSION_QUESTION}\") shows the question"
            )),
        ),
        SessionError::Refused(why) => refusal(
            SurfaceErrorCode::NotAllowed,
            why,
            Some(format!(
                "forge_read(\"{SESSION_QUESTION}\") shows the question"
            )),
        ),
        SessionError::Stale { .. } => refusal(
            SurfaceErrorCode::Stale,
            "the question changed; read the current one first".to_owned(),
            Some(format!(
                "forge_read(\"{SESSION_QUESTION}\") shows the current question"
            )),
        ),
        other => session_refused(other),
    }
}

fn session_of(input: &Value, ctx: &RenderCtx) -> SessionId {
    input
        .get("session")
        .and_then(Value::as_i64)
        .map(SessionId)
        .or(ctx.caller)
        .unwrap_or(SessionId(0))
}

fn question_data(session: SessionId, question: Option<&Question>) -> Value {
    json!({ "session": session.0, "question": question })
}

fn question_line(question: Option<&Question>) -> String {
    match question {
        None => "no question waiting".to_owned(),
        Some(question) => format!(
            "question #{} waiting for the person: \"{}\" ({} options)",
            question.id,
            cut(&question.text, ECHO_CHARS),
            question.options.len()
        ),
    }
}

fn render_ask(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Session {
            reply: SessionReply::QuestionAsked { question, replaced },
        } => {
            let note = if replaced {
                " It replaced your earlier question that the person had not answered."
            } else {
                ""
            };
            Ok(ActOutcome {
                text: format!(
                    "The question is shown to the person.{note} End your turn now; their answer arrives as your next message."
                ),
                data: question_data(session_of(input, ctx), Some(&question)),
                undo: None,
            })
        }
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => Err(question_refused(err)),
        _ => Err(unexpected_reply(SESSION_ASK_USER)),
    }
}

fn render_done(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Session {
            reply: SessionReply::QuestionAnswered { skipped, turn },
        } => Ok(ActOutcome {
            text: match (skipped, turn) {
                (true, _) => "question skipped",
                (false, Some(_)) => "answered; the answer is the session's next message",
                (false, None) => "answered; the session has the answer",
            }
            .to_owned(),
            data: json!({
                "session": session_of(input, ctx).0,
                "skipped": skipped,
                "turn": turn,
            }),
            undo: None,
        }),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => Err(question_refused(err)),
        _ => Err(unexpected_reply(SESSION_ANSWER)),
    }
}

fn render_get(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    match reply {
        Reply::Session {
            reply: SessionReply::Question(question),
        } => Ok(ReadOutcome {
            text: question_line(question.as_ref()),
            data: question_data(session_of(input, ctx), question.as_ref()),
            rev: ctx.rev,
            more: None,
        }),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => Err(question_refused(err)),
        _ => Err(unexpected_reply(SESSION_QUESTION)),
    }
}

fn render_event(event: &Event) -> Option<String> {
    let session = event.topic.as_str().strip_prefix("session:")?;
    let question: Option<Question> = event
        .payload
        .get("question")
        .and_then(|question| serde_json::from_value(question.clone()).ok());
    if event.kind == QUESTION_ANSWERED {
        let skipped = event
            .payload
            .get("skipped")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Some(format!(
            "session #{session} question {}",
            if skipped { "skipped" } else { "answered" }
        ));
    }
    Some(format!(
        "session #{session} {}",
        question_line(question.as_ref())
    ))
}
