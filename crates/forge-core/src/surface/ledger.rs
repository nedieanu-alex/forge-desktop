use serde_json::{Value, json};

use super::catalogue::{ReadFormat, int_param, tokens, unexpected_reply};
use super::compact::SESSION_COMPACT;
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{session_refused, target_id};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::Event;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{ContextView, SessionCall, SessionError, SessionReply};
use crate::ledger::{LedgerError, LedgerLimits, LedgerPatch, LedgerView, Step, render_ledger};

pub const FEATURE: &str = super::sessions::FEATURE;
pub const SESSION_CONTEXT: &str = "session.context";
pub const SESSION_LEDGER: &str = "session.ledger";
pub const SESSION_LEDGER_PATCH: &str = "session.ledger.patch";
pub const SESSION_LEDGER_CHANGED: &str = "session.ledger.changed";
pub const COMPACT_AT_KEY: &str = "session.compact_at";
pub const DEFAULT_COMPACT_AT: u8 = 70;
pub const MIN_COMPACT_AT: u8 = 30;
pub const MAX_COMPACT_AT: u8 = 95;
pub const CONTEXT_TURNS: usize = 5;
pub const TEXT_CAP_BYTES: usize = 3_200;
pub const UNKNOWN_CONTEXT: &str = "unknown (this engine does not report context)";

const MORE_LINE_BYTES: usize = 160;
const ITEMS_PER_PATCH: u32 = 5;
const REV_MAX: i64 = i64::MAX;

pub const EXPOSE_CONTEXT: Exposure = Exposure::Resource(SESSION_CONTEXT);
pub const EXPOSE_LEDGER: Exposure = Exposure::Resource(SESSION_LEDGER);
pub const EXPOSE_PATCH: Exposure = Exposure::Action(SESSION_LEDGER_PATCH);

pub const LATER: &[&str] = &[];

const SESSION_OWN: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "session id; default your own",
};

const fn text_prop(name: &'static str, max_len: u32, help: &'static str) -> Prop {
    Prop {
        name,
        ty: Ty::Str { max_len },
        required: false,
        help,
    }
}

const fn list_prop(name: &'static str, max_items: u32, help: &'static str) -> Prop {
    Prop {
        name,
        ty: Ty::StrList {
            max_items,
            max_len: LedgerLimits::ITEM as u32,
        },
        required: false,
        help,
    }
}

const PATCH_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Stale,
];

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: SESSION_CONTEXT,
        feature: FEATURE,
        help: "context used, window, per-turn sizes, ledger and compaction state",
        label: "Session context",
        scope: Scope::Session,
        params: Schema {
            props: &[SESSION_OWN],
        },
        fields: &[
            "session",
            "engine",
            "window",
            "used",
            "percent",
            "epoch",
            "turns",
            "ledger_rev",
            "compact_at_pct",
            "compact_pending",
        ],
        bind: bind_context,
        render: render_context,
    },
    ResourceSpec {
        id: SESSION_LEDGER,
        feature: FEATURE,
        help: "a session's ledger: goal, phase, next, steps, decisions, questions, files",
        label: "Session ledger",
        scope: Scope::Session,
        params: Schema {
            props: &[SESSION_OWN],
        },
        fields: &[
            "session",
            "rev",
            "updated_ms",
            "goal",
            "phase",
            "phase_reason",
            "next",
            "decisions",
            "questions",
            "files",
            "tried",
            "steps",
            "note",
            "result",
        ],
        bind: bind_ledger,
        render: render_ledger_read,
    },
];

