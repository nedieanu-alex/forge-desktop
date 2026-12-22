pub struct Say {
    pub id: &'static str,
    pub words: &'static str,
}

pub struct Reach {
    pub page: &'static str,
    pub free: &'static [Say],
    pub asks: &'static [Say],
    pub never: &'static [Say],
}

const fn say(id: &'static str, words: &'static str) -> Say {
    Say { id, words }
}

pub fn sentence(group: &[Say]) -> String {
    let words: Vec<&str> = group.iter().map(|item| item.words).collect();
    let mut text = match words.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
    };
    if let Some(first) = text.get(..1) {
        text.replace_range(..1, &first.to_uppercase());
    }
    text
}

impl Reach {
    pub fn asks_line(&self) -> String {
        format!("{} wait for your Allow on a card.", sentence(self.asks))
    }

    pub fn never_line(&self) -> String {
        format!("{}. Only you can.", sentence(self.never))
    }
}

pub const PLUGINS: Reach = Reach {
    page: "plugins",
    free: &[say("plugins", "find and read what is installed")],
    asks: &[
        say("plugin.install", "install"),
        say("plugin.enable", "turn on"),
        say("plugin.update", "update"),
        say("plugin.restart", "restart"),
        say("plugin.remove", "remove"),
    ],
    never: &[
        say("plugin.grant", "grant held permissions"),
        say("plugin.signer.set", "trust a publisher"),
    ],
};

pub const PERMISSIONS: Reach = Reach {
    page: "permissions",
    free: &[say("grants", "read what this turn may reach")],
    asks: &[],
    never: &[
        say("approval.rule.add", "add a rule"),
        say("approval.rule.remove", "remove a rule"),
        say("grant.set", "change a grant"),
        say("grant.leads.set", "change what leads may reach"),
        say("setting:agents.appearance", "switch appearance changes"),
        say("setting:mcp.agent_add", "switch how MCP servers are added"),
    ],
};

pub const UPDATES: Reach = Reach {
    page: "updates",
    free: &[
        say("updates", "read updates"),
        say("doctor", "read doctor"),
        say("crash.reports", "read crash reports"),
    ],
    asks: &[say("updates.check", "checking for updates")],
    never: &[say("setting:updates.auto_check", "turn the update switch")],
};

pub const CODE_INDEX: Reach = Reach {
    page: "code index",
    free: &[
        say("index.status", "read this list"),
        say("index.refresh", "reindex their own project"),
    ],
    asks: &[say("index.install", "install a backend")],
    never: &[say(
        "setting:index.backend",
        "set the app-wide default backend",
    )],
};

pub const VAULT: Reach = Reach {
    page: "vault",
    free: &[say("vault", "list names, kinds and who may use each")],
    asks: &[],
    never: &[],
};

pub const AUTOMATIONS_SETTINGS: Reach = Reach {
    page: "settings automations",
    free: &[],
    asks: &[],
    never: &[
        say("setting:automations.webhook", "turn the webhook on"),
        say("setting:automations.webhook_port", "change its port"),
    ],
};

pub const REMOTE: Reach = Reach {
    page: "remote",
    free: &[say("remote.status", "read remote status")],
    asks: &[],
    never: &[
        say("remote.mode.set", "open or close remote access"),
        say("remote.abilities.set", "choose what a phone may do"),
        say("remote.pair", "pair a device"),
        say("remote.device.revoke", "revoke a device"),
    ],
};

pub const MCP: Reach = Reach {
    page: "mcp",
    free: &[
        say("mcp.servers", "read the list"),
        say("mcp.catalog", "read the catalogue"),
        say("mcp.server.test", "test a server"),
    ],
    asks: &[
        say(
            "mcp.server.add",
            "add a server (when you chose to be asked)",
        ),
        say("mcp.server.enable", "turn one on"),
        say("mcp.server.install", "install one"),
        say("mcp.server.remove", "remove one"),
    ],
    never: &[],
};

pub const INSTALL_MAP: Reach = Reach {
    page: "install map",
    free: &[say("installs", "read the map")],
    asks: &[
        say("install.remove", "remove a tool"),
        say("install.move", "move a tool"),
    ],
    never: &[],
};

pub const PAIRS: Reach = Reach {
    page: "pairs",
    free: &[say("pairs", "read the pairs")],
    asks: &[
        say("pair.save", "save a pair"),
        say("session.configure", "change what a session runs"),
    ],
    never: &[],
};

pub const SEO: Reach = Reach {
    page: "seo",
    free: &[say("seo.fix.branch", "fix a linked site on a branch")],
    asks: &[],
    never: &[
        say("seo.site.add", "add a site"),
        say("seo.site.link", "link a site to a project"),
        say("seo.site.remove", "remove a site"),
    ],
};

pub const AUTOMATIONS: Reach = Reach {
    page: "automations",
    free: &[say("workflow.draft", "draft a workflow")],
    asks: &[],
    never: &[
        say("workflow.enable", "turn a workflow on"),
        say("workflow.gate.decide", "decide a gate"),
    ],
};

pub const EVIDENCE: Reach = Reach {
    page: "evidence",
    free: &[say("evidence.finding.add", "file a finding")],
    asks: &[],
    never: &[say("evidence.rea.install", "install REA")],
};

