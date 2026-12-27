use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{ReadFormat, cut, finish, input_project, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::PROJECT;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_settings::{SettingSet, SettingsCall, SettingsError, SettingsLayer, SettingsReply};
use crate::settings::{
    AGENTS_APPEARANCE, APPEARANCE_FOLLOW_SYSTEM, APPEARANCE_ICONS, APPEARANCE_THEME,
    APPEARANCE_THEME_LIGHT, ASSISTANT_CATCH_UP, ASSISTANT_IDLE_OFF, ASSISTANT_LISTEN,
    ASSISTANT_MICROPHONE, ASSISTANT_NAME, ASSISTANT_PERMISSIONS, ASSISTANT_SAY_DONE,
    ASSISTANT_STOP_AT, ASSISTANT_VOICE, ASSISTANT_VOICE_NAME, ASSISTANT_VOICE_RATE,
    AUTOMATIONS_WEBHOOK, AUTOMATIONS_WEBHOOK_PORT, COMPACT_AT, CRASH_KEEP, DEV_COMMAND,
    EDITOR_AGENT_MARKS, EDITOR_FONT_SIZE, EVIDENCE_TOOL_ADB, EVIDENCE_TOOL_APKTOOL,
    EVIDENCE_TOOL_GHIDRA, EVIDENCE_TOOL_JADX, EVIDENCE_TOOL_JDK, EVIDENCE_TOOL_NODE, FULL_CONTROL,
    INDEX_BACKEND, KEEP_AWAKE, LOG_LEVEL, MCP_AGENT_ADD, NOTIFY_FINISHED, NOTIFY_NEEDS_YOU,
    PACKS_ON, PAIR_DEFAULT, PATHS_WORK_DIR, PC_CONTROL, PLUGINS_DIR, SEO_CRAWL_MAX_PAGES,
    SEO_CRAWL_RATE, SKILLS_OFF, START_AT_SIGN_IN, SettingKind, TOOLS_DIR, UI_DENSITY, UI_FONT_SIZE,
    UI_OPEN_IN, UI_REDUCE_MOTION, UPDATES_AUTO_CHECK, VERIFY_COMMANDS, WORKSPACE_GRANT,
    WORKSPACE_GRANT_LEADS, WORKSPACE_GRANT_ROLES, check_value, setting,
};
use crate::{Event, ProjectId};

pub const FEATURE: &str = "settings";
pub const SETTINGS: &str = "settings";
pub const SETTINGS_SET: &str = "settings.set";
pub const SETTINGS_CHANGED: &str = "settings.changed";
pub const HUB_CHANGED: &str = "settings.changed";
pub const SETTINGS_REFUSED: &str = "settings.refused";
pub const HUB_REFUSED: &str = "settings.refused";

pub const EXPOSE_READ: Exposure = Exposure::Resource(SETTINGS);
pub const EXPOSE_SET: Exposure = Exposure::Action(SETTINGS_SET);
pub const EXPOSE_SEARCH: Exposure = Exposure::Resource(SETTINGS_SEARCH);
pub const SETTINGS_SEARCH: &str = "settings.search";
const HITS_SHOWN: usize = 12;

pub const LATER: &[&str] = &[];

pub const KEYS: &[&str] = &[
    DEV_COMMAND,
    VERIFY_COMMANDS,
    PAIR_DEFAULT,
    COMPACT_AT,
    WORKSPACE_GRANT,
    APPEARANCE_THEME,
    APPEARANCE_THEME_LIGHT,
    APPEARANCE_FOLLOW_SYSTEM,
    APPEARANCE_ICONS,
    UI_DENSITY,
    UI_FONT_SIZE,
    EDITOR_FONT_SIZE,
    UI_REDUCE_MOTION,
    UI_OPEN_IN,
    EDITOR_AGENT_MARKS,
    SKILLS_OFF,
    PACKS_ON,
    LOG_LEVEL,
    AGENTS_APPEARANCE,
    MCP_AGENT_ADD,
    WORKSPACE_GRANT_LEADS,
    WORKSPACE_GRANT_ROLES,
    PATHS_WORK_DIR,
    TOOLS_DIR,
    PLUGINS_DIR,
    EVIDENCE_TOOL_NODE,
    EVIDENCE_TOOL_GHIDRA,
    EVIDENCE_TOOL_JDK,
    EVIDENCE_TOOL_APKTOOL,
    EVIDENCE_TOOL_JADX,
    EVIDENCE_TOOL_ADB,
    SEO_CRAWL_MAX_PAGES,
    SEO_CRAWL_RATE,
    AUTOMATIONS_WEBHOOK,
    AUTOMATIONS_WEBHOOK_PORT,
    UPDATES_AUTO_CHECK,
    START_AT_SIGN_IN,
    CRASH_KEEP,
    INDEX_BACKEND,
    NOTIFY_FINISHED,
    NOTIFY_NEEDS_YOU,
    ASSISTANT_VOICE,
    ASSISTANT_VOICE_NAME,
    ASSISTANT_VOICE_RATE,
    ASSISTANT_NAME,
    ASSISTANT_LISTEN,
    ASSISTANT_MICROPHONE,
    ASSISTANT_SAY_DONE,
    ASSISTANT_CATCH_UP,
    ASSISTANT_IDLE_OFF,
    ASSISTANT_STOP_AT,
    KEEP_AWAKE,
    ASSISTANT_PERMISSIONS,
    PC_CONTROL,
    FULL_CONTROL,
];

const CAP: usize = super::sessions::TEXT_CAP_BYTES;
const VALUE_CHARS: usize = 300;

const KEY: Prop = Prop {
    name: "key",
    ty: Ty::Enum(KEYS),
    required: true,
    help: "the setting; forge_read(\"settings\") lists them",
};

const TEXT: Prop = Prop {
    name: "text",
    ty: Ty::Str { max_len: 2000 },
    required: false,
    help: "value of a text or choice setting",
};

const NUMBER: Prop = Prop {
    name: "number",
    ty: Ty::Int {
        min: i64::MIN,
        max: i64::MAX,
    },
    required: false,
    help: "value of a number setting",
};

const FLAG: Prop = Prop {
    name: "flag",
    ty: Ty::Bool,
    required: false,
    help: "value of an on/off setting",
};

const LIST: Prop = Prop {
    name: "list",
    ty: Ty::StrList {
        max_items: 64,
        max_len: 512,
    },
    required: false,
    help: "value of a list setting",
};

const CLEAR: Prop = Prop {
    name: "clear",
    ty: Ty::Bool,
    required: false,
    help: "remove the value so the app value or the default applies",
};

const LAYER: Prop = Prop {
    name: "layer",
    ty: Ty::Enum(&["project", "app"]),
    required: false,
    help: "project, or app (the default for app-only settings); agents set app appearance only when agents.appearance is on",
};

const REV: Prop = Prop {
    name: "rev",
    ty: Ty::Int {
        min: 0,
        max: i64::MAX,
    },
    required: false,
    help: "the settings rev you read; refused as stale if the setting changed since",
};

const QUERY: Prop = Prop {
    name: "query",
    ty: Ty::Str { max_len: 80 },
    required: true,
    help: "a word or two, like theme or font size",
};

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: SETTINGS,
        feature: FEATURE,
        help: "this project's settings with where each value comes from",
        label: "Project settings",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &["key", "value", "source", "security", "live", "rev"],
        bind: bind_read,
        render: render_read,
    },
    ResourceSpec {
        id: SETTINGS_SEARCH,
        feature: FEATURE,
        help: "find settings pages and keys by a word, like the settings search box",
        label: "Search settings",
        scope: Scope::App,
        params: Schema { props: &[QUERY] },
        fields: &["page", "title", "key", "summary"],
        bind: bind_search,
        render: render_search,
    },
];

