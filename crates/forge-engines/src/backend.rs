//! The object-safe backend trait every engine implements, and the turn handle a caller
//! drives: an event stream, a clonable control and one terminal outcome.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use forge_core::acp::AgentId;
use forge_core::agent::AgentMode;
pub use forge_core::engine::Capabilities;
use forge_core::engine::{EngineEvent, EngineKind, PlanUsage, ResumeToken, TurnEnd};
use forge_core::hydra::{McpCap, McpScope};

use crate::error::EngineError;

/// A boxed future, so the trait stays object safe without `async-trait`.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// An engine backend: CLI, API-key or local. Implementations produce the same [`Turn`]
/// shape regardless of transport.
pub trait EngineBackend: Send + Sync {
    fn kind(&self) -> EngineKind;
    fn capabilities(&self) -> Capabilities;
    /// Start one turn. A failure here means no turn exists and no terminal event is owed.
    fn start_turn<'a>(&'a self, req: TurnRequest) -> BoxFuture<'a, Result<Turn, EngineError>>;
    /// Read plan/quota usage, when the engine exposes it. `Ok(None)` means unsupported.
    fn read_plan_usage<'a>(&'a self) -> BoxFuture<'a, Result<Option<PlanUsage>, EngineError>>;
}

/// What a turn may do. `ReadOnly` is the safe default: analysis, planning and reading
/// without edits. `Build` lets the engine change files and run commands inside its
/// documented workspace posture. Neither mode ever uses a bypass flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnMode {
    /// Read-only posture: claude `--permission-mode plan`, codex `sandbox_mode read-only`.
    #[default]
    ReadOnly,
    /// Workspace-write posture: claude `acceptEdits`, codex `workspace-write`.
    Build,
}

/// Reasoning effort for one turn. Which levels an engine accepts is engine-specific:
/// claude documents all five (`xhigh`/`max` measured in `claude --help`); codex takes
/// what its TOML config accepts; engines without an effort flag ignore it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    /// Extra high effort, where documented.
    XHigh,
    /// Maximum effort, where documented.
    Max,
}

