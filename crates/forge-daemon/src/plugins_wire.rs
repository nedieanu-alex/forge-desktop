use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use forge_core::agent::AgentMode;
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_m8::{CallRefusal, Consumer, McpName, McpServerDoc};
use forge_core::ipc_plugins::{
    PluginCall, PluginId, PluginReply, PluginRow, PluginState, SignerRow,
};
use forge_core::settings::{PLUGINS_DIR, TOOLS_DIR};
use forge_core::surface::plugins::{
    self as texts, DYNAMIC_PREFIX, DynamicAction, EntryRef, FEATURE, PAGE, PLUGIN_CHANGED,
    PLUGIN_ENABLE, PLUGIN_GRANT, PLUGIN_INSTALL, PLUGIN_PANEL_CHANGED, PLUGIN_REMOVE,
    PLUGIN_RESTART, PLUGIN_SIGNER_SET, PLUGIN_UPDATE, PLUGINS, RESERVED_SECOND_PARTS, WHAT_CRASHED,
    WHAT_HELD, WHAT_TIMEOUT, WHAT_UNDRAWABLE,
};
use forge_core::surface::vault::HUB_CHANGED as VAULT_CHANGED;
use forge_core::surface::{Class, DynamicLine, SurfaceError, SurfaceErrorCode};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_paths::PluginDirs;
use forge_plugins::install::safe_relative;
use forge_plugins::process::{FenceSpawner, PluginIo, SpawnRequest, Spawner};
use forge_plugins::{CallCx, HostConfig, HostSink, InvokeTarget, PluginError, PluginHost};
use forge_store::{PluginSignerRecord, Store};
use serde_json::{Value, json};

use crate::hub::{EventHub, blocking};
use crate::server::{Shared, store_error};
use crate::surface_wire::{agent_needs_approval, card_print};

pub const NOT_BUILT: &str = "plugins are not built yet in this Forge";

pub trait PluginsPort: std::fmt::Debug + Send + Sync {
    fn lines(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        mode: AgentMode,
    ) -> Vec<DynamicLine>;
    fn action(&self, id: &str) -> Result<DynamicAction, SurfaceError>;
    fn class_of(&self, plugin: &PluginId, entry: EntryRef<'_>) -> Result<Class, SurfaceError>;
    fn call<'a>(&'a self, cx: PortCx, call: PluginCall) -> PortFuture<'a> {
        let _ = (cx, call);
        Box::pin(async { not_built() })
    }
    fn attach(&self, hub: Arc<EventHub>) {
        let _ = hub;
    }
    fn installed(&self) -> Option<Vec<String>> {
        None
    }
    fn mcp_docs(&self, id: &str) -> Vec<McpServerDoc> {
        let _ = id;
        Vec::new()
    }
    fn stop<'a>(&'a self, id: &'a PluginId) -> DoneFuture<'a> {
        let _ = id;
        Box::pin(async {})
    }
    fn reconcile(&self) -> Vec<String> {
        Vec::new()
    }
    fn shutdown(&self) -> DoneFuture<'_> {
        Box::pin(async {})
    }
    fn plugins_dir(&self) -> Option<PathBuf> {
        None
    }
    fn folder_print(&self, path: &std::path::Path) -> Option<String> {
        let _ = path;
        None
    }
}

pub type PortFuture<'a> = Pin<Box<dyn Future<Output = PluginReply> + Send + 'a>>;
pub type DoneFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

#[derive(Debug)]
pub struct PortSlot {
    port: RwLock<Arc<dyn PluginsPort>>,
    auto: bool,
}

impl PortSlot {
    pub fn new(given: Option<Arc<dyn PluginsPort>>) -> Self {
        PortSlot {
            auto: given.is_none(),
            port: RwLock::new(given.unwrap_or_else(|| Arc::new(NoPlugins))),
        }
    }

    pub fn get(&self) -> Arc<dyn PluginsPort> {
        Arc::clone(&self.port.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn set(&self, port: Arc<dyn PluginsPort>) {
        *self.port.write().unwrap_or_else(PoisonError::into_inner) = port;
    }
}

impl PluginsPort for PortSlot {
    fn lines(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        mode: AgentMode,
    ) -> Vec<DynamicLine> {
        self.get().lines(query, feature, mode)
    }

    fn action(&self, id: &str) -> Result<DynamicAction, SurfaceError> {
        self.get().action(id)
    }

    fn class_of(&self, plugin: &PluginId, entry: EntryRef<'_>) -> Result<Class, SurfaceError> {
        self.get().class_of(plugin, entry)
    }

    fn call<'a>(&'a self, cx: PortCx, call: PluginCall) -> PortFuture<'a> {
        let port = self.get();
        Box::pin(async move { port.call(cx, call).await })
    }

    fn attach(&self, hub: Arc<EventHub>) {
        self.get().attach(hub);
    }

    fn installed(&self) -> Option<Vec<String>> {
        self.get().installed()
    }

