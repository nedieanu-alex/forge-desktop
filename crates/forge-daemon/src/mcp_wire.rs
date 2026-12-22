use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{
    CallRefusal, Consumer, EnvValue, McpCall, McpName, McpReply, McpServerDoc, VaultName,
};
use forge_core::settings::TOOLS_DIR;
use forge_core::surface::approval::{CARD_TEXT_MAX, card_lines, command_text};
use forge_core::surface::mcp::{HUB_CHANGED, PAGE, check_doc, origin_words};
use forge_core::surface::vault::HUB_CHANGED as VAULT_CHANGED;
use forge_core::views_m8::{McpCatalogRow, McpServerRow, Origin, TestResult};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_install::{InstallOptions, InstallSource, install_archive};
use forge_mcp::budget::tokens_of_json_bytes;
use forge_mcp::client::{McpClient, ServerCommand, ToolInfo};
use forge_paths::fence::ProcessFence;
use forge_paths::install_map::InstalledBy;
use forge_paths::project::ProjectDirs;
use forge_paths::resolve::reaches_system_drive;
use forge_store::McpServerRecord;
use forge_vault::Secret;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hub::blocking;
use crate::mcp_catalog::{self, CatalogEntry, Install};
use crate::server::{Shared, store_error};
use crate::surface_wire::agent_needs_approval;

pub(crate) const TEST_CAP: Duration = Duration::from_secs(20);
const LOG_MAX_BYTES: usize = 256 * 1024;
const REASON_MAX_CHARS: usize = 300;
const SECRET_MARK: &str = "<secret>";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredTool {
    pub(crate) name: String,
    pub(crate) read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredTest {
    #[serde(flatten)]
    pub(crate) result: TestResult,
    #[serde(default)]
    pub(crate) tool_names: Vec<StoredTool>,
    #[serde(default)]
    pub(crate) by_person: bool,
}

struct Probe {
    tools: Vec<ToolInfo>,
    error: Option<String>,
    stderr: String,
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: McpCall,
) -> Result<Reply, IpcError> {
    match call {
        McpCall::Launch { name, cap } => {
            crate::mcp_attach::launch(shared, name, cap)
                .await
                .map(|spec| Reply::Mcp {
                    reply: McpReply::Launch(spec),
                })
        }
        McpCall::List => servers(shared)
            .await
            .map(|rows| answer(McpReply::Servers(rows))),
        McpCall::Catalog => catalog(shared).await,
        McpCall::Add { doc, reason } => add(shared, actor, doc, reason).await,
        McpCall::Test { name, project } => test(shared, actor, name, project).await,
        McpCall::Enable { name, on } => enable(shared, actor, name, on).await,
        McpCall::Remove { name } => remove(shared, actor, name).await,
        McpCall::Install { entry, .. } => install(shared, actor, entry).await,
    }
}

fn answer(reply: McpReply) -> Reply {
    Reply::Mcp { reply }
}

fn refused(refusal: CallRefusal) -> Reply {
    answer(McpReply::Refused(refusal))
}

fn people_only(what: &str) -> Reply {
    refused(CallRefusal::PeopleOnly {
        why: format!(
            "an agent may {what} only after the user allows it on an approval card ({PAGE})"
        ),
    })
}

fn not_found(name: &McpName) -> Reply {
    refused(CallRefusal::NotFound {
        what: format!("MCP server `{}`", name.as_str()),
    })
}

fn origin_text(origin: &Origin) -> String {
    match origin {
        Origin::Person => "person".to_owned(),
        Origin::List => "list".to_owned(),
        Origin::BuiltIn => "built_in".to_owned(),
        Origin::Store => "store".to_owned(),
        Origin::Agent { session } => format!("agent:{}", session.0),
        Origin::Plugin { id } => format!("plugin:{id}"),
    }
}

fn origin_of(text: &str) -> Origin {
    match text.split_once(':') {
        Some(("agent", session)) => {
            session
                .parse()
                .map_or(Origin::Person, |session| Origin::Agent {
                    session: SessionId(session),
                })
        }
        Some(("plugin", id)) => Origin::Plugin { id: id.to_owned() },
        _ => match text {
            "list" => Origin::List,
            "built_in" => Origin::BuiltIn,
            "store" => Origin::Store,
            _ => Origin::Person,
        },
    }
}

pub(crate) fn agent_written(record: &McpServerRecord) -> bool {
    matches!(origin_of(&record.origin), Origin::Agent { .. })
}

pub(crate) fn has_vault_env(doc: &McpServerDoc) -> bool {
    doc.env
        .values()
        .any(|value| matches!(value, EnvValue::Vault { .. }))
}

fn by_text(actor: Option<SessionId>) -> String {
    actor.map_or_else(|| "user".to_owned(), |s| format!("session:{}", s.0))
}

pub(crate) fn stored_test(record: &McpServerRecord) -> Option<StoredTest> {
    record
        .test_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
}

fn row_of(record: &McpServerRecord) -> Option<McpServerRow> {
    let doc: McpServerDoc = serde_json::from_str(&record.doc_json).ok()?;
    if doc.name.as_str() != record.name {
        return None;
    }
    let last_test = stored_test(record).map(|stored| stored.result);
    let (tools, tokens) = last_test
        .as_ref()
        .filter(|result| result.ok)
        .map_or((0, 0), |result| (result.tools, result.tokens));
    Some(McpServerRow {
        name: doc.name.clone(),
        doc,
        origin: origin_of(&record.origin),
        enabled: record.enabled,
        tools,
        tokens,
        last_test,
        reason: record.reason.clone(),
        rev: record.rev,
    })
}

async fn record(shared: &Shared, name: &McpName) -> Result<Option<McpServerRecord>, IpcError> {
    let name = name.as_str().to_owned();
    blocking(&shared.store, move |s| s.mcp_server(&name))
        .await
        .map_err(|err| store_error(&err))
}

async fn live(
    shared: &Shared,
    name: &McpName,
) -> Result<Option<(McpServerRecord, McpServerRow)>, IpcError> {
    Ok(record(shared, name)
        .await?
        .and_then(|record| row_of(&record).map(|row| (record, row))))
}

pub(crate) async fn servers(shared: &Shared) -> Result<Vec<McpServerRow>, IpcError> {
    let records = blocking(&shared.store, |s| s.mcp_servers())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(records.iter().filter_map(row_of).collect())
}

async fn put(
    shared: &Shared,
    record: McpServerRecord,
    expected: Option<u64>,
) -> Result<Result<McpServerRecord, u64>, IpcError> {
    blocking(&shared.store, move |s| {
        Ok(s.put_mcp_server(&record, expected)?
            .map(|rev| McpServerRecord { rev, ..record }))
    })
    .await
    .map_err(|err| store_error(&err))
}

async fn changed(shared: &Shared, name: &McpName, change: &str, by: &str, enabled: Option<bool>) {
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: HUB_CHANGED.into(),
        payload: json!({
            "name": name,
            "change": change,
            "by": by,
            "enabled": enabled,
        }),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "MCP server change event could not be published");
    }
}

