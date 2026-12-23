use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use super::ansi::plain_lines;
use super::approval::Intent;
use super::catalogue::{ReadFormat, cut, echo, input_project, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::plugins::redact_secrets;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_term::{
    TermBytes, TermId, TermInfo, TermKind, TermReply, TermRequest, TermSize, TermSpec,
};
use crate::{Event, ProjectId, SessionId};

pub const FEATURE: &str = "terminal";
pub const TERMINALS: &str = "terminals";
pub const TERMINAL: &str = "terminal";
pub const TERMINAL_OUTPUT: &str = "terminal.output";
pub const TERMINAL_RUN: &str = "terminal.run";
pub const TERMINAL_OPEN: &str = "terminal.open";
pub const TERMINAL_INPUT: &str = "terminal.input";
pub const TERMINAL_CLOSE: &str = "terminal.close";

pub const TERMINAL_EXITED: &str = "terminal.exited";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(TERMINALS);
pub const EXPOSE_STATE: Exposure = Exposure::Resource(TERMINAL);
pub const EXPOSE_OUTPUT: Exposure = Exposure::Resource(TERMINAL_OUTPUT);
pub const EXPOSE_RUN: Exposure = Exposure::Action(TERMINAL_RUN);
pub const EXPOSE_OPEN: Exposure = Exposure::Action(TERMINAL_OPEN);
pub const EXPOSE_INPUT: Exposure = Exposure::Action(TERMINAL_INPUT);
pub const EXPOSE_CLOSE: Exposure = Exposure::Action(TERMINAL_CLOSE);

pub const LATER: &[&str] = &[];

pub const DEFAULT_LINES: usize = 40;
pub const TEXT_CAP_BYTES: usize = 8_000;
pub const LINE_CHARS: usize = 300;
pub const TERM_SIZE: TermSize = TermSize {
    cols: 120,
    rows: 40,
};
const ENTER: &str = "\r";
const ECHO_CHARS: usize = 80;
const CARD_CHARS: usize = 45_000;

const PROJECT: Prop = Prop {
    name: "project",
    ty: Ty::Int {
        min: i64::MIN,
        max: i64::MAX,
    },
    required: false,
    help: "project id; default this project",
};

const TERMINAL_ID: Prop = Prop {
    name: "terminal",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "terminal id from terminals",
};

const CWD: Prop = Prop {
    name: "cwd",
    ty: Ty::Str { max_len: 1024 },
    required: false,
    help: "folder inside the project, relative; default the project folder",
};

const RUN_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Unavailable,
];

const WRITE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
];

pub static RESOURCES: [ResourceSpec; 3] = [
    ResourceSpec {
        id: TERMINALS,
        feature: FEATURE,
        help: "Forge terminals here: id, kind, running or exit, opener",
        label: "Terminal list",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &["id", "kind", "state", "exit_code", "opened_by"],
        bind: bind_terminals,
        render: render_terminals,
    },
    ResourceSpec {
        id: TERMINAL,
        feature: FEATURE,
        help: "one terminal's state and exit code",
        label: "Terminal state",
        scope: Scope::Project,
        params: Schema {
            props: &[TERMINAL_ID],
        },
        fields: &["id", "kind", "state", "exit_code", "opened_by"],
        bind: bind_state,
        render: render_state,
    },
    ResourceSpec {
        id: TERMINAL_OUTPUT,
        feature: FEATURE,
        help: "a terminal's last lines as plain text, optionally filtered",
        label: "Terminal output",
        scope: Scope::Project,
        params: Schema {
            props: &[
                TERMINAL_ID,
                Prop {
                    name: "lines",
                    ty: Ty::Int { min: 1, max: 400 },
                    required: false,
                    help: "last lines to return, default 40",
                },
                Prop {
                    name: "grep",
                    ty: Ty::Str { max_len: 80 },
                    required: false,
                    help: "keep only lines containing this text, any case",
                },
            ],
        },
        fields: &["terminal", "total_lines", "matching", "lines"],
        bind: bind_output,
        render: render_output,
    },
];