pub static ACTIONS: [ActionSpec; 1] = [ActionSpec {
    id: SETTINGS_SET,
    feature: FEATURE,
    help: "change, set or clear one setting; security settings are people-only",
    label: "Change setting…",
    class: Class::Write,
    scope: Scope::Project,
    input: Schema {
        props: &[KEY, TEXT, NUMBER, FLAG, LIST, CLEAR, LAYER, REV, PROJECT],
    },
    output: "rev",
    example: r#"{"key": "dev.command", "text": "npm run dev"}"#,
    errors: &[
        SurfaceErrorCode::BadInput,
        SurfaceErrorCode::NotAllowed,
        SurfaceErrorCode::NeedsGrant,
        SurfaceErrorCode::Stale,
    ],
    undo: Undo::Token,
    bind: bind_set,
    render: render_set,
    self_service: false,
    person: None,
}];

pub static EVENTS: [EventSpec; 2] = [
    EventSpec {
        topic: SETTINGS_CHANGED,
        feature: FEATURE,
        help: "a setting of this project changed",
        hub_kind: HUB_CHANGED,
        render: render_changed_event,
    },
    EventSpec {
        topic: SETTINGS_REFUSED,
        feature: FEATURE,
        help: "an agent's appearance change was refused because agents.appearance is off",
        hub_kind: HUB_REFUSED,
        render: render_refused_event,
    },
];