async fn saved(
    shared: &Shared,
    record: McpServerRecord,
    expected: Option<u64>,
    change: &str,
    actor: Option<SessionId>,
) -> Result<Result<McpServerRow, Reply>, IpcError> {
    let record = match put(shared, record, expected).await? {
        Ok(record) => record,
        Err(current) => return Ok(Err(refused(CallRefusal::Stale { current }))),
    };
    let Some(row) = row_of(&record) else {
        return Err(IpcError {
            code: IpcErrorCode::Internal,
            message: format!("MCP server `{}` could not be read back", record.name),
        });
    };
    changed(
        shared,
        &row.name,
        change,
        &by_text(actor),
        Some(row.enabled),
    )
    .await;
    Ok(Ok(row))
}

fn doc_json(doc: &McpServerDoc) -> Result<String, IpcError> {
    serde_json::to_string(doc).map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("MCP server could not be saved: {err}"),
    })
}

fn tidy_reason(reason: Option<String>) -> Option<String> {
    reason
        .map(|reason| {
            reason
                .trim()
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(REASON_MAX_CHARS)
                .collect::<String>()
        })
        .filter(|reason| !reason.is_empty())
}

async fn add(
    shared: &Shared,
    actor: Option<SessionId>,
    doc: McpServerDoc,
    reason: Option<String>,
) -> Result<Reply, IpcError> {
    if let Err(refusal) = check_doc(&doc) {
        return Ok(refused(refusal));
    }
    let reason = tidy_reason(reason);
    let existing = record(shared, &doc.name).await?;
    let current = existing
        .as_ref()
        .and_then(|record| row_of(record).map(|row| (record, row)));
    let origin = actor.map_or(Origin::Person, |session| Origin::Agent { session });
    if let Some((old, row)) = &current
        && row.doc == doc
    {
        if actor.is_some() || !agent_written(old) {
            return Ok(answer(McpReply::Added(row.clone())));
        }
        let accepted = McpServerRecord {
            origin: origin_text(&origin),
            reason: reason.or_else(|| old.reason.clone()),
            updated_ms: now_ms(),
            ..(*old).clone()
        };
        let expected = Some(old.rev);
        return Ok(
            match saved(shared, accepted, expected, "accepted", actor).await? {
                Ok(row) => answer(McpReply::Added(row)),
                Err(reply) => reply,
            },
        );
    }
    if actor.is_some()
        && existing
            .as_ref()
            .is_some_and(|old| origin_of(&old.origin) != origin)
    {
        return Ok(refused(CallRefusal::Exists {
            what: format!(
                "MCP server `{}`, which this session did not add,",
                doc.name.as_str()
            ),
        }));
    }
    let now = now_ms();
    let (created_ms, reason, change) = match current {
        Some((old, row)) => (old.created_ms, reason.or(row.reason), "changed"),
        None => (now, reason, "added"),
    };
    let next = McpServerRecord {
        name: doc.name.as_str().to_owned(),
        doc_json: doc_json(&doc)?,
        origin: origin_text(&origin),
        enabled: false,
        reason,
        test_json: None,
        created_ms,
        updated_ms: now,
        rev: 0,
    };
    let expected = existing.as_ref().map(|record| record.rev);
    Ok(match saved(shared, next, expected, change, actor).await? {
        Ok(row) => answer(McpReply::Added(row)),
        Err(reply) => reply,
    })
}

