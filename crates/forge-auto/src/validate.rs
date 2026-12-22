use std::collections::BTreeSet;
use std::time::Duration;

use forge_core::ProjectId;
use forge_core::agent::{AgentMode, EffortLevel, ModelId};
use forge_core::engine::EngineKind;
use forge_core::ipc_m8::VaultName;
use forge_core::ipc_seo::SiteId;
use forge_core::ipc_workflow::{STEPS_MAX, ServerTouch, StepId, Touches, WorkflowSlug};
use forge_core::surface::catalogue::{catalogue, validate_act};
use forge_core::surface::mcp::names_a_secret;
use forge_core::surface::plugins::redact_secrets;
use forge_core::surface::{Class, Scope};
use serde_json::{Map, Value};

use crate::interp::{Placeholder, input_name_ok, placeholders, safe_value};
use crate::load::Problem;
use crate::model::{
    Cmd, DeployHow, EnvSource, GitOp, Health, InputSpec, Rollback, Schedule, Step, StepBody,
    Trigger, Workflow,
};
use crate::schedule::day_bit;

pub const NAME_MAX: usize = 80;
pub const PROMPT_MAX: usize = 8_000;
pub const MESSAGE_MAX: usize = 500;
pub const PAGES_MAX: usize = 20;
pub const PROBLEMS_MAX: usize = 50;
pub const INDEX_PING: &str = "seo.index.ping";
pub const INDEX_PING_WHY: &str = "SEO index ping needs a source; not in this Forge yet";
pub const BROWSER_CHECKS: &str = "a browser step checks each page's HTTP status, console errors and `contains` text; a page with no `contains` fails whenever the browser cannot tell its status, so give every page a `contains` text";
pub const STEP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
pub const STEP_TIMEOUT_MAX: Duration = Duration::from_secs(2 * 60 * 60);
pub const GATE_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
pub const GATE_TIMEOUT_MAX: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(60);
pub const HEALTH_TIMEOUT_MAX: Duration = Duration::from_secs(10 * 60);
pub const EVERY_MIN: Duration = Duration::from_secs(5 * 60);
pub const EVERY_MAX: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub const SECRET_WHY: &str =
    "looks like a secret; keep it in the Vault and use env: {NAME: {vault: <name>}}";
pub const SECRET_MAYBE: &str = "holds a long code that may be a secret (or a path, commit or digest); if it is a secret, move it to the Vault";

pub const TAG_INPUT: &str = "version";

pub fn trigger_input(trigger: &Trigger) -> Option<&'static str> {
    matches!(trigger, Trigger::GitTag(_)).then_some(TAG_INPUT)
}

fn in_env(path: &str) -> bool {
    path.split('.').any(|part| part == "env")
}

fn has_digest(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_hexdigit())
        .any(|run| matches!(run.len(), 40 | 64))
}

const KINDS: &[&str] = &[
    "run", "shell", "do", "agent", "gate", "git", "deploy", "browser", "seo",
];
const COMMON: &[&str] = &["id", "name", "what", "timeout", "env"];
const NEVER_FEATURES: &[&str] = &["approvals", "permissions", "workflows", "settings"];

#[derive(Debug, Clone, Copy)]
pub struct ValidateCtx<'a> {
    pub own: ProjectId,
    pub projects: &'a [ProjectId],
    pub sites: &'a [SiteId],
}

pub fn validate(
    text: &str,
    slug: &WorkflowSlug,
    ctx: &ValidateCtx,
) -> Result<Workflow, Vec<Problem>> {
    Checker::new(Some(ctx)).run(text, slug)
}

pub(crate) fn validate_shape(text: &str, slug: &WorkflowSlug) -> Result<Workflow, Vec<Problem>> {
    Checker::new(None).run(text, slug)
}

pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit())?;
    let (digits, unit) = text.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let secs = match unit {
        "s" => n,
        "m" => n.checked_mul(60)?,
        "h" => n.checked_mul(3_600)?,
        "d" => n.checked_mul(86_400)?,
        _ => return None,
    };
    Some(Duration::from_secs(secs))
}

pub fn ref_ok(name: &str) -> bool {
    let literal = literal_of(name);
    !literal.is_empty()
        && literal.len() <= 200
        && !literal.starts_with('-')
        && !literal.starts_with('/')
        && !literal.ends_with('/')
        && !literal.ends_with(".lock")
        && !literal.contains("..")
        && !literal.contains("//")
        && literal
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
}

pub fn tag_matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let tail: Vec<&str> = parts.collect();
    let Some((last, middle)) = tail.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

pub fn ssh_target_ok(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= 128
        && !target.starts_with('-')
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'))
}

pub fn origin_of(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.strip_suffix('/').unwrap_or(rest);
    let ok = !host.is_empty()
        && host.len() <= 200
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'));
    ok.then(|| url.strip_suffix('/').unwrap_or(url).to_owned())
}

