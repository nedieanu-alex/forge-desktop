use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::error::{SurfaceError, SurfaceErrorCode, other_tool};
use super::schema::{Prop, Schema, SchemaViolation, Ty};
use super::spec::{ActionSpec, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec};
use super::{
    approval, artifacts, assistant, bench, brain, browser, compact, editor, engines, evidence,
    goal, grants, handoff, heads, health, index, info, ledger, library, mcp, pc, planner, plugins,
    projects, question, remote, repo, retry, seo, sessions, settings, terminal, themes, vault,
    verify, view, workflows,
};
use crate::{ProjectId, UnixMs};

pub const FORMAT: Prop = Prop {
    name: "format",
    ty: Ty::Enum(&["text", "json"]),
    required: false,
    help: "json returns data instead of text",
};

pub const WAIT_SIGNATURE: &str = "session?: int";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFormat {
    Text,
    Json,
}

impl ReadFormat {
    pub fn of(params: &Value) -> Self {
        match params.get(FORMAT.name).and_then(Value::as_str) {
            Some("json") => ReadFormat::Json,
            Some(_) | None => ReadFormat::Text,
        }
    }
}

pub fn read_outcome(
    text: String,
    data: Value,
    params: &Value,
    ctx: &RenderCtx,
    more: Option<String>,
) -> ReadOutcome {
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        text
    };
    ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    }
}

pub fn finish(text: String, data: Value, params: &Value, ctx: &RenderCtx) -> ReadOutcome {
    read_outcome(text, data, params, ctx, None)
}

pub fn str_of<'a>(input: &'a Value, name: &str) -> Option<&'a str> {
    input.get(name).and_then(Value::as_str)
}

pub fn list_of(input: &Value, name: &str) -> Vec<String> {
    input
        .get(name)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn kib(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{} KiB", bytes.div_ceil(1024))
    }
}

