use serde_json::{Value, json};

use super::catalogue::{ReadFormat, age, cut, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::{Exposure, NotForAgents};
use super::fence::fence_untrusted;
use super::plugins::redact_secrets;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::UnixMs;
use crate::ipc::{Reply, Request};
use crate::ipc_health::{
    CheckResult, CrashRow, DoctorReport, HealthCall, HealthReply, NOT_BUILT, UpdateStatus,
};
use crate::ipc_m8::CallRefusal;

pub const FEATURE: &str = "health";

pub const DOCTOR: &str = "doctor";
pub const CRASH_REPORTS: &str = "crash.reports";
pub const UPDATES: &str = "updates";
pub const UPDATES_CHECK: &str = "updates.check";
pub const DATA_MOVE: &str = "app.data.move";
pub const DATA_MOVE_PERSON: &str = "Settings › General";
pub const STOP_AGENTS_FIRST: &str = "Stop the running agents first";

pub const HEALTH_PERSON: &str = "Settings › Updates";
pub const RELEASE_NOTES_SOURCE: &str = "GitHub release notes";

pub const EXPOSE_DOCTOR: Exposure = Exposure::Resource(DOCTOR);
pub const EXPOSE_CRASH_REPORTS: Exposure = Exposure::Resource(CRASH_REPORTS);
pub const EXPOSE_UPDATES: Exposure = Exposure::Resource(UPDATES);
pub const EXPOSE_UPDATES_CHECK: Exposure = Exposure::Action(UPDATES_CHECK);
pub const EXPOSE_DATA_MOVE: Exposure = Exposure::Action(DATA_MOVE);

pub const EXPOSE_CRASH_SUMMARY: Exposure = Exposure::NotForAgents(NotForAgents::WindowHost);
pub const EXPOSE_CRASH_ACK: Exposure = Exposure::NotForAgents(NotForAgents::PeopleOnly);

pub const LATER: &[&str] = &[];

pub const DOCTOR_CAP_BYTES: usize = 6_000;
pub const CRASH_LIST_CAP_BYTES: usize = 1_200;
pub const CRASH_BODY_CAP_BYTES: usize = 8 * 1024;
pub const UPDATES_CAP_BYTES: usize = 600;
pub const NOTES_CAP_BYTES: usize = 4 * 1024;

const CUT_MARK: &str = "\n[report cut to fit]\n";
const CRASH_ROWS_SHOWN: usize = 10;
const FIRST_LINE_CHARS: usize = 160;
const PROBLEM_CHARS: usize = 200;
const NAME_CHARS: usize = 120;

const CRASH_NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 120 },
    required: false,
    help: "a report's file name from the list; omit to list the newest reports",
};

const MOVE_TO: Prop = Prop {
    name: "to",
    ty: Ty::Str { max_len: 1024 },
    required: true,
    help: "the empty folder the data moves to, as a full path",
};

const CRASH_PARAMS: Schema = Schema {
    props: &[CRASH_NAME],
};

const CHECK_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::Unavailable,
];