    fn mcp_docs(&self, id: &str) -> Vec<McpServerDoc> {
        self.get().mcp_docs(id)
    }

    fn stop<'a>(&'a self, id: &'a PluginId) -> DoneFuture<'a> {
        let port = self.get();
        Box::pin(async move { port.stop(id).await })
    }

    fn reconcile(&self) -> Vec<String> {
        self.get().reconcile()
    }

    fn shutdown(&self) -> DoneFuture<'_> {
        let port = self.get();
        Box::pin(async move { port.shutdown().await })
    }

    fn plugins_dir(&self) -> Option<PathBuf> {
        self.get().plugins_dir()
    }

    fn folder_print(&self, path: &std::path::Path) -> Option<String> {
        self.get().folder_print(path)
    }
}

#[derive(Default)]
pub struct HubSink {
    hub: OnceLock<Arc<EventHub>>,
}

fn state_name(state: &PluginState) -> &'static str {
    match state {
        PluginState::Off => "off",
        PluginState::Ready => "ready",
        PluginState::Starting => "starting",
        PluginState::Running => "running",
        PluginState::Hung => "hung",
        PluginState::Crashed { .. } => "crashed",
        PluginState::Blocked { .. } => "blocked",
        PluginState::Unavailable { .. } => "unavailable",
    }
}

pub fn changed_payload(row: &PluginRow, change: &str, by: &str) -> Value {
    json!({
        "plugin": row.id,
        "version": row.version,
        "change": change,
        "by": by,
        "state": state_name(&row.state),
    })
}

fn is_panel_id(panel: &str) -> bool {
    (1..=32).contains(&panel.len())
        && panel
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

impl HubSink {
    fn publish(&self, kind: &str, payload: Value) {
        let Some(hub) = self.hub.get().cloned() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let event = NewEvent {
            topic: Topic::daemon(),
            kind: kind.to_owned(),
            payload,
        };
        runtime.spawn(async move {
            if let Err(err) = hub.publish(event).await {
                tracing::warn!(%err, "a plugin event could not be published");
            }
        });
    }
}

impl HostSink for HubSink {
    fn changed(&self, row: &PluginRow, change: &str, by: &str) {
        self.publish(PLUGIN_CHANGED, changed_payload(row, change, by));
    }

    fn invalidated(&self, id: &PluginId, panel: &str) {
        if is_panel_id(panel) {
            self.publish(PLUGIN_PANEL_CHANGED, json!({"plugin": id, "panel": panel}));
        }
    }

    fn notify(&self, id: &PluginId, title: &str, body: &str) {
        let _ = (title, body);
        tracing::info!(plugin = %id, "a plugin sent a notification");
    }
}

struct NoSpawn;

impl Spawner for NoSpawn {
    fn spawn(&self, request: &SpawnRequest) -> Result<PluginIo, PluginError> {
        Err(PluginError::Unavailable(format!(
            "plugin {} cannot start: choose where plugins go in {PAGE}",
            request.plugin
        )))
    }
}

pub struct HostPort {
    host: PluginHost,
    sink: Arc<HubSink>,
    store: Arc<dyn Store>,
}

impl std::fmt::Debug for HostPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostPort").finish_non_exhaustive()
    }
}

fn plugin_of(id: &str) -> &str {
    id.strip_prefix(DYNAMIC_PREFIX)
        .and_then(|rest| rest.split_once('.'))
        .map_or(id, |(name, _)| name)
}

fn entry_of(key: &str) -> Option<EntryRef<'_>> {
    let mut parts = key.split(':');
    match (parts.next()?, parts.next()?) {
        ("tool", name) => Some(EntryRef::Tool(name)),
        ("command", name) => Some(EntryRef::Command(name)),
        ("action", name) => name
            .split_once('.')
            .map(|(panel, action)| EntryRef::PanelAction { panel, action }),
        _ => None,
    }
}

pub fn teach(plugin: &str, err: PluginError) -> SurfaceError {
    let plain = |code: SurfaceErrorCode, message: String, next: Option<String>| SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    };
    match err {
        PluginError::Off => texts::plugin_off(plugin),
        PluginError::NotGranted { key } => match entry_of(&key) {
            Some(entry) => texts::turned_off(plugin, entry),
            None => texts::plugin_off(plugin),
        },
        PluginError::Pending { key, version } => match entry_of(&key) {
            Some(entry) => texts::held(plugin, &version, entry),
            None => texts::cannot_run(&format!(
                "plugin {plugin} {version}: {key} is waiting for the user to approve it"
            )),
        },
        PluginError::Crashed { message } => texts::crashed(plugin, &message),
        PluginError::Timeout { what, secs } => texts::timed_out(plugin, &what, secs),
        PluginError::Undrawable(reason) => texts::panel_undrawable(plugin, &reason),
        PluginError::NoEntry {
            kind: "entry",
            name,
        } => texts::unknown_entry(&name, &[]),
        PluginError::NoEntry {
            kind: "panel",
            name,
        } => texts::no_panel(plugin, &name, &[]),
        PluginError::NoEntry { kind, name } => plain(
            SurfaceErrorCode::NotFound,
            format!("plugin {plugin} has no {kind} {name}"),
            Some(format!("forge_read(\"{PLUGINS}\") lists what it adds")),
        ),
        PluginError::NotFound => plain(
            SurfaceErrorCode::NotFound,
            format!("no plugin {plugin} is installed"),
            Some(format!("forge_read(\"{PLUGINS}\") lists the plugins")),
        ),
        other => texts::cannot_run(&format!("plugin {plugin}: {other}")),
    }
}