pub struct Catalogue {
    pub actions: Vec<&'static ActionSpec>,
    pub resources: Vec<&'static ResourceSpec>,
    pub events: Vec<&'static EventSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindKind {
    Read,
    Do,
    Wait,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DynamicLine {
    pub kind: FindKind,
    pub id: String,
    pub feature: String,
    pub signature: String,
    pub output: String,
    pub class: Option<Class>,
    pub help: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindLine {
    pub kind: FindKind,
    pub id: &'static str,
    pub feature: &'static str,
    pub signature: String,
    pub output: &'static str,
    pub class: Option<Class>,
    pub help: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureCount {
    pub feature: &'static str,
    pub count: usize,
    pub first: Vec<&'static str>,
}

pub const FEATURE_FIRST_IDS: usize = 4;

static CATALOGUE: LazyLock<Catalogue> = LazyLock::new(|| Catalogue {
    actions: [
        &projects::ACTIONS[..],
        &sessions::ACTIONS,
        &engines::ACTIONS,
        &heads::ACTIONS,
        &repo::ACTIONS,
        &terminal::ACTIONS,
        &index::ACTIONS,
        &browser::ACTIONS,
        &editor::ACTIONS,
        &ledger::ACTIONS,
        &handoff::ACTIONS,
        &compact::ACTIONS,
        &goal::ACTIONS,
        &question::ACTIONS,
        &assistant::ACTIONS,
        &retry::ACTIONS,
        &settings::ACTIONS,
        &approval::ACTIONS,
        &grants::ACTIONS,
        &themes::ACTIONS,
        &mcp::ACTIONS,
        &vault::ACTIONS,
        &plugins::ACTIONS,
        &library::ACTIONS,
        &planner::ACTIONS,
        &verify::ACTIONS,
        &view::ACTIONS,
        &info::ACTIONS,
        &artifacts::ACTIONS,
        &evidence::ACTIONS,
        &seo::ACTIONS,
        &seo::deep::ACTIONS,
        &workflows::ACTIONS,
        &remote::ACTIONS,
        &health::ACTIONS,
        &pc::ACTIONS,
        &bench::ACTIONS,
        &brain::ACTIONS,
    ]
    .into_iter()
    .flatten()
    .collect(),
    resources: [
        &projects::RESOURCES[..],
        &sessions::RESOURCES,
        &assistant::RESOURCES,
        &engines::RESOURCES,
        &heads::RESOURCES,
        &repo::RESOURCES,
        &terminal::RESOURCES,
        &index::RESOURCES,
        &browser::RESOURCES,
        &editor::RESOURCES,
        &ledger::RESOURCES,
        &handoff::RESOURCES,
        &compact::RESOURCES,
        &goal::RESOURCES,
        &question::RESOURCES,
        &settings::RESOURCES,
        &approval::RESOURCES,
        &grants::RESOURCES,
        &themes::RESOURCES,
        &mcp::RESOURCES,
        &vault::RESOURCES,
        &plugins::RESOURCES,
        &library::RESOURCES,
        &planner::RESOURCES,
        &verify::RESOURCES,
        &view::RESOURCES,
        &info::RESOURCES,
        &artifacts::RESOURCES,
        &evidence::RESOURCES,
        &seo::RESOURCES,
        &seo::deep::RESOURCES,
        &workflows::RESOURCES,
        &remote::RESOURCES,
        &health::RESOURCES,
        &pc::RESOURCES,
        &bench::RESOURCES,
        &brain::RESOURCES,
    ]
    .into_iter()
    .flatten()
    .collect(),
    events: [
        &projects::EVENTS[..],
        &sessions::EVENTS,
        &assistant::EVENTS,
        &engines::EVENTS,
        &heads::EVENTS,
        &repo::EVENTS,
        &terminal::EVENTS,
        &index::EVENTS,
        &browser::EVENTS,
        &editor::EVENTS,
        &ledger::EVENTS,
        &handoff::EVENTS,
        &compact::EVENTS,
        &goal::EVENTS,
        &question::EVENTS,
        &settings::EVENTS,
        &approval::EVENTS,
        &grants::EVENTS,
        &themes::EVENTS,
        &mcp::EVENTS,
        &vault::EVENTS,
        &plugins::EVENTS,
        &library::EVENTS,
        &planner::EVENTS,
        &verify::EVENTS,
        &view::EVENTS,
        &info::EVENTS,
        &artifacts::EVENTS,
        &evidence::EVENTS,
        &seo::EVENTS,
        &seo::deep::EVENTS,
        &workflows::EVENTS,
        &remote::EVENTS,
        &health::EVENTS,
        &pc::EVENTS,
        &bench::EVENTS,
        &brain::EVENTS,
    ]
    .into_iter()
    .flatten()
    .collect(),
});

pub fn catalogue() -> &'static Catalogue {
    &CATALOGUE
}

impl Catalogue {
    pub fn action(&self, id: &str) -> Result<&'static ActionSpec, SurfaceError> {
        self.actions
            .iter()
            .copied()
            .find(|a| a.id == id)
            .ok_or_else(|| {
                if let Some(err) = self.elsewhere(SurfaceErrorCode::UnknownAction, id) {
                    return err;
                }
                let known: Vec<&str> = self.actions.iter().map(|a| a.id).collect();
                let mut err = SurfaceError::unknown(SurfaceErrorCode::UnknownAction, id, &known);
                let family = id.split('.').next().unwrap_or(id);
                if let Some(spec) = self.resources.iter().find(|r| r.id == family) {
                    err.next = Some(format!(
                        "to read or search: forge_read(\"{family}\", {{{}}}); or call forge_find \
                         to list ids",
                        spec.params.signature()
                    ));
                }
                err
            })
    }

    pub fn resource(&self, id: &str) -> Result<&'static ResourceSpec, SurfaceError> {
        self.resources
            .iter()
            .copied()
            .find(|r| r.id == id)
            .ok_or_else(|| {
                if let Some(err) = self.elsewhere(SurfaceErrorCode::UnknownResource, id) {
                    return err;
                }
                let known: Vec<&str> = self.resources.iter().map(|r| r.id).collect();
                SurfaceError::unknown(SurfaceErrorCode::UnknownResource, id, &known)
            })
    }

