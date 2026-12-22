use forge_plugin_api::{Block, InvokeResult, StatusLevel};
use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{age, cut, finish, input_project, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, nearest};
use super::exposure::Exposure;
use super::mcp::looks_like_secret;
use super::owned_schema::OwnedSchema;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{PROJECT, TEXT_CAP_BYTES};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::Event;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::CallRefusal;
use crate::ipc_plugins::{
    EntryRow, PanelShown, PluginCall, PluginId, PluginReply, PluginRow, PluginState, SignerRow,
    Trust,
};

pub const FEATURE: &str = "plugins";
pub const PAGE: &str = "Settings › Plugins";

pub const PLUGINS: &str = "plugins";
pub const PLUGIN_PANEL: &str = "plugin.panel";
pub const PLUGIN_SIGNERS: &str = "plugin.signers";
pub const PLUGIN_COMMAND: &str = "plugin.command";
pub const PLUGIN_INVOKE: &str = "plugin.invoke";
pub const PLUGIN_INSTALL: &str = "plugin.install";
pub const PLUGIN_UPDATE: &str = "plugin.update";
pub const PLUGIN_ENABLE: &str = "plugin.enable";
pub const PLUGIN_GRANT: &str = "plugin.grant";
pub const PLUGIN_RESTART: &str = "plugin.restart";
pub const PLUGIN_REMOVE: &str = "plugin.remove";
pub const PLUGIN_SIGNER_SET: &str = "plugin.signer.set";
pub const PLUGIN_CHANGED: &str = "plugin.changed";
pub const PLUGIN_PANEL_CHANGED: &str = "plugin.panel.changed";

pub const DYNAMIC_PREFIX: &str = "plugin.";
pub const MAX_DYNAMIC_ID_BYTES: usize = 64;
pub const MAX_TOOL_NAME_BYTES: usize = 32;

pub const EXPOSE_LIST: Exposure = Exposure::Resource(PLUGINS);
pub const EXPOSE_PANEL: Exposure = Exposure::Resource(PLUGIN_PANEL);
pub const EXPOSE_SIGNERS: Exposure = Exposure::Resource(PLUGIN_SIGNERS);
pub const EXPOSE_COMMAND: Exposure = Exposure::Action(PLUGIN_COMMAND);
pub const EXPOSE_INVOKE: Exposure = Exposure::Action(PLUGIN_INVOKE);
pub const EXPOSE_CALL_TOOL: Exposure = Exposure::Dynamic;
pub const EXPOSE_INSTALL: Exposure = Exposure::Action(PLUGIN_INSTALL);
pub const EXPOSE_UPDATE: Exposure = Exposure::Action(PLUGIN_UPDATE);
pub const EXPOSE_ENABLE: Exposure = Exposure::Action(PLUGIN_ENABLE);
pub const EXPOSE_GRANT: Exposure = Exposure::Action(PLUGIN_GRANT);
pub const EXPOSE_RESTART: Exposure = Exposure::Action(PLUGIN_RESTART);
pub const EXPOSE_REMOVE: Exposure = Exposure::Action(PLUGIN_REMOVE);
pub const EXPOSE_SIGNER_SET: Exposure = Exposure::Action(PLUGIN_SIGNER_SET);

pub const LATER: &[&str] = &[];

pub const RESERVED_SECOND_PARTS: &[&str] = &[
    "panel", "signers", "signer", "command", "invoke", "install", "update", "enable", "grant",
    "restart", "remove", "changed",
];