fn failed(what: &str, detail: String) -> CallRefusal {
    CallRefusal::Failed {
        what: what.to_owned(),
        detail,
    }
}

fn refusal(plugin: &str, err: PluginError) -> CallRefusal {
    match err {
        PluginError::Stale { current } => CallRefusal::Stale { current },
        PluginError::NotFound | PluginError::NoEntry { .. } => CallRefusal::NotFound {
            what: teach(plugin, err).message,
        },
        PluginError::Off | PluginError::NotGranted { .. } => CallRefusal::PeopleOnly {
            why: teach(plugin, err).message,
        },
        PluginError::Pending { .. } => failed(WHAT_HELD, teach(plugin, err).message),
        PluginError::Crashed { message } => {
            failed(WHAT_CRASHED, texts::crashed_message(plugin, &message))
        }
        PluginError::Timeout { what, secs } => {
            failed(WHAT_TIMEOUT, texts::timeout_message(plugin, &what, secs))
        }
        PluginError::Undrawable(reason) => failed(WHAT_UNDRAWABLE, format!("{plugin} {reason}")),
        PluginError::Install(why) => CallRefusal::Invalid {
            field: "path".to_owned(),
            why,
        },
        PluginError::Manifest(err) => CallRefusal::Invalid {
            field: "manifest".to_owned(),
            why: err.to_string(),
        },
        PluginError::Signature(why) => CallRefusal::Invalid {
            field: "signature".to_owned(),
            why,
        },
        other => failed(&format!("plugin {plugin}"), teach(plugin, other).message),
    }
}

impl HostPort {
    pub fn open(
        cfg: HostConfig,
        store: Arc<dyn Store>,
        spawner: Arc<dyn Spawner>,
    ) -> Result<Self, PluginError> {
        let sink = Arc::new(HubSink::default());
        let host = PluginHost::open(cfg, Arc::clone(&store), spawner, sink.clone())?;
        Ok(HostPort { host, sink, store })
    }

    pub fn host(&self) -> &PluginHost {
        &self.host
    }

    fn signers(&self) -> Result<PluginReply, PluginError> {
        Ok(PluginReply::Signers(
            self.store
                .plugin_signers()?
                .into_iter()
                .map(|row| SignerRow {
                    key: row.key,
                    name: row.name,
                    added_ms: row.added_ms,
                })
                .collect(),
        ))
    }

    fn signer(
        &self,
        key: String,
        name: Option<String>,
        on: bool,
    ) -> Result<PluginReply, PluginError> {
        let key = key.trim().to_owned();
        if key.is_empty() || key.len() > 200 {
            return Err(PluginError::Signature(
                "a publisher key is 1 to 200 characters".to_owned(),
            ));
        }
        if on {
            self.store.put_plugin_signer(&PluginSignerRecord {
                name: name.unwrap_or_else(|| key.clone()),
                key,
                added_ms: now_ms(),
            })?;
        } else {
            self.store.remove_plugin_signer(&key)?;
        }
        self.signers()
    }

    async fn run(&self, cx: PortCx, call: PluginCall) -> Result<PluginReply, PluginError> {
        let host = &self.host;
        let call_cx = CallCx {
            project_root: cx.project_root.clone().unwrap_or_default(),
            read_only: false,
        };
        let changed = |row: PluginRow| PluginReply::Changed(Box::new(row));
        match call {
            PluginCall::List => Ok(PluginReply::Plugins {
                rows: host.list(),
                dir: host.plugins_dir().map(std::path::Path::to_path_buf),
                logs: host
                    .config()
                    .data
                    .plugin_logs()
                    .map_err(|err| PluginError::Unavailable(err.to_string()))?,
            }),
            PluginCall::Panel {
                plugin,
                panel,
                refresh,
                ..
            } => host
                .panel(&plugin, &panel, call_cx, refresh)
                .await
                .map(PluginReply::Panel),
            PluginCall::Command {
                plugin, command, ..
            } => host
                .invoke(&plugin, InvokeTarget::Command { command }, call_cx)
                .await
                .map(PluginReply::Invoked),
            PluginCall::Invoke {
                plugin,
                panel,
                action,
                item,
                ..
            } => host
                .invoke(
                    &plugin,
                    InvokeTarget::PanelAction {
                        panel,
                        action,
                        item,
                    },
                    call_cx,
                )
                .await
                .map(PluginReply::Invoked),
            PluginCall::CallTool {
                plugin,
                tool,
                input,
                ..
            } => host
                .call_tool(&plugin, &tool, input, call_cx)
                .await
                .map(|out| PluginReply::Tool {
                    text: out.text,
                    cut: out.cut,
                }),
            PluginCall::Install { path } => host
                .install_expecting(&path, card_print().as_deref())
                .await
                .map(changed),
            PluginCall::Update { plugin, path } => host
                .update_expecting(&plugin, &path, card_print().as_deref())
                .await
                .map(changed),
            PluginCall::Enable { plugin, on, accept } => {
                host.enable(&plugin, on, &accept).await.map(changed)
            }
            PluginCall::Grant { plugin, keys, on } => {
                host.grant(&plugin, &keys, on).await.map(changed)
            }
            PluginCall::Restart { plugin } => host.restart(&plugin).await.map(changed),
            PluginCall::Remove { plugin, keep_data } => host
                .remove(&plugin, keep_data)
                .await
                .map(|left| PluginReply::Removed { plugin, left }),
            PluginCall::Signers => self.signers(),
            PluginCall::Signer { key, name, on } => self.signer(key, name, on),
        }
    }
}