pub const PLANNER: Reach = Reach {
    page: "planner",
    free: &[say("planner.card.start", "start a card")],
    asks: &[say("planner.card.brief", "change a task brief")],
    never: &[say("planner.card.done", "mark a card done")],
};

pub const APPROVALS: Reach = Reach {
    page: "approvals",
    free: &[say("approvals", "read what waits")],
    asks: &[],
    never: &[say("approval.decide", "allow or deny")],
};

pub const GOAL: Reach = Reach {
    page: "goal",
    free: &[
        say("session.goal", "read a goal"),
        say("session.goal.clear", "clear one"),
    ],
    asks: &[
        say("session.goal.set", "set a goal"),
        say("session.goal.resume", "resume one"),
    ],
    never: &[],
};

pub const QUESTION: Reach = Reach {
    page: "question",
    free: &[
        say("session.question", "read a waiting question"),
        say("session.ask.user", "ask you one"),
        say("session.retry", "send a stopped or failed turn again"),
    ],
    asks: &[],
    never: &[
        say("session.answer", "answer for you"),
        say("session.question.skip", "skip a question"),
    ],
};

pub const GENERAL: Reach = Reach {
    page: "general",
    free: &[say(
        "doctor",
        "read the report that Copy diagnostics copies",
    )],
    asks: &[],
    never: &[say(
        "setting:app.start_at_sign_in",
        "switch on starting Forge when you sign in",
    )],
};

pub const ALL: &[&Reach] = &[
    &GENERAL,
    &PLUGINS,
    &PERMISSIONS,
    &UPDATES,
    &CODE_INDEX,
    &VAULT,
    &AUTOMATIONS_SETTINGS,
    &REMOTE,
    &MCP,
    &INSTALL_MAP,
    &PAIRS,
    &SEO,
    &AUTOMATIONS,
    &EVIDENCE,
    &PLANNER,
    &APPROVALS,
    &GOAL,
    &SESSION_LIST,
    &PATH_LINKS,
    &BROWSER_TABS,
    &QUESTION,
];

pub const SESSION_LIST: Reach = Reach {
    page: "session list",
    free: &[say("session.pin", "pin or unpin a session")],
    asks: &[],
    never: &[],
};

pub const PATH_LINKS: Reach = Reach {
    page: "path links",
    free: &[say(
        "editor.open",
        "show a file at a line, as a path link does",
    )],
    asks: &[],
    never: &[],
};

pub struct Driven {
    pub page: &'static str,
    pub controls: &'static [Say],
    pub how: &'static str,
}

pub const TRANSCRIPT_COPY: Driven = Driven {
    page: "transcript copy",
    controls: &[
        say("transcript.copy_code", "copy a code block"),
        say("transcript.copy_message", "copy a whole message"),
        say("transcript.copy_thinking", "copy a thinking block"),
    ],
    how: "Window state only: each puts text on the person's clipboard. An agent already has the text from session.transcript and does not need them.",
};

pub const TRANSCRIPT_VIEW: Driven = Driven {
    page: "transcript view",
    controls: &[
        say("transcript.jump_latest", "jump to the newest output"),
        say("transcript.thinking", "open or close a thinking block"),
    ],
    how: "Window state only, nothing is stored. An agent scrolls the transcript region with the UI driver's scroll, or reads session.transcript.",
};

pub const TRANSCRIPT_RETRY: Driven = Driven {
    page: "retry",
    controls: &[
        say("transcript.retry", "send the same message again"),
        say(
            "transcript.edit_resend",
            "put the message back in the box to edit",
        ),
    ],
    how: "Retry sends like session.send with the same text and attachments. Edit and resend only fills the box; sending it is the composer's Send.",
};

pub const COMPOSER_ASSIST: Driven = Driven {
    page: "composer pickers",
    controls: &[
        say("composer.mention.row", "pick a file after @"),
        say("composer.commands.row", "pick a command after /"),
    ],
    how: "Rows appear while the person types @ or / in composer.input; an agent types it with the UI driver, then clicks a row. Attaching files has composer.plus.attach and composer.plus.mention.",
};

pub const QUEUED_MESSAGE: Driven = Driven {
    page: "queued messages",
    controls: &[
        say("composer.queue.edit", "edit a queued message"),
        say("composer.queue.edit.input", "type the new text"),
        say("composer.queue.remove", "remove a queued message"),
    ],
    how: "Enter in the edit field saves and Escape cancels, through the UI driver's key.",
};

pub const LAYOUT: Driven = Driven {
    page: "layout",
    controls: &[
        say("explorer splitter", "explorer width"),
        say("right panel splitter", "right panel width"),
        say("bottom panel splitter", "bottom panel height"),
    ],
    how: "Splitters are view-only nodes in the snapshot. An agent double-clicks one to put it back to its default size; sizes are not set to other values. Escape ends a drag and puts the size back.",
};

pub const DRIVEN: &[&Driven] = &[
    &TRANSCRIPT_COPY,
    &TRANSCRIPT_VIEW,
    &TRANSCRIPT_RETRY,
    &COMPOSER_ASSIST,
    &QUEUED_MESSAGE,
    &LAYOUT,
];

pub const BROWSER_TABS: Reach = Reach {
    page: "browser tabs",
    free: &[
        say("browser.tabs", "read the tabs in strip order"),
        say("browser.tab.move", "move their own tab to a position"),
        say("browser.tab.close", "close their own tab"),
    ],
    asks: &[],
    never: &[],
};
