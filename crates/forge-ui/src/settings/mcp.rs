use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Label, Layout, Margin, RichText, Stroke, TextEdit,
    Ui, WidgetInfo, vec2,
};
use forge_core::Event;
use forge_core::ipc_m8::{EnvValue, McpServerDoc};
use forge_core::settings::MCP_AGENT_ADD;
use forge_core::surface::approval::{
    APPROVAL_DECIDED, APPROVAL_EXPIRED, APPROVAL_REQUESTED, ApprovalCall, ApprovalId,
    ApprovalRefusal, ApprovalReply, ApprovalView,
};
use forge_core::surface::mcp::{
    MCP_CATALOG, MCP_SERVER_ADD, MCP_SERVER_ENABLE, MCP_SERVER_INSTALL, MCP_SERVER_REMOVE,
    MCP_SERVER_TEST, MCP_SERVERS, MCP_SERVERS_CHANGED,
};
use forge_core::surface::settings::{SETTINGS, SETTINGS_CHANGED, SETTINGS_SET};
use forge_core::views_m8::{CatalogKind, McpCatalogRow, McpServerRow, Origin, TestResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::kit::{self, Btn, Seg, Switch};
use super::{Cx, Page};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const NO_PROJECT: &str = "Open a project first: a test runs the server inside the project's fence.";
const HINT_JSON: &str = "{\n  \"name\": \"sqlite\",\n  \"command\": \"mcp-sqlite\",\n  \"args\": [\"--db\", \"data/app.db\"],\n  \"env\": {}\n}";
const HINT_COMMAND: &str = "mcp-sqlite --db data/app.db";
const LAUNCHERS: [&str; 8] = [
    "npx", "uvx", "node", "python", "python3", "deno", "bunx", "bun",
];

#[derive(Deserialize)]
struct ServersView {
    servers: Vec<McpServerRow>,
}

#[derive(Deserialize)]
struct CatalogView {
    entries: Vec<McpCatalogRow>,
}

#[derive(Deserialize)]
struct SettingsView {
    rows: Vec<SettingRow>,
}

#[derive(Deserialize)]
struct SettingRow {
    key: String,
    value: Value,
}

#[derive(Debug, Clone, PartialEq)]
enum Pending {
    Servers,
    Catalog,
    Setting,
    Approvals,
    Decide(ApprovalId),
    Mode(bool),
    Test(String),
    Add { test: bool, name: Option<String> },
    Enable(String),
    Remove(String),
    Install(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Wait,
    Check,
    Testing,
    Verify,
    Final,
}

#[derive(Debug)]
struct TurnOn {
    name: String,
    stage: Stage,
}

#[derive(Debug, Default)]
struct Stale {
    servers: bool,
    catalog: bool,
    setting: bool,
    approvals: bool,
}

#[derive(Debug)]
struct Review {
    name: String,
    doc: McpServerDoc,
    original: Option<String>,
}

#[derive(Serialize)]
struct ReviewServer<'a> {
    command: &'a str,
    args: &'a [String],
    env: &'a BTreeMap<String, EnvValue>,
}

#[derive(Serialize)]
struct ReviewFile<'a> {
    #[serde(rename = "mcpServers")]
    servers: BTreeMap<&'a str, ReviewServer<'a>>,
}

#[derive(Debug, Default)]
pub struct State {
    started: bool,
    loaded: bool,
    stale: Stale,
    servers: Vec<McpServerRow>,
    catalog: Vec<McpCatalogRow>,
    asks: Vec<ApprovalView>,
    tell: bool,
    dismissed: BTreeSet<String>,
    open_logs: BTreeSet<String>,
    notice: Option<String>,
    refusals: HashMap<String, String>,
    review: Option<Review>,
    focus_editor: bool,
    pending: HashMap<PortCommandId, Pending>,
    turn_on: Option<TurnOn>,
    await_add: Option<i64>,
    test_next: Option<String>,
    confirm: Option<String>,
    confirm_remove: Option<String>,
    json_mode: bool,
    command_text: String,
    json_text: String,
    heights: HashMap<String, f32>,
}

enum Do {
    Mode(bool),
    Ask {
        id: ApprovalId,
        session: i64,
        allow: bool,
        turn_on: bool,
    },
    TurnOn(String),
    Remove(String),
    AskRemove(String),
    CancelRemove,
    Dismiss(String),
    Switch(String, bool),
    Test(String),
    TestAll,
    Review(String),
    StopReview,
    Log(String),
    Install(String),
    Confirm(String),
    Cancel,
    How(bool),
    Manual(bool),
}

fn act(
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &Cx<'_>,
    action: &str,
    input: Value,
    kind: Pending,
) {
    let id = port.act(action, input, cx.person);
    state.pending.insert(id, kind);
}

fn read(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>, resource: &str, kind: Pending) {
    let id = port.read(resource, json!({}), cx.person);
    state.pending.insert(id, kind);
}

fn send_test(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>, name: String) {
    if cx.project.is_none() {
        state.notice = Some(NO_PROJECT.to_owned());
        state.turn_on = None;
        return;
    }
    act(
        state,
        port,
        cx,
        MCP_SERVER_TEST,
        json!({"name": name}),
        Pending::Test(name),
    );
}

fn sync(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    if !state.started {
        state.started = true;
        state.stale = Stale {
            servers: true,
            catalog: true,
            setting: true,
            approvals: true,
        };
    }
    if std::mem::take(&mut state.stale.servers) {
        read(state, port, cx, MCP_SERVERS, Pending::Servers);
    }
    if std::mem::take(&mut state.stale.catalog) {
        read(state, port, cx, MCP_CATALOG, Pending::Catalog);
    }
    if std::mem::take(&mut state.stale.setting) {
        read(state, port, cx, SETTINGS, Pending::Setting);
    }
    if std::mem::take(&mut state.stale.approvals) {
        let id = port.approval(ApprovalCall::List { project: None });
        state.pending.insert(id, Pending::Approvals);
    }
    if let Some(name) = state.test_next.take() {
        send_test(state, port, cx, name);
    }
    advance_turn_on(state, port, cx);
}

