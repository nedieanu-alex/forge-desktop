use serde_json::{Value, json};

use super::catalogue::{cut, finish, tokens, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use super::verify::refusal_error;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{InfoCall, InfoReply};
use crate::views_m8::{PlanLimitsView, TurnKind, UsageWho, UsageWindow};

pub const FEATURE: &str = "app";
pub const PLAN_USAGE: &str = "plan.usage";
pub const INSTALLS: &str = "installs";
pub const INSTALL_REMOVE: &str = "install.remove";
pub const INSTALL_MOVE: &str = "install.move";
pub const AGENT_TOOLS: &str = "agent.tools";
pub const APP_VERSION: &str = "app.version";
pub const USAGE_AGENTS: &str = "usage.agents";
pub const USAGE_LIMITS: &str = "usage.limits";
pub const USAGE_LIMITS_REFRESH: &str = "usage.limits.refresh";
const LIMIT_ENGINES_SHOWN: usize = 12;
const USAGE_CAP: usize = super::sessions::TEXT_CAP_BYTES;
const USAGE_AGENT_ROWS_SHOWN: usize = 24;

pub const LATER: &[&str] = &[];

const INSTALL_PERSON: &str = "the user can do this in Settings, Tools";
const LIMITS_PERSON: &str = "the user can press Check again in the Usage window";
const USAGE_ROWS_SHOWN: usize = 15;
const TOOLS_SHOWN: usize = 12;

const TOOL: Prop = Prop {
    name: "tool",
    ty: Ty::Str { max_len: 120 },
    required: true,
    help: "the tool's name as `installs` lists it",
};

const TO: Prop = Prop {
    name: "to",
    ty: Ty::Str { max_len: 1024 },
    required: true,
    help: "the new absolute folder for the tool",
};

const USAGE_SESSION: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "lead session id; default your own",
};

const USAGE_WINDOW: Prop = Prop {
    name: "window",
    ty: Ty::Enum(&["session", "today", "week"]),
    required: false,
    help: "session (default), today since midnight, or week (last 7 days)",
};

const ADMIN_ERRORS: &[SurfaceErrorCode] = &[SurfaceErrorCode::NotAllowed];

pub static ACTIONS: [ActionSpec; 3] = [
    ActionSpec {
        id: INSTALL_REMOVE,
        feature: FEATURE,
        help: "delete an installed tool's files; the card names the tool",
        label: "Remove an installed tool",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema { props: &[TOOL] },
        output: "removed tool name",
        example: r#"{"tool": "codegraph"}"#,
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_remove,
        render: render_remove,
        self_service: false,
        person: Some(INSTALL_PERSON),
    },
    ActionSpec {
        id: INSTALL_MOVE,
        feature: FEATURE,
        help: "move an installed tool to another folder; the card shows both folders",
        label: "Move an installed tool",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema { props: &[TOOL, TO] },
        output: "new folder",
        example: r#"{"tool": "codegraph", "to": "/tools/codegraph"}"#,
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_move,
        render: render_move,
        self_service: false,
        person: Some(INSTALL_PERSON),
    },
    ActionSpec {
        id: USAGE_LIMITS_REFRESH,
        feature: FEATURE,
        help: "ask the installed engines how much of their plans is left; starts their programs",
        label: "Check plan limits again",
        class: Class::External,
        scope: Scope::App,
        input: Schema::EMPTY,
        output: "the plan limits",
        example: "{}",
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_limits_refresh,
        render: render_limits_refresh,
        self_service: false,
        person: Some(LIMITS_PERSON),
    },
];

