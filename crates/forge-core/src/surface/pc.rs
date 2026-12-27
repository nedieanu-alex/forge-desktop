use serde_json::{Value, json};

use super::approval::{CARD_LINE_CHARS, Intent};
use super::catalogue::{FORMAT, ReadFormat, cut, str_of, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::{Exposure, NotForAgents};
use super::fence::fence_untrusted;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_pc::{PcAct, PcCall, PcLease, PcReply, PcRow, PcVerb, PcView};
use crate::{Event, UnixMs};

pub const FEATURE: &str = "pc";
pub const PC_APPS: &str = "pc.apps";
pub const PC_READ: &str = "pc.read";
pub const PC_USE: &str = "pc.use";
pub const PC_ACT: &str = "pc.act";
pub const PC_RELEASE: &str = "pc.release";
pub const PC_USE_CHANGED: &str = "pc.use.changed";
pub const HUB_CHANGED: &str = "pc.use.changed";
pub const HUB_STEP: &str = "pc.step";

pub const PERSON_PAGE: &str = "Settings › Permissions";
pub const APP_SOURCE: &str = "the app window";
pub const TEXT_CAP_BYTES: usize = 8_000;
pub const MAX_STEPS: usize = 5;
pub const MAX_MINUTES: u32 = 15;
pub const DEFAULT_MINUTES: u32 = 10;
pub const SET_TEXT_CHARS: usize = 2_000;
pub const VALUE_CHARS: usize = 100_000;
const GOAL_CHARS: usize = 300;
const NAME_CHARS: usize = 120;
const APP_CHARS: usize = 64;
const MAX_INDENT: usize = 12;

pub const LATER: &[&str] = &[];

const FIND: Prop = Prop {
    name: "find",
    ty: Ty::Str { max_len: 80 },
    required: false,
    help: "only controls whose name holds this text",
};

const APP: Prop = Prop {
    name: "app",
    ty: Ty::Str { max_len: 120 },
    required: true,
    help: "the app's name from pc.apps, or its pid when two share a name",
};

const GOAL: Prop = Prop {
    name: "goal",
    ty: Ty::Str {
        max_len: GOAL_CHARS as u32,
    },
    required: true,
    help: "what you will do in it, in plain words; the person reads it",
};

const MINUTES: Prop = Prop {
    name: "minutes",
    ty: Ty::Int {
        min: 1,
        max: MAX_MINUTES as i64,
    },
    required: false,
    help: "the longest you need, 10 by default; it ends with your answer",
};

const STEPS: Prop = Prop {
    name: "steps",
    ty: Ty::ObjList {
        max_items: MAX_STEPS as u32,
    },
    required: true,
    help: "{do: press|set_text|toggle|select|open|close, at: \"e5\", text?, replace?}; set_text fills an empty field, with replace: true it overwrites what is there",
};

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: PC_APPS,
        feature: FEATURE,
        help: if cfg!(windows) {
            "apps open on this Windows PC you may ask to use; off until the user allows"
        } else {
            "apps open on this computer you may ask to use; off until the user allows"
        },
        label: "List open apps",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["name", "pid", "windows"],
        bind: bind_apps,
        render: render_apps,
    },
    ResourceSpec {
        id: PC_READ,
        feature: FEATURE,
        help: "the controls of the app you may use now, with refs for pc.act",
        label: "Read the approved app",
        scope: Scope::App,
        params: Schema { props: &[FIND] },
        fields: &["at", "role", "name", "chars", "on", "can"],
        bind: bind_read,
        render: render_read,
    },
];

