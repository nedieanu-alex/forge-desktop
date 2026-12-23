use serde_json::{Map, Value, json};

use super::approval::Intent;
use super::catalogue::{
    ReadFormat, age, cut, echo, input_project, int_param, snake, tokens, unexpected_reply,
};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    TargetSession, Undo,
};
use super::terminal::thousands;
use crate::acp::{AcpSelection, AgentId};
use crate::agent::{
    AgentEvent, AgentMode, EffortLevel, ModelId, SessionPatch, SessionRow, SessionSettings,
    StartTurn,
};
use crate::engine::{EngineKind, TurnEnd};
use crate::hydra::RecipeId;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{
    Choice, LinkKind, SessionCall, SessionConfig, SessionError, SessionReply, TranscriptPage,
    TranscriptTurn,
};
use crate::{Event, ProjectId, SessionId};

pub const FEATURE: &str = "sessions";
pub const SESSIONS: &str = "sessions";
pub const SESSION_CREATE: &str = "session.create";
pub const SESSION_TURN_ENDED: &str = "session.turn.ended";
pub const SESSION_TRANSCRIPT: &str = "session.transcript";
pub const SESSION_UPDATE: &str = "session.update";
pub const SESSION_DELETE: &str = "session.delete";
pub const SESSION_SEND: &str = "session.send";
pub const SESSION_INTERRUPT: &str = "session.interrupt";
pub const SESSION_REWIND: &str = "session.rewind";
pub const SESSION_CONFIGURE: &str = "session.configure";
pub const SESSION_PIN: &str = "session.pin";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(SESSIONS);
pub const EXPOSE_CREATE: Exposure = Exposure::Action(SESSION_CREATE);
pub const EXPOSE_TRANSCRIPT: Exposure = Exposure::Resource(SESSION_TRANSCRIPT);
pub const EXPOSE_UPDATE: Exposure = Exposure::Action(SESSION_UPDATE);
pub const EXPOSE_DELETE: Exposure = Exposure::Action(SESSION_DELETE);
pub const EXPOSE_SEND: Exposure = Exposure::Action(SESSION_SEND);
pub const EXPOSE_INTERRUPT: Exposure = Exposure::Action(SESSION_INTERRUPT);
pub const EXPOSE_REWIND: Exposure = Exposure::Action(SESSION_REWIND);
pub const EXPOSE_CONFIGURE: Exposure = Exposure::Action(SESSION_CONFIGURE);
pub const EXPOSE_PIN: Exposure = Exposure::Action(SESSION_PIN);

pub const LATER: &[&str] = &[];

pub const DEFAULT_LIMIT: usize = 20;
pub const TEXT_CAP_BYTES: usize = 3_200;
pub const TITLE_CHARS: usize = 60;
const MORE_LINE_BYTES: usize = 128;
const PART_LABEL_BYTES: usize = 64;

pub const DEFAULT_TURNS: u8 = 5;
pub const MAX_TURNS: u8 = 20;
pub const PROMPT_CHARS: usize = 300;
pub const ANSWER_CHARS: usize = 600;
pub const FULL_ANSWER_CHARS: usize = 3_000;
const TOOL_TALLIES: usize = 8;
const TOOL_NAME_CHARS: usize = 40;
const SEND_TEXT_BYTES: u32 = 16_000;
const TITLE_MAX: u32 = 120;
const DELETE_PERSON: &str =
    "the user can do this in the sessions list: the session's ⋯ menu → Delete session…";
const REWIND_PERSON: &str =
    "the user can do this in the session's transcript: the checkpoint's Rewind link";
const CONFIGURE_PERSON: &str =
    "the user can do this in the composer: the engine, model, mode and pair chips";
const CLEAR_WORDS: [&str; 2] = ["none", "default"];

const SESSION_NAMED: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "session id in this project",
};

const SESSION_OWN: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "session id; default your own",
};

pub(crate) const PROJECT: Prop = Prop {
    name: "project",
    ty: Ty::Int {
        min: i64::MIN,
        max: i64::MAX,
    },
    required: false,
    help: "project id; default this project",
};

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: SESSIONS,
        feature: FEATURE,
        help: "sessions in this project, newest first",
        label: "Session list",
        scope: Scope::Project,
        params: Schema {
            props: &[
                Prop {
                    name: "limit",
                    ty: Ty::Int { min: 1, max: 100 },
                    required: false,
                    help: "rows to return, default 20",
                },
                Prop {
                    name: "after",
                    ty: Ty::Int {
                        min: i64::MIN,
                        max: i64::MAX,
                    },
                    required: false,
                    help: "only sessions older than this id",
                },
                PROJECT,
            ],
        },
        fields: &[
            "id",
            "status",
            "title",
            "engine",
            "model",
            "last_active_ms",
            "pinned",
        ],
        bind: bind_sessions,
        render: render_sessions,
    },
    ResourceSpec {
        id: SESSION_TRANSCRIPT,
        feature: FEATURE,
        help: "a session's turns in short form: your prompt, tools, answer",
        label: "Session transcript",
        scope: Scope::Project,
        params: Schema {
            props: &[
                SESSION_OWN,
                Prop {
                    name: "before",
                    ty: Ty::Int {
                        min: 1,
                        max: 4_294_967_295,
                    },
                    required: false,
                    help: "only turns numbered below this",
                },
                Prop {
                    name: "turns",
                    ty: Ty::Int { min: 1, max: 20 },
                    required: false,
                    help: "turns to show, newest last, default 5",
                },
                Prop {
                    name: "full_turn",
                    ty: Ty::Int {
                        min: 1,
                        max: 4_294_967_295,
                    },
                    required: false,
                    help: "show this one turn with its answer in pages of up to 3,000 characters",
                },
                Prop {
                    name: "from",
                    ty: Ty::Int {
                        min: 0,
                        max: 4_294_967_295,
                    },
                    required: false,
                    help: "with full_turn: skip this many characters of the answer",
                },
            ],
        },
        fields: &[
            "n",
            "mode",
            "engine",
            "prompt",
            "answer",
            "answer_chars",
            "tools",
            "outcome",
            "input_tokens",
            "output_tokens",
        ],
        bind: bind_transcript,
        render: render_transcript,
    },
];