fn advance_turn_on(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    let Some((name, stage)) = state
        .turn_on
        .as_ref()
        .map(|turn| (turn.name.clone(), turn.stage))
    else {
        return;
    };
    if !matches!(stage, Stage::Check | Stage::Final) {
        return;
    }
    let passed = state
        .servers
        .iter()
        .find(|row| row.name.as_str() == name)
        .map(|row| row.last_test.as_ref().is_some_and(|test| test.ok));
    match (passed, stage) {
        (Some(true), _) => {
            state.turn_on = None;
            act(
                state,
                port,
                cx,
                MCP_SERVER_ENABLE,
                json!({"name": name, "on": true}),
                Pending::Enable(name),
            );
        }
        (Some(false), Stage::Check) => {
            if let Some(turn) = state.turn_on.as_mut() {
                turn.stage = Stage::Testing;
            }
            send_test(state, port, cx, name);
        }
        (Some(false), _) => {
            state.turn_on = None;
            state.notice = Some(format!(
                "{name} stays off: its test did not pass. Fix it, then turn it on."
            ));
        }
        (None, Stage::Final) => state.turn_on = None,
        (None, _) => {}
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(kind) = state.pending.remove(&id) else {
        return;
    };
    match result {
        Err(message) => failed(state, kind, message),
        Ok(outcome) => done(state, kind, outcome),
    }
}

fn failed(state: &mut State, kind: Pending, message: &str) {
    match kind {
        Pending::Setting | Pending::Approvals => {}
        Pending::Servers => {
            state.notice = Some(format!("Could not read the servers: {message}"));
        }
        Pending::Catalog => {
            state.notice = Some(format!("Could not read the list: {message}"));
        }
        Pending::Test(_) => {
            state.turn_on = None;
            state.notice = Some(message.to_owned());
        }
        Pending::Enable(name) => {
            state.turn_on = None;
            state.refusals.insert(name, message.to_owned());
        }
        Pending::Decide(_) => {
            state.await_add = None;
            state.notice = Some(message.to_owned());
        }
        Pending::Mode(_) | Pending::Add { .. } | Pending::Remove(_) | Pending::Install(_) => {
            state.notice = Some(message.to_owned());
        }
    }
}

fn done(state: &mut State, kind: Pending, outcome: &PortOutcome) {
    match (kind, outcome) {
        (Pending::Servers, PortOutcome::Read { outcome, .. }) => {
            match decode_view::<ServersView>(outcome) {
                Ok(view) => {
                    state.servers = view.servers;
                    state.loaded = true;
                    let names: BTreeSet<&str> =
                        state.servers.iter().map(|row| row.name.as_str()).collect();
                    state
                        .refusals
                        .retain(|name, _| names.contains(name.as_str()));
                    reconcile_review(state);
                    if let Some(turn) = state.turn_on.as_mut() {
                        turn.stage = match turn.stage {
                            Stage::Wait => Stage::Check,
                            Stage::Verify => Stage::Final,
                            other => other,
                        };
                    }
                }
                Err(why) => state.notice = Some(why),
            }
        }
        (Pending::Catalog, PortOutcome::Read { outcome, .. }) => {
            match decode_view::<CatalogView>(outcome) {
                Ok(view) => state.catalog = view.entries,
                Err(why) => state.notice = Some(why),
            }
        }
        (Pending::Setting, PortOutcome::Read { outcome, .. }) => {
            if let Ok(view) = decode_view::<SettingsView>(outcome) {
                state.tell = view
                    .rows
                    .iter()
                    .any(|row| row.key == MCP_AGENT_ADD && row.value == "tell");
            }
        }
        (
            Pending::Approvals,
            PortOutcome::Approval {
                reply: ApprovalReply::List(views),
                ..
            },
        ) => {
            state.asks = views
                .iter()
                .filter(|view| view.action == MCP_SERVER_ADD)
                .cloned()
                .collect();
        }
        (Pending::Decide(id), PortOutcome::Approval { reply, .. }) => match reply {
            ApprovalReply::Decided(decided) => {
                state.asks.retain(|view| view.id != decided.id);
                state.stale.servers = true;
                if !decided.allowed {
                    state.await_add = None;
                } else if !decided.ok {
                    state.notice = Some(decided.text.clone());
                }
            }
            ApprovalReply::Refused(refusal) => {
                state.await_add = None;
                state.notice = Some(refusal.to_string());
                if matches!(
                    refusal,
                    ApprovalRefusal::NotFound { .. }
                        | ApprovalRefusal::AlreadyDecided { .. }
                        | ApprovalRefusal::Expired { .. }
                ) {
                    state.asks.retain(|view| view.id != id);
                }
            }
            ApprovalReply::List(_) | ApprovalReply::Watching { .. } => {}
        },
        (Pending::Mode(tell), _) => state.tell = tell,
        (Pending::Test(name), _) => {
            if let Some(turn) = state.turn_on.as_mut()
                && turn.name == name
                && turn.stage == Stage::Testing
            {
                turn.stage = Stage::Verify;
            }
            state.stale.servers = true;
        }
        (Pending::Add { test, name }, PortOutcome::Acted { outcome, .. }) => {
            state.command_text.clear();
            state.json_text.clear();
            state.review = None;
            state.stale.servers = true;
            if test {
                state.test_next = outcome
                    .data
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(name);
            }
        }
        (Pending::Enable(name), _) => {
            state.refusals.remove(&name);
            state.stale.servers = true;
        }
        (Pending::Remove(_), _) => state.stale.servers = true,
        (Pending::Install(_), _) => {
            state.stale.servers = true;
            state.stale.catalog = true;
        }
        _ => {}
    }
}

fn agent_written(row: &McpServerRow) -> bool {
    matches!(row.origin, Origin::Agent { .. })
}

fn withheld(test: &TestResult) -> bool {
    test.error
        .as_deref()
        .is_some_and(|error| error.contains("Vault values were withheld"))
}

fn review_text(doc: &McpServerDoc) -> String {
    let server = ReviewServer {
        command: &doc.command,
        args: &doc.args,
        env: &doc.env,
    };
    let file = ReviewFile {
        servers: BTreeMap::from([(doc.name.as_str(), server)]),
    };
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

fn open_review(state: &mut State, name: &str) {
    let Some(doc) = state
        .servers
        .iter()
        .find(|row| row.name.as_str() == name && agent_written(row))
        .map(|row| row.doc.clone())
    else {
        return;
    };
    let text = review_text(&doc);
    state.json_mode = true;
    state.json_text.clone_from(&text);
    state.review = Some(Review {
        name: name.to_owned(),
        doc,
        original: Some(text),
    });
    state.focus_editor = true;
}

fn close_review(state: &mut State) {
    if let Some(review) = state.review.take()
        && review.original.as_deref() == Some(state.json_text.as_str())
    {
        state.json_text.clear();
    }
}

fn reconcile_review(state: &mut State) {
    let Some(review) = state.review.as_ref() else {
        return;
    };
    let row = state
        .servers
        .iter()
        .find(|row| row.name.as_str() == review.name && agent_written(row));
    let Some(row) = row else {
        close_review(state);
        return;
    };
    if row.doc == review.doc {
        return;
    }
    let fresh = review_text(&row.doc);
    let doc = row.doc.clone();
    let untouched = review.original.as_deref() == Some(state.json_text.as_str());
    if let Some(review) = state.review.as_mut() {
        review.doc = doc;
        review.original = untouched.then(|| fresh.clone());
    }
    if untouched {
        state.json_text = fresh;
    }
}

fn accepting(state: &State) -> bool {
    state.json_mode
        && state
            .review
            .as_ref()
            .and_then(|review| review.original.as_deref())
            == Some(state.json_text.as_str())
}

fn approval_of(event: &Event) -> Option<ApprovalView> {
    serde_json::from_value(event.payload.get("approval")?.clone()).ok()
}

pub fn reconnected(state: &mut State) {
    state.started = false;
    state.refusals.clear();
}

pub fn event(state: &mut State, event: &Event) {
    match event.kind.as_str() {
        MCP_SERVERS_CHANGED => {
            state.stale.servers = true;
            let field = |key: &str| event.payload.get(key).and_then(Value::as_str);
            if let Some(name) = field("name") {
                state.refusals.remove(name);
            }
            let by = field("by")
                .and_then(|by| by.strip_prefix("session:"))
                .and_then(|number| number.parse::<i64>().ok());
            if field("change") == Some("added")
                && by.is_some()
                && by == state.await_add
                && let Some(name) = field("name")
            {
                state.await_add = None;
                state.turn_on = Some(TurnOn {
                    name: name.to_owned(),
                    stage: Stage::Wait,
                });
            }
        }
        APPROVAL_REQUESTED => {
            if let Some(view) = approval_of(event).filter(|view| view.action == MCP_SERVER_ADD) {
                state.asks.retain(|ask| ask.id != view.id);
                state.asks.push(view);
            }
        }
        APPROVAL_DECIDED | APPROVAL_EXPIRED => {
            if let Some(view) = approval_of(event) {
                state.asks.retain(|ask| ask.id != view.id);
            }
        }
        SETTINGS_CHANGED => state.stale.setting = true,
        _ => {}
    }
}

fn run(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>, action: Do) {
    state.notice = None;
    match action {
        Do::Mode(tell) => act(
            state,
            port,
            cx,
            SETTINGS_SET,
            json!({"key": MCP_AGENT_ADD, "text": if tell { "tell" } else { "ask" }, "layer": "app"}),
            Pending::Mode(tell),
        ),
        Do::Ask {
            id,
            session,
            allow,
            turn_on,
        } => {
            state.await_add = (allow && turn_on).then_some(session);
            let command = port.approval(ApprovalCall::Decide {
                id,
                allow,
                rule: None,
            });
            state.pending.insert(command, Pending::Decide(id));
        }
        Do::TurnOn(name) | Do::Switch(name, true) => {
            state.refusals.remove(&name);
            state.turn_on = Some(TurnOn {
                name,
                stage: Stage::Check,
            });
        }
        Do::Switch(name, false) => {
            state.refusals.remove(&name);
            act(
                state,
                port,
                cx,
                MCP_SERVER_ENABLE,
                json!({"name": name, "on": false}),
                Pending::Enable(name),
            );
        }
        Do::Remove(name) => {
            state.confirm_remove = None;
            act(
                state,
                port,
                cx,
                MCP_SERVER_REMOVE,
                json!({"name": name}),
                Pending::Remove(name),
            );
        }
        Do::AskRemove(name) => state.confirm_remove = Some(name),
        Do::CancelRemove => state.confirm_remove = None,
        Do::Dismiss(name) => {
            state.dismissed.insert(name);
        }
        Do::Test(name) => {
            state.refusals.remove(&name);
            send_test(state, port, cx, name);
        }
        Do::Review(name) => open_review(state, &name),
        Do::StopReview => close_review(state),
        Do::TestAll => {
            let names: Vec<String> = state
                .servers
                .iter()
                .map(|row| row.name.as_str().to_owned())
                .collect();
            for name in names {
                send_test(state, port, cx, name);
            }
        }
        Do::Log(name) => {
            if !state.open_logs.remove(&name) {
                state.open_logs.insert(name);
            }
        }
        Do::Install(entry) => state.confirm = Some(entry),
        Do::Confirm(entry) => {
            state.confirm = None;
            act(
                state,
                port,
                cx,
                MCP_SERVER_INSTALL,
                json!({"entry": entry}),
                Pending::Install(entry),
            );
        }
        Do::Cancel => state.confirm = None,
        Do::How(json_mode) => state.json_mode = json_mode,
        Do::Manual(test) => {
            if test && cx.project.is_none() {
                state.notice = Some(NO_PROJECT.to_owned());
                return;
            }
            match manual(state) {
                Ok((input, name)) => act(
                    state,
                    port,
                    cx,
                    MCP_SERVER_ADD,
                    input,
                    Pending::Add { test, name },
                ),
                Err(why) => state.notice = Some(why),
            }
        }
    }
}

fn manual(state: &State) -> Result<(Value, Option<String>), String> {
    if state.json_mode {
        let text = state.json_text.trim();
        if text.is_empty() {
            return Err("Paste the server's JSON first.".to_owned());
        }
        let name = serde_json::from_str::<Value>(text)
            .ok()
            .as_ref()
            .and_then(json_name);
        return Ok((json!({"json": text}), name));
    }
    let mut words = state.command_text.split_whitespace();
    let mut env = Vec::new();
    let mut command = None;
    for word in words.by_ref() {
        if is_env(word) {
            env.push(word);
        } else {
            command = Some(word);
            break;
        }
    }
    let Some(command) = command else {
        return Err(format!(
            "Type the command first, for example {HINT_COMMAND}"
        ));
    };
    let args: Vec<&str> = words.collect();
    let name = server_name(command, &args);
    let mut input = json!({"name": name, "command": command, "args": args});
    if !env.is_empty() {
        input["env"] = json!(env);
    }
    Ok((input, Some(name)))
}

fn json_name(value: &Value) -> Option<String> {
    if let Some(name) = value.get("name").and_then(Value::as_str) {
        return Some(name.to_owned());
    }
    let servers = value.get("mcpServers")?.as_object()?;
    (servers.len() == 1)
        .then(|| servers.keys().next().cloned())
        .flatten()
}

fn is_env(word: &str) -> bool {
    word.split_once('=').is_some_and(|(key, _)| {
        !key.is_empty()
            && key
                .chars()
                .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
    })
}

fn server_name(command: &str, args: &[&str]) -> String {
    let stem = |text: &str| {
        Path::new(text)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(text)
            .to_lowercase()
    };
    let base = stem(command);
    let word = if LAUNCHERS.contains(&base.as_str()) {
        args.iter()
            .find(|arg| !arg.starts_with('-'))
            .map_or(base, |arg| stem(arg.rsplit('/').next().unwrap_or(arg)))
    } else {
        base
    };
    let name: String = word
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
                ch
            } else {
                '-'
            }
        })
        .collect();
    name.trim_matches('-').chars().take(32).collect()
}