pub static ACTIONS: [ActionSpec; 3] = [
    ActionSpec {
        id: PC_USE,
        feature: FEATURE,
        help: "ask the user to let you work in one open app until your answer ends",
        label: "Use an app",
        class: Class::External,
        scope: Scope::App,
        input: Schema {
            props: &[APP, GOAL, MINUTES],
        },
        output: "app, minutes",
        example: r#"{"app": "notepad", "goal": "write the shopping list", "minutes": 5}"#,
        errors: &[
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Busy,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_use,
        render: render_use,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
    ActionSpec {
        id: PC_ACT,
        feature: FEATURE,
        help: "press, type or choose in the app you may use now, at refs from pc.read",
        label: "Act in the approved app",
        class: Class::Write,
        scope: Scope::App,
        input: Schema { props: &[STEPS] },
        output: "steps done",
        example: r#"{"steps": [{"do": "press", "at": "e5"}]}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Stale,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_act,
        render: render_act,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PC_RELEASE,
        feature: FEATURE,
        help: "stop using the app; do it as soon as you are done",
        label: "Stop using the app",
        class: Class::Write,
        scope: Scope::App,
        input: Schema::EMPTY,
        output: "app",
        example: "{}",
        errors: &[SurfaceErrorCode::NotAllowed, SurfaceErrorCode::Unavailable],
        undo: Undo::None,
        bind: bind_release,
        render: render_release,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: PC_USE_CHANGED,
    feature: FEATURE,
    help: "the use of an app started or ended, with the reason",
    hub_kind: HUB_CHANGED,
    render: render_changed,
}];

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &PcCall) -> Exposure {
    match call {
        PcCall::Status => Exposure::NotForAgents(NotForAgents::WindowHost),
        PcCall::Apps => Exposure::Resource(PC_APPS),
        PcCall::Read { .. } => Exposure::Resource(PC_READ),
        PcCall::Use { .. } => Exposure::Action(PC_USE),
        PcCall::Act { .. } => Exposure::Action(PC_ACT),
        PcCall::Release => Exposure::Action(PC_RELEASE),
    }
}

pub fn use_intent(input: &Value) -> Intent {
    let minutes = minutes_of(input);
    Intent {
        what: format!(
            "Use {} on this PC for up to {minutes} min",
            cut(str_of(input, APP.name).unwrap_or_default(), APP_CHARS)
        ),
        targets: Vec::new(),
        undo: None,
    }
}

fn is_unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}'
            | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180E}' | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E0FFF}')
}

pub fn goal_lines(goal: &str) -> Vec<String> {
    let label = "the agent says: ";
    let plain: String = goal
        .chars()
        .map(|c| if is_unseen(c) { ' ' } else { c })
        .collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = words.chars().take(GOAL_CHARS).collect();
    chars
        .chunks(CARD_LINE_CHARS - label.len())
        .map(|line| format!("{label}{}", line.iter().collect::<String>().trim()))
        .collect()
}

pub fn used_app(name: &str) -> String {
    cut(name, APP_CHARS)
}

fn minutes_of(input: &Value) -> u32 {
    input
        .get(MINUTES.name)
        .and_then(Value::as_u64)
        .and_then(|minutes| u32::try_from(minutes).ok())
        .unwrap_or(DEFAULT_MINUTES)
        .clamp(1, MAX_MINUTES)
}

fn pc(call: PcCall) -> Request {
    Request::Pc { call }
}

fn bind_apps(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(pc(PcCall::Apps))
}

fn bind_read(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    if ReadFormat::of(params) == ReadFormat::Json {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            format!(
                "`{PC_READ}` has no `{}`: an app's words come only as quoted text",
                FORMAT.name
            ),
            Some(format!("forge_read(\"{PC_READ}\")")),
        ));
    }
    Ok(pc(PcCall::Read {
        find: str_of(params, FIND.name)
            .map(str::trim)
            .filter(|find| !find.is_empty())
            .map(str::to_owned),
    }))
}

fn bind_use(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let goal = str_of(input, GOAL.name).unwrap_or_default().trim();
    if goal.is_empty() {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            format!("`{PC_USE}` needs a goal the person can judge"),
            Some("say in one sentence what you will do in the app".to_owned()),
        ));
    }
    Ok(pc(PcCall::Use {
        app: str_of(input, APP.name)
            .unwrap_or_default()
            .trim()
            .to_owned(),
        goal: goal.to_owned(),
        minutes: minutes_of(input),
        seen: None,
    }))
}

fn bad_step(n: usize, why: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!("`{PC_ACT}` step {n}: {why}; nothing ran"),
        valid: PcVerb::ALL
            .iter()
            .map(|verb| verb.as_str().to_owned())
            .collect(),
        example: Some(format!(
            "forge_do(\"{PC_ACT}\", {{\"steps\": [{{\"do\": \"set_text\", \"at\": \"e7\", \"text\": \"milk\"}}]}})"
        )),
        next: None,
    }
}