pub static RESOURCES: [ResourceSpec; 3] = [
    ResourceSpec {
        id: DOCTOR,
        feature: FEATURE,
        help: "one health report of this install, daemon, store, engines and tools",
        label: "Show the doctor report",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "forge", "paths", "ipc", "store", "engines", "vault", "tools", "web", "remote",
            "updates", "crashes", "problems",
        ],
        bind: bind_doctor,
        render: render_doctor,
    },
    ResourceSpec {
        id: CRASH_REPORTS,
        feature: FEATURE,
        help: "crash reports saved on this computer, newest first; never uploaded",
        label: "Show crash reports",
        scope: Scope::App,
        params: CRASH_PARAMS,
        fields: &["name", "at_ms", "process", "first_line", "bytes"],
        bind: bind_crashes,
        render: render_crashes,
    },
    ResourceSpec {
        id: UPDATES,
        feature: FEATURE,
        help: "update switch, version and last check; reading never uses the network",
        label: "Show update status",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "switch_on",
            "current",
            "install_dir",
            "last_check_ms",
            "result",
            "checking",
        ],
        bind: bind_updates,
        render: render_updates,
    },
];

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: UPDATES_CHECK,
        feature: FEATURE,
        help: "ask GitHub once whether a newer Forge exists; the card says it is one call",
        label: "Check for updates now",
        class: Class::External,
        scope: Scope::App,
        input: Schema::EMPTY,
        output: "the update status",
        example: "{}",
        errors: CHECK_ERRORS,
        undo: Undo::None,
        bind: bind_check,
        render: render_check,
        self_service: false,
        person: Some(HEALTH_PERSON),
    },
    ActionSpec {
        id: DATA_MOVE,
        feature: FEATURE,
        help: "move the data folder; Forge closes, copies, checks and reopens; people only",
        label: "Move data folder…",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema { props: &[MOVE_TO] },
        output: "the folder Forge moves to",
        example: r#"{"to": "D:\\Forge data"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Busy,
        ],
        undo: Undo::None,
        bind: bind_move,
        render: render_move,
        self_service: false,
        person: Some(DATA_MOVE_PERSON),
    },
];

pub static EVENTS: [EventSpec; 0] = [];

fn bind_doctor(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Health {
        call: HealthCall::Doctor,
    })
}

fn bind_crashes(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Ok(Request::Health {
        call: HealthCall::CrashReports { name },
    })
}

fn bind_updates(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Health {
        call: HealthCall::Updates,
    })
}

fn bind_check(_input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Health {
        call: HealthCall::UpdateCheck,
    })
}

pub fn clock(ms: UnixMs) -> String {
    let secs = (ms / 1000).rem_euclid(86_400);
    format!("{:02}:{:02} UTC", secs / 3_600, (secs % 3_600) / 60)
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1024 && unit + 1 < UNITS.len() {
        value /= 1024;
        unit += 1;
    }
    format!("{value} {}", UNITS[unit])
}

pub fn health_refusal(refusal: &CallRefusal) -> SurfaceError {
    let person = || Some(format!("ask the user: {HEALTH_PERSON}"));
    match refusal {
        CallRefusal::PeopleOnly { .. } => SurfaceError {
            code: SurfaceErrorCode::NotAllowed,
            message: "an agent checks for updates only after the user allows it on a card"
                .to_owned(),
            valid: Vec::new(),
            example: None,
            next: person(),
        },
        CallRefusal::Busy { what } => SurfaceError {
            code: SurfaceErrorCode::Busy,
            message: cut(what, PROBLEM_CHARS),
            valid: Vec::new(),
            example: None,
            next: Some("wait a minute, then read `updates`".to_owned()),
        },
        CallRefusal::NotFound { what } => SurfaceError {
            code: SurfaceErrorCode::NotFound,
            message: format!("{} was not found", cut(what, NAME_CHARS)),
            valid: Vec::new(),
            example: None,
            next: None,
        },
        CallRefusal::Exists { .. }
        | CallRefusal::Stale { .. }
        | CallRefusal::Invalid { .. }
        | CallRefusal::TooLarge { .. }
        | CallRefusal::Failed { .. } => super::verify::refusal_error(refusal, None),
    }
}

fn unavailable(reason: &str) -> SurfaceError {
    let next =
        (reason == NOT_BUILT).then(|| "this Forge build has no health checks yet".to_owned());
    SurfaceError {
        code: SurfaceErrorCode::Unavailable,
        message: cut(reason, PROBLEM_CHARS),
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn no_such_crash(name: &str, valid: &[String]) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::NotFound,
        message: format!("no crash report \"{}\"", cut(name, NAME_CHARS)),
        valid: valid.iter().map(|v| cut(v, NAME_CHARS)).collect(),
        example: Some("forge_read(\"crash.reports\", {})".to_owned()),
        next: Some("read crash.reports without a name to list the newest".to_owned()),
    }
}