impl Effort {
    /// The lowercase level name engines expect.
    pub fn as_str(&self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::XHigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

/// How an engine CLI can receive the per-turn Forge MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpMode {
    /// Claude-style inline JSON in `--mcp-config`, plus explicit tool permission.
    InlineJson,
    /// Codex-style dotted TOML configuration overrides through `-c`.
    TomlConfig,
    AcpSession,
    /// No supported per-turn MCP mechanism; this engine cannot lead a pair.
    Unsupported,
}

/// The one Forge MCP server instance attached to an agent turn.
#[derive(Debug, Clone)]
pub struct McpAttach {
    /// The Forge executable that serves MCP.
    pub exe: PathBuf,
    /// The Forge data folder the server connects through.
    pub data_dir: PathBuf,
    /// Turn-scoped capability. It is intentionally in argv exactly once.
    pub cap: McpCap,
    pub scope: McpScope,
    pub max_wait_s: u32,
    pub servers: Vec<McpServerLaunch>,
    pub direct: Option<DirectMcp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectMcp {
    pub name: String,
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub tools: Vec<String>,
    pub strict: bool,
    pub tuning: CliTuning,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliTuning {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub permission_mode: Option<String>,
    pub allowed_builtin: Vec<String>,
}

impl DirectMcp {
    pub fn none() -> Self {
        DirectMcp {
            name: String::new(),
            exe: PathBuf::new(),
            args: Vec::new(),
            env: Vec::new(),
            tools: Vec::new(),
            strict: true,
            tuning: CliTuning::default(),
        }
    }

    pub fn is_none(&self) -> bool {
        self.name.is_empty()
    }

    pub fn engine_tool_names(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|tool| format!("mcp__{}__{tool}", self.name))
            .collect()
    }

    pub fn config_json(&self) -> String {
        let mut servers = serde_json::Map::new();
        if !self.is_none() {
            let env: serde_json::Map<String, serde_json::Value> = self
                .env
                .iter()
                .map(|(key, value)| (key.clone(), serde_json::Value::String(value.clone())))
                .collect();
            servers.insert(
                self.name.clone(),
                serde_json::json!({
                    "command": self.exe.to_string_lossy(),
                    "args": self.args,
                    "env": env,
                }),
            );
        }
        serde_json::json!({ "mcpServers": servers }).to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerLaunch {
    pub name: String,
    pub allowed_tools: Vec<String>,
}

impl McpServerLaunch {
    pub fn engine_tool_names(&self) -> Vec<String> {
        self.allowed_tools
            .iter()
            .map(|tool| format!("mcp__{}__{tool}", self.name))
            .collect()
    }
}

pub fn attachable_tool_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl McpAttach {
    pub fn direct(direct: DirectMcp) -> Result<Self, EngineError> {
        let cap = McpCap::try_from("0".repeat(32))
            .map_err(|_| EngineError::Config("direct MCP placeholder cap is invalid".into()))?;
        Ok(McpAttach {
            exe: direct.exe.clone(),
            data_dir: PathBuf::new(),
            cap,
            scope: McpScope::index_only(),
            max_wait_s: 0,
            servers: Vec::new(),
            direct: Some(direct),
        })
    }

    /// Engine-facing tool names allowed for this attachment, derived from its scope.
    pub fn allowed_tools(&self) -> Vec<String> {
        self.scope.engine_tool_names()
    }

    pub fn user_servers(&self) -> Vec<McpServerLaunch> {
        self.servers
            .iter()
            .filter(|server| forge_core::ipc_m8::McpName::try_from(server.name.as_str()).is_ok())
            .map(|server| McpServerLaunch {
                name: server.name.clone(),
                allowed_tools: server
                    .allowed_tools
                    .iter()
                    .filter(|tool| attachable_tool_name(tool))
                    .cloned()
                    .collect(),
            })
            .filter(|server| !server.allowed_tools.is_empty())
            .collect()
    }

    pub fn proxy_args(&self, server: &McpServerLaunch) -> Vec<String> {
        vec![
            "mcp-proxy".to_owned(),
            "--data-dir".to_owned(),
            self.data_dir.to_string_lossy().into_owned(),
            "--cap".to_owned(),
            self.cap.as_str().to_owned(),
            "--server".to_owned(),
            server.name.clone(),
        ]
    }

    /// Arguments after the executable for `forge mcp-serve`.
    pub fn server_args(&self) -> Vec<String> {
        vec![
            "mcp-serve".to_owned(),
            "--data-dir".to_owned(),
            self.data_dir.to_string_lossy().into_owned(),
            "--cap".to_owned(),
            self.cap.as_str().to_owned(),
            "--tool-groups".to_owned(),
            self.scope.as_tool_groups(),
            "--max-wait-s".to_owned(),
            self.max_wait_s.to_string(),
        ]
    }
}

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub prompt: String,
    /// Model override; the engine default applies when absent.
    pub model: Option<String>,
    pub resume: Option<ResumeToken>,
    /// What the turn may do. Defaults to `ReadOnly`.
    pub mode: TurnMode,
    pub ask_first: bool,
    pub full_control: Option<PathBuf>,
    /// Effort override; ignored for engines without an effort flag.
    pub effort: Option<Effort>,
    pub timeouts: TimeoutPolicy,
    /// The per-turn Forge MCP server. Pair-lead Build turns carry Hydra and index
    /// tools; other supported turns carry the read-only index tool.
    pub mcp: Option<McpAttach>,
    pub acp: Option<AcpTurn>,
    pub claude_settings: Option<PathBuf>,
    pub notes_only: bool,
    /// Absolute paths of image files attached to the prompt. Only engines with
    /// `forge_core::attach::image_support` other than `None` receive them.
    pub images: Vec<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpTurn {
    pub agent: AgentId,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub options: BTreeMap<String, String>,
    pub forge_mode: AgentMode,
}

/// Timeout limits for one turn. Idle resets on any output bytes; ceiling is total
/// wall time; kill grace is how long a terminating tree gets before it is killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutPolicy {
    pub idle: Duration,
    pub ceiling: Duration,
    pub kill_grace: Duration,
}

impl Default for TimeoutPolicy {
    fn default() -> Self {
        TimeoutPolicy {
            idle: Duration::from_secs(10 * 60),
            ceiling: Duration::from_secs(4 * 60 * 60),
            kill_grace: Duration::from_secs(2),
        }
    }
}

/// A running turn. Internally it moves `Starting -> Running -> Ended(TurnEnd)`; every
/// started turn emits exactly one terminal `EngineEvent::Exited`.
pub struct Turn {
    events: tokio::sync::mpsc::Receiver<EngineEvent>,
    completion: tokio::sync::oneshot::Receiver<Result<TurnEnd, EngineError>>,
    control: TurnControl,
}

impl Turn {
    pub(crate) fn new(
        events: tokio::sync::mpsc::Receiver<EngineEvent>,
        completion: tokio::sync::oneshot::Receiver<Result<TurnEnd, EngineError>>,
        control: TurnControl,
    ) -> Self {
        Turn {
            events,
            completion,
            control,
        }
    }

    /// A clonable control handle for interrupting and inspecting the turn.
    pub fn control(&self) -> TurnControl {
        self.control.clone()
    }

    /// The next event, or `None` once the stream is closed after `Exited`.
    pub async fn next_event(&mut self) -> Option<EngineEvent> {
        self.events.recv().await
    }

    /// Wait for completion. Borrows the turn so queued events stay drainable afterwards.
    pub async fn wait(&mut self) -> Result<TurnEnd, EngineError> {
        match (&mut self.completion).await {
            Ok(result) => result,
            Err(_) => Err(EngineError::Process(
                "runner ended without reporting an outcome".to_string(),
            )),
        }
    }
}

pub(crate) struct TurnShared {
    pub(crate) interrupt: AtomicBool,
    pub(crate) person_waits: AtomicUsize,
    pub(crate) phase: std::sync::Mutex<TurnPhase>,
}

/// A clonable handle to control a running turn. `interrupt` is idempotent.
#[derive(Clone)]
pub struct TurnControl {
    pub(crate) shared: Arc<TurnShared>,
}

impl TurnControl {
    pub(crate) fn new() -> Self {
        TurnControl {
            shared: Arc::new(TurnShared {
                interrupt: AtomicBool::new(false),
                person_waits: AtomicUsize::new(0),
                phase: std::sync::Mutex::new(TurnPhase::Starting),
            }),
        }
    }

    /// Ask the turn to stop. Idempotent: repeated calls have no extra effect.
    pub fn interrupt(&self) {
        self.shared.interrupt.store(true, Ordering::SeqCst);
    }

    pub fn phase(&self) -> TurnPhase {
        self.shared
            .phase
            .lock()
            .map(|p| *p)
            .unwrap_or(TurnPhase::Ended(TurnEnd::Failed {
                kind: forge_core::engine::EngineErrorKind::Internal,
            }))
    }

    pub(crate) fn set_phase(&self, phase: TurnPhase) {
        if let Ok(mut p) = self.shared.phase.lock() {
            *p = phase;
        }
    }

    pub fn person_wait(&self) -> PersonWait {
        self.shared.person_waits.fetch_add(1, Ordering::SeqCst);
        PersonWait {
            shared: Arc::clone(&self.shared),
        }
    }

    pub(crate) fn waits_for_person(&self) -> bool {
        self.shared.person_waits.load(Ordering::SeqCst) > 0
    }

    pub(crate) fn interrupt_requested(&self) -> bool {
        self.shared.interrupt.load(Ordering::SeqCst)
    }
}

pub struct PersonWait {
    shared: Arc<TurnShared>,
}

impl Drop for PersonWait {
    fn drop(&mut self) {
        self.shared.person_waits.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The turn state machine. Exactly one `Ended` state is ever reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPhase {
    /// Process or request not yet started.
    Starting,
    Running,
    Ended(TurnEnd),
}

pub(crate) fn update_u64(target: &mut Option<u64>, next: Option<u64>) -> bool {
    if let Some(next) = next {
        *target = Some(next);
        true
    } else {
        false
    }
}
