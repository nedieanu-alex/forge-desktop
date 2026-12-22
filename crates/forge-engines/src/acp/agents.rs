use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use forge_core::acp::{AgentId, AgentOrigin, UserAgent};
use serde::Deserialize;
use serde_json::Value;

use crate::detect::CliDetector;
use crate::resolve::ResolvedProgram;

pub const REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
pub const PINNED_REGISTRY: &[u8] = include_bytes!("../../data/acp-registry.json");
const ALIASES: &[u8] = include_bytes!("../../data/acp-aliases.json");

const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REGISTRY_ARGS: usize = 16;
const NATIVE_AGENT_IDS: [&str; 2] = ["claude-acp", "codex-acp"];
const DENIED_ARG_PARTS: [&str; 5] = [
    "bypass",
    "yolo",
    "dangerously",
    "skip-permissions",
    "--force",
];
const USER_ID_PREFIX: &str = "user-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueAgent {
    pub id: AgentId,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub website: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub binary: Option<BinaryEntry>,
    pub runner: Option<String>,
    pub npx: Option<PackageRun>,
    pub uvx: Option<PackageRun>,
    pub listed_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRun {
    pub package: String,
    pub args: Vec<String>,
}

#[derive(Deserialize)]
struct Alias {
    commands: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryEntry {
    pub cmd: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpLaunch {
    pub agent: AgentId,
    pub name: String,
    pub program: ResolvedProgram,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundAgent {
    pub agent: AgentId,
    pub name: String,
    pub origin: AgentOrigin,
    pub launch: Option<AcpLaunch>,
    pub not_installed_runner: Option<String>,
    pub website: Option<String>,
    pub version: Option<String>,
}

#[derive(Deserialize)]
struct RawRegistry {
    agents: Vec<Value>,
}

#[derive(Deserialize)]
struct RawAgent {
    id: String,
    name: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    website: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    distribution: RawDistribution,
}

#[derive(Deserialize, Default)]
struct RawDistribution {
    #[serde(default)]
    binary: BTreeMap<String, Value>,
    #[serde(default)]
    npx: Option<Value>,
    #[serde(default)]
    uvx: Option<Value>,
}

#[derive(Deserialize)]
struct RawPackage {
    package: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Deserialize)]
struct RawBinary {
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
}

pub fn platform_key() -> Option<&'static str> {
    let os = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        return None;
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        return None;
    };
    match (os, arch) {
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("windows", "aarch64") => Some("windows-aarch64"),
        ("darwin", "x86_64") => Some("darwin-x86_64"),
        ("darwin", "aarch64") => Some("darwin-aarch64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        _ => None,
    }
}

pub fn parse_registry(json: &[u8]) -> Result<Vec<CatalogueAgent>, serde_json::Error> {
    let raw: RawRegistry = serde_json::from_slice(json)?;
    let platform = platform_key();
    Ok(raw
        .agents
        .into_iter()
        .filter_map(|value| catalogue_agent(value, platform))
        .collect())
}

fn catalogue_agent(value: Value, platform: Option<&str>) -> Option<CatalogueAgent> {
    let raw: RawAgent = serde_json::from_value(value).ok()?;
    let id = AgentId::try_from(raw.id).ok()?;
    let mut binary_entries = raw.distribution.binary;
    let binary = platform
        .and_then(|key| binary_entries.remove(key))
        .and_then(|entry| serde_json::from_value::<RawBinary>(entry).ok())
        .map(|entry| BinaryEntry {
            cmd: entry.cmd,
            args: entry.args,
        });
    let npx = package_run(raw.distribution.npx.as_ref());
    let uvx = package_run(raw.distribution.uvx.as_ref());
    let runner = if raw.distribution.npx.is_some() {
        Some("npx".to_owned())
    } else if raw.distribution.uvx.is_some() {
        Some("uvx".to_owned())
    } else {
        None
    };
    Some(CatalogueAgent {
        id,
        name: raw.name,
        version: raw.version,
        description: raw.description,
        website: raw.website,
        repository: raw.repository,
        license: raw.license,
        binary,
        runner,
        npx,
        uvx,
        listed_only: false,
    })
}

pub fn with_pinned_launch_lines(
    downloaded: Vec<CatalogueAgent>,
    pinned: &[CatalogueAgent],
) -> Vec<CatalogueAgent> {
    downloaded
        .into_iter()
        .map(
            |agent| match pinned.iter().find(|known| known.id == agent.id) {
                Some(known) => CatalogueAgent {
                    binary: known.binary.clone(),
                    runner: known.runner.clone(),
                    npx: known.npx.clone(),
                    uvx: known.uvx.clone(),
                    ..agent
                },
                None => CatalogueAgent {
                    binary: None,
                    npx: None,
                    uvx: None,
                    listed_only: true,
                    ..agent
                },
            },
        )
        .collect()
}

pub fn cmd_file_stem(cmd: &str) -> Option<&str> {
    let name = cmd.rsplit(['/', '\\']).next()?;
    let stem = [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|ext| {
            let cut = name.len().checked_sub(ext.len())?;
            let tail = name.get(cut..)?;
            tail.eq_ignore_ascii_case(ext).then(|| name.get(..cut))?
        })
        .unwrap_or(name);
    let plain = stem
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    (plain && !stem.is_empty() && stem.chars().any(|c| c != '.')).then_some(stem)
}

fn registry_args_allowed(args: &[String]) -> bool {
    args.len() <= MAX_REGISTRY_ARGS
        && args.iter().all(|arg| {
            let lower = arg.to_ascii_lowercase();
            !arg.chars().any(char::is_control)
                && !DENIED_ARG_PARTS.iter().any(|part| lower.contains(part))
        })
}

fn is_legacy(agent: &CatalogueAgent) -> bool {
    agent.name.to_ascii_lowercase().contains("legacy")
}

pub fn find_agents(
    catalogue: &[CatalogueAgent],
    users: &[UserAgent],
    detector: &CliDetector,
) -> Vec<FoundAgent> {
    let mut order: Vec<usize> = (0..catalogue.len()).collect();
    order.sort_by_key(|&index| catalogue.get(index).is_some_and(is_legacy));

    let mut seen_programs: HashSet<String> = HashSet::new();
    let mut rows: Vec<(usize, FoundAgent)> = Vec::new();
    for index in order {
        let Some(agent) = catalogue.get(index) else {
            continue;
        };
        if NATIVE_AGENT_IDS.contains(&agent.id.as_str()) {
            continue;
        }
        let Some((row, key)) = registry_row(agent, detector) else {
            continue;
        };
        if let Some(key) = key
            && !seen_programs.insert(key)
        {
            continue;
        }
        rows.push((index, row));
    }
    rows.sort_by_key(|(index, _)| *index);

    let mut found: Vec<FoundAgent> = rows.into_iter().map(|(_, row)| row).collect();
    let mut user_ids: HashSet<AgentId> = HashSet::new();
    for user in users {
        let Some(row) = user_row(user, detector) else {
            tracing::warn!(name = %user.name, "user agent has no valid id");
            continue;
        };
        if user_ids.insert(row.agent.clone()) {
            found.push(row);
        }
    }
    found
}

fn registry_row(
    agent: &CatalogueAgent,
    detector: &CliDetector,
) -> Option<(FoundAgent, Option<String>)> {
    let mut row = FoundAgent {
        agent: agent.id.clone(),
        name: agent.name.clone(),
        origin: AgentOrigin::Registry,
        launch: None,
        not_installed_runner: None,
        website: agent.website.clone().or_else(|| agent.repository.clone()),
        version: agent.version.clone(),
    };
    if agent.listed_only {
        row.not_installed_runner = agent.runner.clone();
        return Some((row, None));
    }
    let mut key = None;
    let mut attempts: Vec<(&str, &[String])> = Vec::new();
    if let Some(binary) = &agent.binary {
        if !registry_args_allowed(&binary.args) {
            tracing::warn!(agent = %agent.id, "registry args refused");
            return None;
        }
        let Some(stem) = cmd_file_stem(&binary.cmd) else {
            tracing::warn!(agent = %agent.id, cmd = %binary.cmd, "registry cmd refused");
            return None;
        };
        key = Some(stem.to_ascii_lowercase());
        attempts.push((stem, &binary.args));
        if let Some(short) = strip_platform_suffix(stem) {
            attempts.push((short, &binary.args));
        }
    }
    let alias = aliases().get(agent.id.as_str());
    if let Some(alias) = alias
        && registry_args_allowed(&alias.args)
    {
        for command in &alias.commands {
            if let Some(stem) = cmd_file_stem(command) {
                attempts.push((stem, &alias.args));
            }
        }
    }
    let mut found = attempts
        .into_iter()
        .find_map(|(name, args)| Some((detector.resolve_program(name)?, args.to_vec())));
    if found.is_none()
        && let Some(npx) = &agent.npx
        && registry_args_allowed(&npx.args)
    {
        let package = npm_package_name(&npx.package);
        let names = npm_program_names(package);
        let shortest = names.last().copied();
        let program = match detector.resolve_npm_global(package, agent.id.as_str()) {
            Some(program) => Some((program, shortest)),
            None => names
                .into_iter()
                .find_map(|name| Some((detector.resolve_program(name)?, Some(name)))),
        };
        if let Some((program, name)) = program {
            key = name.map(str::to_ascii_lowercase);
            found = Some((program, npx.args.clone()));
        }
    }
    if found.is_none()
        && let Some(uvx) = &agent.uvx
        && registry_args_allowed(&uvx.args)
    {
        let package = uv_package_name(&uvx.package);
        found = cmd_file_stem(package)
            .and_then(|stem| detector.resolve_program(stem))
            .map(|program| (program, uvx.args.clone()));
    }
    match found {
        Some((program, args)) => {
            row.launch = Some(AcpLaunch {
                agent: agent.id.clone(),
                name: agent.name.clone(),
                program,
                args,
            });
        }
        None => {
            row.not_installed_runner = agent.runner.clone();
            if agent.binary.is_none() {
                row.not_installed_runner.as_ref()?;
            }
        }
    }
    Some((row, key))
}

fn aliases() -> &'static BTreeMap<String, Alias> {
    static TABLE: OnceLock<BTreeMap<String, Alias>> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_slice(ALIASES).unwrap_or_default())
}

