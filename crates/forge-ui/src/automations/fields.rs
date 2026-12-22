use std::collections::{HashMap, HashSet};

use egui::{RichText, Ui};
use forge_auto::form::{
    BodyDoc, CmdDoc, DeployDoc, Doc, EnvDoc, HealthDoc, TriggerDoc, command_text, split_command,
};
use forge_core::ipc_seo::SiteId;
use forge_core::ipc_workflow::ProblemRow;

use super::{ERROR_CAP, clean, look};
use crate::settings::kit::{self, Btn, Check, Choice, Dropdown, TextBox};
use crate::theme::{Theme, font_regular};

const DAYS: [(&str, &str); 7] = [
    ("mon", "Mon"),
    ("tue", "Tue"),
    ("wed", "Wed"),
    ("thu", "Thu"),
    ("fri", "Fri"),
    ("sat", "Sat"),
    ("sun", "Sun"),
];

const TRIGGER_KINDS: [(&str, &str); 7] = [
    ("manual", "When I press Run"),
    ("at", "At a set time"),
    ("every", "Every so often"),
    ("branch", "When a branch changes"),
    ("tag", "When a tag is added"),
    ("seo", "After a site audit"),
    ("webhook", "When a webhook is called"),
];

const STOP_AFTER: [(&str, &str); 6] = [
    ("", "10 minutes"),
    ("1m", "1 minute"),
    ("30m", "30 minutes"),
    ("1h", "1 hour"),
    ("90m", "90 minutes"),
    ("2h", "2 hours"),
];

const WAIT_FOR: [(&str, &str); 5] = [
    ("1h", "1 hour"),
    ("8h", "8 hours"),
    ("", "24 hours"),
    ("72h", "3 days"),
    ("168h", "7 days"),
];

pub(super) struct Fields<'a> {
    pub theme: &'a Theme,
    pub problems: &'a [ProblemRow],
    pub buffers: &'a mut HashMap<String, String>,
    pub sites: &'a [(SiteId, String)],
    pub off: Option<&'a str>,
    shown: HashSet<usize>,
}

impl<'a> Fields<'a> {
    pub fn new(
        theme: &'a Theme,
        problems: &'a [ProblemRow],
        buffers: &'a mut HashMap<String, String>,
        sites: &'a [(SiteId, String)],
        off: Option<&'a str>,
    ) -> Self {
        Fields {
            theme,
            problems,
            buffers,
            sites,
            off,
            shown: HashSet::new(),
        }
    }

    fn label(&self, ui: &mut Ui, text: &str) {
        kit::muted_sized(ui, self.theme, text, self.theme.text.small);
    }

    fn error(&self, ui: &mut Ui, text: &str) {
        ui.label(
            RichText::new(clean(text, ERROR_CAP))
                .font(font_regular(self.theme.text.small))
                .color(self.theme.colors.error),
        );
    }

    fn problems_at(&mut self, ui: &mut Ui, prefix: &str, keys: &[&str]) {
        for (index, problem) in self.problems.iter().enumerate() {
            let Some(rest) = problem.path.strip_prefix(prefix) else {
                continue;
            };
            let rest = rest.strip_prefix('.').unwrap_or(rest);
            let hit = keys.iter().any(|key| {
                rest == *key
                    || rest
                        .strip_prefix(key)
                        .is_some_and(|tail| tail.starts_with(['.', '[']))
            });
            if hit && self.shown.insert(index) {
                self.error(ui, &problem.why);
            }
        }
    }

    pub fn leftovers(&mut self, ui: &mut Ui, prefix: &str) {
        for (index, problem) in self.problems.iter().enumerate() {
            let Some(rest) = problem.path.strip_prefix(prefix) else {
                continue;
            };
            if (rest.is_empty() || rest.starts_with(['.', '['])) && !self.shown.contains(&index) {
                let text = format!("{} {}", problem.path, problem.why);
                self.error(ui, &text);
            }
        }
    }