async fn enable(
    shared: &Shared,
    actor: Option<SessionId>,
    name: McpName,
    on: bool,
) -> Result<Reply, IpcError> {
    if agent_needs_approval(actor) {
        return Ok(people_only("turn an MCP server on or off"));
    }
    let Some((record, row)) = live(shared, &name).await? else {
        return Ok(not_found(&name));
    };
    if let Some(stale) = card_changed(&record) {
        return Ok(stale);
    }
    let last = stored_test(&record);
    if on && !last.as_ref().is_some_and(|test| test.result.ok) {
        return Ok(refused(CallRefusal::Invalid {
            field: "on".into(),
            why: format!(
                "`{}` turns on only after a passing test of its current command; test it first",
                name.as_str()
            ),
        }));
    }
    if on && !last.as_ref().is_some_and(|test| test.by_person) && actor.is_none() {
        return Ok(refused(CallRefusal::Invalid {
            field: "on".into(),
            why: format!(
                "`{}` turns on only after a person's passing test; an agent ran the last one, so test it yourself first",
                name.as_str()
            ),
        }));
    }
    if row.enabled == on {
        return Ok(answer(McpReply::Enabled { name, on }));
    }
    let expected = Some(record.rev);
    let next = McpServerRecord {
        enabled: on,
        updated_ms: now_ms(),
        ..record
    };
    let change = if on { "turned on" } else { "turned off" };
    Ok(match saved(shared, next, expected, change, actor).await? {
        Ok(row) => answer(McpReply::Enabled {
            name: row.name,
            on: row.enabled,
        }),
        Err(reply) => reply,
    })
}

async fn remove(
    shared: &Shared,
    actor: Option<SessionId>,
    name: McpName,
) -> Result<Reply, IpcError> {
    if agent_needs_approval(actor) {
        return Ok(people_only("remove an MCP server"));
    }
    let Some((record, _)) = live(shared, &name).await? else {
        return Ok(not_found(&name));
    };
    if let Some(stale) = card_changed(&record) {
        return Ok(stale);
    }
    let expected = record.rev;
    let removed = blocking(&shared.store, move |s| {
        s.remove_mcp_server(&record.name, expected)
    })
    .await
    .map_err(|err| store_error(&err))?;
    if let Err(current) = removed {
        return Ok(refused(CallRefusal::Stale { current }));
    }
    changed(shared, &name, "removed", &by_text(actor), None).await;
    unbind_vault(shared, &name).await?;
    Ok(answer(McpReply::Removed { name }))
}