pub static RESOURCES: [ResourceSpec; 6] = [
    ResourceSpec {
        id: PLAN_USAGE,
        feature: FEATURE,
        help: "tokens used per engine and session, summed from turns",
        label: "Show plan usage",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "engine",
            "session",
            "turns",
            "input_tokens",
            "output_tokens",
        ],
        bind: bind_usage,
        render: render_usage,
    },
    ResourceSpec {
        id: INSTALLS,
        feature: FEATURE,
        help: "tools Forge or agents installed, with folder, size and version",
        label: "Show installed tools",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["tool", "version", "path", "bytes", "removable"],
        bind: bind_installs,
        render: render_installs,
    },
    ResourceSpec {
        id: AGENT_TOOLS,
        feature: FEATURE,
        help: "the tools each kind of turn gets, with token cost",
        label: "Show agent tools",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["kind", "tools", "tokens"],
        bind: bind_agent_tools,
        render: render_agent_tools,
    },
    ResourceSpec {
        id: APP_VERSION,
        feature: FEATURE,
        help: "Forge's version, protocol, schema and data folder",
        label: "Show app version",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["version", "build", "protocol", "schema", "data_dir"],
        bind: bind_version,
        render: render_version,
    },
    ResourceSpec {
        id: USAGE_AGENTS,
        feature: FEATURE,
        help: "tokens per agent, the lead and each head, for a time window",
        label: "Show usage per agent",
        scope: Scope::Session,
        params: Schema {
            props: &[USAGE_SESSION, USAGE_WINDOW],
        },
        fields: &["who", "label", "engine", "input", "output", "reported"],
        bind: bind_usage_agents,
        render: render_usage_agents,
    },
    ResourceSpec {
        id: USAGE_LIMITS,
        feature: FEATURE,
        help: "what is left of each engine's plan and when it resets, as last known",
        label: "Show plan limits",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "engine",
            "captured_ms",
            "windows",
            "tokens_today",
            "problem",
        ],
        bind: bind_limits,
        render: render_limits,
    },
];

pub static EVENTS: [EventSpec; 0] = [];

fn text_of(input: &Value, name: &str) -> String {
    input
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn bind_remove(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::InstallRemove {
            tool: text_of(input, "tool"),
        },
    })
}

fn bind_move(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::InstallMove {
            tool: text_of(input, "tool"),
            to: text_of(input, "to"),
        },
    })
}

fn bind_usage(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::PlanUsage,
    })
}

fn bind_limits(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::PlanLimits,
    })
}

fn bind_limits_refresh(_input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::PlanLimitsRefresh,
    })
}

fn bind_installs(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::Installs,
    })
}

fn bind_agent_tools(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::AgentTools,
    })
}

fn bind_version(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Info {
        call: InfoCall::Version,
    })
}

fn bind_usage_agents(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let window = match params.get("window").and_then(Value::as_str) {
        Some("today") => UsageWindow::Today,
        Some("week") => UsageWindow::Week,
        Some(_) | None => UsageWindow::Session,
    };
    let lead = ctx
        .session
        .as_ref()
        .filter(|found| !found.is_head)
        .map(|found| found.row.session.id)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`usage.agents` reads one lead session; name it".to_owned(),
            valid: Vec::new(),
            example: Some(
                r#"forge_read("usage.agents", {"session": 42, "window": "today"})"#.to_owned(),
            ),
            next: Some("a head asks its lead; a person names the lead session".to_owned()),
        })?;
    Ok(Request::Info {
        call: InfoCall::UsageByAgent { lead, window },
    })
}

fn refused(reply: InfoReply, id: &str) -> SurfaceError {
    match reply {
        InfoReply::Refused(refusal) => refusal_error(&refusal, Some(INSTALL_PERSON.to_owned())),
        InfoReply::PlanUsage(_)
        | InfoReply::PlanLimits(_)
        | InfoReply::Installs(_)
        | InfoReply::InstallRemoved { .. }
        | InfoReply::InstallMoved { .. }
        | InfoReply::AgentTools(_)
        | InfoReply::UsageByAgent(_)
        | InfoReply::Version(_) => unexpected_reply(id),
    }
}

