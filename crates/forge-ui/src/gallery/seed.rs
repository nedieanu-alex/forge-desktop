use std::collections::BTreeMap;
use std::path::PathBuf;

use forge_core::ProjectId;
use forge_core::hydra::RoleId;
use forge_core::ipc_m8::{
    Consumer, LibraryReply, McpName, McpServerDoc, RuleId, SecretKind, VaultName,
};
use forge_core::ipc_plugins::{
    EntryRow, GrantRow, GrantState, PluginId, PluginRow, PluginState, Trust,
};
use forge_core::ipc_remote::{
    DeviceId, DeviceRow, IfaceKind, InterfaceRow, Listening, RemoteConfig, RemoteMode,
    RemoteSettings, RemoteStatus,
};
use forge_core::surface::{Class, ReadOutcome};
use forge_core::views_m8::{
    CatalogKind, GrantValue, GrantsView, ImportEntry, McpCatalogRow, McpServerRow, Origin, RuleRow,
    TestResult, VaultRow,
};
use serde_json::{Value, json};

use crate::agent::FakePort;

const DAY: i64 = 86_400_000;

fn read(data: Value) -> ReadOutcome {
    ReadOutcome {
        text: String::new(),
        data,
        rev: 1,
        more: None,
    }
}

fn setting(key: &str, value: Value, security: bool) -> Value {
    json!({"key": key, "value": value, "source": "app", "security": security, "live": true, "rev": 1})
}

fn settings() -> Value {
    json!({"project": 1, "rev": 1, "rows": [
        setting("index.backend", json!("index3d"), false),
        setting("pair.default", json!("opus-codex"), false),
        setting("agents.appearance", json!(true), false),
        setting("mcp.agent_add", json!("ask"), false),
        setting("automations.webhook", json!(false), true),
        setting("automations.webhook_port", json!(47615), true),
        setting("crash.keep", json!(10), false),
        setting("pc.control", json!(true), true),
    ]})
}

fn pairs() -> Value {
    json!({"pairs": [
        {
            "id": "opus-codex", "label": "Opus + Codex", "built_in": true,
            "lead": "claude opus", "roles": {"worker": "codex medium"},
            "lead_spec": {"engine": "claude", "model": "opus", "effort": null},
            "role_specs": {"worker": {"engine": "codex", "model": null, "effort": "medium"}},
            "max_heads": 2, "rev": null,
        },
        {
            "id": "review-squad", "label": "Review squad", "built_in": false,
            "lead": "claude opus high",
            "roles": {"reviewer": "claude opus high", "tester": "claude sonnet medium"},
            "lead_spec": {"engine": "claude", "model": "opus", "effort": "high"},
            "role_specs": {
                "reviewer": {"engine": "claude", "model": "opus", "effort": "high"},
                "tester": {"engine": "claude", "model": "sonnet", "effort": "medium"},
            },
            "max_heads": 3, "rev": 4,
        },
    ]})
}

fn role(id: &str, name: &str, purpose: &str, at: &str, edit: bool) -> Value {
    json!({
        "id": id, "name": name, "purpose": purpose, "at": at, "edit": edit,
        "index": true, "mcp": false, "mode": "ask", "rev": 3,
        "prompt": "Read the diff and the tests it touches. Report what is wrong and why.",
    })
}

fn roles() -> Value {
    json!({"roles": [
        role("reviewer", "Reviewer", "Reads a diff and reports problems; never edits", "built-in", false),
        role("tester", "Tester", "Writes and runs tests for a change", "built-in", true),
        role("docs-writer", "Docs writer", "Keeps the README and guides true", "project", true),
    ]})
}

fn skills() -> Value {
    json!({"skills": [
        {"name": "release-notes", "description": "Write release notes from the merged branches", "at": "project", "off": false, "tokens": 120, "rev": 7},
        {"name": "tidy-imports", "description": "Sort and prune imports in the files a change touches", "at": "yours", "off": false, "tokens": 64, "rev": 2},
        {"name": "blog-voice", "description": "Match the tone of the existing blog posts", "at": "project", "off": true, "tokens": 90, "rev": 1},
    ]})
}

fn pack(pack: &forge_packs::Pack) -> Value {
    json!({
        "id": pack.id, "label": pack.label, "description": pack.description,
        "source": pack.source, "url": pack.url, "licence": pack.licence, "version": pack.version,
        "icon": pack.icon, "on": matches!(pack.id, "engineering" | "seo"),
    })
}

fn packs() -> Value {
    json!({"packs": forge_packs::packs().iter().map(pack).collect::<Vec<_>>()})
}