fn bad(message: impl Into<String>, example: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.into(),
        valid: Vec::new(),
        example: Some(format!("forge_do(\"{SETTINGS_SET}\", {example})")),
        next: None,
    }
}

pub fn for_the_whole_app(id: &str, input: &Value) -> bool {
    id == SETTINGS
        || (id == SETTINGS_SET
            && match input.get("layer").and_then(Value::as_str) {
                Some(layer) => layer == "app",
                None => input
                    .get("key")
                    .and_then(Value::as_str)
                    .is_some_and(app_only),
            })
}

fn project_of(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn bind_read(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Settings {
        call: SettingsCall::Read {
            project: project_of(params, ctx),
        },
    })
}

fn bind_search(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if query.is_empty() {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`settings.search`: `query` is empty".to_owned(),
            valid: Vec::new(),
            example: Some(r#"forge_read("settings.search", {"query": "theme"})"#.to_owned()),
            next: Some(
                "give a word to look for; forge_read(\"settings\") lists every key".to_owned(),
            ),
        });
    }
    Ok(Request::Settings {
        call: SettingsCall::Search { query },
    })
}

fn render_search(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let SettingsReply::Hits(hits) = reply_of(reply, SETTINGS_SEARCH)? else {
        return Err(unexpected_reply(SETTINGS_SEARCH));
    };
    let query = cut(
        params
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        60,
    );
    let mut text = format!(
        "{SETTINGS_SEARCH} \"{query}\" · {} hit{} · rev {}",
        hits.len(),
        if hits.len() == 1 { "" } else { "s" },
        ctx.rev
    );
    if hits.is_empty() {
        text.push_str(
            "\nno setting matches; try one word, or forge_read(\"settings\") for every key",
        );
    }
    for hit in hits.iter().take(HITS_SHOWN) {
        let line = match &hit.key {
            Some(key) => format!(
                "{} · {} · {}",
                hit.page,
                cut(key, 60),
                cut(&hit.summary, 70)
            ),
            None => format!(
                "{} · page {} · {}",
                hit.page,
                cut(&hit.title, 40),
                cut(&hit.summary, 70)
            ),
        };
        text.push('\n');
        text.push_str(&line);
    }
    if hits.len() > HITS_SHOWN {
        text.push_str(&format!(
            "\n… {} more; narrow the query",
            hits.len() - HITS_SHOWN
        ));
    }
    let data = json!({
        "query": query,
        "hits": hits.iter().take(HITS_SHOWN).map(|hit| json!({
            "page": hit.page,
            "title": hit.title,
            "key": hit.key,
            "summary": hit.summary,
        })).collect::<Vec<_>>(),
    });
    Ok(finish(text, data, params, ctx))
}

fn bind_set(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let key = input
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let clear = input.get("clear").and_then(Value::as_bool) == Some(true);
    let given: Vec<Value> = ["text", "number", "flag", "list"]
        .iter()
        .filter_map(|name| input.get(*name).filter(|v| !v.is_null()).cloned())
        .collect();
    let value = match (given.as_slice(), clear) {
        ([value], false) => Some(value.clone()),
        ([], true) => None,
        _ => {
            return Err(bad(
                "give exactly one of text, number, flag, list, or clear: true",
                r#"{"key": "session.compact_at", "number": 80}"#,
            ));
        }
    };
    let layer = match input.get("layer").and_then(Value::as_str) {
        Some("app") => SettingsLayer::App,
        Some(_) => SettingsLayer::Project,
        None if app_only(&key) => SettingsLayer::App,
        None => SettingsLayer::Project,
    };
    let rev = input
        .get("rev")
        .and_then(Value::as_i64)
        .and_then(|rev| u64::try_from(rev).ok());
    Ok(Request::Settings {
        call: SettingsCall::Set(SettingSet {
            project: project_of(input, ctx),
            layer,
            key,
            value,
            rev,
        }),
    })
}