pub const CLASS_FROM_PLUGIN: &[&str] = &[PLUGIN_COMMAND, PLUGIN_INVOKE];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryRef<'a> {
    Tool(&'a str),
    Command(&'a str),
    PanelAction { panel: &'a str, action: &'a str },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DynamicAction {
    pub id: String,
    pub plugin: PluginId,
    pub tool: String,
    pub class: Class,
    pub schema: OwnedSchema,
    pub help: String,
    pub label: String,
    pub deadline_s: u32,
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &PluginCall) -> Exposure {
    match call {
        PluginCall::List => EXPOSE_LIST,
        PluginCall::Panel { .. } => EXPOSE_PANEL,
        PluginCall::Command { .. } => EXPOSE_COMMAND,
        PluginCall::Invoke { .. } => EXPOSE_INVOKE,
        PluginCall::CallTool { .. } => EXPOSE_CALL_TOOL,
        PluginCall::Install { .. } => EXPOSE_INSTALL,
        PluginCall::Update { .. } => EXPOSE_UPDATE,
        PluginCall::Enable { .. } => EXPOSE_ENABLE,
        PluginCall::Grant { .. } => EXPOSE_GRANT,
        PluginCall::Restart { .. } => EXPOSE_RESTART,
        PluginCall::Remove { .. } => EXPOSE_REMOVE,
        PluginCall::Signers => EXPOSE_SIGNERS,
        PluginCall::Signer { .. } => EXPOSE_SIGNER_SET,
    }
}

pub fn is_tool_name(tool: &str) -> bool {
    let mut bytes = tool.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && tool.len() <= MAX_TOOL_NAME_BYTES
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub fn is_dynamic_id(id: &str) -> bool {
    if id.len() > MAX_DYNAMIC_ID_BYTES {
        return false;
    }
    let Some((name, tool)) = id
        .strip_prefix(DYNAMIC_PREFIX)
        .and_then(|rest| rest.split_once('.'))
    else {
        return false;
    };
    PluginId::check(name).is_ok() && is_tool_name(tool)
}

pub const ASK_USER: &str = "ask the user (Settings › Plugins)";
pub const WHAT_HELD: &str = "held entry";
pub const WHAT_CRASHED: &str = "crashed plugin";
pub const WHAT_TIMEOUT: &str = "plugin call";
pub const WHAT_UNDRAWABLE: &str = "undrawable panel";

const CAP: usize = TEXT_CAP_BYTES;
const TABLE_ROWS: usize = 20;
const CELL_CHARS: usize = 200;

const PLUGIN: Prop = Prop {
    name: "plugin",
    ty: Ty::Str { max_len: 32 },
    required: true,
    help: "plugin name; forge_read(\"plugins\") lists them",
};

const PANEL: Prop = Prop {
    name: "panel",
    ty: Ty::Str { max_len: 32 },
    required: true,
    help: "panel id from forge_read(\"plugins\")",
};

const COMMAND: Prop = Prop {
    name: "command",
    ty: Ty::Str { max_len: 32 },
    required: true,
    help: "command id from forge_read(\"plugins\")",
};

const ACTION: Prop = Prop {
    name: "action",
    ty: Ty::Str { max_len: 32 },
    required: true,
    help: "panel action id from forge_read(\"plugins\")",
};

const ITEM: Prop = Prop {
    name: "item",
    ty: Ty::Str { max_len: 200 },
    required: false,
    help: "item id shown in the panel, when the action works on one",
};

const REFRESH: Prop = Prop {
    name: "refresh",
    ty: Ty::Bool,
    required: false,
    help: "true asks the plugin to draw the panel again",
};

const PATH: Prop = Prop {
    name: "path",
    ty: Ty::Str { max_len: 260 },
    required: true,
    help: "folder that holds forge-plugin.toml",
};

const ON: Prop = Prop {
    name: "on",
    ty: Ty::Bool,
    required: true,
    help: "true turns it on, false turns it off",
};

const ACCEPT: Prop = Prop {
    name: "accept",
    ty: Ty::StrList {
        max_items: 64,
        max_len: 100,
    },
    required: false,
    help: "the keys the consent sheet showed; agents leave it out, the card lists them",
};

const KEYS: Prop = Prop {
    name: "keys",
    ty: Ty::StrList {
        max_items: 64,
        max_len: 100,
    },
    required: true,
    help: "permission keys from forge_read(\"plugins\")",
};

const KEEP_DATA: Prop = Prop {
    name: "keep_data",
    ty: Ty::Bool,
    required: false,
    help: "true keeps the plugin's data folder",
};

const KEY: Prop = Prop {
    name: "key",
    ty: Ty::Str { max_len: 128 },
    required: true,
    help: "publisher key: ed25519:<base64>",
};

const SIGNER_NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 40 },
    required: false,
    help: "name to show for the publisher",
};

const PANEL_PROJECT: Prop = Prop {
    help: "project to draw it for; default this project",
    ..PROJECT
};

const ACT_PROJECT: Prop = Prop {
    help: "project to run it for; default this project",
    ..PROJECT
};

pub static RESOURCES: [ResourceSpec; 3] = [
    ResourceSpec {
        id: PLUGINS,
        feature: FEATURE,
        help: "installed plugins, what each adds, whether it is on, what waits for approval",
        label: "Show plugins",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &[
            "id", "version", "enabled", "state", "trust", "tools", "commands", "panels", "held",
            "rev",
        ],
        bind: bind_list,
        render: render_list,
    },
    ResourceSpec {
        id: PLUGIN_PANEL,
        feature: FEATURE,
        help: "what a plugin panel shows now: metrics, tables, lists and ready action calls",
        label: "Read a plugin panel",
        scope: Scope::Project,
        params: Schema {
            props: &[PLUGIN, PANEL, PANEL_PROJECT, REFRESH],
        },
        fields: &["plugin", "panel", "view", "at_ms"],
        bind: bind_panel,
        render: render_panel,
    },
    ResourceSpec {
        id: PLUGIN_SIGNERS,
        feature: FEATURE,
        help: "publishers whose signed plugins people chose to trust",
        label: "Show trusted publishers",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["key", "name", "added_ms"],
        bind: bind_signers,
        render: render_signers,
    },
];

pub static ACTIONS: [ActionSpec; 9] = [
    ActionSpec {
        id: PLUGIN_COMMAND,
        feature: FEATURE,
        help: "run a command a plugin adds; the plugin must be on and the command allowed",
        label: "Run a plugin command",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PLUGIN, COMMAND, ACT_PROJECT],
        },
        output: "toast, refresh",
        example: r#"{"plugin": "hello-notes", "command": "clear"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsApproval,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_command,
        render: render_command,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLUGIN_INVOKE,
        feature: FEATURE,
        help: "run a plugin panel action, like the ready calls plugin.panel shows",
        label: "Run a panel action",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PLUGIN, PANEL, ACTION, ITEM, ACT_PROJECT],
        },
        output: "toast, refresh",
        example: r#"{"plugin": "hello-notes", "panel": "notes", "action": "delete", "item": "3"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsApproval,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_invoke,
        render: render_invoke,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLUGIN_INSTALL,
        feature: FEATURE,
        help: "install a plugin from a folder, off; the card shows its manifest and permissions",
        label: "Install a plugin",
        class: Class::Write,
        scope: Scope::App,
        input: Schema { props: &[PATH] },
        output: "plugin",
        example: r#"{"path": "D:/plugins-src/hello-notes"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_install,
        render: render_install,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: PLUGIN_UPDATE,
        feature: FEATURE,
        help: "update a plugin from a folder; the card shows the version; new permissions wait",
        label: "Update a plugin",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[PLUGIN, PATH],
        },
        output: "plugin",
        example: r#"{"plugin": "hello-notes", "path": "D:/plugins-src/hello-notes-v2"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_update,
        render: render_update,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: PLUGIN_ENABLE,
        feature: FEATURE,
        help: "turn a plugin on or off; the card lists every permission it will hold",
        label: "Turn plugins on or off",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[PLUGIN, ON, ACCEPT],
        },
        output: "plugin",
        example: r#"{"plugin": "hello-notes", "on": true}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Stale,
        ],
        undo: Undo::None,
        bind: bind_enable,
        render: render_enable,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: PLUGIN_GRANT,
        feature: FEATURE,
        help: "approve held permissions or revoke some; people only",
        label: "Change plugin permissions",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema {
            props: &[PLUGIN, KEYS, ON],
        },
        output: "plugin",
        example: r#"{"plugin": "hello-notes", "keys": ["tool:add:write"], "on": false}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_grant,
        render: render_grant,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: PLUGIN_RESTART,
        feature: FEATURE,
        help: "restart a crashed or stuck plugin; the card names it",
        label: "Restart a plugin",
        class: Class::Write,
        scope: Scope::App,
        input: Schema { props: &[PLUGIN] },
        output: "plugin",
        example: r#"{"plugin": "hello-notes"}"#,
        errors: &[
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_restart,
        render: render_restart,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: PLUGIN_REMOVE,
        feature: FEATURE,
        help: "remove a plugin with its servers, rules and files; the card says if data stays",
        label: "Remove a plugin",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema {
            props: &[PLUGIN, KEEP_DATA],
        },
        output: "plugin",
        example: r#"{"plugin": "hello-notes", "keep_data": true}"#,
        errors: &[SurfaceErrorCode::NotAllowed, SurfaceErrorCode::NotFound],
        undo: Undo::None,
        bind: bind_remove,
        render: render_remove,
        self_service: false,
        person: Some(PAGE),
    },
    ActionSpec {
        id: PLUGIN_SIGNER_SET,
        feature: FEATURE,
        help: "trust or stop trusting a plugin publisher; people only",
        label: "Trust a plugin publisher",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema {
            props: &[KEY, SIGNER_NAME, ON],
        },
        output: "publishers",
        example: r#"{"key": "ed25519:AAAA", "name": "Example", "on": true}"#,
        errors: &[SurfaceErrorCode::BadInput, SurfaceErrorCode::NotAllowed],
        undo: Undo::None,
        bind: bind_signer_set,
        render: render_signer_set,
        self_service: false,
        person: Some(PAGE),
    },
];

