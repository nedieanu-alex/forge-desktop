use serde::{Deserialize, Serialize};

use crate::settings::SETTINGS;

pub struct PageInfo {
    pub slug: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub keywords: &'static [&'static str],
}

pub struct SettingsSection {
    pub title: &'static str,
    pub summary: &'static str,
    pub parts: &'static [&'static str],
}

pub const SETTINGS_SECTIONS: [SettingsSection; 10] = [
    SettingsSection {
        title: "General",
        summary: "Startup, notifications, updates",
        parts: &["general", "updates"],
    },
    SettingsSection {
        title: "Appearance",
        summary: "Theme, density, text",
        parts: &["appearance"],
    },
    SettingsSection {
        title: "Engines",
        summary: "Claude, Codex, Gemini, Devin",
        parts: &["engines", "plan_usage"],
    },
    SettingsSection {
        title: "Agents and pairs",
        summary: "Who does the work",
        parts: &["agents"],
    },
    SettingsSection {
        title: "Skills",
        summary: "What agents know how to do",
        parts: &["skills"],
    },
    SettingsSection {
        title: "Tools",
        summary: "MCP servers and plugins",
        parts: &["mcp", "plugins", "agent_tools"],
    },
    SettingsSection {
        title: "Permissions",
        summary: "What needs your OK",
        parts: &["permissions"],
    },
    SettingsSection {
        title: "Project",
        summary: "Code index and automations",
        parts: &["code_index", "automations"],
    },
    SettingsSection {
        title: "Privacy",
        summary: "Vault and phone access",
        parts: &["vault", "remote"],
    },
    SettingsSection {
        title: "Installed tools",
        summary: "Where files and tools live",
        parts: &["install_map"],
    },
];

pub const SETTINGS_PAGES: [PageInfo; 16] = [
    PageInfo {
        slug: "general",
        title: "General",
        summary: "Engine, chat and projects",
        keywords: &[
            "engine",
            "chat",
            "project",
            "startup",
            "notify",
            "log",
            "dev command",
        ],
    },
    PageInfo {
        slug: "appearance",
        title: "Appearance",
        summary: "Themes, icons, fonts",
        keywords: &[
            "theme", "dark", "light", "icons", "font", "density", "motion", "color",
        ],
    },
    PageInfo {
        slug: "engines",
        title: "Engines",
        summary: "Claude Code, Codex, API keys",
        keywords: &[
            "claude", "codex", "cursor", "model", "api key", "login", "cli",
        ],
    },
    PageInfo {
        slug: "agents",
        title: "Agents and pairs",
        summary: "Who does the work",
        keywords: &[
            "role", "head", "agent", "acp", "custom", "hydra", "lead", "recipe", "team", "pair",
        ],
    },
    PageInfo {
        slug: "skills",
        title: "Skills",
        summary: "The /name library",
        keywords: &["skill", "slash", "command", "library"],
    },
    PageInfo {
        slug: "mcp",
        title: "MCP servers",
        summary: "Tools every turn gets",
        keywords: &["mcp", "server", "tool", "protocol"],
    },
    PageInfo {
        slug: "plugins",
        title: "Plugins",
        summary: "What plugins add",
        keywords: &["plugin", "extension", "panel", "signer"],
    },
    PageInfo {
        slug: "permissions",
        title: "Permissions",
        summary: "Grants, lead switch, rules",
        keywords: &[
            "grant", "allow", "rule", "approval", "access", "write", "read",
        ],
    },
    PageInfo {
        slug: "code_index",
        title: "Code index",
        summary: "3D index, CodeGraph, auto-sync",
        keywords: &["codegraph", "index", "sync", "search", "3d"],
    },
    PageInfo {
        slug: "agent_tools",
        title: "Agent tools",
        summary: "Safe edits, CLI tools",
        keywords: &[
            "tools",
            "cli",
            "safe edit",
            "ripgrep",
            "node",
            "jdk",
            "ghidra",
        ],
    },
    PageInfo {
        slug: "vault",
        title: "Vault",
        summary: "Saved logins for the browser",
        keywords: &["password", "login", "secret", "credential", "browser"],
    },
    PageInfo {
        slug: "plan_usage",
        title: "Plan usage",
        summary: "What is left per engine",
        keywords: &["usage", "tokens", "limit", "quota", "plan", "cost"],
    },
    PageInfo {
        slug: "install_map",
        title: "Installed tools",
        summary: "What Forge installed, where",
        keywords: &[
            "install",
            "install map",
            "folder",
            "disk",
            "move",
            "remove",
            "download",
        ],
    },
    PageInfo {
        slug: "automations",
        title: "Automations",
        summary: "Webhook triggers",
        keywords: &["webhook", "trigger", "schedule", "workflow", "port"],
    },
    PageInfo {
        slug: "remote",
        title: "Remote access",
        summary: "Phone pairing",
        keywords: &["phone", "pair", "qr", "remote", "device", "tunnel"],
    },
    PageInfo {
        slug: "updates",
        title: "Updates",
        summary: "Version, check for updates",
        keywords: &["update", "version", "release", "crash", "check"],
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingHit {
    pub page: String,
    pub title: String,
    pub key: Option<String>,
    pub summary: String,
}

/// The pairs had a page of their own; what still names it lands on the page it joined.
pub fn page(slug: &str) -> Option<&'static PageInfo> {
    let slug = match slug {
        "pairs" => "agents",
        other => other,
    };
    SETTINGS_PAGES.iter().find(|page| page.slug == slug)
}

pub fn page_for_key(key: &str) -> &'static str {
    const PREFIXES: [(&str, &str); 24] = [
        ("appearance.", "appearance"),
        ("ui.open_in", "general"),
        ("ui.", "appearance"),
        ("editor.", "appearance"),
        ("skills.", "skills"),
        ("packs.", "skills"),
        ("mcp.", "mcp"),
        ("plugins.", "plugins"),
        ("workspace.grant", "permissions"),
        ("pc.", "permissions"),
        ("pair.", "agents"),
        ("index.", "code_index"),
        ("automations.", "automations"),
        ("updates.", "updates"),
        ("crash.", "updates"),
        ("tools.", "install_map"),
        ("agents.", "agents"),
        ("evidence.tool.", "agent_tools"),
        ("paths.", "general"),
        ("session.", "general"),
        ("notify.", "general"),
        ("app.", "general"),
        ("seo.", "general"),
        ("log.", "general"),
    ];
    PREFIXES
        .iter()
        .find(|(prefix, _)| key.starts_with(prefix))
        .map_or("general", |(_, slug)| slug)
}

