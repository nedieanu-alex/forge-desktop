use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::approval::Intent;
use super::catalogue::{age, cut, finish, input_project, tokens, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::{Exposure, NotForAgents};
use super::schema::{Prop, Schema, Ty};
use super::sessions::PROJECT;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::Event;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{
    CallRefusal, EnvValue, McpCall, McpName, McpReply, McpServerDoc, RESERVED_MCP_NAMES, VaultName,
};
use crate::views_m8::{CatalogKind, McpServerRow, Origin, TestResult};

pub const FEATURE: &str = "mcp";
pub const MCP_SERVERS: &str = "mcp.servers";
pub const MCP_CATALOG: &str = "mcp.catalog";
pub const MCP_SERVER_ADD: &str = "mcp.server.add";
pub const MCP_SERVER_TEST: &str = "mcp.server.test";
pub const MCP_SERVER_ENABLE: &str = "mcp.server.enable";
pub const MCP_SERVER_REMOVE: &str = "mcp.server.remove";
pub const MCP_SERVER_INSTALL: &str = "mcp.server.install";
pub const MCP_SERVERS_CHANGED: &str = "mcp.servers.changed";
pub const HUB_CHANGED: &str = MCP_SERVERS_CHANGED;

pub const PAGE: &str = "Settings › MCP servers";
pub const MAX_COMMAND_BYTES: usize = 1024;
pub const MAX_ARGS: usize = 64;
pub const MAX_ARG_BYTES: usize = 1024;
pub const MAX_ENV: usize = 32;
pub const MAX_ENV_KEY_BYTES: usize = 64;
pub const MAX_ENV_VALUE_BYTES: usize = 4096;
pub const SECRET_WHY: &str = "looks like a secret, and plain secrets are refused: put it in the Vault (Settings › Vault) and reference it by name";
pub const REMOTE_WHY: &str =
    "remote (HTTP) MCP servers arrive later; give a local program that speaks stdio";

pub const LATER: &[&str] = &[];

const CAP: usize = super::sessions::TEXT_CAP_BYTES;

const SECRET_NAME_PARTS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "API_KEY",
    "APIKEY",
    "PRIVATE_KEY",
    "ACCESS_KEY",
    "CREDENTIAL",
];

const SECRET_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "pk_live_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "npm_",
    "pypi-",
    "hf_",
    "sntrys_",
    "lin_api_",
    "shpat_",
    "dop_v1_",
];

const NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 32 },
    required: true,
    help: "the server's name: [a-z][a-z0-9-]{0,31}",
};

const ADD_NAME: Prop = Prop {
    required: false,
    help: "the server's name: [a-z][a-z0-9-]{0,31}; with json, picks one server",
    ..NAME
};

const COMMAND: Prop = Prop {
    name: "command",
    ty: Ty::Str { max_len: 1024 },
    required: false,
    help: "program that speaks MCP over stdio; or give json instead",
};

const ARGS: Prop = Prop {
    name: "args",
    ty: Ty::StrList {
        max_items: 64,
        max_len: 1024,
    },
    required: false,
    help: "arguments for command",
};

const ENV: Prop = Prop {
    name: "env",
    ty: Ty::StrList {
        max_items: 32,
        max_len: 300,
    },
    required: false,
    help: "KEY=vault:<name> for a Vault secret, or KEY=<value>; plain secrets are refused",
};

const JSON: Prop = Prop {
    name: "json",
    ty: Ty::Str { max_len: 16_384 },
    required: false,
    help: "a Claude or Cursor mcpServers JSON object, instead of command",
};

const REASON: Prop = Prop {
    name: "reason",
    ty: Ty::Str { max_len: 300 },
    required: false,
    help: "why the server is needed; agents must give one, the user sees it",
};

const ON: Prop = Prop {
    name: "on",
    ty: Ty::Bool,
    required: true,
    help: "true turns it on (needs a passing test), false turns it off",
};

const ENTRY: Prop = Prop {
    name: "entry",
    ty: Ty::Str { max_len: 64 },
    required: true,
    help: "an entry of forge_read(\"mcp.catalog\")",
};