fn call_plugin(call: &PluginCall) -> String {
    match call {
        PluginCall::Panel { plugin, .. }
        | PluginCall::Command { plugin, .. }
        | PluginCall::Invoke { plugin, .. }
        | PluginCall::CallTool { plugin, .. }
        | PluginCall::Update { plugin, .. }
        | PluginCall::Enable { plugin, .. }
        | PluginCall::Grant { plugin, .. }
        | PluginCall::Restart { plugin }
        | PluginCall::Remove { plugin, .. } => plugin.to_string(),
        PluginCall::Install { path } => path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        PluginCall::List | PluginCall::Signers | PluginCall::Signer { .. } => FEATURE.to_owned(),
    }
}

impl PluginsPort for HostPort {
    fn lines(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        mode: AgentMode,
    ) -> Vec<DynamicLine> {
        self.host.lines(query, feature, mode)
    }

    fn action(&self, id: &str) -> Result<DynamicAction, SurfaceError> {
        self.host
            .action(id)
            .map_err(|err| teach(plugin_of(id), err))
    }

    fn class_of(&self, plugin: &PluginId, entry: EntryRef<'_>) -> Result<Class, SurfaceError> {
        self.host
            .class_of(plugin, entry)
            .map_err(|err| teach(plugin.as_str(), err))
    }

    fn call<'a>(&'a self, cx: PortCx, call: PluginCall) -> PortFuture<'a> {
        Box::pin(async move {
            let plugin = call_plugin(&call);
            self.run(cx, call)
                .await
                .unwrap_or_else(|err| PluginReply::Refused(refusal(&plugin, err)))
        })
    }

    fn attach(&self, hub: Arc<EventHub>) {
        let _ = self.sink.hub.set(hub);
    }

    fn installed(&self) -> Option<Vec<String>> {
        Some(self.host.ids())
    }

    fn mcp_docs(&self, id: &str) -> Vec<McpServerDoc> {
        let Ok((manifest, root)) = self.host.manifest(id) else {
            return Vec::new();
        };
        manifest
            .mcp_servers
            .iter()
            .filter_map(|decl| {
                let name = McpName::try_from(decl.name.as_str()).ok()?;
                let command = root.join(safe_relative(&decl.command)?);
                Some(McpServerDoc {
                    name,
                    command: command.display().to_string(),
                    args: decl.args.clone(),
                    env: BTreeMap::new(),
                })
            })
            .collect()
    }

    fn stop<'a>(&'a self, id: &'a PluginId) -> DoneFuture<'a> {
        Box::pin(self.host.stop(id))
    }

    fn reconcile(&self) -> Vec<String> {
        self.host.reconcile()
    }

    fn shutdown(&self) -> DoneFuture<'_> {
        Box::pin(self.host.shutdown_all())
    }

    fn plugins_dir(&self) -> Option<PathBuf> {
        self.host.plugins_dir().map(std::path::Path::to_path_buf)
    }

    fn folder_print(&self, path: &std::path::Path) -> Option<String> {
        Some(
            self.host
                .folder_print(path)
                .unwrap_or_else(|err| format!("unreadable: {err}")),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortCx {
    pub actor: Option<SessionId>,
    pub project_root: Option<PathBuf>,
}

fn not_built() -> PluginReply {
    PluginReply::Refused(CallRefusal::Failed {
        what: FEATURE.to_owned(),
        detail: NOT_BUILT.to_owned(),
    })
}

#[derive(Debug, Default)]
pub struct NoPlugins;

fn unavailable() -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Unavailable,
        message: NOT_BUILT.to_owned(),
        valid: Vec::new(),
        example: None,
        next: Some(format!("tell the user; plugins arrive in {PAGE}")),
    }
}