pub static ACTIONS: [ActionSpec; 1] = [ActionSpec {
    id: SESSION_LEDGER_PATCH,
    feature: FEATURE,
    help: "update your ledger in a few words; phase changes need a reason",
    label: "Update ledger…",
    class: Class::Write,
    scope: Scope::Session,
    input: Schema {
        props: &[
            SESSION_OWN,
            Prop {
                name: "rev",
                ty: Ty::Int {
                    min: 0,
                    max: REV_MAX,
                },
                required: false,
                help: "the ledger rev you read; a newer ledger answers stale",
            },
            text_prop(
                "goal",
                LedgerLimits::GOAL as u32,
                "what this session is for",
            ),
            text_prop(
                "phase",
                LedgerLimits::PHASE as u32,
                "planning, implementing, testing…",
            ),
            text_prop(
                "reason",
                LedgerLimits::REASON as u32,
                "why the phase changed",
            ),
            text_prop("next", LedgerLimits::NEXT as u32, "the very next step"),
            list_prop("add_decisions", ITEMS_PER_PATCH, "decisions to add"),
            list_prop("add_questions", ITEMS_PER_PATCH, "open questions to add"),
            Prop {
                name: "resolve_questions",
                ty: Ty::IntList {
                    max_items: ITEMS_PER_PATCH,
                    min: 1,
                    max: LedgerLimits::QUESTIONS as i64,
                },
                required: false,
                help: "question numbers to remove, as the ledger lists them",
            },
            list_prop(
                "files",
                LedgerLimits::FILES as u32,
                "files in play; replaces the list",
            ),
            list_prop(
                "add_tried",
                ITEMS_PER_PATCH,
                "things tried that did not work",
            ),
            Prop {
                name: "steps",
                ty: Ty::StrList {
                    max_items: LedgerLimits::STEPS as u32,
                    max_len: LedgerLimits::STEP as u32 + 6,
                },
                required: false,
                help: "the task's steps; replaces the list; start one with done: or now:",
            },
            Prop {
                name: "step_done",
                ty: Ty::IntList {
                    max_items: LedgerLimits::STEPS as u32,
                    min: 1,
                    max: LedgerLimits::STEPS as i64,
                },
                required: false,
                help: "step numbers you finished; the next open one becomes now",
            },
            text_prop(
                "note",
                LedgerLimits::NOTE as u32,
                "for whoever continues this task",
            ),
            text_prop(
                "result",
                LedgerLimits::RESULT as u32,
                "one line: what came out",
            ),
        ],
    },
    output: "rev",
    example: r#"{"goal": "Fix the tab strip", "next": "write the failing test"}"#,
    errors: PATCH_ERRORS,
    undo: Undo::None,
    bind: bind_patch,
    render: render_patch,
    self_service: true,
    person: None,
}];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: SESSION_LEDGER_CHANGED,
    feature: FEATURE,
    help: "a session's ledger changed",
    hub_kind: "ledger.changed",
    render: render_changed,
}];

fn bind_context(_params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::Context {
            session: target_id(ctx)?,
        },
    })
}

fn bind_ledger(_params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::Ledger {
            session: target_id(ctx)?,
        },
    })
}

fn text_of(input: &Value, name: &str) -> Option<String> {
    input.get(name).and_then(Value::as_str).map(str::to_owned)
}