const TEST_PROJECT: Prop = Prop {
    help: "project to run the test in; default this project",
    ..PROJECT
};

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: MCP_SERVERS,
        feature: FEATURE,
        help: "MCP servers you can attach, whether each is on, its tools and cost",
        label: "Show tool servers",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "name",
            "enabled",
            "origin",
            "tools",
            "tokens",
            "last_test",
            "rev",
        ],
        bind: bind_list,
        render: render_servers,
    },
    ResourceSpec {
        id: MCP_CATALOG,
        feature: FEATURE,
        help: "MCP servers a person can install from Forge's list",
        label: "Show tool servers to install",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["entry", "name", "description", "kind", "installed"],
        bind: bind_catalog,
        render: render_catalog,
    },
];

pub static ACTIONS: [ActionSpec; 5] = [
    ActionSpec {
        id: MCP_SERVER_ADD,
        feature: FEATURE,
        help: "add an MCP server; it stays off until a person turns it on",
        label: "Add a tool server",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[ADD_NAME, COMMAND, ARGS, ENV, JSON, REASON],
        },
        output: "server",
        example: r#"{"name": "docs", "command": "D:/tools/docs-mcp.exe", "args": ["--stdio"], "env": ["DOCS_TOKEN=vault:docs-token"], "reason": "search the API docs"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Stale,
        ],
        undo: Undo::None,
        bind: bind_add,
        render: render_act,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: MCP_SERVER_TEST,
        feature: FEATURE,
        help: "start a server in the project fence, list its tools and their token cost",
        label: "Test a tool server",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[NAME, TEST_PROJECT],
        },
        output: "tools, tokens",
        example: r#"{"name": "docs"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::Stale,
        ],
        undo: Undo::None,
        bind: bind_test,
        render: render_act,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: MCP_SERVER_ENABLE,
        feature: FEATURE,
        help: "turn an MCP server on or off; the card shows its command, env names, last test",
        label: "Switch a tool server",
        class: Class::Write,
        scope: Scope::App,
        input: Schema { props: &[NAME, ON] },
        output: "on",
        example: r#"{"name": "docs", "on": true}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::Token,
        bind: bind_enable,
        render: render_act,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: MCP_SERVER_REMOVE,
        feature: FEATURE,
        help: "remove an MCP server; the card names it, who added it, whether it is on",
        label: "Remove a tool server",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema { props: &[NAME] },
        output: "name",
        example: r#"{"name": "docs"}"#,
        errors: &[SurfaceErrorCode::NotAllowed, SurfaceErrorCode::NotFound],
        undo: Undo::None,
        bind: bind_remove,
        render: render_act,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: MCP_SERVER_INSTALL,
        feature: FEATURE,
        help: "install an MCP server from Forge's list, off; the card shows source and folder",
        label: "Install a tool server",
        class: Class::External,
        scope: Scope::App,
        input: Schema {
            props: &[ENTRY, PROJECT],
        },
        output: "server",
        example: r#"{"entry": "github"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_install,
        render: render_act,
        self_service: false,
        person: Some(PAGE),
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: MCP_SERVERS_CHANGED,
    feature: FEATURE,
    help: "an MCP server was added, changed, tested, turned on or off, or removed",
    hub_kind: HUB_CHANGED,
    render: render_changed_event,
}];

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &McpCall) -> Exposure {
    match call {
        McpCall::List => Exposure::Resource(MCP_SERVERS),
        McpCall::Catalog => Exposure::Resource(MCP_CATALOG),
        McpCall::Add { .. } => Exposure::Action(MCP_SERVER_ADD),
        McpCall::Test { .. } => Exposure::Action(MCP_SERVER_TEST),
        McpCall::Enable { .. } => Exposure::Action(MCP_SERVER_ENABLE),
        McpCall::Remove { .. } => Exposure::Action(MCP_SERVER_REMOVE),
        McpCall::Install { .. } => Exposure::Action(MCP_SERVER_INSTALL),
        McpCall::Launch { .. } => Exposure::NotForAgents(NotForAgents::Transport),
    }
}