pub static ACTIONS: [ActionSpec; 4] = [
    ActionSpec {
        id: TERMINAL_RUN,
        feature: FEATURE,
        help: "run a command in a visible terminal; asks like your shell; outlives your turn",
        label: "Run in terminal…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                Prop {
                    name: "command",
                    ty: Ty::Str { max_len: 2000 },
                    required: true,
                    help: "command line; for quick commands use your own shell",
                },
                CWD,
            ],
        },
        output: "terminal id",
        example: r#"{"command":"cargo test -p forge-ui"}"#,
        errors: RUN_ERRORS,
        undo: Undo::None,
        bind: bind_run,
        render: render_run,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: TERMINAL_OPEN,
        feature: FEATURE,
        help: "open an interactive shell in a Forge terminal",
        label: "Open terminal",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema { props: &[CWD] },
        output: "terminal id",
        example: "{}",
        errors: RUN_ERRORS,
        undo: Undo::None,
        bind: bind_open,
        render: render_open,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: TERMINAL_INPUT,
        feature: FEATURE,
        help: "type into a terminal you opened; asks unless it is a whole safe line",
        label: "Type into terminal…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                TERMINAL_ID,
                Prop {
                    name: "text",
                    ty: Ty::Str { max_len: 4096 },
                    required: true,
                    help: "text to type",
                },
                Prop {
                    name: "enter",
                    ty: Ty::Bool,
                    required: false,
                    help: "press Enter after the text",
                },
            ],
        },
        output: "written",
        example: r#"{"terminal":7,"text":"ls","enter":true}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_input,
        render: render_input,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: TERMINAL_CLOSE,
        feature: FEATURE,
        help: "close a terminal you opened and stop its processes",
        label: "Close terminal…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[TERMINAL_ID],
        },
        output: "closed",
        example: r#"{"terminal":7}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_close,
        render: render_close,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: TERMINAL_EXITED,
    feature: FEATURE,
    help: "a terminal in this project exited",
    hub_kind: "term.exited",
    render: render_exited,
}];

fn target(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn terminal_id(input: &Value, id: &str) -> Result<TermId, SurfaceError> {
    int_param(input, "terminal")
        .and_then(|n| u64::try_from(n).ok())
        .filter(|n| *n > 0)
        .map(TermId)
        .ok_or_else(|| {
            refusal(
                SurfaceErrorCode::BadInput,
                format!("`{id}` needs `terminal`, the id from the terminals resource"),
                Some("forge_read(\"terminals\")".to_owned()),
            )
        })
}

pub fn project_cwd(root: &Path, cwd: Option<&str>) -> Result<PathBuf, SurfaceError> {
    let Some(raw) = cwd.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(root.to_path_buf());
    };
    let outside = || {
        refusal(
            SurfaceErrorCode::NotAllowed,
            format!("cwd `{}` is outside the project", cut(raw, 80)),
            Some(
                "give a folder inside the project as a relative path without `..`, or leave cwd out"
                    .to_owned(),
            ),
        )
    };
    if raw.starts_with(['/', '\\']) {
        return Err(outside());
    }
    let mut joined = root.to_path_buf();
    for part in Path::new(raw).components() {
        match part {
            Component::Normal(name) => joined.push(name),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(outside());
            }
        }
    }
    Ok(joined)
}

fn open_request(
    input: &Value,
    ctx: &BindCtx,
    kind: TermKind,
    command: Option<String>,
) -> Result<Request, SurfaceError> {
    let cwd = project_cwd(&ctx.root, input.get("cwd").and_then(Value::as_str))?;
    Ok(Request::Term {
        request: TermRequest::Open {
            spec: TermSpec {
                project: ctx.project,
                cwd,
                kind,
                size: TERM_SIZE,
                command,
                opened_by: ctx.caller,
            },
        },
    })
}

fn bind_run(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let command = input
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .ok_or_else(|| {
            refusal(
                SurfaceErrorCode::BadInput,
                format!("`{TERMINAL_RUN}` needs a non-empty `command`"),
                Some(format!(
                    "forge_do(\"{TERMINAL_RUN}\", {})",
                    ACTIONS[0].example
                )),
            )
        })?;
    open_request(input, ctx, TermKind::Task, Some(command.to_owned()))
}

fn bind_open(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    open_request(input, ctx, TermKind::Shell, None)
}

fn bind_input(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let terminal = terminal_id(input, TERMINAL_INPUT)?;
    let mut data = input
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if input.get("enter").and_then(Value::as_bool) == Some(true) {
        data.push_str(ENTER);
    }
    if data.is_empty() {
        return Err(refusal(
            SurfaceErrorCode::BadInput,
            format!("`{TERMINAL_INPUT}` has nothing to type"),
            Some(format!(
                "give `text`, or `enter`: true; forge_do(\"{TERMINAL_INPUT}\", {})",
                ACTIONS[2].example
            )),
        ));
    }
    Ok(Request::Term {
        request: TermRequest::Input {
            terminal,
            data: TermBytes::new(data.into_bytes()),
        },
    })
}

