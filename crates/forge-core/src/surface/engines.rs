use serde_json::{Value, json};

use super::approval::{CARD_TEXT_MAX, Intent, card_lines, command_text};
use super::catalogue::{ReadFormat, age, cut, input_project, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::mcp::arg_is_secret;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{PROJECT, TEXT_CAP_BYTES};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ProjectId;
use crate::acp::{AcpAgentInfo, AgentId, AgentState, ConfigOption, UserAgent};
use crate::agent::ModelChoice;
use crate::ipc::{EngineInfo, Reply, Request};

pub const FEATURE: &str = "engines";
pub const ENGINES: &str = "engines";
pub const ENGINE_OPTIONS: &str = "engine.options";
pub const ENGINE_AGENT_ADD: &str = "engine.agent.add";
pub const ENGINE_AGENT_REMOVE: &str = "engine.agent.remove";
pub const ENGINES_PAGE: &str = "Settings › Engines";

pub const EXPOSE_ENGINES: Exposure = Exposure::Resource(ENGINES);
pub const EXPOSE_OPTIONS: Exposure = Exposure::Resource(ENGINE_OPTIONS);
pub const EXPOSE_AGENT_ADD: Exposure = Exposure::Action(ENGINE_AGENT_ADD);
pub const EXPOSE_AGENT_REMOVE: Exposure = Exposure::Action(ENGINE_AGENT_REMOVE);

pub const LATER: &[&str] = &[];

const MODELS_SHOWN: usize = 6;
const VALUES_SHOWN: usize = 8;
const NAME_CHARS: usize = 40;
const DETAIL_CHARS: usize = 80;
const MORE_LINE_BYTES: usize = 64;

const AGENT_ID: Prop = Prop {
    name: "agent",
    ty: Ty::Str { max_len: 64 },
    required: true,
    help: "ACP agent id from engines, for example user-my-agent",
};

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: ENGINE_AGENT_ADD,
        feature: FEATURE,
        help: "register an ACP agent program Forge may run; the card shows command and args",
        label: "Add an agent program",
        class: Class::External,
        scope: Scope::App,
        input: Schema {
            props: &[
                Prop {
                    name: "name",
                    ty: Ty::Str { max_len: 40 },
                    required: true,
                    help: "the name people see",
                },
                Prop {
                    name: "command",
                    ty: Ty::Str { max_len: 1024 },
                    required: true,
                    help: "the program that speaks ACP over stdio",
                },
                Prop {
                    name: "args",
                    ty: Ty::StrList {
                        max_items: 32,
                        max_len: 300,
                    },
                    required: false,
                    help: "arguments for command",
                },
            ],
        },
        output: "engines",
        example: r#"{"name": "My agent", "command": "my-agent", "args": ["acp"]}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_agent_add,
        render: render_agents,
        self_service: false,
        person: Some(ENGINES_PAGE),
    },
    ActionSpec {
        id: ENGINE_AGENT_REMOVE,
        feature: FEATURE,
        help: "remove an ACP agent the user added; the card names it",
        label: "Remove an agent program",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema { props: &[AGENT_ID] },
        output: "engines",
        example: r#"{"agent": "user-my-agent"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_agent_remove,
        render: render_agents,
        self_service: false,
        person: Some(ENGINES_PAGE),
    },
];
pub static EVENTS: [EventSpec; 0] = [];

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: ENGINES,
        feature: FEATURE,
        help: "engines and ACP agents on this PC: installed, version, models",
        label: "Installed engines",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "kind",
            "agent",
            "name",
            "installed",
            "version",
            "models",
            "state",
        ],
        bind: bind_engines,
        render: render_engines,
    },
    ResourceSpec {
        id: ENGINE_OPTIONS,
        feature: FEATURE,
        help: "an ACP agent's options: model, mode, effort",
        label: "Agent options",
        scope: Scope::App,
        params: Schema {
            props: &[
                Prop {
                    name: "agent",
                    ty: Ty::Str { max_len: 64 },
                    required: true,
                    help: "ACP agent id from engines, for example opencode",
                },
                PROJECT,
            ],
        },
        fields: &["id", "name", "category", "current", "values"],
        bind: bind_options,
        render: render_options,
    },
];

fn bind_engines(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Engines)
}

fn agent_param(params: &Value) -> Result<AgentId, SurfaceError> {
    let asked = params
        .get("agent")
        .and_then(Value::as_str)
        .unwrap_or_default();
    AgentId::try_from(asked).map_err(|err| SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!("`{}` is not an agent id: {err}", cut(asked, 64)),
        valid: Vec::new(),
        example: Some(format!(
            "forge_read(\"{ENGINE_OPTIONS}\", {{\"agent\": \"opencode\"}})"
        )),
        next: Some(format!("forge_read(\"{ENGINES}\") lists the ACP agents")),
    })
}