fn pack_parts(files: &[forge_packs::PackFile], key: &str) -> Vec<Value> {
    files
        .iter()
        .map(|file| {
            let about = file
                .text
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
                .map(str::trim);
            json!({"name": file.name, "description": about.unwrap_or_default()})
        })
        .collect()
}

fn pack_inside() -> Value {
    let Some(seo) = forge_packs::pack("seo") else {
        return Value::Null;
    };
    let mut inside = pack(seo);
    inside["note"] = json!(seo.note);
    inside["licence_text"] = json!(seo.licence_text);
    inside["skills"] = json!(pack_parts(seo.skills, "description"));
    inside["roles"] = json!(pack_parts(seo.roles, "purpose"));
    inside
}

fn found_skills() -> LibraryReply {
    let entry = |name: &str, description: &str, problem: Option<&str>| ImportEntry {
        name: name.to_owned(),
        description: description.to_owned(),
        problem: problem.map(str::to_owned),
    };
    LibraryReply::Found {
        entries: vec![
            entry(
                "changelog",
                "Write the changelog from the merged branches",
                None,
            ),
            entry("review-checklist", "Review a diff before merging", None),
            entry("tidy-imports", "", Some("already there")),
            entry("notes", "", Some("it has no description line at the top")),
        ],
        left_out: 3,
    }
}

fn grants() -> Option<Value> {
    let view = GrantsView {
        project: ProjectId(1),
        project_value: GrantValue::Write,
        roles: vec![(RoleId::try_from("reviewer").ok()?, GrantValue::Read)],
        leads: false,
        effective: GrantValue::Write,
        why: "the project value applies".to_owned(),
        rules: vec![RuleRow {
            id: RuleId(1),
            action: "session.delete".to_owned(),
            project: ProjectId(1),
            role: None,
            session: None,
            expires_ms: Some(forge_core::now_ms() + 6 * DAY),
            created_ms: forge_core::now_ms() - DAY,
            created_by: "user".to_owned(),
        }],
    };
    serde_json::to_value(view).ok()
}