const DO_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
];

const SEND_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
];

const APPROVAL_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
];

pub static ACTIONS: [ActionSpec; 8] = [
    ActionSpec {
        id: SESSION_CREATE,
        feature: FEATURE,
        help: "start an empty session in this project",
        label: "New session",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema { props: &[PROJECT] },
        output: "session id",
        example: "{}",
        errors: DO_ERRORS,
        undo: Undo::None,
        bind: bind_session_create,
        render: render_session_create,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SESSION_UPDATE,
        feature: FEATURE,
        help: "rename a session",
        label: "Rename session…",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_OWN,
                Prop {
                    name: "title",
                    ty: Ty::Str { max_len: TITLE_MAX },
                    required: true,
                    help: "the new title",
                },
            ],
        },
        output: "session",
        example: r#"{"title": "Fix the tab strip"}"#,
        errors: DO_ERRORS,
        undo: Undo::None,
        bind: bind_update,
        render: render_update,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SESSION_SEND,
        feature: FEATURE,
        help: "send a message to another session in this project; starts its turn",
        label: "Send message…",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_NAMED,
                Prop {
                    name: "text",
                    ty: Ty::Str {
                        max_len: SEND_TEXT_BYTES,
                    },
                    required: true,
                    help: "the message; it arrives as [from session #<you>] <text>",
                },
                Prop {
                    name: "mode",
                    ty: Ty::Enum(&["build", "plan", "ask"]),
                    required: false,
                    help: "turn mode; default the session's own",
                },
                Prop {
                    name: "images",
                    ty: Ty::StrList {
                        max_items: crate::attach::MAX_ATTACHMENTS as u32,
                        max_len: 1024,
                    },
                    required: false,
                    help: "image files to attach (png, jpg, jpeg, gif, webp; under 10 MB each), as project paths; engines that cannot take images get the text alone",
                },
            ],
        },
        output: "turn id",
        example: r#"{"session": 2, "text": "run the tests"}"#,
        errors: SEND_ERRORS,
        undo: Undo::None,
        bind: bind_send,
        render: render_send,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SESSION_INTERRUPT,
        feature: FEATURE,
        help: "stop another session's running turn",
        label: "Stop running turn",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[SESSION_NAMED],
        },
        output: "stopped",
        example: r#"{"session": 2}"#,
        errors: DO_ERRORS,
        undo: Undo::None,
        bind: bind_interrupt,
        render: render_interrupt,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SESSION_REWIND,
        feature: FEATURE,
        help: "restore project files to a session checkpoint",
        label: "Rewind to checkpoint…",
        class: Class::Destructive,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_NAMED,
                Prop {
                    name: "checkpoint",
                    ty: Ty::Int {
                        min: 0,
                        max: 100_000,
                    },
                    required: true,
                    help: "checkpoint number shown in the transcript",
                },
            ],
        },
        output: "rewound",
        example: r#"{"session": 2, "checkpoint": 3}"#,
        errors: APPROVAL_ERRORS,
        undo: Undo::Checkpoint,
        bind: bind_rewind,
        render: render_rewind,
        self_service: false,
        person: Some(REWIND_PERSON),
    },
    ActionSpec {
        id: SESSION_DELETE,
        feature: FEATURE,
        help: "delete a session, its turns and its browser profile",
        label: "Delete session…",
        class: Class::Destructive,
        scope: Scope::Session,
        input: Schema {
            props: &[SESSION_NAMED],
        },
        output: "deleted",
        example: r#"{"session": 2}"#,
        errors: APPROVAL_ERRORS,
        undo: Undo::None,
        bind: bind_delete,
        render: render_delete,
        self_service: false,
        person: Some(DELETE_PERSON),
    },
    ActionSpec {
        id: SESSION_CONFIGURE,
        feature: FEATURE,
        help: "use a Hydra pair for a session, or set its engine, model, mode; asks the user",
        label: "Configure session…",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_OWN,
                Prop {
                    name: "pair",
                    ty: Ty::Str { max_len: 24 },
                    required: false,
                    help: "Hydra pair id from `pairs`, or none to clear it",
                },
                Prop {
                    name: "engine",
                    ty: Ty::Enum(&[
                        "claude",
                        "codex",
                        "cursor_agent",
                        "opencode",
                        "anthropic_api",
                        "open_ai_api",
                        "ollama",
                        "acp",
                    ]),
                    required: false,
                    help: "engine for the next turns",
                },
                Prop {
                    name: "agent",
                    ty: Ty::Str { max_len: 64 },
                    required: false,
                    help: "ACP agent id from `engines`; with engine acp",
                },
                Prop {
                    name: "model",
                    ty: Ty::Str { max_len: 128 },
                    required: false,
                    help: "model id, or default",
                },
                Prop {
                    name: "effort",
                    ty: Ty::Str { max_len: 32 },
                    required: false,
                    help: "effort level, or default",
                },
                Prop {
                    name: "mode",
                    ty: Ty::Enum(&["build", "plan", "ask"]),
                    required: false,
                    help: "the session's default turn mode",
                },
            ],
        },
        output: "session settings",
        example: r#"{"pair": "plan-build"}"#,
        errors: APPROVAL_ERRORS,
        undo: Undo::None,
        bind: bind_configure,
        render: render_configure,
        self_service: false,
        person: Some(CONFIGURE_PERSON),
    },
    ActionSpec {
        id: SESSION_PIN,
        feature: FEATURE,
        help: "pin a session to the top of the sessions list, or unpin it",
        label: "Pin session",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION_OWN,
                Prop {
                    name: "pinned",
                    ty: Ty::Bool,
                    required: false,
                    help: "false to unpin; default true",
                },
            ],
        },
        output: "session",
        example: r#"{"session": 7, "pinned": true}"#,
        errors: DO_ERRORS,
        undo: Undo::None,
        bind: bind_pin,
        render: render_pin,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: SESSION_TURN_ENDED,
    feature: FEATURE,
    help: "a turn in this project ended",
    hub_kind: "turn.ended",
    render: render_turn_ended,
}];

