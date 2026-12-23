use forge_core::SessionId;
use forge_core::hydra::McpScope;
use forge_core::surface::approval::asks_always;
use forge_core::surface::catalogue::{act_example, read_example, validate_act, validate_read};
use forge_core::surface::error::refusal;
use forge_core::surface::find::stem;
use forge_core::surface::plugins::is_dynamic_id;
use forge_core::surface::{
    Class, DynamicLine, FindKind, SurfaceError, SurfaceErrorCode, catalogue,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::rpc::{tool_error, tool_success};
use crate::tools::{ToolBackend, object_schema, parse_args};

const MAX_FIND_LINES: usize = 40;
const MAX_NAME: usize = 64;
const MAX_TOPICS: usize = 8;
const MAX_BATCH_STEPS: usize = 10;
const MAX_QUERY: usize = 80;
const MAX_FEATURE: usize = 32;

const EXAMPLES: [(&str, &str); 5] = [
    ("forge_find", r#"{"query": "session"}"#),
    (
        "forge_read",
        r#"{"resource": "sessions", "params": {"limit": 5}}"#,
    ),
    (
        "forge_do",
        r#"{"action": "terminal.run", "input": {"command": "cargo test"}}"#,
    ),
    (
        "forge_wait",
        r#"{"topics": ["session.turn.ended"], "budget_s": 30}"#,
    ),
    (
        "forge_batch",
        r#"{"steps": [{"read": "sessions"}, {"do": "session.create"}]}"#,
    ),
];

struct Native {
    prefix: &'static str,
    shown: &'static [&'static str],
    about: &'static str,
    words: &'static [&'static str],
}

const NATIVE: [Native; 3] = [
    Native {
        prefix: "browser_",
        shown: &["browser_navigate", "browser_snapshot", "browser_screenshot"],
        about: "open, read and picture a web page",
        words: &[
            "browse",
            "browser",
            "click",
            "navigate",
            "page",
            "screenshot",
            "url",
            "web",
            "website",
        ],
    },
    Native {
        prefix: "forge_ui_",
        shown: &["forge_ui_snapshot", "forge_ui_screenshot", "forge_ui_click"],
        about: "see and use the Forge window",
        words: &[
            "button",
            "click",
            "dialog",
            "screen",
            "screenshot",
            "see",
            "window",
        ],
    },
    Native {
        prefix: "subagent_",
        shown: &["subagent_create", "subagent_wait", "subagent_list"],
        about: "give work to a Hydra head and collect it",
        words: &[
            "agent", "delegate", "head", "helper", "parallel", "subagent",
        ],
    },
];