fn cut(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn doc_lines(doc: &McpServerDoc) -> Result<Vec<String>, CallRefusal> {
    check_doc(doc)?;
    let line = command_text(&doc.command, &doc.args);
    let shown = line.chars().count()
        + doc
            .env
            .iter()
            .map(|(key, value)| match value {
                EnvValue::Plain(text) => key.len() + text.chars().count(),
                EnvValue::Vault { vault } => key.len() + vault.as_str().len(),
            })
            .sum::<usize>();
    if shown > CARD_TEXT_MAX {
        return Err(CallRefusal::Invalid {
            field: "args".into(),
            why: format!(
                "the command and env are {shown} characters, more than a card shows in full ({CARD_TEXT_MAX}); the user turns it on in {PAGE}"
            ),
        });
    }
    let mut lines = card_lines("runs", &line);
    for (key, value) in &doc.env {
        let text = match value {
            EnvValue::Vault { vault } => format!("{key} = Vault entry {}", vault.as_str()),
            EnvValue::Plain(text) => format!("{key}={text}"),
        };
        lines.extend(card_lines("env", &text));
    }
    Ok(lines)
}

/// What the person's card shows for an agent's MCP enable, remove or install, checked before
/// anything is asked: enable needs a passing test of the current command.
pub(crate) async fn card_notes(
    shared: &Shared,
    call: &McpCall,
) -> Result<Result<Vec<String>, CallRefusal>, IpcError> {
    match call {
        McpCall::Enable { name, on } => {
            let Some((record, row)) = live(shared, name).await? else {
                return Ok(Err(CallRefusal::NotFound {
                    what: format!("MCP server `{}`", name.as_str()),
                }));
            };
            let mut notes = match doc_lines(&row.doc) {
                Ok(lines) => lines,
                Err(refusal) => return Ok(Err(refusal)),
            };
            if !on {
                return Ok(Ok(notes));
            }
            let Some(test) = stored_test(&record).filter(|test| test.result.ok) else {
                return Ok(Err(CallRefusal::Invalid {
                    field: "on".into(),
                    why: format!(
                        "`{0}` has no passing test of its current command; run forge_do(\"mcp.server.test\", {{\"name\": \"{0}\"}}) first",
                        name.as_str()
                    ),
                }));
            };
            let by = if test.by_person {
                "a person"
            } else {
                "an agent"
            };
            notes.push(format!(
                "last test by {by}: {} tools ({} read-only) · ~{} tokens a turn",
                test.result.tools, test.result.read_only, test.result.tokens
            ));
            let tools = test
                .tool_names
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            if !tools.is_empty() {
                notes.push(format!("tools: {}", cut(&tools, 200)));
            }
            Ok(Ok(notes))
        }
        McpCall::Remove { name } => {
            let Some((_, row)) = live(shared, name).await? else {
                return Ok(Err(CallRefusal::NotFound {
                    what: format!("MCP server `{}`", name.as_str()),
                }));
            };
            let state = if row.enabled { "on" } else { "off" };
            let mut notes = vec![format!("{} · {state}", origin_words(&row.origin))];
            notes.extend(
                doc_lines(&row.doc).unwrap_or_else(|_| {
                    vec![format!("runs: not shown on a card; {PAGE} shows it")]
                }),
            );
            Ok(Ok(notes))
        }
        McpCall::Install { entry, .. } => {
            let Some(found) = mcp_catalog::find(entry) else {
                return Ok(Err(CallRefusal::NotFound {
                    what: format!("list entry `{}`", cut(entry, 64)),
                }));
            };
            let notes = match &found.install {
                Install::Command { program, args } => vec![
                    format!("source: uses `{program}` already on this PC; nothing is downloaded"),
                    format!("runs: {program} {}", args.join(" ")),
                ],
                Install::Archive {
                    base_url, archive, ..
                } => {
                    let Some(dest) = tools_dir(shared).await? else {
                        return Ok(Err(CallRefusal::Invalid {
                            field: TOOLS_DIR.into(),
                            why: "the user has not chosen where tools go (Settings › Installed tools)".into(),
                        }));
                    };
                    if reaches_system_drive(&dest) {
                        return Ok(Err(CallRefusal::Invalid {
                            field: TOOLS_DIR.into(),
                            why: "the tools folder is on the system drive; the user installs from there in Settings › MCP servers".into(),
                        }));
                    }
                    vec![
                        format!(
                            "source: {base_url} (pinned {} · {} bytes · sha256 checked)",
                            archive.version, archive.size
                        ),
                        format!("folder: {}", dest.display()),
                    ]
                }
            };
            Ok(Ok(notes))
        }
        McpCall::List
        | McpCall::Catalog
        | McpCall::Add { .. }
        | McpCall::Test { .. }
        | McpCall::Launch { .. } => Ok(Ok(Vec::new())),
    }
}

fn record_print(record: Option<&McpServerRecord>) -> String {
    record.map_or_else(
        || "gone".to_owned(),
        |record| format!("{} rev {}", record.name, record.rev),
    )
}

fn card_changed(record: &McpServerRecord) -> Option<Reply> {
    let bound = crate::surface_wire::card_print()?;
    (bound != record_print(Some(record))).then(|| {
        refused(CallRefusal::Stale {
            current: record.rev,
        })
    })
}

pub(crate) async fn card_print(
    shared: &Shared,
    call: &McpCall,
) -> Result<Option<String>, IpcError> {
    match call {
        McpCall::Enable { name, .. } | McpCall::Remove { name } => {
            Ok(Some(record_print(record(shared, name).await?.as_ref())))
        }
        McpCall::Install { .. } => Ok(Some(format!("tools folder {:?}", tools_dir(shared).await?))),
        McpCall::List
        | McpCall::Catalog
        | McpCall::Add { .. }
        | McpCall::Test { .. }
        | McpCall::Launch { .. } => Ok(None),
    }
}

async fn unbind_vault(shared: &Shared, name: &McpName) -> Result<(), IpcError> {
    let consumer = String::from(Consumer::Mcp(name.clone()));
    let unbound = crate::vault_wire::with_vault(shared, move |vault| {
        let mut unbound = Vec::new();
        for row in vault.list() {
            if !row.consumers.contains(&consumer) {
                continue;
            }
            let kept: Vec<String> = row
                .consumers
                .into_iter()
                .filter(|known| *known != consumer)
                .collect();
            vault.set_consumers(&row.name, &kept)?;
            unbound.push((row.name, row.kind));
        }
        Ok(unbound)
    })
    .await
    .map_err(|err| IpcError {
        code: err.code,
        message: format!(
            "MCP server `{}` was removed, but the Vault still lets `mcp:{}` use its secrets ({}); remove that consumer in Settings › Vault",
            name.as_str(),
            name.as_str(),
            err.message
        ),
    })?;
    for (entry, kind) in unbound {
        let event = NewEvent {
            topic: Topic::daemon(),
            kind: VAULT_CHANGED.into(),
            payload: json!({ "name": entry, "kind": kind }),
        };
        if let Err(err) = shared.hub.publish(event).await {
            tracing::warn!(%err, "a Vault change event could not be published");
        }
    }
    Ok(())
}

async fn plugin_rows(shared: &Shared, id: &str) -> Result<Vec<McpServerRecord>, IpcError> {
    let origin = origin_text(&Origin::Plugin { id: id.to_owned() });
    blocking(&shared.store, move |s| s.mcp_servers_with_origin(&origin))
        .await
        .map_err(|err| store_error(&err))
}

pub(crate) async fn put_plugin_servers(
    shared: &Shared,
    id: &str,
    docs: Vec<McpServerDoc>,
) -> Result<(), IpcError> {
    let origin = origin_text(&Origin::Plugin { id: id.to_owned() });
    let owned = plugin_rows(shared, id).await?;
    for old in &owned {
        if docs.iter().any(|doc| doc.name.as_str() == old.name) {
            continue;
        }
        drop_plugin_server(shared, old).await?;
    }
    for doc in docs {
        if check_doc(&doc).is_err() {
            continue;
        }
        let existing = record(shared, &doc.name).await?;
        if existing.as_ref().is_some_and(|old| old.origin != origin) {
            tracing::warn!(
                plugin = id,
                "a plugin MCP server name is taken; it was not added"
            );
            continue;
        }
        let now = now_ms();
        let next = McpServerRecord {
            name: doc.name.as_str().to_owned(),
            doc_json: doc_json(&doc)?,
            origin: origin.clone(),
            enabled: false,
            reason: None,
            test_json: None,
            created_ms: existing.as_ref().map_or(now, |old| old.created_ms),
            updated_ms: now,
            rev: 0,
        };
        let expected = existing.as_ref().map(|old| old.rev);
        let change = if existing.is_some() {
            "changed"
        } else {
            "added"
        };
        if let Err(reply) = saved(shared, next, expected, change, None).await? {
            tracing::warn!(
                plugin = id,
                ?reply,
                "a plugin MCP server could not be saved"
            );
        }
    }
    Ok(())
}

async fn drop_plugin_server(shared: &Shared, old: &McpServerRecord) -> Result<(), IpcError> {
    let Ok(name) = McpName::try_from(old.name.as_str()) else {
        return Ok(());
    };
    let (row, rev) = (old.name.clone(), old.rev);
    let removed = blocking(&shared.store, move |s| s.remove_mcp_server(&row, rev))
        .await
        .map_err(|err| store_error(&err))?;
    if removed.is_ok() {
        changed(shared, &name, "removed", "user", None).await;
        unbind_vault(shared, &name).await?;
    }
    Ok(())
}

pub(crate) async fn remove_plugin_servers(shared: &Shared, id: &str) -> Result<(), IpcError> {
    for old in plugin_rows(shared, id).await? {
        drop_plugin_server(shared, &old).await?;
    }
    Ok(())
}

async fn catalog(shared: &Shared) -> Result<Reply, IpcError> {
    let installed = servers(shared).await?;
    let rows = mcp_catalog::entries()
        .into_iter()
        .filter_map(|entry| {
            let name = McpName::try_from(entry.name.as_str()).ok()?;
            Some(McpCatalogRow {
                installed: installed.iter().any(|row| row.name == name),
                kind: entry.kind(),
                entry: entry.entry,
                name,
                description: entry.description,
            })
        })
        .collect();
    Ok(answer(McpReply::Catalog(rows)))
}

async fn project_root(shared: &Shared, project: ProjectId) -> Result<Option<PathBuf>, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(projects
        .into_iter()
        .find(|row| row.id == project)
        .map(|row| row.root))
}