fn target(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn bind_sessions(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::ListSessions {
        project: target(params, ctx),
    })
}

fn bind_session_create(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::CreateSession {
        project: target(input, ctx),
    })
}

fn name_the_session() -> SurfaceError {
    refusal(
        SurfaceErrorCode::BadInput,
        "name the session: {\"session\": 42}".to_owned(),
        Some(format!(
            "forge_read(\"{SESSIONS}\") lists this project's sessions"
        )),
    )
}

fn named(ctx: &BindCtx) -> Result<&TargetSession, SurfaceError> {
    ctx.session.as_ref().ok_or_else(name_the_session)
}

fn watch_line(session: SessionId) -> String {
    format!(
        "forge_wait([\"{SESSION_TURN_ENDED}\"], session={})",
        session.0
    )
}

fn str_param<'a>(input: &'a Value, name: &str) -> Option<&'a str> {
    input.get(name).and_then(Value::as_str)
}

fn bind_transcript(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let session = ctx
        .session
        .as_ref()
        .map(|found| found.row.session.id)
        .or(ctx.caller)
        .ok_or_else(name_the_session)?;
    let number = |name: &str| int_param(params, name).and_then(|n| u32::try_from(n).ok());
    let turns = int_param(params, "turns")
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(DEFAULT_TURNS)
        .clamp(1, MAX_TURNS);
    let (full_turn, from) = (number("full_turn"), number("from"));
    if from.is_some() && full_turn.is_none() {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            format!(
                "`{SESSION_TRANSCRIPT}`: `from` pages through one answer, so it needs `full_turn`"
            ),
            Some(format!(
                "forge_read(\"{SESSION_TRANSCRIPT}\", {{\"session\": {}, \"full_turn\": 1, \"from\": 0}})",
                session.0
            )),
        ));
    }
    Ok(Request::Session {
        call: SessionCall::Transcript {
            session,
            before: number("before"),
            turns,
            full_turn,
            from,
        },
    })
}

fn bind_update(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    let title = str_param(input, "title").unwrap_or_default().trim();
    if title.is_empty() {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            "the title is empty".to_owned(),
            Some(format!(
                "forge_do(\"{SESSION_UPDATE}\", {{\"title\": \"Fix the tab strip\"}})"
            )),
        ));
    }
    Ok(Request::UpdateSession {
        session: found.row.session.id,
        patch: SessionPatch {
            title: Some(title.to_owned()),
            settings: None,
        },
    })
}

fn bind_pin(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    let pinned = input.get("pinned").and_then(Value::as_bool).unwrap_or(true);
    Ok(Request::Session {
        call: SessionCall::Pin {
            session: found.row.session.id,
            pinned,
        },
    })
}

fn render_pin(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let row = match reply {
        Reply::Session {
            reply: SessionReply::Configured(row),
        } => row,
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(configure_refused(err)),
        _ => return Err(unexpected_reply(SESSION_PIN)),
    };
    let pinned = row.settings.pinned;
    Ok(ActOutcome {
        text: format!(
            "session #{} {}",
            row.session.id.0,
            if pinned {
                "pinned to the top of the sessions list"
            } else {
                "unpinned"
            }
        ),
        data: json!({"session": row.session.id.0, "pinned": pinned}),
        undo: None,
    })
}

fn not_yours(
    ctx: &BindCtx,
    found: &TargetSession,
    own: &str,
    head: &str,
) -> Result<(), SurfaceError> {
    let id = found.row.session.id;
    if ctx.caller == Some(id) {
        return Err(refusal(SurfaceErrorCode::NotAllowed, own.to_owned(), None));
    }
    if found.is_head && ctx.caller.is_some() {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            format!("session #{} is a Hydra head; {head}", id.0),
            None,
        ));
    }
    Ok(())
}