pub(super) fn age(at_ms: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(at_ms);
    let seconds = ((now - at_ms) / 1000).max(0);
    match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86_400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn origin_text(origin: &Origin) -> String {
    match origin {
        Origin::Person => "yours".to_owned(),
        Origin::List => "from the list".to_owned(),
        Origin::Store => "from a store".to_owned(),
        Origin::BuiltIn => "built in".to_owned(),
        Origin::Agent { session } => format!("added by session #{}", session.0),
        Origin::Plugin { id } => format!("plugin · {id}"),
    }
}

fn env_note(row: &McpServerRow) -> Option<String> {
    if row.doc.env.is_empty() {
        return None;
    }
    let parts: Vec<String> = row
        .doc
        .env
        .iter()
        .map(|(key, value)| match value {
            EnvValue::Vault { vault } => format!("{key} from the Vault ({})", vault.as_str()),
            EnvValue::Plain(_) => format!("{key} is set"),
        })
        .collect();
    Some(format!("env {}", parts.join(", ")))
}

fn tool_words(row: &McpServerRow) -> String {
    let ok = row.last_test.as_ref().is_some_and(|test| test.ok);
    match (ok, row.tools) {
        (false, _) => "—".to_owned(),
        (true, 1) => "1 tool".to_owned(),
        (true, count) => format!("{count} tools"),
    }
}

fn rich(text: impl Into<String>, font: FontId, color: Color32) -> RichText {
    RichText::new(text).font(font).color(color)
}

fn mono(theme: &Theme) -> FontId {
    FontId::monospace(theme.text.meta)
}

fn cell(ui: &mut Ui, width: f32, height: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            ui.set_min_height(height);
            add(ui);
        },
    );
}