pub static EVENTS: [EventSpec; 2] = [
    EventSpec {
        topic: PLUGIN_CHANGED,
        feature: FEATURE,
        help: "a plugin was installed, updated, held, approved, switched, crashed or removed",
        hub_kind: PLUGIN_CHANGED,
        render: render_changed_event,
    },
    EventSpec {
        topic: PLUGIN_PANEL_CHANGED,
        feature: FEATURE,
        help: "a plugin panel has new content",
        hub_kind: PLUGIN_PANEL_CHANGED,
        render: render_panel_event,
    },
];

pub fn redact_secrets(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            line.split(' ')
                .map(redact_word)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_word(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut run = String::new();
    for c in word.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
            run.push(c);
        } else {
            push_run(&mut out, &run);
            run.clear();
            out.push(c);
        }
    }
    push_run(&mut out, &run);
    out
}

fn push_run(out: &mut String, run: &str) {
    let core = run.trim_matches('.');
    if !core.is_empty() && looks_like_secret(core) {
        out.push_str(&run.replacen(core, "<redacted>", 1));
    } else {
        out.push_str(run);
    }
}

fn clean(text: &str, max_chars: usize) -> String {
    cut(&redact_secrets(text), max_chars)
}

pub fn entry_words(entry: EntryRef<'_>) -> String {
    match entry {
        EntryRef::Tool(tool) => format!("tool {tool}"),
        EntryRef::Command(command) => format!("command {command}"),
        EntryRef::PanelAction { panel, action } => format!("action {panel}.{action}"),
    }
}

fn error(
    code: SurfaceErrorCode,
    message: String,
    valid: Vec<String>,
    next: Option<String>,
) -> SurfaceError {
    SurfaceError {
        code,
        message,
        valid,
        example: None,
        next,
    }
}

pub fn turned_off_message(plugin: &str, entry: EntryRef<'_>) -> String {
    format!(
        "plugin {plugin}: {} was turned off by the user",
        entry_words(entry)
    )
}