fn health_reply(reply: Reply, id: &str) -> Result<HealthReply, SurfaceError> {
    match reply {
        Reply::Health { reply } => match reply {
            HealthReply::Refused(refusal) => Err(health_refusal(&refusal)),
            HealthReply::Unavailable { reason } => Err(unavailable(&reason)),
            HealthReply::NoSuchCrash { name, valid } => Err(no_such_crash(&name, &valid)),
            HealthReply::Doctor(_)
            | HealthReply::Crashes(_)
            | HealthReply::CrashSummary(_)
            | HealthReply::Crash { .. }
            | HealthReply::Updates(_)
            | HealthReply::MoveBlockers(_) => Ok(reply),
        },
        _ => Err(unexpected_reply(id)),
    }
}

fn finish(text: String, data: Value, params: &Value, ctx: &RenderCtx, cap: usize) -> ReadOutcome {
    let json = ReadFormat::of(params) == ReadFormat::Json;
    let (text, more) = if json {
        (data.to_string(), None)
    } else if text.len() > cap {
        let mut end = cap;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        (
            text[..end].to_owned(),
            Some("cut to fit; read with format json".to_owned()),
        )
    } else {
        (text, None)
    };
    ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    }
}

fn without_notes(status: &UpdateStatus) -> UpdateStatus {
    let mut status = status.clone();
    if let CheckResult::Available { name, notes, .. } = &mut status.result {
        name.clear();
        notes.clear();
    }
    status
}

fn result_line(result: &CheckResult) -> String {
    match result {
        CheckResult::Never => "never checked".to_owned(),
        CheckResult::UpToDate { latest } => {
            format!("up to date (latest {})", cut(latest, 40))
        }
        CheckResult::Available { version, .. } => format!(
            "Forge {} is available (a person opens the releases page in {HEALTH_PERSON})",
            cut(version, 40)
        ),
        CheckResult::NoPublicRelease => "no public release found".to_owned(),
        CheckResult::Limited { until_ms } => {
            format!("GitHub is limiting checks until {}", clock(*until_ms))
        }
        CheckResult::Failed { why } => format!(
            "could not check: {}",
            cut(&redact_secrets(why), PROBLEM_CHARS)
        ),
    }
}

pub fn updates_line(status: &UpdateStatus, now_ms: UnixMs) -> String {
    let switch = if status.switch_on {
        "on · checks once a day".to_owned()
    } else {
        "off · Forge never checks on its own".to_owned()
    };
    let when = status.last_check_ms.map_or_else(String::new, |at| {
        format!("last check {} ago: ", age(now_ms, at))
    });
    let busy = if status.checking {
        " · checking now"
    } else {
        ""
    };
    format!(
        "{switch} · {} · {when}{}{busy}",
        cut(&status.current, 40),
        result_line(&status.result)
    )
}

pub fn updates_text(status: &UpdateStatus, now_ms: UnixMs) -> String {
    let mut text = format!("{UPDATES}: {}", updates_line(status, now_ms));
    if text.len() > UPDATES_CAP_BYTES {
        text = cut(&text, UPDATES_CAP_BYTES);
    }
    if let CheckResult::Available { name, notes, .. } = &status.result {
        let body = format!("{}\n{}", cut(name, NAME_CHARS), notes_text(notes));
        text.push('\n');
        text.push_str(fence_untrusted(RELEASE_NOTES_SOURCE, body.trim_end()).trim_end());
    }
    text
}

fn notes_text(notes: &str) -> String {
    let mut out = String::new();
    for c in notes.chars() {
        let next = if c == '\n' || !c.is_control() { c } else { ' ' };
        if out.len() + next.len_utf8() > NOTES_CAP_BYTES {
            out.push('…');
            break;
        }
        out.push(next);
    }
    out
}

