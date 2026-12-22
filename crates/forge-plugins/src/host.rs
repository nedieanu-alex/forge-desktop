use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_core::agent::AgentMode;
use forge_core::ipc_m8::McpName;
use forge_core::ipc_plugins::{
    EntryRow, GrantRow, GrantState, Held, PanelRow, PanelShown, PluginId, PluginRow, PluginState,
    SignerRow, Trust,
};
use forge_core::now_ms;
use forge_core::surface::plugins::{DynamicAction, EntryRef};
use forge_core::surface::{Class, DynamicLine};
use forge_paths::install_map::{InstallMap, InstalledBy, NewInstall};
use forge_paths::{DataDir, PLUGIN_VERSION_PREFIX, PathsError, PluginDirs};
use forge_plugin_api::{InvokeResult, Manifest, dynamic_id};
use forge_store::{GrantState as Stored, PluginRecord, Store};
use serde_json::{Value, json};

use crate::PluginError;
use crate::grants::{self, StoredGrants};
use crate::host_api::HostApi;
use crate::install::{self, Checked, InstallRules};
use crate::log::PluginLog;
use crate::panels::{self, CacheSink, PanelCache};
use crate::process::{SpawnRequest, Spawner};
use crate::registry::{self, Loaded, Registry};
use crate::supervisor::{Supervisor, SupervisorConfig};
use crate::tools;

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub plugins_dir: Option<PathBuf>,
    pub data: DataDir,
    pub forge_version: String,
    pub rules: InstallRules,
}