pub fn held_message(plugin: &str, version: &str, entry: EntryRef<'_>) -> String {
    format!(
        "plugin {plugin} {version}: {} is waiting for the user to approve it; its other entries keep working",
        entry_words(entry)
    )
}

pub fn crashed_message(plugin: &str, tail: &str) -> String {
    format!("plugin {plugin} crashed: {}", clean(tail, 300))
}

pub fn timeout_message(plugin: &str, tool: &str, secs: u32) -> String {
    format!("plugin {plugin} did not answer {tool} within {secs} s; the call was cancelled")
}

pub fn turned_off(plugin: &str, entry: EntryRef<'_>) -> SurfaceError {
    error(
        SurfaceErrorCode::NotAllowed,
        turned_off_message(plugin, entry),
        Vec::new(),
        Some(ASK_USER.to_owned()),
    )
}

pub fn held(plugin: &str, version: &str, entry: EntryRef<'_>) -> SurfaceError {
    held_error(held_message(plugin, version, entry))
}

fn held_error(message: String) -> SurfaceError {
    error(
        SurfaceErrorCode::NeedsApproval,
        message,
        Vec::new(),
        Some(ASK_USER.to_owned()),
    )
}

pub fn plugin_off(plugin: &str) -> SurfaceError {
    error(
        SurfaceErrorCode::NotAllowed,
        format!("plugin {plugin} is off"),
        Vec::new(),
        Some(ASK_USER.to_owned()),
    )
}

pub fn crashed(plugin: &str, tail: &str) -> SurfaceError {
    crashed_error(crashed_message(plugin, tail))
}

fn crashed_error(message: String) -> SurfaceError {
    error(
        SurfaceErrorCode::Unavailable,
        message,
        Vec::new(),
        Some(
            "the user can restart it in Settings › Plugins; other plugins are not affected"
                .to_owned(),
        ),
    )
}

pub fn timed_out(plugin: &str, tool: &str, secs: u32) -> SurfaceError {
    timeout_error(timeout_message(plugin, tool, secs))
}

fn timeout_error(message: String) -> SurfaceError {
    error(
        SurfaceErrorCode::Unavailable,
        message,
        Vec::new(),
        Some("try once more, or tell the user".to_owned()),
    )
}

pub fn cannot_run(reason: &str) -> SurfaceError {
    error(
        SurfaceErrorCode::Unavailable,
        clean(reason, 300),
        Vec::new(),
        Some("tell the user".to_owned()),
    )
}

pub fn unknown_entry(id: &str, known: &[&str]) -> SurfaceError {
    error(
        SurfaceErrorCode::UnknownAction,
        format!("no plugin entry {id}"),
        nearest(id, known, 3)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        Some(format!("forge_find(feature=\"{FEATURE}\")")),
    )
}

pub fn admin_only(id: &str) -> SurfaceError {
    error(
        SurfaceErrorCode::NotAllowed,
        format!("only people can do this; {id} is never for agents"),
        Vec::new(),
        Some(ASK_USER.to_owned()),
    )
}

pub fn no_panel(plugin: &str, panel: &str, known: &[&str]) -> SurfaceError {
    error(
        SurfaceErrorCode::NotFound,
        format!("plugin {plugin} has no panel {panel}"),
        known.iter().map(|k| (*k).to_owned()).collect(),
        Some(format!("forge_read(\"{PLUGINS}\") lists the panels")),
    )
}

pub fn panel_undrawable(plugin: &str, reason: &str) -> SurfaceError {
    error(
        SurfaceErrorCode::Unavailable,
        format!(
            "{plugin} sent a panel Forge can't draw: {}",
            clean(reason, 200)
        ),
        Vec::new(),
        Some("tell the user".to_owned()),
    )
}

pub fn teach(refusal: CallRefusal, id: &str) -> SurfaceError {
    let read_plugins = format!("forge_read(\"{PLUGINS}\")");
    match refusal {
        CallRefusal::NotFound { what } => error(
            SurfaceErrorCode::NotFound,
            format!("{what} was not found"),
            Vec::new(),
            Some(read_plugins),
        ),
        CallRefusal::Exists { what } => error(
            SurfaceErrorCode::BadInput,
            format!("{what} already exists"),
            Vec::new(),
            Some(format!("{read_plugins} lists what is installed")),
        ),
        CallRefusal::Stale { current } => error(
            SurfaceErrorCode::Stale,
            format!("the plugin changed meanwhile (rev {current})"),
            Vec::new(),
            Some(format!("{read_plugins}, then try again")),
        ),
        CallRefusal::PeopleOnly { why } => error(
            SurfaceErrorCode::NotAllowed,
            clean(&why, 300),
            Vec::new(),
            Some(ASK_USER.to_owned()),
        ),
        CallRefusal::Invalid { field, why } => error(
            SurfaceErrorCode::BadInput,
            format!("`{field}`: {}", clean(&why, 300)),
            Vec::new(),
            Some(format!("forge_find(\"{id}\") shows the input")),
        ),
        CallRefusal::TooLarge { what, max_bytes } => error(
            SurfaceErrorCode::BadInput,
            format!("{what} is larger than {max_bytes} bytes"),
            Vec::new(),
            None,
        ),
        CallRefusal::Busy { what } => error(
            SurfaceErrorCode::Busy,
            clean(&what, 200),
            Vec::new(),
            Some("try again in a moment".to_owned()),
        ),
        CallRefusal::Failed { what, detail } => match what.as_str() {
            WHAT_HELD => held_error(clean(&detail, 300)),
            WHAT_CRASHED => crashed_error(clean(&detail, 400)),
            WHAT_TIMEOUT => timeout_error(clean(&detail, 300)),
            WHAT_UNDRAWABLE => match detail.split_once(' ') {
                Some((plugin, reason)) => panel_undrawable(plugin, reason),
                None => panel_undrawable(&detail, "it sent nothing Forge can read"),
            },
            _ => error(
                SurfaceErrorCode::Unavailable,
                format!("{what} failed: {}", clean(&detail, 400)),
                Vec::new(),
                Some("tell the user".to_owned()),
            ),
        },
    }
}