fn invalid(field: &str, why: &str) -> CallRefusal {
    CallRefusal::Invalid {
        field: field.to_owned(),
        why: why.to_owned(),
    }
}

fn entropy(value: &str) -> f64 {
    let mut counts = [0_u32; 256];
    for byte in value.bytes() {
        counts[usize::from(byte)] += 1;
    }
    let len = f64::from(u32::try_from(value.len()).unwrap_or(u32::MAX));
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let p = f64::from(*count) / len;
            -p * p.log2()
        })
        .sum()
}

pub fn looks_like_secret(value: &str) -> bool {
    let value = value.trim();
    if value.len() >= 20 && value.starts_with("eyJ") && value.matches('.').count() == 2 {
        return true;
    }
    if value.len() < 20
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return false;
    }
    if SECRET_PREFIXES
        .iter()
        .any(|prefix| value.starts_with(prefix))
    {
        return true;
    }
    let digits = value.bytes().any(|b| b.is_ascii_digit());
    let letters = value.bytes().any(|b| b.is_ascii_alphabetic());
    digits && letters && entropy(value) >= 3.5
}

pub fn names_a_secret(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    SECRET_NAME_PARTS.iter().any(|part| upper.contains(part))
}

fn env_key_ok(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && key.len() <= MAX_ENV_KEY_BYTES
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn arg_is_secret(arg: &str) -> bool {
    looks_like_secret(arg)
        || arg
            .split_once('=')
            .is_some_and(|(_, value)| looks_like_secret(value))
}

pub fn check_doc(doc: &McpServerDoc) -> Result<(), CallRefusal> {
    let command = doc.command.trim();
    if command.is_empty() {
        return Err(invalid("command", "give the program to run"));
    }
    if doc.command.len() > MAX_COMMAND_BYTES {
        return Err(invalid("command", "is longer than 1024 bytes"));
    }
    if command.contains("://") {
        return Err(invalid("command", REMOTE_WHY));
    }
    if doc.command.contains(['\0', '\n', '\r']) {
        return Err(invalid("command", "must be one line"));
    }
    if doc.args.len() > MAX_ARGS {
        return Err(invalid("args", "has more than 64 items"));
    }
    for (i, arg) in doc.args.iter().enumerate() {
        let field = format!("args[{i}]");
        if arg.len() > MAX_ARG_BYTES || arg.contains('\0') {
            return Err(invalid(&field, "is longer than 1024 bytes or holds a NUL"));
        }
        if arg_is_secret(arg) {
            return Err(invalid(&field, SECRET_WHY));
        }
    }
    if doc.env.len() > MAX_ENV {
        return Err(invalid("env", "has more than 32 entries"));
    }
    for (key, value) in &doc.env {
        if !env_key_ok(key) {
            return Err(invalid(
                "env",
                "names must be [A-Za-z_][A-Za-z0-9_]*, at most 64 characters",
            ));
        }
        let field = format!("env.{key}");
        let EnvValue::Plain(text) = value else {
            continue;
        };
        if text.len() > MAX_ENV_VALUE_BYTES || text.contains('\0') {
            return Err(invalid(&field, "is longer than 4096 bytes or holds a NUL"));
        }
        if (!text.trim().is_empty() && names_a_secret(key)) || looks_like_secret(text) {
            return Err(invalid(&field, SECRET_WHY));
        }
    }
    Ok(())
}

pub fn parse_env_line(line: &str) -> Result<(String, EnvValue), CallRefusal> {
    let Some((key, value)) = line.split_once('=') else {
        return Err(invalid(
            "env",
            "write each entry as KEY=vault:<name> or KEY=<value>",
        ));
    };
    let key = key.trim().to_owned();
    let value = match value.strip_prefix("vault:") {
        Some(vault) => VaultName::try_from(vault.trim())
            .map(|vault| EnvValue::Vault { vault })
            .map_err(|err| invalid(&format!("env.{key}"), &format!("Vault name: {err}")))?,
        None => EnvValue::Plain(value.to_owned()),
    };
    Ok((key, value))
}

fn server_name(name: &str) -> Result<McpName, CallRefusal> {
    McpName::try_from(name).map_err(|err| {
        let reserved = RESERVED_MCP_NAMES.join(", ");
        invalid(
            "name",
            &format!("{err} (reserved: {reserved}; allowed: [a-z][a-z0-9-]{{0,31}})"),
        )
    })
}

fn server_doc(name: &str, server: &Value) -> Result<McpServerDoc, CallRefusal> {
    let name = server_name(name)?;
    let Some(object) = server.as_object() else {
        return Err(invalid("json", "each server must be a JSON object"));
    };
    let remote_type = matches!(
        object.get("type").and_then(Value::as_str),
        Some("http" | "sse" | "streamable-http" | "streamableHttp")
    );
    if object.contains_key("url") || remote_type {
        return Err(invalid("json", REMOTE_WHY));
    }
    let Some(command) = object.get("command").and_then(Value::as_str) else {
        return Err(invalid("json", "the server has no command"));
    };
    let args = match object.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid("args", "must be strings"))
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(invalid("args", "must be a list of strings")),
    };
    let env = match object.get("env") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(value) => serde_json::from_value::<BTreeMap<String, EnvValue>>(value.clone())
            .map_err(|_| invalid("env", "values must be strings or {\"vault\": \"<name>\"}"))?,
    };
    Ok(McpServerDoc {
        name,
        command: command.to_owned(),
        args,
        env,
    })
}

