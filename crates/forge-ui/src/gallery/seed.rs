use std::collections::BTreeMap;
use std::path::PathBuf;

use forge_core::ProjectId;
use forge_core::agent::{EffortLevel, ModelId};
use forge_core::engine::EngineKind;
use forge_core::hydra::RoleId;
use forge_core::ipc::ModelInfo;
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
        setting("pair.default", json!("optimus"), false),
        setting("skills.off", json!(["typescript-best-practices", "blog-voice"]), false),
        setting("agents.appearance", json!(true), false),
        setting("mcp.agent_add", json!("ask"), false),
        setting("automations.webhook", json!(false), true),
        setting("automations.webhook_port", json!(47615), true),
        setting("crash.keep", json!(10), false),
        setting("pc.control", json!(true), true),
    ]})
}

fn spec(engine: &str, model: Option<&str>, effort: &str) -> Value {
    json!({"engine": engine, "model": model, "effort": effort})
}

fn pair(id: &str, label: &str, built_in: bool, roles: Value, max: u8) -> Value {
    let lead = spec("claude", Some("opus"), "high");
    json!({
        "id": id, "label": label, "built_in": built_in, "lead": "claude opus high", "roles": {},
        "lead_spec": lead, "role_specs": roles, "max_heads": max,
        "rev": if built_in { Value::Null } else { json!(4) },
    })
}

fn pairs() -> Value {
    let worker = spec("claude", Some("sonnet"), "high");
    let checker = spec("codex", None, "medium");
    let architect = spec("claude", Some("opus"), "high");
    json!({"pairs": [
        pair("optimus", "Optimus", false, json!({
            "careful-worker": worker, "strict-checker": checker, "architect": architect,
        }), 3),
        pair("night-crew", "Night crew", false, json!({"careful-worker": worker}), 2),
        pair("opus-codex", "Opus + Codex", true, json!({"worker": checker}), 2),
    ]})
}

struct Sample {
    id: &'static str,
    name: &'static str,
    purpose: &'static str,
    at: &'static str,
    pack: Option<&'static str>,
    skills: &'static [&'static str],
}

const fn sample(
    id: &'static str,
    name: &'static str,
    purpose: &'static str,
    at: &'static str,
) -> Sample {
    Sample {
        id,
        name,
        purpose,
        at,
        pack: None,
        skills: &[],
    }
}

const fn listing(mut agent: Sample, skills: &'static [&'static str]) -> Sample {
    agent.skills = skills;
    agent
}

const fn from_pack(mut agent: Sample) -> Sample {
    agent.pack = Some("engineering");
    agent
}

const AGENTS: [Sample; 10] = [
    sample(
        "screen-builder",
        "Screen builder for the marketing pages",
        "Builds screens from an approved design",
        "yours",
    ),
    listing(
        sample(
            "careful-worker",
            "Careful worker",
            "Builds one clear piece of work and proves it",
            "yours",
        ),
        &[
            "engineering-principles",
            "tdd",
            "blast-radius",
            "typescript-best-practices",
        ],
    ),
    listing(
        sample(
            "strict-checker",
            "Strict checker",
            "Tries to break it, fixes nothing",
            "yours",
        ),
        &["tdd", "blast-radius"],
    ),
    listing(
        sample(
            "release-notes-writer",
            "Release notes writer",
            "Turns merged work into plain notes",
            "project",
        ),
        &["release-notes"],
    ),
    from_pack(sample(
        "adversarial-reviewer",
        "Adversarial reviewer",
        "Tries to break a change, reports only what it proved",
        "pack",
    )),
    from_pack(sample(
        "comment-reviewer",
        "Comment reviewer",
        "Finds comments that only repeat the code",
        "pack",
    )),
    sample("worker", "Worker", "Builds", "built-in"),
    sample("tester", "Tester", "Writes and runs tests", "built-in"),
    sample("reviewer", "Reviewer", "Reads and reports", "built-in"),
    sample(
        "architect",
        "Architect",
        "Plans before a big change",
        "built-in",
    ),
];

fn role(agent: &Sample) -> Value {
    let prompt = match agent.id {
        "careful-worker" => {
            "Build exactly what the brief asks, in small edits. Read how the code around it works first. Write a failing test before a bug fix. Run only the tests you touched, and say what you did not check."
        }
        "architect" => {
            "Plan the change before any code: what to touch, in which order and what could break. Do not edit files."
        }
        _ => agent.purpose,
    };
    let mut role = json!({
        "id": agent.id, "name": agent.name, "purpose": agent.purpose, "at": agent.at,
        "edit": agent.id != "strict-checker", "index": true, "mcp": false, "mode": "build",
        "rev": 3, "pack": agent.pack,
        "prompt": prompt,
    });
    if !agent.skills.is_empty() {
        role["skills"] = json!(agent.skills);
    }
    if agent.skills.contains(&"typescript-best-practices") {
        role["missing"] = json!([{"name": "typescript-best-practices", "why": "off"}]);
    }
    role
}