fn plugin_of(input: &Value, id: &str) -> Result<PluginId, SurfaceError> {
    let name = input
        .get("plugin")
        .and_then(Value::as_str)
        .unwrap_or_default();
    PluginId::try_from(name).map_err(|why| {
        error(
            SurfaceErrorCode::BadInput,
            format!("`plugin` {}: {why}", cut(name, 40)),
            Vec::new(),
            Some(format!(
                "forge_read(\"{PLUGINS}\") lists the names; `{id}` needs one"
            )),
        )
    })
}

fn text_of(input: &Value, name: &str) -> String {
    input
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn strings_of(input: &Value, name: &str) -> Vec<String> {
    input
        .get(name)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(|s| s.trim().to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn flag(input: &Value, name: &str) -> bool {
    input.get(name).and_then(Value::as_bool).unwrap_or(false)
}

pub fn setup_intent(id: &str, input: &Value) -> Intent {
    let plugin = cut(&text_of(input, "plugin"), 40);
    let path = cut(&text_of(input, "path"), 120);
    let (what, undo) = match id {
        PLUGIN_INSTALL => (
            format!("Install a plugin from {path}; it lands off"),
            Some(format!("Undo: {PLUGIN_REMOVE}")),
        ),
        PLUGIN_UPDATE => (format!("Update plugin {plugin} from {path}"), None),
        PLUGIN_ENABLE if flag(input, "on") => (
            format!("Turn on plugin {plugin}; it holds the permissions below"),
            Some(format!("Undo: {PLUGIN_ENABLE} with on: false")),
        ),
        PLUGIN_ENABLE => (format!("Turn off plugin {plugin}"), None),
        PLUGIN_RESTART => (format!("Restart plugin {plugin}"), None),
        _ if flag(input, "keep_data") => (
            format!("Remove plugin {plugin} with its servers and rules; its data folder is kept"),
            None,
        ),
        _ => (
            format!("Remove plugin {plugin} with its servers, rules and data"),
            None,
        ),
    };
    Intent {
        what,
        targets: Vec::new(),
        undo,
    }
}

fn plugins_request(call: PluginCall) -> Request {
    Request::Plugins { call }
}

fn bind_list(_: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::List))
}

fn bind_signers(_: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Signers))
}

fn bind_panel(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Panel {
        plugin: plugin_of(input, PLUGIN_PANEL)?,
        panel: text_of(input, "panel"),
        project: input_project(input).unwrap_or(ctx.project),
        refresh: flag(input, "refresh"),
    }))
}

fn bind_command(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Command {
        plugin: plugin_of(input, PLUGIN_COMMAND)?,
        command: text_of(input, "command"),
        project: input_project(input).unwrap_or(ctx.project),
    }))
}

fn bind_invoke(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let item = text_of(input, "item");
    Ok(plugins_request(PluginCall::Invoke {
        plugin: plugin_of(input, PLUGIN_INVOKE)?,
        panel: text_of(input, "panel"),
        action: text_of(input, "action"),
        item: (!item.is_empty()).then_some(item),
        project: input_project(input).unwrap_or(ctx.project),
    }))
}

fn bind_install(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Install {
        path: text_of(input, "path").into(),
    }))
}

fn bind_update(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Update {
        plugin: plugin_of(input, PLUGIN_UPDATE)?,
        path: text_of(input, "path").into(),
    }))
}

fn bind_enable(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Enable {
        plugin: plugin_of(input, PLUGIN_ENABLE)?,
        on: flag(input, "on"),
        accept: strings_of(input, "accept"),
    }))
}

fn bind_grant(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Grant {
        plugin: plugin_of(input, PLUGIN_GRANT)?,
        keys: strings_of(input, "keys"),
        on: flag(input, "on"),
    }))
}

fn bind_restart(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Restart {
        plugin: plugin_of(input, PLUGIN_RESTART)?,
    }))
}

fn bind_remove(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(plugins_request(PluginCall::Remove {
        plugin: plugin_of(input, PLUGIN_REMOVE)?,
        keep_data: flag(input, "keep_data"),
    }))
}

fn bind_signer_set(input: &Value, _: &BindCtx) -> Result<Request, SurfaceError> {
    let name = text_of(input, "name");
    Ok(plugins_request(PluginCall::Signer {
        key: text_of(input, "key"),
        name: (!name.is_empty()).then_some(name),
        on: flag(input, "on"),
    }))
}