fn scrub<'a>(text: &str, secrets: impl IntoIterator<Item = &'a str>) -> String {
    secrets
        .into_iter()
        .filter(|secret| secret.len() >= 4)
        .fold(text.to_owned(), |text, secret| {
            text.replace(secret, SECRET_MARK)
        })
}

fn probe_failed(error: String) -> Probe {
    Probe {
        tools: Vec::new(),
        error: Some(error),
        stderr: String::new(),
    }
}

async fn probe(root: PathBuf, command: ServerCommand) -> Probe {
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || handle.block_on(probe_here(&root, &command)))
        .await
        .unwrap_or_else(|err| probe_failed(format!("the test task failed: {err}")))
}

async fn probe_here(root: &Path, command: &ServerCommand) -> Probe {
    let started = Instant::now();
    let failed = probe_failed;
    let fence = match ProjectDirs::open(root).and_then(|dirs| ProcessFence::for_project(&dirs)) {
        Ok(fence) => fence,
        Err(err) => return failed(format!("the project fence could not be set up: {err}")),
    };
    let mut client = match McpClient::spawn(&fence, command, TEST_CAP) {
        Ok(client) => client,
        Err(err) => return failed(err.to_string()),
    };
    let listed = match client.initialize().await {
        Ok(_) => {
            client.set_timeout(TEST_CAP.saturating_sub(started.elapsed()));
            client.list_tools().await
        }
        Err(err) => Err(err),
    };
    let stderr = client.stderr_tail();
    client.stop();
    match listed {
        Ok(tools) => Probe {
            tools,
            error: None,
            stderr,
        },
        Err(err) => Probe {
            tools: Vec::new(),
            error: Some(err.to_string()),
            stderr,
        },
    }
}