pub fn updates_data(status: &UpdateStatus) -> Value {
    let result = match &status.result {
        CheckResult::Available {
            version,
            name,
            notes,
            page,
            published_ms,
        } => json!({
            "state": "available",
            "version": version,
            "page": page,
            "published_ms": published_ms,
            "notes_untrusted": fence_untrusted(
                RELEASE_NOTES_SOURCE,
                &format!("{}\n{}", cut(name, NAME_CHARS), notes_text(notes)),
            ),
        }),
        other => serde_json::to_value(other).unwrap_or(Value::Null),
    };
    json!({
        "switch_on": status.switch_on,
        "current": status.current,
        "install_dir": status.install_dir,
        "last_check_ms": status.last_check_ms,
        "result": result,
        "checking": status.checking,
    })
}

fn crash_line(row: &CrashRow, now_ms: UnixMs) -> String {
    format!(
        "{} ago · {} · {} · {}",
        age(now_ms, row.at_ms),
        cut(&row.process, 20),
        cut(&redact_secrets(&row.first_line), FIRST_LINE_CHARS),
        cut(&row.name, NAME_CHARS)
    )
}

fn crash_row_data(row: &CrashRow) -> Value {
    json!({
        "name": row.name,
        "at_ms": row.at_ms,
        "process": row.process,
        "first_line": cut(&redact_secrets(&row.first_line), FIRST_LINE_CHARS),
        "bytes": row.bytes,
    })
}

fn doctor_text(report: &DoctorReport, now_ms: UnixMs, rev: u64) -> String {
    let problems = report.problems.len();
    let mut text = if problems == 0 {
        format!(
            "{DOCTOR}: ok · Forge {} · rev {rev}",
            cut(&report.forge.version, 40)
        )
    } else {
        format!(
            "{DOCTOR}: {problems} problem{} · Forge {} · rev {rev}",
            if problems == 1 { "" } else { "s" },
            cut(&report.forge.version, 40)
        )
    };
    for problem in &report.problems {
        text.push_str(&format!(
            "\n! {} · {} · next: {}",
            cut(&problem.section, 30),
            cut(&redact_secrets(&problem.text), PROBLEM_CHARS),
            cut(&redact_secrets(&problem.next), PROBLEM_CHARS)
        ));
    }
    let forge = &report.forge;
    let build = forge
        .build
        .as_deref()
        .map_or_else(String::new, |b| format!(" build {}", cut(b, 40)));
    let drive = if forge.dev_ui_drive {
        " · dev-ui-drive ON"
    } else {
        ""
    };
    text.push_str(&format!(
        "\nforge: {}{build} · protocol {} · schema {} · {} {}{drive}",
        cut(&forge.version, 40),
        forge.protocol,
        forge.schema,
        cut(&forge.os, 20),
        cut(&forge.arch, 20)
    ));
    let paths = &report.paths;
    let free = paths
        .free_data_bytes
        .map_or_else(String::new, |free| format!(", {} free", size(free)));
    let capped = if paths.walk_capped { "+" } else { "" };
    let installed = if paths.installed {
        "installed in"
    } else {
        "running from"
    };
    text.push_str(&format!(
        "\npaths: data {} {}{capped}{free} (logs {}, tmp {}) · {installed} {}",
        cut(&paths.data_dir, 120),
        size(paths.data_bytes),
        size(paths.logs_bytes),
        size(paths.tmp_bytes),
        cut(&paths.install_dir, 120)
    ));
    let ipc = &report.ipc;
    let who = match (ipc.pid, ipc.clients) {
        (Some(pid), Some(clients)) => format!(" (pid {pid}, {clients} clients)"),
        (Some(pid), None) => format!(" (pid {pid})"),
        (None, _) => String::new(),
    };
    text.push_str(&format!("\nipc: daemon {}{who}", cut(&ipc.state, 40)));
    let store = &report.store;
    let store_state = match (&store.error, store.exists, store.quick_check_ok) {
        (Some(error), ..) => format!("error: {}", cut(&redact_secrets(error), PROBLEM_CHARS)),
        (None, false, _) => "no database yet".to_owned(),
        (None, true, true) => "ok".to_owned(),
        (None, true, false) => "check failed".to_owned(),
    };
    text.push_str(&format!(
        "\nstore: schema {} of {} · {} · {store_state}",
        store.schema_version,
        store.supported,
        cut(&store.journal_mode, 20)
    ));
    match &report.engines {
        None => text.push_str("\nengines: daemon not running"),
        Some(engines) => {
            let list: Vec<String> = engines
                .iter()
                .map(|engine| {
                    format!(
                        "{} {} {}",
                        cut(&engine.kind, 30),
                        engine
                            .version
                            .as_deref()
                            .map_or_else(String::new, |v| cut(v, 30)),
                        engine.state.as_str()
                    )
                    .replace("  ", " ")
                })
                .collect();
            text.push_str(&format!("\nengines: {}", list.join(", ")));
        }
    }
    text.push_str(&format!(
        "\nvault: {}, {} entries",
        report.vault.state.as_str(),
        report.vault.entries
    ));
    let tools: Vec<String> = report
        .tools
        .iter()
        .map(|tool| {
            format!(
                "{} {} (pinned {})",
                cut(&tool.name, 30),
                tool.installed.as_deref().unwrap_or("not installed"),
                tool.pinned.as_deref().unwrap_or("no pin")
            )
        })
        .collect();
    text.push_str(&format!(
        "\ntools: {}",
        if tools.is_empty() {
            "none installed".to_owned()
        } else {
            tools.join(", ")
        }
    ));
    text.push_str(&format!(
        "\nweb: {}",
        report.web.webview.as_deref().map_or_else(
            || "no web view found".to_owned(),
            |v| format!("web view {}", cut(v, 60))
        )
    ));
    match &report.remote {
        None => text.push_str("\nremote: daemon not running"),
        Some(remote) => text.push_str(&format!(
            "\nremote: {} · {} · {} phones",
            cut(&remote.mode, 20),
            if remote.listening {
                "listening"
            } else {
                "not listening"
            },
            remote.phones
        )),
    }
    text.push_str(&format!(
        "\nupdates: {}",
        updates_line(&without_notes(&report.updates), now_ms)
    ));
    let crashes = &report.crashes;
    let newest = crashes.newest.as_ref().map_or_else(String::new, |row| {
        format!(
            ", newest {} ago {}",
            age(now_ms, row.at_ms),
            cut(&row.process, 20)
        )
    });
    let unclean = if crashes.closed_unexpectedly {
        " · closed unexpectedly last time"
    } else {
        ""
    };
    text.push_str(&format!("\ncrashes: {}{newest}{unclean}", crashes.count));
    text
}