fn bind_send(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    not_yours(
        ctx,
        found,
        "this is your own session; end your turn instead of sending to yourself",
        "use subagent_send",
    )?;
    let id = found.row.session.id;
    if let Some(turn) = found.running_turn {
        return Err(refusal(
            SurfaceErrorCode::Busy,
            format!(
                "session #{} is running turn #{}; send when it ends",
                id.0, turn.0
            ),
            Some(watch_line(id)),
        ));
    }
    let text = str_param(input, "text").unwrap_or_default();
    if text.trim().is_empty() {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            "the text is empty".to_owned(),
            Some(format!(
                "forge_do(\"{SESSION_SEND}\", {{\"session\": {}, \"text\": \"run the tests\"}})",
                id.0
            )),
        ));
    }
    let prompt = match ctx.caller {
        Some(caller) => format!("[from session #{}] {text}", caller.0),
        None => text.to_owned(),
    };
    let mut start = StartTurn::from_settings(id, prompt, &found.row.settings);
    if let Some(mode) = str_param(input, "mode")
        .and_then(|mode| serde_json::from_value::<AgentMode>(Value::String(mode.to_owned())).ok())
    {
        start.mode = mode;
    }
    for image in input
        .get("images")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let path = std::path::PathBuf::from(image);
        if !crate::attach::is_image_path(&path) {
            return Err(refusal(
                SurfaceErrorCode::BadInput,
                format!("`{image}` is not a supported image"),
                Some(
                    "attach png, jpg, jpeg, gif or webp files, as paths inside the project"
                        .to_owned(),
                ),
            ));
        }
        start.attachments.push(path);
    }
    Ok(Request::StartTurn(start))
}

fn bind_interrupt(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    not_yours(
        ctx,
        found,
        "this is your own turn; end your turn instead of interrupting it",
        "use subagent_interrupt",
    )?;
    let turn = found.running_turn.ok_or_else(|| {
        refusal(
            SurfaceErrorCode::NotFound,
            format!("session #{} has no running turn", found.row.session.id.0),
            None,
        )
    })?;
    Ok(Request::InterruptTurn { turn })
}

fn bind_rewind(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    let checkpoint = int_param(input, "checkpoint")
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_default();
    Ok(Request::Rewind {
        session: found.row.session.id,
        checkpoint,
    })
}

fn bind_delete(_input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    Ok(Request::DeleteSession {
        session: found.row.session.id,
    })
}

fn named_label(input: &Value, ctx: &BindCtx) -> String {
    match &ctx.session {
        Some(found) => format!(
            "session #{} \"{}\"",
            found.row.session.id.0,
            cut(&found.row.session.title, TITLE_CHARS)
        ),
        None => asked_session(input),
    }
}

pub fn delete_intent(input: &Value, ctx: &BindCtx) -> Intent {
    Intent {
        what: format!("Delete {}", named_label(input, ctx)),
        targets: vec!["its turns, transcript and browser profile".to_owned()],
        undo: None,
    }
}

fn configure_bad(message: String) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message,
        valid: Vec::new(),
        example: Some(format!(
            "forge_do(\"{SESSION_CONFIGURE}\", {{\"pair\": \"opus-codex\"}})"
        )),
        next: Some("forge_read(\"pairs\") and forge_read(\"engines\") list the values".to_owned()),
    }
}

fn choice<T>(
    input: &Value,
    name: &str,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Result<Option<Choice<T>>, SurfaceError> {
    let Some(text) = str_param(input, name).map(str::trim) else {
        return Ok(None);
    };
    if CLEAR_WORDS.contains(&text) {
        return Ok(Some(Choice::Clear));
    }
    parse(text)
        .map(|value| Some(Choice::Set(value)))
        .map_err(|why| configure_bad(format!("`{name}` {}: {why}", cut(text, 40))))
}

pub fn session_config(input: &Value) -> Result<SessionConfig, SurfaceError> {
    let engine = str_param(input, "engine")
        .map(|word| {
            serde_json::from_value::<EngineKind>(Value::String(word.to_owned()))
                .map_err(|_| configure_bad(format!("`engine` {} is not an engine", cut(word, 40))))
        })
        .transpose()?;
    let agent = str_param(input, "agent")
        .map(|word| {
            AgentId::try_from(word)
                .map_err(|err| configure_bad(format!("`agent` {}: {err}", cut(word, 40))))
        })
        .transpose()?;
    let mode = str_param(input, "mode")
        .map(|word| {
            serde_json::from_value::<AgentMode>(Value::String(word.to_owned())).map_err(|_| {
                configure_bad(format!(
                    "`mode` {} is not build, plan or ask",
                    cut(word, 20)
                ))
            })
        })
        .transpose()?;
    let config = SessionConfig {
        engine,
        agent,
        model: choice(input, "model", |text| {
            ModelId::try_from(text).map_err(|err| err.to_string())
        })?,
        effort: choice(input, "effort", |text| {
            EffortLevel::try_from(text).map_err(|err| err.to_string())
        })?,
        mode,
        pair: choice(input, "pair", |text| {
            RecipeId::try_from(text).map_err(|err| err.to_string())
        })?,
    };
    if config.agent.is_some()
        && config
            .engine
            .is_some_and(|engine| engine != EngineKind::Acp)
    {
        return Err(configure_bad(
            "`agent` names an ACP agent, so `engine` must be acp or left out".to_owned(),
        ));
    }
    if config == SessionConfig::default() {
        return Err(configure_bad(
            "say what to change: pair, engine, agent, model, effort or mode".to_owned(),
        ));
    }
    Ok(config)
}

fn bind_configure(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let found = named(ctx)?;
    let id = found.row.session.id;
    if found.is_head {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            format!(
                "session #{} is a Hydra head; its engine comes from its lead's pair",
                id.0
            ),
            Some(
                "configure the lead session, or change the pair with forge_do(\"pair.save\", …)"
                    .to_owned(),
            ),
        ));
    }
    if let Some(turn) = found.running_turn
        && ctx.caller != Some(id)
    {
        return Err(refusal(
            SurfaceErrorCode::Busy,
            format!(
                "session #{} is running turn #{}; configure it when the turn ends",
                id.0, turn.0
            ),
            Some(watch_line(id)),
        ));
    }
    Ok(Request::Session {
        call: SessionCall::Configure {
            session: id,
            change: session_config(input)?,
        },
    })
}