fn reply_of(reply: Reply, id: &str) -> Result<PluginReply, SurfaceError> {
    match reply {
        Reply::Plugins {
            reply: PluginReply::Refused(refusal),
        } => Err(teach(refusal, id)),
        Reply::Plugins { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn state_words(row: &PluginRow) -> String {
    if !row.enabled {
        return "off".to_owned();
    }
    let state = match &row.state {
        PluginState::Off => "stopped".to_owned(),
        PluginState::Ready => "ready".to_owned(),
        PluginState::Starting => "starting".to_owned(),
        PluginState::Running => "running".to_owned(),
        PluginState::Hung => "hung".to_owned(),
        PluginState::Crashed { message, restarts } => {
            format!("crashed after {restarts} restarts: {}", clean(message, 120))
        }
        PluginState::Blocked { reason } => format!("blocked: {}", clean(reason, 120)),
        PluginState::Unavailable { reason } => format!("unavailable: {}", clean(reason, 120)),
    };
    format!("on · {state}")
}

fn trust_words(trust: &Trust) -> String {
    match trust {
        Trust::Unsigned => "unsigned".to_owned(),
        Trust::Signed { name, .. } => format!("signed by {}", cut(name, 40)),
    }
}

fn strip_plugin_prefix<'a>(plugin: &str, id: &'a str) -> &'a str {
    id.strip_prefix(&format!("{DYNAMIC_PREFIX}{plugin}."))
        .unwrap_or(id)
}

fn entry_line(label: &str, entry: &EntryRow) -> String {
    format!(
        "  {label} · {} · {}",
        snake(&entry.class),
        snake(&entry.grant)
    )
}

fn plugin_block(row: &PluginRow) -> String {
    let id = row.id.as_str();
    let pending = row.held.as_ref().map_or(0, |held| held.pending.len());
    let mut text = format!(
        "{} {} · {} · {} · {}, {}, {} · held: {pending}",
        cut(id, 32),
        cut(&row.version, 20),
        state_words(row),
        trust_words(&row.trust),
        plural(row.tools.len(), "tool"),
        plural(row.panels.len(), "panel"),
        plural(row.commands.len(), "command"),
    );
    for tool in &row.tools {
        text.push('\n');
        text.push_str(&entry_line(&cut(&tool.id, 64), tool));
    }
    for command in &row.commands {
        text.push('\n');
        let label = format!("command {}", strip_plugin_prefix(id, &command.id));
        text.push_str(&entry_line(&label, command));
    }
    for panel in &row.panels {
        for action in &panel.actions {
            text.push('\n');
            let label = format!(
                "panel {} action {}",
                cut(&panel.id, 32),
                strip_plugin_prefix(id, &action.id).trim_start_matches(&format!("{}.", panel.id))
            );
            text.push_str(&entry_line(&label, action));
        }
    }
    if let Some(held) = &row.held {
        text.push_str(&format!(
            "\n  held: {} wants {}; {} keeps working",
            cut(&held.to, 20),
            cut(&held.pending.join(", "), 200),
            cut(&held.from, 20)
        ));
    }
    text
}

fn render_list(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let PluginReply::Plugins { rows, .. } = reply_of(reply, PLUGINS)? else {
        return Err(unexpected_reply(PLUGINS));
    };
    let mut text = format!("plugins · {} installed · rev {}", rows.len(), ctx.rev);
    let mut skipped = 0;
    for row in &rows {
        let block = plugin_block(row);
        if text.len() + 1 + block.len() > CAP - 200 {
            skipped += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&block);
    }
    if rows.is_empty() {
        text.push_str("\nno plugins installed");
    }
    if skipped > 0 {
        text.push_str(&format!(
            "\n… {skipped} more: forge_read(\"{PLUGINS}\", {{\"format\": \"json\"}})"
        ));
    }
    text.push_str("\nplugins run only when a person turns them on; people install and approve in Settings › Plugins");
    let data = json!({ "rows": rows });
    Ok(finish(text, data, params, ctx))
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

fn invoke_call(shown: &PanelShown, action: &str, item: Option<&str>) -> String {
    let mut args = format!(
        "{{\"plugin\": {}, \"panel\": {}, \"action\": {}",
        quoted(shown.plugin.as_str()),
        quoted(&shown.panel),
        quoted(action)
    );
    if let Some(item) = item {
        args.push_str(&format!(", \"item\": {}", quoted(item)));
    }
    args.push('}');
    format!("forge_do(\"{PLUGIN_INVOKE}\", {args})")
}

fn level_word(level: StatusLevel) -> &'static str {
    match level {
        StatusLevel::Ok => "ok",
        StatusLevel::Info => "info",
        StatusLevel::Warn => "warn",
        StatusLevel::Error => "error",
    }
}

fn block_lines(block: &Block, shown: &PanelShown) -> Vec<String> {
    match block {
        Block::Metrics { items } => items
            .iter()
            .map(|m| {
                let value = m.value.as_deref().map_or("—".to_owned(), |v| clean(v, 80));
                format!("{}: {value}", clean(&m.label, 60))
            })
            .collect(),
        Block::Table { columns, rows } => {
            let join = |cells: &[String]| {
                cells
                    .iter()
                    .map(|c| clean(c, CELL_CHARS))
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            let mut lines = vec![join(columns)];
            lines.extend(rows.iter().take(TABLE_ROWS).map(|row| join(row)));
            if rows.len() > TABLE_ROWS {
                lines.push(format!("… {} more rows", rows.len() - TABLE_ROWS));
            }
            lines
        }
        Block::List { items } => items
            .iter()
            .map(|item| {
                let mut line = format!("- {}", clean(&item.text, CELL_CHARS));
                if let Some(detail) = &item.detail {
                    line.push_str(&format!(" — {}", clean(detail, CELL_CHARS)));
                }
                if let Some(id) = &item.id {
                    line.push_str(&format!(" (id {})", cut(id, 40)));
                }
                line
            })
            .collect(),
        Block::Actions { actions } => actions
            .iter()
            .map(|button| {
                format!(
                    "{}: {}",
                    clean(&button.label, 60),
                    invoke_call(shown, &button.action, button.item.as_deref())
                )
            })
            .collect(),
        Block::Status { level, text } => {
            vec![format!(
                "[{}] {}",
                level_word(*level),
                clean(text, CELL_CHARS)
            )]
        }
        Block::Text { text } => vec![clean(text, 400)],
        Block::Form { .. } | Block::WebPage { .. } | Block::Unknown => {
            vec!["(a block this Forge cannot draw yet)".to_owned()]
        }
    }
}

pub fn panel_text(shown: &PanelShown, ctx: &RenderCtx) -> String {
    let mut text = format!(
        "plugin {} · panel {} · updated {} ago · rev {}",
        shown.plugin,
        cut(&shown.panel, 32),
        age(ctx.now_ms, shown.at_ms),
        ctx.rev
    );
    if let Some(title) = &shown.view.title {
        text.push('\n');
        text.push_str(&clean(title, 80));
    }
    let mut cut_at = None;
    'blocks: for (index, block) in shown.view.blocks.iter().enumerate() {
        for line in block_lines(block, shown) {
            if text.len() + 1 + line.len() > CAP - 160 {
                cut_at = Some(index);
                break 'blocks;
            }
            text.push('\n');
            text.push_str(&line);
        }
    }
    if cut_at.is_some() {
        text.push_str(&format!(
            "\n… cut: forge_read(\"{PLUGIN_PANEL}\", {{\"plugin\": {}, \"panel\": {}, \"format\": \"json\"}})",
            quoted(shown.plugin.as_str()),
            quoted(&shown.panel)
        ));
    }
    text
}

fn render_panel(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let PluginReply::Panel(shown) = reply_of(reply, PLUGIN_PANEL)? else {
        return Err(unexpected_reply(PLUGIN_PANEL));
    };
    let text = panel_text(&shown, ctx);
    Ok(finish(text, panel_json(&shown), params, ctx))
}

fn clean_strings(value: &mut Value) {
    match value {
        Value::String(text) => *text = clean(text, CAP),
        Value::Array(items) => items.iter_mut().for_each(clean_strings),
        Value::Object(map) => map.values_mut().for_each(clean_strings),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn panel_json(shown: &PanelShown) -> Value {
    let mut data = json!(shown);
    clean_strings(&mut data);
    let mut dropped = 0usize;
    while data.to_string().len() > CAP {
        let popped = data
            .pointer_mut("/view/blocks")
            .and_then(Value::as_array_mut)
            .and_then(Vec::pop);
        if popped.is_none() {
            break;
        }
        dropped += 1;
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "cut".to_owned(),
                json!(format!(
                    "{dropped} more blocks not shown; the panel is too large for one read"
                )),
            );
        }
    }
    if data.to_string().len() > CAP {
        if let Some(view) = data.pointer_mut("/view") {
            *view = json!({ "blocks": [] });
        }
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "cut".to_owned(),
                json!("the panel is too large for one read; open it in Forge"),
            );
        }
    }
    data
}