fn words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn page_score(info: &PageInfo, word: &str) -> u32 {
    if info.title.to_lowercase().contains(word) || info.slug.contains(word) {
        100
    } else if info.keywords.iter().any(|k| k.contains(word)) {
        60
    } else if info.summary.to_lowercase().contains(word) {
        30
    } else {
        0
    }
}

fn key_score(key: &str, help: &str, word: &str) -> u32 {
    if key.contains(word) {
        50
    } else if help.to_lowercase().contains(word) {
        20
    } else {
        0
    }
}

pub fn search(query: &str) -> Vec<SettingHit> {
    let words = words(query);
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u32, usize, SettingHit)> = Vec::new();
    for (order, info) in SETTINGS_PAGES.iter().enumerate() {
        let scores: Vec<u32> = words.iter().map(|w| page_score(info, w)).collect();
        if scores.iter().all(|s| *s > 0) {
            scored.push((
                scores.iter().sum::<u32>() + 1_000,
                order,
                SettingHit {
                    page: info.slug.to_owned(),
                    title: info.title.to_owned(),
                    key: None,
                    summary: info.summary.to_owned(),
                },
            ));
        }
    }
    for (order, spec) in SETTINGS.iter().enumerate() {
        if spec.key.starts_with("assistant.") {
            continue;
        }
        let slug = page_for_key(spec.key);
        let Some(info) = page(slug) else {
            continue;
        };
        let scores: Vec<u32> = words
            .iter()
            .map(|w| key_score(spec.key, spec.help, w).max(page_score(info, w) / 2))
            .collect();
        if scores.iter().all(|s| *s > 0) {
            scored.push((
                scores.iter().sum::<u32>(),
                SETTINGS_PAGES.len() + order,
                SettingHit {
                    page: info.slug.to_owned(),
                    title: info.title.to_owned(),
                    key: Some(spec.key.to_owned()),
                    summary: spec.help.to_owned(),
                },
            ));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, hit)| hit).collect()
}