fn roles() -> Value {
    json!({"roles": AGENTS.iter().map(role).collect::<Vec<_>>()})
}

/// The skills the engineering pack shows first, with the words the pictures use.
const FIRST_SKILLS: [(&str, &str); 5] = [
    (
        "engineering-principles",
        "Read before designing, changing, reviewing or calling a task done",
    ),
    ("tdd", "Failing test first, then the fix"),
    (
        "blast-radius",
        "Find what a change could break before it ships, and prove it is safe",
    ),
    (
        "typescript-best-practices",
        "Rules for types, narrowing and boundaries",
    ),
    ("unslop", "Remove the usual signs of machine-written text"),
];

fn skills() -> Value {
    let mut rows = vec![
        json!({"name": "release-notes", "description": "Write release notes from the merged branches", "at": "project", "off": false, "tokens": 120, "rev": 7}),
        json!({"name": "tidy-imports", "description": "Sort and prune imports in the files a change touches", "at": "yours", "off": false, "tokens": 64, "rev": 2}),
        json!({"name": "blog-voice", "description": "Match the tone of the existing blog posts", "at": "project", "off": true, "tokens": 90, "rev": 1}),
    ];
    let in_pack = |name: &str, description: &str| {
        json!({"name": name, "description": description, "at": "pack", "pack": "engineering",
               "off": name == "typescript-best-practices", "tokens": 80})
    };
    rows.extend(
        FIRST_SKILLS
            .iter()
            .map(|(name, about)| in_pack(name, about)),
    );
    if let Some(engineering) = forge_packs::pack("engineering") {
        rows.extend(
            pack_parts(engineering.skills, "description")
                .iter()
                .filter_map(|part| {
                    let name = part["name"].as_str()?;
                    let first = FIRST_SKILLS.iter().any(|(known, _)| *known == name);
                    let about = part["description"].as_str().unwrap_or_default();
                    (!first).then(|| in_pack(name, about))
                }),
        );
    }
    json!({ "skills": rows })
}

fn pack(pack: &forge_packs::Pack) -> Value {
    json!({
        "id": pack.id, "label": pack.label, "description": pack.description,
        "source": pack.source, "url": pack.url, "licence": pack.licence, "version": pack.version,
        "icon": pack.icon, "on": matches!(pack.id, "engineering" | "seo"),
        "skills": pack.skills.len(), "roles": pack.roles.len(),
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
        "switch_on": false, "current": env!("CARGO_PKG_VERSION"), "install_dir": "D:\\Apps\\Forge",
        "last_check_ms": forge_core::now_ms() - DAY, "result": {"state": "never"},
        "checking": false,
    })
}

fn doctor() -> Value {
    json!({
        "report": 2,
        "forge": {"version": env!("CARGO_PKG_VERSION"), "build": "1a2b3c", "protocol": 30, "schema": 13,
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
        "updates": {"switch_on": false, "current": env!("CARGO_PKG_VERSION"), "install_dir": "D:/Apps/Forge",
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

/// The settings sample with engines that name their models, for Agents and pairs.
pub fn team_port(data_dir: &std::path::Path, base: FakePort) -> FakePort {
    let mut engines = crate::sample::engines();
    for engine in &mut engines {
        engine.installed = true;
        if engine.kind == EngineKind::Claude {
            engine.models = [("opus", "Opus 5.6"), ("sonnet", "Sonnet 5.6")]
                .into_iter()
                .filter_map(|(id, name)| model(id, name))
                .collect();
        }
    }
    settings_port(data_dir, base).with_engines(engines)
}

fn model(id: &str, name: &str) -> Option<ModelInfo> {
    let level = |level: &str| EffortLevel::try_from(level).ok();
    Some(ModelInfo {
        id: ModelId::try_from(id).ok()?,
        name: name.to_owned(),
        efforts: ["low", "medium", "high", "max"]
            .into_iter()
            .filter_map(level)
            .collect(),
        default_effort: None,
        released: None,
    })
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
                json!({"version": env!("CARGO_PKG_VERSION"), "build": "1a2b3c4", "protocol": 30, "schema": 13,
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
    for agent in &AGENTS {
        port = port.with_read_of("role", agent.id, read(role(agent)));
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