fn signer_line(row: &SignerRow, ctx: &RenderCtx) -> String {
    format!(
        "{} · {} · added {} ago",
        cut(&row.name, 40),
        cut(&row.key, 60),
        age(ctx.now_ms, row.added_ms)
    )
}

fn render_signers(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let PluginReply::Signers(rows) = reply_of(reply, PLUGIN_SIGNERS)? else {
        return Err(unexpected_reply(PLUGIN_SIGNERS));
    };
    let mut text = format!("trusted publishers · {} · rev {}", rows.len(), ctx.rev);
    for row in rows.iter().take(40) {
        text.push('\n');
        text.push_str(&signer_line(row, ctx));
    }
    if rows.is_empty() {
        text.push_str(
            "\nnone; signed plugins from other publishers are refused until a person trusts them",
        );
    }
    text.push_str("\npeople change this in Settings › Plugins");
    Ok(finish(text, json!({ "rows": rows }), params, ctx))
}

fn invoked_outcome(head: String, result: &InvokeResult) -> ActOutcome {
    let mut text = head;
    if let Some(toast) = &result.toast {
        text.push('\n');
        text.push_str(&clean(toast, 300));
    }
    if !result.refresh.is_empty() {
        let panels: Vec<String> = result.refresh.iter().map(|p| cut(p, 32)).collect();
        text.push_str(&format!("\nchanged panels: {}", panels.join(", ")));
    }
    ActOutcome {
        text,
        data: json!(result),
        undo: None,
    }
}