fn list_tokens(tools: &[ToolInfo]) -> u32 {
    let bytes = tools.iter().map(|tool| tool.bytes).sum::<usize>()
        + tools.len().saturating_sub(1)
        + r#"{"tools":[]}"#.len();
    tokens_of_json_bytes(bytes)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn write_log(root: &Path, name: &McpName, text: &str) -> Option<PathBuf> {
    let dirs = ProjectDirs::open(root).ok()?;
    let dir = dirs.forge_dir().join("logs").join("mcp");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.log", name.as_str()));
    if path.is_file() {
        let _ = std::fs::rename(&path, dir.join(format!("{}.log.1", name.as_str())));
    }
    let mut end = text.len().min(LOG_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    std::fs::write(&path, &text[..end]).ok()?;
    Some(path)
}

fn log_text(name: &McpName, by: &str, stored: &StoredTest, stderr: &str) -> String {
    let result = &stored.result;
    let mut text = format!(
        "MCP server {} · test at {} by {by}\n",
        name.as_str(),
        result.at_ms
    );
    match &result.error {
        None => text.push_str(&format!(
            "passed · {} tools · ~{} tokens\n",
            result.tools, result.tokens
        )),
        Some(error) => text.push_str(&format!("failed: {error}\n")),
    }
    for tool in &stored.tool_names {
        let note = if tool.read_only { " (read-only)" } else { "" };
        text.push_str(&format!("tool {}{note}\n", tool.name));
    }
    if !stderr.trim().is_empty() {
        text.push_str("--- error output (tail) ---\n");
        text.push_str(stderr);
        text.push('\n');
    }
    text
}

async fn test(
    shared: &Shared,
    actor: Option<SessionId>,
    name: McpName,
    project: ProjectId,
) -> Result<Reply, IpcError> {
    let Some((record, row)) = live(shared, &name).await? else {
        return Ok(not_found(&name));
    };
    let Some(root) = project_root(shared, project).await? else {
        return Ok(refused(CallRefusal::NotFound {
            what: format!("project {}", project.0),
        }));
    };
    let mut env: Vec<(String, String)> = Vec::new();
    let mut vault: Vec<(String, VaultName)> = Vec::new();
    for (key, value) in &row.doc.env {
        match value {
            EnvValue::Plain(text) => env.push((key.clone(), text.clone())),
            EnvValue::Vault { vault: entry } => vault.push((key.clone(), entry.clone())),
        }
    }
    let mut secrets: Vec<Secret> = Vec::new();
    let mut vault_problem = None;
    let agent_wrote = agent_written(&record);
    let withheld = actor.is_none() && agent_wrote && !vault.is_empty();
    if actor.is_none() && !agent_wrote && !vault.is_empty() {
        let names: Vec<VaultName> = vault.iter().map(|(_, entry)| entry.clone()).collect();
        match crate::vault_wire::reveal_env(shared, &Consumer::Mcp(name.clone()), &names).await {
            Ok(revealed) => {
                for (key, entry) in &vault {
                    if let Some((_, secret)) = revealed
                        .iter()
                        .find(|(revealed, _)| revealed == entry.as_str())
                    {
                        env.push((key.clone(), secret.expose().to_owned()));
                    }
                }
                secrets.extend(revealed.into_iter().map(|(_, secret)| secret));
            }
            Err(err) => vault_problem = Some(err.message),
        }
    }
    let probe = match vault_problem {
        Some(problem) => probe_failed(format!("the Vault refused: {problem}")),
        None => {
            let command = ServerCommand {
                program: row.doc.command.clone(),
                args: row.doc.args.clone(),
                env,
            };
            probe(root.clone(), command).await
        }
    };
    let at_ms = now_ms();
    let shown = || secrets.iter().map(Secret::expose);
    let error = probe.error.as_deref().map(|error| scrub(error, shown()));
    let error = match (withheld, error) {
        (true, Some(error)) => Some(format!(
            "{}; the run without them: {error}",
            withheld_note()
        )),
        (true, None) => Some(withheld_note()),
        (false, error) => error,
    };
    let mut stored = StoredTest {
        result: TestResult {
            at_ms,
            ok: error.is_none(),
            tools: count(probe.tools.len()),
            read_only: count(probe.tools.iter().filter(|tool| tool.read_only).count()),
            tokens: list_tokens(&probe.tools),
            error,
            log: None,
        },
        tool_names: probe
            .tools
            .iter()
            .map(|tool| StoredTool {
                name: tool.name.clone(),
                read_only: tool.read_only,
            })
            .collect(),
        by_person: actor.is_none(),
    };
    let stderr = scrub(&probe.stderr, shown());
    drop(secrets);
    let text = log_text(&name, &by_text(actor), &stored, &stderr);
    stored.result.log = write_log(&root, &name, &text);
    let result = stored.result.clone();
    let test_json = serde_json::to_string(&stored).map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("the test result could not be saved: {err}"),
    })?;
    let Some(now) = record_if_same(shared, &name, &record.doc_json).await? else {
        return Ok(refused(CallRefusal::Stale {
            current: record.rev,
        }));
    };
    if actor.is_some() && (now.enabled || has_vault_env(&row.doc)) {
        return Ok(answer(McpReply::Tested { name, result }));
    }
    let expected = Some(now.rev);
    let next = McpServerRecord {
        test_json: Some(test_json),
        updated_ms: at_ms,
        ..now
    };
    let change = if result.ok {
        "tested"
    } else {
        "failed its test"
    };
    Ok(match saved(shared, next, expected, change, actor).await? {
        Ok(_) => answer(McpReply::Tested { name, result }),
        Err(reply) => reply,
    })
}