fn server_names(servers: &Map<String, Value>) -> String {
    servers
        .keys()
        .take(12)
        .map(|key| cut(key, 32))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn doc_from_json(text: &str, name: Option<&str>) -> Result<McpServerDoc, CallRefusal> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| invalid("json", &format!("is not JSON: {err}")))?;
    let Some(object) = value.as_object() else {
        return Err(invalid("json", "must be a JSON object"));
    };
    let servers = match object.get("mcpServers") {
        Some(Value::Object(servers)) => servers,
        Some(_) => return Err(invalid("json", "mcpServers must be an object")),
        None if object.contains_key("command") || object.contains_key("url") => {
            let Some(name) = name else {
                return Err(invalid("name", "give the server a name; the JSON has none"));
            };
            return server_doc(name, &value);
        }
        None => object,
    };
    let (key, server) = match name {
        Some(name) => servers.get_key_value(name).ok_or_else(|| {
            invalid(
                "name",
                &format!(
                    "the JSON has no server `{}`; it has: {}",
                    cut(name, 32),
                    server_names(servers)
                ),
            )
        })?,
        None => match servers.iter().next() {
            Some(one) if servers.len() == 1 => one,
            Some(_) => {
                return Err(invalid(
                    "name",
                    &format!(
                        "the JSON has several servers ({}); add one at a time and give its name",
                        server_names(servers)
                    ),
                ));
            }
            None => return Err(invalid("json", "has no servers")),
        },
    };
    server_doc(key, server)
}