fn render_command(reply: Reply, input: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let PluginReply::Invoked(result) = reply_of(reply, PLUGIN_COMMAND)? else {
        return Err(unexpected_reply(PLUGIN_COMMAND));
    };
    let head = format!(
        "plugin {}: ran command {}",
        cut(&text_of(input, "plugin"), 32),
        cut(&text_of(input, "command"), 32)
    );
    Ok(invoked_outcome(head, &result))
}

fn render_invoke(reply: Reply, input: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let PluginReply::Invoked(result) = reply_of(reply, PLUGIN_INVOKE)? else {
        return Err(unexpected_reply(PLUGIN_INVOKE));
    };
    let head = format!(
        "plugin {}: ran action {}.{}",
        cut(&text_of(input, "plugin"), 32),
        cut(&text_of(input, "panel"), 32),
        cut(&text_of(input, "action"), 32)
    );
    Ok(invoked_outcome(head, &result))
}

fn changed_outcome(
    reply: Reply,
    id: &str,
    verb: impl FnOnce(&PluginRow) -> String,
) -> Result<ActOutcome, SurfaceError> {
    let PluginReply::Changed(row) = reply_of(reply, id)? else {
        return Err(unexpected_reply(id));
    };
    let mut text = format!("plugin {} {} {}", row.id, cut(&row.version, 20), verb(&row));
    if let Some(held) = &row.held {
        text.push_str(&format!(
            "\n{} wants {}; {} keeps working until the user approves",
            cut(&held.to, 20),
            cut(&held.pending.join(", "), 200),
            cut(&held.from, 20)
        ));
    }
    Ok(ActOutcome {
        text,
        data: json!(row),
        undo: None,
    })
}

fn render_install(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    changed_outcome(reply, PLUGIN_INSTALL, |_| {
        "installed; it stays off until the user turns it on in Settings › Plugins".to_owned()
    })
}

fn render_update(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    changed_outcome(reply, PLUGIN_UPDATE, |row| {
        if row.held.is_some() {
            "updated; new permissions wait for the user".to_owned()
        } else {
            "updated".to_owned()
        }
    })
}

fn render_enable(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    changed_outcome(reply, PLUGIN_ENABLE, |row| {
        if row.enabled {
            "is on".to_owned()
        } else {
            "is off".to_owned()
        }
    })
}

fn render_grant(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    changed_outcome(reply, PLUGIN_GRANT, |_| "permissions changed".to_owned())
}

fn render_restart(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    changed_outcome(reply, PLUGIN_RESTART, |_| "restarted".to_owned())
}

fn render_remove(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let PluginReply::Removed { plugin, left } = reply_of(reply, PLUGIN_REMOVE)? else {
        return Err(unexpected_reply(PLUGIN_REMOVE));
    };
    let mut text = format!("removed plugin {plugin}");
    if !left.is_empty() {
        let left: Vec<String> = left.iter().map(|l| cut(l, 80)).collect();
        text.push_str(&format!("; could not remove: {}", left.join(", ")));
    }
    Ok(ActOutcome {
        text,
        data: json!({"plugin": plugin, "left": left}),
        undo: None,
    })
}

fn render_signer_set(reply: Reply, _: &Value, _: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let PluginReply::Signers(rows) = reply_of(reply, PLUGIN_SIGNER_SET)? else {
        return Err(unexpected_reply(PLUGIN_SIGNER_SET));
    };
    Ok(ActOutcome {
        text: format!("trusted publishers: {}", rows.len()),
        data: json!({ "rows": rows }),
        undo: None,
    })
}

pub fn render_tool(reply: Reply, id: &str) -> Result<ActOutcome, SurfaceError> {
    let PluginReply::Tool { text, cut } = reply_of(reply, id)? else {
        return Err(unexpected_reply(id));
    };
    let text = redact_secrets(&text);
    Ok(ActOutcome {
        data: json!({ "text": text, "cut": cut }),
        text,
        undo: None,
    })
}

fn render_changed_event(event: &Event) -> Option<String> {
    let plugin = event.payload.get("plugin")?.as_str()?;
    let change = event.payload.get("change")?.as_str()?;
    let version = event
        .payload
        .get("version")
        .and_then(Value::as_str)
        .map(|v| format!(" {}", cut(v, 20)))
        .unwrap_or_default();
    let by = event
        .payload
        .get("by")
        .and_then(Value::as_str)
        .map(|by| format!(" by {}", cut(by, 40)))
        .unwrap_or_default();
    Some(format!(
        "plugin: {}{version} {}{by}",
        cut(plugin, 32),
        cut(change, 20)
    ))
}

fn render_panel_event(event: &Event) -> Option<String> {
    let plugin = event.payload.get("plugin")?.as_str()?;
    let panel = event.payload.get("panel")?.as_str()?;
    Some(format!(
        "plugin {}: panel {} changed",
        cut(plugin, 32),
        cut(panel, 32)
    ))
}
