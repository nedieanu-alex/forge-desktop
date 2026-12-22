use std::collections::HashMap;
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use forge_core::acp::{AcpAgentInfo, AgentId, AgentState, ConfigOption, UserAgent};
use forge_core::agent::{EffortLevel, ModelId};
use forge_core::engine::EngineKind;
use forge_core::ipc::{EngineInfo, ModelInfo, ModelSource};
use forge_core::{UnixMs, now_ms};
use forge_engines::acp::agents::{
    CatalogueAgent, FoundAgent, PINNED_REGISTRY, REGISTRY_URL, cmd_file_stem, find_agents,
    parse_registry, user_agent_id, with_pinned_launch_lines,
};
use forge_engines::acp::{AcpError, AcpLaunch, OptionsSink, acp_capabilities, probe};
use forge_engines::agent_limits::AgentCli;
use forge_engines::detect::CliDetector;
use forge_engines::resolve::ResolvedProgram;
use forge_paths::fence::ProcessFence;
use forge_paths::project::ProjectDirs;
use forge_paths::{DataDir, PathsError};
use forge_store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::hub::blocking;

pub const USER_AGENTS_KEY: &str = "acp.user_agents";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const PROBE_WAIT: Duration = Duration::from_secs(20);
const MAX_USER_ARGS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionsCache {
    pub read_at_ms: UnixMs,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub auth_methods: Vec<String>,
    #[serde(default)]
    pub options: Vec<ConfigOption>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KeptRegistry {
    fetched_at_ms: UnixMs,
    registry: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
pub struct AgentLookup {
    pub path: Option<(OsString, OsString)>,
    pub registry: Option<Vec<u8>>,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("{0}")]
    BadInput(String),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("paths: {0}")]
    Paths(#[from] PathsError),
    #[error("{0}")]
    Io(String),
}

const FOUND_MAX_AGE: Duration = Duration::from_secs(3);

type FoundKey = (Option<SystemTime>, Option<String>);

struct Found {
    key: FoundKey,
    at: Instant,
    agents: Arc<Vec<FoundAgent>>,
}

struct Inner {
    data: DataDir,
    store: Arc<dyn Store>,
    lookup: AgentLookup,
    found: Mutex<Option<Found>>,
    failures: Mutex<HashMap<AgentId, AgentState>>,
    probes: Mutex<HashMap<AgentId, watch::Receiver<bool>>>,
    cache_write: Mutex<()>,
}

#[derive(Clone)]
pub struct AcpAgents(Arc<Inner>);

impl std::fmt::Debug for AcpAgents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpAgents")
            .field("data", &self.0.data)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn registry_path(data: &DataDir) -> PathBuf {
    data.acp().join("registry.json")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn read_kept_registry(data: &DataDir) -> Option<KeptRegistry> {
    let bytes = std::fs::read(registry_path(data)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn program_name(program: &ResolvedProgram) -> String {
    let path = match program {
        ResolvedProgram::Native { executable } => executable,
        ResolvedProgram::NodeScript { shim, .. } | ResolvedProgram::CmdShim { shim } => shim,
    };
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn model_list(options: &[ConfigOption]) -> Vec<ModelInfo> {
    let by_category = |category: &str| {
        options
            .iter()
            .find(|option| option.category.as_deref() == Some(category))
    };
    let Some(model) = by_category("model") else {
        return Vec::new();
    };
    let effort = by_category("thought_level");
    let efforts: Vec<EffortLevel> = effort
        .map(|option| {
            option
                .values
                .iter()
                .filter_map(|value| EffortLevel::try_from(value.value.as_str()).ok())
                .collect()
        })
        .unwrap_or_default();
    let default_effort =
        effort.and_then(|option| EffortLevel::try_from(option.current.as_str()).ok());
    model
        .values
        .iter()
        .filter_map(|value| {
            Some(ModelInfo {
                id: ModelId::try_from(value.value.as_str()).ok()?,
                name: value.name.clone(),
                efforts: efforts.clone(),
                default_effort: default_effort.clone(),
                released: None,
            })
        })
        .collect()
}

fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

impl AcpAgents {
    pub fn new(data: DataDir, store: Arc<dyn Store>, lookup: AgentLookup) -> Self {
        AcpAgents(Arc::new(Inner {
            data,
            store,
            lookup,
            found: Mutex::new(None),
            failures: Mutex::new(HashMap::new()),
            probes: Mutex::new(HashMap::new()),
            cache_write: Mutex::new(()),
        }))
    }

    fn options_path(&self, agent: &AgentId) -> PathBuf {
        self.0
            .data
            .acp()
            .join("options")
            .join(format!("{}.json", agent.as_str()))
    }

    fn detector(&self) -> Result<CliDetector, AgentError> {
        let detector = CliDetector::new(ProcessFence::for_data(&self.0.data)?);
        Ok(match &self.0.lookup.path {
            Some((path, pathext)) => detector.with_lookup(path.clone(), pathext.clone()),
            None => detector,
        })
    }

    fn catalogue(&self) -> Vec<CatalogueAgent> {
        let pinned = self.0.lookup.registry.as_deref().unwrap_or(PINNED_REGISTRY);
        let pinned = parse_registry(pinned).unwrap_or_else(|err| {
            tracing::warn!(%err, "pinned ACP registry did not parse");
            Vec::new()
        });
        if let Some(kept) = read_kept_registry(&self.0.data)
            && let Ok(bytes) = serde_json::to_vec(&kept.registry)
            && let Ok(list) = parse_registry(&bytes)
        {
            return with_pinned_launch_lines(list, &pinned);
        }
        pinned
    }

    async fn users(&self) -> Result<(Option<String>, Vec<UserAgent>), AgentError> {
        let raw = blocking(&self.0.store, |store| store.kv_get(USER_AGENTS_KEY)).await?;
        let users = raw
            .as_deref()
            .map(|json| {
                serde_json::from_str::<Vec<UserAgent>>(json).unwrap_or_else(|err| {
                    tracing::warn!(%err, "stored user agents did not parse");
                    Vec::new()
                })
            })
            .unwrap_or_default();
        Ok((raw, users))
    }

    async fn save_users(&self, users: &[UserAgent]) -> Result<(), AgentError> {
        let json = serde_json::to_string(users).map_err(|err| AgentError::Io(err.to_string()))?;
        blocking(&self.0.store, move |store| {
            store.kv_set(USER_AGENTS_KEY, &json)
        })
        .await?;
        Ok(())
    }

    async fn found(&self) -> Result<Arc<Vec<FoundAgent>>, AgentError> {
        let (raw, users) = self.users().await?;
        let modified = tokio::fs::metadata(registry_path(&self.0.data))
            .await
            .ok()
            .and_then(|meta| meta.modified().ok());
        let key: FoundKey = (modified, raw);
        if let Some(found) = lock(&self.0.found).as_ref()
            && found.key == key
            && found.at.elapsed() < FOUND_MAX_AGE
        {
            return Ok(Arc::clone(&found.agents));
        }
        let this = self.clone();
        let agents = tokio::task::spawn_blocking(move || {
            let detector = this.detector()?;
            Ok::<_, AgentError>(find_agents(&this.catalogue(), &users, &detector))
        })
        .await
        .map_err(|err| AgentError::Io(err.to_string()))??;
        let agents = Arc::new(agents);
        *lock(&self.0.found) = Some(Found {
            key,
            at: Instant::now(),
            agents: Arc::clone(&agents),
        });
        Ok(agents)
    }

    fn read_cache_sync(&self, agent: &AgentId) -> Option<OptionsCache> {
        let bytes = std::fs::read(self.options_path(agent)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    async fn read_cache(&self, agent: &AgentId) -> Option<OptionsCache> {
        let bytes = tokio::fs::read(self.options_path(agent)).await.ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_cache(&self, agent: &AgentId, cache: &OptionsCache) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(cache).map_err(|err| err.to_string())?;
        write_atomic(&self.options_path(agent), &bytes).map_err(|err| err.to_string())
    }

    fn store_options(&self, agent: &AgentId, options: &[ConfigOption]) {
        let _guard = lock(&self.0.cache_write);
        let mut cache = self.read_cache_sync(agent).unwrap_or(OptionsCache {
            read_at_ms: 0,
            version: None,
            load_session: false,
            auth_methods: Vec::new(),
            options: Vec::new(),
        });
        cache.options = options.to_vec();
        cache.read_at_ms = now_ms();
        match self.write_cache(agent, &cache) {
            Ok(()) => {
                lock(&self.0.failures).remove(agent);
            }
            Err(error) => {
                tracing::warn!(%agent, step = "options cache", %error, "acp options not kept")
            }
        }
    }

    pub fn sink(&self) -> OptionsSink {
        let this = self.clone();
        Arc::new(move |agent: &AgentId, options: &[ConfigOption]| {
            this.store_options(agent, options)
        })
    }

    pub async fn launch(&self, agent: &AgentId) -> Result<Option<AcpLaunch>, AgentError> {
        let found = self.found().await?;
        Ok(found
            .iter()
            .find(|row| &row.agent == agent)
            .and_then(|row| row.launch.clone()))
    }

    pub async fn limits_program(
        &self,
        agent: &AgentId,
    ) -> Result<Option<ResolvedProgram>, AgentError> {
        let Some(cli) = AgentCli::of(agent) else {
            return Ok(None);
        };
        let Some(launch) = self.launch(agent).await? else {
            return Ok(None);
        };
        let launched = program_name(&launch.program);
        if cmd_file_stem(&launched).is_some_and(|stem| stem.eq_ignore_ascii_case(cli.command())) {
            return Ok(Some(launch.program));
        }
        let this = self.clone();
        tokio::task::spawn_blocking(move || Ok(this.detector()?.resolve_program(cli.command())))
            .await
            .map_err(|err| AgentError::Io(err.to_string()))?
    }

    fn row(&self, found: &FoundAgent, cache: Option<OptionsCache>) -> EngineInfo {
        let failure = lock(&self.0.failures).get(&found.agent).cloned();
        let state = match (&found.launch, failure, &cache) {
            (None, _, _) => AgentState::NotInstalled {
                runner: found.not_installed_runner.clone(),
            },
            (Some(_), Some(state), _) => state,
            (Some(_), None, Some(_)) => AgentState::Ready,
            (Some(_), None, None) => AgentState::Unread,
        };
        let (options, read_at, version) = match cache {
            Some(cache) => (cache.options, Some(cache.read_at_ms), cache.version),
            None => (Vec::new(), None, None),
        };
        let models = if state == AgentState::Ready {
            model_list(&options)
        } else {
            Vec::new()
        };
        EngineInfo {
            kind: EngineKind::Acp,
            command: found
                .launch
                .as_ref()
                .map(|launch| program_name(&launch.program))
                .unwrap_or_else(|| found.agent.as_str().to_owned()),
            installed: found.launch.is_some(),
            version,
            capabilities: acp_capabilities(),
            model_choices: Vec::new(),
            models_source: (!models.is_empty()).then_some(ModelSource::Engine),
            models,
            acp: Some(AcpAgentInfo {
                agent: found.agent.clone(),
                name: found.name.clone(),
                origin: found.origin,
                state,
                options,
                options_read_at_ms: read_at,
                website: found.website.clone(),
            }),
        }
    }

    pub async fn rows(&self) -> Vec<EngineInfo> {
        let found = match self.found().await {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(step = "agent list", %error, "acp agents not listed");
                return Vec::new();
            }
        };
        let mut rows = Vec::with_capacity(found.len());
        for agent in found.iter() {
            let cache = match agent.launch {
                Some(_) => self.read_cache(&agent.agent).await,
                None => None,
            };
            rows.push(self.row(agent, cache));
        }
        rows
    }

    pub async fn read_options(
        &self,
        agent: &AgentId,
        cwd: Option<&Path>,
    ) -> Result<(), AgentError> {
        let found = self.found().await?;
        let row = found
            .iter()
            .find(|row| &row.agent == agent)
            .ok_or_else(|| AgentError::BadInput(format!("unknown agent {agent}")))?;
        let Some(launch) = row.launch.clone() else {
            return Err(AgentError::BadInput(format!(
                "{} is not installed",
                row.name
            )));
        };
        let cache = self.read_cache(agent).await;
        let failed = lock(&self.0.failures).contains_key(agent);
        let fresh = cache
            .as_ref()
            .is_some_and(|cache| now_ms().saturating_sub(cache.read_at_ms) < DAY_MS);
        if fresh && !failed {
            return Ok(());
        }
        let mut done = self.start_probe(launch, cwd.map(Path::to_path_buf));
        if cache.is_none() || failed {
            let _ = tokio::time::timeout(PROBE_WAIT, done.wait_for(|done| *done)).await;
        }
        Ok(())
    }

    fn start_probe(&self, launch: AcpLaunch, cwd: Option<PathBuf>) -> watch::Receiver<bool> {
        let mut probes = lock(&self.0.probes);
        if let Some(running) = probes.get(&launch.agent) {
            return running.clone();
        }
        let (tx, rx) = watch::channel(false);
        probes.insert(launch.agent.clone(), rx.clone());
        drop(probes);
        let this = self.clone();
        tokio::spawn(async move {
            let agent = launch.agent.clone();
            this.run_probe(&launch, cwd).await;
            lock(&this.0.probes).remove(&agent);
            let _ = tx.send(true);
        });
        rx
    }

    fn probe_place(&self, cwd: Option<PathBuf>) -> Result<(ProcessFence, PathBuf), AgentError> {
        match cwd {
            Some(root) => {
                let dirs = ProjectDirs::open(&root)?;
                Ok((ProcessFence::for_project(&dirs)?, dirs.root().to_path_buf()))
            }
            None => {
                let scratch = self.0.data.acp().join("scratch");
                std::fs::create_dir_all(&scratch).map_err(|source| PathsError::Create {
                    path: scratch.clone(),
                    source,
                })?;
                Ok((ProcessFence::for_data(&self.0.data)?, scratch))
            }
        }
    }

    async fn run_probe(&self, launch: &AcpLaunch, cwd: Option<PathBuf>) {
        let agent = &launch.agent;
        let result = match self.probe_place(cwd) {
            Ok((fence, cwd)) => probe(launch, &fence, &cwd).await.map_err(Some),
            Err(err) => {
                tracing::warn!(%agent, step = "probe", error = %err, "acp probe not started");
                Err(None)
            }
        };
        let state = match result {
            Ok(found) => {
                let cache = OptionsCache {
                    read_at_ms: now_ms(),
                    version: found.version,
                    load_session: found.load_session,
                    auth_methods: found.auth_methods,
                    options: found.options,
                };
                let written = {
                    let _guard = lock(&self.0.cache_write);
                    self.write_cache(agent, &cache)
                };
                match written {
                    Ok(()) => None,
                    Err(error) => {
                        tracing::warn!(%agent, step = "options cache", %error, "acp options not kept");
                        Some(AgentState::Failed {
                            message: format!("{}'s list could not be kept: {error}", launch.name),
                        })
                    }
                }
            }
            Err(Some(AcpError::NotSignedIn { methods })) => {
                tracing::warn!(%agent, step = "probe", ?methods, "acp agent is not signed in");
                Some(AgentState::NotSignedIn { methods })
            }
            Err(Some(err)) => {
                tracing::warn!(%agent, step = "probe", error = %err, "acp probe failed");
                Some(AgentState::Failed {
                    message: format!("Couldn't read {}'s list: {err}", launch.name),
                })
            }
            Err(None) => Some(AgentState::Failed {
                message: format!("Couldn't start {} to read its list", launch.name),
            }),
        };
        let mut failures = lock(&self.0.failures);
        match state {
            Some(state) => failures.insert(agent.clone(), state),
            None => failures.remove(agent),
        };
    }

    fn validate_user(&self, user: UserAgent) -> Result<(UserAgent, AgentId), AgentError> {
        let bad = |message: String| AgentError::BadInput(message);
        let name = user.name.trim().to_owned();
        let command = user.command.trim().to_owned();
        if name.is_empty() {
            return Err(bad("the agent needs a name".to_owned()));
        }
        if has_control(&name)
            || has_control(&command)
            || user.args.iter().any(|arg| has_control(arg))
        {
            return Err(bad(
                "the name, command and args must not hold control characters".to_owned(),
            ));
        }
        if user.args.len() > MAX_USER_ARGS {
            return Err(bad(format!("at most {MAX_USER_ARGS} args are allowed")));
        }
        let id = user_agent_id(&name)
            .ok_or_else(|| bad(format!("{name} needs at least one letter or digit")))?;
        if command.is_empty() {
            return Err(bad("the agent needs a command".to_owned()));
        }
        let detector = self.detector()?;
        let path = Path::new(&command);
        let resolved = if path.is_absolute() {
            path.is_file() && detector.resolve_program(&command).is_some()
        } else if command.contains(['/', '\\']) {
            return Err(bad(format!(
                "{command} must be an absolute path or a bare command name"
            )));
        } else {
            cmd_file_stem(&command)
                .and_then(|stem| detector.resolve_program(stem))
                .is_some()
        };
        if !resolved {
            return Err(bad(format!("{command} was not found")));
        }
        Ok((
            UserAgent {
                name,
                command,
                args: user.args,
            },
            id,
        ))
    }

    pub async fn add_user(&self, user: UserAgent) -> Result<AgentId, AgentError> {
        let name = user.name.clone();
        let this = self.clone();
        let validated = tokio::task::spawn_blocking(move || this.validate_user(user))
            .await
            .map_err(|err| AgentError::Io(err.to_string()))?;
        let (user, id) = validated.inspect_err(|error| {
            tracing::warn!(%name, step = "add agent", %error, "user agent refused");
        })?;
        let (_, mut users) = self.users().await?;
        users.retain(|known| user_agent_id(&known.name).as_ref() != Some(&id));
        users.push(user);
        self.save_users(&users).await?;
        Ok(id)
    }

    pub async fn remove_user(&self, agent: &AgentId) -> Result<(), AgentError> {
        let (_, mut users) = self.users().await?;
        let before = users.len();
        users.retain(|known| user_agent_id(&known.name).as_ref() != Some(agent));
        if users.len() == before {
            tracing::warn!(%agent, step = "remove agent", "not a user agent");
            return Err(AgentError::BadInput(format!(
                "{agent} is not an agent you added"
            )));
        }
        self.save_users(&users).await?;
        lock(&self.0.failures).remove(agent);
        let _ = tokio::fs::remove_file(self.options_path(agent)).await;
        Ok(())
    }
}

pub async fn refresh_registry_if_due<F, Fut>(
    data: &DataDir,
    store: &Arc<dyn Store>,
    fetch: F,
) -> bool
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    if !crate::model_lists::switch_on(store).await {
        return false;
    }
    let kept_data = data.clone();
    let kept = tokio::task::spawn_blocking(move || read_kept_registry(&kept_data))
        .await
        .ok()
        .flatten();
    if kept.is_some_and(|kept| now_ms().saturating_sub(kept.fetched_at_ms) < DAY_MS) {
        return false;
    }
    tracing::info!(url = REGISTRY_URL, "updating the ACP agent registry");
    let bytes = match fetch().await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(step = "registry fetch", %error, "ACP registry update failed; keeping the last copy");
            return false;
        }
    };
    let kept = serde_json::from_slice::<serde_json::Value>(&bytes)
        .map_err(|err| err.to_string())
        .and_then(|registry| {
            parse_registry(&bytes).map_err(|err| err.to_string())?;
            serde_json::to_vec_pretty(&KeptRegistry {
                fetched_at_ms: now_ms(),
                registry,
            })
            .map_err(|err| err.to_string())
        });
    let written = match kept {
        Ok(kept) => {
            let path = registry_path(data);
            tokio::task::spawn_blocking(move || write_atomic(&path, &kept))
                .await
                .map_err(|err| err.to_string())
                .and_then(|written| written.map_err(|err| err.to_string()))
        }
        Err(error) => Err(error),
    };
    match written {
        Ok(()) => {
            tracing::info!("ACP agent registry updated");
            true
        }
        Err(error) => {
            tracing::warn!(step = "registry keep", %error, "ACP registry update could not be kept");
            false
        }
    }
}