impl HostConfig {
    pub fn new(data: DataDir, plugins_dir: Option<PathBuf>, forge_version: &str) -> Self {
        HostConfig {
            plugins_dir,
            data,
            forge_version: forge_version.to_owned(),
            rules: InstallRules::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallCx {
    pub project_root: PathBuf,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolText {
    pub text: String,
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvokeTarget {
    Command {
        command: String,
    },
    PanelAction {
        panel: String,
        action: String,
        item: Option<String>,
    },
}

pub trait HostSink: Send + Sync {
    fn changed(&self, row: &PluginRow, change: &str, by: &str);
    fn invalidated(&self, id: &PluginId, panel: &str);
    fn notify(&self, id: &PluginId, title: &str, body: &str);
}

pub struct PluginHost {
    cfg: HostConfig,
    dirs: Option<PluginDirs>,
    store: Arc<dyn Store>,
    spawner: Arc<dyn Spawner>,
    sink: Arc<dyn HostSink>,
    registry: Registry,
    sups: Mutex<BTreeMap<String, Supervisor>>,
    panels: Arc<PanelCache>,
    admin: tokio::sync::Mutex<()>,
}

type Prepared = (PluginRecord, Vec<(String, Stored)>, PathBuf);

const INSTALL_PREFIX: &str = "plugin:";
const KEPT_DATA_PREFIX: &str = "plugin-data:";

fn paths(err: PathsError) -> PluginError {
    PluginError::Install(err.to_string())
}

fn stale(result: Result<u64, u64>) -> Result<u64, PluginError> {
    result.map_err(|current| PluginError::Stale { current })
}

fn previous_json(record: &PluginRecord, grants: &StoredGrants) -> String {
    let grants: BTreeMap<&str, &str> = grants
        .iter()
        .map(|(key, state)| (key.as_str(), state.as_str()))
        .collect();
    json!({
        "version": record.version,
        "folder": record.folder,
        "manifest_json": record.manifest_json,
        "manifest_sha256": record.manifest_sha256,
        "source": record.source,
        "signer": record.signer,
        "enabled": record.enabled,
        "grants": grants,
    })
    .to_string()
}

fn signer_key(trust: Trust) -> Option<String> {
    match trust {
        Trust::Signed { key, .. } => Some(key),
        Trust::Unsigned => None,
    }
}

fn previous_version(record: &PluginRecord) -> Option<String> {
    let value: Value = serde_json::from_str(record.previous_json.as_deref()?).ok()?;
    value["version"].as_str().map(str::to_owned)
}

fn entry(id: String, title: &str, class: Class, key: String, stored: &StoredGrants) -> EntryRow {
    EntryRow {
        grant: grants::state(&key, stored),
        id,
        title: title.to_owned(),
        class,
        key,
    }
}

fn shown_only(manifest: &Manifest) -> Vec<String> {
    let skills = manifest.skills.iter().map(|s| format!("skill {}", s.path));
    let agents = manifest.agents.iter().map(|a| format!("agent {}", a.path));
    let jobs = manifest
        .jobs
        .iter()
        .map(|j| format!("job {} (arrives later)", j.title));
    let seo = manifest
        .seo_sources
        .iter()
        .map(|s| format!("SEO source {} (arrives later)", s.title));
    skills.chain(agents).chain(jobs).chain(seo).collect()
}

impl PluginHost {
    pub fn open(
        cfg: HostConfig,
        store: Arc<dyn Store>,
        spawner: Arc<dyn Spawner>,
        sink: Arc<dyn HostSink>,
    ) -> Result<Self, PluginError> {
        let dirs = cfg
            .plugins_dir
            .as_deref()
            .map(PluginDirs::at)
            .transpose()
            .map_err(paths)?;
        let panels = Arc::new(PanelCache::default());
        let sink: Arc<dyn HostSink> = Arc::new(CacheSink {
            inner: sink,
            cache: Arc::clone(&panels),
        });
        let host = PluginHost {
            cfg,
            dirs,
            store,
            spawner,
            sink,
            registry: Registry::default(),
            sups: Mutex::new(BTreeMap::new()),
            panels,
            admin: tokio::sync::Mutex::new(()),
        };
        host.refresh()?;
        Ok(host)
    }

    pub fn config(&self) -> &HostConfig {
        &self.cfg
    }

    pub fn plugins_dir(&self) -> Option<&Path> {
        self.dirs.as_ref().map(PluginDirs::root)
    }

    pub fn refresh(&self) -> Result<(), PluginError> {
        self.registry.replace(registry::load(self.store.as_ref())?);
        Ok(())
    }

    fn dirs(&self) -> Result<&PluginDirs, PluginError> {
        self.dirs.as_ref().ok_or_else(|| {
            PluginError::Install("choose where plugins go in Settings › Plugins first".to_owned())
        })
    }

    fn sups(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Supervisor>> {
        self.sups.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_sup(&self, id: &str) -> Option<Supervisor> {
        self.sups().remove(id)
    }

    fn state_of(&self, loaded: &Loaded) -> PluginState {
        if let Some(reason) = &loaded.blocked {
            return PluginState::Blocked {
                reason: reason.clone(),
            };
        }
        if !loaded.record.enabled {
            return PluginState::Off;
        }
        if let Some(sup) = self.sups().get(&loaded.record.id) {
            return sup.state();
        }
        match self.program(loaded) {
            Err(PluginError::Unavailable(reason)) => PluginState::Unavailable { reason },
            _ => PluginState::Ready,
        }
    }

    fn state_by_id(&self, id: &str) -> PluginState {
        self.registry
            .get(id)
            .map(|loaded| self.state_of(&loaded))
            .unwrap_or(PluginState::Off)
    }

    fn program(&self, loaded: &Loaded) -> Result<(PathBuf, Vec<String>), PluginError> {
        let dirs = self
            .dirs()
            .map_err(|err| PluginError::Unavailable(err.to_string()))?;
        let root = dirs
            .version(&loaded.record.id, &loaded.record.folder)
            .map_err(|err| PluginError::Unavailable(err.to_string()))?;
        install::program(&root, loaded.manifest()?)
    }

    fn log(&self, id: &str) -> Option<Arc<PluginLog>> {
        let dir = self.cfg.data.plugin_logs().ok()?;
        Some(Arc::new(PluginLog::open(&dir.join(format!("{id}.log")))))
    }

    fn supervisor(&self, loaded: &Loaded) -> Result<Supervisor, PluginError> {
        let (program, args) = self.program(loaded)?;
        if let Some(sup) = self.sups().get(&loaded.record.id)
            && sup.program() == program
        {
            return Ok(sup.clone());
        }
        let plugin = loaded.id()?;
        let manifest = loaded.manifest()?;
        let data = self.dirs()?.data(plugin.as_str()).map_err(paths)?;
        std::fs::create_dir_all(&data)?;
        let spawn = SpawnRequest {
            plugin: plugin.clone(),
            program,
            args,
        };
        let cfg = SupervisorConfig::new(plugin.clone(), spawn, &self.cfg.forge_version, data);
        let log = self.log(plugin.as_str());
        let handler = Arc::new(HostApi::new(plugin, Arc::clone(&self.sink), log.clone()));
        let granted = grants::granted(&grants::active_keys(manifest), &loaded.grants);
        let sup = Supervisor::new(cfg, Arc::clone(&self.spawner), handler, log, granted);
        let mut sups = self.sups();
        let current = self.registry.get(&loaded.record.id).is_ok_and(|now| {
            now.record.enabled && now.blocked.is_none() && now.record.folder == loaded.record.folder
        });
        if !current {
            return Err(PluginError::Unavailable(format!(
                "plugin {} was changed or removed while this call started; call again",
                loaded.record.id
            )));
        }
        if let Some(existing) = sups.get(&loaded.record.id)
            && existing.program() == sup.program()
        {
            return Ok(existing.clone());
        }
        if let Some(stale) = sups.insert(loaded.record.id.clone(), sup.clone())
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move { stale.retire().await });
        }
        Ok(sup)
    }

    async fn retire(&self, id: &str) {
        if let Some(sup) = self.take_sup(id) {
            sup.retire().await;
        }
    }

    fn push_granted(&self, id: &str) {
        let Ok(loaded) = self.registry.get(id) else {
            return;
        };
        let Ok(manifest) = loaded.manifest() else {
            return;
        };
        let granted = grants::granted(&grants::active_keys(manifest), &loaded.grants);
        if let Some(sup) = self.sups().get(id) {
            sup.set_granted(granted);
        }
    }

    fn trust(&self, signer: Option<&str>) -> Trust {
        let Some(key) = signer else {
            return Trust::Unsigned;
        };
        let name = self
            .store
            .plugin_signers()
            .ok()
            .and_then(|rows| rows.into_iter().find(|row| row.key == key))
            .map_or_else(|| key.to_owned(), |row| row.name);
        Trust::Signed {
            name,
            key: key.to_owned(),
        }
    }

    fn verify(&self, checked: &Checked) -> Result<Trust, PluginError> {
        let manifest = &checked.manifest;
        if manifest.signature.is_some() || manifest.content_sha256.is_some() {
            crate::trust::check_content(
                manifest.content_sha256.as_deref(),
                checked.files.iter().cloned(),
            )?;
        }
        let Some(signature) = &manifest.signature else {
            return Ok(Trust::Unsigned);
        };
        let trusted: Vec<SignerRow> = self
            .store
            .plugin_signers()?
            .into_iter()
            .map(|row| SignerRow {
                key: row.key,
                name: row.name,
                added_ms: row.added_ms,
            })
            .collect();
        crate::trust::verify(&checked.raw, Some(signature), &trusted)
    }

    fn row(&self, loaded: &Loaded) -> Option<PluginRow> {
        let id = loaded.id().ok()?;
        let record = &loaded.record;
        let stored = &loaded.grants;
        let mut row = PluginRow {
            display_name: record.id.clone(),
            description: String::new(),
            publisher: None,
            trust: self.trust(record.signer.as_deref()),
            source: PathBuf::from(&record.source),
            enabled: record.enabled,
            state: self.state_of(loaded),
            tools: Vec::new(),
            commands: Vec::new(),
            panels: Vec::new(),
            mcp_servers: Vec::new(),
            shown_only: Vec::new(),
            grants: Vec::new(),
            held: None,
            data_bytes: self
                .dirs
                .as_ref()
                .and_then(|dirs| dirs.data(id.as_str()).ok())
                .map_or(0, |data| install::dir_size(&data)),
            rev: record.rev,
            version: record.version.clone(),
            id,
        };
        let Some(manifest) = &loaded.manifest else {
            return Some(row);
        };
        row.display_name.clone_from(&manifest.display_name);
        row.description.clone_from(&manifest.description);
        row.publisher.clone_from(&manifest.publisher);
        for tool in &manifest.tools {
            if let Some(class) = grants::class(tool.class) {
                row.tools.push(entry(
                    dynamic_id(&record.id, &tool.name),
                    &tool.title,
                    class,
                    grants::tool_key(&tool.name, class),
                    stored,
                ));
            }
        }
        for command in &manifest.commands {
            if let Some(class) = grants::class(command.class) {
                row.commands.push(entry(
                    command.id.clone(),
                    &command.title,
                    class,
                    grants::command_key(&command.id, class),
                    stored,
                ));
            }
        }
        for panel in &manifest.panels {
            let actions = panel
                .actions
                .iter()
                .filter_map(|action| {
                    let class = grants::class(action.class)?;
                    Some(entry(
                        action.id.clone(),
                        &action.title,
                        class,
                        grants::action_key(&panel.id, &action.id, class),
                        stored,
                    ))
                })
                .collect();
            row.panels.push(PanelRow {
                id: panel.id.clone(),
                title: panel.title.clone(),
                actions,
            });
        }
        row.mcp_servers = manifest
            .mcp_servers
            .iter()
            .filter_map(|server| McpName::try_from(server.name.as_str()).ok())
            .collect();
        row.shown_only = shown_only(manifest);
        let active = grants::active_keys(manifest);
        for (key, what) in &active {
            row.grants.push(GrantRow {
                grant: grants::state(key, stored),
                key: key.clone(),
                what: what.clone(),
                active: true,
            });
        }
        for (key, what) in grants::inactive_keys(manifest) {
            row.grants.push(GrantRow {
                key,
                what,
                grant: GrantState::Off,
                active: false,
            });
        }
        let pending = grants::pending(&active, stored);
        if let Some(from) = previous_version(record).filter(|_| !pending.is_empty()) {
            row.held = Some(Held {
                from,
                to: record.version.clone(),
                pending: pending.into_iter().collect(),
            });
        }
        Some(row)
    }

    pub fn row_of(&self, id: &str) -> Result<PluginRow, PluginError> {
        self.row(&*self.registry.get(id)?)
            .ok_or(PluginError::NotFound)
    }

    pub fn ids(&self) -> Vec<String> {
        self.registry.snapshot().plugins.keys().cloned().collect()
    }

    pub fn list(&self) -> Vec<PluginRow> {
        self.registry
            .snapshot()
            .plugins
            .values()
            .filter_map(|loaded| self.row(loaded))
            .collect()
    }

    pub fn manifest(&self, id: &str) -> Result<(Manifest, PathBuf), PluginError> {
        let loaded = self.registry.get(id)?;
        let root = self
            .dirs()?
            .version(id, &loaded.record.folder)
            .map_err(paths)?;
        Ok((loaded.manifest()?.clone(), root))
    }

    fn record_install(&self, id: &str, version: &str) {
        let Ok(path) = self.dirs().and_then(|dirs| dirs.plugin(id).map_err(paths)) else {
            return;
        };
        if let Ok(mut map) = InstallMap::open(&self.cfg.data) {
            let _ = map.record(NewInstall {
                name: format!("{INSTALL_PREFIX}{id}"),
                version: Some(version.to_owned()),
                path,
                installed_by: InstalledBy::User,
                project_root: None,
                user_chosen_location: true,
            });
        }
    }

    fn forget_install(&self, id: &str) {
        let Ok(path) = self.dirs().and_then(|dirs| dirs.plugin(id).map_err(paths)) else {
            return;
        };
        if let Ok(mut map) = InstallMap::open(&self.cfg.data) {
            let _ = map.forget(&format!("{INSTALL_PREFIX}{id}"), &path);
        }
    }

    fn record_kept_data(&self, id: &str, keep: bool) {
        let Ok(path) = self.dirs().and_then(|dirs| dirs.data(id).map_err(paths)) else {
            return;
        };
        let Ok(mut map) = InstallMap::open(&self.cfg.data) else {
            return;
        };
        let name = format!("{KEPT_DATA_PREFIX}{id}");
        if keep && path.is_dir() {
            let _ = map.record(NewInstall {
                name,
                version: None,
                path,
                installed_by: InstalledBy::User,
                project_root: None,
                user_chosen_location: true,
            });
        } else {
            let _ = map.forget(&name, &path);
        }
    }

    fn owned_names(&self) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut recorded = BTreeSet::new();
        let mut kept = BTreeSet::new();
        let (Some(dirs), Ok(map)) = (&self.dirs, InstallMap::open(&self.cfg.data)) else {
            return (recorded, kept);
        };
        for entry in map.list() {
            if let Some(id) = entry.name.strip_prefix(INSTALL_PREFIX)
                && dirs.plugin(id).is_ok_and(|path| path == entry.path)
            {
                recorded.insert(id.to_owned());
            }
            if let Some(id) = entry.name.strip_prefix(KEPT_DATA_PREFIX)
                && dirs.data(id).is_ok_and(|path| path == entry.path)
            {
                kept.insert(id.to_owned());
            }
        }
        (recorded, kept)
    }

    fn clear_earlier_copy(&self, dirs: &PluginDirs, id: &str) -> Result<(), PluginError> {
        let plugin_dir = dirs.plugin(id).map_err(paths)?;
        if !plugin_dir.exists() {
            return Ok(());
        }
        let (recorded, kept) = self.owned_names();
        let keep_data = kept.contains(id);
        if !keep_data && !recorded.contains(id) {
            return Err(PluginError::Install(format!(
                "{} already exists and is not a Forge plugin; move it away or choose an empty folder for plugins in Settings › Plugins",
                plugin_dir.display()
            )));
        }
        let _ = install::remove_files(dirs, id, keep_data);
        let data_left = !keep_data && dirs.data(id).map_err(paths)?.exists();
        if install::has_versions(&plugin_dir) || data_left {
            return Err(PluginError::Install(format!(
                "files of an earlier copy of {id} are still in use; restart Forge, then install again"
            )));
        }
        Ok(())
    }

    fn commit_checked(
        &self,
        id: &str,
        staged: &Path,
        checked: &Checked,
    ) -> Result<(String, PathBuf), PluginError> {
        let folder = format!(
            "{PLUGIN_VERSION_PREFIX}{}-{}",
            checked.manifest.version,
            install::rand6()?
        );
        let dir = self.dirs()?.version(id, &folder).map_err(paths)?;
        install::commit(staged, &dir, &checked.manifest)?;
        Ok((folder, dir))
    }

    fn install_staged(&self, src: &Path, staged: &Path) -> Result<PluginRow, PluginError> {
        let checked = install::check(staged)?;
        let id = checked.manifest.name.clone();
        if self.store.plugin(&id)?.is_some() {
            return Err(PluginError::Install(format!(
                "plugin {id} is already installed; update it instead"
            )));
        }
        let signer = signer_key(self.verify(&checked)?);
        let manifest_json = serde_json::to_string(&checked.manifest)
            .map_err(|err| PluginError::Install(err.to_string()))?;
        self.clear_earlier_copy(self.dirs()?, &id)?;
        let (folder, dir) = self.commit_checked(&id, staged, &checked)?;
        let now = now_ms();
        let record = PluginRecord {
            id: id.clone(),
            version: checked.manifest.version.clone(),
            folder,
            manifest_json,
            manifest_sha256: checked.sha256.clone(),
            source: src.display().to_string(),
            signer,
            enabled: false,
            previous_json: None,
            installed_ms: now,
            updated_ms: now,
            rev: 0,
        };
        let written = self
            .store
            .put_plugin(&record, &[], None)
            .map_err(PluginError::from)
            .and_then(stale);
        if let Err(err) = written {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        self.record_install(&id, &record.version);
        self.record_kept_data(&id, false);
        self.refresh()?;
        self.row_of(&id)
    }

    pub fn folder_print(&self, src: &Path) -> Result<String, PluginError> {
        let staged = install::stage(src, &self.dirs()?.staging(), &self.cfg.rules)?;
        let print = install::print(&staged);
        let _ = std::fs::remove_dir_all(&staged);
        print
    }

    pub async fn install(&self, src: &Path) -> Result<PluginRow, PluginError> {
        self.install_expecting(src, None).await
    }

    pub async fn install_expecting(
        &self,
        src: &Path,
        expect: Option<&str>,
    ) -> Result<PluginRow, PluginError> {
        let _admin = self.admin.lock().await;
        let dirs = self.dirs()?;
        let known: BTreeSet<String> = self.ids().into_iter().collect();
        install::claim_root(dirs.root(), &known)?;
        let staged = install::stage(src, &dirs.staging(), &self.cfg.rules)?;
        let result =
            install::expect_print(&staged, expect).and_then(|()| self.install_staged(src, &staged));
        let _ = std::fs::remove_dir_all(&staged);
        let row = result?;
        self.sink.changed(&row, "installed", "user");
        Ok(row)
    }

    fn prepare_update(
        &self,
        old: &Loaded,
        src: &Path,
        staged: &Path,
    ) -> Result<Prepared, PluginError> {
        let checked = install::check(staged)?;
        let manifest = &checked.manifest;
        if manifest.name != old.record.id {
            return Err(PluginError::Install(format!(
                "the folder holds plugin {}, not {}",
                manifest.name, old.record.id
            )));
        }
        let version = semver::Version::parse(&manifest.version).map_err(|err| {
            PluginError::Install(format!(
                "`version` {} is not semver: {err}",
                manifest.version
            ))
        })?;
        if semver::Version::parse(&old.record.version).is_ok_and(|old| old == version) {
            return Err(PluginError::Install(format!(
                "version {} is already installed",
                manifest.version
            )));
        }
        let incoming = self.verify(&checked)?;
        crate::trust::check_pin(&self.trust(old.record.signer.as_deref()), &incoming)?;
        let signer = signer_key(incoming);
        let active = grants::active_keys(manifest);
        let kept = old
            .grants
            .iter()
            .filter(|(key, _)| active.contains_key(*key))
            .map(|(key, state)| (key.clone(), *state))
            .collect();
        let manifest_json =
            serde_json::to_string(manifest).map_err(|err| PluginError::Install(err.to_string()))?;
        let (folder, dir) = self.commit_checked(&old.record.id, staged, &checked)?;
        let record = PluginRecord {
            version: manifest.version.clone(),
            folder,
            manifest_json,
            manifest_sha256: checked.sha256.clone(),
            source: src.display().to_string(),
            signer,
            previous_json: Some(previous_json(&old.record, &old.grants)),
            updated_ms: now_ms(),
            ..old.record.clone()
        };
        Ok((record, kept, dir))
    }

    fn remove_vanished_rules(&self, old: &Loaded, new: &Manifest) {
        let Some(before) = &old.manifest else {
            return;
        };
        let now: BTreeMap<&str, _> = new
            .tools
            .iter()
            .map(|t| (t.name.as_str(), t.class))
            .collect();
        let gone: BTreeSet<String> = before
            .tools
            .iter()
            .filter(|t| now.get(t.name.as_str()) != Some(&t.class))
            .map(|t| dynamic_id(&old.record.id, &t.name))
            .collect();
        if gone.is_empty() {
            return;
        }
        let Ok(projects) = self.store.projects() else {
            return;
        };
        for project in projects {
            for rule in self.store.approval_rules(project.id).unwrap_or_default() {
                if gone.contains(&rule.action) {
                    let _ = self.store.remove_approval_rule(rule.id);
                }
            }
        }
    }

    async fn start_new(&self, id: &str) -> Result<(), PluginError> {
        let loaded = self.registry.get(id)?;
        self.supervisor(&loaded)?.ensure_started().await
    }

    pub async fn update(&self, id: &PluginId, src: &Path) -> Result<PluginRow, PluginError> {
        self.update_expecting(id, src, None).await
    }

    pub async fn update_expecting(
        &self,
        id: &PluginId,
        src: &Path,
        expect: Option<&str>,
    ) -> Result<PluginRow, PluginError> {
        let _admin = self.admin.lock().await;
        let old = self.registry.get(id.as_str())?;
        let dirs = self.dirs()?;
        let staged = install::stage(src, &dirs.staging(), &self.cfg.rules)?;
        let prepared = install::expect_print(&staged, expect)
            .and_then(|()| self.prepare_update(&old, src, &staged));
        let _ = std::fs::remove_dir_all(&staged);
        let (record, kept, new_dir) = prepared?;
        let written = self
            .store
            .put_plugin(&record, &kept, Some(old.record.rev))
            .map_err(PluginError::from)
            .and_then(stale);
        let new_rev = match written {
            Ok(rev) => rev,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&new_dir);
                return Err(err);
            }
        };
        self.retire(id.as_str()).await;
        self.panels.drop_plugin(id);
        self.refresh()?;
        self.retire(id.as_str()).await;
        if record.enabled
            && let Err(err) = self.start_new(id.as_str()).await
        {
            self.retire(id.as_str()).await;
            let grants: Vec<(String, Stored)> = old
                .grants
                .iter()
                .map(|(key, state)| (key.clone(), *state))
                .collect();
            self.store
                .put_plugin(&old.record, &grants, Some(new_rev))
                .map_err(PluginError::from)
                .and_then(stale)?;
            let _ = std::fs::remove_dir_all(&new_dir);
            self.refresh()?;
            return Err(PluginError::Install(format!(
                "version {} did not start, so {} stays: {err}",
                record.version, old.record.version
            )));
        }
        if let Ok(old_dir) = dirs.version(id.as_str(), &old.record.folder) {
            let _ = std::fs::remove_dir_all(old_dir);
        }
        if let Ok(manifest) = serde_json::from_str::<Manifest>(&record.manifest_json) {
            self.remove_vanished_rules(&old, &manifest);
        }
        self.record_install(id.as_str(), &record.version);
        let row = self.row_of(id.as_str())?;
        let change = if row.held.is_some() {
            "held"
        } else {
            "updated"
        };
        self.sink.changed(&row, change, "user");
        Ok(row)
    }

    pub async fn enable(
        &self,
        id: &PluginId,
        on: bool,
        accept: &[String],
    ) -> Result<PluginRow, PluginError> {
        let _admin = self.admin.lock().await;
        let loaded = self.registry.get(id.as_str())?;
        let manifest = loaded.manifest()?;
        let mut all: BTreeMap<String, Stored> = loaded.grants.clone();
        if on {
            let active = grants::active_keys(manifest);
            all.extend(grants::consent(
                &active,
                &loaded.grants,
                accept,
                loaded.record.rev,
            )?);
        }
        let record = PluginRecord {
            enabled: on,
            updated_ms: now_ms(),
            ..loaded.record.clone()
        };
        let all: Vec<(String, Stored)> = all.into_iter().collect();
        stale(
            self.store
                .put_plugin(&record, &all, Some(loaded.record.rev))?,
        )?;
        if !on {
            self.retire(id.as_str()).await;
            self.panels.drop_plugin(id);
        }
        self.refresh()?;
        if !on {
            self.retire(id.as_str()).await;
        }
        self.push_granted(id.as_str());
        let row = self.row_of(id.as_str())?;
        self.sink
            .changed(&row, if on { "enabled" } else { "disabled" }, "user");
        Ok(row)
    }

    pub async fn grant(
        &self,
        id: &PluginId,
        keys: &[String],
        on: bool,
    ) -> Result<PluginRow, PluginError> {
        let _admin = self.admin.lock().await;
        let loaded = self.registry.get(id.as_str())?;
        let active = grants::active_keys(loaded.manifest()?);
        let held = !grants::pending(&active, &loaded.grants).is_empty();
        let changes = grants::change(&active, keys, on)?;
        stale(
            self.store
                .set_plugin_grants(id.as_str(), &changes, loaded.record.rev, now_ms())?,
        )?;
        self.refresh()?;
        self.push_granted(id.as_str());
        let row = self.row_of(id.as_str())?;
        let change = match (on, held && row.held.is_none()) {
            (false, _) => "revoked",
            (true, true) => "approved",
            (true, false) => "granted",
        };
        self.sink.changed(&row, change, "user");
        Ok(row)
    }

    pub async fn restart(&self, id: &PluginId) -> Result<PluginRow, PluginError> {
        let _admin = self.admin.lock().await;
        self.registry.get(id.as_str())?;
        let sup = self.sups().get(id.as_str()).cloned();
        if let Some(sup) = sup {
            sup.restart().await?;
        }
        let row = self.row_of(id.as_str())?;
        self.sink.changed(&row, "restarted", "user");
        Ok(row)
    }

    pub async fn stop(&self, id: &PluginId) {
        self.retire(id.as_str()).await;
        self.panels.drop_plugin(id);
    }

    pub async fn remove(&self, id: &PluginId, keep_data: bool) -> Result<Vec<String>, PluginError> {
        let _admin = self.admin.lock().await;
        let loaded = self.registry.get(id.as_str())?;
        self.stop(id).await;
        if let Err(current) = self.store.remove_plugin(id.as_str(), loaded.record.rev)? {
            return Err(PluginError::Stale { current });
        }
        self.refresh()?;
        self.stop(id).await;
        let mut left = Vec::new();
        if let Some(dirs) = &self.dirs {
            left.extend(install::remove_files(dirs, id.as_str(), keep_data));
            self.record_kept_data(id.as_str(), keep_data);
            if left.is_empty() {
                self.forget_install(id.as_str());
            }
        }
        self.refresh()?;
        Ok(left)
    }

    pub fn reconcile(&self) -> Vec<String> {
        let Some(dirs) = &self.dirs else {
            return Vec::new();
        };
        let known: BTreeMap<String, String> = self
            .registry
            .snapshot()
            .plugins
            .iter()
            .map(|(id, loaded)| (id.clone(), loaded.record.folder.clone()))
            .collect();
        let (recorded, kept_data) = self.owned_names();
        let removed = install::reconcile(
            dirs,
            install::Owned {
                known: &known,
                recorded: &recorded,
                kept_data: &kept_data,
            },
        );
        for id in recorded.iter().filter(|id| !known.contains_key(*id)) {
            let Ok(plugin_dir) = dirs.plugin(id) else {
                continue;
            };
            let data_left = dirs.data(id).is_ok_and(|data| data.exists());
            if !install::has_versions(&plugin_dir) && (kept_data.contains(id) || !data_left) {
                self.forget_install(id);
            }
        }
        for id in &kept_data {
            let gone = dirs.data(id).is_ok_and(|data| !data.exists());
            if gone || known.contains_key(id) {
                self.record_kept_data(id, false);
            }
        }
        self.forget_vanished(&known);
        removed
    }

    fn forget_vanished(&self, known: &BTreeMap<String, String>) {
        let Ok(mut map) = InstallMap::open(&self.cfg.data) else {
            return;
        };
        let vanished: Vec<(String, PathBuf)> = map
            .list()
            .iter()
            .filter(|entry| {
                entry
                    .name
                    .strip_prefix(INSTALL_PREFIX)
                    .or_else(|| entry.name.strip_prefix(KEPT_DATA_PREFIX))
                    .is_some_and(|id| !known.contains_key(id))
                    && !entry.path.exists()
            })
            .map(|entry| (entry.name.clone(), entry.path.clone()))
            .collect();
        for (name, path) in vanished {
            let _ = map.forget(&name, &path);
        }
    }

    pub fn lines(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        mode: AgentMode,
    ) -> Vec<DynamicLine> {
        self.registry
            .lines(query, feature, mode, &|id| self.state_by_id(id))
    }

    pub fn action(&self, id: &str) -> Result<DynamicAction, PluginError> {
        self.registry.action(id, &|id| self.state_by_id(id))
    }

    pub fn class_of(&self, plugin: &PluginId, entry: EntryRef<'_>) -> Result<Class, PluginError> {
        self.registry.class_of(plugin, entry)
    }

    fn root_for(&self, loaded: &Loaded, cx: &CallCx) -> Option<PathBuf> {
        let access = loaded.manifest.as_ref()?.permissions.project;
        let key = grants::project_key(access)?;
        loaded.has(key).then(|| cx.project_root.clone())
    }

    fn after_call<T>(&self, loaded: &Loaded, sup: &Supervisor, result: &Result<T, PluginError>) {
        if matches!(result, Err(PluginError::Crashed { .. }))
            && matches!(sup.state(), PluginState::Crashed { .. })
            && let Some(row) = self.row(loaded)
        {
            self.sink.changed(&row, "crashed", "forge");
        }
    }

    pub async fn call_tool(
        &self,
        id: &PluginId,
        tool: &str,
        input: Value,
        cx: CallCx,
    ) -> Result<ToolText, PluginError> {
        let loaded = self.registry.get(id.as_str())?;
        let (decl, class) = loaded.tool(tool)?;
        let deadline = Duration::from_secs(u64::from(decl.timeout_s.max(1)));
        let key = grants::tool_key(tool, class);
        loaded.ready(Some(&key), &self.state_of(&loaded))?;
        let sup = self.supervisor(&loaded)?;
        let started = sup.ensure_started().await;
        self.after_call(&loaded, &sup, &started);
        started?;
        if sup
            .tools()
            .is_some_and(|served| !served.iter().any(|name| name == tool))
        {
            return Err(PluginError::Unavailable(format!(
                "plugin {id} does not serve tool {tool}"
            )));
        }
        let root = self.root_for(&loaded, &cx);
        let result = tools::call_tool(
            &sup,
            tool,
            input,
            root.as_deref(),
            class == Class::Read,
            deadline,
        )
        .await;
        self.after_call(&loaded, &sup, &result);
        result
    }

    pub async fn panel(
        &self,
        id: &PluginId,
        panel: &str,
        cx: CallCx,
        refresh: bool,
    ) -> Result<PanelShown, PluginError> {
        let loaded = self.registry.get(id.as_str())?;
        let Some(decl) = loaded
            .manifest()?
            .panels
            .iter()
            .find(|decl| decl.id == panel)
        else {
            return Err(PluginError::NoEntry {
                kind: "panel",
                name: panel.to_owned(),
            });
        };
        let declared: Vec<String> = decl.actions.iter().map(|a| a.id.clone()).collect();
        loaded.ready(None, &self.state_of(&loaded))?;
        let root = self.root_for(&loaded, &cx);
        if !refresh && let Some(shown) = self.panels.get(id, panel, root.as_deref()) {
            return Ok(shown);
        }
        let sup = self.supervisor(&loaded)?;
        let view = panels::render(&sup, panel, &declared, root.as_deref()).await;
        self.after_call(&loaded, &sup, &view);
        let shown = PanelShown {
            plugin: id.clone(),
            panel: panel.to_owned(),
            view: view?,
            at_ms: now_ms(),
        };
        self.panels.put(root.as_deref(), shown.clone());
        Ok(shown)
    }

    pub async fn invoke(
        &self,
        id: &PluginId,
        target: InvokeTarget,
        cx: CallCx,
    ) -> Result<InvokeResult, PluginError> {
        let loaded = self.registry.get(id.as_str())?;
        let key = match &target {
            InvokeTarget::Command { command } => {
                let class = self.class_of(id, EntryRef::Command(command))?;
                grants::command_key(command, class)
            }
            InvokeTarget::PanelAction { panel, action, .. } => {
                let class = self.class_of(id, EntryRef::PanelAction { panel, action })?;
                grants::action_key(panel, action, class)
            }
        };
        loaded.ready(Some(&key), &self.state_of(&loaded))?;
        let sup = self.supervisor(&loaded)?;
        let root = self.root_for(&loaded, &cx);
        let result = panels::invoke(&sup, &target, root.as_deref()).await;
        self.after_call(&loaded, &sup, &result);
        let result = result?;
        for panel in &result.refresh {
            self.sink.invalidated(id, panel);
        }
        Ok(result)
    }

    pub async fn shutdown_all(&self) {
        let all: Vec<Supervisor> = std::mem::take(&mut *self.sups()).into_values().collect();
        for sup in all {
            sup.retire().await;
        }
    }
}