fn strings(input: &Value, field: &str) -> Vec<String> {
    input
        .get(field)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn doc_from_input(input: &Value) -> Result<McpServerDoc, CallRefusal> {
    let name = input.get("name").and_then(Value::as_str);
    let command = input.get("command").and_then(Value::as_str);
    let json = input.get("json").and_then(Value::as_str);
    let has = |field: &str| input.get(field).is_some_and(|v| !v.is_null());
    let doc = match (command, json) {
        (Some(_), Some(_)) => return Err(invalid("json", "give command or json, not both")),
        (None, None) => {
            return Err(invalid(
                "command",
                "give command (with args and env), or json in the mcpServers shape",
            ));
        }
        (None, Some(_)) if has("args") || has("env") => {
            return Err(invalid("json", "put args and env inside the json"));
        }
        (None, Some(json)) => doc_from_json(json, name)?,
        (Some(command), None) => {
            let Some(name) = name else {
                return Err(invalid("name", "give the server a name"));
            };
            let mut env = BTreeMap::new();
            for line in strings(input, "env") {
                let (key, value) = parse_env_line(&line)?;
                if env.insert(key.clone(), value).is_some() {
                    return Err(invalid(&format!("env.{key}"), "is given twice"));
                }
            }
            McpServerDoc {
                name: server_name(name)?,
                command: command.to_owned(),
                args: strings(input, "args"),
                env,
            }
        }
    };
    check_doc(&doc)?;
    Ok(doc)
}

fn example(id: &str, input: &str) -> Option<String> {
    Some(format!("forge_do(\"{id}\", {input})"))
}

pub fn teach(refusal: CallRefusal, id: &str) -> SurfaceError {
    let read_servers = format!("forge_read(\"{MCP_SERVERS}\")");
    let (code, message, example, next) = match refusal {
        CallRefusal::NotFound { what } => {
            let next = if what.starts_with("list entry") {
                format!("forge_read(\"{MCP_CATALOG}\")")
            } else {
                read_servers
            };
            (
                SurfaceErrorCode::NotFound,
                format!("{what} was not found"),
                None,
                Some(next),
            )
        }
        CallRefusal::Exists { what } => (
            SurfaceErrorCode::BadInput,
            format!("{what} already exists"),
            None,
            Some(format!("pick another name; {read_servers} lists them")),
        ),
        CallRefusal::Stale { current } => (
            SurfaceErrorCode::Stale,
            format!("the server changed meanwhile (rev {current})"),
            None,
            Some(format!("{read_servers}, then try again")),
        ),
        CallRefusal::PeopleOnly { why } => (
            SurfaceErrorCode::NotAllowed,
            why,
            None,
            Some(format!("ask the user ({PAGE})")),
        ),
        CallRefusal::Invalid { field, why } if why == SECRET_WHY => {
            let next = if field.starts_with("env.") {
                let key = field.trim_start_matches("env.");
                format!("reference the Vault entry in env: \"{key}=vault:<name>\"; the user adds the value in Settings › Vault")
            } else {
                "pass secrets through env as \"KEY=vault:<name>\", never in args".to_owned()
            };
            (
                SurfaceErrorCode::BadInput,
                format!("`{field}` {why}"),
                example(
                    MCP_SERVER_ADD,
                    r#"{"name": "docs", "command": "docs-mcp", "env": ["DOCS_TOKEN=vault:docs-token"], "reason": "…"}"#,
                ),
                Some(next),
            )
        }
        CallRefusal::Invalid { field, why } => (
            SurfaceErrorCode::BadInput,
            format!("`{field}`: {why}"),
            (id == MCP_SERVER_ADD).then(|| {
                format!(
                    r#"forge_do("{MCP_SERVER_ADD}", {{"json": "{{\"mcpServers\": {{\"docs\": {{\"command\": \"docs-mcp\"}}}}}}", "reason": "…"}})"#
                )
            }),
            Some(if why.contains("the user") {
                format!("ask the user ({PAGE}), then call again")
            } else {
                format!("fix `{field}` as said and call again")
            }),
        ),
        CallRefusal::TooLarge { what, max_bytes } => (
            SurfaceErrorCode::BadInput,
            format!("{what} is larger than {max_bytes} bytes"),
            None,
            None,
        ),
        CallRefusal::Busy { what } => (
            SurfaceErrorCode::Busy,
            format!("busy: {what}"),
            None,
            Some("try again in a moment".to_owned()),
        ),
        CallRefusal::Failed { what, detail } => (
            SurfaceErrorCode::Unavailable,
            format!("{what} failed: {}", cut(&detail, 400)),
            None,
            Some(format!("ask the user ({PAGE})")),
        ),
    };
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example,
        next,
    }
}