impl PluginsPort for NoPlugins {
    fn lines(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        mode: AgentMode,
    ) -> Vec<DynamicLine> {
        let _ = (query, feature, mode);
        Vec::new()
    }

    fn action(&self, id: &str) -> Result<DynamicAction, SurfaceError> {
        let _ = id;
        Err(unavailable())
    }

    fn class_of(&self, plugin: &PluginId, entry: EntryRef<'_>) -> Result<Class, SurfaceError> {
        let _ = (plugin, entry);
        Err(unavailable())
    }
}

fn admin_id(call: &PluginCall) -> Option<&'static str> {
    match call {
        PluginCall::Install { .. } => Some(PLUGIN_INSTALL),
        PluginCall::Update { .. } => Some(PLUGIN_UPDATE),
        PluginCall::Enable { .. } => Some(PLUGIN_ENABLE),
        PluginCall::Grant { .. } => Some(PLUGIN_GRANT),
        PluginCall::Restart { .. } => Some(PLUGIN_RESTART),
        PluginCall::Remove { .. } => Some(PLUGIN_REMOVE),
        PluginCall::Signer { .. } => Some(PLUGIN_SIGNER_SET),
        _ => None,
    }
}

pub fn people_only(actor: Option<SessionId>, call: &PluginCall) -> Option<CallRefusal> {
    let id = admin_id(call)?;
    if matches!(call, PluginCall::Grant { .. } | PluginCall::Signer { .. }) {
        if actor.is_none()
            && crate::surface_wire::current_workflow().is_none()
            && crate::surface_wire::current_device().is_none()
        {
            return None;
        }
        return Some(CallRefusal::PeopleOnly {
            why: format!("only people can do this; {id} is never for agents ({PAGE})"),
        });
    }
    agent_needs_approval(actor).then(|| CallRefusal::PeopleOnly {
        why: format!(
            "an agent runs {id} only after the user allows it on an approval card ({PAGE})"
        ),
    })
}

const MANIFEST_MAX_BYTES: u64 = 64 * 1024;
const KEYS_SHOWN: usize = 6;

fn bad(field: &str, why: String) -> CallRefusal {
    CallRefusal::Invalid {
        field: field.to_owned(),
        why,
    }
}

fn read_manifest(folder: &std::path::Path) -> Result<forge_plugin_api::Manifest, CallRefusal> {
    let file = folder.join(forge_plugin_api::MANIFEST_FILE);
    let size = std::fs::metadata(&file)
        .map_err(|_| {
            bad(
                "path",
                format!(
                    "{} has no {}",
                    folder.display(),
                    forge_plugin_api::MANIFEST_FILE
                ),
            )
        })?
        .len();
    if size > MANIFEST_MAX_BYTES {
        return Err(bad("path", "the manifest is larger than 64 KiB".to_owned()));
    }
    let bytes = std::fs::read(&file).map_err(|err| bad("path", err.to_string()))?;
    forge_plugin_api::parse_manifest(&bytes)
        .map(|(manifest, _)| manifest)
        .map_err(|err| bad("path", format!("the manifest does not parse: {err}")))
}