pub(crate) fn schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "forge_find",
            "description": "List Forge actions, resources and events matching a word. Each line is enough to call it.",
            "inputSchema": object_schema(&[], json!({
                "query": {"type": "string", "maxLength": MAX_QUERY},
                "feature": {"type": "string", "maxLength": MAX_FEATURE}
            }))
        }),
        json!({
            "name": "forge_read",
            "description": "Read Forge state (sessions, projects…) as compact lines with ids and a revision.",
            "inputSchema": object_schema(&["resource"], json!({
                "resource": {"type": "string", "maxLength": MAX_NAME},
                "params": {"type": "object"}
            }))
        }),
        json!({
            "name": "forge_do",
            "description": "Run a Forge action by id. Wrong input returns the schema and a working example.",
            "inputSchema": object_schema(&["action"], json!({
                "action": {"type": "string", "maxLength": MAX_NAME},
                "input": {"type": "object"}
            }))
        }),
        json!({
            "name": "forge_wait",
            "description": "Wait until a Forge event happens. budget_s: only for a shorter wait. Costs nothing.",
            "inputSchema": object_schema(&["topics"], json!({
                "topics": {"type": "array", "items": {"type": "string"}, "maxItems": MAX_TOPICS},
                "session": {"type": "integer"},
                "budget_s": {"type": "integer", "minimum": 1}
            }))
        }),
        json!({
            "name": "forge_batch",
            "description": "Run several reads and actions in one call; stops at the first error.",
            "inputSchema": object_schema(&["steps"], json!({
                "steps": {
                    "type": "array",
                    "maxItems": MAX_BATCH_STEPS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "read": {"type": "string"},
                            "params": {"type": "object"},
                            "do": {"type": "string"},
                            "input": {"type": "object"}
                        }
                    }
                }
            }))
        }),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindArgs {
    query: Option<String>,
    feature: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    resource: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoArgs {
    action: String,
    #[serde(default)]
    input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    #[serde(deserialize_with = "one_or_many")]
    topics: Vec<String>,
    session: Option<i64>,
    budget_s: Option<u32>,
}

fn one_or_many<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<String>, D::Error> {
    match Value::deserialize(input)? {
        Value::String(topic) => Ok(vec![topic]),
        topics => serde_json::from_value(topics).map_err(serde::de::Error::custom),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchArgs {
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    read: Option<String>,
    #[serde(default)]
    params: Value,
    #[serde(rename = "do")]
    action: Option<String>,
    #[serde(default)]
    input: Value,
}

pub(crate) async fn call<B: ToolBackend>(
    name: &str,
    arguments: Value,
    backend: &B,
    max_wait_s: u32,
) -> Value {
    let outcome = match name {
        "forge_find" => find(arguments, backend).await,
        "forge_read" => match args_of::<ReadArgs>(name, arguments) {
            Ok(args) => read_step(backend, args.resource, args.params).await,
            Err(text) => Err(text),
        },
        "forge_do" => match args_of::<DoArgs>(name, arguments) {
            Ok(args) => do_step(backend, args.action, args.input).await,
            Err(text) => Err(text),
        },
        "forge_wait" => wait(arguments, backend, max_wait_s).await,
        "forge_batch" => batch(arguments, backend).await,
        _ => Err(format!("unknown tool {name:?}")),
    };
    match outcome {
        Ok(text) => tool_success(&text),
        Err(text) => tool_error(&text),
    }
}

fn args_of<T: DeserializeOwned>(tool: &str, arguments: Value) -> Result<T, String> {
    parse_args(arguments).map_err(|err| {
        let example = EXAMPLES
            .iter()
            .find(|(name, _)| *name == tool)
            .map_or(String::new(), |(name, input)| format!("{name} {input}"));
        bad_input(err.message().to_owned(), &example)
    })
}

fn error_text(err: &SurfaceError) -> String {
    let code = err.code.as_str();
    let text = err.to_text();
    let rest = text
        .strip_prefix(&format!("{code}: "))
        .unwrap_or(text.as_str());
    format!("error {code} · {rest}")
}

fn bad_input(message: String, example: &str) -> String {
    error_text(&SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message,
        valid: Vec::new(),
        example: Some(example.to_owned()),
        next: None,
    })
}

async fn find<B: ToolBackend>(arguments: Value, backend: &B) -> Result<String, String> {
    let args: FindArgs = args_of("forge_find", arguments)?;
    let too_long =
        |value: &Option<String>, max: usize| value.as_ref().is_some_and(|v| v.len() > max);
    if too_long(&args.query, MAX_QUERY) || too_long(&args.feature, MAX_FEATURE) {
        return Err(bad_input(
            format!("`forge_find`: query is at most {MAX_QUERY} bytes, feature {MAX_FEATURE}"),
            "forge_find(\"session\")",
        ));
    }
    if args.query.is_none() && args.feature.is_none() {
        return Ok(features_text());
    }
    let more = backend
        .find_more(args.query.clone(), args.feature.clone())
        .await
        .unwrap_or_default();
    Ok(find_text(
        args.query.as_deref(),
        args.feature.as_deref(),
        &more,
        backend.scope(),
    ))
}

fn features_text() -> String {
    let features = catalogue().features();
    let total: usize = features.iter().map(|f| f.count).sum();
    let example = features.first().map_or("sessions", |f| f.feature);
    let mut text = format!(
        "{total} entries in {} features; add a word, or forge_find(feature=\"{example}\")",
        features.len()
    );
    for feature in &features {
        text.push_str(&format!(
            "\n{} ({}): {}",
            feature.feature,
            feature.count,
            feature.first.join(", ")
        ));
        if feature.count > feature.first.len() {
            text.push_str(", …");
        }
    }
    text
}

fn find_text(
    query: Option<&str>,
    feature: Option<&str>,
    more: &[DynamicLine],
    scope: McpScope,
) -> String {
    if query.is_none() && feature.is_none() {
        return features_text();
    }
    let more: Vec<DynamicLine> = more
        .iter()
        .filter(|line| is_dynamic_id(&line.id))
        .cloned()
        .collect();
    let found = catalogue().search(query, feature, &more);
    let own = own_example(query);
    let native = match (&own, query) {
        (None, Some(query)) => native_lines(query, scope),
        _ => String::new(),
    };
    let lines = |lines: &[DynamicLine]| -> String {
        lines
            .iter()
            .map(|line| format!("\n{}", find_line(line, scope)))
            .collect()
    };
    let (exact, close) = found.lines.split_at(found.exact);
    let shown = exact.len().min(MAX_FIND_LINES);
    let mut text = match (exact.len(), close.len()) {
        (0, 0) if native.is_empty() => {
            return "0 matches\nnext: try one plain word; forge_find() lists everything".to_owned();
        }
        (0, 0) => "no entry has those words, but this turn has".to_owned(),
        (0, _) => "no entry has all of those words; closest:".to_owned(),
        (1, _) => "1 match".to_owned(),
        (total, _) => format!("{total} matches"),
    };
    text.push_str(&native);
    text.push_str(&lines(&exact[..shown]));
    if let Some(example) = own {
        text.push_str(&format!("\nexample: {example}"));
    }
    if exact.is_empty() {
        text.push_str(&lines(close));
    } else if !close.is_empty() {
        text.push_str("\nalso close:");
        text.push_str(&lines(close));
    }
    if let Some(cut) = cut_line(query, feature, &exact[shown..]) {
        text.push_str(&cut);
    }
    text
}

fn own_example(query: Option<&str>) -> Option<String> {
    let id = query?.trim();
    let cat = catalogue();
    let action = cat.actions.iter().find(|a| a.id == id);
    let resource = cat.resources.iter().find(|r| r.id == id);
    action
        .map(|spec| act_example(spec))
        .or_else(|| resource.map(|spec| read_example(spec)))
}

fn native_lines(query: &str, scope: McpScope) -> String {
    let asked: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .map(stem)
        .collect();
    let has = scope.tool_names();
    NATIVE
        .iter()
        .filter(|native| native.words.iter().any(|word| asked.contains(&stem(word))))
        .filter_map(|native| {
            let names: Vec<&str> = native
                .shown
                .iter()
                .copied()
                .filter(|name| has.contains(name))
                .collect();
            (!names.is_empty()).then(|| {
                format!(
                    "\ntool  {}   call by name: {}",
                    names.join(", "),
                    native.about
                )
            })
        })
        .collect()
}

fn cut_line(query: Option<&str>, feature: Option<&str>, left: &[DynamicLine]) -> Option<String> {
    let first = left.first()?;
    let narrow = match (query, feature) {
        (Some(query), None) => format!(
            "add a word, or a feature: forge_find({query:?}, feature=\"{}\")",
            first.feature
        ),
        _ => "add a word".to_owned(),
    };
    Some(format!("\n{} more; {narrow}", left.len()))
}

fn find_line(line: &DynamicLine, scope: McpScope) -> String {
    let kind = match line.kind {
        FindKind::Read => "read",
        FindKind::Do => "do",
        FindKind::Wait => "wait",
    };
    let mut text = format!("{kind:<6}{}({})", line.id, line.signature);
    if !line.output.is_empty() {
        text.push_str(" → ");
        text.push_str(&line.output);
    }
    let asks = asks_always(&line.id);
    let (class, asks) = match line.class {
        Some(Class::Write) => ("write", asks),
        Some(Class::External) => ("external", true),
        Some(Class::Destructive) => ("destructive", true),
        Some(Class::Admin) => ("people only", false),
        Some(Class::Read) | None => ("", false),
    };
    let mut tags = vec![class];
    let own_session = catalogue()
        .action(&line.id)
        .is_ok_and(|spec| spec.self_service && spec.class == Class::Write);
    if !scope.allows_build() && !own_session && !matches!(line.class, Some(Class::Admin)) {
        tags.push("needs Build");
    }
    if asks {
        tags.push("asks the user");
    }
    if !class.is_empty() {
        text.push_str(&format!("   [{}]", tags.join(" · ")));
    }
    text.push_str("   ");
    text.push_str(&line.help);
    text
}

fn called_native(asked: &str, scope: McpScope, err: SurfaceError) -> SurfaceError {
    let name = asked.strip_prefix("mcp__forge__").unwrap_or(asked);
    if scope.tool_names().contains(&name) {
        return refusal(
            err.code,
            format!("`{name}` is a tool of its own"),
            Some(format!("call {name} directly, with its own arguments")),
        );
    }
    if NATIVE.iter().any(|native| name.starts_with(native.prefix)) {
        return refusal(
            err.code,
            format!("`{name}` is a separate tool that this turn does not have"),
            Some("forge_find(\"words\") for another way, or ask the user".to_owned()),
        );
    }
    err
}

async fn read_step<B: ToolBackend>(
    backend: &B,
    resource: String,
    params: Value,
) -> Result<String, String> {
    let params = if params.is_null() { json!({}) } else { params };
    let spec = catalogue()
        .resource(&resource)
        .map_err(|e| error_text(&called_native(&resource, backend.scope(), e)))?;
    validate_read(spec, &params).map_err(|e| error_text(&e))?;
    match backend.read(resource, params).await {
        Ok(Ok(outcome)) => Ok(outcome.text),
        Ok(Err(err)) => Err(error_text(&err)),
        Err(err) => Err(err.message().to_owned()),
    }
}

async fn do_step<B: ToolBackend>(
    backend: &B,
    action: String,
    input: Value,
) -> Result<String, String> {
    let input = if input.is_null() { json!({}) } else { input };
    match catalogue().action(&action) {
        Ok(spec) => validate_act(spec, &input).map_err(|e| error_text(&e))?,
        Err(_) if is_dynamic_id(&action) => {}
        Err(err) => return Err(error_text(&called_native(&action, backend.scope(), err))),
    }
    match backend.act(action, input).await {
        Ok(Ok(outcome)) => Ok(match outcome.undo {
            Some(undo) => format!("{}\nundo: {undo}", outcome.text),
            None => outcome.text,
        }),
        Ok(Err(err)) => Err(error_text(&err)),
        Err(err) => Err(err.message().to_owned()),
    }
}

async fn wait<B: ToolBackend>(
    arguments: Value,
    backend: &B,
    max_wait_s: u32,
) -> Result<String, String> {
    let args: WaitArgs = args_of("forge_wait", arguments)?;
    let example = "forge_wait([\"session.turn.ended\"], 30)";
    if args.topics.is_empty() || args.topics.len() > MAX_TOPICS {
        return Err(bad_input(
            format!("`forge_wait`: topics needs 1 to {MAX_TOPICS} entries"),
            example,
        ));
    }
    for topic in &args.topics {
        catalogue().event(topic).map_err(|e| error_text(&e))?;
    }
    let budget = args
        .budget_s
        .unwrap_or(max_wait_s)
        .clamp(1, max_wait_s.max(1));
    match backend
        .wait(args.topics, args.session.map(SessionId), budget)
        .await
    {
        Ok(Ok(outcome)) if outcome.lines.is_empty() => {
            Ok(format!("no events in {budget} s; call forge_wait again"))
        }
        Ok(Ok(outcome)) => Ok(outcome.lines.join("\n")),
        Ok(Err(err)) => Err(error_text(&err)),
        Err(err) => Err(err.message().to_owned()),
    }
}

async fn batch<B: ToolBackend>(arguments: Value, backend: &B) -> Result<String, String> {
    let args: BatchArgs = args_of("forge_batch", arguments)?;
    let example = "forge_batch([{\"read\": \"sessions\"}, {\"do\": \"session.create\"}])";
    if args.steps.is_empty() || args.steps.len() > MAX_BATCH_STEPS {
        return Err(bad_input(
            format!("`forge_batch`: steps needs 1 to {MAX_BATCH_STEPS} entries"),
            example,
        ));
    }
    let total = args.steps.len();
    let mut out = Vec::new();
    for (index, step) in args.steps.into_iter().enumerate() {
        let number = index + 1;
        let result = match (step.read, step.action) {
            (Some(resource), None) => read_step(backend, resource, step.params).await,
            (None, Some(action)) => do_step(backend, action, step.input).await,
            (Some(_), Some(_)) | (None, None) => Err(bad_input(
                format!("step {number} needs exactly one of `read` or `do`"),
                example,
            )),
        };
        match result {
            Ok(text) => out.push(format!("[{number}] {text}")),
            Err(text) => {
                out.push(format!("[{number}] {text}"));
                match total - number {
                    0 => {}
                    1 => out.push(format!("(step {} not run)", number + 1)),
                    _ => out.push(format!("(steps {}-{total} not run)", number + 1)),
                }
                return Err(out.join("\n"));
            }
        }
    }
    Ok(out.join("\n"))
}
