use forge_core::agent::AgentMode;
use forge_core::surface::Class;
use yaml_serde::{Mapping, Value};

use crate::model::{Cmd, DeployHow, EnvSource, GitOp, Step, StepBody, Trigger, Workflow};
use crate::schedule::DAY_NAMES;
use crate::validate::{
    GATE_TIMEOUT, HEALTH_TIMEOUT, STEP_TIMEOUT, describe, parse_duration, show_duration,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub name: String,
    pub triggers: Vec<TriggerDoc>,
    pub inputs: Vec<InputDoc>,
    pub touches: TouchesDoc,
    pub steps: Vec<StepDoc>,
    pub rollback: Option<RollbackDoc>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TriggerDoc {
    Manual,
    Webhook,
    Every { every: String },
    At { at: String, days: Vec<String> },
    Branch { branch: String },
    Tag { tag: String },
    Seo { site: String, min_errors: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputDoc {
    pub name: String,
    pub required: bool,
    pub default: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TouchesDoc {
    pub projects: Vec<String>,
    pub sites: Vec<String>,
    pub servers: Vec<ServerDoc>,
    pub vault: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerDoc {
    pub name: String,
    pub ssh: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RollbackDoc {
    pub after: String,
    pub steps: Vec<StepDoc>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StepDoc {
    pub id: String,
    pub name: String,
    pub what: String,
    pub timeout: String,
    pub env: Vec<EnvDoc>,
    pub body: BodyDoc,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnvDoc {
    pub name: String,
    pub value: String,
    pub vault: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CmdDoc {
    Argv(Vec<String>),
    Shell(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum DeployDoc {
    Run { cmd: CmdDoc, cwd: String },
    Ssh { server: String, command: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct HealthDoc {
    pub server: String,
    pub path: String,
    pub status: String,
    pub timeout: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BodyDoc {
    Script {
        cmd: CmdDoc,
        cwd: String,
        class: String,
    },
    Do {
        action: String,
        input: String,
    },
    Agent {
        prompt: String,
        mode: String,
        engine: String,
        model: String,
        effort: String,
    },
    Gate {
        message: String,
    },
    Merge {
        from: String,
        into: String,
    },
    Tag {
        tag: String,
    },
    Push {
        remote: String,
        refs: Vec<String>,
    },
    Branch {
        name: String,
        from: String,
    },
    Back,
    Deploy {
        how: DeployDoc,
        health: Option<HealthDoc>,
    },
    Browser {
        server: String,
        pages: Vec<String>,
        contains: Vec<(String, String)>,
        console_errors: String,
    },
    Seo {
        site: String,
        max_errors: String,
    },
}

pub const KIND_KEYS: [&str; 9] = [
    "run", "shell", "do", "agent", "gate", "git", "deploy", "browser", "seo",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    pub comments: bool,
    pub keys: Vec<String>,
}

impl Lost {
    pub fn any(&self) -> bool {
        self.comments || !self.keys.is_empty()
    }

    pub fn words(&self) -> String {
        let mut parts = Vec::new();
        if self.comments {
            parts.push("comments".to_owned());
        }
        if !self.keys.is_empty() {
            let shown: Vec<&str> = self.keys.iter().take(4).map(String::as_str).collect();
            let more = if self.keys.len() > shown.len() {
                " and more"
            } else {
                ""
            };
            parts.push(format!(
                "keys Forge does not know ({}{more})",
                shown.join(", ")
            ));
        }
        parts.join(" and ")
    }
}

pub fn has_comments(text: &str) -> bool {
    let mut block: Option<usize> = None;
    let mut quote: Option<char> = None;
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        if let Some(level) = block {
            if line.trim().is_empty() || indent > level {
                continue;
            }
            block = None;
        }
        let mut column = indent;
        let mut rest = line.trim_start();
        while let Some(after) = rest.strip_prefix("- ") {
            column += rest.len() - after.trim_start().len();
            rest = after.trim_start();
        }
        let mut chars = line.chars().peekable();
        let mut previous = ' ';
        let mut node_start = true;
        let mut indicator: Option<char> = None;
        while let Some(ch) = chars.next() {
            match quote {
                Some('"') => {
                    if ch == '\\' {
                        chars.next();
                    } else if ch == '"' {
                        quote = None;
                    }
                }
                Some(_) => {
                    if ch == '\'' && chars.next_if_eq(&'\'').is_none() {
                        quote = None;
                    }
                }
                None => match ch {
                    '#' if previous.is_whitespace() => return true,
                    '"' | '\'' if node_start => quote = Some(ch),
                    '|' | '>' if node_start && previous.is_whitespace() => indicator = Some(ch),
                    ':' if chars.peek().is_none_or(|next| next.is_whitespace()) => {
                        node_start = true;
                    }
                    '[' | '{' | ',' => node_start = true,
                    '-' if node_start && chars.peek().is_none_or(|next| next.is_whitespace()) => {}
                    other if other.is_whitespace() => {}
                    '+' | '-' | '0'..='9' if indicator.is_some() => {}
                    _ => {
                        node_start = false;
                        indicator = None;
                    }
                },
            }
            previous = ch;
        }
        if indicator.is_some() {
            block = Some(column);
        }
    }
    false
}

struct Reader {
    lost: Vec<String>,
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

impl Reader {
    fn lose(&mut self, path: String) {
        if self.lost.len() < 32 && !self.lost.contains(&path) {
            self.lost.push(path);
        }
    }

    fn map<'v>(&mut self, value: &'v Value, path: &str, allowed: &[&str]) -> Option<&'v Mapping> {
        let Value::Mapping(map) = value else {
            if !value.is_null() {
                self.lose(path.to_owned());
            }
            return None;
        };
        for key in map.keys() {
            let name = scalar(key).unwrap_or_default();
            if !allowed.contains(&name.as_str()) {
                let shown: String = name.chars().take(40).collect();
                self.lose(join(path, &shown));
            }
        }
        Some(map)
    }

    fn text(&mut self, map: &Mapping, path: &str, key: &str) -> String {
        let Some(value) = map.get(key) else {
            return String::new();
        };
        scalar(value).unwrap_or_else(|| {
            self.lose(join(path, key));
            String::new()
        })
    }

    fn list(&mut self, map: &Mapping, path: &str, key: &str) -> Vec<String> {
        match map.get(key) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Sequence(items)) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    scalar(item).unwrap_or_else(|| {
                        self.lose(format!("{}[{index}]", join(path, key)));
                        String::new()
                    })
                })
                .collect(),
            Some(_) => {
                self.lose(join(path, key));
                Vec::new()
            }
        }
    }

    fn pairs<'v>(&mut self, map: &'v Mapping, path: &str, key: &str) -> Vec<(String, &'v Value)> {
        match map.get(key) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Mapping(entries)) => entries
                .iter()
                .map(|(name, value)| (scalar(name).unwrap_or_default(), value))
                .collect(),
            Some(_) => {
                self.lose(join(path, key));
                Vec::new()
            }
        }
    }

    fn cmd(&mut self, map: &Mapping, path: &str) -> CmdDoc {
        if map.get("run").is_some() {
            CmdDoc::Argv(self.list(map, path, "run"))
        } else {
            CmdDoc::Shell(self.text(map, path, "shell"))
        }
    }

    fn triggers(&mut self, map: &Mapping) -> Vec<TriggerDoc> {
        let items = match map.get("triggers") {
            None | Some(Value::Null) => return Vec::new(),
            Some(Value::Sequence(items)) => items,
            Some(_) => {
                self.lose("triggers".to_owned());
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let path = format!("triggers[{index}]");
            match item {
                Value::String(word) if word == "manual" => out.push(TriggerDoc::Manual),
                Value::String(word) if word == "webhook" => out.push(TriggerDoc::Webhook),
                _ => match self.trigger(item, &path) {
                    Some(trigger) => out.push(trigger),
                    None => self.lose(path),
                },
            }
        }
        out
    }

    fn trigger(&mut self, item: &Value, path: &str) -> Option<TriggerDoc> {
        let top = self.map(item, path, &["schedule", "git", "seo"])?;
        if let Some(value) = top.get("schedule") {
            let here = join(path, "schedule");
            let fields = self.map(value, &here, &["every", "at", "days"])?;
            return Some(if fields.get("every").is_some() {
                TriggerDoc::Every {
                    every: self.text(fields, &here, "every"),
                }
            } else {
                TriggerDoc::At {
                    at: self.text(fields, &here, "at"),
                    days: self.list(fields, &here, "days"),
                }
            });
        }
        if let Some(value) = top.get("git") {
            let here = join(path, "git");
            let fields = self.map(value, &here, &["branch", "tag"])?;
            return Some(if fields.get("tag").is_some() {
                TriggerDoc::Tag {
                    tag: self.text(fields, &here, "tag"),
                }
            } else {
                TriggerDoc::Branch {
                    branch: self.text(fields, &here, "branch"),
                }
            });
        }
        let value = top.get("seo")?;
        let here = join(path, "seo");
        let fields = self.map(value, &here, &["site", "on", "min_errors"])?;
        Some(TriggerDoc::Seo {
            site: self.text(fields, &here, "site"),
            min_errors: self.text(fields, &here, "min_errors"),
        })
    }

    fn touches(&mut self, map: &Mapping) -> TouchesDoc {
        let Some(value) = map.get("touches") else {
            return TouchesDoc::default();
        };
        let Some(fields) = self.map(value, "touches", &["projects", "sites", "servers", "vault"])
        else {
            return TouchesDoc::default();
        };
        let mut servers = Vec::new();
        for (name, spec) in self.pairs(fields, "touches", "servers") {
            let path = format!("touches.servers.{name}");
            let mut server = ServerDoc {
                name,
                ..ServerDoc::default()
            };
            if let Some(entry) = self.map(spec, &path, &["ssh", "url"]) {
                server.ssh = self.text(entry, &path, "ssh");
                server.url = self.text(entry, &path, "url");
            }
            servers.push(server);
        }
        TouchesDoc {
            projects: self.list(fields, "touches", "projects"),
            sites: self.list(fields, "touches", "sites"),
            servers,
            vault: self.list(fields, "touches", "vault"),
        }
    }

    fn inputs(&mut self, map: &Mapping) -> Vec<InputDoc> {
        let mut out = Vec::new();
        for (name, spec) in self.pairs(map, "", "inputs") {
            let path = format!("inputs.{name}");
            let mut input = InputDoc {
                name,
                ..InputDoc::default()
            };
            if let Some(fields) = self.map(spec, &path, &["required", "default"]) {
                input.required = matches!(fields.get("required"), Some(Value::Bool(true)));
                input.default = self.text(fields, &path, "default");
            }
            out.push(input);
        }
        out
    }

    fn steps(&mut self, value: Option<&Value>, path: &str) -> Result<Vec<StepDoc>, String> {
        let items = match value {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::Sequence(items)) => items,
            Some(_) => return Err(format!("{path} is not a list of steps")),
        };
        items
            .iter()
            .enumerate()
            .map(|(index, item)| self.step(item, &format!("{path}[{index}]")))
            .collect()
    }

    fn step(&mut self, value: &Value, path: &str) -> Result<StepDoc, String> {
        let Value::Mapping(map) = value else {
            return Err(format!("{path} is not a step"));
        };
        let kinds: Vec<&str> = KIND_KEYS
            .iter()
            .copied()
            .filter(|kind| map.get(*kind).is_some())
            .collect();
        let [kind] = kinds[..] else {
            return Err(format!(
                "{path} needs exactly one of {}",
                KIND_KEYS.join(", ")
            ));
        };
        let extra: &[&str] = match kind {
            "run" | "shell" => &["cwd", "class"],
            "do" => &["input"],
            "agent" => &["mode", "engine", "model", "effort"],
            "deploy" => &["health"],
            _ => &[],
        };
        let mut allowed = vec!["id", "name", "what", "timeout", "env", kind];
        allowed.extend_from_slice(extra);
        self.map(value, path, &allowed);
        let body = self.body(kind, map, path)?;
        let mut env = Vec::new();
        for (name, source) in self.pairs(map, path, "env") {
            let here = format!("{path}.env.{name}");
            let entry = match scalar(source) {
                Some(value) => EnvDoc {
                    name,
                    value,
                    vault: false,
                },
                None => {
                    let value = self
                        .map(source, &here, &["vault"])
                        .map(|fields| self.text(fields, &here, "vault"))
                        .unwrap_or_default();
                    EnvDoc {
                        name,
                        value,
                        vault: true,
                    }
                }
            };
            env.push(entry);
        }
        Ok(StepDoc {
            id: self.text(map, path, "id"),
            name: self.text(map, path, "name"),
            what: self.text(map, path, "what"),
            timeout: self.text(map, path, "timeout"),
            env,
            body,
        })
    }

    fn body(&mut self, kind: &str, map: &Mapping, path: &str) -> Result<BodyDoc, String> {
        let here = join(path, kind);
        let null = Value::Null;
        let value = map.get(kind).unwrap_or(&null);
        let shape = || format!("{here} is not written the way the form reads it");
        Ok(match kind {
            "run" | "shell" => BodyDoc::Script {
                cmd: self.cmd(map, path),
                cwd: self.text(map, path, "cwd"),
                class: self.text(map, path, "class"),
            },
            "do" => BodyDoc::Do {
                action: self.text(map, path, "do"),
                input: match map.get("input") {
                    None | Some(Value::Null) => String::new(),
                    Some(input) => yaml_serde::to_string(input)
                        .map(|text| text.trim_end().to_owned())
                        .unwrap_or_default(),
                },
            },
            "agent" => BodyDoc::Agent {
                prompt: self.text(map, path, "agent"),
                mode: self.text(map, path, "mode"),
                engine: self.text(map, path, "engine"),
                model: self.text(map, path, "model"),
                effort: self.text(map, path, "effort"),
            },
            "gate" => BodyDoc::Gate {
                message: self.text(map, path, "gate"),
            },
            "git" => {
                let fields = self
                    .map(value, &here, &["merge", "tag", "push", "branch", "back"])
                    .ok_or_else(shape)?;
                if fields.get("back").is_some() {
                    BodyDoc::Back
                } else if let Some(branch) = fields.get("branch") {
                    let at = join(&here, "branch");
                    let branch = self.map(branch, &at, &["name", "from"]).ok_or_else(shape)?;
                    BodyDoc::Branch {
                        name: self.text(branch, &at, "name"),
                        from: self.text(branch, &at, "from"),
                    }
                } else if let Some(merge) = fields.get("merge") {
                    let at = join(&here, "merge");
                    let merge = self.map(merge, &at, &["from", "into"]).ok_or_else(shape)?;
                    BodyDoc::Merge {
                        from: self.text(merge, &at, "from"),
                        into: self.text(merge, &at, "into"),
                    }
                } else if fields.get("tag").is_some() {
                    BodyDoc::Tag {
                        tag: self.text(fields, &here, "tag"),
                    }
                } else {
                    let at = join(&here, "push");
                    let push = fields
                        .get("push")
                        .and_then(|push| self.map(push, &at, &["remote", "refs"]))
                        .ok_or_else(shape)?;
                    BodyDoc::Push {
                        remote: self.text(push, &at, "remote"),
                        refs: self.list(push, &at, "refs"),
                    }
                }
            }
            "deploy" => {
                let fields = self
                    .map(value, &here, &["run", "shell", "cwd", "ssh"])
                    .ok_or_else(shape)?;
                let how = if let Some(ssh) = fields.get("ssh") {
                    let at = join(&here, "ssh");
                    let ssh = self
                        .map(ssh, &at, &["server", "command"])
                        .ok_or_else(shape)?;
                    DeployDoc::Ssh {
                        server: self.text(ssh, &at, "server"),
                        command: self.text(ssh, &at, "command"),
                    }
                } else {
                    DeployDoc::Run {
                        cmd: self.cmd(fields, &here),
                        cwd: self.text(fields, &here, "cwd"),
                    }
                };
                let at = join(path, "health");
                let health = map
                    .get("health")
                    .and_then(|health| {
                        self.map(health, &at, &["server", "path", "status", "timeout"])
                    })
                    .map(|health| HealthDoc {
                        server: self.text(health, &at, "server"),
                        path: self.text(health, &at, "path"),
                        status: self.text(health, &at, "status"),
                        timeout: self.text(health, &at, "timeout"),
                    });
                BodyDoc::Deploy { how, health }
            }
            "browser" => {
                let fields = self
                    .map(
                        value,
                        &here,
                        &["server", "pages", "contains", "console_errors"],
                    )
                    .ok_or_else(shape)?;
                let mut contains = Vec::new();
                for (page, text) in self.pairs(fields, &here, "contains") {
                    contains.push((page, scalar(text).unwrap_or_default()));
                }
                BodyDoc::Browser {
                    server: self.text(fields, &here, "server"),
                    pages: self.list(fields, &here, "pages"),
                    contains,
                    console_errors: self.text(fields, &here, "console_errors"),
                }
            }
            _ => {
                let fields = self
                    .map(value, &here, &["site", "max_errors"])
                    .ok_or_else(shape)?;
                BodyDoc::Seo {
                    site: self.text(fields, &here, "site"),
                    max_errors: self.text(fields, &here, "max_errors"),
                }
            }
        })
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some(String::new()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        Value::Sequence(_) | Value::Mapping(_) | Value::Tagged(_) => None,
    }
}

fn text_value(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn number_or_text(text: &str) -> Value {
    text.trim()
        .parse::<u64>()
        .map_or_else(|_| text_value(text), |n| Value::Number(n.into()))
}

fn put(map: &mut Mapping, key: &str, value: Value) {
    map.insert(text_value(key), value);
}

fn put_text(map: &mut Mapping, key: &str, text: &str) {
    put(map, key, text_value(text));
}

fn put_filled(map: &mut Mapping, key: &str, text: &str) {
    if !text.is_empty() {
        put_text(map, key, text);
    }
}

fn texts(items: &[String]) -> Value {
    Value::Sequence(items.iter().map(|item| text_value(item)).collect())
}

fn numbers(items: &[String]) -> Value {
    Value::Sequence(items.iter().map(|item| number_or_text(item)).collect())
}

fn one(key: &str, value: Value) -> Value {
    let mut map = Mapping::new();
    put(&mut map, key, value);
    Value::Mapping(map)
}

fn put_cmd(map: &mut Mapping, cmd: &CmdDoc) {
    match cmd {
        CmdDoc::Argv(argv) => put(map, "run", texts(argv)),
        CmdDoc::Shell(text) => put_text(map, "shell", text),
    }
}

fn trigger_value(trigger: &TriggerDoc) -> Value {
    match trigger {
        TriggerDoc::Manual => text_value("manual"),
        TriggerDoc::Webhook => text_value("webhook"),
        TriggerDoc::Every { every } => one("schedule", one("every", text_value(every))),
        TriggerDoc::At { at, days } => {
            let mut map = Mapping::new();
            put_text(&mut map, "at", at);
            if !days.is_empty() {
                put(&mut map, "days", texts(days));
            }
            one("schedule", Value::Mapping(map))
        }
        TriggerDoc::Branch { branch } => one("git", one("branch", text_value(branch))),
        TriggerDoc::Tag { tag } => one("git", one("tag", text_value(tag))),
        TriggerDoc::Seo { site, min_errors } => {
            let mut map = Mapping::new();
            put(&mut map, "site", number_or_text(site));
            put_text(&mut map, "on", "audit_finished");
            if !min_errors.is_empty() {
                put(&mut map, "min_errors", number_or_text(min_errors));
            }
            one("seo", Value::Mapping(map))
        }
    }
}

fn step_value(step: &StepDoc) -> Value {
    let mut map = Mapping::new();
    put_text(&mut map, "id", &step.id);
    put_filled(&mut map, "name", &step.name);
    put_filled(&mut map, "what", &step.what);
    match &step.body {
        BodyDoc::Script { cmd, cwd, class } => {
            put_cmd(&mut map, cmd);
            put_filled(&mut map, "cwd", cwd);
            put_filled(&mut map, "class", class);
        }
        BodyDoc::Do { action, input } => {
            put_text(&mut map, "do", action);
            if !input.trim().is_empty() {
                let value =
                    yaml_serde::from_str::<Value>(input).unwrap_or_else(|_| text_value(input));
                put(&mut map, "input", value);
            }
        }
        BodyDoc::Agent {
            prompt,
            mode,
            engine,
            model,
            effort,
        } => {
            put_text(&mut map, "agent", prompt);
            put_filled(&mut map, "mode", mode);
            put_filled(&mut map, "engine", engine);
            put_filled(&mut map, "model", model);
            put_filled(&mut map, "effort", effort);
        }
        BodyDoc::Gate { message } => put_text(&mut map, "gate", message),
        BodyDoc::Merge { from, into } => {
            let mut merge = Mapping::new();
            put_text(&mut merge, "from", from);
            put_text(&mut merge, "into", into);
            put(&mut map, "git", one("merge", Value::Mapping(merge)));
        }
        BodyDoc::Tag { tag } => put(&mut map, "git", one("tag", text_value(tag))),
        BodyDoc::Branch { name, from } => {
            let mut branch = Mapping::new();
            put_text(&mut branch, "name", name);
            put_text(&mut branch, "from", from);
            put(&mut map, "git", one("branch", Value::Mapping(branch)));
        }
        BodyDoc::Back => put(&mut map, "git", one("back", Value::Bool(true))),
        BodyDoc::Push { remote, refs } => {
            let mut push = Mapping::new();
            put_text(&mut push, "remote", remote);
            put(&mut push, "refs", texts(refs));
            put(&mut map, "git", one("push", Value::Mapping(push)));
        }
        BodyDoc::Deploy { how, health } => {
            let mut deploy = Mapping::new();
            match how {
                DeployDoc::Run { cmd, cwd } => {
                    put_cmd(&mut deploy, cmd);
                    put_filled(&mut deploy, "cwd", cwd);
                }
                DeployDoc::Ssh { server, command } => {
                    let mut ssh = Mapping::new();
                    put_text(&mut ssh, "server", server);
                    put_text(&mut ssh, "command", command);
                    put(&mut deploy, "ssh", Value::Mapping(ssh));
                }
            }
            put(&mut map, "deploy", Value::Mapping(deploy));
            if let Some(health) = health {
                let mut check = Mapping::new();
                put_text(&mut check, "server", &health.server);
                put_filled(&mut check, "path", &health.path);
                if !health.status.is_empty() {
                    put(&mut check, "status", number_or_text(&health.status));
                }
                put_filled(&mut check, "timeout", &health.timeout);
                put(&mut map, "health", Value::Mapping(check));
            }
        }
        BodyDoc::Browser {
            server,
            pages,
            contains,
            console_errors,
        } => {
            let mut browser = Mapping::new();
            put_text(&mut browser, "server", server);
            put(&mut browser, "pages", texts(pages));
            if !contains.is_empty() {
                let mut shown = Mapping::new();
                for (page, text) in contains {
                    put_text(&mut shown, page, text);
                }
                put(&mut browser, "contains", Value::Mapping(shown));
            }
            if !console_errors.is_empty() {
                put(
                    &mut browser,
                    "console_errors",
                    number_or_text(console_errors),
                );
            }
            put(&mut map, "browser", Value::Mapping(browser));
        }
        BodyDoc::Seo { site, max_errors } => {
            let mut seo = Mapping::new();
            put(&mut seo, "site", number_or_text(site));
            if !max_errors.is_empty() {
                put(&mut seo, "max_errors", number_or_text(max_errors));
            }
            put(&mut map, "seo", Value::Mapping(seo));
        }
    }
    put_filled(&mut map, "timeout", &step.timeout);
    if !step.env.is_empty() {
        let mut env = Mapping::new();
        for entry in &step.env {
            let value = if entry.vault {
                one("vault", text_value(&entry.value))
            } else {
                text_value(&entry.value)
            };
            put(&mut env, &entry.name, value);
        }
        put(&mut map, "env", Value::Mapping(env));
    }
    Value::Mapping(map)
}

fn touches_value(touches: &TouchesDoc) -> Option<Value> {
    let mut map = Mapping::new();
    if !touches.projects.is_empty() {
        put(&mut map, "projects", numbers(&touches.projects));
    }
    if !touches.sites.is_empty() {
        put(&mut map, "sites", numbers(&touches.sites));
    }
    if !touches.servers.is_empty() {
        let mut servers = Mapping::new();
        for server in &touches.servers {
            let mut entry = Mapping::new();
            put_filled(&mut entry, "ssh", &server.ssh);
            put_filled(&mut entry, "url", &server.url);
            put(&mut servers, &server.name, Value::Mapping(entry));
        }
        put(&mut map, "servers", Value::Mapping(servers));
    }
    if !touches.vault.is_empty() {
        put(&mut map, "vault", texts(&touches.vault));
    }
    (!map.is_empty()).then_some(Value::Mapping(map))
}

impl Doc {
    pub fn read(text: &str) -> Result<(Doc, Vec<String>), String> {
        let value: Value =
            yaml_serde::from_str(text).map_err(|err| format!("not valid YAML: {err}"))?;
        let mut reader = Reader { lost: Vec::new() };
        let top = reader
            .map(
                &value,
                "",
                &["name", "triggers", "inputs", "touches", "steps", "rollback"],
            )
            .ok_or("the file is not a list of settings")?;
        let name = reader.text(top, "", "name");
        let inputs = reader.inputs(top);
        let touches = reader.touches(top);
        let triggers = reader.triggers(top);
        let steps = reader.steps(top.get("steps"), "steps")?;
        let rollback = match top.get("rollback") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let fields = reader
                    .map(value, "rollback", &["after", "steps"])
                    .ok_or("rollback is not written the way the form reads it")?;
                Some(RollbackDoc {
                    after: reader.text(fields, "rollback", "after"),
                    steps: reader.steps(fields.get("steps"), "rollback.steps")?,
                })
            }
        };
        let doc = Doc {
            name,
            triggers,
            inputs,
            touches,
            steps,
            rollback,
        };
        Ok((doc, reader.lost))
    }

    pub fn to_yaml(&self) -> String {
        let mut top = Mapping::new();
        put_text(&mut top, "name", &self.name);
        if !self.triggers.is_empty() {
            let triggers = self.triggers.iter().map(trigger_value).collect();
            put(&mut top, "triggers", Value::Sequence(triggers));
        }
        if !self.inputs.is_empty() {
            let mut inputs = Mapping::new();
            for input in &self.inputs {
                let mut spec = Mapping::new();
                if input.required {
                    put(&mut spec, "required", Value::Bool(true));
                }
                put_filled(&mut spec, "default", &input.default);
                put(&mut inputs, &input.name, Value::Mapping(spec));
            }
            put(&mut top, "inputs", Value::Mapping(inputs));
        }
        if let Some(touches) = touches_value(&self.touches) {
            put(&mut top, "touches", touches);
        }
        let steps = self.steps.iter().map(step_value).collect();
        put(&mut top, "steps", Value::Sequence(steps));
        if let Some(rollback) = &self.rollback {
            let mut map = Mapping::new();
            put_text(&mut map, "after", &rollback.after);
            let steps = rollback.steps.iter().map(step_value).collect();
            put(&mut map, "steps", Value::Sequence(steps));
            put(&mut top, "rollback", Value::Mapping(map));
        }
        yaml_serde::to_string(&Value::Mapping(top)).unwrap_or_default()
    }

    pub fn from_model(wf: &Workflow) -> Doc {
        Doc {
            name: wf.name.clone(),
            triggers: wf.triggers.iter().map(trigger_of).collect(),
            inputs: wf
                .inputs
                .iter()
                .map(|input| InputDoc {
                    name: input.name.clone(),
                    required: input.required,
                    default: input.default.clone().unwrap_or_default(),
                })
                .collect(),
            touches: TouchesDoc {
                projects: wf
                    .touches
                    .projects
                    .iter()
                    .map(|p| p.0.to_string())
                    .collect(),
                sites: wf.touches.sites.iter().map(|s| s.0.to_string()).collect(),
                servers: wf
                    .touches
                    .servers
                    .iter()
                    .map(|server| ServerDoc {
                        name: server.name.clone(),
                        ssh: server.ssh.clone().unwrap_or_default(),
                        url: server.url.clone().unwrap_or_default(),
                    })
                    .collect(),
                vault: wf
                    .touches
                    .vault
                    .iter()
                    .map(|v| v.as_str().to_owned())
                    .collect(),
            },
            steps: wf.steps.iter().map(step_of).collect(),
            rollback: wf.rollback.as_ref().map(|rollback| RollbackDoc {
                after: rollback.after.as_str().to_owned(),
                steps: rollback.steps.iter().map(step_of).collect(),
            }),
        }
    }

    pub fn free_id(&self, stem: &str) -> String {
        let taken = |id: &str| {
            self.steps
                .iter()
                .chain(self.rollback.iter().flat_map(|r| &r.steps))
                .any(|step| step.id == id)
        };
        if !taken(stem) {
            return stem.to_owned();
        }
        (2..)
            .map(|n| format!("{stem}-{n}"))
            .find(|id| !taken(id))
            .unwrap_or_else(|| stem.to_owned())
    }

    pub fn add_step(&mut self, at: usize, stem: &str, body: BodyDoc) -> usize {
        let at = at.min(self.steps.len());
        let step = StepDoc {
            id: self.free_id(stem),
            name: String::new(),
            what: String::new(),
            timeout: String::new(),
            env: Vec::new(),
            body,
        };
        self.steps.insert(at, step);
        self.link();
        at
    }

    pub fn move_step(&mut self, from: usize, to: usize) -> bool {
        if from >= self.steps.len() || to >= self.steps.len() || from == to {
            return false;
        }
        let step = self.steps.remove(from);
        self.steps.insert(to, step);
        true
    }

    pub fn remove_step(&mut self, at: usize) -> Option<StepDoc> {
        if at >= self.steps.len() {
            return None;
        }
        let step = self.steps.remove(at);
        if self
            .rollback
            .as_ref()
            .is_some_and(|rollback| rollback.after == step.id)
        {
            match self.steps.get(at.min(self.steps.len().saturating_sub(1))) {
                Some(next) => {
                    let after = next.id.clone();
                    if let Some(rollback) = &mut self.rollback {
                        rollback.after = after;
                    }
                }
                None => self.rollback = None,
            }
        }
        let gone = refs_of(&step);
        let kept: Vec<Refs> = self
            .steps
            .iter()
            .chain(self.rollback.iter().flat_map(|r| &r.steps))
            .map(refs_of)
            .collect();
        let used_sites: Vec<&String> = kept
            .iter()
            .flat_map(|r| &r.sites)
            .chain(self.triggers.iter().filter_map(|t| match t {
                TriggerDoc::Seo { site, .. } => Some(site),
                _ => None,
            }))
            .collect();
        self.touches
            .sites
            .retain(|site| !gone.sites.contains(site) || used_sites.contains(&site));
        self.touches.servers.retain(|server| {
            !gone.servers.contains(&server.name)
                || kept.iter().any(|r| r.servers.contains(&server.name))
        });
        self.touches.vault.retain(|name| {
            !gone.vault.contains(name) || kept.iter().any(|r| r.vault.contains(name))
        });
        Some(step)
    }

    pub fn link(&mut self) {
        let refs: Vec<Refs> = self
            .steps
            .iter()
            .chain(self.rollback.iter().flat_map(|r| &r.steps))
            .map(refs_of)
            .collect();
        let sites = refs.iter().flat_map(|r| r.sites.iter().cloned()).chain(
            self.triggers.iter().filter_map(|t| match t {
                TriggerDoc::Seo { site, .. } => Some(site.clone()),
                _ => None,
            }),
        );
        for site in sites {
            if site.parse::<u64>().is_ok() && !self.touches.sites.contains(&site) {
                self.touches.sites.push(site);
            }
        }
        for name in refs.iter().flat_map(|r| &r.vault) {
            if !name.is_empty() && !self.touches.vault.contains(name) {
                self.touches.vault.push(name.clone());
            }
        }
    }

    pub fn server(&self, name: &str) -> Option<&ServerDoc> {
        self.touches
            .servers
            .iter()
            .find(|server| server.name == name)
    }

    pub fn server_mut(&mut self, name: &str) -> &mut ServerDoc {
        let at = self
            .touches
            .servers
            .iter()
            .position(|server| server.name == name)
            .unwrap_or_else(|| {
                self.touches.servers.push(ServerDoc {
                    name: name.to_owned(),
                    ..ServerDoc::default()
                });
                self.touches.servers.len() - 1
            });
        &mut self.touches.servers[at]
    }

    pub fn rename_server(&mut self, old: &str, new: &str) {
        let users = self
            .steps
            .iter()
            .chain(self.rollback.iter().flat_map(|r| &r.steps))
            .filter(|step| refs_of(step).servers.iter().any(|s| s == old))
            .count();
        let entry = self.server(old).cloned().unwrap_or_default();
        if users <= 1 {
            self.touches.servers.retain(|server| server.name != old);
        }
        if !new.is_empty() && self.server(new).is_none() {
            self.touches.servers.push(ServerDoc {
                name: new.to_owned(),
                ..entry
            });
        }
    }
}

struct Refs {
    sites: Vec<String>,
    servers: Vec<String>,
    vault: Vec<String>,
}

fn refs_of(step: &StepDoc) -> Refs {
    let mut refs = Refs {
        sites: Vec::new(),
        servers: Vec::new(),
        vault: step
            .env
            .iter()
            .filter(|entry| entry.vault)
            .map(|entry| entry.value.clone())
            .collect(),
    };
    match &step.body {
        BodyDoc::Seo { site, .. } => refs.sites.push(site.clone()),
        BodyDoc::Deploy { how, health } => {
            if let DeployDoc::Ssh { server, .. } = how {
                refs.servers.push(server.clone());
            }
            if let Some(health) = health {
                refs.servers.push(health.server.clone());
            }
        }
        BodyDoc::Browser { server, .. } => refs.servers.push(server.clone()),
        BodyDoc::Do { input, .. } => {
            if let Ok(Value::Mapping(map)) = yaml_serde::from_str::<Value>(input)
                && let Some(site) = map.get("site").and_then(scalar)
            {
                refs.sites.push(site);
            }
        }
        _ => {}
    }
    refs
}

fn trigger_of(trigger: &Trigger) -> TriggerDoc {
    match trigger {
        Trigger::Manual => TriggerDoc::Manual,
        Trigger::Webhook => TriggerDoc::Webhook,
        Trigger::Schedule(schedule) => match schedule.every {
            Some(every) => TriggerDoc::Every {
                every: show_duration(every),
            },
            None => {
                let (hour, minute) = schedule.at.unwrap_or_default();
                let days = if schedule.days == crate::model::Schedule::EVERY_DAY {
                    Vec::new()
                } else {
                    DAY_NAMES
                        .iter()
                        .zip(0u8..)
                        .filter(|(_, day)| schedule.on_day(*day))
                        .map(|(name, _)| (*name).to_owned())
                        .collect()
                };
                TriggerDoc::At {
                    at: format!("{hour:02}:{minute:02}"),
                    days,
                }
            }
        },
        Trigger::GitBranch(branch) => TriggerDoc::Branch {
            branch: branch.clone(),
        },
        Trigger::GitTag(tag) => TriggerDoc::Tag { tag: tag.clone() },
        Trigger::Seo { site, min_errors } => TriggerDoc::Seo {
            site: site.0.to_string(),
            min_errors: filled(*min_errors),
        },
    }
}

fn filled(n: u32) -> String {
    if n == 0 { String::new() } else { n.to_string() }
}

fn cmd_of(cmd: &Cmd) -> CmdDoc {
    match cmd {
        Cmd::Argv(argv) => CmdDoc::Argv(argv.clone()),
        Cmd::Shell(text) => CmdDoc::Shell(text.clone()),
    }
}

fn step_of(step: &Step) -> StepDoc {
    let default_timeout = if matches!(step.body, StepBody::Gate { .. }) {
        GATE_TIMEOUT
    } else {
        STEP_TIMEOUT
    };
    let body = match &step.body {
        StepBody::Script { cmd, cwd } => BodyDoc::Script {
            cmd: cmd_of(cmd),
            cwd: cwd.clone().unwrap_or_default(),
            class: match step.class {
                Class::External => "external".to_owned(),
                Class::Destructive => "destructive".to_owned(),
                _ => String::new(),
            },
        },
        StepBody::Do { action, input } => BodyDoc::Do {
            action: action.clone(),
            input: if input.as_object().is_some_and(serde_json::Map::is_empty) {
                String::new()
            } else {
                yaml_serde::to_string(input)
                    .map(|text| text.trim_end().to_owned())
                    .unwrap_or_default()
            },
        },
        StepBody::Agent {
            prompt,
            mode,
            engine,
            model,
            effort,
        } => BodyDoc::Agent {
            prompt: prompt.clone(),
            mode: match mode {
                AgentMode::Plan => String::new(),
                AgentMode::Ask => "ask".to_owned(),
                AgentMode::Build => "build".to_owned(),
            },
            engine: engine.as_ref().map(wire_word).unwrap_or_default(),
            model: model.as_ref().map(wire_word).unwrap_or_default(),
            effort: effort.as_ref().map(wire_word).unwrap_or_default(),
        },
        StepBody::Gate { message } => BodyDoc::Gate {
            message: message.clone(),
        },
        StepBody::Git(GitOp::Merge { from, into }) => BodyDoc::Merge {
            from: from.clone(),
            into: into.clone(),
        },
        StepBody::Git(GitOp::Tag { name }) => BodyDoc::Tag { tag: name.clone() },
        StepBody::Git(GitOp::Branch { name, from }) => BodyDoc::Branch {
            name: name.clone(),
            from: from.clone(),
        },
        StepBody::Git(GitOp::Back) => BodyDoc::Back,
        StepBody::Git(GitOp::Push { remote, refs }) => BodyDoc::Push {
            remote: remote.clone(),
            refs: refs.clone(),
        },
        StepBody::Deploy { how, health } => BodyDoc::Deploy {
            how: match how {
                DeployHow::Command { cmd, cwd } => DeployDoc::Run {
                    cmd: cmd_of(cmd),
                    cwd: cwd.clone().unwrap_or_default(),
                },
                DeployHow::Ssh { server, command } => DeployDoc::Ssh {
                    server: server.clone(),
                    command: command.clone(),
                },
            },
            health: health.as_ref().map(|health| HealthDoc {
                server: health.server.clone(),
                path: health.path.clone(),
                status: health.status.to_string(),
                timeout: if health.timeout == HEALTH_TIMEOUT {
                    String::new()
                } else {
                    show_duration(health.timeout)
                },
            }),
        },
        StepBody::Browser {
            server,
            pages,
            contains,
            console_errors,
        } => BodyDoc::Browser {
            server: server.clone(),
            pages: pages.clone(),
            contains: contains.clone(),
            console_errors: filled(*console_errors),
        },
        StepBody::SeoAudit { site, max_errors } => BodyDoc::Seo {
            site: site.0.to_string(),
            max_errors: filled(*max_errors),
        },
    };
    StepDoc {
        id: step.id.as_str().to_owned(),
        name: if step.name == step.id.as_str() {
            String::new()
        } else {
            step.name.clone()
        },
        what: if step.what == describe(&step.body) {
            String::new()
        } else {
            step.what.clone()
        },
        timeout: if step.timeout == default_timeout {
            String::new()
        } else {
            show_duration(step.timeout)
        },
        env: step
            .env
            .iter()
            .map(|(name, source)| match source {
                EnvSource::Plain(value) => EnvDoc {
                    name: name.clone(),
                    value: value.clone(),
                    vault: false,
                },
                EnvSource::Vault(vault) => EnvDoc {
                    name: name.clone(),
                    value: vault.as_str().to_owned(),
                    vault: true,
                },
            })
            .collect(),
        body,
    }
}

fn wire_word<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub fn to_yaml(wf: &Workflow) -> String {
    Doc::from_model(wf).to_yaml()
}

pub fn seconds_of(text: &str) -> Option<u64> {
    parse_duration(text).map(|d| d.as_secs())
}

pub fn split_command(text: &str) -> CmdDoc {
    const SHELL_MARKS: &[char] = &[
        '|', '&', ';', '<', '>', '$', '`', '(', ')', '*', '?', '~', '%', '^', '\\', '\n',
    ];
    if text.contains(SHELL_MARKS) {
        return CmdDoc::Shell(text.to_owned());
    }
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    for ch in text.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => word.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(ch);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return CmdDoc::Shell(text.to_owned());
    }
    if started {
        words.push(word);
    }
    CmdDoc::Argv(words)
}

pub fn command_text(cmd: &CmdDoc) -> String {
    match cmd {
        CmdDoc::Shell(text) => text.clone(),
        CmdDoc::Argv(argv) => argv
            .iter()
            .map(|word| {
                if word.is_empty() || word.contains(char::is_whitespace) {
                    format!("\"{word}\"")
                } else {
                    word.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}
