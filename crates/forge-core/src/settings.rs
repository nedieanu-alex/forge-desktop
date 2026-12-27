use crate::ipc_settings::SettingSource;
use crate::views_m8::GrantValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingClass {
    Ordinary,
    Security,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedList {
    Themes,
    IconThemes,
    Pairs,
}

impl NamedList {
    pub fn builtins(self) -> &'static [&'static str] {
        match self {
            NamedList::Themes => BUILTIN_THEMES,
            NamedList::IconThemes => BUILTIN_ICON_THEMES,
            NamedList::Pairs => PAIR_CHOICES,
        }
    }

    pub fn what(self) -> &'static str {
        match self {
            NamedList::Themes => "theme",
            NamedList::IconThemes => "icon set",
            NamedList::Pairs => "Hydra pair",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Text { max_len: u32 },
    Number { min: i64, max: i64 },
    Flag,
    List { max_items: u32, max_len: u32 },
    Choice(&'static [&'static str]),
    Named { max_len: u32, list: NamedList },
    RoleGrants { max_items: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingDefault {
    Unset,
    Text(&'static str),
    Number(i64),
    Flag(bool),
    Choice(&'static str),
    EmptyList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingSpec {
    pub key: &'static str,
    pub help: &'static str,
    pub kind: SettingKind,
    pub class: SettingClass,
    pub default: SettingDefault,
    pub app_layer: bool,
    pub project_layer: bool,
    pub live: bool,
    pub agent_app: bool,
}

pub const DEV_COMMAND: &str = "dev.command";
pub const VERIFY_COMMANDS: &str = "verify.commands";
pub const PAIR_DEFAULT: &str = "pair.default";
pub const COMPACT_AT: &str = "session.compact_at";
pub const WORKSPACE_GRANT: &str = "workspace.grant";
pub const APPEARANCE_THEME: &str = "appearance.theme";
pub const APPEARANCE_THEME_LIGHT: &str = "appearance.theme_light";
pub const APPEARANCE_FOLLOW_SYSTEM: &str = "appearance.follow_system";
pub const APPEARANCE_ICONS: &str = "appearance.icons";
pub const UI_DENSITY: &str = "ui.density";
pub const UI_FONT_SIZE: &str = "ui.font_size";
pub const EDITOR_FONT_SIZE: &str = "editor.font_size";
pub const UI_REDUCE_MOTION: &str = "ui.reduce_motion";
pub const UI_OPEN_IN: &str = "ui.open_in";
pub const EDITOR_AGENT_MARKS: &str = "editor.agent_marks";
pub const SKILLS_OFF: &str = "skills.off";
pub const PACKS_ON: &str = "packs.on";
pub const LOG_LEVEL: &str = "log.level";
pub const AGENTS_APPEARANCE: &str = "agents.appearance";
pub const MCP_AGENT_ADD: &str = "mcp.agent_add";
pub const WORKSPACE_GRANT_LEADS: &str = "workspace.grant.leads";
pub const PC_CONTROL: &str = "pc.control";
pub const FULL_CONTROL: &str = "agents.full_control";
pub const WORKSPACE_GRANT_ROLES: &str = "workspace.grant.roles";
pub const PATHS_WORK_DIR: &str = "paths.work_dir";
pub const TOOLS_DIR: &str = "tools.dir";
pub const PLUGINS_DIR: &str = "plugins.dir";
pub const SEO_CRAWL_MAX_PAGES: &str = "seo.crawl.max_pages";
pub const SEO_CRAWL_RATE: &str = "seo.crawl.rate";
pub const AUTOMATIONS_WEBHOOK: &str = "automations.webhook";
pub const AUTOMATIONS_WEBHOOK_PORT: &str = "automations.webhook_port";
pub const UPDATES_AUTO_CHECK: &str = "updates.auto_check";
pub const START_AT_SIGN_IN: &str = "app.start_at_sign_in";
pub const CRASH_KEEP: &str = "crash.keep";
pub const INDEX_BACKEND: &str = "index.backend";
pub const NOTIFY_FINISHED: &str = "notify.finished";
pub const NOTIFY_NEEDS_YOU: &str = "notify.needs_you";
pub const ASSISTANT_VOICE: &str = "assistant.voice";
pub const ASSISTANT_VOICE_NAME: &str = "assistant.voice_name";
pub const ASSISTANT_VOICE_RATE: &str = "assistant.voice_rate";
pub const ASSISTANT_NAME: &str = "assistant.name";
pub const ASSISTANT_LISTEN: &str = "assistant.listen";
pub const ASSISTANT_MICROPHONE: &str = "assistant.microphone";
pub const ASSISTANT_SAY_DONE: &str = "assistant.say_done";
pub const ASSISTANT_CATCH_UP: &str = "assistant.catch_up";
pub const ASSISTANT_IDLE_OFF: &str = "assistant.idle_off";
pub const ASSISTANT_PERMISSIONS: &str = "assistant.permissions";
pub const ASSISTANT_STOP_AT: &str = "assistant.stop_at";
pub const KEEP_AWAKE: &str = "app.keep_awake";
pub const ASSISTANT_ASKS: &str = "ask";
pub const ASSISTANT_CAREFUL: &str = "careful";
pub const ASSISTANT_FULL: &str = "full";
pub const ASSISTANT_NAME_MAX: u32 = 24;
pub const ASSISTANT_NAME_DEFAULT: &str = "Forge";
pub const EVIDENCE_TOOL_NODE: &str = "evidence.tool.node";
pub const EVIDENCE_TOOL_GHIDRA: &str = "evidence.tool.ghidra";
pub const EVIDENCE_TOOL_JDK: &str = "evidence.tool.jdk";
pub const EVIDENCE_TOOL_APKTOOL: &str = "evidence.tool.apktool";
pub const EVIDENCE_TOOL_JADX: &str = "evidence.tool.jadx";
pub const EVIDENCE_TOOL_ADB: &str = "evidence.tool.adb";

pub const EVIDENCE_TOOL_KEYS: [&str; 6] = [
    EVIDENCE_TOOL_NODE,
    EVIDENCE_TOOL_GHIDRA,
    EVIDENCE_TOOL_JDK,
    EVIDENCE_TOOL_APKTOOL,
    EVIDENCE_TOOL_JADX,
    EVIDENCE_TOOL_ADB,
];

pub const PAIR_CHOICES: &[&str] = &["none", "opus-codex", "opus-sonnet", "opus-opencode"];
pub const GRANT_CHOICES: &[&str] = &["none", "read", "write"];
pub const BUILTIN_THEMES: &[&str] = &["Forge Dark", "Forge Light"];
pub const ICONS_FORGE: &str = "forge";
pub const ICONS_NONE: &str = "none";
pub const BUILTIN_ICON_THEMES: &[&str] = &[ICONS_FORGE, ICONS_NONE];
pub const ASSISTANT_PERMISSION_CHOICES: &[&str] =
    &[ASSISTANT_ASKS, ASSISTANT_CAREFUL, ASSISTANT_FULL];
pub const DENSITY_CHOICES: &[&str] = &["compact", "comfortable"];
pub const OPEN_IN_CHOICES: &[&str] = &["agentic", "ide", "last"];
pub const LOG_LEVEL_CHOICES: &[&str] = &["normal", "detailed"];
pub const AGENT_ADD_CHOICES: &[&str] = &["ask", "tell"];
pub const INDEX_BACKEND_CHOICES: &[&str] = &["index3d", "codegraph", "none"];

pub const ASK_BY_SETTING: &[(&str, &str, &str)] = &[("mcp.server.add", MCP_AGENT_ADD, "ask")];

const ROLE_ID_MAX: usize = 24;

pub fn role_grant(line: &str) -> Option<(&str, GrantValue)> {
    let (role, value) = line.split_once('=')?;
    let mut chars = role.chars();
    let role_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && (2..=ROLE_ID_MAX).contains(&role.len())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !role_ok {
        return None;
    }
    let value = match value {
        "none" => GrantValue::None,
        "read" => GrantValue::Read,
        "write" => GrantValue::Write,
        "project" => GrantValue::Project,
        _ => return None,
    };
    Some((role, value))
}

pub static SETTINGS: [SettingSpec; 55] = [
    SettingSpec {
        key: DEV_COMMAND,
        help: "the command that starts this project's dev server",
        kind: SettingKind::Text { max_len: 512 },
        class: SettingClass::Ordinary,
        default: SettingDefault::Unset,
        app_layer: true,
        project_layer: true,
        live: false,
        agent_app: false,
    },
    SettingSpec {
        key: VERIFY_COMMANDS,
        help: "commands that check a change, run in order",
        kind: SettingKind::List {
            max_items: 10,
            max_len: 512,
        },
        class: SettingClass::Ordinary,
        default: SettingDefault::EmptyList,
        app_layer: true,
        project_layer: true,
        live: false,
        agent_app: false,
    },
    SettingSpec {
        key: PAIR_DEFAULT,
        help: "the Hydra pair recipe new teams start with",
        kind: SettingKind::Named {
            max_len: 128,
            list: NamedList::Pairs,
        },
        class: SettingClass::Ordinary,
        default: SettingDefault::Text("none"),
        app_layer: true,
        project_layer: true,
        live: false,
        agent_app: false,
    },
    SettingSpec {
        key: COMPACT_AT,
        help: "context use in percent at which the primer suggests compacting",
        kind: SettingKind::Number { min: 30, max: 95 },
        class: SettingClass::Ordinary,
        default: SettingDefault::Number(70),
        app_layer: true,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    SettingSpec {
        key: WORKSPACE_GRANT,
        help: "how far agents of this project may reach into other projects",
        kind: SettingKind::Choice(GRANT_CHOICES),
        class: SettingClass::Security,
        default: SettingDefault::Choice("none"),
        app_layer: false,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    app_spec(
        APPEARANCE_THEME,
        "the theme Forge uses when dark, or always unless it follows the system",
        THEME_NAME,
        SettingDefault::Text("Forge Dark"),
        true,
    ),
    app_spec(
        APPEARANCE_THEME_LIGHT,
        "the theme Forge uses when the system is light and Forge follows it",
        THEME_NAME,
        SettingDefault::Text("Forge Light"),
        true,
    ),
    app_spec(
        APPEARANCE_FOLLOW_SYSTEM,
        "switch between the two themes with the system's light or dark mode",
        SettingKind::Flag,
        SettingDefault::Flag(false),
        true,
    ),
    app_spec(
        APPEARANCE_ICONS,
        "the file icon set: forge (built in, coloured from the theme), none (no icons) or an imported set",
        SettingKind::Named {
            max_len: 128,
            list: NamedList::IconThemes,
        },
        SettingDefault::Text(ICONS_FORGE),
        true,
    ),
    app_spec(
        UI_DENSITY,
        "how tightly lists and panels are packed",
        SettingKind::Choice(DENSITY_CHOICES),
        SettingDefault::Choice("comfortable"),
        true,
    ),
    app_spec(
        UI_FONT_SIZE,
        "the interface font size in points",
        SettingKind::Number { min: 11, max: 18 },
        SettingDefault::Number(14),
        true,
    ),
    app_spec(
        EDITOR_FONT_SIZE,
        "the editor and terminal font size in points",
        SettingKind::Number { min: 10, max: 24 },
        SettingDefault::Number(13),
        true,
    ),
    app_spec(
        UI_REDUCE_MOTION,
        "turn off animations",
        SettingKind::Flag,
        SettingDefault::Flag(false),
        false,
    ),
    SettingSpec {
        key: UI_OPEN_IN,
        help: "which screen a project opens in",
        kind: SettingKind::Choice(OPEN_IN_CHOICES),
        class: SettingClass::Ordinary,
        default: SettingDefault::Choice("last"),
        app_layer: true,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    app_spec(
        EDITOR_AGENT_MARKS,
        "mark lines agents changed in the editor gutter",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    SettingSpec {
        key: SKILLS_OFF,
        help: "skills this project does not offer to agents",
        kind: SettingKind::List {
            max_items: 64,
            max_len: 64,
        },
        class: SettingClass::Ordinary,
        default: SettingDefault::EmptyList,
        app_layer: false,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    SettingSpec {
        key: PACKS_ON,
        help: "ready-made skill packs turned on in this project",
        kind: SettingKind::List {
            max_items: 32,
            max_len: 64,
        },
        class: SettingClass::Security,
        default: SettingDefault::EmptyList,
        app_layer: false,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    app_spec(
        LOG_LEVEL,
        "how much the log records; applies at the next start",
        SettingKind::Choice(LOG_LEVEL_CHOICES),
        SettingDefault::Choice("normal"),
        false,
    ),
    security_spec(
        AGENTS_APPEARANCE,
        "agents may change appearance settings when asked, in Build turns",
        SettingKind::Flag,
        SettingDefault::Flag(true),
    ),
    security_spec(
        MCP_AGENT_ADD,
        "whether an agent asks before adding an MCP server or adds it and reports",
        SettingKind::Choice(AGENT_ADD_CHOICES),
        SettingDefault::Choice("ask"),
    ),
    security_spec(
        WORKSPACE_GRANT_LEADS,
        "lead sessions people started may read and write every project",
        SettingKind::Flag,
        SettingDefault::Flag(false),
    ),
    SettingSpec {
        key: WORKSPACE_GRANT_ROLES,
        help: "per-role overrides of workspace.grant, one role=none|read|write|project a line",
        kind: SettingKind::RoleGrants { max_items: 16 },
        class: SettingClass::Security,
        default: SettingDefault::EmptyList,
        app_layer: false,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    security_spec(
        PATHS_WORK_DIR,
        "the folder for new projects and worktrees; never on C:",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        TOOLS_DIR,
        "the folder optional tools install into; empty uses the Installed tools default",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        PLUGINS_DIR,
        "the folder plugins install into; never on C: unless you chose it",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        EVIDENCE_TOOL_NODE,
        "where Node is for REA; empty uses Forge's own install",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        EVIDENCE_TOOL_GHIDRA,
        "the Ghidra folder REA may use; empty means not installed",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        EVIDENCE_TOOL_JDK,
        "the JDK folder REA may use; empty means not installed",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        EVIDENCE_TOOL_APKTOOL,
        "where apktool is for REA; empty means not installed",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        EVIDENCE_TOOL_JADX,
        "where jadx is for REA; empty means not installed",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    security_spec(
        EVIDENCE_TOOL_ADB,
        "where adb is, only needed for a device; empty means not installed",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    SettingSpec {
        key: SEO_CRAWL_MAX_PAGES,
        help: "most pages one SEO audit crawls on a site",
        kind: SettingKind::Number {
            min: 10,
            max: 5_000,
        },
        class: SettingClass::Ordinary,
        default: SettingDefault::Number(500),
        app_layer: true,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    SettingSpec {
        key: SEO_CRAWL_RATE,
        help: "most requests per second an SEO audit sends to a site",
        kind: SettingKind::Number { min: 1, max: 10 },
        class: SettingClass::Ordinary,
        default: SettingDefault::Number(2),
        app_layer: true,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    security_spec(
        AUTOMATIONS_WEBHOOK,
        "let On workflows with a webhook trigger receive calls on 127.0.0.1",
        SettingKind::Flag,
        SettingDefault::Flag(false),
    ),
    security_spec(
        AUTOMATIONS_WEBHOOK_PORT,
        "the loopback port the automations webhook listens on",
        SettingKind::Number {
            min: 1024,
            max: 65_535,
        },
        SettingDefault::Number(47_615),
    ),
    security_spec(
        UPDATES_AUTO_CHECK,
        "check once a day whether a newer Forge exists; off means Forge never asks",
        SettingKind::Flag,
        SettingDefault::Flag(false),
    ),
    security_spec(
        START_AT_SIGN_IN,
        "start Forge in the background when you sign in to this computer; off removes the entry from the operating system",
        SettingKind::Flag,
        SettingDefault::Flag(false),
    ),
    app_spec(
        CRASH_KEEP,
        "how many crash reports Forge keeps on this computer",
        SettingKind::Number { min: 1, max: 50 },
        SettingDefault::Number(10),
        false,
    ),
    SettingSpec {
        key: INDEX_BACKEND,
        help: "which code index a project uses: index3d (built in), codegraph or none",
        kind: SettingKind::Choice(INDEX_BACKEND_CHOICES),
        class: SettingClass::Ordinary,
        default: SettingDefault::Choice("index3d"),
        app_layer: true,
        project_layer: true,
        live: true,
        agent_app: false,
    },
    app_spec(
        NOTIFY_FINISHED,
        "tell me when an agent finishes work in a project I am not looking at",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    app_spec(
        NOTIFY_NEEDS_YOU,
        "tell me when an agent needs an approval or an answer from me, or an automation fails",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    app_spec(
        ASSISTANT_VOICE,
        "read the assistant's answers aloud while its screen is open",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    app_spec(
        ASSISTANT_VOICE_NAME,
        "the voice that reads the assistant's answers: human:<id> is a downloaded voice, any other id is one of the computer's; unset picks one",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
        false,
    ),
    app_spec(
        ASSISTANT_VOICE_RATE,
        "how fast the assistant's voice reads, in percent of its normal speed",
        SettingKind::Number { min: 60, max: 180 },
        SettingDefault::Number(100),
        false,
    ),
    app_spec(
        ASSISTANT_NAME,
        "what the assistant is called: one line of plain text, up to 24 characters",
        SettingKind::Text {
            max_len: ASSISTANT_NAME_MAX,
        },
        SettingDefault::Text(ASSISTANT_NAME_DEFAULT),
        true,
    ),
    security_spec(
        ASSISTANT_LISTEN,
        "the microphone opens when a conversation with the assistant starts",
        SettingKind::Flag,
        SettingDefault::Flag(true),
    ),
    security_spec(
        ASSISTANT_MICROPHONE,
        "the id of the microphone a conversation uses; unset is the computer's choice",
        SettingKind::Text { max_len: 260 },
        SettingDefault::Unset,
    ),
    app_spec(
        ASSISTANT_SAY_DONE,
        "the assistant says when work is done, also while muted",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    app_spec(
        ASSISTANT_CATCH_UP,
        "the assistant catches you up when you come back",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    app_spec(
        ASSISTANT_IDLE_OFF,
        "the microphone turns off after 5 minutes without a word",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    app_spec(
        ASSISTANT_STOP_AT,
        "while the assistant works alone, no new turn starts once this share of the 5-hour limit is used, in percent",
        SettingKind::Number { min: 10, max: 100 },
        SettingDefault::Number(80),
        false,
    ),
    app_spec(
        KEEP_AWAKE,
        "keep this computer awake while an agent works",
        SettingKind::Flag,
        SettingDefault::Flag(true),
        false,
    ),
    security_spec(
        ASSISTANT_PERMISSIONS,
        "what the assistant and the chats it starts do without asking: ask (asks like any chat), careful (asks only before sending out, deleting for good, installing or using another program), full (never asks)",
        SettingKind::Choice(ASSISTANT_PERMISSION_CHOICES),
        SettingDefault::Choice(ASSISTANT_CAREFUL),
    ),
    security_spec(
        PC_CONTROL,
        if cfg!(windows) {
            "your chats may ask to read and press in one open Windows app at a time"
        } else {
            "your chats may ask to read and press in one open app at a time"
        },
        SettingKind::Flag,
        SettingDefault::Flag(false),
    ),
    security_spec(
        FULL_CONTROL,
        "every agent in every project works without asking; secrets, remote access and permissions stay with people",
        SettingKind::Flag,
        SettingDefault::Flag(false),
    ),
];

const THEME_NAME: SettingKind = SettingKind::Named {
    max_len: 128,
    list: NamedList::Themes,
};

const fn app_spec(
    key: &'static str,
    help: &'static str,
    kind: SettingKind,
    default: SettingDefault,
    agent_app: bool,
) -> SettingSpec {
    SettingSpec {
        key,
        help,
        kind,
        class: SettingClass::Ordinary,
        default,
        app_layer: true,
        project_layer: false,
        live: true,
        agent_app,
    }
}

const fn security_spec(
    key: &'static str,
    help: &'static str,
    kind: SettingKind,
    default: SettingDefault,
) -> SettingSpec {
    SettingSpec {
        key,
        help,
        kind,
        class: SettingClass::Security,
        default,
        app_layer: true,
        project_layer: false,
        live: true,
        agent_app: false,
    }
}

pub fn setting(key: &str) -> Option<&'static SettingSpec> {
    SETTINGS.iter().find(|spec| spec.key == key)
}

pub fn keys() -> Vec<&'static str> {
    SETTINGS.iter().map(|spec| spec.key).collect()
}

pub fn expected(spec: &SettingSpec) -> String {
    match spec.kind {
        SettingKind::Text { max_len } => {
            format!("one line of text up to {max_len} characters (`text`)")
        }
        SettingKind::Number { min, max } => {
            format!("a whole number from {min} to {max} (`number`)")
        }
        SettingKind::Flag => "true or false (`flag`)".to_owned(),
        SettingKind::List { max_items, max_len } => {
            format!("a list of up to {max_items} lines of up to {max_len} characters each (`list`)")
        }
        SettingKind::Choice(choices) => format!("one of {} (`text`)", choices.join(", ")),
        SettingKind::Named { max_len, list } => format!(
            "the name of an installed {} up to {max_len} characters (`text`)",
            list.what()
        ),
        SettingKind::RoleGrants { max_items } => format!(
            "a list of up to {max_items} lines role=none|read|write|project, one per role (`list`)"
        ),
    }
}

fn one_line(text: &str, max_len: u32) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= max_len as usize
        && !text.chars().any(char::is_control)
}

pub fn check_value(spec: &SettingSpec, value: &serde_json::Value) -> Result<(), String> {
    let ok = match spec.kind {
        SettingKind::Text { max_len } => value.as_str().is_some_and(|t| one_line(t, max_len)),
        SettingKind::Number { min, max } => {
            value.as_i64().is_some_and(|n| (min..=max).contains(&n))
        }
        SettingKind::Flag => value.is_boolean(),
        SettingKind::List { max_items, max_len } => value.as_array().is_some_and(|items| {
            items.len() <= max_items as usize
                && items
                    .iter()
                    .all(|item| item.as_str().is_some_and(|t| one_line(t, max_len)))
        }),
        SettingKind::Choice(choices) => value.as_str().is_some_and(|t| choices.contains(&t)),
        SettingKind::Named { max_len, .. } => value
            .as_str()
            .is_some_and(|t| one_line(t, max_len) && t.trim() == t),
        SettingKind::RoleGrants { max_items } => value.as_array().is_some_and(|items| {
            let mut roles = Vec::with_capacity(items.len());
            items.len() <= max_items as usize
                && items.iter().all(|item| {
                    item.as_str().and_then(role_grant).is_some_and(|(role, _)| {
                        let fresh = !roles.contains(&role);
                        roles.push(role);
                        fresh
                    })
                })
        }),
    };
    let ok = ok
        && (spec.key != ASSISTANT_NAME
            || value
                .as_str()
                .is_some_and(|t| t.trim() == t && !t.contains(['\u{2028}', '\u{2029}'])));
    if ok { Ok(()) } else { Err(expected(spec)) }
}

pub fn default_value(spec: &SettingSpec) -> serde_json::Value {
    match spec.default {
        SettingDefault::Unset => serde_json::Value::Null,
        SettingDefault::Text(text) | SettingDefault::Choice(text) => text.into(),
        SettingDefault::Number(n) => n.into(),
        SettingDefault::Flag(flag) => flag.into(),
        SettingDefault::EmptyList => serde_json::Value::Array(Vec::new()),
    }
}

pub fn resolve(
    spec: &SettingSpec,
    app: Option<&serde_json::Value>,
    project: Option<&serde_json::Value>,
) -> (serde_json::Value, SettingSource) {
    let usable = |value: Option<&serde_json::Value>, allowed: bool| {
        value
            .filter(|v| allowed && check_value(spec, v).is_ok())
            .cloned()
    };
    if let Some(value) = usable(project, spec.project_layer) {
        return (value, SettingSource::Project);
    }
    if let Some(value) = usable(app, spec.app_layer) {
        return (value, SettingSource::App);
    }
    (default_value(spec), SettingSource::Default)
}