fn listed(keys: &[String]) -> String {
    let mut text = keys
        .iter()
        .take(KEYS_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if keys.len() > KEYS_SHOWN {
        text.push_str(&format!(", +{} more", keys.len() - KEYS_SHOWN));
    }
    if text.is_empty() {
        "none".to_owned()
    } else {
        text
    }
}

fn manifest_notes(path: &std::path::Path, manifest: &forge_plugin_api::Manifest) -> Vec<String> {
    let signed = if manifest.signature.is_some() {
        "signed (checked when it installs)"
    } else {
        "unsigned"
    };
    vec![
        format!("folder: {}", path.display()),
        format!(
            "plugin {} {} · publisher {} · {signed}",
            manifest.name,
            manifest.version,
            manifest.publisher.as_deref().unwrap_or("not named")
        ),
    ]
}

async fn rows(shared: &Shared) -> Vec<PluginRow> {
    let cx = PortCx {
        actor: None,
        project_root: None,
    };
    match shared.plugins.get().call(cx, PluginCall::List).await {
        PluginReply::Plugins { rows, .. } => rows,
        _ => Vec::new(),
    }
}

async fn source_and_destination(
    shared: &Shared,
    path: &std::path::Path,
) -> Result<(), CallRefusal> {
    if !path.is_absolute() {
        return Err(bad(
            "path",
            "give the plugin folder as an absolute path".to_owned(),
        ));
    }
    if forge_paths::resolve::reaches_system_drive(path) {
        return Err(bad(
            "path",
            "the folder is on the system drive; an agent installs only from folders off it, or the user installs it in Settings › Plugins".to_owned(),
        ));
    }
    let Some(dest) = shared.plugins.plugins_dir() else {
        return Err(bad(
            PLUGINS_DIR,
            "the user has not chosen where plugins go (Settings › Plugins)".to_owned(),
        ));
    };
    let chosen = setting_dir(shared, PLUGINS_DIR).await;
    if forge_paths::resolve::reaches_system_drive(&dest)
        && chosen.as_deref() != Some(dest.as_path())
    {
        return Err(bad(
            PLUGINS_DIR,
            "plugins would go on the system drive, which the user did not choose (Settings › Plugins)".to_owned(),
        ));
    }
    Ok(())
}

/// What the person's card shows for an agent's plugin install, update or enable, checked
/// before anything is asked. For enable, `accept` becomes exactly the keys the manifest asks
/// for, so Allow grants what the card listed and nothing else.
pub(crate) async fn card_notes(
    shared: &Shared,
    call: &mut PluginCall,
) -> Result<Vec<String>, CallRefusal> {
    match call {
        PluginCall::Install { path } => {
            source_and_destination(shared, path).await?;
            let manifest = read_manifest(path)?;
            let keys: Vec<String> = forge_plugins::grants::active_keys(&manifest)
                .into_keys()
                .collect();
            let mut notes = manifest_notes(path, &manifest);
            notes.push(format!(
                "permissions it asks for: {}; it lands off",
                listed(&keys)
            ));
            Ok(notes)
        }
        PluginCall::Update { plugin, path } => {
            source_and_destination(shared, path).await?;
            let manifest = read_manifest(path)?;
            let Some(row) = rows(shared).await.into_iter().find(|row| row.id == *plugin) else {
                return Err(refusal(plugin.as_str(), PluginError::NotFound));
            };
            let granted: BTreeSet<&str> = row
                .grants
                .iter()
                .filter(|grant| grant.grant == forge_core::ipc_plugins::GrantState::Granted)
                .map(|grant| grant.key.as_str())
                .collect();
            let new: Vec<String> = forge_plugins::grants::active_keys(&manifest)
                .into_keys()
                .filter(|key| !granted.contains(key.as_str()))
                .collect();
            let mut notes = manifest_notes(path, &manifest);
            notes.push(format!("replaces version {}", row.version));
            notes.push(format!(
                "new permissions wait for the user in {PAGE}: {}",
                listed(&new)
            ));
            Ok(notes)
        }
        PluginCall::Enable {
            plugin,
            on: true,
            accept,
        } => {
            let Some(row) = rows(shared).await.into_iter().find(|row| row.id == *plugin) else {
                return Err(refusal(plugin.as_str(), PluginError::NotFound));
            };
            if let Some(held) = &row.held {
                return Err(CallRefusal::PeopleOnly {
                    why: format!(
                        "plugin {plugin} {} holds new permissions from its update ({}); approving them is the user's (plugin.grant, {PAGE})",
                        held.to,
                        listed(&held.pending)
                    ),
                });
            }
            let pending: Vec<&forge_core::ipc_plugins::GrantRow> = row
                .grants
                .iter()
                .filter(|grant| {
                    grant.active && grant.grant == forge_core::ipc_plugins::GrantState::Pending
                })
                .collect();
            let keys: BTreeSet<String> = pending.iter().map(|grant| grant.key.clone()).collect();
            let asked: BTreeSet<String> = accept.iter().cloned().collect();
            if !asked.is_empty() && asked != keys {
                return Err(bad(
                    "accept",
                    format!(
                        "the manifest asks for exactly: {}; leave accept out and the user's card lists them",
                        listed(&keys.iter().cloned().collect::<Vec<_>>())
                    ),
                ));
            }
            *accept = keys.into_iter().collect();
            let mut notes: Vec<String> = pending
                .iter()
                .take(KEYS_SHOWN)
                .map(|grant| {
                    format!(
                        "permission {} · {}",
                        grant.key,
                        texts::redact_secrets(&grant.what)
                    )
                })
                .collect();
            if pending.len() > KEYS_SHOWN {
                notes.push(format!("+{} more permissions", pending.len() - KEYS_SHOWN));
            }
            if notes.is_empty() {
                notes.push("it asks for no new permissions".to_owned());
            }
            Ok(notes)
        }
        _ => Ok(Vec::new()),
    }
}

pub(crate) async fn card_state(shared: &Shared, call: &PluginCall) -> Option<String> {
    match call {
        PluginCall::Install { path } | PluginCall::Update { path, .. } => {
            shared.plugins.folder_print(path)
        }
        PluginCall::Enable { plugin, .. }
        | PluginCall::Restart { plugin }
        | PluginCall::Remove { plugin, .. } => Some(
            rows(shared)
                .await
                .into_iter()
                .find(|row| row.id == *plugin)
                .map_or_else(
                    || "gone".to_owned(),
                    |row| format!("{} rev {} version {}", row.id, row.rev, row.version),
                ),
        ),
        _ => None,
    }
}

fn call_project(call: &PluginCall) -> Option<ProjectId> {
    match call {
        PluginCall::Panel { project, .. }
        | PluginCall::Command { project, .. }
        | PluginCall::Invoke { project, .. }
        | PluginCall::CallTool { project, .. } => Some(*project),
        _ => None,
    }
}

async fn root_of(shared: &Shared, project: ProjectId) -> Result<Option<PathBuf>, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(projects
        .into_iter()
        .find(|row| row.id == project)
        .map(|row| row.root))
}