fn info_reply(reply: Reply, id: &str) -> Result<InfoReply, SurfaceError> {
    match reply {
        Reply::Info {
            reply: InfoReply::Refused(refusal),
        } => Err(refused(InfoReply::Refused(refusal), id)),
        Reply::Info { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_remove(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match info_reply(reply, INSTALL_REMOVE)? {
        InfoReply::InstallRemoved { tool } => Ok(ActOutcome {
            text: format!("removed {}", cut(&tool, 80)),
            data: json!({"tool": tool}),
            undo: None,
        }),
        other => Err(refused(other, INSTALL_REMOVE)),
    }
}

fn render_move(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match info_reply(reply, INSTALL_MOVE)? {
        InfoReply::InstallMoved { tool, to } => Ok(ActOutcome {
            text: format!("moved {} to {}", cut(&tool, 80), to.display()),
            data: json!({"tool": tool, "to": to}),
            undo: None,
        }),
        other => Err(refused(other, INSTALL_MOVE)),
    }
}

fn render_usage(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let InfoReply::PlanUsage(mut rows) = info_reply(reply, PLAN_USAGE)? else {
        return Err(unexpected_reply(PLAN_USAGE));
    };
    rows.sort_by_key(|row| std::cmp::Reverse(row.input_tokens + row.output_tokens));
    let mut engines: Vec<(String, u64, u64, u32)> = Vec::new();
    for row in &rows {
        match engines.iter_mut().find(|(name, ..)| *name == row.engine) {
            Some(entry) => {
                entry.1 += row.input_tokens;
                entry.2 += row.output_tokens;
                entry.3 += row.turns;
            }
            None => engines.push((
                row.engine.clone(),
                row.input_tokens,
                row.output_tokens,
                row.turns,
            )),
        }
    }
    let mut text = format!("{PLAN_USAGE} · {} engines · rev {}", engines.len(), ctx.rev);
    for (engine, input, output, turns) in &engines {
        text.push_str(&format!(
            "\n{engine} · {turns} turns · {} in, {} out",
            tokens(*input),
            tokens(*output)
        ));
    }
    for row in rows.iter().take(USAGE_ROWS_SHOWN) {
        let label = row
            .title
            .as_deref()
            .map_or_else(String::new, |t| cut(t, 50));
        let id = row
            .session
            .map_or_else(String::new, |s| format!("#{}", s.0));
        text.push_str(&format!(
            "\n  {} {id} \"{label}\" · {} in, {} out",
            row.engine,
            tokens(row.input_tokens),
            tokens(row.output_tokens)
        ));
    }
    let data = json!({
        "engines": engines.iter().map(|(engine, input, output, turns)| json!({
            "engine": engine,
            "turns": turns,
            "input_tokens": input,
            "output_tokens": output,
        })).collect::<Vec<_>>(),
        "rows": rows.iter().take(USAGE_ROWS_SHOWN).map(|row| json!({
            "engine": row.engine,
            "session": row.session.map(|s| s.0),
            "turns": row.turns,
            "input_tokens": row.input_tokens,
            "output_tokens": row.output_tokens,
        })).collect::<Vec<_>>(),
    });
    let mut out = finish(text, data, params, ctx);
    out.more = (rows.len() > USAGE_ROWS_SHOWN).then(|| {
        format!(
            "{} smaller sessions not shown",
            rows.len() - USAGE_ROWS_SHOWN
        )
    });
    Ok(out)
}

fn limits_text(view: &PlanLimitsView) -> String {
    let mut text = String::new();
    for engine in view.engines.iter().take(LIMIT_ENGINES_SHOWN) {
        let mut line = format!("\n{}", cut(&engine.name, 40));
        for window in &engine.windows {
            match window.used_percent {
                Some(used) => line.push_str(&format!(
                    " · {} {}% left",
                    cut(&window.label, 20),
                    100u8.saturating_sub(used)
                )),
                None => line.push_str(&format!(" · {} reset since", cut(&window.label, 20))),
            }
        }
        if !engine.shares {
            line.push_str(" · Forge can't read its limits yet");
        } else if engine.windows.is_empty() {
            line.push_str(" · not known yet");
        }
        match engine.tokens_today {
            Some(count) => line.push_str(&format!(" · {} tokens today", tokens(count))),
            None => line.push_str(" · tokens today unknown"),
        }
        if let Some(problem) = &engine.problem {
            line.push_str(&format!(" · {}", cut(problem, 120)));
        }
        text.push_str(&line);
    }
    text
}

fn limits_data(view: &PlanLimitsView) -> Value {
    serde_json::to_value(view).unwrap_or(Value::Null)
}

fn render_limits(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let InfoReply::PlanLimits(view) = info_reply(reply, USAGE_LIMITS)? else {
        return Err(unexpected_reply(USAGE_LIMITS));
    };
    let text = format!(
        "{USAGE_LIMITS} · {} engines · rev {}{}",
        view.engines.len(),
        ctx.rev,
        limits_text(&view)
    );
    let data = limits_data(&view);
    Ok(finish(text, data, params, ctx))
}

fn render_limits_refresh(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let InfoReply::PlanLimits(view) = info_reply(reply, USAGE_LIMITS_REFRESH)? else {
        return Err(unexpected_reply(USAGE_LIMITS_REFRESH));
    };
    Ok(ActOutcome {
        text: format!("checked{}", limits_text(&view)),
        data: limits_data(&view),
        undo: None,
    })
}

fn window_name(window: UsageWindow) -> &'static str {
    match window {
        UsageWindow::Session => "session",
        UsageWindow::Today => "today",
        UsageWindow::Week => "week",
    }
}

fn render_usage_agents(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let InfoReply::UsageByAgent(view) = info_reply(reply, USAGE_AGENTS)? else {
        return Err(unexpected_reply(USAGE_AGENTS));
    };
    let window = match params.get("window").and_then(Value::as_str) {
        Some("today") => UsageWindow::Today,
        Some("week") => UsageWindow::Week,
        Some(_) | None => UsageWindow::Session,
    };
    let mut text = format!(
        "{USAGE_AGENTS} · {} · {} agent{} · rev {}",
        window_name(window),
        view.rows.len(),
        if view.rows.len() == 1 { "" } else { "s" },
        ctx.rev
    );
    let mut shown = 0;
    for row in view.rows.iter().take(USAGE_AGENT_ROWS_SHOWN) {
        let figures = match (row.reported || row.partial, row.input, row.output) {
            (true, input, output) => format!(
                "{} in, {} out{}",
                tokens(input.unwrap_or(0)),
                tokens(output.unwrap_or(0)),
                if row.partial {
                    " (partly reported)"
                } else {
                    ""
                }
            ),
            (false, ..) => "not reported".to_owned(),
        };
        let line = format!(
            "\n{} · {} · {figures}",
            cut(&row.label, 40),
            cut(&row.engine_line, 60)
        );
        if text.len() + line.len() > USAGE_CAP - 240 {
            break;
        }
        text.push_str(&line);
        shown += 1;
    }
    if shown < view.rows.len() {
        text.push_str(&format!("\n… {} more agents", view.rows.len() - shown));
    }
    text.push_str(&format!(
        "\ntotal {} in, {} out",
        tokens(view.total_in),
        tokens(view.total_out)
    ));
    for limit in view.limits.iter().take(4) {
        text.push_str(&format!(
            "\nlimit {} · {}% used",
            cut(&limit.label, 40),
            limit.used_percent
        ));
    }
    let data = json!({
        "window": window_name(window),
        "total_in": view.total_in,
        "total_out": view.total_out,
        "rows": view.rows.iter().take(USAGE_AGENT_ROWS_SHOWN).map(|row| json!({
            "who": match &row.who {
                UsageWho::Lead => json!("lead"),
                UsageWho::Head { id, .. } => json!(format!("head {}", id.0)),
            },
            "label": row.label,
            "role": match &row.who {
                UsageWho::Lead => Value::Null,
                UsageWho::Head { role, .. } => json!(role),
            },
            "engine": row.engine_line,
            "input": row.input,
            "output": row.output,
            "reported": row.reported,
            "partial": row.partial,
        })).collect::<Vec<_>>(),
        "limits": view.limits.iter().take(8).map(|limit| json!({
            "label": limit.label,
            "used_percent": limit.used_percent,
            "resets_ms": limit.resets_ms,
        })).collect::<Vec<_>>(),
    });
    let mut out = finish(text, data, params, ctx);
    out.more = (view.rows.len() > USAGE_AGENT_ROWS_SHOWN).then(|| {
        format!(
            "{} more agents; read with format json",
            view.rows.len() - USAGE_AGENT_ROWS_SHOWN
        )
    });
    Ok(out)
}

fn render_installs(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let InfoReply::Installs(rows) = info_reply(reply, INSTALLS)? else {
        return Err(unexpected_reply(INSTALLS));
    };
    let mut text = format!("{INSTALLS} · {} tools · rev {}", rows.len(), ctx.rev);
    for row in rows.iter().take(TOOLS_SHOWN) {
        text.push_str(&format!(
            "\n{} {} · {} bytes · {}",
            cut(&row.tool, 60),
            row.version.as_deref().unwrap_or("no version"),
            row.bytes,
            row.path.display()
        ));
    }
    let data = json!({
        "total": rows.len(),
        "rows": rows.iter().map(|row| json!({
            "tool": row.tool,
            "version": row.version,
            "path": row.path,
            "bytes": row.bytes,
            "removable": row.removable,
        })).collect::<Vec<_>>(),
    });
    let mut out = finish(text, data, params, ctx);
    out.more = (rows.len() > TOOLS_SHOWN).then(|| {
        format!(
            "{} more tools; read with format json",
            rows.len() - TOOLS_SHOWN
        )
    });
    Ok(out)
}

fn kind_name(kind: TurnKind) -> &'static str {
    match kind {
        TurnKind::Build => "build",
        TurnKind::Plan => "plan",
        TurnKind::Ask => "ask",
        TurnKind::Head => "head",
    }
}

fn render_agent_tools(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let InfoReply::AgentTools(view) = info_reply(reply, AGENT_TOOLS)? else {
        return Err(unexpected_reply(AGENT_TOOLS));
    };
    let mut text = format!("{AGENT_TOOLS} · rev {}", ctx.rev);
    let mut kinds = Vec::new();
    for (kind, tools) in &view.kinds {
        let total: u64 = tools.iter().map(|(_, n)| u64::from(*n)).sum();
        text.push_str(&format!(
            "\n{} · {} tools · {} tokens",
            kind_name(*kind),
            tools.len(),
            tokens(total)
        ));
        kinds.push(json!({
            "kind": kind_name(*kind),
            "tokens": total,
            "tools": tools.iter().map(|(name, n)| json!({"name": name, "tokens": n})).collect::<Vec<_>>(),
        }));
    }
    for (name, n) in &view.features {
        text.push_str(&format!(
            "\n+ {} · {} tokens",
            cut(name, 40),
            tokens(u64::from(*n))
        ));
    }
    let data = json!({
        "kinds": kinds,
        "features": view.features.iter().map(|(name, n)| json!({"name": name, "tokens": n})).collect::<Vec<_>>(),
    });
    Ok(finish(text, data, params, ctx))
}

fn render_version(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let InfoReply::Version(view) = info_reply(reply, APP_VERSION)? else {
        return Err(unexpected_reply(APP_VERSION));
    };
    let build = view
        .build
        .as_deref()
        .map_or_else(String::new, |b| format!(" build {}", cut(b, 40)));
    let text = format!(
        "Forge {}{build} · protocol {} · schema {} · data {}",
        cut(&view.version, 40),
        view.protocol,
        view.schema,
        view.data_dir.display()
    );
    let data = json!({
        "version": view.version,
        "build": view.build,
        "protocol": view.protocol,
        "schema": view.schema,
        "data_dir": view.data_dir,
    });
    Ok(finish(text, data, params, ctx))
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &InfoCall) -> Exposure {
    match call {
        InfoCall::PlanUsage => Exposure::Resource(PLAN_USAGE),
        InfoCall::PlanLimits => Exposure::Resource(USAGE_LIMITS),
        InfoCall::PlanLimitsRefresh => Exposure::Action(USAGE_LIMITS_REFRESH),
        InfoCall::Installs => Exposure::Resource(INSTALLS),
        InfoCall::InstallRemove { .. } => Exposure::Action(INSTALL_REMOVE),
        InfoCall::InstallMove { .. } => Exposure::Action(INSTALL_MOVE),
        InfoCall::AgentTools => Exposure::Resource(AGENT_TOOLS),
        InfoCall::Version => Exposure::Resource(APP_VERSION),
        InfoCall::UsageByAgent { .. } => Exposure::Resource(USAGE_AGENTS),
    }
}