fn texts_of(input: &Value, name: &str) -> Vec<String> {
    input
        .get(name)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn bind_patch(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let session = target_id(ctx)?;
    if ctx.caller.is_some_and(|me| me != session) {
        return Err(refusal(
            SurfaceErrorCode::NotAllowed,
            format!(
                "session #{} is not yours; you can patch only your own ledger",
                session.0
            ),
            Some(format!(
                "forge_read(\"{SESSION_LEDGER}\", {{\"session\": {}}}) reads it",
                session.0
            )),
        ));
    }
    let numbers = |name: &str| -> Vec<u32> {
        input
            .get(name)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|n| n.as_u64().and_then(|n| u32::try_from(n).ok()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let patch = LedgerPatch {
        goal: text_of(input, "goal"),
        phase: text_of(input, "phase"),
        reason: text_of(input, "reason"),
        next: text_of(input, "next"),
        add_decisions: texts_of(input, "add_decisions"),
        add_questions: texts_of(input, "add_questions"),
        resolve_questions: numbers("resolve_questions"),
        files: input
            .get("files")
            .is_some_and(Value::is_array)
            .then(|| texts_of(input, "files")),
        add_tried: texts_of(input, "add_tried"),
        steps: input.get("steps").is_some_and(Value::is_array).then(|| {
            texts_of(input, "steps")
                .iter()
                .map(|line| Step::parse(line))
                .collect()
        }),
        step_done: numbers("step_done"),
        note: text_of(input, "note"),
        result: text_of(input, "result"),
    };
    if patch == LedgerPatch::default() {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            "nothing to change".to_owned(),
            Some(format!(
                "forge_do(\"{SESSION_LEDGER_PATCH}\", {{\"goal\": \"…\", \"next\": \"…\"}})"
            )),
        ));
    }
    Ok(Request::Session {
        call: SessionCall::PatchLedger {
            session,
            rev: int_param(input, "rev").and_then(|n| u64::try_from(n).ok()),
            patch: Box::new(patch),
        },
    })
}

fn ledger_data(view: &LedgerView) -> Value {
    let mut ledger = view.ledger.clone();
    ledger.clamp();
    let mut data = json!({
        "session": view.session.0,
        "rev": view.rev,
        "updated_ms": view.updated_ms,
        "goal": ledger.goal,
        "phase": ledger.phase,
        "phase_reason": ledger.phase_reason,
        "next": ledger.next,
        "decisions": ledger.decisions,
        "questions": ledger.questions,
        "files": ledger.files,
        "tried": ledger.tried,
    });
    if !ledger.steps.is_empty() {
        data["steps"] = json!(ledger.steps);
    }
    if !ledger.note.is_empty() {
        data["note"] = json!(ledger.note);
    }
    if !ledger.result.is_empty() {
        data["result"] = json!(ledger.result);
    }
    data
}

fn cap_lines(text: &str) -> (String, bool) {
    if text.len() <= TEXT_CAP_BYTES {
        return (text.to_owned(), false);
    }
    let mut out = String::new();
    for line in text.lines() {
        if out.len() + line.len() + 1 > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    (out, true)
}

fn render_ledger_read(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let found = match reply {
        Reply::Session {
            reply: SessionReply::Ledger(found),
        } => found,
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(session_refused(err)),
        _ => return Err(unexpected_reply(SESSION_LEDGER)),
    };
    let Some(view) = found else {
        let text = format!(
            "ledger · none yet\nstart one: forge_do(\"{SESSION_LEDGER_PATCH}\", {{\"goal\": \"…\", \"next\": \"…\"}})"
        );
        return Ok(ReadOutcome {
            text: if ReadFormat::of(params) == ReadFormat::Json {
                json!({"ledger": null}).to_string()
            } else {
                text
            },
            data: json!({"ledger": null}),
            rev: ctx.rev,
            more: None,
        });
    };
    let full = render_ledger(&view, ctx.now_ms);
    let (mut text, cut) = cap_lines(&full);
    let more = cut.then(|| {
        format!(
            "forge_read(\"{SESSION_LEDGER}\", {})",
            json!({"session": view.session.0, "format": "json"})
        )
    });
    if let Some(more) = &more {
        text.push_str("\n… more: ");
        text.push_str(more);
    }
    let data = ledger_data(&view);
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

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn patch_refused(err: SessionError) -> SurfaceError {
    match err {
        SessionError::Stale { current } => refusal(
            SurfaceErrorCode::Stale,
            format!("ledger is at rev {current}; read {SESSION_LEDGER} and patch again"),
            Some(format!("forge_read(\"{SESSION_LEDGER}\")")),
        ),
        SessionError::BadInput(why) if why == LedgerError::PhaseNeedsReason.to_string() => refusal(
            SurfaceErrorCode::BadInput,
            why,
            Some(format!(
                "forge_do(\"{SESSION_LEDGER_PATCH}\", {{\"phase\": \"testing\", \"reason\": \"why it changed\"}})"
            )),
        ),
        SessionError::BadInput(why) if why.contains("step") => refusal(
            SurfaceErrorCode::BadInput,
            why,
            Some(format!(
                "forge_read(\"{SESSION_LEDGER}\") lists the steps by number"
            )),
        ),
        other => session_refused(other),
    }
}

fn render_patch(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let (view, dropped) = match reply {
        Reply::Session {
            reply: SessionReply::LedgerPatched { view, dropped },
        } => (view, dropped),
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(patch_refused(err)),
        _ => return Err(unexpected_reply(SESSION_LEDGER_PATCH)),
    };
    let phase = if view.ledger.phase.is_empty() {
        "phase not set".to_owned()
    } else {
        format!("phase {}", view.ledger.phase)
    };
    let mut text = format!(
        "ledger #{} rev {} · {phase} · {}, {}",
        view.session.0,
        view.rev,
        plural(view.ledger.decisions.len(), "decision", "decisions"),
        plural(
            view.ledger.questions.len(),
            "open question",
            "open questions"
        ),
    );
    if dropped > 0 {
        text.push_str(&format!(" · {dropped} oldest dropped to fit"));
    }
    Ok(ActOutcome {
        text,
        data: json!({
            "session": view.session.0,
            "rev": view.rev,
            "dropped": dropped,
        }),
        undo: None,
    })
}

fn percent(used: u64, window: Option<u64>) -> Option<u64> {
    window
        .filter(|window| *window > 0)
        .map(|window| used.saturating_mul(100) / window)
}

fn render_context(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let view = match reply {
        Reply::Session {
            reply: SessionReply::Context(view),
        } => view,
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => return Err(session_refused(err)),
        _ => return Err(unexpected_reply(SESSION_CONTEXT)),
    };
    let pct = view.used.and_then(|used| percent(used, view.window));
    let mut text = context_text(&view, pct);
    let data = context_data(&view, pct);
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn context_text(view: &ContextView, pct: Option<u64>) -> String {
    let window = view.window.map_or_else(
        || "window unknown".to_owned(),
        |w| format!("window {}", tokens(w)),
    );
    let mut lines = vec![format!(
        "context · session #{} · {} · {window}",
        view.session.0, view.engine
    )];
    let sized = view.turns.iter().rev().find(|turn| turn.context.is_some());
    lines.push(match (sized, view.used) {
        (Some(turn), Some(used)) => {
            let mut line = format!("last turn #{}: {} in context", turn.n, tokens(used));
            if let Some(pct) = pct {
                line.push_str(&format!(" ({pct}%)"));
            }
            if let Some(output) = turn.output {
                line.push_str(&format!(" · {} out", tokens(output)));
            }
            line
        }
        _ if view.turns.is_empty() => "no turns yet".to_owned(),
        _ => format!("context {UNKNOWN_CONTEXT}"),
    });
    let since = if view.epoch > 0 {
        format!("since compaction at turn {}", view.epoch)
    } else {
        "no compaction yet".to_owned()
    };
    let ledger = view
        .ledger_rev
        .map_or_else(|| "no ledger".to_owned(), |rev| format!("ledger rev {rev}"));
    lines.push(format!(
        "{since} · {ledger} · compaction pending: {}",
        if view.compact_pending { "yes" } else { "no" }
    ));
    let recent: Vec<String> = view
        .turns
        .iter()
        .rev()
        .filter_map(|turn| turn.context.map(|c| format!("#{} {}", turn.n, tokens(c))))
        .collect();
    if !recent.is_empty() {
        lines.push(format!("recent: {}", recent.join(" · ")));
    }
    let high = pct.is_some_and(|pct| pct >= u64::from(view.compact_at_pct));
    lines.push(format!(
        "compact at {}% (setting {COMPACT_AT_KEY}){}: forge_do(\"{SESSION_COMPACT}\", {{\"then\": \"…\"}})",
        view.compact_at_pct,
        if high { " · over it now" } else { "" },
    ));
    lines.join("\n")
}

fn context_data(view: &ContextView, pct: Option<u64>) -> Value {
    json!({
        "session": view.session.0,
        "engine": view.engine,
        "window": view.window,
        "used": view.used,
        "percent": pct,
        "epoch": view.epoch,
        "turns": view.turns.iter().map(|turn| json!({
            "n": turn.n,
            "context": turn.context,
            "input": turn.input,
            "output": turn.output,
        })).collect::<Vec<_>>(),
        "ledger_rev": view.ledger_rev,
        "compact_at_pct": view.compact_at_pct,
        "compact_pending": view.compact_pending,
    })
}

fn render_changed(event: &Event) -> Option<String> {
    let session = event.topic.as_str().strip_prefix("session:")?;
    let rev = event.payload.get("rev").and_then(Value::as_u64)?;
    Some(format!("session #{session} ledger rev {rev}"))
}