fn answer(reply: PluginReply) -> Reply {
    Reply::Plugins { reply }
}

async fn publish(shared: &Shared, kind: &str, payload: Value) {
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: kind.to_owned(),
        payload,
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "a plugin event could not be published");
    }
}

async fn sweep_vault(shared: &Shared, id: &PluginId) -> Result<(), IpcError> {
    let consumer = format!("plugin:{id}");
    drop_consumers(shared, move |known| *known == consumer).await
}

async fn drop_consumers(
    shared: &Shared,
    gone: impl Fn(&String) -> bool + Send + 'static,
) -> Result<(), IpcError> {
    let unbound = crate::vault_wire::with_vault(shared, move |vault| {
        let mut unbound = Vec::new();
        for row in vault.list() {
            if !row.consumers.iter().any(&gone) {
                continue;
            }
            let kept: Vec<String> = row
                .consumers
                .into_iter()
                .filter(|known| !gone(known))
                .collect();
            vault.set_consumers(&row.name, &kept)?;
            unbound.push((row.name, row.kind));
        }
        Ok(unbound)
    })
    .await?;
    for (entry, kind) in unbound {
        publish(
            shared,
            VAULT_CHANGED,
            json!({ "name": entry, "kind": kind }),
        )
        .await;
    }
    Ok(())
}

async fn remove(
    shared: &Shared,
    cx: PortCx,
    plugin: PluginId,
    keep_data: bool,
) -> Result<Reply, IpcError> {
    let port = shared.plugins.get();
    if port
        .installed()
        .is_some_and(|ids| !ids.iter().any(|id| id == plugin.as_str()))
    {
        return Ok(answer(PluginReply::Refused(refusal(
            plugin.as_str(),
            PluginError::NotFound,
        ))));
    }
    let prefix = format!("{DYNAMIC_PREFIX}{plugin}.");
    crate::approvals::expire_matching(&shared.hub, &shared.approvals, &prefix).await;
    port.stop(&plugin).await;
    crate::mcp_wire::remove_plugin_servers(shared, plugin.as_str()).await?;
    sweep_vault(shared, &plugin).await?;
    let rules_prefix = prefix.clone();
    blocking(&shared.store, move |s| {
        s.remove_rules_with_prefix(&rules_prefix)
    })
    .await
    .map_err(|err| store_error(&err))?;
    let reply = port
        .call(
            cx,
            PluginCall::Remove {
                plugin: plugin.clone(),
                keep_data,
            },
        )
        .await;
    if matches!(reply, PluginReply::Removed { .. }) {
        publish(
            shared,
            PLUGIN_CHANGED,
            json!({"plugin": plugin, "change": "removed", "by": "user"}),
        )
        .await;
    }
    Ok(answer(reply))
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: PluginCall,
) -> Result<Reply, IpcError> {
    if let Some(refused) = people_only(actor, &call) {
        return Ok(answer(PluginReply::Refused(refused)));
    }
    let project_root = match call_project(&call) {
        Some(project) => match root_of(shared, project).await? {
            Some(root) => Some(root),
            None => {
                return Ok(answer(PluginReply::Refused(CallRefusal::NotFound {
                    what: format!("project {}", project.0),
                })));
            }
        },
        None => None,
    };
    let cx = PortCx {
        actor,
        project_root,
    };
    if let PluginCall::Remove { plugin, keep_data } = call {
        return remove(shared, cx, plugin, keep_data).await;
    }
    if matches!(call, PluginCall::Install { .. } | PluginCall::List) {
        follow_dir(shared).await;
    }
    let new_files = matches!(call, PluginCall::Install { .. } | PluginCall::Update { .. });
    let resaved = match &call {
        PluginCall::Update { plugin, .. } => plugin_servers(shared, plugin).await?,
        _ => BTreeSet::new(),
    };
    let port = shared.plugins.get();
    let reply = port.call(cx, call).await;
    if let (true, PluginReply::Changed(row)) = (new_files, &reply) {
        let docs = port.mcp_docs(row.id.as_str());
        let consumers: BTreeSet<String> = docs
            .iter()
            .filter(|doc| resaved.contains(doc.name.as_str()))
            .map(|doc| String::from(Consumer::Mcp(doc.name.clone())))
            .collect();
        crate::mcp_wire::put_plugin_servers(shared, row.id.as_str(), docs).await?;
        if !consumers.is_empty() {
            drop_consumers(shared, move |known| consumers.contains(known)).await?;
        }
    }
    Ok(answer(reply))
}

async fn plugin_servers(shared: &Shared, plugin: &PluginId) -> Result<BTreeSet<String>, IpcError> {
    let origin = format!("plugin:{plugin}");
    let rows = blocking(&shared.store, |s| s.mcp_servers())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(rows
        .into_iter()
        .filter(|row| row.origin == origin)
        .map(|row| row.name)
        .collect())
}