fn rule(ui: &mut Ui, theme: &Theme) {
    let rect = ui.min_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1.0, theme.colors.border),
    );
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    sync(state, port, cx);
    let theme = *cx.theme;
    let c = theme.colors;
    let mut out = Vec::new();
    kit::page_header(
        ui,
        &theme,
        Page::Mcp.title(),
        "Servers whose tools every turn gets. A server's tools cost tokens on every turn, so each row shows its cost.",
    );
    ui.add_space(theme.space.s22);
    ui.spacing_mut().item_spacing.y = theme.space.s8;
    if let Some(notice) = &state.notice {
        ui.label(rich(
            notice.as_str(),
            font_regular(theme.text.dense),
            c.error,
        ));
    }
    mode_section(ui, &theme, state, &mut out);
    ui.add_space(theme.space.s14);
    servers_section(ui, &theme, state, &mut out);
    ui.add_space(theme.space.s14);
    lists_section(ui, &theme, state, &mut out);
    for action in out {
        run(state, port, cx, action);
    }
}

fn mode_section(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(rich("Agents may add MCP servers", font_regular(theme.text.base), c.text));
            ui.label(rich(
                "Either way you're told what was added, and a server an agent adds stays off until you turn it on.",
                font_regular(theme.text.meta),
                c.text_muted,
            ));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let items = [
                ("mcp.agent_add.ask", "Ask me first"),
                ("mcp.agent_add.tell", "Add and tell me"),
            ];
            if let Some(index) = Seg::new("", &items, Some(usize::from(state.tell)))
                .protected()
                .action(SETTINGS_SET)
                .show(ui, theme)
                && (index == 1) != state.tell
            {
                out.push(Do::Mode(index == 1));
            }
        });
    });
    for view in &state.asks {
        ask_card(ui, theme, view, out);
    }
    if state.tell {
        for row in &state.servers {
            let name = row.name.as_str();
            if matches!(row.origin, Origin::Agent { .. })
                && !row.enabled
                && !state.dismissed.contains(name)
            {
                report_card(ui, theme, row, out);
            }
        }
    }
}