fn step_of(n: usize, step: &Value) -> Result<PcAct, SurfaceError> {
    let fields = step
        .as_object()
        .ok_or_else(|| bad_step(n, "not an object"))?;
    if fields
        .keys()
        .any(|key| !["do", "at", "text", "replace"].contains(&key.as_str()))
    {
        return Err(bad_step(
            n,
            "only `do`, `at`, `text` and `replace` are known",
        ));
    }
    let word = str_of(step, "do").unwrap_or_default();
    let verb = PcVerb::ALL
        .into_iter()
        .find(|verb| verb.as_str() == word)
        .ok_or_else(|| bad_step(n, "`do` is not one of the valid words"))?;
    let at = str_of(step, "at")
        .and_then(|at| at.strip_prefix('e'))
        .and_then(|at| at.parse().ok())
        .ok_or_else(|| bad_step(n, "`at` is a ref from pc.read, like \"e5\""))?;
    let text = match (step.get("text"), verb) {
        (Some(Value::String(text)), PcVerb::SetText) => {
            if text.chars().count() > SET_TEXT_CHARS {
                return Err(bad_step(n, "`text` is over 2000 characters"));
            }
            Some(text.clone())
        }
        (_, PcVerb::SetText) => return Err(bad_step(n, "set_text needs `text`")),
        (Some(_), _) => return Err(bad_step(n, "only set_text takes `text`")),
        (None, _) => None,
    };
    let replace = match (step.get("replace"), verb) {
        (Some(Value::Bool(replace)), PcVerb::SetText) => *replace,
        (None, _) => false,
        (Some(_), _) => return Err(bad_step(n, "`replace` is true or false, for set_text only")),
    };
    Ok(PcAct {
        verb,
        at,
        text,
        replace,
    })
}