pub(super) fn shown(text: &str) -> String {
    let mut out = String::new();
    for c in redact_secrets(text).chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if hidden {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn command_intent(action: &str, input: &Value) -> Intent {
    let text = |name: &str| shown(input.get(name).and_then(Value::as_str).unwrap_or_default());
    if action == TERMINAL_RUN {
        let command = text("command");
        let mut targets = vec![format!("Command: {}", cut(&command, CARD_CHARS))];
        if let Some(cwd) = echo(input, "cwd", ECHO_CHARS).filter(|cwd| !cwd.is_empty()) {
            targets.push(format!("Folder: {cwd}"));
        }
        return Intent {
            what: format!("Run `{}` in a Forge terminal", cut(&command, ECHO_CHARS)),
            targets,
            undo: None,
        };
    }
    let typed = text("text");
    let terminal = int_param(input, "terminal").unwrap_or_default();
    let enter = if input.get("enter").and_then(Value::as_bool) == Some(true) {
        "press Enter"
    } else {
        "do not press Enter"
    };
    Intent {
        what: format!(
            "Type `{}` in terminal #{terminal} and {enter}",
            cut(&typed, ECHO_CHARS)
        ),
        targets: vec![format!("Typed: {}", cut(&typed, CARD_CHARS))],
        undo: None,
    }
}

fn bind_close(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Term {
        request: TermRequest::Close {
            terminal: terminal_id(input, TERMINAL_CLOSE)?,
        },
    })
}

fn bind_terminals(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Term {
        request: TermRequest::List {
            project: target(params, ctx),
        },
    })
}

fn bind_state(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Term {
        request: TermRequest::State {
            terminal: terminal_id(params, TERMINAL)?,
        },
    })
}

fn bind_output(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Term {
        request: TermRequest::Snapshot {
            terminal: terminal_id(params, TERMINAL_OUTPUT)?,
        },
    })
}

fn kind_name(kind: TermKind) -> &'static str {
    match kind {
        TermKind::Shell => "shell",
        TermKind::DevServer => "dev",
        TermKind::Task => "task",
    }
}

fn state_text(info: &TermInfo) -> String {
    match &info.exit {
        None if info.running => "running".to_owned(),
        None => "idle".to_owned(),
        Some(exit) => match (&exit.code, &exit.signal) {
            (Some(code), _) => format!("exited {code}"),
            (None, Some(signal)) => format!("exited by signal {}", cut(signal, 20)),
            (None, None) => "exited".to_owned(),
        },
    }
}

fn opener_text(opened_by: Option<SessionId>, caller: Option<SessionId>) -> String {
    match (opened_by, caller) {
        (None, _) => "the user's".to_owned(),
        (Some(opener), Some(me)) if opener == me => "opened by you".to_owned(),
        (Some(opener), _) => format!("opened by session #{}", opener.0),
    }
}

fn terminal_line(info: &TermInfo, caller: Option<SessionId>) -> String {
    let shell = info
        .shell
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let what = match info.kind {
        TermKind::Shell => format!("shell {}", cut(shell, 20)),
        TermKind::DevServer | TermKind::Task => kind_name(info.kind).to_owned(),
    };
    format!(
        "#{} {what} · {} · {}",
        info.id.0,
        state_text(info),
        opener_text(info.opened_by, caller)
    )
}

fn terminal_data(info: &TermInfo) -> Value {
    json!({
        "id": info.id.0,
        "project": info.project.0,
        "kind": kind_name(info.kind),
        "state": state_text(info),
        "running": info.running,
        "exit_code": info.exit.as_ref().and_then(|e| e.code),
        "opened_by": info.opened_by.map(|s| s.0),
    })
}

fn render_terminals(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::Listed { mut terminals },
    } = reply
    else {
        return Err(unexpected_reply(TERMINALS));
    };
    terminals.sort_by_key(|t| t.id);
    let project = input_project(params)
        .or(ctx.only_project)
        .or_else(|| terminals.first().map(|t| t.project));
    let mut text = match project {
        Some(project) => format!("{TERMINALS} · project {} · rev {}", project.0, ctx.rev),
        None => format!("{TERMINALS} · rev {}", ctx.rev),
    };
    if terminals.is_empty() {
        text.push_str("\nno terminals open");
    }
    for info in &terminals {
        text.push('\n');
        text.push_str(&terminal_line(info, ctx.caller));
    }
    let data = json!({
        "project": project.map(|p| p.0),
        "rows": terminals.iter().map(terminal_data).collect::<Vec<_>>(),
    });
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

fn render_state(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::State { terminal },
    } = reply
    else {
        return Err(unexpected_reply(TERMINAL));
    };
    let data = terminal_data(&terminal);
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        format!(
            "{TERMINAL} · project {} · rev {}\n{}",
            terminal.project.0,
            ctx.rev,
            terminal_line(&terminal, ctx.caller)
        )
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