fn withheld_note() -> String {
    format!(
        "Vault values were withheld because an agent wrote this server; to accept it, check its command in {PAGE} and save it yourself, then test again"
    )
}

async fn record_if_same(
    shared: &Shared,
    name: &McpName,
    doc_json: &str,
) -> Result<Option<McpServerRecord>, IpcError> {
    Ok(record(shared, name)
        .await?
        .filter(|now| now.doc_json == doc_json))
}

fn on_path(program: &str) -> bool {
    let direct = Path::new(program);
    if direct.is_absolute() {
        return direct.is_file();
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let suffixed = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&path)
        .any(|dir| dir.join(program).is_file() || dir.join(&suffixed).is_file())
}

pub(crate) async fn tools_dir(shared: &Shared) -> Result<Option<PathBuf>, IpcError> {
    let value = crate::settings_wire::value(shared, ProjectId(0), TOOLS_DIR)
        .await
        .map_err(|err| store_error(&err))?;
    Ok(value
        .as_ref()
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from))
}

fn install_failed(detail: String) -> Reply {
    refused(CallRefusal::Failed {
        what: "the install".into(),
        detail,
    })
}

async fn install_doc(
    shared: &Shared,
    entry: &CatalogEntry,
    name: McpName,
) -> Result<Result<McpServerDoc, Reply>, IpcError> {
    let mut env = std::collections::BTreeMap::new();
    for (key, vault) in &entry.vault_env {
        let Ok(vault) = VaultName::try_from(vault.as_str()) else {
            return Ok(Err(install_failed(format!(
                "list entry `{}` names a bad Vault entry",
                entry.entry
            ))));
        };
        env.insert(key.clone(), EnvValue::Vault { vault });
    }
    let (command, args) = match &entry.install {
        Install::Command { program, args } => {
            if !on_path(program) {
                return Ok(Err(refused(CallRefusal::Invalid {
                    field: "entry".into(),
                    why: format!(
                        "`{}` runs `{program}`, which is not on PATH; install it first, then try again",
                        entry.entry
                    ),
                })));
            }
            (program.clone(), args.clone())
        }
        Install::Archive {
            base_url,
            archive,
            args,
        } => {
            let Some(dest) = tools_dir(shared).await? else {
                return Ok(Err(refused(CallRefusal::Invalid {
                    field: TOOLS_DIR.into(),
                    why: "choose where tools go first (Settings › Installed tools)".into(),
                })));
            };
            let source = match InstallSource::new(base_url.as_str()) {
                Ok(source) => source,
                Err(err) => return Ok(Err(install_failed(err.to_string()))),
            };
            let options = InstallOptions {
                dest,
                version: archive.version.clone(),
                c_confirmed: false,
                installed_by: InstalledBy::Forge,
            };
            match install_archive(&shared.data, &source, archive, options, None).await {
                Ok(outcome) => (outcome.binary.to_string_lossy().into_owned(), args.clone()),
                Err(err) => return Ok(Err(install_failed(err.to_string()))),
            }
        }
    };
    Ok(Ok(McpServerDoc {
        name,
        command,
        args,
        env,
    }))
}