fn ask_card(ui: &mut Ui, theme: &Theme, view: &ApprovalView, out: &mut Vec<Do>) {
    let c = theme.colors;
    let who = capitalise(&view.asker.short());
    let title = match view.intent.targets.first() {
        Some(name) => format!("{who} asks to add {name}"),
        None => format!("{who} asks to add an MCP server"),
    };
    let detail = view
        .intent
        .targets
        .iter()
        .skip(1)
        .cloned()
        .collect::<Vec<_>>();
    let id = view.id;
    kit::card(ui, theme, Some(c.warn), theme.space.s10 as i8, |ui| {
        ui.horizontal(|ui| {
            kit::dot(ui, theme, c.warn);
            ui.label(rich(title, font_semibold(theme.text.dense), c.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(rich(
                    view.waits.as_str(),
                    font_regular(theme.text.micro),
                    c.text_muted,
                ));
            });
        });
        if !detail.is_empty() {
            Frame::new()
                .fill(c.surface)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r7))
                .inner_margin(Margin::symmetric(
                    theme.space.s8 as i8,
                    theme.space.s6 as i8,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(rich(detail.join(" · "), mono(theme), c.text_2));
                });
        }
        ui.label(rich(
            view.intent.what.as_str(),
            font_regular(theme.text.small),
            c.text_2,
        ));
        let (add, add_on, decline) = (
            format!("mcp.ask.add:{}", id.0),
            format!("mcp.ask.add_on:{}", id.0),
            format!("mcp.ask.decline:{}", id.0),
        );
        let session = view.asker.session.0;
        ui.horizontal(|ui| {
            let ask = |allow, turn_on| Do::Ask {
                id,
                session,
                allow,
                turn_on,
            };
            if Btn::new(&add, "Add, keep off")
                .primary()
                .protected()
                .action(MCP_SERVER_ADD)
                .clicked(ui, theme)
            {
                out.push(ask(true, false));
            }
            if Btn::new(&add_on, "Add and turn on")
                .protected()
                .action(MCP_SERVER_ADD)
                .clicked(ui, theme)
            {
                out.push(ask(true, true));
            }
            if Btn::new(&decline, "Decline")
                .protected()
                .action(MCP_SERVER_ADD)
                .clicked(ui, theme)
            {
                out.push(ask(false, false));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(rich(
                    "Only you can answer this.",
                    font_regular(theme.text.micro),
                    c.text_muted,
                ));
            });
        });
    });
}

fn report_card(ui: &mut Ui, theme: &Theme, row: &McpServerRow, out: &mut Vec<Do>) {
    let c = theme.colors;
    let name = row.name.as_str();
    let who = match &row.origin {
        Origin::Agent { session } => format!("session #{}", session.0),
        other => origin_text(other),
    };
    let mut parts = Vec::new();
    if let Some(reason) = &row.reason {
        parts.push(format!("“{reason}”"));
    }
    if row.last_test.as_ref().is_some_and(|test| test.ok) {
        parts.push(tool_words(row));
        parts.push(format!(
            "about {} tokens a turn",
            kit::thousands(u64::from(row.tokens))
        ));
    }
    parts.extend(env_note(row));
    let (on, remove, dismiss) = (
        format!("mcp.report.on:{name}"),
        format!("mcp.report.remove:{name}"),
        format!("mcp.report.dismiss:{name}"),
    );
    kit::card(
        ui,
        theme,
        Some(c.border_strong),
        theme.space.s10 as i8,
        |ui| {
            ui.horizontal(|ui| {
                kit::dot(ui, theme, c.text_muted);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme.space.s4;
                        ui.label(rich(name, font_semibold(theme.text.dense), c.text));
                        ui.label(rich(
                            format!("added by {who} · off until you turn it on"),
                            font_regular(theme.text.dense),
                            c.text,
                        ));
                    });
                    if !parts.is_empty() {
                        ui.label(rich(
                            parts.join(" · "),
                            font_regular(theme.text.meta),
                            c.text_muted,
                        ));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Btn::new(&dismiss, "Got it").clicked(ui, theme) {
                        out.push(Do::Dismiss(name.to_owned()));
                    }
                    if Btn::new(&remove, "Remove")
                        .protected()
                        .action(MCP_SERVER_REMOVE)
                        .clicked(ui, theme)
                    {
                        out.push(Do::AskRemove(name.to_owned()));
                    }
                    if Btn::new(&on, "Turn on")
                        .primary()
                        .protected()
                        .action(MCP_SERVER_ENABLE)
                        .clicked(ui, theme)
                    {
                        out.push(Do::TurnOn(name.to_owned()));
                    }
                });
            });
        },
    );
}

fn servers_section(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    let c = theme.colors;
    let tokens: u64 = state
        .servers
        .iter()
        .filter(|row| row.enabled)
        .map(|row| u64::from(row.tokens))
        .sum();
    let any_on = state.servers.iter().any(|row| row.enabled);
    let none = state.servers.is_empty();
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::heading(ui, theme, "Servers");
        let cost = if any_on {
            format!(
                "Tools on: about {} tokens every turn",
                kit::thousands(tokens)
            )
        } else {
            "No server tools are sent with a turn".to_owned()
        };
        ui.label(rich(cost, font_regular(theme.text.meta), c.text_muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let spec = Btn::new("mcp.test_all", "Test all")
                .action(MCP_SERVER_TEST)
                .off(none.then_some("no servers to test"));
            if spec.clicked(ui, theme) {
                out.push(Do::TestAll);
            }
        });
    });
    if none {
        if !state.loaded && state.notice.is_none() {
            ui.label(rich(
                "Reading the servers…",
                font_regular(theme.text.meta),
                c.text_muted,
            ));
            return;
        }
        kit::card(
            ui,
            theme,
            Some(c.border_strong),
            theme.space.s22 as i8,
            |ui| {
                ui.vertical_centered(|ui| {
                ui.label(rich(
                    "No MCP servers yet",
                    font_semibold(theme.text.dense),
                    c.text,
                ));
                ui.label(rich(
                    "Agents still get Forge's own tools. Add a server from the list below or by command.",
                    font_regular(theme.text.small),
                    c.text_muted,
                ));
            });
            },
        );
        return;
    }
    kit::card(ui, theme, Some(c.border_strong), 0.0 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for row in &state.servers {
            let open = state.open_logs.contains(row.name.as_str());
            let removing = state.confirm_remove.as_deref() == Some(row.name.as_str());
            let refusal = state.refusals.get(row.name.as_str()).map(String::as_str);
            kit::virtual_row(ui, &mut state.heights, row.name.as_str(), |ui| {
                server_row(ui, theme, row, (open, removing), refusal, out);
            });
        }
    });
}