fn user_agent(input: &Value) -> Result<UserAgent, SurfaceError> {
    let text = |name: &str| {
        input
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    };
    let (name, command) = (text("name"), text("command"));
    if name.is_empty() || command.is_empty() || command.contains(['\0', '\n', '\r']) {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "give a name and a one-line command for the ACP agent".to_owned(),
            valid: Vec::new(),
            example: Some(format!(
                "forge_do(\"{ENGINE_AGENT_ADD}\", {{\"name\": \"My agent\", \"command\": \"my-agent\", \"args\": [\"acp\"]}})"
            )),
            next: None,
        });
    }
    let args: Vec<String> = input
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let secret = std::iter::once(("command".to_owned(), &command))
        .chain(
            args.iter()
                .enumerate()
                .map(|(i, arg)| (format!("args[{i}]"), arg)),
        )
        .find(|(_, text)| arg_is_secret(text));
    if let Some((field, _)) = secret {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!(
                "`{field}` looks like a secret; a secret never goes on a command line, where the card and logs would show it"
            ),
            valid: Vec::new(),
            example: None,
            next: Some(
                "leave it out; the agent signs in with its own login, and secrets live in the Vault (Settings › Vault)".to_owned(),
            ),
        });
    }
    let length = command_text(&command, &args).chars().count();
    if length > CARD_TEXT_MAX {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!(
                "the command line is {length} characters, more than a card shows in full ({CARD_TEXT_MAX})"
            ),
            valid: Vec::new(),
            example: None,
            next: Some(format!(
                "shorten it, or the user adds the agent in {ENGINES_PAGE}"
            )),
        });
    }
    Ok(UserAgent {
        name,
        command,
        args,
    })
}

fn bind_agent_add(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::AddAgent {
        agent: user_agent(input)?,
    })
}

fn bind_agent_remove(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::RemoveAgent {
        agent: agent_param(input)?,
    })
}

pub fn agent_add_intent(input: &Value) -> Intent {
    let Ok(agent) = user_agent(input) else {
        return Intent {
            what: "Add an ACP agent (its input does not parse; it will be refused)".to_owned(),
            targets: Vec::new(),
            undo: None,
        };
    };
    Intent {
        what: format!(
            "Add the ACP agent \"{}\"; Forge will run this program for its sessions",
            cut(&agent.name, NAME_CHARS)
        ),
        targets: card_lines("runs", &command_text(&agent.command, &agent.args)),
        undo: None,
    }
}

pub fn agent_remove_intent(input: &Value) -> Intent {
    Intent {
        what: format!(
            "Remove the ACP agent {}",
            cut(
                input
                    .get("agent")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                64
            )
        ),
        targets: Vec::new(),
        undo: None,
    }
}

fn render_agents(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Engines { engines, .. } = reply else {
        return Err(unexpected_reply(ENGINE_AGENT_ADD));
    };
    let agents: Vec<&str> = engines
        .iter()
        .filter_map(|info| info.acp.as_ref().map(|acp| acp.agent.as_str()))
        .collect();
    let text = if input.get("command").is_some() {
        format!(
            "added the ACP agent; ACP agents now: {}\nforge_read(\"{ENGINES}\") shows whether it is installed",
            agents.join(", ")
        )
    } else {
        format!("removed; ACP agents now: {}", agents.join(", "))
    };
    Ok(ActOutcome {
        text,
        data: json!({"agents": agents}),
        undo: None,
    })
}

fn bind_options(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let project = input_project(params).or((ctx.project != ProjectId(0)).then_some(ctx.project));
    Ok(Request::ReadAgentOptions {
        agent: agent_param(params)?,
        project,
    })
}

fn model_names(info: &EngineInfo) -> Vec<String> {
    if info.models.is_empty() {
        info.model_choices
            .iter()
            .filter_map(|choice| match choice {
                ModelChoice::Model { model } => Some(model.as_str().to_owned()),
                ModelChoice::Default | ModelChoice::Custom => None,
            })
            .collect()
    } else {
        info.models
            .iter()
            .map(|model| model.id.as_str().to_owned())
            .collect()
    }
}

fn list(items: &[String], shown: usize) -> String {
    let mut text = items
        .iter()
        .take(shown)
        .map(|item| cut(item, NAME_CHARS))
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > shown {
        text.push_str(&format!(", +{} more", items.len() - shown));
    }
    text
}