async fn install(
    shared: &Shared,
    actor: Option<SessionId>,
    entry: String,
) -> Result<Reply, IpcError> {
    if agent_needs_approval(actor) {
        return Ok(people_only("install an MCP server from the list"));
    }
    let Some(found) = mcp_catalog::find(&entry) else {
        return Ok(refused(CallRefusal::NotFound {
            what: format!(
                "list entry `{}`",
                entry.chars().take(64).collect::<String>()
            ),
        }));
    };
    let Ok(name) = McpName::try_from(found.name.as_str()) else {
        return Ok(install_failed(format!(
            "list entry `{}` has a bad server name",
            found.entry
        )));
    };
    let existing = record(shared, &name).await?;
    if existing.as_ref().and_then(row_of).is_some() {
        return Ok(refused(CallRefusal::Exists {
            what: format!("MCP server `{}`", name.as_str()),
        }));
    }
    let doc = match install_doc(shared, &found, name).await? {
        Ok(doc) => doc,
        Err(reply) => return Ok(reply),
    };
    if let Err(refusal) = check_doc(&doc) {
        return Ok(refused(refusal));
    }
    let now = now_ms();
    let next = McpServerRecord {
        name: doc.name.as_str().to_owned(),
        doc_json: doc_json(&doc)?,
        origin: origin_text(&Origin::List),
        enabled: false,
        reason: None,
        test_json: None,
        created_ms: now,
        updated_ms: now,
        rev: 0,
    };
    let expected = existing.as_ref().map(|record| record.rev);
    Ok(
        match saved(shared, next, expected, "installed", actor).await? {
            Ok(row) => answer(McpReply::Installed(row)),
            Err(reply) => reply,
        },
    )
}