fn plugins_root(
    shared: &Shared,
    chosen: Option<PathBuf>,
    tools: Option<PathBuf>,
) -> Option<PathBuf> {
    chosen
        .or_else(|| (!shared.data.is_default_location()).then(|| shared.data.root().join(FEATURE)))
        .or_else(|| tools.map(|dir| dir.join(FEATURE)))
        .filter(|dir| dir.is_absolute())
}

async fn setting_dir(shared: &Shared, key: &'static str) -> Option<PathBuf> {
    crate::settings_wire::value(shared, ProjectId(0), key)
        .await
        .ok()
        .flatten()
        .as_ref()
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

async fn open_default(shared: &Shared) -> Result<HostPort, PluginError> {
    let chosen = setting_dir(shared, PLUGINS_DIR).await;
    let tools = setting_dir(shared, TOOLS_DIR).await;
    let dir = plugins_root(shared, chosen, tools);
    let spawner: Arc<dyn Spawner> = match &dir {
        Some(dir) => Arc::new(FenceSpawner::new(
            PluginDirs::at(dir).map_err(|err| PluginError::Unavailable(err.to_string()))?,
        )),
        None => Arc::new(NoSpawn),
    };
    let cfg = HostConfig::new(shared.data.clone(), dir, env!("CARGO_PKG_VERSION"));
    HostPort::open(cfg, Arc::clone(&shared.store), spawner)
}

async fn follow_dir(shared: &Shared) {
    if !shared.plugins.auto {
        return;
    }
    let current = shared.plugins.get();
    if current.installed().is_some_and(|ids| !ids.is_empty()) {
        return;
    }
    let chosen = setting_dir(shared, PLUGINS_DIR).await;
    let tools = setting_dir(shared, TOOLS_DIR).await;
    if plugins_root(shared, chosen, tools) == current.plugins_dir() {
        return;
    }
    match open_default(shared).await {
        Ok(port) => {
            current.shutdown().await;
            let port: Arc<dyn PluginsPort> = Arc::new(port);
            port.attach(Arc::clone(&shared.hub));
            shared.plugins.set(port);
        }
        Err(err) => tracing::warn!(%err, "plugins could not move to the chosen folder"),
    }
}

async fn clean_leftovers(shared: &Shared, installed: &[String]) -> Result<(), IpcError> {
    let known: BTreeSet<&str> = installed.iter().map(String::as_str).collect();
    let rows = blocking(&shared.store, |s| s.mcp_servers())
        .await
        .map_err(|err| store_error(&err))?;
    let orphans: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| row.origin.strip_prefix("plugin:"))
        .filter(|id| !known.contains(id))
        .map(str::to_owned)
        .collect();
    for id in &orphans {
        crate::mcp_wire::remove_plugin_servers(shared, id).await?;
    }
    let rules = blocking(&shared.store, |s| {
        let mut rules = Vec::new();
        for project in s.projects()? {
            rules.extend(s.approval_rules(project.id)?);
        }
        Ok(rules)
    })
    .await
    .map_err(|err| store_error(&err))?;
    let stale: BTreeSet<String> = rules
        .iter()
        .filter_map(|rule| rule.action.strip_prefix(DYNAMIC_PREFIX))
        .filter_map(|rest| rest.split_once('.').map(|(name, _)| name))
        .filter(|name| !known.contains(name) && !RESERVED_SECOND_PARTS.contains(name))
        .map(|name| format!("{DYNAMIC_PREFIX}{name}."))
        .collect();
    for prefix in stale {
        blocking(&shared.store, move |s| s.remove_rules_with_prefix(&prefix))
            .await
            .map_err(|err| store_error(&err))?;
    }
    let installed: BTreeSet<String> = installed.iter().cloned().collect();
    let was_closed = crate::vault_wire::is_closed(shared);
    let swept = drop_consumers(shared, move |consumer| {
        consumer
            .strip_prefix("plugin:")
            .is_some_and(|id| !installed.contains(id))
    })
    .await;
    if was_closed {
        crate::vault_wire::close(shared);
    }
    swept
}

pub(crate) async fn start(shared: &Shared) {
    if shared.plugins.auto {
        match open_default(shared).await {
            Ok(port) => shared.plugins.set(Arc::new(port)),
            Err(err) => tracing::warn!(%err, "plugins could not start"),
        }
    }
    shared.plugins.attach(Arc::clone(&shared.hub));
    let Some(installed) = shared.plugins.installed() else {
        return;
    };
    if let Err(err) = clean_leftovers(shared, &installed).await {
        tracing::warn!(err = %err.message, "plugin leftovers could not be cleaned");
    }
    let removed = shared.plugins.reconcile();
    if !removed.is_empty() {
        tracing::info!(
            count = removed.len(),
            "plugin folders without a row were removed"
        );
    }
}