fn render_doctor(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let HealthReply::Doctor(report) = health_reply(reply, DOCTOR)? else {
        return Err(unexpected_reply(DOCTOR));
    };
    let mut report = *report;
    report.updates = without_notes(&report.updates);
    let text = doctor_text(&report, ctx.now_ms, ctx.rev);
    let data = serde_json::to_value(&report).unwrap_or(Value::Null);
    Ok(finish(text, data, params, ctx, DOCTOR_CAP_BYTES))
}

fn cut_body(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut end = cap.saturating_sub(CUT_MARK.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{CUT_MARK}", text.get(..end).unwrap_or_default())
}

fn render_crashes(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    match health_reply(reply, CRASH_REPORTS)? {
        HealthReply::Crashes(rows) => {
            let mut text = format!("{CRASH_REPORTS}: {} · rev {}", rows.len(), ctx.rev);
            for row in rows.iter().take(CRASH_ROWS_SHOWN) {
                text.push('\n');
                text.push_str(&crash_line(row, ctx.now_ms));
            }
            let data = json!({
                "total": rows.len(),
                "rows": rows.iter().take(CRASH_ROWS_SHOWN).map(crash_row_data).collect::<Vec<_>>(),
            });
            let mut out = finish(text, data, params, ctx, CRASH_LIST_CAP_BYTES);
            if rows.len() > CRASH_ROWS_SHOWN {
                out.more = Some(format!(
                    "{} older reports not shown",
                    rows.len() - CRASH_ROWS_SHOWN
                ));
            }
            Ok(out)
        }
        HealthReply::Crash { name, text } => {
            let body = cut_body(&redact_secrets(&text), CRASH_BODY_CAP_BYTES);
            let data = json!({"name": name, "text": body});
            let shown = format!("{CRASH_REPORTS}: {}\n{body}", cut(&name, NAME_CHARS));
            Ok(finish(shown, data, params, ctx, CRASH_BODY_CAP_BYTES))
        }
        HealthReply::Doctor(_)
        | HealthReply::Updates(_)
        | HealthReply::CrashSummary(_)
        | HealthReply::MoveBlockers(_) => Err(unexpected_reply(CRASH_REPORTS)),
        HealthReply::Refused(refusal) => Err(health_refusal(&refusal)),
        HealthReply::Unavailable { reason } => Err(unavailable(&reason)),
        HealthReply::NoSuchCrash { name, valid } => Err(no_such_crash(&name, &valid)),
    }
}

fn render_updates(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let HealthReply::Updates(status) = health_reply(reply, UPDATES)? else {
        return Err(unexpected_reply(UPDATES));
    };
    let text = updates_text(&status, ctx.now_ms);
    let data = updates_data(&status);
    Ok(finish(
        text,
        data,
        params,
        ctx,
        UPDATES_CAP_BYTES + NOTES_CAP_BYTES + 400,
    ))
}

fn render_check(reply: Reply, _input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let HealthReply::Updates(status) = health_reply(reply, UPDATES_CHECK)? else {
        return Err(unexpected_reply(UPDATES_CHECK));
    };
    Ok(ActOutcome {
        text: format!("checked · {}", updates_text(&status, ctx.now_ms)),
        data: updates_data(&status),
        undo: None,
    })
}

fn move_target(input: &Value) -> Result<String, SurfaceError> {
    let to = input
        .get("to")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if !std::path::Path::new(to).is_absolute() {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!("`to` must be a full folder path, not {to:?}"),
            valid: Vec::new(),
            example: Some(format!(
                r#"forge_do("{DATA_MOVE}", {{"to": "D:\\Forge data"}})"#
            )),
            next: Some("choose the folder with Move… in Settings › General".to_owned()),
        });
    }
    Ok(to.to_owned())
}