fn server_row(
    ui: &mut Ui,
    theme: &Theme,
    row: &McpServerRow,
    (log_open, removing): (bool, bool),
    refusal: Option<&str>,
    out: &mut Vec<Do>,
) {
    let c = theme.colors;
    let name = row.name.as_str();
    let test = row.last_test.as_ref();
    let held = agent_written(row) && test.is_some_and(withheld);
    let failed = test.is_some_and(|test| !test.ok);
    let (state_text, state_ink) = match test {
        None => ("not tested".to_owned(), c.text_muted),
        Some(test) if test.ok => (format!("passed {}", age(test.at_ms)), c.text_2),
        Some(_) if held => ("needs your review".to_owned(), c.warn),
        Some(test) => (format!("Test failed {}", age(test.at_ms)), c.error),
    };
    let dot_ink = if row.enabled {
        c.ok
    } else if failed && !held {
        c.error
    } else {
        c.dot_idle
    };
    let cost = if test.is_some_and(|test| test.ok) {
        format!("~{} tok", kit::thousands(u64::from(row.tokens)))
    } else {
        "—".to_owned()
    };
    let origin_ink = if matches!(row.origin, Origin::Agent { .. }) {
        c.warn
    } else {
        c.text_2
    };
    let (switch_id, test_id) = (format!("mcp.switch:{name}"), format!("mcp.test:{name}"));
    let remove_id = format!("mcp.remove:{name}");
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s12 as i8,
            theme.space.s8 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let gap = theme.space.s12;
                ui.spacing_mut().item_spacing.x = gap;
                let height = theme.sizes.small_btn;
                let (tools_w, cost_w, test_w) = (gap * 6.0, gap * 8.0, gap * 12.5);
                let test_btn = Btn::new(&test_id, "Test").small().action(MCP_SERVER_TEST);
                let switch_w = theme.sizes.switch_w;
                let button_w = test_btn.natural_width(ui, theme);
                let remove = Btn::new(&remove_id, "Remove")
                    .small()
                    .danger()
                    .protected()
                    .action(MCP_SERVER_REMOVE);
                let remove_w = remove.natural_width(ui, theme);
                let fixed = tools_w + cost_w + test_w + switch_w + button_w + remove_w + 6.0 * gap;
                let name_w = (ui.available_width() - fixed).max(0.0);
                cell(ui, name_w, height, |ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s8;
                    kit::dot(ui, theme, dot_ink);
                    let origin = origin_text(&row.origin);
                    let chip = kit::Chip::new(&origin).ink(origin_ink).small();
                    let room =
                        ui.available_width() - chip.width(ui, theme) - ui.spacing().item_spacing.x;
                    ui.scope(|ui| {
                        ui.set_max_width(room.max(0.0));
                        ui.add(
                            Label::new(rich(name, font_medium(theme.text.dense), c.text))
                                .truncate(),
                        );
                    });
                    chip.show(ui, theme);
                });
                cell(ui, tools_w, height, |ui| {
                    let text = rich(tool_words(row), font_regular(theme.text.meta), c.text_muted);
                    ui.add(Label::new(text).truncate());
                });
                cell(ui, cost_w, height, |ui| {
                    ui.add(Label::new(rich(cost, mono(theme), c.text_2)).truncate());
                });
                cell(ui, test_w, height, |ui| {
                    let text = rich(state_text, font_regular(theme.text.meta), state_ink);
                    ui.add(Label::new(text).truncate());
                });
                cell(ui, switch_w, height, |ui| {
                    if Switch::new(&switch_id, "Server on for future turns", row.enabled)
                        .protected()
                        .action(MCP_SERVER_ENABLE)
                        .show(ui, theme)
                        .clicked()
                    {
                        out.push(Do::Switch(name.to_owned(), !row.enabled));
                    }
                });
                cell(ui, button_w, height, |ui| {
                    if test_btn.clicked(ui, theme) {
                        out.push(Do::Test(name.to_owned()));
                    }
                });
                cell(ui, remove_w, height, |ui| {
                    if remove.clicked(ui, theme) {
                        out.push(Do::AskRemove(name.to_owned()));
                    }
                });
            });
            if removing {
                confirm_remove(ui, theme, name, out);
            }
            if let Some(message) = refusal {
                refused(ui, theme, name, message, out);
            }
            if held {
                held_note(ui, theme, row, out);
            } else {
                if failed {
                    failure(ui, theme, row, log_open, out);
                }
                if agent_written(row) {
                    review_strip(ui, theme, row, out);
                }
            }
        });
    rule(ui, theme);
}

fn note(ui: &mut Ui, theme: &Theme, said: RichText, button: Btn<'_>) -> bool {
    let c = theme.colors;
    let mut clicked = false;
    let indent = Margin {
        left: theme.space.s16 as i8,
        ..Margin::ZERO
    };
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r7))
        .inner_margin(Margin::symmetric(
            theme.space.s10 as i8,
            theme.space.s8 as i8,
        ))
        .outer_margin(indent)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let spacing = ui.spacing().item_spacing.x;
                let text_width =
                    (ui.available_width() - button.natural_width(ui, theme) - spacing).max(0.0);
                ui.allocate_ui_with_layout(
                    vec2(text_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(text_width);
                        ui.label(said);
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    clicked = button.clicked(ui, theme);
                });
            });
        });
    clicked
}