fn name_of(input: &Value, id: &str) -> Result<McpName, SurfaceError> {
    server_name(
        input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
    .map_err(|refusal| teach(refusal, id))
}

fn mcp(call: McpCall) -> Request {
    Request::Mcp { call }
}

fn bind_list(_: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(mcp(McpCall::List))
}

fn bind_catalog(_: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(mcp(McpCall::Catalog))
}

fn bind_add(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let doc = doc_from_input(input).map_err(|refusal| teach(refusal, MCP_SERVER_ADD))?;
    let reason = input
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned);
    if ctx.caller.is_some() && reason.is_none() {
        return Err(teach(
            invalid("reason", "say why you need the server; the user reads it"),
            MCP_SERVER_ADD,
        ));
    }
    Ok(mcp(McpCall::Add { doc, reason }))
}

pub fn add_intent(input: &Value, _ctx: &BindCtx) -> Intent {
    let reason = input
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty());
    let Ok(doc) = doc_from_input(input) else {
        return Intent {
            what: reason.map_or_else(|| "Add an MCP server".to_owned(), |why| cut(why, 160)),
            targets: Vec::new(),
            undo: None,
        };
    };
    let mut line = doc.command.clone();
    for arg in &doc.args {
        line.push(' ');
        line.push_str(arg);
    }
    let keys = |vault: bool| {
        doc.env
            .iter()
            .filter(|(_, value)| matches!(value, EnvValue::Vault { .. }) == vault)
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut line = cut(&line, 200);
    let from_vault = keys(true);
    if !from_vault.is_empty() {
        line.push_str(&format!(" · env {from_vault} from the Vault"));
    }
    let plain = keys(false);
    if !plain.is_empty() {
        line.push_str(&format!(" · env {plain} set (value not shown)"));
    }
    Intent {
        what: reason.map_or_else(
            || format!("Add the MCP server \"{}\"", doc.name.as_str()),
            |why| cut(why, 160),
        ),
        targets: vec![doc.name.as_str().to_owned(), line],
        undo: None,
    }
}

fn input_name(input: &Value) -> String {
    cut(
        input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        32,
    )
}

pub fn enable_intent(input: &Value) -> Intent {
    let on = input.get("on").and_then(Value::as_bool).unwrap_or(false);
    let what = if on {
        format!(
            "Turn on the MCP server \"{}\" for the next turns",
            input_name(input)
        )
    } else {
        format!(
            "Turn off the MCP server \"{}\" for the next turns",
            input_name(input)
        )
    };
    Intent {
        what,
        targets: Vec::new(),
        undo: Some(format!("Undo: {MCP_SERVER_ENABLE} with the opposite `on`")),
    }
}

pub fn remove_intent(input: &Value) -> Intent {
    Intent {
        what: format!("Remove the MCP server \"{}\"", input_name(input)),
        targets: Vec::new(),
        undo: None,
    }
}

pub fn install_intent(input: &Value) -> Intent {
    let entry = cut(
        input
            .get("entry")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        64,
    );
    Intent {
        what: format!("Install the MCP server \"{entry}\" from Forge's list; it lands off"),
        targets: Vec::new(),
        undo: None,
    }
}

fn bind_test(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let name = name_of(input, MCP_SERVER_TEST)?;
    let project = input_project(input).unwrap_or(ctx.project);
    if project.0 == 0 {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!("`{MCP_SERVER_TEST}` runs the server inside a project; name one"),
            valid: Vec::new(),
            example: example(MCP_SERVER_TEST, r#"{"name": "docs", "project": 1}"#),
            next: Some("forge_read(\"projects\") lists the projects".to_owned()),
        });
    }
    Ok(mcp(McpCall::Test { name, project }))
}

fn bind_enable(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    let name = name_of(input, MCP_SERVER_ENABLE)?;
    let on = input.get("on").and_then(Value::as_bool).unwrap_or(false);
    Ok(mcp(McpCall::Enable { name, on }))
}

fn bind_remove(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    let name = name_of(input, MCP_SERVER_REMOVE)?;
    Ok(mcp(McpCall::Remove { name }))
}

fn bind_install(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let entry = input
        .get("entry")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    Ok(mcp(McpCall::Install {
        entry,
        project: input_project(input).unwrap_or(ctx.project),
    }))
}