fn field_of(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "flag",
        Value::Number(_) => "number",
        Value::Array(_) => "list",
        Value::Null | Value::String(_) | Value::Object(_) => "text",
    }
}

fn app_only(key: &str) -> bool {
    setting(key).is_some_and(|spec| spec.app_layer && !spec.project_layer)
}

fn example_for(key: &str) -> String {
    let value = match setting(key).map(|spec| spec.kind) {
        Some(SettingKind::Text { .. }) | None => r#""text": "npm run dev""#.to_owned(),
        Some(SettingKind::Number { max, .. }) => format!(r#""number": {max}"#),
        Some(SettingKind::Flag) => r#""flag": true"#.to_owned(),
        Some(SettingKind::List { .. }) => r#""list": ["cargo test"]"#.to_owned(),
        Some(SettingKind::Choice(choices)) => {
            format!(r#""text": "{}""#, choices.last().copied().unwrap_or("none"))
        }
        Some(SettingKind::Named { list, .. }) => {
            format!(
                r#""text": {}"#,
                json!(list.builtins().last().copied().unwrap_or("none"))
            )
        }
        Some(SettingKind::RoleGrants { .. }) => r#""list": ["reviewer=read"]"#.to_owned(),
    };
    format!(
        "forge_do(\"{SETTINGS_SET}\", {{\"key\": {}, {value}}})",
        json!(key)
    )
}

fn page_of(key: &str) -> &'static str {
    if setting(key).is_some_and(|spec| spec.agent_app) {
        return "Permissions";
    }
    match key.split('.').next().unwrap_or_default() {
        "appearance" | "ui" if key != UI_OPEN_IN => "Appearance",
        "workspace" | "agents" | "pc" => "Permissions",
        "mcp" => "MCP servers",
        "pair" => "Agents and pairs",
        "skills" | "packs" => "Skills",
        "paths" | "tools" => "Installed tools",
        _ => "General",
    }
}

fn person_place(key: &str) -> String {
    if key.starts_with("assistant.") {
        "ask the user (the voice menu on the assistant's screen)".to_owned()
    } else {
        format!("ask the user (Settings › {})", page_of(key))
    }
}

fn teach(err: SettingsError) -> SurfaceError {
    let (code, message, valid, example, next) = match err {
        SettingsError::UnknownKey { key, known } => (
            SurfaceErrorCode::BadInput,
            format!("no setting `{}`", cut(&key, 80)),
            known,
            None,
            Some(format!("forge_read(\"{SETTINGS}\")")),
        ),
        SettingsError::WrongKind { key, expected } => (
            SurfaceErrorCode::BadInput,
            format!("`{key}` takes {expected}"),
            Vec::new(),
            Some(example_for(&key)),
            None,
        ),
        SettingsError::PeopleOnly { key, why } => (
            SurfaceErrorCode::NotAllowed,
            why,
            Vec::new(),
            None,
            Some(person_place(&key)),
        ),
        SettingsError::Stale { current } => (
            SurfaceErrorCode::Stale,
            format!("the setting changed since you read it; settings are at rev {current}"),
            Vec::new(),
            None,
            Some(format!("forge_read(\"{SETTINGS}\")")),
        ),
        SettingsError::LayerNotAllowed { key } => {
            let only = setting(&key).map_or("", |spec| {
                if spec.project_layer && !spec.app_layer {
                    "; it is set per project"
                } else if spec.app_layer && !spec.project_layer {
                    "; it is an app setting (layer app)"
                } else {
                    ""
                }
            });
            (
                SurfaceErrorCode::BadInput,
                format!("`{key}` cannot be set on this layer{only}"),
                Vec::new(),
                None,
                None,
            )
        }
    };
    SurfaceError {
        code,
        message,
        valid,
        example,
        next,
    }
}

fn reply_of(reply: Reply, id: &str) -> Result<SettingsReply, SurfaceError> {
    match reply {
        Reply::Settings {
            reply: SettingsReply::Refused(err),
        } => Err(teach(err)),
        Reply::Settings { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

pub(super) fn stores_commands(input: &Value) -> bool {
    input.get("key").and_then(Value::as_str) == Some(VERIFY_COMMANDS)
        && input.get("list").is_some_and(|list| {
            setting(VERIFY_COMMANDS).is_none_or(|spec| check_value(spec, list).is_ok())
        })
}

pub(super) fn commands_intent(input: &Value) -> Intent {
    let lines = input.get("list").and_then(Value::as_array);
    Intent {
        what: "Set the commands that check a change in this project".to_owned(),
        targets: lines
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|line| format!("Command: {}", super::terminal::shown(line)))
            .collect(),
        undo: Some("Undo: the result names the undo step".to_owned()),
    }
}

fn shown(value: &Value) -> String {
    if value.is_null() {
        "unset".to_owned()
    } else {
        cut(&value.to_string(), VALUE_CHARS)
    }
}

fn render_read(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let SettingsReply::View(view) = reply_of(reply, SETTINGS)? else {
        return Err(unexpected_reply(SETTINGS));
    };
    let mut text = format!("{SETTINGS} · project {} · rev {}", view.project.0, view.rev);
    let mut cut_rows = 0;
    for row in &view.rows {
        let mut notes = vec![snake(&row.source)];
        if row.security {
            notes.push("security, people only".to_owned());
        }
        if setting(&row.key).is_some_and(|spec| spec.agent_app) {
            notes.push("app, agents when agents.appearance is on".to_owned());
        }
        if !row.live {
            notes.push("not used yet".to_owned());
        }
        let line = format!(
            "{} = {}   {}",
            row.key,
            shown(&row.value),
            notes.join(" · ")
        );
        if text.len() + 1 + line.len() > CAP - 64 {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more rows: forge_read(\"{SETTINGS}\", {{\"format\": \"json\"}})"
        ));
    }
    let rows: Vec<Value> = view
        .rows
        .iter()
        .map(|row| {
            json!({
                "key": row.key,
                "value": row.value,
                "source": snake(&row.source),
                "security": row.security,
                "live": row.live,
                "rev": row.rev,
            })
        })
        .collect();
    let data = json!({"project": view.project, "rev": view.rev, "rows": rows});
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        text
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn render_set(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let SettingsReply::Set { key, old, new, rev } = reply_of(reply, SETTINGS_SET)? else {
        return Err(unexpected_reply(SETTINGS_SET));
    };
    let app_layer = match input.get("layer").and_then(Value::as_str) {
        Some(layer) => layer == "app",
        None => app_only(&key),
    };
    let place = if app_layer {
        " in the app layer".to_owned()
    } else {
        ctx.only_project
            .map_or_else(String::new, |project| format!(" in project {}", project.0))
    };
    let text = match &new {
        Some(value) => format!("{key} = {}{place} (rev {rev})", shown(value)),
        None => format!("{key} cleared{place} (rev {rev})"),
    };
    let restore = match &old {
        Some(value) => format!("{}: {value}", json!(field_of(value))),
        None => r#""clear": true"#.to_owned(),
    };
    let mut same = String::new();
    if let Some(layer) = input.get("layer").and_then(Value::as_str) {
        same.push_str(&format!(", \"layer\": {}", json!(cut(layer, 16))));
    } else if app_only(&key) {
        same.push_str(", \"layer\": \"app\"");
    }
    if let Some(project) = input_project(input) {
        same.push_str(&format!(", \"project\": {}", project.0));
    }
    let undo = format!(
        "forge_do(\"{SETTINGS_SET}\", {{\"key\": {}, {restore}{same}}})",
        json!(key)
    );
    Ok(ActOutcome {
        text,
        data: json!({"key": key, "old": old, "new": new, "rev": rev}),
        undo: Some(undo),
    })
}

fn render_changed_event(event: &Event) -> Option<String> {
    let key = event.payload.get("key")?.as_str()?;
    let rev = event.payload.get("rev")?.as_u64()?;
    let place = match event.payload.get("project").and_then(Value::as_i64) {
        Some(project) => format!("in project {project}"),
        None => "in the app layer".to_owned(),
    };
    let by = match event.payload.get("by").and_then(Value::as_str) {
        Some(by) => format!(" by {}", cut(by, 40)),
        None => String::new(),
    };
    Some(format!("settings: {key} changed {place}{by} (rev {rev})"))
}

fn render_refused_event(event: &Event) -> Option<String> {
    let key = event.payload.get("key")?.as_str()?;
    let by = event.payload.get("by")?.as_str()?;
    Some(format!(
        "settings: {} refused {key} (agents.appearance is off)",
        cut(by, 40)
    ))
}