pub(crate) fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn render_output(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::Snapshot { terminal, data, .. },
    } = reply
    else {
        return Err(unexpected_reply(TERMINAL_OUTPUT));
    };
    let mut all = plain_lines(data.as_slice());
    while all.last().is_some_and(String::is_empty) {
        all.pop();
    }
    let total = all.len();
    let grep = params
        .get("grep")
        .and_then(Value::as_str)
        .filter(|g| !g.is_empty());
    if let Some(needle) = grep {
        let needle = needle.to_lowercase();
        all.retain(|line| line.to_lowercase().contains(&needle));
    }
    let matching = all.len();
    let want = int_param(params, "lines")
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(DEFAULT_LINES)
        .clamp(1, 400);
    let mut shown: Vec<String> = all
        .split_off(matching.saturating_sub(want))
        .iter()
        .map(|line| cut(line, LINE_CHARS))
        .collect();
    let mut bytes: usize = shown.iter().map(|l| l.len() + 1).sum();
    while bytes > TEXT_CAP_BYTES && shown.len() > 1 {
        bytes -= shown.remove(0).len() + 1;
    }
    let mut text = format!("{TERMINAL} #{} · {} lines", terminal.0, thousands(total));
    if let Some(needle) = grep {
        text.push_str(&format!(
            " · {} matching \"{}\"",
            thousands(matching),
            cut(needle, 80)
        ));
    }
    if !shown.is_empty() {
        let sep = if grep.is_some() { "," } else { " ·" };
        text.push_str(&format!("{sep} last {}", shown.len()));
    }
    for line in &shown {
        text.push('\n');
        text.push_str(line);
    }
    let earlier = matching - shown.len();
    let more = (earlier > 0 && want < 400).then(|| {
        let mut next = json!({"terminal": terminal.0, "lines": 400});
        if let (Some(g), Some(map)) = (grep, next.as_object_mut()) {
            map.insert("grep".to_owned(), json!(g));
        }
        format!("forge_read(\"{TERMINAL_OUTPUT}\", {next})")
    });
    if let Some(more) = &more {
        text.push_str(&format!("\n… {earlier} earlier: {more}"));
    }
    let data = json!({
        "terminal": terminal.0,
        "total_lines": total,
        "matching": matching,
        "lines": shown,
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

fn render_run(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::Opened { terminal },
    } = reply
    else {
        return Err(unexpected_reply(TERMINAL_RUN));
    };
    let id = terminal.id.0;
    let command = echo(input, "command", ECHO_CHARS).unwrap_or_default();
    let place = echo(input, "cwd", ECHO_CHARS)
        .filter(|cwd| !cwd.is_empty())
        .unwrap_or_else(|| "the project folder".to_owned());
    Ok(ActOutcome {
        text: format!(
            "terminal #{id} running \"{command}\" in {place}, where the user can see it\nwhen it ends: forge_wait([\"{TERMINAL_EXITED}\"]) then forge_read(\"{TERMINAL_OUTPUT}\", {{\"terminal\": {id}, \"grep\": \"error\"}})"
        ),
        data: json!({"terminal": id, "kind": kind_name(terminal.kind)}),
        undo: None,
    })
}

fn render_open(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::Opened { terminal },
    } = reply
    else {
        return Err(unexpected_reply(TERMINAL_OPEN));
    };
    let id = terminal.id.0;
    Ok(ActOutcome {
        text: format!(
            "terminal #{id} shell opened\ntype: forge_do(\"{TERMINAL_INPUT}\", {{\"terminal\": {id}, \"text\": \"ls\", \"enter\": true}}) then forge_read(\"{TERMINAL_OUTPUT}\", {{\"terminal\": {id}}})"
        ),
        data: json!({"terminal": id, "kind": kind_name(terminal.kind)}),
        undo: None,
    })
}

fn render_input(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::Written,
    } = reply
    else {
        return Err(unexpected_reply(TERMINAL_INPUT));
    };
    let id = int_param(input, "terminal").unwrap_or_default();
    Ok(ActOutcome {
        text: format!(
            "typed into terminal #{id}; read the result with forge_read(\"{TERMINAL_OUTPUT}\", {{\"terminal\": {id}}})"
        ),
        data: json!({"written": true}),
        undo: None,
    })
}

fn render_close(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::Term {
        reply: TermReply::Closed,
    } = reply
    else {
        return Err(unexpected_reply(TERMINAL_CLOSE));
    };
    let id = int_param(input, "terminal").unwrap_or_default();
    Ok(ActOutcome {
        text: format!("closed terminal #{id} and stopped its processes"),
        data: json!({"closed": true}),
        undo: None,
    })
}

fn render_exited(event: &Event) -> Option<String> {
    let id = event.payload.get("terminal")?.as_u64()?;
    let exit = event.payload.get("exit")?;
    let how = match (
        exit.get("code").and_then(Value::as_u64),
        exit.get("signal").and_then(Value::as_str),
    ) {
        (Some(code), _) => format!("code {code}"),
        (None, Some(signal)) => format!("signal {}", cut(signal, 20)),
        (None, None) => "no code".to_owned(),
    };
    Some(format!("terminal #{id} exited · {how}"))
}