fn word_of<T: serde::Serialize>(value: Option<&T>, none: &str) -> String {
    value
        .and_then(|value| serde_json::to_value(value).ok())
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| none.to_owned())
}

fn settings_words(settings: &SessionSettings) -> [(&'static str, String); 5] {
    let engine = match settings.agent() {
        Some(agent) => format!("acp {}", agent.as_str()),
        None => word_of(Some(&settings.engine), "?"),
    };
    [
        ("engine", engine),
        ("model", word_of(settings.model.as_ref(), "default")),
        ("effort", word_of(settings.effort.as_ref(), "default")),
        ("mode", word_of(Some(&settings.mode), "build")),
        ("pair", word_of(settings.pair.as_ref(), "none")),
    ]
}

/// The settings the change gives, as the daemon applies them; the agent stays only on acp.
pub fn configured(settings: &SessionSettings, change: &SessionConfig) -> SessionSettings {
    let mut next = settings.clone();
    if let Some(engine) = change.engine {
        next.engine = engine;
    }
    if let Some(agent) = &change.agent {
        next.engine = change.engine.unwrap_or(EngineKind::Acp);
        next.acp = Some(AcpSelection::new(agent.clone()));
    }
    if next.engine != EngineKind::Acp {
        next.acp = None;
    }
    if let Some(model) = &change.model {
        next.model = model.apply();
    }
    if let Some(effort) = &change.effort {
        next.effort = effort.apply();
    }
    if let Some(mode) = change.mode {
        next.mode = mode;
    }
    if let Some(pair) = &change.pair {
        next.pair = pair.apply();
    }
    next
}

pub fn configure_intent(input: &Value, ctx: &BindCtx) -> Intent {
    let what = format!("Configure {} from its next turn", named_label(input, ctx));
    let Ok(change) = session_config(input) else {
        return Intent {
            what,
            targets: vec!["its input does not parse; it will be refused".to_owned()],
            undo: None,
        };
    };
    let Some(found) = &ctx.session else {
        return Intent {
            what,
            targets: input_lines(input),
            undo: None,
        };
    };
    let before = settings_words(&found.row.settings);
    let after = settings_words(&configured(&found.row.settings, &change));
    let mut targets: Vec<String> = before
        .iter()
        .zip(after.iter())
        .filter(|(old, new)| old.1 != new.1)
        .map(|((name, old), (_, new))| format!("{name}: {old} → {new}"))
        .collect();
    if let Some(Choice::Set(pair)) = &change.pair {
        targets.push(format!(
            "with pair {} its turns run the pair's lead engine, and Build turns get Hydra heads (subagent_* tools, edit-capable worktrees)",
            pair.as_str()
        ));
    }
    if targets.is_empty() {
        targets.push("no change: the session already has these settings".to_owned());
    }
    Intent {
        what,
        targets,
        undo: Some(format!(
            "Undo: {SESSION_CONFIGURE} again with the old values"
        )),
    }
}

fn input_lines(input: &Value) -> Vec<String> {
    ["pair", "engine", "agent", "model", "effort", "mode"]
        .iter()
        .filter_map(|name| str_param(input, name).map(|text| format!("{name}: {}", cut(text, 40))))
        .collect()
}

fn render_configure(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let row = match reply {
        Reply::Session {
            reply: SessionReply::Configured(row),
        } => row,
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(configure_refused(err)),
        _ => return Err(unexpected_reply(SESSION_CONFIGURE)),
    };
    let words = settings_words(&row.settings);
    let line = words
        .iter()
        .map(|(name, word)| format!("{name} {word}"))
        .collect::<Vec<_>>()
        .join(" · ");
    Ok(ActOutcome {
        text: format!("session #{} from its next turn: {line}", row.session.id.0),
        data: json!({
            "session": row.session.id.0,
            "settings": words.iter().map(|(name, word)| (name.to_string(), json!(word))).collect::<Map<String, Value>>(),
        }),
        undo: None,
    })
}

fn configure_refused(err: SessionError) -> SurfaceError {
    let (code, next) = match &err {
        SessionError::NotFound => (
            SurfaceErrorCode::NotFound,
            format!("forge_read(\"{SESSIONS}\") lists this project's sessions"),
        ),
        SessionError::Busy(_) => (
            SurfaceErrorCode::Busy,
            format!("forge_wait([\"{SESSION_TURN_ENDED}\"]), then ask again"),
        ),
        SessionError::Stale { .. } | SessionError::Refused(_) | SessionError::BadInput(_) => (
            SurfaceErrorCode::BadInput,
            "forge_read(\"pairs\") and forge_read(\"engines\") list the values".to_owned(),
        ),
    };
    refusal(code, err.to_string(), Some(next))
}

pub fn rewind_intent(input: &Value, ctx: &BindCtx) -> Intent {
    let checkpoint = int_param(input, "checkpoint").unwrap_or_default();
    Intent {
        what: format!(
            "Rewind the project files to checkpoint {checkpoint} of {}",
            named_label(input, ctx)
        ),
        targets: vec!["the project's files as they were at that checkpoint".to_owned()],
        undo: Some("Undo: rewind again to a later checkpoint".to_owned()),
    }
}

pub(crate) fn engine_and_model(row: &SessionRow) -> (String, String) {
    let engine = row
        .settings
        .agent()
        .map_or_else(|| snake(&row.settings.engine), |a| a.as_str().to_owned());
    let model = row
        .settings
        .model
        .as_ref()
        .map_or_else(|| "default".to_owned(), |m| m.as_str().to_owned());
    (engine, model)
}

fn session_line(row: &SessionRow, now_ms: i64) -> String {
    let (engine, model) = engine_and_model(row);
    let pinned = if row.settings.pinned {
        " · pinned"
    } else {
        ""
    };
    format!(
        "#{} {} \"{}\" {engine} {model} · {}{pinned}",
        row.session.id.0,
        snake(&row.status),
        cut(&row.session.title, TITLE_CHARS),
        age(now_ms, row.last_active_ms),
    )
}

fn session_data(row: &SessionRow) -> Value {
    let (engine, model) = engine_and_model(row);
    let mut data = json!({
        "id": row.session.id.0,
        "status": snake(&row.status),
        "title": row.session.title,
        "engine": engine,
        "model": model,
        "last_active_ms": row.last_active_ms,
    });
    if row.settings.pinned {
        data["pinned"] = json!(true);
    }
    data
}

fn render_sessions(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Sessions { mut sessions } = reply else {
        return Err(unexpected_reply(SESSIONS));
    };
    let project = input_project(params)
        .or(ctx.only_project)
        .or_else(|| sessions.first().map(|row| row.session.project));
    let limit = int_param(params, "limit")
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(DEFAULT_LIMIT);
    let total = sessions.len();
    if let Some(after) = int_param(params, "after") {
        sessions.retain(|row| row.session.id.0 < after);
    }
    sessions.sort_by_key(|row| std::cmp::Reverse(row.session.id));

    let mut text = match project {
        Some(project) => format!(
            "{SESSIONS} · project {} · {total} total · rev {}",
            project.0, ctx.rev
        ),
        None => format!("{SESSIONS} · {total} total · rev {}", ctx.rev),
    };
    let mut rows = Vec::new();
    for row in sessions.iter().take(limit) {
        let line = session_line(row, ctx.now_ms);
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        rows.push(row);
    }
    let more = match rows.last() {
        Some(last) if rows.len() < sessions.len() => {
            let mut next = Map::new();
            next.insert("after".to_owned(), json!(last.session.id.0));
            if let Some(project) = input_project(params) {
                next.insert("project".to_owned(), json!(project.0));
            }
            Some(format!(
                "forge_read(\"{SESSIONS}\", {})",
                Value::Object(next)
            ))
        }
        Some(_) | None => None,
    };
    if let Some(more) = &more {
        text.push_str("\n… more: ");
        text.push_str(more);
    }
    let data = json!({
        "project": project.map(|p| p.0),
        "total": total,
        "rows": rows.iter().map(|row| session_data(row)).collect::<Vec<_>>(),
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

fn render_session_create(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::SessionCreated { session } = reply else {
        return Err(unexpected_reply(SESSION_CREATE));
    };
    let (engine, model) = engine_and_model(&session);
    Ok(ActOutcome {
        text: format!(
            "created session #{} in project {} ({}, {engine} {model})",
            session.session.id.0,
            session.session.project.0,
            snake(&session.status),
        ),
        data: json!({
            "session": session.session.id.0,
            "project": session.session.project.0,
        }),
        undo: None,
    })
}

fn render_turn_ended(event: &Event) -> Option<String> {
    let session = event.topic.as_str().strip_prefix("session:")?;
    let AgentEvent::TurnEnded { turn, end, usage } =
        serde_json::from_value::<AgentEvent>(event.payload.clone()).ok()?
    else {
        return None;
    };
    let end = end_text(&end);
    let mut line = format!("session #{session} turn #{} ended · {end}", turn.0);
    if let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) {
        line.push_str(&format!(" · {} in / {} out", tokens(input), tokens(output)));
    }
    line.push_str(&format!(
        " · its answer: {SESSION_TRANSCRIPT} {{\"session\": {session}, \"turns\": 1}}"
    ));
    Some(line)
}

fn end_text(end: &TurnEnd) -> String {
    match end {
        TurnEnd::Completed { .. } => "completed".to_owned(),
        TurnEnd::Interrupted => "interrupted".to_owned(),
        TurnEnd::TimedOut { kind } => format!("timed out ({})", snake(kind)),
        TurnEnd::Failed { kind } => format!("failed ({})", snake(kind)),
    }
}

fn render_update(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::SessionUpdated { session } = reply else {
        return Err(unexpected_reply(SESSION_UPDATE));
    };
    Ok(ActOutcome {
        text: format!(
            "renamed session #{} to \"{}\"",
            session.session.id.0,
            cut(&session.session.title, TITLE_CHARS)
        ),
        data: json!({
            "session": session.session.id.0,
            "title": session.session.title,
        }),
        undo: None,
    })
}

fn asked_session(input: &Value) -> String {
    int_param(input, "session")
        .map_or_else(|| "the session".to_owned(), |id| format!("session #{id}"))
}

fn render_send(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::TurnStarted { turn } = reply else {
        return Err(unexpected_reply(SESSION_SEND));
    };
    let mode = echo(input, "mode", 8).map_or_else(String::new, |mode| format!(" ({mode})"));
    Ok(ActOutcome {
        text: format!(
            "sent to {} · turn #{} started{mode}\nwatch: forge_wait([\"{SESSION_TURN_ENDED}\"]); its line names turn #{}",
            asked_session(input),
            turn.0,
            turn.0
        ),
        data: json!({ "turn": turn.0 }),
        undo: None,
    })
}

fn render_interrupt(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::TurnInterrupted = reply else {
        return Err(unexpected_reply(SESSION_INTERRUPT));
    };
    Ok(ActOutcome {
        text: format!(
            "asked the turn of {} to stop; it ends as interrupted ({SESSION_TURN_ENDED} names it)",
            asked_session(input)
        ),
        data: json!({ "stopped": true }),
        undo: None,
    })
}

fn render_rewind(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Rewound = reply else {
        return Err(unexpected_reply(SESSION_REWIND));
    };
    let checkpoint = int_param(input, "checkpoint").map_or_else(
        || "the checkpoint".to_owned(),
        |n| format!("checkpoint {n}"),
    );
    Ok(ActOutcome {
        text: format!(
            "rewound the project files to {checkpoint} of {}",
            asked_session(input)
        ),
        data: json!({ "rewound": true }),
        undo: None,
    })
}

fn render_delete(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::SessionDeleted = reply else {
        return Err(unexpected_reply(SESSION_DELETE));
    };
    Ok(ActOutcome {
        text: format!(
            "deleted {}, its turns and its browser profile",
            asked_session(input)
        ),
        data: json!({ "deleted": true }),
        undo: None,
    })
}

pub(super) fn target_id(ctx: &BindCtx) -> Result<SessionId, SurfaceError> {
    ctx.session
        .as_ref()
        .map(|found| found.row.session.id)
        .or(ctx.caller)
        .ok_or_else(|| {
            refusal(
                SurfaceErrorCode::BadInput,
                "name the session: {\"session\": 42}".to_owned(),
                Some("forge_read(\"sessions\") lists this project's sessions".to_owned()),
            )
        })
}

pub fn session_refused(err: SessionError) -> SurfaceError {
    let (code, message) = match err {
        SessionError::NotFound => (SurfaceErrorCode::NotFound, "no such session".to_owned()),
        SessionError::Busy(why) => (SurfaceErrorCode::Busy, why),
        SessionError::Stale { current } => (
            SurfaceErrorCode::Stale,
            format!("the current revision is {current}"),
        ),
        SessionError::Refused(why) => (SurfaceErrorCode::NotAllowed, why),
        SessionError::BadInput(why) => (SurfaceErrorCode::BadInput, why),
    };
    refusal(code, message, None)
}

pub fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars.saturating_add(1)).collect()
}

pub fn answer_part(answer: &str, from: usize, max_chars: usize) -> (String, u32) {
    (
        answer.chars().skip(from).take(max_chars + 1).collect(),
        u32::try_from(answer.chars().count()).unwrap_or(u32::MAX),
    )
}

fn clip(text: &str, max_chars: usize, max_bytes: usize) -> (String, bool) {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= max_chars && clean.len() <= max_bytes {
        return (clean.to_owned(), false);
    }
    let mut short = String::new();
    for c in clean.chars().take(max_chars.saturating_sub(1)) {
        if short.len() + c.len_utf8() + '…'.len_utf8() > max_bytes {
            break;
        }
        short.push(c);
    }
    short.push('…');
    (short, true)
}

fn link_note(session: SessionId, link: &crate::ipc_session::SessionLink) -> String {
    let what = match link.kind {
        LinkKind::Handoff => "handed off",
        LinkKind::Fork => "forked",
    };
    if link.from == session {
        format!("{what} to #{}", link.to.0)
    } else {
        format!("{what} from #{}", link.from.0)
    }
}

fn transcript_header(page: &TranscriptPage, shown: &[&TranscriptTurn], rev: u64) -> String {
    let mut parts = vec![if page.title.trim().is_empty() {
        format!("session #{}", page.session.0)
    } else {
        format!(
            "session #{} \"{}\"",
            page.session.0,
            cut(&page.title, TITLE_CHARS)
        )
    }];
    parts.push(format!("{} turns", page.total_turns));
    match (shown.first(), shown.last()) {
        (Some(first), Some(last)) if first.n == last.n => {
            parts.push(format!("showing {}", first.n))
        }
        (Some(first), Some(last)) => parts.push(format!("showing {}–{}", first.n, last.n)),
        (Some(_) | None, _) => parts.push("no turns shown".to_owned()),
    }
    parts.extend(page.links.iter().map(|link| link_note(page.session, link)));
    parts.push(format!("rev {rev}"));
    parts.join(" · ")
}

fn tools_line(turn: &TranscriptTurn) -> Option<String> {
    if turn.tools.is_empty() {
        return None;
    }
    let mut items: Vec<String> = turn
        .tools
        .iter()
        .take(TOOL_TALLIES)
        .map(|tool| {
            let mut item = format!("{} ×{}", cut(&tool.name, TOOL_NAME_CHARS), tool.calls);
            if tool.failed > 0 {
                item.push_str(&format!(" ({} failed)", tool.failed));
            }
            item
        })
        .collect();
    if turn.tools.len() > TOOL_TALLIES {
        items.push(format!("+{} more", turn.tools.len() - TOOL_TALLIES));
    }
    Some(format!("  tools: {}", items.join(", ")))
}

struct AnswerPart {
    text: String,
    from: usize,
    to: usize,
    total: usize,
}

impl AnswerPart {
    fn of(turn: &TranscriptTurn, from: usize, max_bytes: usize) -> Self {
        let mut text = String::new();
        let mut to = from;
        for c in turn.answer.chars().take(FULL_ANSWER_CHARS) {
            if text.len() + c.len_utf8() > max_bytes {
                break;
            }
            text.push(if c.is_control() { ' ' } else { c });
            to += 1;
        }
        AnswerPart {
            text,
            from,
            to,
            total: usize::try_from(turn.answer_chars).unwrap_or(usize::MAX),
        }
    }

    fn line(&self) -> String {
        if self.total == 0 || (self.from == 0 && self.text.trim().is_empty()) {
            return "  answer: (none)".to_owned();
        }
        if self.text.is_empty() {
            return format!("  answer: (it ends at character {})", thousands(self.total));
        }
        if self.from == 0 && self.to == self.total {
            return format!("  answer: {}", self.text.trim());
        }
        format!(
            "  answer, characters {} to {} of {}: {}",
            thousands(self.from + 1),
            thousands(self.to),
            thousands(self.total),
            self.text
        )
    }
}

fn turn_block(turn: &TranscriptTurn, part: Option<&AnswerPart>, answer_bytes: usize) -> String {
    let mut head = format!(
        "turn {} · {} · {} · ",
        turn.n,
        snake(&turn.mode),
        cut(&turn.engine, TITLE_CHARS)
    );
    head.push_str(
        &turn
            .outcome
            .as_ref()
            .map_or_else(|| "running".to_owned(), end_text),
    );
    if let (Some(input), Some(output)) = (turn.input_tokens, turn.output_tokens) {
        head.push_str(&format!(" · {} in / {} out", tokens(input), tokens(output)));
    }
    let (prompt, _) = clip(&turn.prompt, PROMPT_CHARS, usize::MAX);
    let mut lines = vec![head, format!("  you: {prompt}")];
    lines.extend(tools_line(turn));
    if let Some(part) = part {
        lines.push(part.line());
        return lines.join("\n");
    }
    let answer = match clip(&turn.answer, ANSWER_CHARS, answer_bytes) {
        (answer, _) if answer.is_empty() => "(none)".to_owned(),
        (answer, false) => answer,
        (answer, true) => format!("{answer} (cut; full_turn={})", turn.n),
    };
    lines.push(format!("  answer: {answer}"));
    lines.join("\n")
}

fn turn_data(turn: &TranscriptTurn, part: Option<&AnswerPart>) -> Value {
    let answer = match part {
        Some(part) => part.text.clone(),
        None => clip(&turn.answer, ANSWER_CHARS, usize::MAX).0,
    };
    json!({
        "n": turn.n,
        "mode": snake(&turn.mode),
        "engine": turn.engine,
        "prompt": clip(&turn.prompt, PROMPT_CHARS, usize::MAX).0,
        "answer": answer,
        "answer_chars": turn.answer_chars,
        "tools": turn.tools.iter().take(TOOL_TALLIES).map(|tool| json!({
            "name": cut(&tool.name, TOOL_NAME_CHARS),
            "calls": tool.calls,
            "failed": tool.failed,
        })).collect::<Vec<_>>(),
        "outcome": turn.outcome.as_ref().map(end_text),
        "input_tokens": turn.input_tokens,
        "output_tokens": turn.output_tokens,
    })
}

fn render_transcript(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let page = match reply {
        Reply::Session {
            reply: SessionReply::Transcript(page),
        } => page,
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(session_refused(err)),
        _ => return Err(unexpected_reply(SESSION_TRANSCRIPT)),
    };
    let full = int_param(params, "full_turn").is_some();
    let from = int_param(params, "from")
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let all: Vec<&TranscriptTurn> = page.turns.iter().collect();
    let budget = TEXT_CAP_BYTES - MORE_LINE_BYTES - transcript_header(&page, &all, ctx.rev).len();
    let mut blocks: Vec<(String, &TranscriptTurn)> = Vec::new();
    let mut used = 0;
    let mut part = None;
    for turn in page
        .turns
        .iter()
        .rev()
        .take(if full { 0 } else { usize::MAX })
    {
        let room = budget.saturating_sub(used + 1);
        let mut block = turn_block(turn, None, usize::MAX);
        if block.len() > room {
            if !blocks.is_empty() {
                break;
            }
            let fixed = turn_block(turn, None, 0).len() + 8;
            block = turn_block(turn, None, room.saturating_sub(fixed));
        }
        used += block.len() + 1;
        blocks.push((block, turn));
    }
    if full && let Some(turn) = page.turns.last() {
        let around = turn_block(turn, Some(&AnswerPart::of(turn, from, 0)), 0).len();
        let room = budget.saturating_sub(around + PART_LABEL_BYTES);
        let shown = AnswerPart::of(turn, from, room);
        blocks.push((turn_block(turn, Some(&shown), 0), turn));
        part = Some(shown);
    }
    blocks.reverse();
    let shown: Vec<&TranscriptTurn> = blocks.iter().map(|(_, turn)| *turn).collect();
    let mut text = transcript_header(&page, &shown, ctx.rev);
    for (block, _) in &blocks {
        text.push('\n');
        text.push_str(block);
    }
    let more = match (shown.first(), &part) {
        (Some(turn), Some(part)) if part.from < part.to && part.to < part.total => Some(format!(
            "forge_read(\"{SESSION_TRANSCRIPT}\", {})",
            json!({"session": page.session.0, "full_turn": turn.n, "from": part.to})
        )),
        (Some(first), None) if first.n > 1 => Some(format!(
            "forge_read(\"{SESSION_TRANSCRIPT}\", {})",
            json!({"session": page.session.0, "before": first.n})
        )),
        _ => None,
    };
    if let Some(more) = &more {
        text.push_str("\n… more: ");
        text.push_str(more);
    }
    let data = json!({
        "session": page.session.0,
        "title": page.title,
        "total_turns": page.total_turns,
        "links": page.links.iter().map(|link| link_note(page.session, link)).collect::<Vec<_>>(),
        "rows": shown.iter().map(|turn| turn_data(turn, part.as_ref())).collect::<Vec<_>>(),
        "more": more,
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