fn bind_move(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let to = move_target(input)?;
    Ok(Request::Health {
        call: HealthCall::MoveCheck { to },
    })
}

fn render_move(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let HealthReply::MoveBlockers(blockers) = health_reply(reply, DATA_MOVE)? else {
        return Err(unexpected_reply(DATA_MOVE));
    };
    if !blockers.is_empty() {
        let what: Vec<&str> = blockers.iter().map(|b| b.what.as_str()).collect();
        let next: Vec<&str> = blockers.iter().map(|b| b.next.as_str()).collect();
        return Err(SurfaceError {
            code: SurfaceErrorCode::Busy,
            message: format!("the data folder cannot move now: {}", what.join("; ")),
            valid: Vec::new(),
            example: None,
            next: Some(next.join(". ")),
        });
    }
    let to = move_target(input)?;
    Ok(ActOutcome {
        text: format!("nothing is running; Forge closes, copies its data to {to} and reopens"),
        data: json!({ "to": to }),
        undo: None,
    })
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &HealthCall) -> Exposure {
    match call {
        HealthCall::Doctor => EXPOSE_DOCTOR,
        HealthCall::CrashReports { .. } => EXPOSE_CRASH_REPORTS,
        HealthCall::Updates => EXPOSE_UPDATES,
        HealthCall::UpdateCheck => EXPOSE_UPDATES_CHECK,
        HealthCall::CrashSummary => EXPOSE_CRASH_SUMMARY,
        HealthCall::AckCrash { .. } => EXPOSE_CRASH_ACK,
        HealthCall::MoveCheck { .. } => EXPOSE_DATA_MOVE,
    }
}