    fn group(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Ui, &mut Self)) {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = self.theme.space.s4;
            add(ui, self);
        });
    }

    fn text(
        &mut self,
        ui: &mut Ui,
        (id, label): (&str, &str),
        at: (&str, &[&str]),
        value: &mut String,
        hint: &str,
        mono: bool,
    ) {
        self.group(ui, |ui, this| {
            this.label(ui, label);
            TextBox::new(id, label)
                .hint(hint)
                .mono(mono)
                .off(this.off)
                .show(ui, this.theme, value);
            this.problems_at(ui, at.0, at.1);
        });
    }

    fn long(
        &mut self,
        ui: &mut Ui,
        id: &str,
        label: &str,
        at: (&str, &[&str]),
        value: &mut String,
        rows: usize,
    ) {
        self.group(ui, |ui, this| {
            this.label(ui, label);
            TextBox::new(id, label)
                .rows(rows)
                .off(this.off)
                .show(ui, this.theme, value);
            this.problems_at(ui, at.0, at.1);
        });
    }

    fn buffered(
        &mut self,
        ui: &mut Ui,
        (id, label): (&str, &str),
        at: (&str, &[&str]),
        current: String,
        hint: &str,
        rows: usize,
    ) -> Option<String> {
        let mut text = self.buffers.get(id).cloned().unwrap_or(current);
        let mut changed = false;
        self.group(ui, |ui, this| {
            this.label(ui, label);
            let mut field = TextBox::new(id, label).hint(hint).mono(true).off(this.off);
            if rows > 0 {
                field = field.rows(rows);
            }
            changed = field.show(ui, this.theme, &mut text).changed();
            this.problems_at(ui, at.0, at.1);
        });
        if !changed {
            return None;
        }
        self.buffers.insert(id.to_owned(), text.clone());
        Some(text)
    }

    fn choose(
        &mut self,
        ui: &mut Ui,
        id: &str,
        label: &str,
        at: (&str, &[&str]),
        options: &[(&str, &str)],
        value: &mut String,
    ) -> bool {
        let mut choices: Vec<Choice> = options
            .iter()
            .map(|(key, text)| Choice::new(if key.is_empty() { "default" } else { key }, text))
            .collect();
        let mut current = options.iter().position(|(key, _)| *key == value.as_str());
        if current.is_none() {
            choices.push(Choice::new("own", &clean(value, 40)));
            current = Some(choices.len() - 1);
        }
        let mut picked = false;
        self.group(ui, |ui, this| {
            if !label.is_empty() {
                this.label(ui, label);
            }
            let width = ui.available_width();
            if let Some(index) = Dropdown::new(id, &choices, current.unwrap_or(0))
                .width(width)
                .off(this.off)
                .show(ui, this.theme)
                && let Some((key, _)) = options.get(index)
                && *key != value.as_str()
            {
                *value = (*key).to_owned();
                picked = true;
            }
            this.problems_at(ui, at.0, at.1);
        });
        picked
    }

    fn command(&mut self, ui: &mut Ui, id: &str, at: (&str, &[&str]), cmd: &mut CmdDoc) {
        let current = command_text(cmd);
        if let Some(text) = self.buffered(ui, (id, "What to run"), at, current, "npm test", 0) {
            *cmd = split_command(&text);
        }
    }

    fn site(&mut self, ui: &mut Ui, id: &str, at: (&str, &[&str]), value: &mut String) {
        let names: Vec<(String, String)> =
            std::iter::once((String::new(), "Pick a website".into()))
                .chain(
                    self.sites
                        .iter()
                        .map(|(site, name)| (site.0.to_string(), clean(name, 40))),
                )
                .collect();
        let options: Vec<(&str, &str)> = names
            .iter()
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect();
        self.choose(ui, id, "Website", at, &options, value);
        if self.sites.is_empty() {
            kit::note(ui, self.theme, "Add a website in SEO first.");
        }
    }

    pub fn need_site(&mut self, ui: &mut Ui, id: &str, value: &mut String) -> bool {
        let before = value.clone();
        self.site(ui, id, ("-", &[]), value);
        *value != before
    }

    pub fn need_text(
        &mut self,
        ui: &mut Ui,
        id: &str,
        label: &str,
        hint: &str,
        value: &mut String,
    ) -> bool {
        let before = value.clone();
        self.text(ui, (id, label), ("-", &[]), value, hint, true);
        *value != before
    }

    pub fn need_command(
        &mut self,
        ui: &mut Ui,
        id: &str,
        label: &str,
        hint: &str,
        value: &mut String,
    ) -> bool {
        let buffer = format!("need:{id}");
        let text = self
            .buffers
            .get(&buffer)
            .cloned()
            .unwrap_or_else(|| value.clone());
        let mut typed = text.clone();
        self.text(ui, (id, label), ("-", &[]), &mut typed, hint, true);
        if typed == text {
            return false;
        }
        self.buffers.insert(buffer, typed.clone());
        *value = typed;
        true
    }

    pub fn step(&mut self, ui: &mut Ui, doc: &mut Doc, index: usize) {
        let prefix = format!("steps[{index}]");
        let p = prefix.as_str();
        let undone = doc
            .rollback
            .as_ref()
            .and_then(|rollback| doc.steps.iter().position(|step| step.id == rollback.after))
            .is_some_and(|after| after <= index);
        let Some(mut step) = doc.steps.get(index).cloned() else {
            return;
        };
        let title = look::step_title(&step);
        self.text(
            ui,
            ("automations.field.name", "Name"),
            (p, &["name", "id"]),
            &mut step.name,
            &title,
            false,
        );
        let mut vault_changed = false;
        match &mut step.body {
            BodyDoc::Script { cmd, cwd, class } => {
                self.command(ui, "automations.field.run", (p, &["run", "shell"]), cmd);
                self.text(
                    ui,
                    ("automations.field.cwd", "In this folder"),
                    (p, &["cwd"]),
                    cwd,
                    "the project folder",
                    true,
                );
                self.choose(
                    ui,
                    "automations.field.class",
                    "What it changes",
                    (p, &["class"]),
                    &[
                        ("", "Only this project"),
                        ("external", "Something outside this computer"),
                        ("destructive", "It can delete things"),
                    ],
                    class,
                );
            }
            BodyDoc::Do { action, input } => {
                self.text(
                    ui,
                    ("automations.field.do", "Forge action"),
                    (p, &["do"]),
                    action,
                    "seo.audit.start",
                    true,
                );
                self.long(
                    ui,
                    "automations.field.input",
                    "With these settings",
                    (p, &["input"]),
                    input,
                    4,
                );
            }
            BodyDoc::Agent {
                prompt,
                mode,
                engine,
                model,
                effort,
            } => {
                self.long(
                    ui,
                    "automations.field.agent",
                    "What to ask",
                    (p, &["agent"]),
                    prompt,
                    6,
                );
                self.choose(
                    ui,
                    "automations.field.mode",
                    "May it change files",
                    (p, &["mode"]),
                    &[
                        ("", "No, only read and plan"),
                        ("ask", "Ask me before each change"),
                        ("build", "Yes, on its own"),
                    ],
                    mode,
                );
                self.choose(
                    ui,
                    "automations.field.engine",
                    "Agent",
                    (p, &["engine"]),
                    &[
                        ("", "The default agent"),
                        ("claude", "Claude Code"),
                        ("codex", "Codex"),
                        ("cursor_agent", "Cursor"),
                        ("opencode", "OpenCode"),
                    ],
                    engine,
                );
                self.text(
                    ui,
                    ("automations.field.model", "Model"),
                    (p, &["model"]),
                    model,
                    "the agent's default",
                    true,
                );
                self.choose(
                    ui,
                    "automations.field.effort",
                    "Effort",
                    (p, &["effort"]),
                    &[
                        ("", "Default"),
                        ("low", "Low"),
                        ("medium", "Medium"),
                        ("high", "High"),
                        ("xhigh", "Extra high"),
                        ("max", "Max"),
                    ],
                    effort,
                );
            }
            BodyDoc::Gate { message } => {
                self.long(
                    ui,
                    "automations.field.gate",
                    "What to tell you",
                    (p, &["gate"]),
                    message,
                    4,
                );
            }
            BodyDoc::Merge { from, into } => {
                self.text(
                    ui,
                    ("automations.field.from", "From branch"),
                    (p, &["git.merge.from"]),
                    from,
                    "feature",
                    true,
                );
                self.text(
                    ui,
                    ("automations.field.into", "Into branch"),
                    (p, &["git.merge.into"]),
                    into,
                    "main",
                    true,
                );
            }
            BodyDoc::Branch { name, from } => {
                self.text(
                    ui,
                    ("automations.field.branchname", "New branch"),
                    (p, &["git.branch.name", "git"]),
                    name,
                    "forge/package-update",
                    true,
                );
                self.text(
                    ui,
                    ("automations.field.startfrom", "Starting from"),
                    (p, &["git.branch.from"]),
                    from,
                    "main",
                    true,
                );
            }
            BodyDoc::Back => {}
            BodyDoc::Tag { tag } => {
                self.text(
                    ui,
                    ("automations.field.tag", "Tag name"),
                    (p, &["git.tag", "git"]),
                    tag,
                    "v1.0.0",
                    true,
                );
            }
            BodyDoc::Push { remote, refs } => {
                self.text(
                    ui,
                    ("automations.field.remote", "Remote"),
                    (p, &["git.push.remote"]),
                    remote,
                    "origin",
                    true,
                );
                let current = refs.join(" ");
                if let Some(text) = self.buffered(
                    ui,
                    ("automations.field.refs", "Branches or tags"),
                    (p, &["git.push.refs", "git"]),
                    current,
                    "main v1.0.0",
                    0,
                ) {
                    *refs = text.split_whitespace().map(str::to_owned).collect();
                }
            }
            BodyDoc::Deploy { how, health } => {
                self.deploy(ui, doc, p, how, health);
            }
            BodyDoc::Browser {
                server,
                pages,
                contains,
                console_errors,
            } => {
                self.server(ui, doc, (p, &["browser.server"]), server, false);
                let current = pages.join(" ");
                if let Some(text) = self.buffered(
                    ui,
                    ("automations.field.pages", "Pages to open"),
                    (p, &["browser.pages"]),
                    current,
                    "/ /contact",
                    0,
                ) {
                    *pages = text.split_whitespace().map(str::to_owned).collect();
                }
                let current = contains
                    .iter()
                    .map(|(page, text)| format!("{page} {text}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                if let Some(text) = self.buffered(
                    ui,
                    (
                        "automations.field.contains",
                        "Text a page must show, one line per page",
                    ),
                    (p, &["browser.contains"]),
                    current,
                    "/ Welcome",
                    3,
                ) {
                    *contains = text
                        .lines()
                        .filter_map(|line| line.trim().split_once(' '))
                        .map(|(page, text)| (page.to_owned(), text.trim().to_owned()))
                        .collect();
                }
                self.text(
                    ui,
                    ("automations.field.console", "Console errors allowed"),
                    (p, &["browser.console_errors"]),
                    console_errors,
                    "0",
                    true,
                );
            }
            BodyDoc::Seo { site, max_errors } => {
                self.site(
                    ui,
                    "automations.field.site",
                    (p, &["seo.site", "seo"]),
                    site,
                );
                self.text(
                    ui,
                    (
                        "automations.field.max_errors",
                        "Stop if the audit finds more errors than",
                    ),
                    (p, &["seo.max_errors"]),
                    max_errors,
                    "0",
                    true,
                );
            }
        }
        if matches!(step.body, BodyDoc::Gate { .. }) {
            self.choose(
                ui,
                "automations.field.timeout",
                "Wait for",
                (p, &["timeout"]),
                &WAIT_FOR,
                &mut step.timeout,
            );
        } else {
            self.choose(
                ui,
                "automations.field.timeout",
                "Stop after",
                (p, &["timeout"]),
                &STOP_AFTER,
                &mut step.timeout,
            );
            self.group(ui, |ui, this| {
                this.label(ui, "If it fails");
                kit::body(
                    ui,
                    this.theme,
                    if undone {
                        "Stop, undo and tell me"
                    } else {
                        "Stop and tell me"
                    },
                );
            });
        }
        if matches!(step.body, BodyDoc::Script { .. } | BodyDoc::Deploy { .. })
            || !step.env.is_empty()
        {
            vault_changed = self.env(ui, p, &mut step.env);
        }
        if let Some(slot) = doc.steps.get_mut(index) {
            *slot = step;
        }
        if vault_changed {
            let used: Vec<String> = doc
                .steps
                .iter()
                .chain(doc.rollback.iter().flat_map(|rollback| &rollback.steps))
                .flat_map(|step| &step.env)
                .filter(|entry| entry.vault)
                .map(|entry| entry.value.clone())
                .collect();
            doc.touches.vault.retain(|name| used.contains(name));
        }
    }

    fn env(&mut self, ui: &mut Ui, prefix: &str, env: &mut Vec<EnvDoc>) -> bool {
        let mut changed = false;
        let mut gone = None;
        self.group(ui, |ui, this| {
            this.label(ui, "Settings it gets");
            for (index, entry) in env.iter_mut().enumerate() {
                let before = entry.clone();
                let name_id = format!("automations.field.env.name:{index}");
                TextBox::new(&name_id, "Setting name")
                    .hint("NAME")
                    .mono(true)
                    .off(this.off)
                    .show(ui, this.theme, &mut entry.name);
                let mut source = if entry.vault { "vault" } else { "text" }.to_owned();
                let kind_id = format!("automations.field.env.kind:{index}");
                this.choose(
                    ui,
                    &kind_id,
                    "",
                    ("-", &[]),
                    &[("text", "Plain text"), ("vault", "A secret from the Vault")],
                    &mut source,
                );
                entry.vault = source == "vault";
                let value_id = format!("automations.field.env.value:{index}");
                TextBox::new(&value_id, if entry.vault { "Vault name" } else { "Value" })
                    .hint(if entry.vault { "Vault name" } else { "value" })
                    .mono(true)
                    .off(this.off)
                    .show(ui, this.theme, &mut entry.value);
                if Btn::new(&format!("automations.field.env.remove:{index}"), "Remove")
                    .quiet()
                    .small()
                    .off(this.off)
                    .clicked(ui, this.theme)
                {
                    gone = Some(index);
                }
                changed |= *entry != before;
            }
            if Btn::new("automations.field.env.add", "Add a setting")
                .small()
                .off(this.off)
                .clicked(ui, this.theme)
            {
                env.push(EnvDoc::default());
                changed = true;
            }
            this.problems_at(ui, prefix, &["env"]);
        });
        if let Some(index) = gone {
            env.remove(index);
            changed = true;
        }
        changed
    }

    fn server(
        &mut self,
        ui: &mut Ui,
        doc: &mut Doc,
        at: (&str, &[&str]),
        server: &mut String,
        ssh: bool,
    ) {
        let before = server.clone();
        self.text(
            ui,
            ("automations.field.server", "Server name"),
            at,
            server,
            "web",
            true,
        );
        if *server != before {
            doc.rename_server(&before, server);
        }
        if server.is_empty() {
            return;
        }
        let entry = doc.server(server).cloned().unwrap_or_default();
        let mut url = entry.url.clone();
        let mut login = entry.ssh.clone();
        let touches = format!("touches.servers.{server}");
        if ssh {
            self.text(
                ui,
                ("automations.field.ssh", "Sign in as"),
                (&touches, &["ssh"]),
                &mut login,
                "deploy@example.com",
                true,
            );
        }
        self.text(
            ui,
            ("automations.field.url", "Web address"),
            (&touches, &["url"]),
            &mut url,
            "https://example.com",
            true,
        );
        if url != entry.url || login != entry.ssh {
            let slot = doc.server_mut(server);
            slot.url = url;
            slot.ssh = login;
        }
    }

    fn deploy(
        &mut self,
        ui: &mut Ui,
        doc: &mut Doc,
        prefix: &str,
        how: &mut DeployDoc,
        health: &mut Option<HealthDoc>,
    ) {
        let mut way = match how {
            DeployDoc::Run { .. } => "run",
            DeployDoc::Ssh { .. } => "ssh",
        }
        .to_owned();
        if self.choose(
            ui,
            "automations.field.how",
            "Where",
            (prefix, &["deploy"]),
            &[
                ("run", "Run a command here"),
                ("ssh", "Run a command on a server"),
            ],
            &mut way,
        ) {
            *how = if way == "ssh" {
                DeployDoc::Ssh {
                    server: "web".to_owned(),
                    command: String::new(),
                }
            } else {
                DeployDoc::Run {
                    cmd: CmdDoc::Argv(Vec::new()),
                    cwd: String::new(),
                }
            };
            self.buffers.clear();
        }
        match how {
            DeployDoc::Run { cmd, cwd } => {
                self.command(
                    ui,
                    "automations.field.run",
                    (prefix, &["deploy.run", "deploy.shell"]),
                    cmd,
                );
                self.text(
                    ui,
                    ("automations.field.cwd", "In this folder"),
                    (prefix, &["deploy.cwd"]),
                    cwd,
                    "the project folder",
                    true,
                );
            }
            DeployDoc::Ssh { server, command } => {
                self.server(ui, doc, (prefix, &["deploy.ssh.server"]), server, true);
                self.text(
                    ui,
                    ("automations.field.command", "Command on the server"),
                    (prefix, &["deploy.ssh.command"]),
                    command,
                    "docker compose up -d",
                    true,
                );
            }
        }
        let on = health.is_some();
        if Check::new(
            "automations.field.health",
            "Check that it answers afterwards",
            on,
        )
        .off(self.off)
        .show(ui, self.theme)
        {
            *health = (!on).then(|| HealthDoc {
                server: match how {
                    DeployDoc::Ssh { server, .. } => server.clone(),
                    DeployDoc::Run { .. } => "web".to_owned(),
                },
                path: "/".to_owned(),
                status: "200".to_owned(),
                timeout: String::new(),
            });
        }
        if let Some(health) = health {
            if matches!(how, DeployDoc::Run { .. }) {
                self.server(
                    ui,
                    doc,
                    (prefix, &["health.server"]),
                    &mut health.server,
                    false,
                );
            }
            self.text(
                ui,
                ("automations.field.health.path", "Page to ask for"),
                (prefix, &["health.path"]),
                &mut health.path,
                "/",
                true,
            );
            self.text(
                ui,
                ("automations.field.health.status", "Answer it must give"),
                (prefix, &["health.status"]),
                &mut health.status,
                "200",
                true,
            );
            self.problems_at(ui, prefix, &["health"]);
        }
    }

    pub fn triggers(&mut self, ui: &mut Ui, doc: &mut Doc) {
        let mut gone = None;
        let count = doc.triggers.len();
        for (index, trigger) in doc.triggers.iter_mut().enumerate() {
            let prefix = format!("triggers[{index}]");
            let p = prefix.as_str();
            let mut kind = trigger_key(trigger).to_owned();
            let kind_id = format!("automations.trigger.kind:{index}");
            let label = if index == 0 { "Run it" } else { "Also run it" };
            if self.choose(ui, &kind_id, label, (p, &[]), &TRIGGER_KINDS, &mut kind) {
                *trigger = trigger_of(&kind);
                self.buffers.clear();
            }
            match trigger {
                TriggerDoc::Manual => {}
                TriggerDoc::Webhook => kit::note(
                    ui,
                    self.theme,
                    "A local address with a secret key, shown once after you turn it on.",
                ),
                TriggerDoc::Every { every } => self.text(
                    ui,
                    (
                        &format!("automations.trigger.every:{index}"),
                        "How often, like 30m or 6h",
                    ),
                    (p, &["schedule.every", "schedule"]),
                    every,
                    "6h",
                    true,
                ),
                TriggerDoc::At { at, days } => {
                    self.text(
                        ui,
                        (&format!("automations.trigger.at:{index}"), "Time of day"),
                        (p, &["schedule.at", "schedule"]),
                        at,
                        "02:00",
                        true,
                    );
                    self.group(ui, |ui, this| {
                        this.label(ui, "Only on these days (none means every day)");
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = this.theme.space.s4;
                            for (key, short) in DAYS {
                                let on = days.iter().any(|day| day == key);
                                let id = format!("automations.trigger.day:{index}:{key}");
                                if Btn::new(&id, short)
                                    .small()
                                    .selected(on)
                                    .off(this.off)
                                    .tone(if on {
                                        kit::Tone::Primary
                                    } else {
                                        kit::Tone::Plain
                                    })
                                    .clicked(ui, this.theme)
                                {
                                    if on {
                                        days.retain(|day| day != key);
                                    } else {
                                        days.push(key.to_owned());
                                        days.sort_by_key(|day| {
                                            DAYS.iter().position(|(key, _)| key == day)
                                        });
                                    }
                                }
                            }
                        });
                        this.problems_at(ui, p, &["schedule.days"]);
                    });
                }
                TriggerDoc::Branch { branch } => self.text(
                    ui,
                    (&format!("automations.trigger.branch:{index}"), "Branch"),
                    (p, &["git.branch", "git"]),
                    branch,
                    "main",
                    true,
                ),
                TriggerDoc::Tag { tag } => self.text(
                    ui,
                    (
                        &format!("automations.trigger.tag:{index}"),
                        "Tag, * stands for anything",
                    ),
                    (p, &["git.tag", "git"]),
                    tag,
                    "v*",
                    true,
                ),
                TriggerDoc::Seo { site, min_errors } => {
                    let id = format!("automations.trigger.site:{index}");
                    self.site(ui, &id, (p, &["seo.site", "seo"]), site);
                    self.text(
                        ui,
                        (
                            &format!("automations.trigger.errors:{index}"),
                            "Only when it finds at least this many errors",
                        ),
                        (p, &["seo.min_errors"]),
                        min_errors,
                        "0",
                        true,
                    );
                }
            }
            if count > 1
                && Btn::new(
                    &format!("automations.trigger.remove:{index}"),
                    "Remove this one",
                )
                .quiet()
                .small()
                .off(self.off)
                .clicked(ui, self.theme)
            {
                gone = Some(index);
            }
        }
        if let Some(index) = gone {
            doc.triggers.remove(index);
            self.buffers.clear();
        }
        if Btn::new("automations.trigger.add", "Add another start")
            .small()
            .off(self.off)
            .clicked(ui, self.theme)
        {
            doc.triggers.push(TriggerDoc::Manual);
        }
        if !doc.inputs.is_empty() {
            let asks: Vec<&str> = doc.inputs.iter().map(|input| input.name.as_str()).collect();
            kit::note(
                ui,
                self.theme,
                &format!(
                    "Asks for {} when you run it. Change this in the YAML view.",
                    asks.join(", ")
                ),
            );
        }
        self.problems_at(ui, "", &["triggers", "inputs"]);
    }
}

fn trigger_key(trigger: &TriggerDoc) -> &'static str {
    match trigger {
        TriggerDoc::Manual => "manual",
        TriggerDoc::Webhook => "webhook",
        TriggerDoc::Every { .. } => "every",
        TriggerDoc::At { .. } => "at",
        TriggerDoc::Branch { .. } => "branch",
        TriggerDoc::Tag { .. } => "tag",
        TriggerDoc::Seo { .. } => "seo",
    }
}

fn trigger_of(key: &str) -> TriggerDoc {
    match key {
        "webhook" => TriggerDoc::Webhook,
        "every" => TriggerDoc::Every {
            every: "6h".to_owned(),
        },
        "at" => TriggerDoc::At {
            at: "02:00".to_owned(),
            days: Vec::new(),
        },
        "branch" => TriggerDoc::Branch {
            branch: "main".to_owned(),
        },
        "tag" => TriggerDoc::Tag {
            tag: "v*".to_owned(),
        },
        "seo" => TriggerDoc::Seo {
            site: String::new(),
            min_errors: String::new(),
        },
        _ => TriggerDoc::Manual,
    }
}