fn acp_state(installed: bool, state: &AgentState) -> String {
    match state {
        AgentState::NotInstalled { .. } => "not installed".to_owned(),
        _ if !installed => "not installed".to_owned(),
        AgentState::Ready => "installed · ready".to_owned(),
        AgentState::Unread => "installed · options not read yet".to_owned(),
        AgentState::NotSignedIn { methods } if methods.is_empty() => {
            "installed · not signed in".to_owned()
        }
        AgentState::NotSignedIn { methods } => format!(
            "installed · not signed in ({})",
            list(methods, VALUES_SHOWN)
        ),
        AgentState::Failed { message } => {
            format!("installed · failed: {}", cut(message, DETAIL_CHARS))
        }
    }
}

fn acp_title(acp: &AcpAgentInfo) -> String {
    format!("acp {} \"{}\"", acp.agent, cut(&acp.name, NAME_CHARS))
}

pub(crate) fn engine_line(info: &EngineInfo) -> String {
    if let Some(acp) = &info.acp {
        return format!(
            "{} · {}",
            acp_title(acp),
            acp_state(info.installed, &acp.state)
        );
    }
    let mut line = snake(&info.kind);
    if let Some(version) = &info.version {
        line.push(' ');
        line.push_str(&cut(version, NAME_CHARS));
    }
    if !info.installed {
        line.push_str(" · not installed");
        return line;
    }
    line.push_str(" · installed");
    let models = model_names(info);
    if !models.is_empty() {
        line.push_str(&format!(" · models {}", list(&models, MODELS_SHOWN)));
    }
    let efforts = info.models.first().map(|model| &model.efforts);
    if let Some(efforts) = efforts
        && let (Some(low), Some(high)) = (efforts.first(), efforts.last())
    {
        line.push_str(&format!(" · effort {}…{}", low.as_str(), high.as_str()));
    }
    line
}

pub(crate) fn engine_data(info: &EngineInfo) -> Value {
    json!({
        "kind": snake(&info.kind),
        "agent": info.acp.as_ref().map(|acp| acp.agent.as_str()),
        "name": info.acp.as_ref().map(|acp| acp.name.clone()),
        "installed": info.installed,
        "version": info.version,
        "models": model_names(info),
        "state": info.acp.as_ref().map(|acp| acp_state(info.installed, &acp.state)),
    })
}

fn render_engines(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Engines { engines, .. } = reply else {
        return Err(unexpected_reply(ENGINES));
    };
    let mut text = format!("{ENGINES} · rev {}", ctx.rev);
    let mut shown = 0;
    for info in &engines {
        let line = engine_line(info);
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        shown += 1;
    }
    if shown < engines.len() {
        text.push_str(&format!(
            "\n… {} more; forge_read(\"{ENGINES}\", {{\"format\": \"json\"}})",
            engines.len() - shown
        ));
    }
    let data = json!({ "rows": engines.iter().map(engine_data).collect::<Vec<_>>() });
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

fn option_line(option: &ConfigOption) -> String {
    let values: Vec<String> = option.values.iter().map(|v| v.value.clone()).collect();
    format!(
        "{} \"{}\" = {} · {} choices: {}",
        cut(&option.id, NAME_CHARS),
        cut(&option.name, NAME_CHARS),
        cut(&option.current, NAME_CHARS),
        values.len(),
        list(&values, VALUES_SHOWN)
    )
}

fn render_options(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Engines { engines, .. } = reply else {
        return Err(unexpected_reply(ENGINE_OPTIONS));
    };
    let agent = agent_param(params)?;
    let Some((info, acp)) = engines.iter().find_map(|info| {
        info.acp
            .as_ref()
            .filter(|acp| acp.agent == agent)
            .map(|acp| (info, acp))
    }) else {
        return Err(SurfaceError {
            code: SurfaceErrorCode::NotFound,
            message: format!("no ACP agent `{agent}` on this PC"),
            valid: Vec::new(),
            example: None,
            next: Some(format!("forge_read(\"{ENGINES}\") lists the ACP agents")),
        });
    };
    let read = acp.options_read_at_ms.map_or_else(
        || "not read".to_owned(),
        |at| format!("read {} ago", age(ctx.now_ms, at)),
    );
    let mut text = format!(
        "{ENGINE_OPTIONS} · {} · {read} · rev {}",
        acp_title(acp),
        ctx.rev
    );
    if acp.options.is_empty() {
        text.push_str(&format!(
            "\nno options reported ({})",
            acp_state(info.installed, &acp.state)
        ));
    }
    for option in &acp.options {
        let line = option_line(option);
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            text.push_str("\n… more: add {\"format\": \"json\"}");
            break;
        }
        text.push('\n');
        text.push_str(&line);
    }
    let data = json!({
        "agent": acp.agent.as_str(),
        "rows": acp.options.iter().map(|option| json!({
            "id": option.id,
            "name": option.name,
            "category": option.category,
            "current": option.current,
            "values": option.values.iter().map(|v| v.value.clone()).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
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