fn package_run(value: Option<&Value>) -> Option<PackageRun> {
    let raw: RawPackage = serde_json::from_value(value?.clone()).ok()?;
    Some(PackageRun {
        package: raw.package,
        args: raw.args,
    })
}

fn npm_package_name(spec: &str) -> &str {
    match spec.rfind('@') {
        Some(at) if at > 0 => spec.get(..at).unwrap_or(spec),
        _ => spec,
    }
}

fn npm_program_names(package: &str) -> Vec<&str> {
    let own = package.rsplit('/').next().unwrap_or(package);
    let short = ["-cli", "-code"]
        .iter()
        .find_map(|suffix| own.strip_suffix(suffix));
    [Some(own), short]
        .into_iter()
        .flatten()
        .filter_map(cmd_file_stem)
        .filter(|name| name.len() >= 3)
        .filter(|name| {
            let name = name.to_ascii_lowercase();
            !GENERIC_STEMS.contains(&name.as_str()) && !OTHER_TOOLS.contains(&name.as_str())
        })
        .collect()
}

fn uv_package_name(spec: &str) -> &str {
    let end = spec
        .find(['=', '<', '>', '~', '!', '@', '[', ';', ' '])
        .unwrap_or(spec.len());
    spec.get(..end).unwrap_or(spec)
}