fn bind_act(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let steps = input
        .get(STEPS.name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if steps.is_empty() {
        return Err(bad_step(1, "there is no step"));
    }
    let steps = steps
        .iter()
        .enumerate()
        .map(|(n, step)| step_of(n + 1, step))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(pc(PcCall::Act { steps }))
}

fn bind_release(_input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(pc(PcCall::Release))
}

fn reply_of(reply: Reply, id: &str) -> Result<PcReply, SurfaceError> {
    match reply {
        Reply::Pc {
            reply: PcReply::Refused(err),
        } => Err(err),
        Reply::Pc { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn minutes_left(ends_ms: UnixMs, now_ms: UnixMs) -> i64 {
    (ends_ms.saturating_sub(now_ms).max(0) + 59_999) / 60_000
}

fn lease_line(lease: &PcLease, ctx: &RenderCtx) -> String {
    let whose = if ctx.caller == Some(lease.session) {
        "you may use".to_owned()
    } else {
        format!("session #{} is using", lease.session.0)
    };
    format!(
        "{whose} {} for {} min more",
        used_app(&lease.app),
        minutes_left(lease.ends_ms, ctx.now_ms)
    )
}

fn render_apps(
    reply: Reply,
    _params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let PcReply::Apps {
        rows,
        hidden,
        lease,
    } = reply_of(reply, PC_APPS)?
    else {
        return Err(unexpected_reply(PC_APPS));
    };
    let mut body = String::new();
    let mut shown = 0;
    for row in &rows {
        let line = format!(
            "{} · pid {} · {} window{}\n",
            cut(&row.name, APP_CHARS),
            row.pid,
            row.windows,
            if row.windows == 1 { "" } else { "s" }
        );
        if body.len() + line.len() > TEXT_CAP_BYTES - 1_000 {
            break;
        }
        body.push_str(&line);
        shown += 1;
    }
    let mut text = format!("{PC_APPS} · {} apps\n", rows.len());
    if !rows.is_empty() {
        text.push_str(&fence_untrusted("the names of open apps", &body));
    }
    if shown < rows.len() {
        text.push_str(&format!("… {} more\n", rows.len() - shown));
    }
    if hidden > 0 {
        let kinds = if cfg!(windows) {
            "parts of Windows and apps that run as administrator"
        } else {
            "parts of the system and apps with more rights than yours"
        };
        text.push_str(&format!(
            "{hidden} left out: Forge, browsers, terminals, code editors, password managers, {kinds} are never offered\n"
        ));
    }
    match &lease {
        Some(lease) => text.push_str(&lease_line(lease, ctx)),
        None => text.push_str(&format!(
            "next: forge_do(\"{PC_USE}\", {{\"app\", \"goal\"}})"
        )),
    }
    Ok(ReadOutcome {
        text,
        data: json!({ "apps": rows.len(), "hidden": hidden }),
        rev: ctx.rev,
        more: None,
    })
}

fn row_line(row: &PcRow) -> String {
    let mut line = format!(
        "{}e{} {}",
        " ".repeat(usize::from(row.depth).min(MAX_INDENT)),
        row.at,
        row.role
    );
    let name = cut(row.name.trim(), NAME_CHARS).replace('"', "'");
    if !name.is_empty() {
        line.push_str(&format!(" \"{name}\""));
    }
    if let Some(chars) = row.chars {
        line.push_str(&if chars > VALUE_CHARS {
            " · holds over 100,000 characters".to_owned()
        } else {
            format!(" · holds {chars} characters")
        });
    }
    if let Some(on) = row.on {
        line.push_str(if on { " · on" } else { " · off" });
    }
    if !row.enabled {
        line.push_str(" · disabled");
    }
    if !row.can.is_empty() {
        let can: Vec<&str> = row.can.iter().map(|verb| verb.as_str()).collect();
        line.push_str(&format!(" · {}", can.join(", ")));
    }
    line
}

fn render_view(view: &PcView, ctx: &RenderCtx) -> ReadOutcome {
    let mut body = String::new();
    let mut shown = 0;
    for row in &view.rows {
        let line = row_line(row);
        if body.len() + line.len() + 4 * (shown + 1) > TEXT_CAP_BYTES - 700 {
            break;
        }
        body.push_str(&line);
        body.push('\n');
        shown += 1;
    }
    let more = view.more || shown < view.rows.len();
    let mut text = format!(
        "{PC_READ} · {} · {shown} controls · {} min left\n",
        used_app(&view.app),
        minutes_left(view.ends_ms, ctx.now_ms)
    );
    if shown > 0 {
        text.push_str(&fence_untrusted(APP_SOURCE, &body));
    } else {
        text.push_str("no control matches\n");
    }
    text.push_str("password fields are left out; a field shows only how long its text is; a ref works for one pc.act, then read again");
    let next = more.then(|| format!("forge_read(\"{PC_READ}\", {{\"find\": \"part of a name\"}})"));
    if let Some(next) = &next {
        text.push_str(&format!("\nnot everything is shown: {next}"));
    }
    ReadOutcome {
        text,
        data: json!({ "controls": shown, "more": more }),
        rev: ctx.rev,
        more: next,
    }
}

fn render_read(
    reply: Reply,
    _params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(reply, PC_READ)? {
        PcReply::Read(view) => Ok(render_view(&view, ctx)),
        _ => Err(unexpected_reply(PC_READ)),
    }
}

fn done(text: String, data: Value) -> ActOutcome {
    ActOutcome {
        text,
        data,
        undo: None,
    }
}

fn render_use(reply: Reply, _input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let PcReply::Granted(lease) = reply_of(reply, PC_USE)? else {
        return Err(unexpected_reply(PC_USE));
    };
    Ok(done(
        format!(
            "{}; it ends with this answer, and earlier when the user works in the app or presses Stop\nnext: forge_read(\"{PC_READ}\")",
            lease_line(&lease, ctx)
        ),
        json!({ "minutes": minutes_left(lease.ends_ms, ctx.now_ms) }),
    ))
}

fn render_act(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let PcReply::Acted { app, steps } = reply_of(reply, PC_ACT)? else {
        return Err(unexpected_reply(PC_ACT));
    };
    Ok(done(
        format!(
            "{steps} step{} done in {}\nnext: forge_read(\"{PC_READ}\") to see what changed; the old refs ended",
            if steps == 1 { "" } else { "s" },
            used_app(&app)
        ),
        json!({ "steps": steps }),
    ))
}

fn render_release(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let PcReply::Released { app } = reply_of(reply, PC_RELEASE)? else {
        return Err(unexpected_reply(PC_RELEASE));
    };
    let text = match &app {
        Some(app) => format!("stopped using {}", used_app(app)),
        None => "no app was in use".to_owned(),
    };
    Ok(done(text, json!({ "released": app.is_some() })))
}

fn render_changed(event: &Event) -> Option<String> {
    let app = used_app(event.payload.get("app")?.as_str()?);
    match event.payload.get("state")?.as_str()? {
        "started" => Some(format!(
            "pc: using {app} for {} min",
            event.payload.get("minutes")?.as_u64()?
        )),
        _ => Some(format!(
            "pc: stopped using {app}: {}",
            cut(event.payload.get("why")?.as_str()?, 120)
        )),
    }
}