fn literal_of(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        match rest[start..].find("}}") {
            Some(end) => {
                out.push('x');
                rest = &rest[start + end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn cut(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= max {
        line.to_owned()
    } else {
        let mut out: String = line.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "nothing",
        Value::Bool(_) => "true/false",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => "a mapping",
    }
}

fn relative_ok(path: &str) -> bool {
    let path = path.trim();
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains(':')
        && path.split(['/', '\\']).all(|part| part != "..")
}

struct Checker<'a> {
    ctx: Option<&'a ValidateCtx<'a>>,
    problems: Vec<Problem>,
    warnings: Vec<String>,
    inputs: Vec<String>,
    touches: Touches,
}

impl<'a> Checker<'a> {
    fn new(ctx: Option<&'a ValidateCtx<'a>>) -> Self {
        Checker {
            ctx,
            problems: Vec::new(),
            warnings: Vec::new(),
            inputs: Vec::new(),
            touches: Touches::default(),
        }
    }

    fn problem(&mut self, path: impl Into<String>, why: impl Into<String>) {
        if self.problems.len() < PROBLEMS_MAX {
            self.problems.push(Problem::new(path, why));
        }
    }

    fn map<'v>(
        &mut self,
        value: &'v Value,
        path: &str,
        allowed: &[&str],
    ) -> Option<&'v Map<String, Value>> {
        let Value::Object(map) = value else {
            self.problem(path, format!("is {}; expected a mapping", kind_of(value)));
            return None;
        };
        for key in map.keys() {
            if !allowed.contains(&key.as_str()) {
                let shown: String = key.chars().take(40).collect();
                self.problem(
                    join(path, &shown),
                    format!("is not a known key; use {}", allowed.join(", ")),
                );
            }
        }
        Some(map)
    }

    fn text(
        &mut self,
        map: &Map<String, Value>,
        path: &str,
        key: &str,
        required: bool,
        max: usize,
    ) -> Option<String> {
        let here = join(path, key);
        match map.get(key) {
            None | Some(Value::Null) => {
                if required {
                    self.problem(here, "is required");
                }
                None
            }
            Some(Value::String(text)) => {
                let text = text.trim();
                if text.is_empty() {
                    self.problem(here, "is empty");
                    None
                } else if text.chars().count() > max {
                    self.problem(here, format!("is longer than {max} characters"));
                    None
                } else {
                    Some(text.to_owned())
                }
            }
            Some(Value::Number(n)) => Some(n.to_string()),
            Some(other) => {
                self.problem(here, format!("is {}; expected text", kind_of(other)));
                None
            }
        }
    }

    fn line(
        &mut self,
        map: &Map<String, Value>,
        path: &str,
        key: &str,
        required: bool,
        max: usize,
    ) -> Option<String> {
        let text = self.text(map, path, key, required, max)?;
        if text.chars().any(char::is_control) {
            self.problem(join(path, key), "is one line of text");
            return None;
        }
        Some(text)
    }

    fn uint(&mut self, map: &Map<String, Value>, path: &str, key: &str, max: u64) -> Option<u64> {
        match map.get(key) {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_u64() {
                Some(n) if n <= max => Some(n),
                _ => {
                    self.problem(
                        join(path, key),
                        format!("is a whole number from 0 to {max}"),
                    );
                    None
                }
            },
        }
    }

    fn duration(
        &mut self,
        map: &Map<String, Value>,
        path: &str,
        key: &str,
        default: Duration,
        max: Duration,
    ) -> Duration {
        let here = join(path, key);
        let parsed = match map.get(key) {
            None | Some(Value::Null) => return default,
            Some(Value::String(text)) => parse_duration(text),
            Some(Value::Number(n)) => n.as_u64().map(Duration::from_secs),
            Some(_) => None,
        };
        match parsed {
            Some(d) if d >= Duration::from_secs(1) && d <= max => d,
            _ => {
                self.problem(
                    here,
                    format!(
                        "is a duration like 90s, 10m, 2h or 1d, at most {}",
                        show_duration(max)
                    ),
                );
                default
            }
        }
    }

    fn run(mut self, text: &str, slug: &WorkflowSlug) -> Result<Workflow, Vec<Problem>> {
        let doc: Value = match yaml_serde::from_str(text) {
            Ok(doc) => doc,
            Err(err) => return Err(vec![Problem::new("", format!("not valid YAML: {err}"))]),
        };
        self.scan_secrets(&doc, "");
        let Some(top) = self.map(
            &doc,
            "",
            &["name", "triggers", "inputs", "touches", "steps", "rollback"],
        ) else {
            return Err(self.problems);
        };
        let name = self.line(top, "", "name", true, NAME_MAX);
        let inputs = self.inputs(top.get("inputs"));
        self.inputs = inputs.iter().map(|input| input.name.clone()).collect();
        self.touches(top.get("touches"));
        let triggers = self.triggers(top.get("triggers"));
        let mut ids: BTreeSet<String> = BTreeSet::new();
        let steps = self.steps(top.get("steps"), "steps", false, &mut ids);
        let rollback = self.rollback(top.get("rollback"), &steps, &mut ids);
        if let Some(steps_value) = top.get("steps") {
            self.scan_placeholders(steps_value, "steps");
        }
        if let Some(rollback_value) = top.get("rollback") {
            self.scan_placeholders(rollback_value, "rollback");
        }
        self.gates(&steps, rollback.as_ref());
        let browser = steps
            .iter()
            .any(|step| matches!(step.body, StepBody::Browser { .. }));
        let unchecked_page = steps.iter().any(|step| match &step.body {
            StepBody::Browser {
                pages, contains, ..
            } => pages
                .iter()
                .any(|page| !contains.iter().any(|(checked, _)| checked == page)),
            _ => false,
        });
        if unchecked_page {
            self.warnings.push(BROWSER_CHECKS.to_owned());
        }
        if browser && triggers.iter().any(|t| !matches!(t, Trigger::Manual)) {
            self.warnings.push(
                "a browser step needs Forge's window; runs started by a schedule, git, SEO or webhook trigger fail while the window is closed"
                    .to_owned(),
            );
        }
        for (index, trigger) in triggers.iter().enumerate() {
            if matches!(trigger, Trigger::Manual) {
                continue;
            }
            let filled = trigger_input(trigger);
            for input in &inputs {
                if input.required && input.default.is_none() && Some(input.name.as_str()) != filled
                {
                    self.warnings.push(format!(
                        "triggers[{index}] starts runs without inputs.{0}, which is required with no default, so those runs are refused; give inputs.{0} a default",
                        input.name
                    ));
                }
            }
        }
        if !self.problems.is_empty() {
            return Err(self.problems);
        }
        let Some(name) = name else {
            return Err(vec![Problem::new("name", "is required")]);
        };
        let class = Workflow::highest_class(&steps, rollback.as_ref());
        Ok(Workflow {
            slug: slug.clone(),
            name,
            triggers,
            inputs,
            touches: self.touches,
            steps,
            rollback,
            class,
            warnings: self.warnings,
        })
    }

    fn scan_secrets(&mut self, value: &Value, path: &str) {
        match value {
            Value::String(text) => {
                if redact_secrets(text) == *text {
                    return;
                }
                if !in_env(path) && (text.contains('/') || has_digest(text)) {
                    self.warnings.push(format!("{path} {SECRET_MAYBE}"));
                } else {
                    self.problem(path, SECRET_WHY);
                }
            }
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    self.scan_secrets(item, &format!("{path}[{i}]"));
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    let shown: String = key.chars().take(40).collect();
                    self.scan_secrets(item, &join(path, &shown));
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    fn scan_placeholders(&mut self, value: &Value, path: &str) {
        match value {
            Value::String(text) => match placeholders(text) {
                Ok(found) => {
                    for placeholder in found {
                        if let Placeholder::Input(name) = placeholder
                            && !self.inputs.contains(&name)
                        {
                            self.problem(
                                path,
                                format!("uses inputs.{name}, which is not declared in inputs"),
                            );
                        }
                    }
                }
                Err(why) => self.problem(path, why),
            },
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    self.scan_placeholders(item, &format!("{path}[{i}]"));
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    let shown: String = key.chars().take(40).collect();
                    self.scan_placeholders(item, &join(path, &shown));
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    fn inputs(&mut self, value: Option<&Value>) -> Vec<InputSpec> {
        let mut out = Vec::new();
        let Some(value) = value.filter(|v| !v.is_null()) else {
            return out;
        };
        let Value::Object(map) = value else {
            self.problem(
                "inputs",
                format!(
                    "is {}; expected a mapping like {{version: {{required: true}}}}",
                    kind_of(value)
                ),
            );
            return out;
        };
        for (name, spec) in map {
            let path = format!("inputs.{}", name.chars().take(32).collect::<String>());
            if !input_name_ok(name) {
                self.problem(
                    &path,
                    format!("an input name matches {}", crate::interp::NAME_RULE),
                );
                continue;
            }
            let mut input = InputSpec {
                name: name.clone(),
                required: false,
                default: None,
            };
            if !spec.is_null()
                && let Some(fields) = self.map(spec, &path, &["required", "default"])
            {
                match fields.get("required") {
                    None | Some(Value::Null) => {}
                    Some(Value::Bool(b)) => input.required = *b,
                    Some(_) => self.problem(join(&path, "required"), "is true or false"),
                }
                if let Some(default) = self.line(fields, &path, "default", false, 64) {
                    if safe_value(&default) {
                        input.default = Some(default);
                    } else {
                        self.problem(join(&path, "default"), crate::interp::unsafe_why(&default));
                    }
                }
            }
            out.push(input);
        }
        out
    }

    fn touches(&mut self, value: Option<&Value>) {
        let Some(value) = value.filter(|v| !v.is_null()) else {
            return;
        };
        let Some(map) = self.map(value, "touches", &["projects", "sites", "servers", "vault"])
        else {
            return;
        };
        for (i, item) in list(map.get("projects")).iter().enumerate() {
            let path = format!("touches.projects[{i}]");
            match item.as_i64().filter(|n| *n >= 1).map(ProjectId) {
                Some(project) => {
                    if let Some(ctx) = self.ctx
                        && project != ctx.own
                        && !ctx.projects.contains(&project)
                    {
                        self.problem(
                            path,
                            format!("project {} is not a Forge project", project.0),
                        );
                    } else if !self.touches.projects.contains(&project) {
                        self.touches.projects.push(project);
                    }
                }
                None => self.problem(path, "is a project id, as `projects` lists it"),
            }
        }
        self.not_a_list(map, "touches", "projects");
        for (i, item) in list(map.get("sites")).iter().enumerate() {
            let path = format!("touches.sites[{i}]");
            match item.as_i64().filter(|n| *n >= 1).map(SiteId) {
                Some(site) => {
                    if let Some(ctx) = self.ctx
                        && !ctx.sites.contains(&site)
                    {
                        self.problem(path, format!("site {} is not a Forge website", site.0));
                    } else if !self.touches.sites.contains(&site) {
                        self.touches.sites.push(site);
                    }
                }
                None => self.problem(path, "is a site id, as `seo.sites` lists it"),
            }
        }
        self.not_a_list(map, "touches", "sites");
        if let Some(servers) = map.get("servers").filter(|v| !v.is_null()) {
            if let Value::Object(servers) = servers {
                for (name, spec) in servers {
                    let path = format!(
                        "touches.servers.{}",
                        name.chars().take(48).collect::<String>()
                    );
                    if WorkflowSlug::try_from(name.as_str()).is_err() {
                        self.problem(&path, "a server name matches [a-z0-9-]{1,48}");
                        continue;
                    }
                    let Some(fields) = self.map(spec, &path, &["ssh", "url"]) else {
                        continue;
                    };
                    let ssh = self.line(fields, &path, "ssh", false, 128);
                    let url = self.line(fields, &path, "url", false, 200);
                    if let Some(ssh) = &ssh
                        && !ssh_target_ok(ssh)
                    {
                        self.problem(
                            join(&path, "ssh"),
                            "is user@host with only letters, digits, . _ @ - and never starts with -",
                        );
                    }
                    let origin = url.as_deref().and_then(origin_of);
                    if url.is_some() && origin.is_none() {
                        self.problem(
                            join(&path, "url"),
                            "is an http(s) origin like https://example.com",
                        );
                    }
                    if ssh.is_none() && url.is_none() {
                        self.problem(&path, "needs ssh, url or both");
                    }
                    self.touches.servers.push(ServerTouch {
                        name: name.clone(),
                        ssh,
                        url: origin,
                    });
                }
            } else {
                self.problem(
                    "touches.servers",
                    "is a mapping of server name to {ssh, url}",
                );
            }
        }
        for (i, item) in list(map.get("vault")).iter().enumerate() {
            let path = format!("touches.vault[{i}]");
            match item.as_str().map(VaultName::try_from) {
                Some(Ok(name)) => {
                    if !self.touches.vault.contains(&name) {
                        self.touches.vault.push(name);
                    }
                }
                Some(Err(err)) => self.problem(path, err.to_string()),
                None => self.problem(path, "is a Vault secret name"),
            }
        }
        self.not_a_list(map, "touches", "vault");
    }

    fn not_a_list(&mut self, map: &Map<String, Value>, path: &str, key: &str) {
        if let Some(value) = map.get(key)
            && !matches!(value, Value::Array(_) | Value::Null)
        {
            self.problem(
                join(path, key),
                format!("is {}; expected a list", kind_of(value)),
            );
        }
    }

    fn triggers(&mut self, value: Option<&Value>) -> Vec<Trigger> {
        let Some(value) = value.filter(|v| !v.is_null()) else {
            return vec![Trigger::Manual];
        };
        let Value::Array(items) = value else {
            self.problem("triggers", "is a list like [manual, {git: {tag: \"v*\"}}]");
            return vec![Trigger::Manual];
        };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let path = format!("triggers[{i}]");
            match item {
                Value::String(word) if word == "manual" => out.push(Trigger::Manual),
                Value::String(word) if word == "webhook" => out.push(Trigger::Webhook),
                Value::Object(map) if map.len() == 1 => {
                    if let Some(trigger) = self.trigger(map, &path) {
                        out.push(trigger);
                    }
                }
                _ => self.problem(
                    path,
                    "is manual, webhook, or one of {schedule: …}, {git: …}, {seo: …}",
                ),
            }
        }
        if out.is_empty() && self.problems.is_empty() {
            out.push(Trigger::Manual);
        }
        out
    }

    fn trigger(&mut self, map: &Map<String, Value>, path: &str) -> Option<Trigger> {
        let (key, value) = map.iter().next()?;
        let here = join(path, key);
        match key.as_str() {
            "schedule" => {
                let fields = self.map(value, &here, &["every", "at", "days"])?;
                let every = fields.get("every").filter(|v| !v.is_null());
                let at = fields.get("at").filter(|v| !v.is_null());
                match (every, at) {
                    (Some(_), None) => {
                        if fields.contains_key("days") {
                            self.problem(join(&here, "days"), "goes with at, not every");
                        }
                        let every = self.duration(fields, &here, "every", EVERY_MIN, EVERY_MAX);
                        if every < EVERY_MIN {
                            self.problem(join(&here, "every"), "is at least 5m");
                        }
                        Some(Trigger::Schedule(Schedule {
                            every: Some(every),
                            at: None,
                            days: Schedule::EVERY_DAY,
                        }))
                    }
                    (None, Some(_)) => {
                        let text = self.line(fields, &here, "at", true, 5)?;
                        let Some(at) = clock(&text) else {
                            self.problem(join(&here, "at"), "is a local time like \"09:30\"");
                            return None;
                        };
                        let days = self.days(fields.get("days"), &join(&here, "days"));
                        Some(Trigger::Schedule(Schedule {
                            every: None,
                            at: Some(at),
                            days,
                        }))
                    }
                    _ => {
                        self.problem(&here, "has either every: 30m or at: \"09:30\"");
                        None
                    }
                }
            }
            "git" => {
                let fields = self.map(value, &here, &["branch", "tag"])?;
                match (fields.get("branch"), fields.get("tag")) {
                    (Some(_), None) => {
                        let branch = self.line(fields, &here, "branch", true, 200)?;
                        if !ref_ok(&branch) || branch.contains('*') {
                            self.problem(join(&here, "branch"), "is a branch name like main");
                            return None;
                        }
                        Some(Trigger::GitBranch(branch))
                    }
                    (None, Some(_)) => {
                        let tag = self.line(fields, &here, "tag", true, 200)?;
                        if !ref_ok(&tag.replace('*', "x")) {
                            self.problem(
                                join(&here, "tag"),
                                "is a tag pattern like \"v*\" (* is the only wildcard)",
                            );
                            return None;
                        }
                        Some(Trigger::GitTag(tag))
                    }
                    _ => {
                        self.problem(&here, "has either branch: main or tag: \"v*\"");
                        None
                    }
                }
            }
            "seo" => {
                let fields = self.map(value, &here, &["site", "on", "min_errors"])?;
                let site = self.site(fields, &here)?;
                match fields.get("on").and_then(Value::as_str) {
                    Some("audit_finished") | None => {}
                    Some(_) => self.problem(
                        join(&here, "on"),
                        "is audit_finished; a rank-drop trigger needs a source and is not in this Forge yet",
                    ),
                }
                let min_errors = self.uint(fields, &here, "min_errors", u64::from(u32::MAX));
                Some(Trigger::Seo {
                    site,
                    min_errors: min_errors.and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
                })
            }
            _ => {
                self.problem(
                    path,
                    "is manual, webhook, or one of {schedule: …}, {git: …}, {seo: …}",
                );
                None
            }
        }
    }

    fn days(&mut self, value: Option<&Value>, path: &str) -> u8 {
        let Some(value) = value.filter(|v| !v.is_null()) else {
            return Schedule::EVERY_DAY;
        };
        let Value::Array(items) = value else {
            self.problem(path, "is a list like [mon, tue, wed, thu, fri]");
            return Schedule::EVERY_DAY;
        };
        let mut days = 0u8;
        for (i, item) in items.iter().enumerate() {
            match item.as_str().and_then(day_bit) {
                Some(bit) => days |= bit,
                None => self.problem(
                    format!("{path}[{i}]"),
                    "is one of mon, tue, wed, thu, fri, sat, sun",
                ),
            }
        }
        if days == 0 {
            self.problem(path, "names at least one day");
            return Schedule::EVERY_DAY;
        }
        days
    }

    fn site(&mut self, fields: &Map<String, Value>, path: &str) -> Option<SiteId> {
        let here = join(path, "site");
        let Some(site) = fields
            .get("site")
            .and_then(Value::as_i64)
            .filter(|n| *n >= 1)
            .map(SiteId)
        else {
            self.problem(here, "is a site id, as `seo.sites` lists it");
            return None;
        };
        if !self.touches.sites.contains(&site) {
            self.problem(here, format!("site {} is not in touches.sites", site.0));
            return None;
        }
        Some(site)
    }

    fn server(&mut self, name: Option<String>, path: &str, need_ssh: bool) -> Option<String> {
        let name = name?;
        let found = self
            .touches
            .servers
            .iter()
            .find(|server| server.name == name);
        let why = match found {
            None => Some(format!("\"{name}\" is not in touches.servers")),
            Some(server) if need_ssh && server.ssh.is_none() => Some(format!(
                "server \"{name}\" in touches.servers has no ssh target"
            )),
            Some(server) if !need_ssh && server.url.is_none() => {
                Some(format!("server \"{name}\" in touches.servers has no url"))
            }
            Some(_) => None,
        };
        match why {
            Some(why) => {
                self.problem(path, why);
                None
            }
            None => Some(name),
        }
    }

    fn steps(
        &mut self,
        value: Option<&Value>,
        path: &str,
        in_rollback: bool,
        ids: &mut BTreeSet<String>,
    ) -> Vec<Step> {
        let Some(value) = value.filter(|v| !v.is_null()) else {
            self.problem(path, "is required: a list of 1 to 30 steps");
            return Vec::new();
        };
        let Value::Array(items) = value else {
            self.problem(
                path,
                format!("is {}; expected a list of steps", kind_of(value)),
            );
            return Vec::new();
        };
        if items.is_empty() || items.len() > STEPS_MAX {
            self.problem(path, format!("holds 1 to {STEPS_MAX} steps"));
        }
        let mut out = Vec::new();
        for (i, item) in items.iter().take(STEPS_MAX).enumerate() {
            let here = format!("{path}[{i}]");
            if let Some(step) = self.step(item, &here, in_rollback, ids) {
                out.push(step);
            }
        }
        out
    }

    fn step(
        &mut self,
        value: &Value,
        path: &str,
        in_rollback: bool,
        ids: &mut BTreeSet<String>,
    ) -> Option<Step> {
        let Value::Object(map) = value else {
            self.problem(
                path,
                format!("is {}; expected a step mapping", kind_of(value)),
            );
            return None;
        };
        let kinds: Vec<&str> = KINDS
            .iter()
            .copied()
            .filter(|kind| map.contains_key(*kind))
            .collect();
        let [kind] = kinds[..] else {
            self.problem(path, format!("has exactly one of {}", KINDS.join(", ")));
            return None;
        };
        let extra: &[&str] = match kind {
            "run" | "shell" => &["cwd", "class"],
            "do" => &["input"],
            "agent" => &["mode", "engine", "model", "effort"],
            "deploy" => &["health"],
            _ => &[],
        };
        let allowed: Vec<&str> = COMMON
            .iter()
            .chain([kind].iter())
            .chain(extra)
            .copied()
            .collect();
        self.map(value, path, &allowed)?;
        let id_text = self.line(map, path, "id", true, 48);
        let id = id_text.and_then(|text| match StepId::try_from(text.as_str()) {
            Ok(id) => Some(id),
            Err(err) => {
                self.problem(join(path, "id"), err.to_string());
                None
            }
        });
        if let Some(id) = &id
            && !ids.insert(id.as_str().to_owned())
        {
            self.problem(
                join(path, "id"),
                format!("\"{id}\" is used by another step"),
            );
        }
        let goes_back = kind == "git" && map.get("git").and_then(|git| git.get("back")).is_some();
        if in_rollback && !matches!(kind, "run" | "shell" | "deploy" | "do") && !goes_back {
            self.problem(
                join(path, kind),
                "a rollback step is a script, deploy or do step, or git back",
            );
        }
        let name = self.line(map, path, "name", false, NAME_MAX);
        let what = self.line(map, path, "what", false, 120);
        let (default_timeout, max_timeout) = if kind == "gate" {
            (GATE_TIMEOUT, GATE_TIMEOUT_MAX)
        } else {
            (STEP_TIMEOUT, STEP_TIMEOUT_MAX)
        };
        let timeout = self.duration(map, path, "timeout", default_timeout, max_timeout);
        let env = self.env(map.get("env"), &join(path, "env"));
        let (body, class) = self.body(kind, map, path)?;
        let id = id?;
        let what = what.unwrap_or_else(|| describe(&body));
        Some(Step {
            name: name.unwrap_or_else(|| id.as_str().to_owned()),
            id,
            what,
            class,
            timeout,
            env,
            body,
        })
    }

    fn env(&mut self, value: Option<&Value>, path: &str) -> Vec<(String, EnvSource)> {
        let mut out = Vec::new();
        let Some(value) = value.filter(|v| !v.is_null()) else {
            return out;
        };
        let Value::Object(map) = value else {
            self.problem(path, "is a mapping of NAME to text or {vault: <name>}");
            return out;
        };
        for (name, source) in map {
            let here = join(path, &name.chars().take(64).collect::<String>());
            if !env_name_ok(name) {
                self.problem(
                    &here,
                    "an env name matches [A-Z_][A-Z0-9_]{0,63} and never starts with FORGE_",
                );
                continue;
            }
            match source {
                Value::String(text) => {
                    if names_a_secret(name) {
                        self.problem(
                            &here,
                            "names a secret; take the value from the Vault: {vault: <name>}",
                        );
                    } else {
                        out.push((name.clone(), EnvSource::Plain(text.clone())));
                    }
                }
                Value::Number(n) => out.push((name.clone(), EnvSource::Plain(n.to_string()))),
                Value::Bool(b) => out.push((name.clone(), EnvSource::Plain(b.to_string()))),
                Value::Object(_) => {
                    let Some(fields) = self.map(source, &here, &["vault"]) else {
                        continue;
                    };
                    let Some(text) = self.line(fields, &here, "vault", true, 64) else {
                        continue;
                    };
                    match VaultName::try_from(text.as_str()) {
                        Ok(vault) if self.touches.vault.contains(&vault) => {
                            out.push((name.clone(), EnvSource::Vault(vault)));
                        }
                        Ok(vault) => self.problem(
                            join(&here, "vault"),
                            format!("\"{}\" is not in touches.vault", vault.as_str()),
                        ),
                        Err(err) => self.problem(join(&here, "vault"), err.to_string()),
                    }
                }
                Value::Null | Value::Array(_) => {
                    self.problem(&here, "is text or {vault: <name>}");
                }
            }
        }
        out
    }

    fn cmd(&mut self, map: &Map<String, Value>, path: &str) -> Option<Cmd> {
        if let Some(run) = map.get("run") {
            let here = join(path, "run");
            let Value::Array(items) = run else {
                self.problem(here, "is a list like [cargo, test]");
                return None;
            };
            let mut argv = Vec::new();
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::String(text) if !text.is_empty() => argv.push(text.clone()),
                    Value::Number(n) => argv.push(n.to_string()),
                    _ => self.problem(format!("{here}[{i}]"), "is one argument as text"),
                }
            }
            if argv.is_empty() {
                self.problem(here, "names a program");
                return None;
            }
            return Some(Cmd::Argv(argv));
        }
        let shell = self.text(map, path, "shell", true, 4_000)?;
        Some(Cmd::Shell(shell))
    }

    fn cwd(&mut self, map: &Map<String, Value>, path: &str) -> Option<String> {
        let cwd = self.line(map, path, "cwd", false, 200)?;
        if relative_ok(&cwd) {
            Some(cwd)
        } else {
            self.problem(
                join(path, "cwd"),
                "is a folder inside the project, like web/app (never .. or an absolute path)",
            );
            None
        }
    }

    fn body(
        &mut self,
        kind: &str,
        map: &Map<String, Value>,
        path: &str,
    ) -> Option<(StepBody, Class)> {
        let here = join(path, kind);
        match kind {
            "run" | "shell" => {
                let cmd = self.cmd(map, path)?;
                let cwd = self.cwd(map, path);
                let class = match map.get("class").and_then(Value::as_str) {
                    None => Class::Write,
                    Some("write") => Class::Write,
                    Some("external") => Class::External,
                    Some("destructive") => Class::Destructive,
                    Some(_) => {
                        self.problem(join(path, "class"), "is write, external or destructive");
                        Class::Write
                    }
                };
                Some((StepBody::Script { cmd, cwd }, class))
            }
            "do" => self.do_step(map, path),
            "agent" => {
                let prompt = self.text(map, path, "agent", true, PROMPT_MAX)?;
                let mode = match map.get("mode") {
                    None | Some(Value::Null) => AgentMode::Plan,
                    Some(value) => match serde_json::from_value::<AgentMode>(value.clone()) {
                        Ok(mode) => mode,
                        Err(_) => {
                            self.problem(join(path, "mode"), "is plan, ask or build");
                            AgentMode::Plan
                        }
                    },
                };
                let engine = match map.get("engine") {
                    None | Some(Value::Null) => None,
                    Some(value) => match serde_json::from_value::<EngineKind>(value.clone()) {
                        Ok(engine) => Some(engine),
                        Err(_) => {
                            self.problem(
                                join(path, "engine"),
                                "is an engine id, as `engines` lists it",
                            );
                            None
                        }
                    },
                };
                let model = self.line(map, path, "model", false, 80).and_then(|text| {
                    ModelId::try_from(text.as_str()).ok().or_else(|| {
                        self.problem(join(path, "model"), "is a model id, as `engines` lists it");
                        None
                    })
                });
                let effort = self.line(map, path, "effort", false, 40).and_then(|text| {
                    EffortLevel::try_from(text.as_str()).ok().or_else(|| {
                        self.problem(join(path, "effort"), "is an effort level like high");
                        None
                    })
                });
                Some((
                    StepBody::Agent {
                        prompt,
                        mode,
                        engine,
                        model,
                        effort,
                    },
                    Class::Write,
                ))
            }
            "gate" => {
                let message = self.text(map, path, "gate", true, MESSAGE_MAX)?;
                Some((StepBody::Gate { message }, Class::Read))
            }
            "git" => {
                const OPS: [&str; 5] = ["merge", "tag", "push", "branch", "back"];
                let fields = self.map(map.get("git")?, &here, &OPS)?;
                if fields.len() != 1 {
                    self.problem(&here, "has exactly one of merge, tag, push, branch, back");
                    return None;
                }
                if let Some(back) = fields.get("back") {
                    if back.as_bool() != Some(true) {
                        self.problem(join(&here, "back"), "is true");
                        return None;
                    }
                    return Some((StepBody::Git(GitOp::Back), Class::Write));
                }
                if let Some(branch) = fields.get("branch") {
                    let at = join(&here, "branch");
                    let branch = self.map(branch, &at, &["name", "from"])?;
                    let name = self.git_ref(branch, &at, "name")?;
                    let from = self.git_ref(branch, &at, "from")?;
                    if name == from {
                        self.problem(join(&at, "name"), "is not the branch it starts from");
                        return None;
                    }
                    return Some((StepBody::Git(GitOp::Branch { name, from }), Class::Write));
                }
                if let Some(merge) = fields.get("merge") {
                    let at = join(&here, "merge");
                    let merge = self.map(merge, &at, &["from", "into"])?;
                    let from = self.git_ref(merge, &at, "from")?;
                    let into = self.git_ref(merge, &at, "into")?;
                    return Some((StepBody::Git(GitOp::Merge { from, into }), Class::Write));
                }
                if fields.contains_key("tag") {
                    let name = self.git_ref(fields, &here, "tag")?;
                    return Some((StepBody::Git(GitOp::Tag { name }), Class::Write));
                }
                let at = join(&here, "push");
                let push = self.map(fields.get("push")?, &at, &["remote", "refs"])?;
                let remote = self.git_ref(push, &at, "remote")?;
                let mut refs = Vec::new();
                for (i, item) in list(push.get("refs")).iter().enumerate() {
                    match item.as_str().filter(|text| ref_ok(text)) {
                        Some(text) => refs.push(text.to_owned()),
                        None => self.problem(format!("{at}.refs[{i}]"), "is a branch or tag name"),
                    }
                }
                if refs.is_empty() {
                    self.problem(join(&at, "refs"), "names at least one branch or tag");
                    return None;
                }
                Some((StepBody::Git(GitOp::Push { remote, refs }), Class::External))
            }
            "deploy" => {
                let fields =
                    self.map(map.get("deploy")?, &here, &["run", "shell", "cwd", "ssh"])?;
                let how = if let Some(ssh) = fields.get("ssh") {
                    if fields.contains_key("run") || fields.contains_key("shell") {
                        self.problem(&here, "has either ssh or run/shell, not both");
                    }
                    let at = join(&here, "ssh");
                    let ssh = self.map(ssh, &at, &["server", "command"])?;
                    let server = self.line(ssh, &at, "server", true, 48);
                    let server = self.server(server, &join(&at, "server"), true);
                    let command = self.text(ssh, &at, "command", true, 4_000);
                    DeployHow::Ssh {
                        server: server?,
                        command: command?,
                    }
                } else {
                    let cmd = self.cmd(fields, &here)?;
                    let cwd = self.cwd(fields, &here);
                    DeployHow::Command { cmd, cwd }
                };
                let health = match map.get("health").filter(|v| !v.is_null()) {
                    None => None,
                    Some(value) => self.health(value, &join(path, "health")),
                };
                Some((StepBody::Deploy { how, health }, Class::External))
            }
            "browser" => {
                let fields = self.map(
                    map.get("browser")?,
                    &here,
                    &["server", "pages", "contains", "console_errors"],
                )?;
                let server = self.line(fields, &here, "server", true, 48);
                let server = self.server(server, &join(&here, "server"), false);
                let mut pages = Vec::new();
                for (i, item) in list(fields.get("pages")).iter().enumerate() {
                    match item.as_str().filter(|p| page_ok(p)) {
                        Some(page) => pages.push(page.to_owned()),
                        None => self.problem(format!("{here}.pages[{i}]"), "is a path like /blog"),
                    }
                }
                if pages.is_empty() || pages.len() > PAGES_MAX {
                    self.problem(
                        join(&here, "pages"),
                        format!("lists 1 to {PAGES_MAX} paths like /blog"),
                    );
                }
                let mut contains = Vec::new();
                if let Some(value) = fields.get("contains").filter(|v| !v.is_null()) {
                    match value {
                        Value::Object(map) => {
                            for (page, text) in map {
                                let at = format!(
                                    "{here}.contains.{}",
                                    page.chars().take(60).collect::<String>()
                                );
                                match text.as_str() {
                                    Some(text) if page_ok(page) && !text.is_empty() => {
                                        contains.push((page.clone(), text.to_owned()));
                                    }
                                    _ => self.problem(
                                        at,
                                        "maps a path like /blog to the text it must show",
                                    ),
                                }
                            }
                        }
                        _ => self.problem(
                            join(&here, "contains"),
                            "maps a path like /blog to the text it must show",
                        ),
                    }
                }
                let console_errors = self
                    .uint(fields, &here, "console_errors", 1_000)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                Some((
                    StepBody::Browser {
                        server: server?,
                        pages,
                        contains,
                        console_errors,
                    },
                    Class::Read,
                ))
            }
            "seo" => {
                let fields = self.map(
                    map.get("seo")?,
                    &here,
                    &["site", "max_errors", "ping", "index_ping"],
                )?;
                if fields.contains_key("ping") || fields.contains_key("index_ping") {
                    self.problem(&here, INDEX_PING_WHY);
                    return None;
                }
                let site = self.site(fields, &here)?;
                let max_errors = self
                    .uint(fields, &here, "max_errors", u64::from(u32::MAX))
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                Some((StepBody::SeoAudit { site, max_errors }, Class::Write))
            }
            _ => None,
        }
    }

    fn git_ref(&mut self, map: &Map<String, Value>, path: &str, key: &str) -> Option<String> {
        let text = self.line(map, path, key, true, 200)?;
        if ref_ok(&text) {
            Some(text)
        } else {
            self.problem(
                join(path, key),
                "is a git name with letters, digits, . _ - / (never starting with -)",
            );
            None
        }
    }

    fn health(&mut self, value: &Value, path: &str) -> Option<Health> {
        let fields = self.map(value, path, &["server", "path", "status", "timeout"])?;
        let server = self.line(fields, path, "server", true, 48);
        let server = self.server(server, &join(path, "server"), false);
        let page = self
            .line(fields, path, "path", false, 200)
            .unwrap_or_else(|| "/".to_owned());
        if !page_ok(&page) {
            self.problem(join(path, "path"), "is a path like /health");
        }
        let status = match self.uint(fields, path, "status", 599) {
            None => 200,
            Some(n) if n >= 100 => u16::try_from(n).unwrap_or(200),
            Some(_) => {
                self.problem(join(path, "status"), "is an HTTP status from 100 to 599");
                200
            }
        };
        let timeout = self.duration(fields, path, "timeout", HEALTH_TIMEOUT, HEALTH_TIMEOUT_MAX);
        Some(Health {
            server: server?,
            path: page,
            status,
            timeout,
        })
    }

    fn do_step(&mut self, map: &Map<String, Value>, path: &str) -> Option<(StepBody, Class)> {
        let here = join(path, "do");
        let action = self.line(map, path, "do", true, 80)?;
        if action == INDEX_PING {
            self.problem(here, INDEX_PING_WHY);
            return None;
        }
        let Ok(spec) = catalogue().action(&action) else {
            self.problem(
                here,
                format!("no action \"{action}\"; forge_find() lists the catalogue actions"),
            );
            return None;
        };
        if spec.class == Class::Admin
            || spec.person.is_some()
            || spec.scope == Scope::Session
            || NEVER_FEATURES.contains(&spec.feature)
        {
            self.problem(
                here,
                format!(
                    "a workflow step never runs `{action}`: it is for people, for sessions, or changes workflows, settings or permissions"
                ),
            );
            return None;
        }
        let input = match map.get("input") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(value @ Value::Object(_)) => value.clone(),
            Some(other) => {
                self.problem(
                    join(path, "input"),
                    format!("is {}; expected a mapping", kind_of(other)),
                );
                return None;
            }
        };
        if let Err(err) = validate_act(spec, &input) {
            self.problem(join(path, "input"), err.message);
            return None;
        }
        if let Some(project) = input.get("project").and_then(Value::as_i64).map(ProjectId) {
            let own = self.ctx.map(|ctx| ctx.own);
            if Some(project) != own && !self.touches.projects.contains(&project) {
                self.problem(
                    join(path, "input.project"),
                    format!("project {} is not in touches.projects", project.0),
                );
            }
        }
        if let Some(site) = input.get("site").and_then(Value::as_i64).map(SiteId)
            && !self.touches.sites.contains(&site)
        {
            self.problem(
                join(path, "input.site"),
                format!("site {} is not in touches.sites", site.0),
            );
        }
        Some((StepBody::Do { action, input }, spec.class))
    }

    fn rollback(
        &mut self,
        value: Option<&Value>,
        steps: &[Step],
        ids: &mut BTreeSet<String>,
    ) -> Option<Rollback> {
        let value = value.filter(|v| !v.is_null())?;
        let map = self.map(value, "rollback", &["after", "steps"])?;
        let after = self.line(map, "rollback", "after", true, 48);
        let rollback_steps = self.steps(map.get("steps"), "rollback.steps", true, ids);
        let after = after?;
        let Some(after) = steps.iter().find(|step| step.id.as_str() == after) else {
            self.problem(
                "rollback.after",
                format!("\"{after}\" is not one of the main steps"),
            );
            return None;
        };
        Some(Rollback {
            after: after.id.clone(),
            steps: rollback_steps,
        })
    }

    fn gates(&mut self, steps: &[Step], rollback: Option<&Rollback>) {
        let gate_at = |before: usize| {
            steps[..before.min(steps.len())]
                .iter()
                .any(|step| matches!(step.body, StepBody::Gate { .. }))
        };
        let mark =
            rollback.and_then(|rollback| steps.iter().position(|step| step.id == rollback.after));
        for (i, step) in steps.iter().enumerate() {
            let here = format!("steps[{i}].{}", key_of(&step.body));
            if step.body.needs_earlier_gate() {
                if !gate_at(i) {
                    self.problem(
                        here,
                        "a deploy or git push needs a gate earlier in the run, so a person approves it first",
                    );
                }
            } else if step.class >= Class::External
                && !gate_at(i)
                && !mark.is_some_and(|mark| mark <= i)
            {
                self.problem(
                    here,
                    "an external or destructive step needs a gate before it or a rollback rule covering it",
                );
            }
        }
        if let (Some(rollback), Some(mark)) = (rollback, mark) {
            for (i, step) in rollback.steps.iter().enumerate() {
                if step.body.needs_earlier_gate() && !gate_at(mark) {
                    self.problem(
                        format!("rollback.steps[{i}].{}", key_of(&step.body)),
                        "a rollback deploy needs a gate before the rollback.after step",
                    );
                }
            }
        }
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn list(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn clock(text: &str) -> Option<(u8, u8)> {
    let (hour, minute) = text.split_once(':')?;
    if hour.len() != 2 || minute.len() != 2 {
        return None;
    }
    let hour: u8 = hour.parse().ok()?;
    let minute: u8 = minute.parse().ok()?;
    (hour < 24 && minute < 60).then_some((hour, minute))
}

fn page_ok(page: &str) -> bool {
    page.starts_with('/')
        && page.len() <= 200
        && !page.starts_with("//")
        && !page.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn env_name_ok(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64
        && !name.starts_with("FORGE_")
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn key_of(body: &StepBody) -> &'static str {
    match body {
        StepBody::Script {
            cmd: Cmd::Argv(_), ..
        } => "run",
        StepBody::Script {
            cmd: Cmd::Shell(_), ..
        } => "shell",
        StepBody::Do { .. } => "do",
        StepBody::Agent { .. } => "agent",
        StepBody::Gate { .. } => "gate",
        StepBody::Git(GitOp::Merge { .. }) => "git.merge",
        StepBody::Git(GitOp::Tag { .. }) => "git.tag",
        StepBody::Git(GitOp::Push { .. }) => "git.push",
        StepBody::Git(GitOp::Branch { .. }) => "git.branch",
        StepBody::Git(GitOp::Back) => "git.back",
        StepBody::Deploy { .. } => "deploy",
        StepBody::Browser { .. } => "browser",
        StepBody::SeoAudit { .. } => "seo",
    }
}

fn show_cmd(cmd: &Cmd) -> String {
    match cmd {
        Cmd::Argv(argv) => argv.join(" "),
        Cmd::Shell(text) => text.clone(),
    }
}

pub fn show_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs.is_multiple_of(86_400) {
        format!("{}d", secs / 86_400)
    } else if secs.is_multiple_of(3_600) {
        format!("{}h", secs / 3_600)
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

pub fn describe(body: &StepBody) -> String {
    match body {
        StepBody::Script { cmd, .. } => format!("runs `{}`", cut(&show_cmd(cmd), 60)),
        StepBody::Do { action, .. } => format!("runs {action}"),
        StepBody::Agent { prompt, .. } => cut(prompt, 80),
        StepBody::Gate { message } => cut(message, 80),
        StepBody::Git(GitOp::Merge { from, into }) => format!("merges {from} into {into}"),
        StepBody::Git(GitOp::Tag { name }) => format!("tags {name}"),
        StepBody::Git(GitOp::Branch { name, from }) => {
            format!("starts the branch {name} from {from}")
        }
        StepBody::Git(GitOp::Back) => "goes back to the branch the run started on".to_owned(),
        StepBody::Git(GitOp::Push { remote, refs }) => {
            format!("pushes {} to {remote}", refs.join(", "))
        }
        StepBody::Deploy {
            how: DeployHow::Ssh { server, .. },
            ..
        } => format!("deploys over ssh to {server}"),
        StepBody::Deploy {
            how: DeployHow::Command { cmd, .. },
            ..
        } => format!("deploys with `{}`", cut(&show_cmd(cmd), 60)),
        StepBody::Browser { server, pages, .. } => {
            format!(
                "checks {} page{} on {server}",
                pages.len(),
                if pages.len() == 1 { "" } else { "s" }
            )
        }
        StepBody::SeoAudit { site, max_errors } => {
            format!("audits site {} · fails above {max_errors} errors", site.0)
        }
    }
}