fn mcp_servers() -> Option<Value> {
    let server = |name: &str, command: &str, tools: u32, tokens: u32, origin: Origin| {
        let name = McpName::try_from(name).ok()?;
        Some(McpServerRow {
            name: name.clone(),
            doc: McpServerDoc {
                name,
                command: command.to_owned(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
            origin,
            enabled: true,
            tools,
            tokens,
            last_test: Some(TestResult {
                at_ms: forge_core::now_ms() - 2 * 3_600_000,
                ok: true,
                tools,
                read_only: tools,
                tokens,
                error: None,
                log: None,
            }),
            reason: None,
            rev: 1,
        })
    };
    let rows = [
        server("github", "github-mcp", 18, 2_640, Origin::Person)?,
        server("docs-search", "docs-search-mcp", 4, 610, Origin::Store)?,
    ];
    Some(json!({"servers": rows}))
}

fn mcp_catalog() -> Option<Value> {
    let entry = |entry: &str, description: &str, installed: bool| {
        Some(McpCatalogRow {
            entry: entry.to_owned(),
            name: McpName::try_from(entry).ok()?,
            description: description.to_owned(),
            kind: CatalogKind::Binary,
            installed,
        })
    };
    let rows = [
        entry("github", "Issues, PRs and repos", true)?,
        entry("docs-search", "Search the docs you point it at", true)?,
        entry("browser-tools", "Console and network from a page", false)?,
    ];
    Some(json!({"entries": rows}))
}

fn installs() -> Value {
    json!({"total": 2, "rows": [
        {"tool": "codegraph", "version": "1.6.7", "path": "D:\\ForgeTools\\codegraph",
         "bytes": 56_623_104u64, "removable": true},
        {"tool": "chrome-for-testing", "version": "131.0", "path": "D:\\ForgeTools\\chrome",
         "bytes": 412_000_000u64, "removable": true},
    ]})
}

fn bench_reports() -> ReadOutcome {
    ReadOutcome {
        text: "bench.reports\n2026-12-14 sample · claude sonnet".into(),
        data: json!({"rows": [{
            "date": "2026-12-14", "name": "sample", "synthetic": true, "engine": "claude",
            "model": "sonnet", "runs": 3, "tasks": 36, "verdict": "won",
            "headline": "sample run", "path": "bench/reports/2026-12-14-sample.md"
        }]}),
        rev: 1,
        more: None,
    }
}

fn agent_tools() -> Value {
    json!({
        "kinds": [
            {"kind": "build", "tokens": 1880, "tools": [
                {"name": "forge_find", "tokens": 300}, {"name": "forge_read", "tokens": 380},
                {"name": "forge_do", "tokens": 400}]},
            {"kind": "plan", "tokens": 1610, "tools": [{"name": "forge_find", "tokens": 300}]},
            {"kind": "ask", "tokens": 1610, "tools": [{"name": "forge_find", "tokens": 300}]},
            {"kind": "head", "tokens": 2470, "tools": [{"name": "subagent_spawn", "tokens": 90}]},
        ],
        "features": [{"name": "ui drive", "tokens": 680}],
    })
}

fn plan_usage() -> Value {
    json!({
        "engines": [
            {"engine": "Claude Code", "turns": 7, "input_tokens": 1_820_000u64, "output_tokens": 214_000u64},
            {"engine": "Codex", "turns": 2, "input_tokens": 640_000u64, "output_tokens": 88_000u64},
        ],
        "rows": [
            {"engine": "Claude Code", "session": 1, "turns": 5, "input_tokens": 640_000u64, "output_tokens": 71_000u64},
            {"engine": "Codex", "session": 4, "turns": 2, "input_tokens": 640_000u64, "output_tokens": 88_000u64},
        ],
    })
}

fn updates() -> Value {
    json!({
        "switch_on": false, "current": "0.1.0", "install_dir": "D:\\Apps\\Forge",
        "last_check_ms": forge_core::now_ms() - DAY, "result": {"state": "never"},
        "checking": false,
    })
}

fn doctor() -> Value {
    json!({
        "report": 2,
        "forge": {"version": "0.1.0", "build": "1a2b3c", "protocol": 30, "schema": 13,
                  "os": "windows", "arch": "x86_64", "dev_ui_drive": false},
        "paths": {"data_dir": "D:/ForgeData", "source": "default",
                  "exe_dir": "D:/Apps/Forge", "pointer_file": "D:/Apps/Forge/forge-data-dir.txt",
                  "on_system_drive": false, "db": "D:/ForgeData/forge.db",
                  "install_dir": "D:/Apps/Forge", "installed": true,
                  "free_data_bytes": 212_000_000_000u64, "free_install_bytes": null,
                  "data_bytes": 38_000_000u64, "logs_bytes": 1_000_000u64, "tmp_bytes": 0,
                  "walk_capped": false},
        "ipc": {"endpoint": "forge-ipc", "state": "running", "pid": 4120, "clients": 2, "detail": null},
        "store": {"exists": true, "schema_version": 13, "supported": 13, "journal_mode": "wal",
                  "quick_check_ok": true, "error": null},
        "engines": [
            {"kind": "claude", "command": "claude", "installed": true, "version": "2.1", "state": "ready"},
            {"kind": "codex", "command": "codex", "installed": true, "version": "0.9", "state": "ready"},
        ],
        "vault": {"state": "opens", "entries": 2},
        "tools": [],
        "web": {"webview": "131.0", "chrome": "not used"},
        "remote": null,
        "updates": {"switch_on": false, "current": "0.1.0", "install_dir": "D:/Apps/Forge",
                    "result": {"state": "never"}, "checking": false},
        "crashes": {"count": 0, "closed_unexpectedly": false, "newest": null},
        "problems": [],
    })
}

fn plugin(
    name: &str,
    display: &str,
    version: &str,
    enabled: bool,
    state: PluginState,
) -> Option<PluginRow> {
    Some(PluginRow {
        id: PluginId::try_from(name).ok()?,
        version: version.to_owned(),
        display_name: display.to_owned(),
        description: String::new(),
        publisher: Some("acme-tools".to_owned()),
        trust: Trust::Signed {
            name: "acme-tools".to_owned(),
            key: "ed25519:AAAA".to_owned(),
        },
        source: PathBuf::from("D:/dev").join(name),
        enabled,
        state,
        tools: Vec::new(),
        commands: Vec::new(),
        panels: Vec::new(),
        mcp_servers: Vec::new(),
        shown_only: Vec::new(),
        grants: Vec::new(),
        held: None,
        data_bytes: 2048,
        rev: 1,
    })
}

fn entry(plugin: &str, tool: &str, title: &str, class: Class, grant: GrantState) -> EntryRow {
    let suffix = format!("{class:?}").to_lowercase();
    EntryRow {
        id: format!("plugin.{plugin}.{tool}"),
        title: title.to_owned(),
        class,
        key: format!("tool:{tool}:{suffix}"),
        grant,
    }
}

fn plugins() -> Vec<PluginRow> {
    let mut rows = Vec::new();
    if let Some(mut notes) = plugin(
        "release-notes",
        "Release notes",
        "1.2.0",
        true,
        PluginState::Ready,
    ) {
        notes.tools = vec![
            entry(
                "release-notes",
                "draft",
                "Write a draft",
                Class::Write,
                GrantState::Granted,
            ),
            entry(
                "release-notes",
                "publish",
                "Publish",
                Class::External,
                GrantState::Granted,
            ),
        ];
        notes.grants = vec![GrantRow {
            key: "project:read".to_owned(),
            what: "Read the open project".to_owned(),
            grant: GrantState::Granted,
            active: true,
        }];
        rows.push(notes);
    }
    if let Some(mut search) = plugin(
        "search-console",
        "Search Console",
        "0.3.2",
        false,
        PluginState::Off,
    ) {
        search.tools = vec![
            entry(
                "search-console",
                "query",
                "Query",
                Class::Read,
                GrantState::Pending,
            ),
            entry(
                "search-console",
                "stats",
                "Stats",
                Class::Read,
                GrantState::Pending,
            ),
        ];
        search.grants = vec![GrantRow {
            key: "net:https://searchconsole.googleapis.com".to_owned(),
            what: "Reach searchconsole.googleapis.com".to_owned(),
            grant: GrantState::Pending,
            active: true,
        }];
        rows.push(search);
    }
    rows
}

fn vault() -> Vec<VaultRow> {
    let row = |name: &str, kind: SecretKind, consumers: Vec<Consumer>, used: Option<i64>| {
        Some(VaultRow {
            name: VaultName::try_from(name).ok()?,
            kind,
            consumers,
            set_ms: forge_core::now_ms() - 20 * DAY,
            last_used_ms: used,
        })
    };
    let github = McpName::try_from("github").ok();
    [
        row(
            "github-token",
            SecretKind::McpSecret,
            github.into_iter().map(Consumer::Mcp).collect(),
            Some(forge_core::now_ms() - 3_600_000),
        ),
        row(
            "deploy-key",
            SecretKind::DeployKey,
            vec![Consumer::Remote],
            None,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn remote() -> RemoteSettings {
    let now = forge_core::now_ms();
    let config = RemoteConfig {
        mode: RemoteMode::Lan,
        ..RemoteConfig::default()
    };
    RemoteSettings {
        status: RemoteStatus {
            mode: RemoteMode::Lan,
            listening: Listening::On { tls: true },
            abilities: config.abilities.clone(),
            files: config.files,
            token_days: config.token_days,
            devices: vec![DeviceRow {
                id: DeviceId(1),
                name: "Phone".to_owned(),
                agent: "Chrome".to_owned(),
                paired_ms: now - 5 * DAY,
                last_seen_ms: Some(now - 600_000),
                expires_ms: now + 25 * DAY,
                active: true,
            }],
        },
        config,
        interfaces: vec![InterfaceRow {
            name: "Wi-Fi".to_owned(),
            addrs: vec!["192.168.1.20".to_owned()],
            kind: IfaceKind::Lan,
        }],
        url: Some("https://192.168.1.20:47630".to_owned()),
        fingerprint: None,
        pairing_until: None,
        pending: Vec::new(),
    }
}

pub fn settings_port(data_dir: &std::path::Path, base: FakePort) -> FakePort {
    let mut port = base
        .with_engines(crate::sample::engines())
        .with_plugins(plugins(), Some(PathBuf::from("D:/ForgeData/plugins")))
        .with_vault(vault())
        .with_remote(remote())
        .with_read(
            "app.version",
            read(
                json!({"version": "0.1.0", "build": "1a2b3c4", "protocol": 30, "schema": 13,
                        "data_dir": data_dir.display().to_string()}),
            ),
        )
        .with_read("settings", read(settings()))
        .with_read("themes", read(json!({"total": 0, "rows": []})))
        .with_read("icons", read(json!({"total": 0, "rows": []})))
        .with_read("pairs", read(pairs()))
        .with_read("roles", read(roles()))
        .with_read("skills", read(skills()))
        .with_read("packs", read(packs()))
        .with_library_reply(found_skills())
        .with_read("pack", read(pack_inside()))
        .with_read("plugins", read(json!({"rows": plugins()})))
        .with_read("installs", read(installs()))
        .with_read("bench.reports", bench_reports())
        .with_read("agent.tools", read(agent_tools()))
        .with_read("plan.usage", read(plan_usage()))
        .with_read("updates", read(updates()))
        .with_read("doctor", read(doctor()))
        .with_read(
            "crash.reports",
            read(json!({"total": 0, "rows": [], "name": null, "text": ""})),
        );
    if let Some(first) = roles()["roles"][0].as_object() {
        port = port.with_read("role", read(Value::Object(first.clone())));
    }
    if let Some(data) = grants() {
        port = port.with_read("grants", read(data));
    }
    if let Some(data) = mcp_servers() {
        port = port.with_read("mcp.servers", read(data));
    }
    if let Some(data) = mcp_catalog() {
        port = port.with_read("mcp.catalog", read(data));
    }
    port
}