    pub fn event(&self, topic: &str) -> Result<&'static EventSpec, SurfaceError> {
        self.events
            .iter()
            .copied()
            .find(|e| e.topic == topic)
            .ok_or_else(|| {
                if let Some(err) = self.elsewhere(SurfaceErrorCode::UnknownTopic, topic) {
                    return err;
                }
                let known: Vec<&str> = self.events.iter().map(|e| e.topic).collect();
                SurfaceError::unknown(SurfaceErrorCode::UnknownTopic, topic, &known)
            })
    }

    fn elsewhere(&self, code: SurfaceErrorCode, id: &str) -> Option<SurfaceError> {
        if let Some(spec) = self.resources.iter().find(|r| r.id == id) {
            return Some(other_tool(code, id, "a resource", read_example(spec)));
        }
        if let Some(spec) = self.actions.iter().find(|a| a.id == id) {
            return Some(other_tool(code, id, "an action", act_example(spec)));
        }
        let event = self.events.iter().find(|e| e.topic == id)?;
        let call = format!("forge_wait([\"{}\"])", event.topic);
        Some(other_tool(code, id, "an event", call))
    }

    pub fn find(&self, query: Option<&str>, feature: Option<&str>) -> Vec<FindLine> {
        let resources = self.resources.iter().map(|r| FindLine {
            kind: FindKind::Read,
            id: r.id,
            feature: r.feature,
            signature: r.params.signature(),
            output: "rows",
            class: None,
            help: r.help,
        });
        let actions = self.actions.iter().map(|a| FindLine {
            kind: FindKind::Do,
            id: a.id,
            feature: a.feature,
            signature: a.input.signature(),
            output: a.output,
            class: Some(a.class),
            help: a.help,
        });
        let events = self.events.iter().map(|e| FindLine {
            kind: FindKind::Wait,
            id: e.topic,
            feature: e.feature,
            signature: WAIT_SIGNATURE.to_owned(),
            output: "",
            class: None,
            help: e.help,
        });
        let words = query.map(query_words).unwrap_or_default();
        let words: Vec<Vec<&str>> = words.iter().map(|word| alternatives(word)).collect();
        let mut found: Vec<(bool, FindLine)> = resources
            .chain(actions)
            .chain(events)
            .filter(|line| feature.is_none_or(|f| line.feature == f))
            .filter_map(|line| {
                let help = line.help.to_lowercase();
                let named = |word: &Vec<&str>| {
                    word.iter()
                        .any(|word| line.id.contains(word) || line.feature.contains(word))
                };
                words
                    .iter()
                    .all(|word| named(word) || word.iter().any(|w| help.contains(w)))
                    .then(|| (words.iter().all(named), line))
            })
            .collect();
        found.sort_by_key(|(named, line)| {
            let kind = match line.kind {
                FindKind::Read => 0,
                FindKind::Do => 1,
                FindKind::Wait => 2,
            };
            (kind, !named)
        });
        found.into_iter().map(|(_, line)| line).collect()
    }

    pub fn features(&self) -> Vec<FeatureCount> {
        let mut features: Vec<FeatureCount> = Vec::new();
        for line in self.find(None, None) {
            let index = match features.iter().position(|f| f.feature == line.feature) {
                Some(index) => index,
                None => {
                    features.push(FeatureCount {
                        feature: line.feature,
                        count: 0,
                        first: Vec::new(),
                    });
                    features.len() - 1
                }
            };
            let entry = &mut features[index];
            entry.count += 1;
            if entry.first.len() < FEATURE_FIRST_IDS {
                entry.first.push(line.id);
            }
        }
        features.sort_by_key(|f| f.feature);
        features
    }
}

const QUERY_STOP_WORDS: &[&str] = &[
    "a", "am", "an", "and", "another", "are", "at", "be", "before", "but", "can", "did", "do",
    "does", "for", "from", "go", "had", "has", "have", "how", "i", "if", "in", "is", "it", "its",
    "just", "last", "like", "me", "much", "my", "nothing", "of", "on", "or", "other", "our",
    "please", "so", "take", "that", "the", "there", "this", "to", "up", "us", "use", "was", "we",
    "were", "what", "when", "where", "which", "why", "will", "with", "you", "your",
];

const QUERY_SYNONYMS: [(&str, &str); 1] = [("add", "install")];

fn alternatives(word: &str) -> Vec<&str> {
    let mut all = vec![word];
    all.extend(
        QUERY_SYNONYMS
            .iter()
            .filter(|(said, _)| *said == word)
            .map(|(_, means)| *means),
    );
    all.extend(super::find::ids_meant(word));
    all
}

/// Every word of a query must match an entry's id, feature or help; stop words are ignored
/// unless the query is nothing else.
pub(super) fn query_words(query: &str) -> Vec<String> {
    let all: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let kept: Vec<String> = all
        .iter()
        .filter(|word| !QUERY_STOP_WORDS.contains(&word.as_str()))
        .cloned()
        .collect();
    if kept.is_empty() { all } else { kept }
}

pub fn act_example(spec: &ActionSpec) -> String {
    format!("forge_do(\"{}\", {})", spec.id, spec.example)
}

pub fn read_example(spec: &ResourceSpec) -> String {
    let params = sample_params(spec);
    if params.is_empty() {
        format!("forge_read(\"{}\")", spec.id)
    } else {
        format!("forge_read(\"{}\", {})", spec.id, Value::Object(params))
    }
}