fn refused(ui: &mut Ui, theme: &Theme, name: &str, message: &str, out: &mut Vec<Do>) {
    let test_id = format!("mcp.refusal.test:{name}");
    let button = Btn::new(&test_id, "Test first")
        .protected()
        .action(MCP_SERVER_TEST);
    let said = rich(message, font_regular(theme.text.small), theme.colors.error);
    if note(ui, theme, said, button) {
        out.push(Do::Test(name.to_owned()));
    }
}

fn held_note(ui: &mut Ui, theme: &Theme, row: &McpServerRow, out: &mut Vec<Do>) {
    let name = row.name.as_str();
    let said = row
        .last_test
        .as_ref()
        .and_then(|test| test.error.as_deref())
        .unwrap_or("Vault values were withheld.");
    let id = format!("mcp.review:{name}");
    let button = Btn::new(&id, "Review").protected().action(MCP_SERVER_ADD);
    let said = rich(said, font_regular(theme.text.small), theme.colors.warn);
    if note(ui, theme, said, button) {
        out.push(Do::Review(name.to_owned()));
    }
}

fn review_strip(ui: &mut Ui, theme: &Theme, row: &McpServerRow, out: &mut Vec<Do>) {
    let name = row.name.as_str();
    let vault = row
        .doc
        .env
        .values()
        .any(|value| matches!(value, EnvValue::Vault { .. }));
    let said = if vault {
        "An agent wrote this server. Its Vault values stay withheld until you review and accept it."
    } else {
        "An agent wrote this server. Review its command, args and env, then accept it."
    };
    let id = format!("mcp.review:{name}");
    let button = Btn::new(&id, "Review").protected().action(MCP_SERVER_ADD);
    let said = rich(said, font_regular(theme.text.small), theme.colors.text_2);
    if note(ui, theme, said, button) {
        out.push(Do::Review(name.to_owned()));
    }
}

fn confirm_remove(ui: &mut Ui, theme: &Theme, name: &str, out: &mut Vec<Do>) {
    let c = theme.colors;
    if kit::form_escape(ui) {
        out.push(Do::CancelRemove);
    }
    ui.add_space(theme.space.s6);
    ui.horizontal(|ui| {
        ui.label(rich(
            format!("Remove {name}? Agents stop getting its tools from their next turn."),
            font_regular(theme.text.small),
            c.text,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if Btn::new(&format!("mcp.remove_confirm:{name}"), "Remove")
                .danger()
                .protected()
                .action(MCP_SERVER_REMOVE)
                .clicked(ui, theme)
            {
                out.push(Do::Remove(name.to_owned()));
            }
            if Btn::new(&format!("mcp.remove_cancel:{name}"), "Cancel").clicked(ui, theme) {
                out.push(Do::CancelRemove);
            }
        });
    });
}

fn failure(ui: &mut Ui, theme: &Theme, row: &McpServerRow, log_open: bool, out: &mut Vec<Do>) {
    let c = theme.colors;
    let name = row.name.as_str();
    let Some(test) = row.last_test.as_ref() else {
        return;
    };
    let (log_id, again_id) = (format!("mcp.log:{name}"), format!("mcp.retest:{name}"));
    let said = test.error.as_deref().unwrap_or("The test failed.");
    let indent = Margin {
        left: theme.space.s16 as i8,
        ..Margin::ZERO
    };
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r7))
        .inner_margin(Margin::symmetric(
            theme.space.s10 as i8,
            theme.space.s8 as i8,
        ))
        .outer_margin(indent)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let spec = Btn::new(&again_id, "Test again").action(MCP_SERVER_TEST);
                    if spec.clicked(ui, theme) {
                        out.push(Do::Test(name.to_owned()));
                    }
                    if test.log.is_some() && Btn::new(&log_id, "Show log").clicked(ui, theme) {
                        out.push(Do::Log(name.to_owned()));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                        ui.vertical(|ui| {
                            ui.label(rich(said, font_regular(theme.text.small), c.error));
                            if let (true, Some(log)) = (log_open, &test.log) {
                                ui.label(rich(log.display().to_string(), mono(theme), c.text_2));
                            }
                        });
                    });
                });
            });
        });
}

fn lists_section(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    ui.spacing_mut().item_spacing.x = theme.space.s16;
    kit::columns(ui, 2, theme.space.s16, |column, index| {
        if index == 0 {
            catalog_column(column, theme, state, out);
        } else {
            manual_column(column, theme, state, out);
        }
    });
}

fn catalog_column(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::heading(ui, theme, "Add from the list");
    });
    kit::card(
        ui,
        theme,
        Some(c.border_strong),
        theme.space.s4 as i8,
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if state.catalog.is_empty() {
                ui.label(rich(
                    "Nothing to install from the list yet.",
                    font_regular(theme.text.meta),
                    c.text_muted,
                ));
            }
            for row in &state.catalog {
                let confirming = state.confirm.as_deref() == Some(row.entry.as_str());
                let key = format!("cat:{}", row.entry);
                kit::virtual_row(ui, &mut state.heights, &key, |ui| {
                    catalog_row(ui, theme, row, confirming, out);
                });
            }
        },
    );
    ui.label(rich(
        "Install shows the source, size and folder first. Nothing downloads until you confirm.",
        font_regular(theme.text.micro),
        c.text_muted,
    ));
}