fn reply_of(reply: Reply, id: &str) -> Result<McpReply, SurfaceError> {
    match reply {
        Reply::Mcp {
            reply: McpReply::Refused(refusal),
        } => Err(teach(refusal, id)),
        Reply::Mcp { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

pub fn origin_words(origin: &Origin) -> String {
    match origin {
        Origin::Person => "added by a person".to_owned(),
        Origin::List => "from Forge's list".to_owned(),
        Origin::Agent { session } => format!("added by session #{}", session.0),
        Origin::BuiltIn => "built in".to_owned(),
        Origin::Store => "from a store".to_owned(),
        Origin::Plugin { id } => format!("from plugin {}", cut(id, 40)),
    }
}

fn tools_words(result: &TestResult) -> String {
    format!(
        "{} tools ({} read-only) · ~{} tokens",
        result.tools,
        result.read_only,
        tokens(u64::from(result.tokens))
    )
}

fn test_words(result: Option<&TestResult>, now_ms: i64) -> String {
    match result {
        None => "not tested".to_owned(),
        Some(result) if result.ok => format!(
            "{} · tested {} ago",
            tools_words(result),
            age(now_ms, result.at_ms)
        ),
        Some(result) => format!(
            "test failed {} ago: {}",
            age(now_ms, result.at_ms),
            cut(result.error.as_deref().unwrap_or("no detail"), 100)
        ),
    }
}

fn server_line(row: &McpServerRow, now_ms: i64) -> String {
    let state = if row.enabled { "on" } else { "off" };
    let mut line = format!(
        "{}  {state} · {} · {} · runs {}",
        row.name.as_str(),
        origin_words(&row.origin),
        test_words(row.last_test.as_ref(), now_ms),
        cut(&row.doc.command, 60)
    );
    if let Some(reason) = &row.reason {
        line.push_str(&format!(" · why: \"{}\"", cut(reason, 80)));
    }
    line
}

fn push_capped(text: &mut String, line: &str, skipped: &mut usize) {
    if text.len() + 1 + line.len() > CAP - 160 {
        *skipped += 1;
        return;
    }
    text.push('\n');
    text.push_str(line);
}

fn render_servers(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let McpReply::Servers(rows) = reply_of(reply, MCP_SERVERS)? else {
        return Err(unexpected_reply(MCP_SERVERS));
    };
    let on: Vec<&McpServerRow> = rows.iter().filter(|row| row.enabled).collect();
    let cost: u64 = on.iter().map(|row| u64::from(row.tokens)).sum();
    let mut text = if rows.is_empty() {
        format!(
            "{MCP_SERVERS} · none yet; add one: forge_do(\"{MCP_SERVER_ADD}\", {{\"name\": …, \"command\": …, \"reason\": …}}) or see forge_read(\"{MCP_CATALOG}\")"
        )
    } else {
        format!(
            "{MCP_SERVERS} · {} servers · {} on · ~{} tokens a turn for the ones on",
            rows.len(),
            on.len(),
            tokens(cost)
        )
    };
    let mut skipped = 0;
    for row in &rows {
        push_capped(&mut text, &server_line(row, ctx.now_ms), &mut skipped);
    }
    if skipped > 0 {
        text.push_str(&format!(
            "\n… {skipped} more: forge_read(\"{MCP_SERVERS}\", {{\"format\": \"json\"}})"
        ));
    }
    if rows
        .iter()
        .any(|row| !row.enabled && matches!(row.origin, Origin::Agent { .. }))
    {
        text.push_str(&format!(
            "\nservers agents add stay off until they pass a test and the user allows {MCP_SERVER_ENABLE} on a card"
        ));
    }
    let data = json!({"servers": rows});
    Ok(finish(text, data, params, ctx))
}

fn render_catalog(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let McpReply::Catalog(rows) = reply_of(reply, MCP_CATALOG)? else {
        return Err(unexpected_reply(MCP_CATALOG));
    };
    let mut text = format!("{MCP_CATALOG} · {} entries", rows.len());
    let mut skipped = 0;
    for row in &rows {
        let kind = match row.kind {
            CatalogKind::Binary => "pinned download",
            CatalogKind::Command => "uses a tool you have",
        };
        let installed = if row.installed { " · installed" } else { "" };
        let line = format!(
            "{}  {} · {kind} · {}{installed}",
            cut(&row.entry, 40),
            row.name.as_str(),
            cut(&row.description, 120)
        );
        push_capped(&mut text, &line, &mut skipped);
    }
    text.push_str(&format!(
        "\ninstall one with forge_do(\"{MCP_SERVER_INSTALL}\", {{\"entry\": …}}) after the user allows it on a card, or add your own with {MCP_SERVER_ADD}"
    ));
    let data = json!({"entries": rows});
    Ok(finish(text, data, params, ctx))
}

fn added_text(row: &McpServerRow, ctx: &RenderCtx, verb: &str) -> String {
    let name = row.name.as_str();
    let state = if row.enabled {
        "on".to_owned()
    } else if ctx.caller.is_some() {
        format!(
            "off; it is offered to no turn until it passes a test and the user allows {MCP_SERVER_ENABLE} on a card"
        )
    } else {
        "off; test it, then turn it on".to_owned()
    };
    format!(
        "{verb} MCP server {name} ({state})\ntest it: forge_do(\"{MCP_SERVER_TEST}\", {{\"name\": \"{name}\"}})"
    )
}

fn render_act(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let id = if input.get("entry").is_some() {
        MCP_SERVER_INSTALL
    } else {
        MCP_SERVER_ADD
    };
    let reply = reply_of(reply, id)?;
    let (text, data, undo) = match reply {
        McpReply::Added(row) => (added_text(&row, ctx, "added"), json!(row), None),
        McpReply::Installed(row) => (
            added_text(&row, ctx, "installed from the list"),
            json!(row),
            None,
        ),
        McpReply::Tested { name, result } => {
            let mut text = if result.ok {
                format!("{}: test passed · {}", name.as_str(), tools_words(&result))
            } else {
                format!(
                    "{}: test failed: {}",
                    name.as_str(),
                    cut(result.error.as_deref().unwrap_or("no detail"), 400)
                )
            };
            if let Some(log) = &result.log {
                text.push_str(&format!("\nlog: {}", log.display()));
            }
            if ctx.caller.is_some() {
                text.push_str("\nagents test without Vault values; a person's test passes them");
            }
            (text, json!({"name": name, "result": result}), None)
        }
        McpReply::Enabled { name, on } => {
            let state = if on { "on" } else { "off" };
            let undo = format!(
                "forge_do(\"{MCP_SERVER_ENABLE}\", {{\"name\": \"{}\", \"on\": {}}})",
                name.as_str(),
                !on
            );
            (
                format!("MCP server {} is {state} for the next turns", name.as_str()),
                json!({"name": name, "on": on}),
                Some(undo),
            )
        }
        McpReply::Removed { name } => (
            format!("removed MCP server {}", name.as_str()),
            json!({"name": name}),
            None,
        ),
        McpReply::Servers(_) | McpReply::Catalog(_) | McpReply::Launch(_) => {
            return Err(unexpected_reply(id));
        }
        McpReply::Refused(refusal) => return Err(teach(refusal, id)),
    };
    Ok(ActOutcome { text, data, undo })
}

fn render_changed_event(event: &Event) -> Option<String> {
    let name = event.payload.get("name")?.as_str()?;
    let change = event.payload.get("change")?.as_str()?;
    let by = event
        .payload
        .get("by")
        .and_then(Value::as_str)
        .map(|by| format!(" by {}", cut(by, 40)))
        .unwrap_or_default();
    let state = match event.payload.get("enabled").and_then(Value::as_bool) {
        Some(true) => " (on)",
        Some(false) => " (off)",
        None => "",
    };
    Some(format!("mcp: {} {change}{by}{state}", cut(name, 32)))
}
