use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use forge_core::SessionId;
use forge_core::agent::AgentMode;
use forge_core::hydra::{McpCap, RoleId, role};
use forge_core::ipc::{IpcError, IpcErrorCode};
use forge_core::ipc_m8::{
    Consumer, EnvValue, McpLaunchSpec, McpName, McpServerDoc, SecretText, VaultName,
};
use forge_engines::backend::{McpServerLaunch, attachable_tool_name};
use forge_paths::DataDir;
use forge_store::{McpServerRecord, Store, StoreError};

use crate::hub::blocking;
use crate::library_wire::{any_pack, find_role, packs_on, role_dirs};
use crate::mcp_wire::{agent_written, has_vault_env, stored_test};
use crate::server::Shared;

struct Attached {
    root: Option<PathBuf>,
    servers: Vec<(McpServerDoc, McpServerLaunch)>,
}

pub(crate) async fn servers_for(
    store: &Arc<dyn Store>,
    data_dir: Option<&Path>,
    session: SessionId,
    mode: AgentMode,
    is_head: bool,
) -> Vec<McpServerLaunch> {
    let data_dir = data_dir.map(Path::to_path_buf);
    let work = move |s: &dyn Store| {
        let data = data_dir.and_then(|path| DataDir::from_flag(&path).ok());
        attached(s, data.as_ref(), session, mode, is_head)
    };
    match blocking(store, work).await {
        Ok(attached) => attached
            .servers
            .into_iter()
            .map(|(_, launch)| launch)
            .collect(),
        Err(err) => {
            tracing::warn!(%err, "MCP servers could not be read; the turn gets none");
            Vec::new()
        }
    }
}

fn attached(
    store: &dyn Store,
    data: Option<&DataDir>,
    session: SessionId,
    mode: AgentMode,
    is_head: bool,
) -> Result<Attached, StoreError> {
    let project = store.session_row(session)?.session.project;
    let root = store
        .projects()?
        .into_iter()
        .find(|row| row.id == project)
        .map(|row| row.root);
    let head = store.head_by_session(session)?;
    let packs = match &head {
        Some(_) => any_pack(&packs_on(&store.settings_rows(project)?, project)),
        None => Vec::new(),
    };
    if (is_head || head.is_some())
        && !head
            .as_ref()
            .is_some_and(|head| role_allows_mcp(root.as_deref(), data, &packs, &head.role))
    {
        return Ok(Attached {
            root,
            servers: Vec::new(),
        });
    }
    let servers = store
        .mcp_servers()?
        .iter()
        .filter_map(|record| attachable(record, mode))
        .collect();
    Ok(Attached { root, servers })
}

fn attachable(
    record: &McpServerRecord,
    mode: AgentMode,
) -> Option<(McpServerDoc, McpServerLaunch)> {
    if !record.enabled {
        return None;
    }
    let doc: McpServerDoc = serde_json::from_str(&record.doc_json).ok()?;
    if doc.name.as_str() != record.name {
        return None;
    }
    if agent_written(record) && has_vault_env(&doc) {
        return None;
    }
    let test = stored_test(record).filter(|test| test.result.ok)?;
    let allowed_tools: Vec<String> = test
        .tool_names
        .into_iter()
        .filter(|tool| mode == AgentMode::Build || tool.read_only)
        .map(|tool| tool.name)
        .filter(|name| attachable_tool_name(name))
        .collect();
    if allowed_tools.is_empty() {
        return None;
    }
    let launch = McpServerLaunch {
        name: record.name.clone(),
        allowed_tools,
    };
    Some((doc, launch))
}

fn role_allows_mcp(
    root: Option<&Path>,
    data: Option<&DataDir>,
    packs: &[&'static forge_packs::Pack],
    id: &RoleId,
) -> bool {
    if role(id).is_some() {
        return false;
    }
    find_role(&role_dirs(root, data), packs, id).is_some_and(|found| found.mcp)
}

fn refused(message: impl Into<String>) -> IpcError {
    IpcError {
        code: IpcErrorCode::BadInput,
        message: message.into(),
    }
}

fn expired() -> IpcError {
    refused(
        "this turn's capability has expired or is not known; MCP servers start only inside a running turn",
    )
}

pub(crate) async fn launch(
    shared: &Shared,
    name: McpName,
    cap: McpCap,
) -> Result<McpLaunchSpec, IpcError> {
    let Some((session, scope)) = shared.caps.session(&cap) else {
        return Err(expired());
    };
    if !shared.turns.session_running(session).await {
        return Err(expired());
    }
    let mode = if scope.allows_build() {
        AgentMode::Build
    } else {
        AgentMode::Plan
    };
    let data = shared.data.clone();
    let attached = blocking(&shared.store, move |s| {
        attached(s, Some(&data), session, mode, false)
    })
    .await
    .map_err(|err| IpcError {
        code: IpcErrorCode::Store,
        message: err.to_string(),
    })?;
    let Some((doc, server)) = attached
        .servers
        .into_iter()
        .find(|(doc, _)| doc.name == name)
    else {
        return Err(refused(format!(
            "MCP server `{}` is not attached to this turn: it must be on, have passed its last test and offer tools this turn may use (Settings › MCP servers)",
            name.as_str()
        )));
    };
    let Some(cwd) = attached.root else {
        return Err(refused("the turn's project folder is not known"));
    };
    let env = env_for(shared, &doc).await?;
    Ok(McpLaunchSpec {
        command: doc.command,
        args: doc.args,
        cwd,
        env,
        tools: server.allowed_tools,
    })
}

async fn env_for(
    shared: &Shared,
    doc: &McpServerDoc,
) -> Result<BTreeMap<String, SecretText>, IpcError> {
    let mut env = BTreeMap::new();
    let mut vault: Vec<(String, VaultName)> = Vec::new();
    for (key, value) in &doc.env {
        match value {
            EnvValue::Plain(text) => {
                env.insert(key.clone(), SecretText::new(text.clone()));
            }
            EnvValue::Vault { vault: entry } => vault.push((key.clone(), entry.clone())),
        }
    }
    if vault.is_empty() {
        return Ok(env);
    }
    let names: Vec<VaultName> = vault.iter().map(|(_, entry)| entry.clone()).collect();
    let revealed =
        crate::vault_wire::reveal_env(shared, &Consumer::Mcp(doc.name.clone()), &names).await?;
    for (key, entry) in vault {
        let Some((_, secret)) = revealed.iter().find(|(name, _)| name == entry.as_str()) else {
            return Err(refused(format!(
                "Vault entry `{}` was not revealed for `{}`",
                entry.as_str(),
                doc.name.as_str()
            )));
        };
        env.insert(key, SecretText::new(secret.expose()));
    }
    Ok(env)
}