fn catalog_row(
    ui: &mut Ui,
    theme: &Theme,
    row: &McpCatalogRow,
    confirming: bool,
    out: &mut Vec<Do>,
) {
    let c = theme.colors;
    let entry = row.entry.as_str();
    let (install, confirm, cancel) = (
        format!("mcp.install:{entry}"),
        format!("mcp.install.confirm:{entry}"),
        format!("mcp.install.cancel:{entry}"),
    );
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s8 as i8,
            theme.space.s6 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(rich(
                        row.name.as_str(),
                        font_regular(theme.text.dense),
                        c.text,
                    ));
                    ui.label(rich(
                        row.description.as_str(),
                        font_regular(theme.text.micro),
                        c.text_muted,
                    ));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if row.installed { "Installed" } else { "Install" };
                    let spec = Btn::new(&install, label)
                        .small()
                        .protected().action(MCP_SERVER_INSTALL)
                        .off(row.installed.then_some("already installed"));
                    if spec.clicked(ui, theme) {
                        out.push(Do::Install(entry.to_owned()));
                    }
                });
            });
            if confirming {
                if kit::form_escape(ui) {
                    out.push(Do::Cancel);
                }
                let kind = match row.kind {
                    CatalogKind::Binary => "a pinned download",
                    CatalogKind::Command => "it uses a tool you already have",
                };
                ui.label(rich(
                    format!(
                        "Installs {} into your tools folder ({kind}). Nothing downloads until you confirm.",
                        row.name.as_str()
                    ),
                    font_regular(theme.text.meta),
                    c.text_2,
                ));
                ui.horizontal(|ui| {
                    let sure = Btn::new(&confirm, "Confirm install")
                        .small()
                        .primary()
                        .protected().action(MCP_SERVER_INSTALL);
                    if sure.clicked(ui, theme) {
                        out.push(Do::Confirm(entry.to_owned()));
                    }
                    if Btn::new(&cancel, "Cancel").small().protected().action(MCP_SERVER_INSTALL).clicked(ui, theme) {
                        out.push(Do::Cancel);
                    }
                });
            }
        });
    rule(ui, theme);
}

fn manual_column(ui: &mut Ui, theme: &Theme, state: &mut State, out: &mut Vec<Do>) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::heading(ui, theme, "Add manually");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let items = [
                ("mcp.add.how.command", "Command"),
                ("mcp.add.how.json", "JSON"),
            ];
            if let Some(index) =
                Seg::new("", &items, Some(usize::from(state.json_mode))).show(ui, theme)
                && (index == 1) != state.json_mode
            {
                out.push(Do::How(index == 1));
            }
        });
    });
    if std::mem::take(&mut state.focus_editor) {
        ui.scroll_to_cursor(Some(Align::TOP));
    }
    review_panel(ui, theme, state, out);
    let accept = accepting(state);
    let adding = state
        .pending
        .values()
        .any(|pending| matches!(pending, Pending::Add { test: false, .. }));
    let json_mode = state.json_mode;
    let (hint, salt) = if json_mode {
        (HINT_JSON, "mcp_add_json")
    } else {
        (HINT_COMMAND, "mcp_add_command")
    };
    let text = if json_mode {
        &mut state.json_text
    } else {
        &mut state.command_text
    };
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r7))
        .inner_margin(Margin::symmetric(
            theme.space.s8 as i8,
            theme.space.s8 as i8,
        ))
        .show(ui, |ui| {
            let edit = TextEdit::multiline(text)
                .id_salt(salt)
                .desired_rows(8)
                .hint_text(rich(hint, mono(theme), c.text_muted))
                .font(mono(theme))
                .frame(Frame::NONE)
                .desired_width(f32::INFINITY);
            let response = ui.add(edit);
            let value = text.clone();
            response.widget_info(|| WidgetInfo::text_edit(true, "", &value, "Server definition"));
            AgentControl::text_input("mcp.add.text", "Server definition").attach(ui, &response);
        });
    ui.horizontal(|ui| {
        if Btn::new("mcp.add.test", "Test")
            .action(MCP_SERVER_TEST)
            .clicked(ui, theme)
        {
            out.push(Do::Manual(true));
        }
        let add = Btn::new("mcp.add.add", if accept { "Accept" } else { "Add" })
            .primary()
            .off(adding.then_some("waiting for the daemon's answer"))
            .protected()
            .action(MCP_SERVER_ADD);
        if add.clicked(ui, theme) {
            out.push(Do::Manual(false));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let said = if accept {
                "Test accepts it, then runs it."
            } else {
                "Test runs it once inside the fence."
            };
            ui.add(
                egui::Label::new(rich(said, font_regular(theme.text.micro), c.text_muted))
                    .truncate(),
            );
        });
    });
}

fn review_panel(ui: &mut Ui, theme: &Theme, state: &State, out: &mut Vec<Do>) {
    let Some(review) = &state.review else {
        return;
    };
    let c = theme.colors;
    let who = state
        .servers
        .iter()
        .find(|row| row.name.as_str() == review.name)
        .map(|row| origin_text(&row.origin));
    let title = match who {
        Some(who) => format!("Reviewing {} · {who}", review.name),
        None => format!("Reviewing {}", review.name),
    };
    let vault: Vec<String> = review
        .doc
        .env
        .iter()
        .filter_map(|(key, value)| match value {
            EnvValue::Vault { vault } => Some(format!("{key} uses {}", vault.as_str())),
            EnvValue::Plain(_) => None,
        })
        .collect();
    kit::card(ui, theme, Some(c.warn), theme.space.s10 as i8, |ui| {
        ui.horizontal(|ui| {
            ui.label(rich(title, font_semibold(theme.text.dense), c.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Btn::new("mcp.review.stop", "Stop reviewing")
                    .small()
                    .protected()
                    .clicked(ui, theme)
                {
                    out.push(Do::StopReview);
                }
            });
        });
        ui.label(rich(
            "Check the command, args and env as stored. Accepting makes it yours; if you edit it first, it saves as a new version that stays off and untested.",
            font_regular(theme.text.small),
            c.text_2,
        ));
        if !vault.is_empty() {
            ui.label(rich(
                format!(
                    "From the Vault: {}. Only names are shown here, never values.",
                    vault.join(", ")
                ),
                font_regular(theme.text.meta),
                c.text_muted,
            ));
        }
    });
}