fn sample_params(spec: &ResourceSpec) -> serde_json::Map<String, Value> {
    let family = spec.id.split('.').next().unwrap_or(spec.id);
    let beside: Vec<Value> = catalogue()
        .actions
        .iter()
        .filter(|a| a.id.split('.').next() == Some(family))
        .filter_map(|a| serde_json::from_str(a.example).ok())
        .collect();
    spec.params
        .props
        .iter()
        .filter(|prop| prop.required)
        .map(|prop| {
            let known = beside.iter().find_map(|example| example.get(prop.name));
            let value = known.cloned().unwrap_or_else(|| sample(prop));
            (prop.name.to_owned(), value)
        })
        .collect()
}

fn sample(prop: &Prop) -> Value {
    let text = || match prop.name {
        "path" => "src/main.rs",
        "node" => "src/main.rs#main",
        "query" => "login",
        "item" => "c-12",
        "address" => "/",
        _ => "text",
    };
    match prop.ty {
        Ty::Str { .. } => json!(text()),
        Ty::Enum(allowed) => json!(allowed.first().copied().unwrap_or_default()),
        Ty::Int { min, max } => json!(1.clamp(min, max)),
        Ty::Num { min, max } => json!(1.0_f64.clamp(min, max)),
        Ty::Bool => json!(true),
        Ty::StrList { .. } => json!([text()]),
        Ty::IntList { min, max, .. } => json!([1.clamp(min, max)]),
        Ty::ObjList { .. } => json!([{}]),
    }
}

pub fn validate_act(spec: &ActionSpec, input: &Value) -> Result<(), SurfaceError> {
    let empty = Value::Object(serde_json::Map::new());
    let input = if input.is_null() { &empty } else { input };
    spec.input.validate(input).map_err(|violation| {
        SurfaceError::bad_input(spec.id, &violation, &spec.input, &act_example(spec))
    })
}

pub fn validate_read(spec: &ResourceSpec, params: &Value) -> Result<(), SurfaceError> {
    let example = read_example(spec);
    let mut own = match params {
        Value::Null => serde_json::Map::new(),
        Value::Object(map) => map.clone(),
        _ => {
            return Err(SurfaceError::bad_input(
                spec.id,
                &SchemaViolation::NotObject,
                &spec.params,
                &example,
            ));
        }
    };
    let format_only = Schema { props: &[FORMAT] };
    if let Some(format) = own.remove(FORMAT.name) {
        let mut map = serde_json::Map::new();
        map.insert(FORMAT.name.to_owned(), format);
        format_only
            .validate(&Value::Object(map))
            .map_err(|v| SurfaceError::bad_input(spec.id, &v, &format_only, &example))?;
    }
    spec.params
        .validate(&Value::Object(own))
        .map_err(|violation| {
            let mut err = SurfaceError::bad_input(spec.id, &violation, &spec.params, &example);
            if matches!(violation, SchemaViolation::Unknown { .. }) {
                err.valid.push(FORMAT.name.to_owned());
            }
            err
        })
}

pub fn input_project(input: &Value) -> Option<ProjectId> {
    int_param(input, "project").map(ProjectId)
}

pub fn unavailable(what: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Unavailable,
        message: format!("{what} is not available in this build"),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

pub(crate) fn int_param(input: &Value, name: &str) -> Option<i64> {
    input.get(name).and_then(Value::as_i64)
}

pub(crate) fn unexpected_reply(id: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Internal,
        message: format!("`{id}` got an unexpected reply from the daemon"),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

pub(crate) fn snake<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn cut(text: &str, max_chars: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let mut short: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
    short.push('…');
    short
}

pub(crate) fn echo(input: &Value, name: &str, max_chars: usize) -> Option<String> {
    input
        .get(name)
        .and_then(Value::as_str)
        .map(|text| cut(text.trim(), max_chars))
}

pub(crate) fn age(now_ms: UnixMs, then_ms: UnixMs) -> String {
    let secs = now_ms.saturating_sub(then_ms).max(0) / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

pub(crate) fn tokens(n: u64) -> String {
    let tenths = n / 100;
    if n < 1_000 {
        n.to_string()
    } else if n < 100_000 && !tenths.is_multiple_of(10) {
        format!("{}.{}k", tenths / 10, tenths % 10)
    } else {
        format!("{}k", n / 1_000)
    }
}
