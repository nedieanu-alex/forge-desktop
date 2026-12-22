use forge_core::SessionId;
use forge_core::hydra::McpScope;
use forge_core::surface::approval::asks_always;
use forge_core::surface::catalogue::{validate_act, validate_read};
use forge_core::surface::plugins::is_dynamic_id;
use forge_core::surface::{
    Class, DynamicLine, FindKind, FindLine, SurfaceError, SurfaceErrorCode, catalogue,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::rpc::{tool_error, tool_success};
use crate::tools::{ToolBackend, clamp_wait_budget, object_schema, parse_args};

const MAX_FIND_LINES: usize = 40;
const MAX_NAME: usize = 64;
const MAX_TOPICS: usize = 8;
const MAX_BATCH_STEPS: usize = 10;
const MAX_QUERY: usize = 80;
const MAX_FEATURE: usize = 32;
const WAIT_MAX_S: u32 = 55;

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
            "description": "Wait until a Forge event happens, up to budget_s. Costs nothing while waiting.",
            "inputSchema": object_schema(&["topics"], json!({
                "topics": {"type": "array", "items": {"type": "string"}, "maxItems": MAX_TOPICS},
                "session": {"type": "integer"},
                "budget_s": {"type": "integer", "minimum": 1, "maximum": WAIT_MAX_S}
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
    topics: Vec<String>,
    session: Option<i64>,
    budget_s: Option<u32>,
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
        "forge_read" => match parse_args::<ReadArgs>(arguments) {
            Ok(args) => read_step(backend, args.resource, args.params).await,
            Err(err) => Err(err.message().to_owned()),
        },
        "forge_do" => match parse_args::<DoArgs>(arguments) {
            Ok(args) => do_step(backend, args.action, args.input).await,
            Err(err) => Err(err.message().to_owned()),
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
    let args: FindArgs = parse_args(arguments).map_err(|err| err.message().to_owned())?;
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

struct Line<'a> {
    kind: FindKind,
    id: &'a str,
    feature: &'a str,
    signature: &'a str,
    output: &'a str,
    class: Option<Class>,
    help: &'a str,
}

impl<'a> From<&'a FindLine> for Line<'a> {
    fn from(line: &'a FindLine) -> Self {
        Line {
            kind: line.kind,
            id: line.id,
            feature: line.feature,
            signature: &line.signature,
            output: line.output,
            class: line.class,
            help: line.help,
        }
    }
}

impl<'a> From<&'a DynamicLine> for Line<'a> {
    fn from(line: &'a DynamicLine) -> Self {
        Line {
            kind: line.kind,
            id: &line.id,
            feature: &line.feature,
            signature: &line.signature,
            output: &line.output,
            class: line.class,
            help: &line.help,
        }
    }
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
    let found = catalogue().find(query, feature);
    let mut lines: Vec<Line<'_>> = found
        .iter()
        .map(Line::from)
        .chain(
            more.iter()
                .filter(|line| is_dynamic_id(&line.id))
                .map(Line::from),
        )
        .collect();
    if lines.is_empty() {
        return "0 matches\nnext: forge_find() lists everything".to_owned();
    }
    lines.sort_by(|a, b| a.feature.cmp(b.feature));
    let total = lines.len();
    let mut text = if total == 1 {
        "1 match".to_owned()
    } else {
        format!("{total} matches")
    };
    for line in lines.iter().take(MAX_FIND_LINES) {
        text.push('\n');
        text.push_str(&find_line(line, scope));
    }
    if total > MAX_FIND_LINES {
        text.push_str(&format!("\n{} more; add a word", total - MAX_FIND_LINES));
    }
    text
}

fn find_line(line: &Line<'_>, scope: McpScope) -> String {
    let kind = match line.kind {
        FindKind::Read => "read",
        FindKind::Do => "do",
        FindKind::Wait => "wait",
    };
    let mut text = format!("{kind:<6}{}({})", line.id, line.signature);
    if !line.output.is_empty() {
        text.push_str(" → ");
        text.push_str(line.output);
    }
    let asks = asks_always(line.id);
    let tag = match line.class {
        Some(Class::Write) if scope.allows_build() && asks => Some("write · asks the user"),
        Some(Class::Write) if scope.allows_build() => Some("write"),
        Some(Class::Write) if asks => Some("write · needs Build · asks the user"),
        Some(Class::Write) => Some("write · needs Build"),
        Some(Class::External) => Some("external"),
        Some(Class::Destructive) => Some("destructive"),
        Some(Class::Admin) => Some("people only"),
        Some(Class::Read) | None => None,
    };
    if let Some(tag) = tag {
        text.push_str(&format!("   [{tag}]"));
    }
    text.push_str("   ");
    text.push_str(line.help);
    text
}

async fn read_step<B: ToolBackend>(
    backend: &B,
    resource: String,
    params: Value,
) -> Result<String, String> {
    let params = if params.is_null() { json!({}) } else { params };
    let spec = catalogue()
        .resource(&resource)
        .map_err(|e| error_text(&e))?;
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
        Err(err) => return Err(error_text(&err)),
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
    let args: WaitArgs = parse_args(arguments).map_err(|err| err.message().to_owned())?;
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
    let budget = clamp_wait_budget(args.budget_s, max_wait_s.min(WAIT_MAX_S)).max(1);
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
    let args: BatchArgs = parse_args(arguments).map_err(|err| err.message().to_owned())?;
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