const GENERIC_STEMS: [&str; 7] = ["cli", "agent", "acp", "server", "app", "main", "code"];
const OTHER_TOOLS: [&str; 2] = ["bob", "nova"];
const PLATFORM_MARKERS: [&str; 17] = [
    "windows",
    "win32",
    "win64",
    "win",
    "darwin",
    "macos",
    "osx",
    "linux",
    "x86_64",
    "x86-64",
    "x64",
    "amd64",
    "arm64",
    "aarch64",
    "x86",
    "universal",
    "apple",
];

fn strip_platform_suffix(stem: &str) -> Option<&str> {
    let lower = stem.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let cut = (1..bytes.len()).find(|&at| {
        matches!(bytes.get(at - 1), Some(b'-' | b'_'))
            && PLATFORM_MARKERS.iter().any(|marker| {
                lower.get(at..).is_some_and(|rest| {
                    rest.strip_prefix(marker)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with(['-', '_', '.']))
                })
            })
    })?;
    let head = stem.get(..cut - 1)?;
    let generic = GENERIC_STEMS.contains(&head.to_ascii_lowercase().as_str());
    (head.len() >= 3 && !generic).then_some(head)
}

pub fn user_agent_id(name: &str) -> Option<AgentId> {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let max = AgentId::MAX_LEN - USER_ID_PREFIX.len();
    slug.truncate(max);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        return None;
    }
    AgentId::try_from(format!("{USER_ID_PREFIX}{slug}")).ok()
}

fn user_row(user: &UserAgent, detector: &CliDetector) -> Option<FoundAgent> {
    let agent = user_agent_id(&user.name)?;
    let command = user.command.trim();
    let program = if Path::new(command).is_absolute() {
        detector.resolve_program(command)
    } else {
        cmd_file_stem(command).and_then(|stem| detector.resolve_program(stem))
    };
    let launch = program.map(|program| AcpLaunch {
        agent: agent.clone(),
        name: user.name.clone(),
        program,
        args: user.args.clone(),
    });
    Some(FoundAgent {
        agent,
        name: user.name.clone(),
        origin: AgentOrigin::User,
        launch,
        not_installed_runner: None,
        website: None,
        version: None,
    })
}

pub async fn fetch_registry() -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(FETCH_TIMEOUT)
        .user_agent("Forge")
        .build()
        .map_err(|err| err.to_string())?;
    let mut response = client
        .get(REGISTRY_URL)
        .send()
        .await
        .map_err(|err| err.to_string())?
        .error_for_status()
        .map_err(|err| err.to_string())?;
    let too_large = || format!("registry is larger than {MAX_REGISTRY_BYTES} bytes");
    if response
        .content_length()
        .is_some_and(|len| len > MAX_REGISTRY_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| err.to_string())? {
        if body.len() + chunk.len() > MAX_REGISTRY_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    parse_registry(&body).map_err(|err| format!("registry did not parse: {err}"))?;
    Ok(body)
}
